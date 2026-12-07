//! Platform config, endpoint-bound credentials, and the read side of knowledge searches.
use crate::{
    access::Action,
    api::{Api, App, Result, bad, missing, unavailable},
    config::KnowledgeEndpoint,
};
use axum::{
    Json, Router,
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    routing::{get, put},
};
use brokkr_engine::{
    knowledge::{Catalog, Document, GitRevision, Source, valid_id, validate_records},
    queue::{Operation, Selection, View},
    workspace::{Kind, SettingsScope, Update},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use tokio::io::AsyncReadExt;
use uuid::Uuid;

const LIMIT: usize = 48 * 1024;
const SEAL: &str = "hackman.knowledge.bearer.v1";
pub fn router() -> Router<App> {
    Router::new()
        .route("/api/orgs/{org}/knowledge", get(platform).put(save))
        .route(
            "/api/orgs/{org}/knowledge/bundles/{endpoint}/{name}",
            put(set_bundle).delete(remove_bundle),
        )
}
pub async fn load(s: &Api, org: &str) -> Result<(Option<String>, Catalog)> {
    let View::Knowledge(raw) = s.query(org, Selection::Knowledge).await? else {
        return Err(unavailable("unexpected knowledge view"));
    };
    let catalog = raw
        .as_deref()
        .map(serde_json::from_str)
        .transpose()
        .map_err(unavailable)?
        .unwrap_or_default();
    Ok((raw, catalog))
}
fn revision(raw: &Option<String>) -> Option<String> {
    raw.as_ref()
        .map(|v| brando_crypto::sha256_hex(v.as_bytes()))
}
fn endpoints<'a>(s: &'a Api, org: &str) -> Result<&'a BTreeMap<String, KnowledgeEndpoint>> {
    Ok(&s
        .config
        .organizations
        .get(org)
        .ok_or_else(missing)?
        .knowledge_endpoints)
}
async fn platform(
    State(s): State<App>,
    Path(org): Path<String>,
    h: HeaderMap,
) -> Result<Json<Value>> {
    s.authorize(&org, &h, Action::Runners, false).await?;
    let (raw, catalog) = load(&s, &org).await?;
    let bindings: BTreeMap<_, _> = endpoints(&s, &org)?
        .iter()
        .map(|(name, endpoint)| {
            (
                name,
                match endpoint {
                    KnowledgeEndpoint::File(_) => "snapshot",
                    KnowledgeEndpoint::Https(_) => "https",
                },
            )
        })
        .collect();
    Ok(Json(
        json!({"revision":revision(&raw),"catalog":catalog,"endpoints":bindings}),
    ))
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Change {
    revision: Option<String>,
    repository: GitRevision,
}
async fn bounded(mut response: reqwest::Response) -> Result<Vec<u8>> {
    if !response.status().is_success() {
        return Err(bad(&format!(
            "Source returned HTTP {}.",
            response.status().as_u16()
        )));
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| bad("source read failed"))?
    {
        if bytes.len() + chunk.len() > LIMIT {
            return Err(bad("source file exceeds 48 KiB"));
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}
async fn git_file(s: &Api, org: &str, revision: &GitRevision, path: &str) -> Result<String> {
    if revision.commit.len() != 40 || !revision.commit.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(bad("select a full 40-character Git commit SHA"));
    }
    if path.len() > 256
        || !path
            .split('/')
            .all(|p| valid_id(p) && p != "." && p != "..")
    {
        return Err(bad("invalid file path in Git manifest"));
    }
    let conn = crate::connections::get(s, org, &revision.connection).await?;
    let full = conn
        .repository
        .as_deref()
        .ok_or_else(|| bad("use a repository-scoped Git connection"))?;
    let repo = crate::webhook::repository(org, full)?;
    let github = crate::webhook::github(&conn);
    let mut parts = vec![if github { "contents" } else { "raw" }];
    parts.extend(path.split('/'));
    let url = crate::webhook::url(&conn, org, repo, &parts)?;
    let mut request = crate::webhook::get(s, &conn, url).query(&[("ref", &revision.commit)]);
    if github {
        request = request.header("Accept", "application/vnd.github.raw+json")
    }
    let response = request
        .send()
        .await
        .map_err(|_| bad("skill repository unavailable"))?;
    String::from_utf8(bounded(response).await?).map_err(|_| bad("expected UTF-8 text in Git"))
}
async fn publish(s: &Api, org: &str, revision: GitRevision) -> Result<Catalog> {
    let raw = git_file(s, org, &revision, "hackman.yaml").await?;
    let manifest =
        brokkr_engine::knowledge::manifest(&raw).map_err(|e| bad(&format!("hackman.yaml: {e}")))?;
    let mut skills = brokkr_agent::skills::Skills {
        platform: manifest.labels,
        ..Default::default()
    };
    let mut size = raw.len();
    for (name, group) in manifest.skill_groups {
        let origin = group.repository.as_ref().unwrap_or(&revision);
        let mut files = BTreeMap::new();
        for path in group.files {
            if !path.ends_with(".md") || files.contains_key(&path) {
                return Err(bad("skill groups require distinct Markdown paths"));
            }
            let text = git_file(s, org, origin, &path).await?;
            size += text.len();
            if size > LIMIT {
                return Err(bad("published catalog exceeds 48 KiB"));
            }
            files.insert(path, text);
        }
        skills.groups.insert(
            name,
            brokkr_agent::skills::Group {
                selector: group.selector,
                files,
            },
        );
    }
    Ok(Catalog {
        publication: Some(revision),
        sources: manifest.sources,
        skills,
    })
}
async fn save(
    State(s): State<App>,
    Path(org): Path<String>,
    h: HeaderMap,
    Json(change): Json<Change>,
) -> Result<Json<Value>> {
    s.authorize(&org, &h, Action::Policies, true).await?;
    let (previous, _) = load(&s, &org).await?;
    if revision(&previous) != change.revision {
        return Err(crate::api::Error(
            StatusCode::CONFLICT,
            "Knowledge base changed. Reload before saving.".into(),
        ));
    }
    let catalog = publish(&s, &org, change.repository).await?;
    for source in catalog.sources.values() {
        if let Source::Connection {
            endpoint,
            secret_bundle,
        } = source
        {
            let target = endpoints(&s, &org)?
                .get(endpoint)
                .ok_or_else(|| bad("unknown platform endpoint"))?;
            if matches!(target, KnowledgeEndpoint::File(_)) && secret_bundle.is_some() {
                return Err(bad("File snapshots do not take credentials."));
            }
        }
    }
    let document = serde_json::to_string(&catalog).map_err(unavailable)?;
    let digest = brando_crypto::sha256_hex(document.as_bytes());
    s.send(
        &org,
        Uuid::new_v4().to_string(),
        Operation::Workspace(Update::Knowledge { previous, document }),
    )
    .await?;
    Ok(Json(json!({"revision":digest})))
}
fn binding(s: &Api, org: &str, endpoint: &str, name: &str) -> Result<(SettingsScope, Vec<u8>)> {
    if !valid_id(name) {
        return Err(bad("invalid bundle name"));
    }
    let Some(KnowledgeEndpoint::Https(url)) = endpoints(s, org)?.get(endpoint) else {
        return Err(bad("select an approved HTTPS endpoint"));
    };
    let scope = SettingsScope::Knowledge {
        endpoint: endpoint.to_owned(),
        origin_digest: brando_crypto::sha256_hex(url.as_str().as_bytes()),
    };
    let aad = serde_json::to_vec(&(org, &scope, name)).map_err(unavailable)?;
    Ok((scope, aad))
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Token {
    token: String,
}
async fn set_bundle(
    State(s): State<App>,
    Path((org, endpoint, name)): Path<(String, String, String)>,
    h: HeaderMap,
    Json(token): Json<Token>,
) -> Result<StatusCode> {
    s.authorize(&org, &h, Action::Policies, true).await?;
    if token.token.is_empty()
        || token.token.len() > 8192
        || !token.token.bytes().all(|c| c.is_ascii_graphic())
    {
        return Err(bad("invalid bearer token"));
    }
    let (scope, aad) = binding(&s, &org, &endpoint, &name)?;
    let sealed = crate::workspace::seal(&s, SEAL, &aad, token.token.as_bytes())?;
    store_bundle(&s, &org, scope, name, Some(sealed)).await
}
async fn remove_bundle(
    State(s): State<App>,
    Path((org, endpoint, name)): Path<(String, String, String)>,
    h: HeaderMap,
) -> Result<StatusCode> {
    s.authorize(&org, &h, Action::Policies, true).await?;
    let (scope, _) = binding(&s, &org, &endpoint, &name)?;
    store_bundle(&s, &org, scope, name, None).await
}
async fn store_bundle(
    s: &Api,
    org: &str,
    scope: SettingsScope,
    name: String,
    value: Option<String>,
) -> Result<StatusCode> {
    s.send(
        org,
        Uuid::new_v4().to_string(),
        Operation::Workspace(Update::Set {
            scope,
            kind: Kind::Secret,
            name,
            value,
        }),
    )
    .await?;
    Ok(StatusCode::NO_CONTENT)
}
#[derive(Serialize, Deserialize)]
pub struct Evidence {
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub tool_sources: BTreeMap<String, String>,
    pub sources: BTreeMap<String, Vec<Document>>,
}
async fn read_source(
    s: &Api,
    org: &str,
    endpoint: &str,
    bundle: Option<&str>,
) -> Result<Vec<Document>> {
    let target = endpoints(s, org)?
        .get(endpoint)
        .ok_or_else(|| bad("source endpoint is unavailable"))?;
    let mut bytes = Vec::new();
    match target {
        KnowledgeEndpoint::File(path) => {
            tokio::fs::File::open(path)
                .await
                .map_err(|_| bad("source snapshot is unavailable"))?
                .take((LIMIT + 1) as u64)
                .read_to_end(&mut bytes)
                .await
                .map_err(unavailable)?;
        }
        KnowledgeEndpoint::Https(url) => {
            let mut req = s
                .http
                .get(url.clone())
                .header("Accept", "application/json")
                .header("User-Agent", "hackman-search/0.1");
            if let Some(name) = bundle {
                let (scope, aad) = binding(s, org, endpoint, name)?;
                let View::Settings(settings) = s.query(org, Selection::Settings(scope)).await?
                else {
                    return Err(unavailable("unexpected secret view"));
                };
                let sealed = settings
                    .secrets
                    .get(name)
                    .ok_or_else(|| bad("source credential bundle is unavailable"))?;
                let token = crate::workspace::open(s, SEAL, &aad, sealed)?;
                req = req.bearer_auth(String::from_utf8(token).map_err(unavailable)?);
            }
            let response = req
                .send()
                .await
                .map_err(|_| bad("source connection failed"))?;
            bytes = bounded(response).await?;
        }
    }
    if bytes.len() > LIMIT {
        return Err(bad("source snapshot exceeds 48 KiB"));
    }
    serde_json::from_slice(&bytes)
        .map_err(|_| bad("expected a JSON array of records with id, title and text"))
}
pub async fn capture(s: &Api, org: &str, catalog: &Catalog) -> Result<Evidence> {
    if catalog.sources.is_empty() {
        return Err(bad(
            "Configure a knowledge source in Platform before searching.",
        ));
    }
    let mut sources = BTreeMap::new();
    let mut tool_sources = BTreeMap::new();
    let mut bytes = 0;
    for (id, source) in &catalog.sources {
        let records = match source {
            Source::AgentTool { description } => {
                tool_sources.insert(id.clone(), description.clone());
                continue;
            }
            Source::Documents { records } => records.clone(),
            Source::Connection {
                endpoint,
                secret_bundle,
            } => read_source(s, org, endpoint, secret_bundle.as_deref()).await?,
        };
        validate_records(&records).map_err(|e| bad(&e.to_string()))?;
        bytes += serde_json::to_vec(&records).map_err(unavailable)?.len();
        if bytes > LIMIT {
            return Err(bad(
                "Combined search evidence exceeds the 48 KiB sandbox context limit.",
            ));
        }
        sources.insert(id.clone(), records);
    }
    Ok(Evidence {
        sources,
        tool_sources,
    })
}
