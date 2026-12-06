//! Niro bindings for expanded Actions jobs.
use anyhow::Result;
use niro::{
    engine::Input,
    model::{
        text::{Activity, ElementId},
        value::{Value, Variables},
    },
};

pub fn activity(job: usize) -> Result<Activity> {
    Ok(Activity::first(ElementId::new(format!("job{job}"))?))
}

pub fn result_variables(job: usize, success: bool) -> Result<Variables> {
    Ok(Variables::new().with(
        binding(job)?.success_variable().clone(),
        Value::Truth(success),
    ))
}

pub fn initial_variables(jobs: usize) -> Result<Variables> {
    let mut variables = Variables::new();
    for job in 0..jobs {
        variables.merge(&result_variables(job, false)?);
    }
    Ok(variables)
}

pub fn start(jobs: usize) -> Result<Input> {
    Ok(Input::Start {
        variables: initial_variables(jobs)?,
    })
}

pub fn complete(job: usize, success: bool) -> Result<Input> {
    Ok(Input::Complete {
        task: activity(job)?,
        variables: result_variables(job, success)?,
    })
}

pub(crate) fn binding(index: usize) -> Result<playlet::Binding> {
    playlet::Binding::new(activity(index)?.node())
}

/// Initialize each service node with its own job plan and the triggering event.
/// The host registers a profile-approved workload to interpret that plan.
pub(crate) fn submission(
    jobs: &[crate::workflow::JobSpec],
    event: &serde_json::Value,
) -> Result<Input> {
    let mut variables = Variables::new();
    for (index, job) in jobs.iter().enumerate() {
        variables.merge(&job_input(activity(index)?.node(), job, event)?);
    }
    Ok(Input::Start { variables })
}

/// Bind a job on the node that currently owns it, including after a diagram edit.
pub fn job_input(
    node: &ElementId,
    job: &crate::workflow::JobSpec,
    event: &serde_json::Value,
) -> Result<Variables> {
    let binding = playlet::Binding::new(node)?;
    let mut vars = binding.input(&serde_json::json!({"job":job,"event":event}));
    vars.merge(&Variables::new().with(binding.success_variable().clone(), Value::Truth(false)));
    Ok(vars)
}
