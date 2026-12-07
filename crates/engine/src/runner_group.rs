//! Group membership is granted at registration. Workflow labels cannot grant it.
use anyhow::{Result, bail, ensure};
use held_size::HeldSize;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, HeldSize)]
pub enum Scope {
    Organization,
    Enterprise,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, HeldSize)]
pub struct Membership {
    scope: Scope,
    name: Name,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, HeldSize)]
pub enum Selector {
    Named(Name),
    Scoped(Membership),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, HeldSize)]
#[serde(try_from = "String")]
pub struct Name(String);

impl TryFrom<String> for Name {
    type Error = anyhow::Error;

    fn try_from(mut name: String) -> Result<Self> {
        ensure!(
            !name.trim().is_empty() && !name.contains('/') && !name.chars().any(char::is_control),
            "invalid runner group name"
        );
        name.make_ascii_lowercase();
        Ok(Self(name))
    }
}

impl Selector {
    pub fn parse(source: &str) -> Result<Self> {
        let (scope, name) = match source.split_once('/') {
            None => (None, source),
            Some(("org" | "organization", name)) => (Some(Scope::Organization), name),
            Some(("ent" | "enterprise", name)) => (Some(Scope::Enterprise), name),
            Some(_) => bail!("unknown runner group scope"),
        };
        let name = Name::try_from(name.to_owned())?;
        Ok(match scope {
            Some(scope) => Self::Scoped(Membership { scope, name }),
            None => Self::Named(name),
        })
    }

    pub fn registration(self) -> Membership {
        match self {
            Self::Named(name) => Membership {
                scope: Scope::Organization,
                name,
            },
            Self::Scoped(group) => group,
        }
    }

    pub fn matches(&self, member: &Membership, ambiguous: bool) -> bool {
        match self {
            Self::Named(name) => !ambiguous && *name == member.name,
            Self::Scoped(group) => group == member,
        }
    }
}

impl Membership {
    pub fn same_name_in_other_scope(&self, other: &Self) -> bool {
        self.name == other.name && self.scope != other.scope
    }
}
