//! The directory is routed separately from tenant queues. Provider identity
//! numbers bind namespaces across sign-ins, including a recycled GitHub login.
use crate::queue::{Alarm, Event, Queue, Reply, State};
use anyhow::{Context, Result, ensure};
use brando::actor::{Folding, Items, Then};
use held_size::HeldSize;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
pub const DIRECTORY: &str = "@accounts";

#[derive(Clone, Copy, Debug, PartialEq, Eq, HeldSize, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    Owner,
    Admin,
    Maintainer,
    Member,
    Viewer,
}
impl Role {
    pub fn name(self) -> &'static str {
        match self {
            Self::Owner => "owner",
            Self::Admin => "admin",
            Self::Maintainer => "maintainer",
            Self::Member => "member",
            Self::Viewer => "viewer",
        }
    }
}
#[derive(Clone, Debug, HeldSize, Serialize, Deserialize)]
pub struct Group {
    pub provider: u64,
    pub role: Role,
}
#[derive(Clone, Debug, HeldSize, Serialize, Deserialize)]
pub struct Account {
    pub id: u64,
    pub login: String,
    pub email: Option<String>,
    pub groups: BTreeMap<String, Group>,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq, HeldSize, Serialize, Deserialize)]
pub enum CredentialKind {
    Browser,
    Api,
}
#[derive(Clone, Debug, HeldSize, Serialize, Deserialize)]
pub struct Grant {
    pub account: u64,
    pub kind: CredentialKind,
    pub expires: i64,
    pub label: String,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum Update {
    SignedIn {
        account: Account,
        digest: String,
        expires: i64,
    },
    Issued {
        digest: String,
        grant: Grant,
    },
    Revoked {
        account: u64,
        digest: String,
    },
}
impl Update {
    pub fn decide(&self, items: &Items<State>, now: i64) -> Result<(Then<Queue>, Reply)> {
        match self {
            Self::SignedIn {
                account,
                digest,
                expires,
            } => {
                ensure!(
                    *expires > now
                        && !account.groups.is_empty()
                        && account.groups.len() <= 1024
                        && items.get(State::GRANT, digest).is_none(),
                    "invalid sign-in"
                );
                for (slug, group) in &account.groups {
                    ensure!(
                        items
                            .get(State::NAMESPACE, slug)
                            .is_none_or(|id| *id == group.provider),
                        "organization identity changed"
                    );
                }
            }
            Self::Issued { digest, grant } => {
                ensure!(
                    grant.kind == CredentialKind::Api
                        && grant.expires > now
                        && items.get(State::ACCOUNT, &grant.account).is_some()
                        && items.get(State::GRANT, digest).is_none(),
                    "invalid API key"
                );
            }
            Self::Revoked { account, digest } => {
                let grant = items
                    .get(State::GRANT, digest)
                    .context("unknown credential")?;
                ensure!(grant.account == *account, "credential ownership mismatch");
            }
        }
        let round = Then::new().fact(Event::AccountUpdated(self.clone()));
        let round = match self {
            Self::SignedIn {
                digest, expires, ..
            } => round.timer(Alarm::Grant(digest.clone()), *expires),
            Self::Issued { digest, grant } => {
                round.timer(Alarm::Grant(digest.clone()), grant.expires)
            }
            Self::Revoked { digest, .. } => round.cancel(Alarm::Grant(digest.clone())),
        };
        Ok((round, Reply::Done))
    }
    pub fn fold(&self, items: &mut Folding<'_, State>) {
        match self {
            Self::SignedIn {
                account,
                digest,
                expires,
            } => {
                for (slug, g) in &account.groups {
                    items.set(State::NAMESPACE, slug, g.provider);
                }
                items.set(State::ACCOUNT, &account.id, account.clone());
                items.set(
                    State::GRANT,
                    digest,
                    Grant {
                        account: account.id,
                        kind: CredentialKind::Browser,
                        expires: *expires,
                        label: String::new(),
                    },
                );
            }
            Self::Issued { digest, grant } => items.set(State::GRANT, digest, grant.clone()),
            Self::Revoked { digest, .. } => items.remove(State::GRANT, digest),
        }
    }
}
#[derive(Serialize, Deserialize)]
pub enum Lookup {
    Credential(String),
    Keys(u64),
    Namespace(String),
    Namespaces,
}
#[derive(Clone, Serialize, Deserialize)]
pub enum Found {
    Credential(Option<(Grant, Account)>),
    Keys(Vec<(String, Grant)>),
    Namespace(bool),
    Namespaces(Vec<String>),
}
pub fn lookup(items: &Items<State>, key: &Lookup) -> Found {
    match key {
        Lookup::Credential(k) => Found::Credential(items.get(State::GRANT, k).and_then(|g| {
            items
                .get(State::ACCOUNT, &g.account)
                .map(|a| (g.clone(), a.clone()))
        })),
        Lookup::Keys(id) => Found::Keys(
            items
                .each(State::GRANT)
                .filter(|(_, g)| g.account == *id && g.kind == CredentialKind::Api)
                .map(|(k, g)| (k, g.clone()))
                .collect(),
        ),
        Lookup::Namespace(org) => Found::Namespace(items.get(State::NAMESPACE, org).is_some()),
        Lookup::Namespaces => {
            Found::Namespaces(items.each(State::NAMESPACE).map(|(k, _)| k).collect())
        }
    }
}
