use crate::{
    Binding,
    policy::{Governance, Launch},
    sandbox::{Fault, OpenShell},
};
use anyhow::{Context, Result, ensure};
use niro::{
    engine::{Job, JobOutcome, Worker, Working},
    model::text::ErrorCode,
};
use std::{num::NonZeroU32, path::PathBuf, sync::Arc, time::Duration};
use tokio::sync::oneshot;

#[derive(Clone)]
pub struct Playlet {
    governance: Arc<Governance>,
    profile: String,
    timeout: NonZeroU32,
    gateway: OpenShell,
    registered_image: Option<String>,
}

impl Playlet {
    /// Configure one worker from trusted host settings. Niro owns dispatch and retries.
    pub fn new(
        governance: Governance,
        profile: String,
        timeout: NonZeroU32,
        openshell: PathBuf,
    ) -> Result<Self> {
        ensure!(governance.has_worker(&profile), "unknown worker profile");
        Ok(Self {
            governance: Arc::new(governance),
            profile,
            timeout,
            gateway: OpenShell(openshell),
            registered_image: None,
        })
    }

    /// Create a task-local binding. Shared profiles and other concurrent jobs are untouched.
    pub fn with_image(&self, image: &str, paths: &[&str]) -> Result<Self> {
        let mut bound = self.clone();
        Arc::make_mut(&mut bound.governance).bind_image(&bound.profile, image, paths)?;
        bound.registered_image = Some(image.into());
        Ok(bound)
    }

    fn prepare(&self, job: &Job) -> Result<(Launch, Binding, Vec<u8>)> {
        let launch = self
            .governance
            .admit(&self.profile)?
            .into_launch(job.job.as_str())?;
        let (activity, _) = job
            .task
            .opened(&job.instance)
            .context("task does not belong to this instance")?;
        let binding = Binding::new(activity.node())?;
        let body = binding.body(job)?;
        Ok((launch, binding, body))
    }
}

impl Worker for Playlet {
    fn work<'a>(&'a self, job: &'a Job) -> Working<'a> {
        Box::pin(self.work_with_progress(job, |_| {}))
    }
}

impl Playlet {
    /// Report observed lifecycle transitions for this invocation, including teardown.
    pub async fn work_with_progress(
        &self,
        job: &Job,
        progress: impl Fn(&str) + Send + Sync + 'static,
    ) -> JobOutcome {
        let (launch, binding, body) = match self.prepare(job) {
            Ok(ready) => ready,
            Err(e) => {
                eprintln!("task={} admission refused: {e:#}", job.task.as_str());
                return JobOutcome::Refused;
            }
        };
        let name = OpenShell::sandbox_name();
        let task = job.task.clone();
        let seconds = self.timeout.get();
        let gateway = self.gateway.clone();
        let image = self.registered_image.clone();
        // Dropping the worker future closes the receiver. The owner of the sandbox
        // survives long enough to stop the CLI and request deletion.
        let (mut tx, rx) = oneshot::channel();
        tokio::spawn(async move {
            let result = tokio::select! {
                _ = tx.closed() => None,
                result = tokio::time::timeout(Duration::from_secs(seconds.into()), gateway.execute(&name,launch,body,seconds,image.as_deref(), &progress)) => Some(result),
            };
            progress("Releasing sandbox");
            let deletion_acknowledged = gateway.request_deletion(&name).await;
            if !deletion_acknowledged {
                eprintln!(
                    "task={} sandbox={name} deletion request unconfirmed; inspect the gateway and remove the sandbox before resolving the incident",
                    task.as_str()
                );
            }
            let outcome = match (deletion_acknowledged, result) {
                (true, Some(Ok(Ok(report)))) => binding.completed(report),
                (true, Some(Ok(Err(fault)))) => fault.outcome(task.as_str(), &name),
                (_, Some(Err(_))) => {
                    eprintln!(
                        "task={} sandbox={name} playlet_deadline: reached {seconds}s; reconcile task effects before resolving the incident",
                        task.as_str()
                    );
                    JobOutcome::Uncertain
                }
                _ => JobOutcome::Uncertain,
            };
            let _ = tx.send(outcome);
        });
        rx.await.unwrap_or(JobOutcome::Uncertain)
    }
}
impl Fault {
    fn outcome(self, task: &str, sandbox: &str) -> JobOutcome {
        let (code, reason) = match self {
            Self::Provision(e) => ("playlet_provision", e),
            Self::Dispatch(e) => ("playlet_dispatch", e),
            Self::Unconfirmed(e) => {
                eprintln!(
                    "task={task} sandbox={sandbox} playlet_unconfirmed: {e:#}. Reconcile external effects using the task ID before resolving the Niro incident."
                );
                return JobOutcome::Uncertain;
            }
            Self::Output(e) => ("playlet_invalid_output", e),
        };
        eprintln!("task={task} sandbox={sandbox} {code}: {reason:#}");
        JobOutcome::Failed {
            code: ErrorCode::new(code).expect("fixed BPMN error code"),
        }
    }
}
