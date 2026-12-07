//! A signed delivery selects a configured Git forge and immutable revision.
use crate::{
    api::{Api, App, Error, Result, bad, unauthorized, unavailable},
    config::Connection,
};
use axum::{
    Json, Router,
    body::Bytes,
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    routing::post,
};
use brokkr_engine::workflow::Workflow;
use serde_json::{Value, json};
use std::collections::BTreeSet;
use url::Url;
use uuid::Uuid;

pub fn router() -> Router<App> {
    Router::new()
        .route("/webhooks/git_repo/{org}/{connection}", post(push))
        .route(
            "/webhooks/git_repo/{org}/{connection}/dispatches",
            post(dispatch),
        )
}
fn field<'a>(v: &'a Value, name: &str) -> Result<&'a str> {
    v[name]
        .as_str()
        .filter(|x| !x.is_empty())
        .ok_or_else(|| bad("missing event field"))
}
fn header<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers.get(name)?.to_str().ok()
}
fn verify(conn: &Connection, supplied: Option<&str>, bytes: &[u8]) -> Result<Value> {
    let actual = supplied
        .and_then(|s| hex::decode(s).ok())
        .ok_or_else(unauthorized)?;
    let expected = brando_crypto::hmac_sha256(conn.webhook_secret.as_bytes(), bytes);
    if !brando_crypto::constant_time_eq(&actual, &expected) {
        return Err(unauthorized());
    }
    serde_json::from_slice(bytes).map_err(|_| bad("invalid event JSON"))
}
pub(crate) fn repository<'a>(org: &str, full: &'a str) -> Result<&'a str> {
    let (owner, name) = full
        .split_once('/')
        .ok_or_else(|| bad("invalid repository"))?;
    if owner != org {
        return Err(Error(
            StatusCode::FORBIDDEN,
            "repository outside organization".into(),
        ));
    }
    if name.is_empty()
        || name == "."
        || name == ".."
        || !name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
    {
        return Err(bad("invalid repository"));
    }
    Ok(name)
}
pub(crate) fn url(conn: &Connection, org: &str, repo: &str, path: &[&str]) -> Result<Url> {
    if github(conn) {
        let mut target = Url::parse("https://api.github.com").map_err(unavailable)?;
        target
            .path_segments_mut()
            .map_err(|_| bad("invalid git origin"))?
            .extend(["repos", org, repo])
            .extend(path);
        return Ok(target);
    }
    let mut target = conn.origin.clone();
    target
        .path_segments_mut()
        .map_err(|_| bad("invalid git origin"))?
        .pop_if_empty()
        .extend(["api", "v1", "repos", org, repo])
        .extend(path);
    Ok(target)
}
pub(crate) fn github(conn: &Connection) -> bool {
    conn.origin.as_str() == "https://github.com/"
}
fn bound(conn: &Connection, full: &str) -> Result<()> {
    if conn.repository.as_deref().is_some_and(|repo| repo != full) {
        return Err(Error(
            StatusCode::FORBIDDEN,
            "repository outside connection".into(),
        ));
    }
    Ok(())
}
pub(crate) fn get(s: &Api, conn: &Connection, url: Url) -> reqwest::RequestBuilder {
    authenticate(s.http.get(url), conn)
}
pub(crate) fn authenticate(
    req: reqwest::RequestBuilder,
    conn: &Connection,
) -> reqwest::RequestBuilder {
    match &conn.api_token {
        Some(token) => req.header("authorization", format!("token {token}")),
        None => req,
    }
}
fn files(commits: &Value) -> BTreeSet<&str> {
    commits
        .as_array()
        .into_iter()
        .flatten()
        .flat_map(|c| ["added", "modified", "removed"].map(|k| &c[k]))
        .filter_map(Value::as_array)
        .flatten()
        .filter_map(Value::as_str)
        .collect()
}
async fn push(
    State(s): State<App>,
    Path((org, id)): Path<(String, String)>,
    headers: HeaderMap,
    bytes: Bytes,
) -> Result<(StatusCode, Json<Value>)> {
    let conn = &crate::connections::get(&s, &org, &id).await?;
    let (signature, kind) = if github(conn) {
        (
            header(&headers, "x-hub-signature-256").and_then(|v| v.strip_prefix("sha256=")),
            header(&headers, "x-github-event"),
        )
    } else {
        (
            header(&headers, "x-gitea-signature"),
            header(&headers, "x-gitea-event"),
        )
    };
    let body = verify(conn, signature, &bytes)?;
    if kind != Some("push") {
        return Ok((StatusCode::OK, Json(json!({"dispatched":0,"ignored":true}))));
    }
    let full = field(&body["repository"], "full_name")?;
    bound(conn, full)?;
    let repo = repository(&org, full)?;
    let event = json!({"repo":full,"name":"push","ref":field(&body,"ref")?,"sha":field(&body,"after")?,
        "github_event":body,"repository":body["repository"],"changed_files":files(&body["commits"]),"actor":body["pusher"]["username"].as_str().or_else(||body["sender"]["login"].as_str()),
        "server_url":conn.origin.as_str().trim_end_matches('/')});
    trigger(&s, &org, repo, conn, &headers, event).await
}
async fn dispatch(
    State(s): State<App>,
    Path((org, id)): Path<(String, String)>,
    headers: HeaderMap,
    bytes: Bytes,
) -> Result<(StatusCode, Json<Value>)> {
    let conn = &crate::connections::get(&s, &org, &id).await?;
    let signature = header(&headers, "x-hub-signature-256").and_then(|s| s.strip_prefix("sha256="));
    let body = verify(conn, signature, &bytes)?;
    let full = field(&body, "repo")?;
    bound(conn, full)?;
    let repo = repository(&org, full)?;
    let action = field(&body, "event_type")?;
    let requested = body.get("ref").map(|_| field(&body, "ref")).transpose()?;
    let branch = requested.map(|r| r.strip_prefix("refs/heads/").unwrap_or(r));
    let (branch, sha) = crate::connections::branch_head(&s, conn, &org, repo, branch).await?;
    let event = json!({"name":"repository_dispatch","repo":full,"ref":format!("refs/heads/{branch}"),"sha":sha,
        "github_event":body,"actor":body["actor"],"action":action,"client_payload":body.get("client_payload").cloned().unwrap_or_else(||json!({})),
        "server_url":conn.origin.as_str().trim_end_matches('/')});
    trigger(&s, &org, repo, conn, &headers, event).await
}
async fn trigger(
    s: &Api,
    org: &str,
    repo: &str,
    conn: &Connection,
    h: &HeaderMap,
    event: Value,
) -> Result<(StatusCode, Json<Value>)> {
    let sha = field(&event, "sha")?;
    if ![40, 64].contains(&sha.len()) || !sha.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(bad("invalid git revision"));
    }
    let delivery = header(h, "x-gitea-delivery")
        .or_else(|| header(h, "x-github-delivery"))
        .or_else(|| header(h, "idempotency-key"))
        .map(str::to_owned)
        .unwrap_or_else(|| Uuid::new_v4().to_string());
    let dispatch_file = async |name: &str| -> Result<Option<String>> {
        let yaml = workflow_file(s, conn, org, repo, sha, name).await?;
        let wf = Workflow::parse(&yaml).map_err(|_| bad("invalid workflow file"))?;
        if !wf
            .matches(&event)
            .map_err(|_| bad("invalid workflow filter"))?
        {
            return Ok(None);
        }
        let key = format!("webhook/{repo}/{delivery}/{name}");
        let mut invocation = event.clone();
        invocation["workflow_path"] = json!(format!(".github/workflows/{name}"));
        crate::api::dispatch(s, org, &key, yaml, &invocation, None, Some(conn))
            .await
            .map(Some)
    };
    let mut runs = Vec::new();
    let mut errors = Vec::new();
    let mut status = StatusCode::OK;
    for name in workflow_names(s, conn, org, repo, sha).await? {
        match dispatch_file(&name).await {
            Ok(Some(id)) => runs.push(id),
            Ok(None) => {}
            Err(Error(code, message)) => {
                if status.is_success() || code.is_server_error() {
                    status = code;
                }
                errors.push(json!({"workflow":name,"status":code.as_u16(),"message":message}));
            }
        }
    }
    Ok((
        status,
        Json(json!({"dispatched":runs.len(),"run_ids":runs,"errors":errors})),
    ))
}

pub(crate) fn workflow_name(name: &str) -> bool {
    !name.contains(['/', '\\']) && (name.ends_with(".yaml") || name.ends_with(".yml"))
}
pub(crate) async fn workflow_names(
    s: &Api,
    conn: &Connection,
    org: &str,
    repo: &str,
    sha: &str,
) -> Result<Vec<String>> {
    let response = get(
        s,
        conn,
        url(conn, org, repo, &["contents", ".github", "workflows"])?,
    )
    .query(&[("ref", sha)])
    .send()
    .await
    .map_err(unavailable)?;
    if response.status() == StatusCode::NOT_FOUND {
        return Ok(Vec::new());
    }
    let entries: Vec<Value> = response
        .error_for_status()
        .map_err(|_| bad("forge could not list workflows"))?
        .json()
        .await
        .map_err(unavailable)?;
    let mut files = Vec::new();
    for entry in entries {
        let name = field(&entry, "name")?;
        if entry["type"] == "file" && workflow_name(name) {
            files.push(name.to_string());
        }
    }
    files.sort();
    Ok(files)
}
pub(crate) async fn workflow_file(
    s: &Api,
    conn: &Connection,
    org: &str,
    repo: &str,
    sha: &str,
    name: &str,
) -> Result<String> {
    if !workflow_name(name) {
        return Err(bad("invalid workflow filename"));
    }
    let path = if github(conn) { "contents" } else { "raw" };
    let mut req = get(
        s,
        conn,
        url(conn, org, repo, &[path, ".github", "workflows", name])?,
    );
    if github(conn) {
        req = req.header("accept", "application/vnd.github.raw+json");
    }
    let mut response = req
        .query(&[("ref", sha)])
        .send()
        .await
        .map_err(unavailable)?
        .error_for_status()
        .map_err(|_| bad("workflow file unavailable at this revision"))?;
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(unavailable)? {
        if bytes.len() + chunk.len() > 1024 * 1024 {
            return Err(bad("workflow exceeds 1 MiB"));
        }
        bytes.extend_from_slice(&chunk);
    }
    String::from_utf8(bytes).map_err(|_| bad("workflow file must be UTF-8"))
}
