//! Execute one workload in an operator-configured OpenShell sandbox.
use anyhow::{Context, Result, ensure};
use brokkr_agent::policy::Admission;
use serde_json::{Value, json};
use std::{process::Stdio, time::Duration};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    process::Command,
};

pub struct OpenShell {
    pub image: String,
}

pub enum Workload {
    Workflow(Value),
    Agent(brokkr_agent::AgentInput),
}

impl Workload {
    fn command(&self) -> (&'static str, Value) {
        match self {
            Self::Workflow(body) => ("/opt/brokkr/job.mjs", body.clone()),
            Self::Agent(input) => ("/opt/brokkr/agent.mjs", json!(input)),
        }
    }

    fn complete(&self, response: Value) -> Result<Value> {
        match self {
            Self::Workflow(_) => {
                ensure!(
                    response["done"] == true && response["records"].is_array(),
                    "incomplete guest result"
                );
                Ok(response)
            }
            Self::Agent(_) => agent_result(response),
        }
    }
}

fn agent_result(response: Value) -> Result<Value> {
    let mut outputs = json!({});
    if let Some(budget) = response.get("tool_budget") {
        let used = budget["used"].as_u64().context("missing tool call count")?;
        let limit = budget["limit"]
            .as_u64()
            .context("missing tool call limit")?;
        ensure!(used <= limit && limit <= 64, "invalid search tool budget");
        outputs["tool_calls_used"] = json!(used.to_string());
        outputs["tool_call_limit"] = json!(limit.to_string());
    }
    if let Some(reads) = response.get("evidence") {
        let encoded = serde_json::to_string(reads)?;
        ensure!(
            reads.is_array() && encoded.len() <= brokkr_agent::RESULT_LIMIT,
            "invalid evidence output"
        );
        outputs["source_reads"] = json!(encoded);
    }
    if let Some(notes) = response.get("limitations").and_then(Value::as_array) {
        let encoded = serde_json::to_string(notes)?;
        ensure!(
            notes.iter().all(Value::is_string) && encoded.len() <= brokkr_agent::RESULT_LIMIT,
            "invalid evidence notes"
        );
        outputs["limitations"] = json!(encoded);
    }
    if let Some(count) = response["omitted_reads"].as_u64() {
        outputs["omitted_reads"] = json!(count.to_string());
    }
    if let Some(code) = response["error"].as_str() {
        if let Some(draft) = response["draft"].as_str() {
            ensure!(
                draft.len() <= brokkr_agent::RESULT_LIMIT,
                "invalid draft size"
            );
            outputs["draft"] = json!(draft);
        }
        let message = match code {
            "insufficient_source_evidence" => {
                "The answer cited a record outside the tool results. Open the saved source reads to check the citations and review the search skill."
            }
            "invalid_answer_format" => {
                "The model did not return the expected findings format. Check the model’s structured output against the records-v1 profile before retrying."
            }
            "evidence_too_large" => {
                "The tool results exceeded the 64 KiB evidence limit. Narrow the query or configure the source tool to return smaller pages."
            }
            "search_stalled" => {
                "Search stopped with unused tool calls. Inspect the saved draft and reads, then check tool discovery and the model’s tool-calling behavior before retrying."
            }
            "invalid_search_budget" => {
                "Set HACKMAN_SEARCH_TOOL_BUDGET in the search profile to an integer from 0 through 64."
            }
            "agent_interrupted" => {
                "OpenCode stopped before completing the investigation. Check the model endpoint and tool availability. Saved work is shown below when available."
            }
            "answer_too_large" => {
                "The answer exceeded 64 KiB. Inspect the saved draft or queue a narrower question."
            }
            _ => anyhow::bail!("unrecognized guest error code"),
        };
        return Ok(json!({"result":"Failed","outputs":outputs,"records":[],
                        "issues":[{"type":"error","message":message}]}));
    }
    let text = response["result"]
        .as_str()
        .context("missing agent result")?;
    ensure!(
        !text.is_empty() && text.len() <= brokkr_agent::RESULT_LIMIT,
        "invalid agent result size"
    );
    outputs["result"] = json!(text);
    Ok(json!({"result":"Succeeded","outputs":outputs,"records":[]}))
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
        "OpenShell rejected a multiline environment variable. In Platform → Agent profiles, put each environment value on one line, save the profile, and queue the search again."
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
        workload: Workload,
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
            .unwrap_or(360 * 60)
            .clamp(1, 43200 * 60);
        // The gateway also reaps detached workloads when the listener dies mid-request.
        let mut create = self.cli();
        let policy = nonce.path().join("policy.yaml");
        std::fs::write(&policy, serde_json::to_vec(&admission.sandbox.policy)?)?;
        configure(&mut create, &name, &policy, &self.image, admission, ttl);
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
        log.write(match &workload {
            Workload::Agent(_) => "Sandbox ready. Starting OpenCode with the configured model.",
            Workload::Workflow(_) => "Sandbox ready. Running workflow steps.",
        });
        let (program, input) = workload.command();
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
            "/usr/local/bin/node",
            program,
            "--stdin",
        ]);
        let result = exchange(exec, &input).await.context(StageError(
            "The sandbox did not return a result. Ask platform ops to check the guest command and its exit status in the worker log.",
        ));
        cleanup
            .remove()
            .await
            .context(StageError("OpenShell could not remove the sandbox. Ask platform ops to check the gateway and confirm the VM was reaped."))?;
        let response = result?;
        let result = workload.complete(response).context(StageError(
            "The sandbox returned an invalid result. Ask platform ops to check the guest image against the worker result format.",
        ))?;
        log.write("Sandbox finished and was removed.");
        Ok(result)
    }
}

fn configure(
    create: &mut Command,
    name: &str,
    policy: &std::path::Path,
    image: &str,
    admission: &Admission,
    ttl: u64,
) {
    let config = &admission.sandbox;
    create
        .args(["create", "--name", name, "--policy"])
        .arg(policy)
        .args(["--detach", "--no-keep", "--no-auto-providers"]);
    if let Some(template) = &config.template {
        create.arg(format!("--template={template}"));
    } else if let Some(archive) = &config.rootfs_archive {
        create.arg(format!("--from=/usr/local/share/brokkr/{archive}"));
    } else {
        create.arg(format!(
            "--from={}",
            config.image.as_deref().unwrap_or(image)
        ));
    }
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
    create.arg("--");
    if config.command.is_empty() {
        create.args(["/bin/sleep", &ttl.to_string()]);
    } else {
        create.args(&config.command);
    }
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

async fn exchange(mut cmd: Command, input: &Value) -> Result<Value> {
    let body = serde_json::to_vec(input)?;
    ensure!(body.len() <= 4 * 1024 * 1024, "sandbox input exceeds 4 MiB");
    let mut child = cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).spawn()?;
    let mut stdin = child.stdin.take().context("OpenShell stdin")?;
    let stdout = child.stdout.take().context("OpenShell stdout")?;
    let mut bytes = Vec::new();
    const MAX: u64 = 8 * 1024 * 1024;
    tokio::try_join!(
        async move {
            stdin.write_all(&body).await?;
            stdin.shutdown().await
        },
        async {
            stdout.take(MAX + 1).read_to_end(&mut bytes).await?;
            if bytes.len() > MAX as usize {
                return Err(std::io::Error::other("sandbox response exceeds 8 MiB"));
            }
            Ok(())
        }
    )?;
    ensure!(child.wait().await?.success(), "OpenShell workload failed");
    serde_json::from_slice(&bytes).context("invalid sandbox response")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gateway_errors_give_actionable_guidance_without_echoing_input() {
        let message = provisioning_error(
            "spec.environment\n │ contains newline or carriage return characters: private-value",
        )
        .0;
        assert!(message.contains("Agent profiles") && !message.contains("private-value"));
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
