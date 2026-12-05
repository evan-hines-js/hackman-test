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
    let mut variables = initial_variables(jobs.len())?;
    for (index, job) in jobs.iter().enumerate() {
        variables.merge(&binding(index)?.input(&serde_json::json!({"job":job,"event":event})));
    }
    Ok(Input::Start { variables })
}
