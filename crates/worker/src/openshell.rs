//! Execute one workload in an operator-configured OpenShell sandbox.
use anyhow::{Context, Result, ensure};
use hackman_task::policy::{Admission, Handler, ImageSource, Launch, OutputFormat};
use serde_json::{Value, json};
use std::{process::Stdio, time::Duration};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    process::Command,
};

pub struct OpenShell;

pub struct Workload<'a> {
    pub launch: Launch<'a>,
    pub input: Value,
}

#[derive(serde::Deserialize)]
#[serde(tag = "status", rename_all = "snake_case", deny_unknown_fields)]
enum TaskReport {
    Success {
        outputs: Outputs,
    },
    Failure {
        message: String,
        #[serde(default)]
        outputs: Outputs,
    },
}

type Outputs = std::collections::BTreeMap<String, String>;

impl Workload<'_> {
    fn argv(&self) -> Vec<&str> {
        match &self.launch.handler {
            Handler::WorkflowSteps => vec!["/usr/local/bin/node", "/opt/brokkr/job.mjs", "--stdin"],
            Handler::Task(entry) => std::iter::once(entry.program.as_str())
                .chain(entry.args.iter().map(String::as_str))
                .collect(),
        }
    }

    fn complete(&self, bytes: &[u8]) -> Result<Value> {
        let report = match self.launch.handler {
            Handler::WorkflowSteps => {
                let response: Value = serde_json::from_slice(bytes)?;
                ensure!(
                    response["done"] == true && response["records"].is_array(),
                    "incomplete workflow result"
                );
                return Ok(response);
            }
            Handler::Task(entry) => match entry.output {
                OutputFormat::Text => TaskReport::Success {
                    outputs: Outputs::from([("result".into(), std::str::from_utf8(bytes)?.into())]),
                },
                OutputFormat::Report => serde_json::from_slice(bytes)?,
            },
        };
        let (status, outputs, issues) = match report {
            TaskReport::Success { outputs } => ("Succeeded", outputs, vec![]),
            TaskReport::Failure { outputs, message } => {
                ensure!(
                    !message.trim().is_empty() && message.len() <= 4096,
                    "invalid task failure message"
                );
                (
                    "Failed",
                    outputs,
                    vec![json!({"type":"error","message":message})],
                )
            }
        };
        ensure!(
            outputs.len() <= 128
                && outputs.iter().all(|(key, value)| !key.is_empty()
                    && key.len() <= 128
                    && value.len() <= hackman_task::RESULT_LIMIT),
            "invalid task outputs"
        );
        Ok(json!({"result":status,"outputs":outputs,"issues":issues,"records":[]}))
    }
}

#[derive(Debug)]
pub(crate) struct StageError(pub &'static str);
impl std::fmt::Display for StageError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.0)
    }
}
impl std::error::Error for StageError {}

fn provisioning_error(diagnostic: &str) -> StageError {
    let message = if diagnostic.contains("spec.environment")
        && diagnostic.contains("newline or carriage return")
    {
        "OpenShell rejected a multiline environment variable. In Platform → Sandbox profiles, put each environment value on one line, save the profile, and queue the task again."
    } else if diagnostic.contains("Invalid cross-device") {
        "OpenShell could not prepare the guest disk. Ask platform ops to mount the guest disk and image cache on the same filesystem, then retry."
    } else if diagnostic.contains("No space left on device") {
        "The OpenShell worker ran out of storage. Ask platform ops to free space or expand its disk, then retry."
    } else {
        "OpenShell could not create the VM. Give platform ops the reference below to locate the sandbox name in the worker log and inspect its gateway events."
    };
    StageError(message)
}

impl OpenShell {
    fn cli(&self) -> Command {
        let mut cmd = Command::new("openshell");
        cmd.kill_on_drop(true).arg("sandbox");
        cmd
    }

    pub async fn run(
        &self,
        job: &Value,
        workload: Workload<'_>,
        admission: &Admission,
        log: &crate::JobLog,
    ) -> Result<Value> {
        // OpenShell accepts DNS labels up to 19 characters. A new attempt gets its own name.
        let nonce = tempfile::Builder::new()
            .prefix("brk-")
            .rand_bytes(15)
            .tempdir()?;
        let name = nonce
            .path()
            .file_name()
            .context("sandbox name")?
            .to_string_lossy()
            .to_ascii_lowercase();
        let ttl = job["brokkrTimeoutSeconds"]
            .as_u64()
            .filter(|ttl| *ttl > 0)
            .context("missing task deadline")?;
        // The gateway also reaps detached workloads when the listener dies mid-request.
        let mut create = self.cli();
        let policy = nonce.path().join("policy.yaml");
        std::fs::write(&policy, serde_json::to_vec(&admission.sandbox.policy)?)?;
        configure(
            &mut create,
            &name,
            &policy,
            workload.launch.source,
            admission,
            ttl,
        );
        create.stdin(Stdio::null()).stdout(Stdio::null());
        let cleanup = Sandbox(name);
        log.write("Starting the OpenShell VM and applying its policy.");
        let created = create
            .output()
            .await
            .context(StageError("The worker could not start the OpenShell client. Ask platform ops to check the OpenShell binary in the worker image."))?;
        if !created.status.success() {
            let diagnostic = String::from_utf8_lossy(&created.stderr);
            eprintln!(
                "OpenShell create failed [HM-{}] sandbox={} status={}",
                job["jobId"].as_str().unwrap_or("unknown"),
                cleanup.0,
                created.status
            );
            return Err(provisioning_error(&diagnostic).into());
        }
        log.write("Sandbox ready. Starting the approved workload.");
        let mut exec = self.cli();
        exec.args([
            "exec",
            "--name",
            &cleanup.0,
            "--no-login-shell",
            "--no-tty",
            "--timeout",
            &ttl.to_string(),
            "--",
        ])
        .args(workload.argv());
        let result = exchange(exec, &workload.input).await.context(StageError(
            "The sandbox did not return a result. Ask platform ops to check the guest command and its exit status in the worker log.",
        ));
        let cleanup_result = cleanup.remove().await;
        let response = result?;
        let mut result = workload.complete(&response).context(StageError(
            "The sandbox returned an invalid result. Ask platform ops to check the guest image against the worker result format.",
        ))?;
        if let Err(error) = cleanup_result {
            eprintln!(
                "OpenShell cleanup failed [HM-{}]: {error}",
                job["jobId"].as_str().unwrap_or("unknown")
            );
            result["result"] = json!("Failed");
            let message = format!(
                "OpenShell could not confirm VM removal. Check gateway cleanup for HM-{}. Workload outputs were retained.",
                job["jobId"].as_str().unwrap_or("unknown")
            );
            let issues = result
                .as_object_mut()
                .context("invalid workload result")?
                .entry("issues")
                .or_insert(json!([]));
            issues
                .as_array_mut()
                .context("invalid workload issues")?
                .push(json!({"type":"error","message":message}));
        } else {
            log.write("Sandbox finished and was removed.");
        }
        Ok(result)
    }
}

fn configure(
    create: &mut Command,
    name: &str,
    policy: &std::path::Path,
    source: &ImageSource,
    admission: &Admission,
    ttl: u64,
) {
    let config = &admission.sandbox;
    create
        .args(["create", "--name", name, "--policy"])
        .arg(policy)
        .args(["--detach", "--no-keep", "--no-auto-providers"]);
    create.arg(match source {
        ImageSource::Template(template) => format!("--template={template}"),
        ImageSource::RootfsArchive(name) => format!("--from=/usr/local/share/brokkr/{name}"),
        ImageSource::Image(image) => format!("--from={image}"),
    });
    if let Some(timeout) = config.provision_timeout_seconds {
        create.arg(format!("--timeout={timeout}"));
    }
    match config.create_retry_seconds {
        Some(0) => {
            create.arg("--no-create-retry");
        }
        Some(seconds) => {
            create.arg(format!("--create-retry-timeout={seconds}"));
        }
        None => {}
    }
    for (flag, value) in [
        ("cpu", config.cpu.as_ref()),
        ("memory", config.memory.as_ref()),
        ("approval-mode", config.approval_mode.as_ref()),
        ("restart-policy", config.restart_policy.as_ref()),
        (
            "expose-authorization-mode",
            config.expose_authorization_mode.as_ref(),
        ),
    ] {
        if let Some(v) = value {
            create.arg(format!("--{flag}={v}"));
        }
    }
    for (flag, v) in [
        ("gpu", config.gpu),
        ("expose", config.expose.map(u32::from)),
    ] {
        if let Some(v) = v {
            create.arg(format!("--{flag}={v}"));
        }
    }
    if let Some(driver) = &config.driver_config {
        create.arg(format!("--driver-config-json={driver}"));
    }
    for provider in &config.providers {
        create.arg(format!("--provider={provider}"));
    }
    for (flag, map) in [
        ("label", &admission.labels),
        ("annotation", &config.annotations),
        ("env", &config.environment),
    ] {
        for (key, val) in map {
            create.arg(format!("--{flag}={key}={val}"));
        }
    }
    create.arg(if config.tty { "--tty" } else { "--no-tty" });
    create.args(["--", "/bin/sleep", &ttl.to_string()]);
}

struct Sandbox(String);

impl Sandbox {
    async fn remove(mut self) -> Result<()> {
        let status = delete(&self.0).await?;
        ensure!(status.success(), "OpenShell sandbox cleanup failed");
        self.0.clear();
        Ok(())
    }
}

async fn delete(name: &str) -> std::io::Result<std::process::ExitStatus> {
    Command::new("openshell")
        .args(["sandbox", "delete", name])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .status()
        .await
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        if !self.0.is_empty() {
            let name = std::mem::take(&mut self.0);
            tokio::spawn(async move {
                let _ = tokio::time::timeout(Duration::from_secs(30), delete(&name)).await;
            });
        }
    }
}

async fn exchange(mut cmd: Command, input: &Value) -> Result<Vec<u8>> {
    let body = serde_json::to_vec(input)?;
    ensure!(body.len() <= 4 * 1024 * 1024, "sandbox input exceeds 4 MiB");
    let mut child = cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).spawn()?;
    let mut stdin = child.stdin.take().context("OpenShell stdin")?;
    let stdout = child.stdout.take().context("OpenShell stdout")?;
    let mut bytes = Vec::new();
    const MAX: u64 = 8 * 1024 * 1024;
    tokio::try_join!(
        async move {
            let written = stdin.write_all(&body).await;
            drop(stdin);
            match written {
                // Some successful programs ignore all input. The process exit
                // status still decides whether execution succeeded.
                Err(e) if e.kind() == std::io::ErrorKind::BrokenPipe => Ok(()),
                result => result,
            }
        },
        async {
            stdout.take(MAX + 1).read_to_end(&mut bytes).await?;
            if bytes.len() > MAX as usize {
                return Err(std::io::Error::other("sandbox response exceeds 8 MiB"));
            }
            Ok(())
        }
    )?;
    let status = child.wait().await?;
    ensure!(status.success(), "sandbox workload exited with {status}");
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn an_admitted_cli_receives_data_and_returns_its_own_stdout() {
        let sandbox: hackman_task::policy::Sandbox = serde_json::from_value(json!({
            "source":{"template":"test"},"tasks":{"echo":{"program":"/bin/cat"}}
        }))
        .unwrap();
        assert!(sandbox.handler(None).is_none());
        assert!(sandbox.handler(Some("/bin/sh")).is_none());
        let workload = Workload {
            launch: sandbox.handler(Some("echo")).unwrap(),
            input: json!({"input":{"argv":["/bin/false"],"text":"$(exit 1)"}}),
        };
        let argv = workload.argv();
        assert_eq!(argv, ["/bin/cat"]);
        let mut cmd = Command::new(argv[0]);
        cmd.args(&argv[1..]);
        let bytes = exchange(cmd, &workload.input).await.unwrap();
        let result = workload.complete(&bytes).unwrap();
        assert_eq!(result["result"], "Succeeded");
        assert_eq!(
            serde_json::from_str::<Value>(result["outputs"]["result"].as_str().unwrap()).unwrap(),
            workload.input
        );
    }

    #[test]
    fn report_failures_keep_outputs_and_reject_contradictory_status() {
        let sandbox: hackman_task::policy::Sandbox = serde_json::from_value(json!({
            "source":{"template":"test"},"tasks":{"invoice":{"program":"/usr/bin/java","args":["-jar","/opt/report.jar"],"output":"report"}}
        })).unwrap();
        let job = Workload {
            launch: sandbox.handler(Some("invoice")).unwrap(),
            input: Value::Null,
        };
        assert_eq!(job.argv(), ["/usr/bin/java", "-jar", "/opt/report.jar"]);
        let report = job.complete(br#"{"status":"failure","message":"Account missing","outputs":{"partial":"row 1"}}"#).unwrap();
        assert_eq!(report["result"], "Failed");
        assert_eq!(report["outputs"]["partial"], "row 1");
        assert!(
            job.complete(br#"{"status":"success","message":"failed","outputs":{}}"#)
                .is_err()
        );
    }

    #[test]
    fn gateway_errors_give_actionable_guidance_without_echoing_input() {
        let message = provisioning_error(
            "spec.environment\n │ contains newline or carriage return characters: private-value",
        )
        .0;
        assert!(message.contains("Sandbox profiles") && !message.contains("private-value"));
        assert!(
            provisioning_error("No space left on device")
                .0
                .contains("storage")
        );
        assert!(
            provisioning_error("unrecognized private-value")
                .0
                .contains("reference")
        );
    }
}
