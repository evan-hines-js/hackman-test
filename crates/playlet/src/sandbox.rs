//! OpenShell is the only execution backend. Only the admitted profile can construct argv.
use crate::{
    Report,
    policy::{Admission, Entrypoint, ImageSource, OutputFormat},
    task::{OUTPUT_LIMIT, Outputs},
};
use anyhow::{Context, Result, ensure};

use std::{
    io::ErrorKind,
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    process::Command,
};

#[derive(Clone)]
pub(crate) struct OpenShell(pub PathBuf);

pub(crate) struct Launch {
    admission: Admission,
    source: ImageSource,
    entry: Entrypoint,
}

impl Launch {
    pub fn admit(admission: Admission, service: &str) -> Result<Self> {
        let entry = admission
            .sandbox
            .tasks
            .get(service)
            .context("worker profile does not allow that service")?
            .clone();
        let source = admission
            .sandbox
            .source
            .clone()
            .context("worker profile has no sandbox source")?;
        Ok(Self {
            admission,
            source,
            entry,
        })
    }
}

fn result(format: OutputFormat, bytes: Vec<u8>) -> Result<Report> {
    let report = match format {
        OutputFormat::Text => Report::Success {
            outputs: Outputs::from([("result".into(), String::from_utf8(bytes)?)]),
        },
        OutputFormat::Report => serde_json::from_slice(&bytes)?,
    };
    let outputs = match &report {
        Report::Success { outputs } | Report::Failure { outputs, .. } => outputs,
    };
    ensure!(
        outputs.len() <= 128
            && outputs
                .iter()
                .all(|(k, v)| !k.is_empty() && k.len() <= 128 && v.len() <= OUTPUT_LIMIT),
        "invalid task outputs"
    );
    if let Report::Failure { message, .. } = &report {
        ensure!(
            !message.trim().is_empty() && message.len() <= 4096,
            "invalid failure message"
        );
    }
    Ok(report)
}

impl OpenShell {
    fn command(&self, operation: &str) -> Command {
        let mut cmd = Command::new(&self.0);
        cmd.kill_on_drop(true)
            .args(["sandbox", operation])
            .stdin(Stdio::null())
            .stderr(Stdio::null());
        cmd
    }

    fn create(&self, name: &str, policy: &Path, launch: &Launch, seconds: u32) -> Command {
        let conf = &launch.admission.sandbox;
        let mut cmd = self.command("create");
        cmd.args(["--name", name, "--policy"]).arg(policy).args([
            "--detach",
            "--no-keep",
            "--no-auto-providers",
            "--no-tty",
            "--restart-policy=never",
        ]);
        cmd.arg(match &launch.source {
            ImageSource::Image(image) => format!("--from={image}"),
            ImageSource::Template(name) => format!("--template={name}"),
            ImageSource::RootfsArchive(file) => format!("--from=/usr/local/share/playlet/{file}"),
        });
        if let Some(t) = conf.provision_timeout_seconds {
            cmd.arg(format!("--timeout={}", t.get().min(seconds)));
        }
        match conf.create_retry_seconds {
            Some(0) => {
                cmd.arg("--no-create-retry");
            }
            Some(n) => {
                cmd.arg(format!("--create-retry-timeout={n}"));
            }
            None => {}
        }
        for (flag, value) in [
            ("cpu", &conf.cpu),
            ("memory", &conf.memory),
            ("approval-mode", &conf.approval_mode),
        ] {
            if let Some(value) = value {
                cmd.arg(format!("--{flag}={value}"));
            }
        }
        if let Some(n) = conf.gpu {
            cmd.arg(format!("--gpu={n}"));
        }
        if let Some(driver) = &conf.driver_config {
            cmd.arg(format!("--driver-config-json={driver}"));
        }
        for p in &conf.providers {
            cmd.arg(format!("--provider={p}"));
        }
        for (flag, map) in [
            ("label", &launch.admission.labels),
            ("annotation", &conf.annotations),
            ("env", &conf.environment),
        ] {
            for (k, v) in map {
                cmd.arg(format!("--{flag}={k}={v}"));
            }
        }
        cmd.args(["--", "/bin/sleep", &seconds.to_string()])
            .stdout(Stdio::null());
        cmd
    }

    pub async fn execute(
        &self,
        name: &str,
        launch: Launch,
        body: Vec<u8>,
        seconds: u32,
    ) -> Result<Report, Fault> {
        let create = async {
            let dir = tempfile::tempdir()?;
            let policy = dir.path().join("policy.json");
            std::fs::write(
                &policy,
                serde_json::to_vec(&launch.admission.sandbox.policy)?,
            )?;
            let status = self
                .create(name, &policy, &launch, seconds)
                .status()
                .await?;
            ensure!(status.success(), "OpenShell create exited with {status}");
            Ok::<_, anyhow::Error>(())
        }
        .await;
        create.map_err(Fault::Provision)?;
        let mut cmd = self.command("exec");
        cmd.args([
            "--name",
            name,
            "--no-login-shell",
            "--no-tty",
            "--timeout",
            &seconds.to_string(),
            "--",
        ])
        .arg(&launch.entry.program)
        .args(&launch.entry.args);
        let bytes = exchange(cmd, body).await.map_err(Fault::Execute)?;
        result(launch.entry.output, bytes).map_err(Fault::Output)
    }

    pub async fn remove(&self, name: &str) -> bool {
        matches!(tokio::time::timeout(Duration::from_secs(30),self.command("delete")
            .arg(name).stdout(Stdio::null()).status()).await,Ok(Ok(s)) if s.success())
    }
}

async fn exchange(mut cmd: Command, body: Vec<u8>) -> Result<Vec<u8>> {
    let mut child = cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).spawn()?;
    let mut stdin = child.stdin.take().context("missing stdin")?;
    let stdout = child.stdout.take().context("missing stdout")?;
    let mut output = Vec::new();
    const MAX: u64 = 1024 * 1024;
    tokio::try_join!(
        async move {
            match stdin.write_all(&body).await {
                Err(e) if e.kind() == ErrorKind::BrokenPipe => Ok(()),
                other => other,
            }
        },
        async {
            stdout.take(MAX + 1).read_to_end(&mut output).await?;
            if output.len() > MAX as usize {
                return Err(std::io::Error::other("stdout exceeds 1 MiB"));
            }
            Ok(())
        }
    )?;
    let status = child.wait().await?;
    ensure!(status.success(), "OpenShell exec exited with {status}");
    Ok(output)
}

#[derive(Debug)]
pub(crate) enum Fault {
    Provision(anyhow::Error),
    Execute(anyhow::Error),
    Output(anyhow::Error),
}
