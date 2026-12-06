//! Cache keys are shared across runs of one repository, ref and version.
//! The originating job owns each upload until the manifest is finalized.
use crate::{
    artifacts::{Artifact, Catalog, Change, Write},
    queue::{JobId, Run},
};
use anyhow::{Context, Result, ensure};
use held_size::HeldSize;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, Debug, Default, Serialize, Deserialize, HeldSize)]
pub struct Cache {
    pub entries: BTreeMap<String, Entry>,
}

#[derive(Clone, Debug, Serialize, Deserialize, HeldSize)]
pub struct Entry {
    pub owner: JobId,
    data: Catalog,
}

impl Entry {
    pub fn blob(&self) -> Option<&Artifact> {
        self.data.entries.get("cache")
    }
}

pub fn scope(run: &Run, version: &str, default_branch: bool) -> Result<String> {
    ensure!(
        !version.is_empty() && version.len() <= 128,
        "invalid cache version"
    );
    let event = run.event.tree()?;
    let repo = event["repo"]
        .as_str()
        .context("cache requires a repository")?
        .to_ascii_lowercase();
    let reference = if default_branch {
        format!(
            "refs/heads/{}",
            event["default_branch"]
                .as_str()
                .context("default branch unavailable")?
        )
    } else {
        event["ref"]
            .as_str()
            .context("cache requires a git ref")?
            .to_owned()
    };
    Ok(serde_json::to_string(&(repo, reference, version))?)
}

impl Cache {
    pub fn find(&self, key: &str, prefixes: &[String], now: i64) -> Option<(&String, &Entry)> {
        let exact = |key: &str| {
            self.entries
                .get_key_value(key)
                .filter(|(_, entry)| entry.blob().is_some_and(|b| b.visible(now)))
        };
        exact(key).or_else(|| {
            prefixes.iter().find_map(|prefix| {
                exact(prefix).or_else(|| {
                    self.entries
                        .iter()
                        .filter(|(key, entry)| {
                            key.starts_with(prefix) && entry.blob().is_some_and(|b| b.visible(now))
                        })
                        .max_by_key(|(_, entry)| entry.blob().map(|b| b.created_ms))
                })
            })
        })
    }

    pub fn write(
        &self,
        key: &str,
        owner: &JobId,
        op: &Write,
        now: i64,
        store: Option<&str>,
        owner_active: bool,
    ) -> Result<(i64, Option<Change>)> {
        ensure!(
            !key.is_empty() && key.len() <= 512 && !key.chars().any(char::is_control),
            "invalid cache key"
        );
        let entry = self.entries.get(key);
        let identity = serde_json::to_string(&(owner, key))?;
        if matches!(op, Write::Create { .. }) {
            if let Some(existing) = entry {
                let blob = existing.blob().context("missing cache metadata")?;
                if blob.visible(now) || (blob.digest.is_none() && owner_active) {
                    ensure!(
                        blob.digest.is_none() && existing.owner == *owner,
                        "cache key already reserved"
                    );
                    return Ok((blob.id, None));
                }
            }
            // Include the timestamp so an expired signed URL cannot authorize a new upload.
            return Catalog::default().write(
                &format!("{identity}/{now}"),
                owner.index,
                "cache",
                &Write::Create {
                    expires_ms: Some(now + 7 * 24 * 3600 * 1000),
                },
                now,
                store,
            );
        }
        let entry = entry.context("unknown cache key")?;
        ensure!(
            entry.owner == *owner && !matches!(op, Write::Delete { .. }),
            "cache upload owner mismatch"
        );
        entry
            .data
            .write(&identity, owner.index, "cache", op, now, store)
    }

    pub fn fold(&mut self, key: &str, owner: &JobId, change: &Change) {
        if let Change::Created { at, .. } = change {
            self.entries.retain(|_, e| {
                e.blob()
                    .is_some_and(|b| b.expires_ms.is_none_or(|t| *at < t))
            });
            self.entries.insert(
                key.into(),
                Entry {
                    owner: owner.clone(),
                    data: Catalog::default(),
                },
            );
        }
        if let Some(entry) = self.entries.get_mut(key) {
            entry.data.fold("cache", change);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn an_abandoned_upload_can_be_replaced_without_accepting_its_old_url() {
        let first = JobId {
            run: "first".into(),
            index: 0,
        };
        let second = JobId {
            run: "second".into(),
            index: 0,
        };
        let mut cache = Cache::default();
        let key = "build-linux";
        let create = Write::Create { expires_ms: None };
        let (old, change) = cache.write(key, &first, &create, 10, None, false).unwrap();
        cache.fold(key, &first, &change.unwrap());
        assert!(cache.write(key, &second, &create, 11, None, true).is_err());
        let (new, change) = cache.write(key, &second, &create, 12, None, false).unwrap();
        cache.fold(key, &second, &change.unwrap());
        assert_ne!(old, new);
        let upload = Write::Commit {
            id: old,
            blocks: vec![],
        };
        assert!(cache.write(key, &first, &upload, 13, None, false).is_err());
        assert!(cache.write(key, &second, &upload, 13, None, true).is_err());
        assert!(cache.find(key, &[], 13).is_none());
    }
}
