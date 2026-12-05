//! The workflow-to-worker contract for an agent service task.
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};

pub const JOB_TYPE: &str = "brokkr.agent";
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
pub struct AgentTask {
    pub prompt: String,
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

/// Only this value crosses the sandbox boundary.
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AgentInput {
    pub prompt: String,
    pub context: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub search: Option<SearchInput>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SearchInput {
    pub live: bool,
    pub snapshot_refs: Vec<String>,
}

/// Explicitly represents failure to resolve a required predecessor output.
#[derive(Debug, Serialize, Deserialize)]
pub enum AgentInvocation {
    Ready(AgentInput),
    MissingContext,
}

impl AgentTask {
    pub fn validate(&self) -> Result<()> {
        ensure!(
            !self.prompt.trim().is_empty() && self.prompt.len() <= RESULT_LIMIT,
            "agent prompt must contain 1 to 65536 bytes"
        );
        if let Some(skills) = &self.skills {
            ensure!(
                self.prompt.len() + 2 + skills.maximum_instruction_bytes() <= RESULT_LIMIT,
                "agent prompt and published instructions exceed 64 KiB"
            );
        }
        if let Some(source) = &self.context {
            ensure!(
                !source.job.is_empty() && !source.output.is_empty(),
                "agent context requires a job and an output"
            );
        }
        Ok(())
    }
}
pub mod policy;
pub mod skills;
