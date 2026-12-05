//! Artifact manifests are tenant/run scoped. Blob bytes enter storage before
//! their hashes enter a fact. A finalized manifest references immutable chunks.
use anyhow::{Context, Result, ensure};
use held_size::HeldSize;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

const MAX_BLOCKS: usize = 8192;
#[derive(Default, Clone, Debug, Serialize, Deserialize, HeldSize)]
pub struct Catalog {
    pub entries: BTreeMap<String, Artifact>,
    generation: u64,
}
#[derive(Clone, Debug, Serialize, Deserialize, HeldSize)]
pub struct Artifact {
    pub id: i64,
    pub producer: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub store: Option<String>,
    pub created_ms: i64,
    pub expires_ms: Option<i64>,
    staged: BTreeMap<String, Chunk>,
    pub manifest: Option<Vec<Chunk>>,
    pub digest: Option<String>,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, HeldSize)]
pub struct Chunk {
    pub sha: String,
    pub bytes: u64,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum Write {
    Create {
        expires_ms: Option<i64>,
    },
    Stage {
        id: i64,
        block: String,
        chunk: Chunk,
    },
    Commit {
        id: i64,
        blocks: Vec<String>,
    },
    Put {
        id: i64,
        chunk: Chunk,
    },
    Finalize {
        id: i64,
        manifest: Vec<Chunk>,
        sha: String,
    },
    Delete {
        id: i64,
    },
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum Change {
    Created {
        id: i64,
        producer: usize,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        store: Option<String>,
        at: i64,
        expires_ms: Option<i64>,
    },
    Staged {
        block: String,
        chunk: Chunk,
    },
    Committed(Vec<Chunk>),
    Finalized(String),
    Deleted,
}
impl Artifact {
    pub fn visible(&self, now: i64) -> bool {
        self.digest.is_some() && self.expires_ms.is_none_or(|t| now < t)
    }
    pub fn bytes(&self) -> u64 {
        self.manifest.iter().flatten().map(|p| p.bytes).sum()
    }
}
impl Catalog {
    pub fn write(
        &self,
        run: &str,
        producer: usize,
        name: &str,
        op: &Write,
        now: i64,
        store: Option<&str>,
    ) -> Result<(i64, Option<Change>)> {
        ensure!(
            !name.trim().is_empty() && name.len() <= 255 && !name.chars().any(char::is_control),
            "invalid artifact name"
        );
        let existing = self.entries.get(name);
        if let Write::Create { expires_ms } = op {
            if let Some(a) = existing {
                ensure!(
                    a.producer == producer && a.digest.is_none() && a.expires_ms == *expires_ms,
                    "artifact already exists"
                );
                return Ok((a.id, None));
            }
            ensure!(
                self.entries.len() < 500 && expires_ms.is_none_or(|t| t > now),
                "artifact limit or invalid expiry"
            );
            let hash =
                brando_crypto::sha256(format!("{run}/artifact/{}", self.generation).as_bytes());
            let id = 1 + hash[..6].iter().fold(0_i64, |n, b| n * 256 + i64::from(*b));
            return Ok((
                id,
                Some(Change::Created {
                    id,
                    producer,
                    store: store.map(str::to_owned),
                    at: now,
                    expires_ms: *expires_ms,
                }),
            ));
        }
        let a = existing.context("unknown artifact")?;
        ensure!(a.expires_ms.is_none_or(|t| now < t), "artifact expired");
        let (id, change) = match op {
            Write::Delete { id } => (*id, Some(Change::Deleted)),
            Write::Finalize { id, manifest, sha } => {
                ensure!(
                    a.producer == producer && a.manifest.as_ref() == Some(manifest),
                    "artifact manifest changed"
                );
                ensure!(
                    sha.len() == 64 && sha.bytes().all(|b| b.is_ascii_hexdigit()),
                    "invalid artifact digest"
                );
                if let Some(digest) = &a.digest {
                    ensure!(digest == sha, "artifact already finalized");
                }
                (
                    *id,
                    a.digest.is_none().then(|| Change::Finalized(sha.clone())),
                )
            }
            Write::Stage { id, block, chunk } => {
                writable(a, producer)?;
                ensure!(
                    !block.is_empty()
                        && block.len() <= 128
                        && (a.staged.contains_key(block) || a.staged.len() < MAX_BLOCKS),
                    "invalid artifact block"
                );
                (
                    *id,
                    Some(Change::Staged {
                        block: block.clone(),
                        chunk: chunk.clone(),
                    }),
                )
            }
            Write::Put { id, chunk } => {
                writable(a, producer)?;
                (*id, Some(Change::Committed(vec![chunk.clone()])))
            }
            Write::Commit { id, blocks } => {
                writable(a, producer)?;
                ensure!(blocks.len() <= MAX_BLOCKS, "too many artifact blocks");
                let parts = blocks
                    .iter()
                    .map(|b| a.staged.get(b).cloned().context("missing artifact block"))
                    .collect::<Result<Vec<_>>>()?;
                (*id, Some(Change::Committed(parts)))
            }
            Write::Create { .. } => anyhow::bail!("unexpected create"),
        };
        ensure!(id == a.id, "artifact identity changed");
        Ok((id, change))
    }
    pub fn fold(&mut self, name: &str, change: &Change) {
        if let Change::Created {
            id,
            producer,
            store,
            at,
            expires_ms,
        } = change
        {
            self.generation += 1;
            self.entries.insert(
                name.into(),
                Artifact {
                    id: *id,
                    producer: *producer,
                    store: store.clone(),
                    created_ms: *at,
                    expires_ms: *expires_ms,
                    staged: BTreeMap::new(),
                    manifest: None,
                    digest: None,
                },
            );
            return;
        }
        let Some(a) = self.entries.get_mut(name) else {
            return;
        };
        match change {
            Change::Staged { block, chunk } => {
                a.staged.insert(block.clone(), chunk.clone());
            }
            Change::Committed(parts) => a.manifest = Some(parts.clone()),
            Change::Finalized(sha) => {
                a.digest = Some(sha.clone());
                a.staged.clear();
            }
            Change::Deleted => {
                self.entries.remove(name);
            }
            Change::Created { .. } => {}
        }
    }
}
fn writable(a: &Artifact, producer: usize) -> Result<()> {
    ensure!(
        a.producer == producer && a.digest.is_none(),
        "artifact is immutable or owned by another job"
    );
    Ok(())
}
