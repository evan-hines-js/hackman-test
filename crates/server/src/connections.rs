//! Connection credentials remain sealed in the queue. The webhook resolves
//! its tenant and configured URL before decoding repository-controlled input.
use crate::{
    access::Action,
    api::{Api, App, Result, bad, missing, unavailable},
    config::Connection,
    workspace::{open, seal},
};
use axum::{
    Json, Router,
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode},
    routing::{get as list_route, post, put},
};
use brokkr_engine::{
    queue::{Operation, Selection, View},
    workspace::Update,
};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use uuid::Uuid;
const LABEL: &str = "brokkr.gitea.connection.v1";
pub fn router() -> Router<App> {
    Router::new()
        .route("/api/orgs/{org}/repositories", post(register))
        .route(
            "/api/orgs/{org}/repositories/{id}/workflows",
            list_route(workflows),
        )
        .route(
            "/api/orgs/{org}/repositories/{id}/workflows/{workflow}",
            list_route(dispatch_form),
        )
        .route("/api/orgs/{org}/repositories/{id}/runs", post(run_workflow))
        .route("/api/orgs/{org}/connections", list_route(list))
        .route(
            "/api/orgs/{org}/connections/{id}",
            put(put_connection).delete(remove),
        )
}
async fn values(s: &Api, org: &str) -> Result<BTreeMap<String, Option<String>>> {
    let View::Connections(items) = s.query(org, Selection::Connections).await? else {
        return Err(unavailable("unexpected connections view"));
    };
    Ok(items)
}
fn decode(s: &Api, org: &str, id: &str, sealed: &str) -> Result<Connection> {
    let aad = serde_json::to_vec(&(org, id)).map_err(unavailable)?;
    serde_json::from_slice(&open(s, LABEL, &aad, sealed)?).map_err(unavailable)
}
pub async fn get(s: &Api, org: &str, id: &str) -> Result<Connection> {
    if !s.known_org(org).await? {
        return Err(missing());
    }
    if let Some(entry) = values(s, org).await?.get(id) {
        return decode(s, org, id, entry.as_deref().ok_or_else(missing)?);
    }
    s.config
        .organizations
        .get(org)
        .and_then(|o| o.git_connections.get(id))
        .cloned()
        .ok_or_else(missing)
}
async fn list(State(s): State<App>, Path(org): Path<String>, h: HeaderMap) -> Result<Json<Value>> {
    s.authorize(&org, &h, Action::View, false).await?;
    let mut connections = s
        .config
        .organizations
        .get(&org)
        .map(|o| o.git_connections.clone())
        .unwrap_or_default();
    for (id, value) in values(&s, &org).await? {
        match value {
            Some(sealed) => {
                let c = decode(&s, &org, &id, &sealed)?;
                connections.insert(id, c);
            }
            None => {
                connections.remove(&id);
            }
        }
    }
    let rows = connections
        .into_iter()
        .map(|(id, c)| {
            json!({"id":id,"origin":c.origin,"repository":c.repository,
        "type":if crate::webhook::github(&c) {"github"} else {"gitea"},
        "webhook":format!("{}/webhooks/git_repo/{org}/{id}",s.config.origin())})
        })
        .collect::<Vec<_>>();
    let origins = s
        .config
        .git_origins
        .iter()
        .chain(
            s.config
                .organizations
                .get(&org)
                .into_iter()
                .flat_map(|o| o.git_connections.values().map(|c| &c.origin)),
        )
        .collect::<std::collections::BTreeSet<_>>();
    Ok(Json(json!({"connections":rows,"origins":origins})))
}
fn allowed(s: &Api, org: &str, origin: &url::Url) -> bool {
    s.config.git_origins.contains(origin)
        || s.config
            .organizations
            .get(org)
            .is_some_and(|o| o.git_connections.values().any(|c| &c.origin == origin))
}
async fn save(s: &Api, org: &str, id: &str, entry: Option<String>) -> Result<StatusCode> {
    if id.is_empty()
        || id.len() > 128
        || !id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b))
    {
        return Err(bad("invalid connection id"));
    }
    s.send(
        org,
        format!("connection/{}", Uuid::new_v4()),
        Operation::Workspace(Update::Connection {
            id: id.into(),
            sealed: entry,
        }),
    )
    .await?;
    s.events.changed(org);
    Ok(StatusCode::NO_CONTENT)
}
async fn put_connection(
    State(s): State<App>,
    Path((org, id)): Path<(String, String)>,
    h: HeaderMap,
    Json(conn): Json<Connection>,
) -> Result<StatusCode> {
    s.authorize(&org, &h, Action::Connections, true).await?;
    conn.validate().map_err(|_| bad("invalid git connection"))?;
    if let Some(repo) = &conn.repository {
        crate::webhook::repository(&org, repo)?;
    }
    if !allowed(&s, &org, &conn.origin) {
        return Err(bad("git origin is outside the configured forge origins"));
    }
    let aad = serde_json::to_vec(&(&org, &id)).map_err(unavailable)?;
    let sealed = seal(
        &s,
        LABEL,
        &aad,
        &serde_json::to_vec(&conn).map_err(unavailable)?,
    )?;
    save(&s, &org, &id, Some(sealed)).await
}
async fn remove(
    State(s): State<App>,
    Path((org, id)): Path<(String, String)>,
    h: HeaderMap,
) -> Result<StatusCode> {
    s.authorize(&org, &h, Action::Connections, true).await?;
    get(&s, &org, &id).await?;
    save(&s, &org, &id, None).await
}

#[derive(serde::Deserialize)]
struct Register {
    origin: url::Url,
    repository: String,
    api_token: Option<String>,
    webhook_secret: String,
}
async fn register(
    State(s): State<App>,
    Path(org): Path<String>,
    h: HeaderMap,
    Json(input): Json<Register>,
) -> Result<Json<Value>> {
    s.authorize(&org, &h, Action::Connections, true).await?;
    let repo = crate::webhook::repository(&org, &input.repository)?;
    let conn = Connection {
        origin: input.origin,
        repository: Some(input.repository.clone()),
        webhook_secret: input.webhook_secret,
        api_token: input.api_token,
    };
    conn.validate()
        .map_err(|_| bad("choose a valid forge and a webhook secret of at least 32 characters"))?;
    if !allowed(&s, &org, &conn.origin) {
        return Err(bad("forge origin is not configured"));
    }
    forge_json(&s, &conn, &org, repo, &[]).await?;
    let id = format!(
        "repo-{}",
        brando_crypto::sha256_hex(format!("{}|{}", conn.origin, input.repository).as_bytes())
    );
    if s.config
        .organizations
        .get(&org)
        .is_some_and(|o| o.git_connections.contains_key(&id))
    {
        return Err(bad("repository already configured"));
    }
    let aad = serde_json::to_vec(&(&org, &id)).map_err(unavailable)?;
    let sealed = seal(
        &s,
        LABEL,
        &aad,
        &serde_json::to_vec(&conn).map_err(unavailable)?,
    )?;
    s.send(
        &org,
        format!("connection/{}", Uuid::new_v4()),
        Operation::Workspace(Update::RegisterRepository {
            id: id.clone(),
            sealed,
        }),
    )
    .await?;
    s.events.changed(&org);
    Ok(Json(
        json!({"id":id,"webhook":format!("{}/webhooks/git_repo/{org}/{id}",s.config.origin())}),
    ))
}
async fn forge_json(
    s: &Api,
    c: &Connection,
    org: &str,
    repo: &str,
    path: &[&str],
) -> Result<Value> {
    let response = crate::webhook::get(s, c, crate::webhook::url(c, org, repo, path)?)
        .send()
        .await
        .map_err(|_| bad("could not reach the configured forge"))?;
    if !response.status().is_success() {
        return Err(bad(
            "repository or branch unavailable; check its name and the forge read token",
        ));
    }
    response.json().await.map_err(unavailable)
}
#[derive(serde::Deserialize)]
struct Branch {
    branch: Option<String>,
}
pub(crate) async fn branch_head(
    s: &Api,
    c: &Connection,
    org: &str,
    repo: &str,
    branch: Option<&str>,
) -> Result<(String, String)> {
    let branch = match branch {
        Some(v) => v.to_owned(),
        None => forge_json(s, c, org, repo, &[]).await?["default_branch"]
            .as_str()
            .ok_or_else(|| bad("forge returned no default branch"))?
            .to_owned(),
    };
    if branch
        .split('/')
        .any(|v| v == "." || v == ".." || v.is_empty())
    {
        return Err(bad("invalid branch"));
    }
    let b = forge_json(s, c, org, repo, &["branches", &branch]).await?;
    let sha = b["commit"][if crate::webhook::github(c) {
        "sha"
    } else {
        "id"
    }]
    .as_str()
    .filter(|v| valid_sha(v))
    .ok_or_else(|| bad("invalid branch revision"))?
    .to_owned();
    Ok((branch, sha))
}
async fn workflows(
    State(s): State<App>,
    Path((org, id)): Path<(String, String)>,
    h: HeaderMap,
    Query(q): Query<Branch>,
) -> Result<Json<Value>> {
    s.authorize(&org, &h, Action::View, false).await?;
    let c = get(&s, &org, &id).await?;
    let repo = crate::webhook::repository(
        &org,
        c.repository
            .as_deref()
            .ok_or_else(|| bad("select a repository connection"))?,
    )?;
    let (branch, sha) = branch_head(
        &s,
        &c,
        &org,
        repo,
        q.branch.as_deref().filter(|v| !v.is_empty()),
    )
    .await?;
    let files = crate::webhook::workflow_names(&s, &c, &org, repo, &sha).await?;
    Ok(Json(json!({"branch":branch,"sha":sha,"workflows":files})))
}
#[derive(serde::Deserialize)]
struct Revision {
    sha: String,
}

async fn manual_workflow(
    s: &Api,
    c: &Connection,
    org: &str,
    sha: &str,
    name: &str,
) -> Result<(String, Value)> {
    let repo = crate::webhook::repository(
        org,
        c.repository
            .as_deref()
            .ok_or_else(|| bad("select a repository connection"))?,
    )?;
    let yaml = crate::webhook::workflow_file(s, c, org, repo, sha, name).await?;
    let workflow =
        brokkr_engine::workflow::Workflow::parse(&yaml).map_err(|e| bad(&e.to_string()))?;
    if !workflow
        .matches(&json!({"name":"workflow_dispatch"}))
        .map_err(|e| bad(&e.to_string()))?
    {
        return Err(bad("This workflow does not declare workflow_dispatch."));
    }
    Ok((yaml, workflow.on["workflow_dispatch"]["inputs"].clone()))
}

async fn dispatch_form(
    State(s): State<App>,
    Path((org, id, workflow)): Path<(String, String, String)>,
    h: HeaderMap,
    Query(revision): Query<Revision>,
) -> Result<Json<Value>> {
    s.authorize(&org, &h, Action::View, false).await?;
    if !valid_sha(&revision.sha) {
        return Err(bad("invalid workflow revision"));
    }
    let c = get(&s, &org, &id).await?;
    let (_, inputs) = manual_workflow(&s, &c, &org, &revision.sha, &workflow).await?;
    Ok(Json(json!({"inputs":inputs})))
}

fn valid_sha(value: &str) -> bool {
    [40, 64].contains(&value.len()) && value.bytes().all(|b| b.is_ascii_hexdigit())
}

#[derive(serde::Deserialize)]
struct Launch {
    branch: String,
    sha: String,
    workflow: String,
    #[serde(default)]
    inputs: BTreeMap<String, String>,
}
async fn run_workflow(
    State(s): State<App>,
    Path((org, id)): Path<(String, String)>,
    h: HeaderMap,
    Json(input): Json<Launch>,
) -> Result<Json<Value>> {
    s.authorize(&org, &h, Action::Submit, true).await?;
    let c = get(&s, &org, &id).await?;
    let full = c
        .repository
        .as_deref()
        .ok_or_else(|| bad("select a repository connection"))?;
    let repo = crate::webhook::repository(&org, full)?;
    let (branch, sha) = branch_head(&s, &c, &org, repo, Some(&input.branch)).await?;
    if sha != input.sha {
        return Err(bad("branch changed; reload workflows and try again"));
    }
    let (yaml, _) = manual_workflow(&s, &c, &org, &sha, &input.workflow).await?;
    let event = json!({"repo":full,"name":"workflow_dispatch","inputs":input.inputs,"ref":format!("refs/heads/{branch}"),"sha":sha,"workflow_path":format!(".github/workflows/{}",input.workflow),"server_url":c.origin.as_str().trim_end_matches('/')});
    let key = h
        .get("idempotency-key")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| Uuid::parse_str(v).ok())
        .ok_or_else(|| bad("expected a UUID idempotency key"))?;
    let run = crate::api::dispatch(
        &s,
        &org,
        &format!("manual/{id}/{key}"),
        yaml,
        &event,
        None,
        Some(&c),
    )
    .await?;
    Ok(Json(json!({"run_id":run})))
}
