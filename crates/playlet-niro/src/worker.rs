use crate::Binding;
use anyhow::{Context, Result};
use niro::{
    engine::{Job, JobOutcome, Worker, Working},
    model::text::ErrorCode,
};
use playlet::{
    ExecutionError, ExecutionOutput, Executor, Invocation, RunError, constraints::Constraints,
    policy::Governance,
};
use std::{num::NonZeroU32, path::PathBuf};

/// Register this adapter for the Niro job types admitted by its executor.
#[derive(Clone)]
pub struct Playlet(Executor);
impl From<Executor> for Playlet {
    fn from(executor: Executor) -> Self {
        Self(executor)
    }
}
impl Playlet {
    pub fn new(
        governance: Governance,
        profile: String,
        timeout: NonZeroU32,
        openshell: PathBuf,
    ) -> Result<Self> {
        Executor::new(
            governance,
            profile,
            timeout,
            openshell,
            playlet::GatewayTarget::from_env()?,
        )
        .map(Self)
    }
    pub fn profile(&self) -> &str {
        self.0.profile()
    }
    pub fn policy_assignments(&self) -> Result<serde_json::Value> {
        self.0.policy_preview()
    }
    pub fn constrained(&self, constraints: Constraints) -> Result<Self> {
        self.0.clone().constrained(constraints).map(Self)
    }
    pub async fn invoke(
        &self,
        service: &str,
        task_id: &str,
        invocation: Invocation<'_>,
        progress: impl Fn(&str) + Send + Sync + 'static,
    ) -> Result<ExecutionOutput, JobOutcome> {
        self.0
            .attempt()
            .execute(service, task_id, invocation, progress)
            .await
            .map_err(|e| {
                eprintln!("task={task_id} {e}");
                let code = match e {
                    ExecutionError::Refused(_) => return JobOutcome::Refused,
                    ExecutionError::Run(RunError::Unconfirmed(_))
                    | ExecutionError::Cleanup { .. } => return JobOutcome::Uncertain,
                    ExecutionError::Run(RunError::CommandTimedOut) => "playlet_timeout",
                    ExecutionError::Run(RunError::CommandCanceled) => "playlet_canceled",
                    ExecutionError::Run(RunError::Provision(_)) => "playlet_provision",
                    ExecutionError::Run(RunError::Dispatch(_)) => "playlet_dispatch",
                    ExecutionError::Run(RunError::Output(_)) => "playlet_invalid_output",
                };
                JobOutcome::Failed {
                    code: ErrorCode::new(code).expect("fixed BPMN error code"),
                }
            })
    }
    fn input(job: &Job) -> Result<(Binding, serde_json::Value)> {
        let (activity, _) = job
            .task
            .opened(&job.instance)
            .context("task does not belong to this instance")?;
        let binding = Binding::new(activity.node())?;
        let input = binding
            .arguments(&job.variables)?
            .context("missing JSON task input")?;
        Ok((binding, input))
    }
    pub async fn work_with_progress(
        &self,
        job: &Job,
        progress: impl Fn(&str) + Send + Sync + 'static,
    ) -> JobOutcome {
        let (binding, input) = match Self::input(job) {
            Ok(prepared) => prepared,
            Err(e) => {
                eprintln!("task={} admission refused: {e:#}", job.task.as_str());
                return JobOutcome::Refused;
            }
        };
        match self
            .invoke(
                job.job.as_str(),
                job.task.as_str(),
                Invocation::Service(&input),
                progress,
            )
            .await
        {
            Ok(output) => binding.completed(output.report),
            Err(outcome) => outcome,
        }
    }
}
impl Worker for Playlet {
    fn work<'a>(&'a self, job: &'a Job) -> Working<'a> {
        Box::pin(self.work_with_progress(job, |_| {}))
    }
}
