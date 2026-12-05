//! OpenShell is the only execution backend. Only the admitted profile can construct argv.
use crate::{
    Outputs, Report,
    policy::{ImageSource, Launch, OutputFormat},
};
use anyhow::{Result, ensure};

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

fn result(format: OutputFormat, bytes: Vec<u8>) -> Result<Report> {
    match format {
        OutputFormat::Text => Report::success(Outputs::from([(
            "result".into(),
            String::from_utf8(bytes)?,
        )])),
        OutputFormat::Report => Ok(serde_json::from_slice(&bytes)?),
    }
}

impl OpenShell {
    pub(crate) fn sandbox_name() -> String {
        // OpenShell accepts routable names up to 19 bytes. Allocate the name
        // before provisioning so cancellation can still request deletion.
        let id = uuid::Uuid::new_v4().simple().to_string();
        format!("pl-{}", &id[16..])
    }

    fn command(&self, operation: &str) -> Command {
        let mut cmd = Command::new(&self.0);
        cmd.kill_on_drop(true)
            .args(["sandbox", operation])
            .stdin(Stdio::null())
            .stderr(Stdio::null());
        cmd
    }

    fn create(&self, name: &str, policy: &Path, launch: &Launch, seconds: u32) -> Command {
        let conf = &launch.settings;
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
            ("label", &launch.labels),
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
            std::fs::write(&policy, serde_json::to_vec(&launch.settings.policy)?)?;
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
        let bytes = exchange(cmd, body).await?;
        result(launch.entry.output, bytes).map_err(Fault::Output)
    }

    /// A successful CLI exit acknowledges that OpenShell owns deletion, including pending cleanup.
    pub async fn request_deletion(&self, name: &str) -> bool {
        let mut delete = self.command("delete");
        delete.arg(name).stdout(Stdio::null());
        matches!(
            tokio::time::timeout(Duration::from_secs(30), delete.status()).await,
            Ok(Ok(status)) if status.success()
        )
    }
}

async fn exchange(mut cmd: Command, body: Vec<u8>) -> Result<Vec<u8>, Fault> {
    let mut child = cmd
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .map_err(|e| Fault::Dispatch(e.into()))?;
    let mut stdin = child.stdin.take().expect("configured piped stdin");
    let mut stdout = child.stdout.take().expect("configured piped stdout");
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
            (&mut stdout).take(MAX + 1).read_to_end(&mut output).await?;
            if output.len() > MAX as usize {
                // Keep draining so that a full pipe cannot hide the terminal exit.
                tokio::io::copy(&mut stdout, &mut tokio::io::sink()).await?;
            }
            Ok(())
        }
    )
    .map_err(|e| Fault::Unconfirmed(e.into()))?;
    let status = child
        .wait()
        .await
        .map_err(|e| Fault::Unconfirmed(e.into()))?;
    if !status.success() {
        // The CLI uses the same exit channel for transport errors and guest failures.
        return Err(Fault::Unconfirmed(anyhow::anyhow!(
            "OpenShell exec exited with {status}"
        )));
    }
    if output.len() > MAX as usize {
        return Err(Fault::Output(anyhow::anyhow!("stdout exceeds 1 MiB")));
    }
    Ok(output)
}

#[derive(Debug)]
pub(crate) enum Fault {
    Provision(anyhow::Error),
    Dispatch(anyhow::Error),
    Unconfirmed(anyhow::Error),
    Output(anyhow::Error),
}
