//! Niro inputs used by the queue and the replay scenarios.
use anyhow::Result;
use niro::{
    engine::Input,
    model::{
        text::{Activity, ElementId, VariableName},
        value::{Value, Variables},
    },
};

pub fn activity(job: usize) -> Result<Activity> {
    Ok(Activity::first(ElementId::new(format!("job{job}"))?))
}

pub fn result_variables(job: usize, success: bool) -> Result<Variables> {
    Ok(Variables::new().with(
        VariableName::new(format!("ok{job}"))?,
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
