//! The workflow-to-worker contract for a policy-bound sandbox task.
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};

pub const JOB_TYPE: &str = "hackman.task";
pub const POOL: &str = "openshell-ci";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Backend {
    Stock,
    Libkrun,
    OpenShell,
}

impl Backend {
    pub fn for_pool(pool: Option<&str>) -> Self {
        match pool {
            Some(name) if name.starts_with("openshell-") => Self::OpenShell,
            Some(name) if name.starts_with("libkrun-") => Self::Libkrun,
            _ => Self::Stock,
        }
    }
}
pub const RESULT_LIMIT: usize = 64 * 1024;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Task {
    pub service: String,
    pub input: serde_json::Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skills: Option<skills::Skills>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context: Option<OutputRef>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OutputRef {
    pub job: String,
    pub output: String,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TaskInput {
    pub task_id: String,
    pub input: serde_json::Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub context: Option<String>,
    #[serde(skip_serializing_if = "String::is_empty", default)]
    pub instructions: String,
}

#[derive(Debug, Serialize, Deserialize)]
pub enum Invocation {
    Ready { service: String, payload: TaskInput },
    MissingContext,
}

pub fn valid_service(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 128
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
}

impl Task {
    pub fn validate(&self) -> Result<()> {
        ensure!(valid_service(&self.service), "invalid task service name");
        let instructions = self
            .skills
            .as_ref()
            .map_or(0, skills::Skills::maximum_instruction_bytes);
        ensure!(
            serde_json::to_vec(&self.input)?.len() + instructions <= 4 * 1024 * 1024,
            "task input and published instructions exceed 4 MiB"
        );
        if let Some(source) = &self.context {
            ensure!(
                !source.job.is_empty() && !source.output.is_empty(),
                "task context requires a job and an output"
            );
        }
        Ok(())
    }
}
pub mod policy;
pub mod skills;
