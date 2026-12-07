//! Execute one workload in an operator-configured OpenShell sandbox.
use crate::job::CommandHost;
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};

pub enum Workload {
    Workflow(Value),
    Agent(brokkr_agent::AgentInput),
}

impl Workload {
    fn complete(&self, response: Value) -> Result<Value> {
        match self {
            Self::Workflow(_) => {
                ensure!(
                    response["done"] == true && response["records"].is_array(),
                    "incomplete guest result"
                );
                Ok(response)
            }
            Self::Agent(_) if response == json!({"configuration_error": "missing_model"}) => {
                Ok(json!({
                    "result":"Failed","outputs":{},"records":[],
                    "issues":[{"type":"error","message":"Choose a provider/model in the agent profile’s OpenCode configuration, then retry."}]
                }))
            }
            Self::Agent(input) if input.search.is_some() => {
                crate::search_result::complete(response)
            }
            Self::Agent(_) => {
                let text = response["result"]
                    .as_str()
                    .context("missing agent result")?;
                ensure!(
                    !text.is_empty() && text.len() <= brokkr_agent::RESULT_LIMIT,
                    "invalid agent result size"
                );
                Ok(json!({"result":"Succeeded","outputs":{"result":text},"records":[]}))
            }
        }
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

pub async fn run(
    worker: &str,
    job: &Value,
    workload: Workload,
    profile: brokkr_agent::policy::WorkerProfile,
    log: &crate::JobLog,
) -> Result<Value> {
    let task_id = crate::string(job, "jobId")?.to_owned();
    let seconds = job["brokkrTimeoutSeconds"]
        .as_u64()
        .context("missing job timeout")?;
    let timeout = u32::try_from(seconds)?
        .try_into()
        .context("invalid job timeout")?;
    let executor = playlet::Executor::new(
        profile.into_governance(worker)?,
        worker.to_owned(),
        timeout,
        "openshell".into(),
        playlet::GatewayTarget::from_env()?,
    )?;
    let log = log.clone();
    let service = match &workload {
        Workload::Workflow(_) => "workflow",
        Workload::Agent(_) => "agent",
    };
    let session_id = task_id.clone();
    executor
        .attempt()
        .with_service(
            service,
            &session_id,
            move |event| {
                if let Some(activity) = event.strip_prefix("Workload progress ") {
                    let text = if service == "workflow" {
                        workflow_progress(activity)
                    } else {
                        activity_message(activity.as_bytes())
                    };
                    if let Some(text) = text {
                        log.write(text);
                    }
                } else {
                    log.write(event);
                }
            },
            move |session| Box::pin(async move {
                let response = match &workload {
                    Workload::Workflow(job) => crate::job::run_steps(session, &task_id, job, timeout).await?,
                    Workload::Agent(input) => session.call(&task_id, &json!(input), timeout, std::future::pending()).await?,
                };
                workload.complete(response).map_err(playlet::RunError::Output)
            }),
        )
        .await
        .map_err(|error| {
            if let playlet::ExecutionError::Run(playlet::RunError::Provision(_)) = &error {
                return anyhow::Error::new(StageError("OpenShell could not provision the sandbox. Give platform ops the reference below to inspect the gateway events.")).context(error);
            }
            anyhow::Error::new(error)
        })
}

fn workflow_progress(payload: &str) -> Option<String> {
    #[derive(serde::Deserialize)]
    #[serde(tag = "type", rename_all = "lowercase")]
    enum Event {
        Log { text: String },
        Started,
        Finished { state: String },
    }
    match serde_json::from_str(payload).ok()? {
        Event::Log { text } if text.len() <= 2048 => Some(text.trim_end().to_owned()),
        Event::Started => Some("Step started".into()),
        Event::Finished { state }
            if matches!(
                state.as_str(),
                "Succeeded" | "Failed" | "Skipped" | "SucceededWithIssues" | "Canceled"
            ) =>
        {
            Some(format!("Step finished ({state})"))
        }
        _ => None,
    }
}

fn activity_message(line: &[u8]) -> Option<String> {
    let payload = std::str::from_utf8(line.strip_prefix(b"@agent ")?)
        .ok()?
        .trim_end();
    if payload == "turn" {
        return Some("Agent started an inference turn.".into());
    }
    let (event, tool) = payload.split_once(' ').unwrap_or((payload, ""));
    if tool.len() > 80
        || !tool
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"_.-".contains(&c))
    {
        return None;
    }
    match (event, tool) {
        ("tool-completed", "") => Some("Agent completed a tool call.".into()),
        ("tool-failed", "") => Some("A tool call failed.".into()),
        ("tool-completed", name) => Some(format!("Tool completed: {name}")),
        ("tool-failed", name) => Some(format!("Tool failed: {name}")),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn activity_only_accepts_tool_identifiers_and_known_events() {
        assert_eq!(
            activity_message(b"@agent tool-failed records.lookup\n").as_deref(),
            Some("Tool failed: records.lookup")
        );
        for line in [
            b"@agent tool-completed lookup {secret}\n".as_slice(),
            b"@agent reasoning secret\n",
            b"{\"result\":\"agent turn\"}",
        ] {
            assert!(activity_message(line).is_none());
        }
    }

    #[test]
    fn only_workflow_log_and_lifecycle_frames_reach_the_feed() {
        assert_eq!(
            workflow_progress(r#"{"type":"log","channel":"stdout","text":"building"}"#).as_deref(),
            Some("building")
        );
        assert_eq!(
            workflow_progress(r#"{"type":"finished","state":"Succeeded"}"#).as_deref(),
            Some("Step finished (Succeeded)")
        );
        for frame in [
            r#"{"outputs":{"secret":"value"}}"#,
            r#"{"type":"finished","state":"operator-input"}"#,
            "@agent turn",
        ] {
            assert!(workflow_progress(frame).is_none());
        }
    }
}
