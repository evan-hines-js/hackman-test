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
    pub skills: crate::skills::Skills,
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

/// Materialize one immutable Git publication. The host resolves repository names
/// within the tenant and supplies its authenticated file reader.
impl Catalog {
    pub async fn publish<F: AsyncFn(&GitRevision, &str) -> Result<String>>(
        revision: GitRevision,
        read: F,
    ) -> Result<Self> {
        revision.validate()?;
        let raw = read(&revision, "hacksman.yaml").await?;
        ensure!(raw.len() <= 48 * 1024, "published catalog exceeds 48 KiB");
        let manifest = manifest(&raw)?;
        let mut skills = crate::skills::Skills {
            platform: manifest.labels,
            ..Default::default()
        };
        let mut size = raw.len();
        for (name, group) in manifest.skill_groups {
            let origin = group.repository.as_ref().unwrap_or(&revision);
            origin.validate()?;
            let mut files = BTreeMap::new();
            for path in group.files {
                ensure!(
                    path.len() <= 256
                        && path.ends_with(".md")
                        && path
                            .split('/')
                            .all(|p| valid_id(p) && !matches!(p, "." | ".."))
                        && !files.contains_key(&path),
                    "invalid or duplicate skill path"
                );
                let text = read(origin, &path).await?;
                size += text.len();
                ensure!(size <= 48 * 1024, "published catalog exceeds 48 KiB");
                files.insert(path, text);
            }
            skills.groups.insert(
                name,
                crate::skills::Group {
                    selector: group.selector,
                    files,
                },
            );
        }
        let catalog = Self {
            publication: Some(revision),
            skills,
            sources: manifest.sources,
        };
        catalog.validate()?;
        Ok(catalog)
    }
}

/// The search guest receives descriptions and authorized snapshots. Its image and
/// OpenShell profile supply tools and credentials.
#[derive(Clone, Serialize)]
pub struct Context {
    instructions: String,
    evidence: Evidence,
}
#[derive(Clone, Serialize, Default)]
struct Evidence {
    sources: BTreeMap<String, Vec<Document>>,
    tool_sources: BTreeMap<String, String>,
}
impl Context {
    pub fn resolve(
        catalog: &Catalog,
        admission: &playlet::policy::Admission,
        mut snapshot: impl FnMut(&str, Option<&str>) -> Result<Vec<Document>>,
    ) -> Result<Self> {
        catalog.validate()?;
        let mut evidence = Evidence::default();
        for (name, source) in &catalog.sources {
            match source {
                Source::AgentTool { description } => {
                    evidence
                        .tool_sources
                        .insert(name.clone(), description.clone());
                }
                Source::Documents { records } => {
                    evidence.sources.insert(name.clone(), records.clone());
                }
                Source::Connection {
                    endpoint,
                    secret_bundle,
                } => {
                    let records = snapshot(endpoint, secret_bundle.as_deref())?;
                    validate_records(&records)?;
                    evidence.sources.insert(name.clone(), records);
                }
            }
        }
        Ok(Self {
            instructions: catalog.skills.instructions(admission),
            evidence,
        })
    }
    pub(crate) fn question(&self, question: &str) -> serde_json::Value {
        serde_json::json!({"prompt":question,"evidence":self.evidence,"instructions":self.instructions})
    }
}

impl GitRevision {
    fn validate(&self) -> Result<()> {
        ensure!(
            valid_id(&self.connection)
                && self.commit.len() == 40
                && self.commit.bytes().all(|b| b.is_ascii_hexdigit()),
            "select a Git connection and full commit SHA"
        );
        Ok(())
    }
}
