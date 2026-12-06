use anyhow::{Context, Result, bail, ensure};
use serde_json::Value;
use std::collections::BTreeMap;

// Permissions omitted from an explicit mapping grant no access. A workflow call
// can keep or reduce its caller's effective permissions at each nesting level.
#[derive(Debug, Clone, serde::Deserialize)]
#[serde(try_from = "Value")]
pub(crate) struct Permissions(BTreeMap<String, Level>);

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
enum Level {
    None,
    Read,
    Write,
}

impl Permissions {
    const SCOPES: &'static [&'static str] = &[
        "actions",
        "artifact-metadata",
        "attestations",
        "checks",
        "contents",
        "deployments",
        "discussions",
        "id-token",
        "issues",
        "models",
        "packages",
        "pages",
        "pull-requests",
        "repository-projects",
        "security-events",
        "statuses",
    ];
    pub(crate) fn permits_oidc(&self) -> bool {
        self.0.get("id-token") == Some(&Level::Write)
    }
    pub(crate) fn resolve(&self, requested: Option<&Self>, nested: bool) -> Result<Self> {
        let Some(desired) = requested else {
            return Ok(self.clone());
        };
        if nested {
            for (scope, level) in &desired.0 {
                ensure!(
                    *level <= *self.0.get(scope).unwrap_or(&Level::None),
                    "called workflow requests elevated {scope} permission"
                );
            }
        }
        Ok(desired.clone())
    }
}
impl TryFrom<Value> for Permissions {
    type Error = anyhow::Error;
    fn try_from(value: Value) -> Result<Self> {
        let mut grants = BTreeMap::new();
        if let Some(all) = value.as_str() {
            let level = match all {
                "write-all" => Level::Write,
                "read-all" => Level::Read,
                _ => bail!("invalid permissions"),
            };
            for key in Self::SCOPES {
                grants.insert((*key).into(), level);
            }
        } else {
            for (name, value) in value.as_object().context("invalid permissions")? {
                ensure!(
                    Self::SCOPES.contains(&name.as_str()),
                    "unknown permission {name}"
                );
                let level = serde_json::from_value(value.clone())
                    .with_context(|| format!("invalid permission level for {name}"))?;
                grants.insert(name.clone(), level);
            }
        }
        Ok(Self(grants))
    }
}
