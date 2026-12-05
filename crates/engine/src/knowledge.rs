//! Organization-owned sources and instructions for a bounded knowledge search.
pub const SEARCH_SERVICE: &str = "knowledge-search";

use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Catalog {
    pub publication: Option<GitRevision>,
    #[serde(default)]
    pub skills: hackman_task::skills::Skills,
    pub sources: BTreeMap<String, Source>,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GitRevision {
    pub connection: String,
    pub commit: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    #[serde(default)]
    pub labels: BTreeMap<String, String>,
    #[serde(default)]
    pub skill_groups: BTreeMap<String, SkillFiles>,
    pub sources: BTreeMap<String, Source>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SkillFiles {
    pub repository: Option<GitRevision>,
    pub selector: BTreeMap<String, String>,
    pub files: Vec<String>,
}
pub fn manifest(yaml: &str) -> Result<Manifest> {
    Ok(serde_yaml::from_str(yaml)?)
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum Source {
    AgentTool {
        description: String,
    },
    Documents {
        records: Vec<Document>,
    },
    Connection {
        endpoint: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        secret_bundle: Option<String>,
    },
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Document {
    pub id: String,
    pub title: String,
    pub text: String,
}

pub fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-' | b'.' | b':'))
}

pub fn validate_records(records: &[Document]) -> Result<()> {
    let mut ids = BTreeSet::new();
    for doc in records {
        ensure!(
            valid_id(&doc.id) && ids.insert(&doc.id),
            "records require unique IDs within their source"
        );
        ensure!(
            !doc.title.trim().is_empty() && !doc.text.trim().is_empty(),
            "each record needs a title and text"
        );
    }
    Ok(())
}

impl Catalog {
    pub fn validate(&self) -> Result<()> {
        ensure!(
            serde_json::to_vec(self)?.len() <= 48 * 1024,
            "knowledge configuration exceeds 48 KiB"
        );
        for (id, group) in &self.skills.groups {
            ensure!(
                valid_id(id) && !group.files.is_empty(),
                "each skill group needs an ID and Markdown files"
            );
            group.validate_selector()?;
        }
        for (id, source) in &self.sources {
            ensure!(valid_id(id), "invalid source ID");
            match source {
                Source::AgentTool { description } => ensure!(
                    !description.trim().is_empty(),
                    "describe the agent tool source"
                ),
                Source::Documents { records } => validate_records(records)?,
                Source::Connection {
                    endpoint,
                    secret_bundle,
                } => ensure!(
                    valid_id(endpoint) && secret_bundle.as_ref().is_none_or(|b| valid_id(b)),
                    "invalid endpoint or secret bundle name"
                ),
            }
        }
        Ok(())
    }
}
