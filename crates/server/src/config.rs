use crate::message::Workspace;
use anyhow::{Result, ensure};
use serde::Deserialize;
use std::collections::BTreeMap;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    pub listen: std::net::SocketAddr,
    pub public_url: url::Url,
    pub signing_key: String,
    pub github: Option<Github>,
    pub keycloak: Option<Keycloak>,
    #[serde(default)]
    pub artifact_origins: Vec<url::Url>,
    #[serde(default)]
    pub git_origins: Vec<url::Url>,
    pub oidc_key_file: Option<std::path::PathBuf>,
    pub organizations: BTreeMap<String, Organization>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Organization {
    #[serde(default)]
    pub knowledge_endpoints: BTreeMap<String, KnowledgeEndpoint>,
    /// Repository environments requiring approval by an organization administrator.
    #[serde(default)]
    pub protected_environments: BTreeMap<String, Vec<brokkr_engine::workspace::EnvironmentName>>,
    #[serde(default)]
    pub runner_pool_routes: BTreeMap<String, String>,
    pub default_runner_pool: Option<String>,
    pub search_runner_pool: Option<String>,
    pub github_id: Option<u64>,
    pub admin_token: String,
    #[serde(default)]
    pub repositories: BTreeMap<String, Workspace>,
    /// Explicit Gitea origins for public action repositories mirrored by this organization.
    #[serde(default)]
    pub gitea_actions: BTreeMap<String, url::Url>,
    #[serde(default)]
    pub git_connections: BTreeMap<String, Connection>,
    /// Forge URL -> lowercase repository owner -> operator-attested enterprise.
    #[serde(default)]
    pub workflow_enterprises: BTreeMap<url::Url, BTreeMap<String, String>>,
}
#[derive(Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum KnowledgeEndpoint {
    File(std::path::PathBuf),
    Https(url::Url),
}
#[derive(Clone, serde::Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Connection {
    pub origin: url::Url,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repository: Option<String>,
    pub webhook_secret: String,
    pub api_token: Option<String>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Github {
    pub client_id: String,
    pub client_secret: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Keycloak {
    pub issuer: url::Url,
    pub client_id: String,
    pub client_secret: String,
    pub subjects: BTreeMap<String, BTreeMap<String, brokkr_engine::accounts::Role>>,
}
impl Config {
    pub fn validate(&self) -> Result<Vec<u8>> {
        let key = hex::decode(&self.signing_key)?;
        ensure!(
            key.len() >= 32,
            "signing_key requires at least 32 random bytes"
        );
        ensure!(
            self.public_url.path() == "/"
                && self.public_url.query().is_none()
                && self.public_url.fragment().is_none()
                && self.public_url.username().is_empty()
                && self.public_url.password().is_none(),
            "public_url must be an origin"
        );
        ensure!(
            matches!(self.public_url.scheme(), "http" | "https")
                && self.public_url.host_str().is_some(),
            "invalid public_url"
        );
        ensure!(
            !self.organizations.is_empty() || self.github.is_some(),
            "configure at least one organization"
        );
        if let Some(kc) = &self.keycloak {
            ensure!(
                kc.issuer.scheme() == "https"
                    && kc.issuer.host_str().is_some()
                    && kc.issuer.query().is_none()
                    && kc.issuer.fragment().is_none()
                    && kc.issuer.username().is_empty()
                    && kc.issuer.password().is_none()
                    && !kc.client_id.is_empty()
                    && !kc.client_secret.is_empty(),
                "invalid Keycloak configuration"
            );
            ensure!(
                kc.subjects.iter().all(|(sub, groups)| !sub.is_empty()
                    && !groups.is_empty()
                    && groups
                        .keys()
                        .all(|org| self.organizations.contains_key(org))),
                "invalid Keycloak organization grant"
            );
        }
        if let Some(github) = &self.github {
            ensure!(
                !github.client_id.is_empty() && !github.client_secret.is_empty(),
                "invalid GitHub OAuth credentials"
            );
        }
        for (org, cfg) in &self.organizations {
            cfg.validate(org)?;
        }
        Ok(key)
    }
    pub fn origin(&self) -> &str {
        self.public_url.as_str().trim_end_matches('/')
    }
}

impl Organization {
    fn validate(&self, org: &str) -> Result<()> {
        ensure!(
            !org.is_empty()
                && org
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_'),
            "invalid organization slug"
        );
        ensure!(
            self.admin_token.len() >= 32,
            "use a random admin token of at least 32 characters"
        );
        for (repo, origin) in &self.gitea_actions {
            ensure!(
                brokkr_engine::workflow::repository_parts(repo).is_some()
                    && repo == &repo.to_ascii_lowercase()
                    && valid_forge_url(origin)
                    && origin.path() == "/",
                "invalid Gitea action repository or origin"
            );
        }
        for (forge, owners) in &self.workflow_enterprises {
            ensure!(
                valid_forge_url(forge)
                    && owners
                        .iter()
                        .all(|(owner, group)| owner == &owner.to_ascii_lowercase()
                            && brokkr_engine::workflow::valid_repository_component(owner)
                            && !group.trim().is_empty()
                            && group.trim() == group),
                "invalid forge, owner or enterprise in workflow_enterprises"
            );
        }
        for (source, target) in &self.runner_pool_routes {
            ensure!(
                brokkr_agent::Backend::for_pool(Some(source))
                    == brokkr_agent::Backend::for_pool(Some(target))
                    && !self.runner_pool_routes.contains_key(target),
                "pool routes must point directly to a pool with the same execution backend"
            );
        }
        if let Some(pool) = &self.search_runner_pool {
            ensure!(
                brokkr_agent::Backend::for_pool(Some(pool)) == brokkr_agent::Backend::Playlet
                    && brokkr_engine::knowledge::valid_id(pool),
                "search needs a Playlet worker pool"
            );
        }
        for repo in self.protected_environments.keys() {
            ensure!(
                brokkr_engine::workflow::repository_parts(repo)
                    .is_some_and(|(owner, _)| owner == org),
                "protected environment repository must belong to the organization"
            );
        }
        for (id, endpoint) in &self.knowledge_endpoints {
            ensure!(
                brokkr_engine::knowledge::valid_id(id),
                "invalid knowledge endpoint name"
            );
            match endpoint {
                KnowledgeEndpoint::File(path) => ensure!(
                    path.is_absolute(),
                    "use an absolute knowledge snapshot path"
                ),
                KnowledgeEndpoint::Https(url) => ensure!(
                    url.scheme() == "https"
                        && url.host_str().is_some()
                        && url.username().is_empty()
                        && url.password().is_none()
                        && url.fragment().is_none()
                        && url.query().is_none(),
                    "configure a credential-free HTTPS knowledge endpoint"
                ),
            }
        }
        for conn in self.git_connections.values() {
            conn.validate()?;
        }
        ensure!(
            self.repositories
                .keys()
                .all(|repo| repo.split_once('/').is_some_and(|(owner, _)| owner == org)),
            "repository owner must match organization"
        );
        Ok(())
    }
}

impl Connection {
    pub fn validate(&self) -> Result<()> {
        ensure!(
            valid_forge_url(&self.origin) && self.webhook_secret.len() >= 32,
            "invalid git connection"
        );
        Ok(())
    }
}

fn valid_forge_url(url: &url::Url) -> bool {
    matches!(url.scheme(), "http" | "https")
        && url.host().is_some()
        && url.username().is_empty()
        && url.password().is_none()
        && url.query().is_none()
        && url.fragment().is_none()
}
