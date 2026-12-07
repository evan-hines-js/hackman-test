//! Execute one workload in an operator-configured OpenShell sandbox.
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
                    Workload::Workflow(job) => run_steps(session, &task_id, job, timeout).await?,
                    Workload::Agent(input) => command(session, &task_id, &json!(input), timeout).await?,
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

#[derive(serde::Serialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
enum JobCommand {
    Prepare,
    Step { index: usize },
    Timeout { index: usize },
    Finish,
}

impl JobCommand {
    fn timeout(
        &self,
        steps: &[Value],
        job_timeout: std::num::NonZeroU32,
    ) -> Result<std::num::NonZeroU32> {
        let Self::Step { index } = self else {
            return Ok(job_timeout);
        };
        let Some(value) = steps[*index].get("timeoutInMinutes") else {
            return Ok(job_timeout);
        };
        let minutes: std::num::NonZeroU32 =
            serde_json::from_value(value.clone()).context("invalid step timeout")?;
        Ok(minutes
            .saturating_mul(std::num::NonZeroU32::new(60).unwrap())
            .min(job_timeout))
    }
}

async fn run_steps(
    session: &mut playlet::ServiceSession,
    id: &str,
    job: &Value,
    timeout: std::num::NonZeroU32,
) -> Result<Value, playlet::RunError> {
    let steps = job["steps"]
        .as_array()
        .context("missing job steps")
        .map_err(playlet::RunError::Dispatch)?;
    let mut state = Value::Null;
    let commands = std::iter::once(JobCommand::Prepare)
        .chain((0..steps.len()).map(|index| JobCommand::Step { index }));
    for (sequence, phase) in commands.enumerate() {
        let limit = phase
            .timeout(steps, timeout)
            .map_err(playlet::RunError::Dispatch)?;
        let request = json!({"job":job, "command":phase, "state":state});
        let call_id = format!("{id}/{sequence}");
        let mut reply = match (command(session, &call_id, &request, limit).await, phase) {
            (Err(playlet::RunError::CommandTimedOut), JobCommand::Step { index }) => {
                let record =
                    json!({"job":job, "command":JobCommand::Timeout { index }, "state":state});
                command(session, &format!("{call_id}/timeout"), &record, timeout).await?
            }
            (result, _) => result?,
        };
        state = reply
            .get_mut("state")
            .filter(|s| s.is_object())
            .map(Value::take)
            .context("missing job command state")
            .map_err(playlet::RunError::Output)?;
    }
    let finish = json!({"job":job, "command":JobCommand::Finish, "state":state});
    command(session, &format!("{id}/finish"), &finish, timeout).await
}

async fn command(
    session: &mut playlet::ServiceSession,
    id: &str,
    input: &Value,
    timeout: std::num::NonZeroU32,
) -> Result<Value, playlet::RunError> {
    let report = session.execute(id, input, timeout).await?.report;
    if report.failure_message().is_some() {
        return Err(playlet::RunError::Output(anyhow::anyhow!(
            "sandbox task failed"
        )));
    }
    report
        .data()
        .cloned()
        .context("missing sandbox result")
        .map_err(playlet::RunError::Output)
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
    fn host_caps_each_step_at_the_shorter_of_its_budget_and_the_job_lifetime() {
        let job = std::num::NonZeroU32::new(180).unwrap();
        for (step, seconds) in [
            (json!({}), 180),
            (json!({"timeoutInMinutes":1}), 60),
            (json!({"timeoutInMinutes":4294967295u32}), 180),
        ] {
            let steps = [step];
            assert_eq!(
                JobCommand::Step { index: 0 }
                    .timeout(&steps, job)
                    .unwrap()
                    .get(),
                seconds
            );
        }
        assert!(
            JobCommand::Step { index: 0 }
                .timeout(&[json!({"timeoutInMinutes":0})], job)
                .is_err()
        );
    }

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
