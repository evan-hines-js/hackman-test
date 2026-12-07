//! Workspace secrets and job snapshots enter the command log sealed by the
//! HTTP adapter. The actor can pin and replay them without the encryption key.
use super::queue::{Event, Queue, Reply, State};
use anyhow::{Result, ensure};
use brando::actor::{Folding, Items, Then};
use held_size::HeldSize;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// A setting belongs to exactly one scope, including in the actor key and
/// authenticated encryption context.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, HeldSize)]
pub enum SettingsScope {
    Organization,
    Repository(String),
    Environment {
        repository: String,
        name: EnvironmentName,
    },
    Knowledge {
        endpoint: String,
        origin_digest: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, HeldSize)]
#[serde(try_from = "String")]
pub struct EnvironmentName(String);

impl TryFrom<String> for EnvironmentName {
    type Error = anyhow::Error;

    fn try_from(name: String) -> Result<Self> {
        let name = name.to_lowercase();
        ensure!(
            !name.trim().is_empty()
                && name.chars().count() <= 255
                && !name.chars().any(char::is_control),
            "invalid deployment environment name"
        );
        Ok(Self(name))
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub enum Kind {
    Secret,
    Variable,
}
#[derive(Debug, Clone, Default, Serialize, Deserialize, HeldSize)]
pub struct Settings {
    pub secrets: BTreeMap<String, String>,
    pub variables: BTreeMap<String, String>,
}
impl Settings {
    pub fn values(&self, kind: Kind) -> &BTreeMap<String, String> {
        match kind {
            Kind::Secret => &self.secrets,
            Kind::Variable => &self.variables,
        }
    }
}
#[derive(Debug, Clone, Default, Serialize, Deserialize, HeldSize)]
pub struct Stores {
    pub active: Option<String>,
    pub connections: BTreeMap<String, String>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum Update {
    Knowledge {
        previous: Option<String>,
        document: String,
    },
    Governance {
        previous: Option<String>,
        document: String,
        author: String,
    },
    Store {
        id: String,
        sealed: String,
    },
    InternalStore,
    RemoveStore(String),
    RegisterRepository {
        id: String,
        sealed: String,
    },
    Connection {
        id: String,
        sealed: Option<String>,
    },
    Set {
        scope: SettingsScope,
        kind: Kind,
        name: String,
        value: Option<String>,
    },
}
fn store_in_use(items: &Items<State>, id: &str, now: i64) -> bool {
    items.each(State::CACHE).any(|(_, cache)| {
        cache.entries.values().any(|e| {
            e.blob().is_some_and(|a| {
                a.store.as_deref() == Some(id) && a.expires_ms.is_none_or(|t| now < t)
            })
        })
    }) || items.each(State::ARTIFACTS).any(|(run_id, catalog)| {
        let run = items.get(State::RUN, &run_id);
        catalog.entries.values().any(|a| {
            a.store.as_deref() == Some(id)
                && a.expires_ms.is_none_or(|t| now < t)
                && (a.digest.is_some() || run.is_some_and(|r| r.job_active(a.producer, now)))
        })
    })
}
impl Update {
    pub fn decide(&self, items: &Items<State>, now: i64) -> Result<(Then<Queue>, Reply)> {
        let reply = match self {
            Self::Knowledge { previous, document } => {
                serde_json::from_str::<crate::knowledge::Catalog>(document)?.validate()?;
                ensure!(
                    items.get(State::KNOWLEDGE, &0) == previous.as_ref(),
                    "knowledge base changed; reload before saving"
                );
                Reply::Done
            }
            Self::Governance {
                previous, document, ..
            } => {
                serde_json::from_str::<brokkr_agent::policy::Revision>(document)?;
                ensure!(
                    items.get(State::GOVERNANCE, &0) == previous.as_ref(),
                    "policy changed; reload before saving"
                );
                Reply::Done
            }
            Self::Store { id, .. } => {
                ensure!(items.get(State::STORES, &0).is_none_or(|r|
                    r.connections.len() < 128 || r.connections.contains_key(id)), "artifact store limit reached");
                Reply::Done
            }
            Self::RemoveStore(id) => {
                ensure!(
                    items
                        .get(State::STORES, &0)
                        .is_some_and(|r| r.connections.contains_key(id)),
                    "unknown artifact store"
                );
                ensure!(!store_in_use(items, id, now), "artifact store is in use");
                Reply::Done
            }
            Self::RegisterRepository { id, .. } => {
                ensure!(
                    items
                        .get(State::CONNECTION, id)
                        .and_then(Option::as_ref)
                        .is_none(),
                    "repository already connected"
                );
                Reply::Done
            }
            Self::InternalStore | Self::Connection { .. } => Reply::Done,
            Self::Set {
                scope,
                kind,
                name,
                value,
            } => {
                let previous = items.get(State::SETTINGS, scope).map(|s| s.values(*kind));
                if previous.and_then(|m| m.get(name)) == value.as_ref() {
                    return Ok((Then::new(), Reply::Done));
                }
                ensure!(
                    value.is_none()
                        || previous.is_none_or(|m| m.contains_key(name) || m.len() < 1024),
                    "workspace setting limit reached"
                );
                Reply::Done
            }
        };
        Ok((
            Then::new().fact(Event::WorkspaceUpdated(self.clone())),
            reply,
        ))
    }
    pub fn fold(&self, items: &mut Folding<'_, State>) {
        match self {
            Self::Knowledge { document, .. } => items.set(State::KNOWLEDGE, &0, document.clone()),
            Self::Governance { document, .. } => items.set(State::GOVERNANCE, &0, document.clone()),
            Self::Store { id, sealed } => {
                let mut r = items.get(State::STORES, &0).cloned().unwrap_or_default();
                r.active = Some(id.clone());
                r.connections.insert(id.clone(), sealed.clone());
                items.set(State::STORES, &0, r);
            }
            Self::InternalStore | Self::RemoveStore(_) => {
                let mut r = items.get(State::STORES, &0).cloned().unwrap_or_default();
                if let Self::RemoveStore(id) = self {
                    r.connections.remove(id);
                    r.active = r.active.filter(|active| active != id);
                } else {
                    r.active = None;
                }
                items.set(State::STORES, &0, r);
            }
            Self::RegisterRepository { id, sealed } => {
                items.set(State::CONNECTION, id, Some(sealed.clone()))
            }
            Self::Connection { id, sealed } => items.set(State::CONNECTION, id, sealed.clone()),
            Self::Set {
                scope,
                kind,
                name,
                value,
            } => {
                let mut settings = items
                    .get(State::SETTINGS, scope)
                    .cloned()
                    .unwrap_or_default();
                let map = match kind {
                    Kind::Secret => &mut settings.secrets,
                    Kind::Variable => &mut settings.variables,
                };
                match value {
                    Some(v) => {
                        map.insert(name.clone(), v.clone());
                    }
                    None => {
                        map.remove(name);
                    }
                }
                if settings.secrets.is_empty() && settings.variables.is_empty() {
                    items.remove(State::SETTINGS, scope);
                } else {
                    items.set(State::SETTINGS, scope, settings);
                }
            }
        }
    }
}

/// The assignment retains ciphertext for each credential. Only the HTTP
/// adapter has the key for resolving it into a runner message.
#[derive(Debug, Clone, Serialize, Deserialize, HeldSize)]
pub enum DeliveryWorkspace {
    Layers {
        environment: Option<(EnvironmentName, Settings)>,
        organization: Settings,
        defaults: Option<crate::artifacts::Chunk>,
        repository: Settings,
    },
}
