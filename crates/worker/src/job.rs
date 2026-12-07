//! Schedule workflow steps within one admitted service session.
use anyhow::{Context, Result};
use futures_util::{FutureExt, StreamExt, future::BoxFuture, stream::FuturesUnordered};
use playlet::RunError as Fault;
use serde_json::{Value, json};
use std::{collections::BTreeMap, future::pending, num::NonZeroU32, sync::Arc};
use tokio::sync::{Semaphore, oneshot};

#[derive(serde::Serialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
enum JobCommand {
    Prepare,
    Step { index: usize },
    Timeout { index: usize },
    Cancel { index: usize },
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

pub(crate) trait CommandHost: Sync {
    fn call(
        &self,
        id: &str,
        request: &Value,
        timeout: NonZeroU32,
        stop: impl Future<Output = ()> + Send,
    ) -> impl Future<Output = Result<Value, Fault>> + Send;
}

impl CommandHost for playlet::ServiceSession {
    async fn call(
        &self,
        id: &str,
        request: &Value,
        timeout: NonZeroU32,
        stop: impl Future<Output = ()> + Send,
    ) -> Result<Value, Fault> {
        let report = self.execute_until(id, request, timeout, stop).await?.report;
        if report.failure_message().is_some() {
            return Err(Fault::Output(anyhow::anyhow!("sandbox task failed")));
        }
        report
            .data()
            .cloned()
            .context("missing sandbox result")
            .map_err(Fault::Output)
    }
}

pub(crate) async fn run_steps(
    session: &playlet::ServiceSession,
    id: &str,
    job: &Value,
    timeout: NonZeroU32,
) -> Result<Value, Fault> {
    Coordinator {
        host: session,
        id,
        job,
        timeout,
    }
    .run()
    .await
}

struct Coordinator<'a, H> {
    host: &'a H,
    id: &'a str,
    job: &'a Value,
    timeout: NonZeroU32,
}

struct Background {
    cancel: Option<oneshot::Sender<()>>,
    result: oneshot::Receiver<Result<Value, Fault>>,
}

type Active = BTreeMap<usize, Background>;

async fn join_steps(
    active: &mut Active,
    indices: Vec<usize>,
    cancel: bool,
) -> Result<Vec<Value>, Fault> {
    let mut replies = Vec::new();
    for index in indices {
        if let Some(mut step) = active.remove(&index) {
            if cancel && let Some(signal) = step.cancel.take() {
                let _ = signal.send(());
            }
            replies.push(step);
        }
    }
    let mut joined = Vec::new();
    for step in replies {
        let value = step
            .result
            .await
            .context("background command lost its result")
            .map_err(Fault::Unconfirmed)??;
        joined.push(value);
    }
    Ok(joined)
}

impl<H: CommandHost> Coordinator<'_, H> {
    async fn call(
        &self,
        phase: JobCommand,
        state: &Value,
        joined: &[Value],
        stop: impl Future<Output = ()> + Send,
    ) -> Result<Value, Fault> {
        let steps = self.job["steps"]
            .as_array()
            .context("missing job steps")
            .map_err(Fault::Dispatch)?;
        let limit = phase
            .timeout(steps, self.timeout)
            .map_err(Fault::Dispatch)?;
        let key = match phase {
            JobCommand::Prepare => "prepare".to_string(),
            JobCommand::Step { index } => index.to_string(),
            JobCommand::Cancel { index } => format!("{index}/cancel"),
            JobCommand::Timeout { index } => format!("{index}/timeout"),
            JobCommand::Finish => "finish".to_string(),
        };
        let request = json!({"job":self.job,"command":phase,"state":state,"joined":joined});
        self.host
            .call(&format!("{}/{key}", self.id), &request, limit, stop)
            .await
    }

    async fn step(
        &self,
        index: usize,
        state: &Value,
        joined: &[Value],
        stop: impl Future<Output = ()> + Send,
    ) -> Result<Value, Fault> {
        match self
            .call(JobCommand::Step { index }, state, joined, stop)
            .await
        {
            Err(Fault::CommandTimedOut) => {
                self.call(JobCommand::Timeout { index }, state, joined, pending())
                    .await
            }
            Err(Fault::CommandCanceled) => {
                self.call(JobCommand::Cancel { index }, state, joined, pending())
                    .await
            }
            result => result,
        }
    }

    fn background<'s>(
        &'s self,
        index: usize,
        input: Arc<Value>,
        slots: &'s Semaphore,
    ) -> (Background, BoxFuture<'s, ()>) {
        let (cancel, stop) = oneshot::channel();
        let (reply, result) = oneshot::channel();
        let task = async move {
            let cancelled = stop.map(|_| ());
            tokio::pin!(cancelled);
            let returned = tokio::select! {
                biased;
                () = &mut cancelled => self.call(JobCommand::Cancel { index }, &input, &[], pending()).await,
                permit = slots.acquire() => {
                    let _permit = permit.expect("coordinator owns semaphore");
                    self.step(index, &input, &[], cancelled).await
                }
            };
            let _ = reply.send(returned.and_then(|r| field(r, "completion")));
        };
        (
            Background {
                cancel: Some(cancel),
                result,
            },
            task.boxed(),
        )
    }

    async fn run(&self) -> Result<Value, Fault> {
        let steps = self.job["steps"]
            .as_array()
            .context("missing job steps")
            .map_err(Fault::Dispatch)?;
        let slots = Semaphore::new(10);
        let mut running = FuturesUnordered::new();
        let mut active = Active::new();
        let prepared = self
            .call(JobCommand::Prepare, &Value::Null, &[], pending())
            .await?;
        let mut state = Arc::new(field(prepared, "state")?);
        for (index, step) in steps.iter().enumerate() {
            if step["background"] == true {
                let (handle, command) = self.background(index, Arc::clone(&state), &slots);
                active.insert(index, handle);
                running.push(command);
                continue;
            }
            let indices = match step["controlType"].as_str() {
                Some("wait-all") => active.keys().copied().collect(),
                Some("wait" | "cancel") => step["stepIds"]
                    .as_array()
                    .context("missing control step targets")
                    .map_err(Fault::Dispatch)?
                    .iter()
                    .filter_map(|target| {
                        active
                            .keys()
                            .copied()
                            .find(|i| steps[*i]["contextName"] == *target)
                    })
                    .collect(),
                _ => Vec::new(),
            };
            let join = join_steps(&mut active, indices, step["controlType"] == "cancel");
            let joined = concurrently(&mut running, join).await?;
            let next =
                concurrently(&mut running, self.step(index, &state, &joined, pending())).await?;
            state = Arc::new(field(next, "state")?);
        }
        let all = active.keys().copied().collect();
        let joined = concurrently(&mut running, join_steps(&mut active, all, false)).await?;
        self.call(JobCommand::Finish, &state, &joined, pending())
            .await
    }
}

// Poll every background command while a foreground command or a join is in progress.
// All futures borrow the admitted session and end before its sandbox is released.
async fn concurrently<T>(
    running: &mut FuturesUnordered<BoxFuture<'_, ()>>,
    foreground: impl Future<Output = T>,
) -> T {
    tokio::pin!(foreground);
    loop {
        tokio::select! {
            value = &mut foreground => return value,
            _ = running.next(), if !running.is_empty() => {}
        }
    }
}

fn field(mut reply: Value, key: &str) -> Result<Value, Fault> {
    reply
        .get_mut(key)
        .filter(|value| value.is_object())
        .map(Value::take)
        .with_context(|| format!("missing command result {key}"))
        .map_err(Fault::Output)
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
}

#[cfg(test)]
#[path = "job_test.rs"]
mod guest_tests;
