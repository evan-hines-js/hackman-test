use crate::{
    api::{Api, App, Result, bad, unavailable},
    message::Workspace,
};
use axum::{
    Json, Router,
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode},
    routing::{get, put},
};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use brokkr_engine::{
    queue::{Operation, Selection, View},
    workspace::{DeliveryWorkspace, Kind, Settings, SettingsScope, Update},
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use uuid::Uuid;

pub fn router() -> Router<App> {
    // Keep preference routes disjoint from runner, run and evidence endpoints.
    Router::new()
        .route("/api/orgs/{org}/secrets", get(list_secrets))
        .route("/api/orgs/{org}/variables", get(list_vars))
        .route(
            "/api/orgs/{org}/secrets/{name}",
            put(put_secret).delete(delete_secret),
        )
        .route(
            "/api/orgs/{org}/variables/{name}",
            put(put_var).delete(delete_var),
        )
}
#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct Scope {
    #[serde(default)]
    repo: String,
    environment: Option<String>,
}
#[derive(Deserialize)]
struct Setting {
    value: String,
}
impl Scope {
    fn resolve(self, org: &str) -> Result<SettingsScope> {
        if self.repo.is_empty() {
            return if self.environment.is_none() {
                Ok(SettingsScope::Organization)
            } else {
                Err(bad("an environment requires a repository"))
            };
        }
        crate::webhook::repository(org, &self.repo)?;
        Ok(match self.environment {
            Some(name) => SettingsScope::Environment {
                repository: self.repo,
                name: name
                    .try_into()
                    .map_err(|e: anyhow::Error| bad(&e.to_string()))?,
            },
            None => SettingsScope::Repository(self.repo),
        })
    }
}
async fn settings(s: &Api, org: &str, scope: &SettingsScope) -> Result<Settings> {
    let View::Settings(settings) = s.query(org, Selection::Settings(scope.clone())).await? else {
        return Err(unavailable("unexpected workspace view"));
    };
    Ok(settings)
}
async fn list(s: &Api, org: &str, scope: Scope, h: &HeaderMap, kind: Kind) -> Result<Json<Value>> {
    s.authorize(
        org,
        h,
        match kind {
            Kind::Secret => crate::access::Action::Secrets,
            Kind::Variable => crate::access::Action::Variables,
        },
        false,
    )
    .await?;
    let scope = scope.resolve(org)?;
    let stored = settings(s, org, &scope).await?;
    let configured = match &scope {
        SettingsScope::Repository(repo) => s
            .config
            .organizations
            .get(org)
            .and_then(|o| o.repositories.get(repo)),
        _ => None,
    };
    let mut values = configured
        .map(|ws| match kind {
            Kind::Secret => &ws.secrets,
            Kind::Variable => &ws.vars,
        })
        .cloned()
        .unwrap_or_default();
    values.extend(stored.values(kind).clone());
    let entries = values
        .into_iter()
        .map(|(name, val)| match kind {
            Kind::Secret => json!({"name":name}),
            Kind::Variable => json!({"name":name,"value":val}),
        })
        .collect::<Vec<_>>();
    Ok(Json(json!({"entries":entries})))
}
async fn list_secrets(
    State(s): State<App>,
    Path(org): Path<String>,
    Query(scope): Query<Scope>,
    h: HeaderMap,
) -> Result<Json<Value>> {
    list(&s, &org, scope, &h, Kind::Secret).await
}
async fn list_vars(
    State(s): State<App>,
    Path(org): Path<String>,
    Query(scope): Query<Scope>,
    h: HeaderMap,
) -> Result<Json<Value>> {
    list(&s, &org, scope, &h, Kind::Variable).await
}

const SECRET: &str = "brokkr.workspace.secret.v1";
pub(crate) fn seal(s: &Api, label: &str, aad: &[u8], plaintext: &[u8]) -> Result<String> {
    brando_crypto::seal::seal(&s.key, label, brando_crypto::random_bytes(), aad, plaintext)
        .map(|v| STANDARD.encode(v))
        .map_err(unavailable)
}
pub(crate) fn open(s: &Api, label: &str, aad: &[u8], value: &str) -> Result<Vec<u8>> {
    let sealed = STANDARD.decode(value).map_err(unavailable)?;
    brando_crypto::seal::open(&s.key, label, aad, &sealed)
        .ok_or_else(|| unavailable("workspace credential could not be opened"))
}
async fn update(
    s: &Api,
    org: &str,
    scope: Scope,
    name: &str,
    h: &HeaderMap,
    kind: Kind,
    value: Option<String>,
) -> Result<StatusCode> {
    s.authorize(
        org,
        h,
        match kind {
            Kind::Secret => crate::access::Action::Secrets,
            Kind::Variable => crate::access::Action::Variables,
        },
        true,
    )
    .await?;
    let scope = scope.resolve(org)?;
    if name.is_empty()
        || name.len() > 255
        || name.starts_with(|c: char| c.is_ascii_digit())
        || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
    {
        return Err(bad("invalid setting name"));
    }
    let name = name.to_ascii_uppercase();
    if value.as_ref().is_some_and(|v| v.len() > 49152) {
        return Err(bad("setting exceeds 48 KiB"));
    }
    let value = match (kind, value) {
        (Kind::Secret, Some(v)) => Some(seal(
            s,
            SECRET,
            &serde_json::to_vec(&(org, &scope, &name)).map_err(unavailable)?,
            v.as_bytes(),
        )?),
        (_, v) => v,
    };
    let op = Operation::Workspace(Update::Set {
        scope,
        kind,
        name,
        value,
    });
    s.send(org, format!("setting/{}", Uuid::new_v4()), op)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}
async fn put_secret(
    State(s): State<App>,
    Path((org, n)): Path<(String, String)>,
    Query(sc): Query<Scope>,
    h: HeaderMap,
    Json(v): Json<Setting>,
) -> Result<StatusCode> {
    update(&s, &org, sc, &n, &h, Kind::Secret, Some(v.value)).await
}
async fn put_var(
    State(s): State<App>,
    Path((org, n)): Path<(String, String)>,
    Query(sc): Query<Scope>,
    h: HeaderMap,
    Json(v): Json<Setting>,
) -> Result<StatusCode> {
    update(&s, &org, sc, &n, &h, Kind::Variable, Some(v.value)).await
}
async fn delete_secret(
    State(s): State<App>,
    Path((org, n)): Path<(String, String)>,
    Query(sc): Query<Scope>,
    h: HeaderMap,
) -> Result<StatusCode> {
    update(&s, &org, sc, &n, &h, Kind::Secret, None).await
}
async fn delete_var(
    State(s): State<App>,
    Path((org, n)): Path<(String, String)>,
    Query(sc): Query<Scope>,
    h: HeaderMap,
) -> Result<StatusCode> {
    update(&s, &org, sc, &n, &h, Kind::Variable, None).await
}
const DEFAULTS: &str = "brokkr.workspace.defaults.v1";

pub async fn publish_defaults(
    s: &Api,
) -> Result<BTreeMap<String, brokkr_engine::artifacts::Chunk>> {
    let mut revisions = BTreeMap::new();
    for (org, config) in &s.config.organizations {
        if config.repositories.is_empty() {
            continue;
        }
        let value = serde_json::to_vec(&config.repositories).map_err(unavailable)?;
        let sealed = seal(s, DEFAULTS, org.as_bytes(), &value)?;
        let bytes = serde_json::to_vec(&sealed).map_err(unavailable)?;
        let revision = s.chunks.put(org, bytes.into()).await.map_err(unavailable)?;
        revisions.insert(org.clone(), revision);
    }
    Ok(revisions)
}

async fn configured(
    s: &Api,
    org: &str,
    repo: &str,
    revision: &brokkr_engine::artifacts::Chunk,
) -> Result<Option<Workspace>> {
    if s.defaults.get(org) == Some(revision) {
        return Ok(s
            .config
            .organizations
            .get(org)
            .and_then(|c| c.repositories.get(repo))
            .cloned());
    }
    let sealed: String = s.chunks.json(org, revision).await.map_err(unavailable)?;
    let mut repos: BTreeMap<String, Workspace> =
        serde_json::from_slice(&open(s, DEFAULTS, org.as_bytes(), &sealed)?)
            .map_err(unavailable)?;
    Ok(repos.remove(repo))
}

fn overlay(
    s: &Api,
    org: &str,
    scope: &SettingsScope,
    stored: &Settings,
    ws: &mut Workspace,
) -> Result<()> {
    ws.vars.extend(stored.variables.clone());
    for (name, value) in &stored.secrets {
        let aad = serde_json::to_vec(&(org, scope, name)).map_err(unavailable)?;
        ws.secrets.insert(
            name.clone(),
            String::from_utf8(open(s, SECRET, &aad, value)?).map_err(unavailable)?,
        );
    }
    Ok(())
}

pub async fn resolve(
    s: &Api,
    org: &str,
    repo: &str,
    snapshot: &DeliveryWorkspace,
    call: Option<&brokkr_engine::calls::Scope>,
) -> Result<Workspace> {
    match snapshot {
        DeliveryWorkspace::Layers {
            environment,
            organization,
            defaults,
            repository,
        } => {
            let mut ws = Workspace::default();
            overlay(s, org, &SettingsScope::Organization, organization, &mut ws)?;
            if let Some(reference) = defaults
                && let Some(config) = configured(s, org, repo, reference).await?
            {
                ws.vars.extend(config.vars);
                ws.secrets.extend(config.secrets);
                ws.checkout_token = config.checkout_token;
            }
            overlay(
                s,
                org,
                &SettingsScope::Repository(repo.to_owned()),
                repository,
                &mut ws,
            )?;
            if let Some(names) = call.and_then(|scope| scope.secrets.as_ref()) {
                ws.secrets = names
                    .iter()
                    .filter_map(|(alias, source)| {
                        ws.secrets
                            .get(source)
                            .map(|value| (alias.clone(), value.clone()))
                    })
                    .collect();
            }
            if let Some((name, settings)) = environment {
                let scope = SettingsScope::Environment {
                    repository: repo.to_owned(),
                    name: name.clone(),
                };
                overlay(s, org, &scope, settings, &mut ws)?;
            }
            Ok(ws)
        }
    }
}
