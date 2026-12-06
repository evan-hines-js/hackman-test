//! GitHub Actions Results Twirp RPCs and signed Azure block-blob transfers.
use crate::{
    api::{Api, App, Error, Result, bad, missing, unauthorized, unavailable},
    auth, message,
};
use axum::{
    Json, Router,
    body::Bytes,
    extract::{DefaultBodyLimit, Path, Query, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::{post, put},
};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use brokkr_engine::{
    artifacts::{Artifact, Catalog, Write},
    queue::{JobId, Operation, Reply, Selection, View},
};
use serde::Deserialize;
use serde_json::{Value, json};
use uuid::Uuid;

mod cache;

pub fn router() -> Router<App> {
    Router::new()
        .route(
            "/twirp/github.actions.results.api.v1.CacheService/{method}",
            post(cache::rpc).layer(DefaultBodyLimit::max(64 << 10)),
        )
        .route(
            "/twirp/github.actions.results.api.v1.ArtifactService/{method}",
            post(rpc).layer(DefaultBodyLimit::max(64 << 10)),
        )
        .route(
            "/_brokkr/artifacts/{run}/{id}",
            put(upload)
                .get(download)
                .layer(DefaultBodyLimit::max(64 << 20)),
        )
}
async fn catalog(s: &Api, org: &str, run: &str) -> Result<Catalog> {
    match s.query(org, Selection::Artifacts(run.into())).await? {
        View::Artifacts(a) => Ok(a),
        _ => Err(unavailable("unexpected artifact view")),
    }
}
async fn write(s: &Api, org: &str, job: &JobId, name: &str, write: Write) -> Result<i64> {
    let op = Operation::Artifact {
        job: job.clone(),
        name: name.into(),
        write,
    };
    match s
        .send(org, format!("artifact/{}", Uuid::new_v4()), op)
        .await?
    {
        Reply::ArtifactId(id) => Ok(id),
        _ => Err(unavailable("unexpected artifact reply")),
    }
}
fn signed(s: &Api, org: &str, job: &JobId, name: &str, id: i64, kind: &str) -> Result<String> {
    signed_blob(
        s,
        org,
        job,
        id,
        kind,
        json!({"job":job,"id":id,"name":name}),
    )
}
fn signed_blob(
    s: &Api,
    org: &str,
    job: &JobId,
    id: i64,
    kind: &str,
    claims: Value,
) -> Result<String> {
    let sig = auth::mint(&s.key, kind, org, s.now(), 3600, claims).map_err(unavailable)?;
    Ok(format!(
        "{}/_brokkr/artifacts/{}/{id}?sig={sig}",
        s.config.origin(),
        job.run
    ))
}
fn ident(run: &str, a: &Artifact) -> String {
    message::guid(
        &JobId {
            run: run.into(),
            index: a.producer,
        },
        "job",
    )
    .to_string()
}
fn timestamp(ms: i64) -> Option<String> {
    chrono::DateTime::from_timestamp_millis(ms)
        .map(|v| v.to_rfc3339_opts(chrono::SecondsFormat::Millis, true))
}
#[derive(Default, Deserialize)]
struct Params {
    name: Option<String>,
    #[serde(alias = "workflowRunBackendId")]
    workflow_run_backend_id: Option<String>,
    #[serde(alias = "workflowJobRunBackendId")]
    workflow_job_run_backend_id: Option<String>,
    #[serde(alias = "expiresAt")]
    expires_at: Option<chrono::DateTime<chrono::Utc>>,
    #[serde(alias = "nameFilter")]
    name_filter: Option<String>,
    #[serde(alias = "idFilter")]
    id_filter: Option<String>,
    size: Option<Value>,
    hash: Option<String>,
}
fn list_artifacts(catalog: &Catalog, job: &JobId, p: &Params, now: i64) -> Json<Value> {
    let rows=catalog.entries.iter().filter(|(name,a)|a.visible(now) &&
            p.name_filter.as_ref().is_none_or(|f|f==*name) &&
            p.id_filter.as_ref().is_none_or(|f|f==&a.id.to_string())).map(|(name,a)|{
            json!({"workflow_run_backend_id":job.run,"workflow_job_run_backend_id":ident(&job.run,a),
                "database_id":a.id.to_string(),"name":name,"size":a.bytes().to_string(),"created_at":timestamp(a.created_ms),
                "digest":a.digest.as_ref().map(|d|format!("sha256:{d}"))})
        }).collect::<Vec<_>>();
    Json(json!({"artifacts":rows}))
}

async fn rpc(
    State(s): State<App>,
    Path(method): Path<String>,
    headers: HeaderMap,
    Json(p): Json<Params>,
) -> Result<Json<Value>> {
    let (org, job, _) = s.active_job(&headers).await?;
    if p.workflow_run_backend_id
        .as_ref()
        .is_some_and(|r| r != &job.run)
    {
        return Err(unauthorized());
    }
    let now = s.clock.now_millis();
    let catalog = catalog(&s, &org, &job.run).await?;
    if method == "ListArtifacts" {
        return Ok(list_artifacts(&catalog, &job, &p, now));
    }
    let name = p
        .name
        .as_deref()
        .ok_or_else(|| bad("missing artifact name"))?;
    let caller = message::guid(&job, "job").to_string();
    if matches!(method.as_str(), "CreateArtifact" | "FinalizeArtifact")
        && p.workflow_job_run_backend_id
            .as_ref()
            .is_some_and(|j| j != &caller)
    {
        return Err(unauthorized());
    }
    if method == "CreateArtifact" {
        let id = write(
            &s,
            &org,
            &job,
            name,
            Write::Create {
                expires_ms: p.expires_at.map(|d| d.timestamp_millis()),
            },
        )
        .await?;
        return Ok(Json(
            json!({"ok":true,"signed_upload_url":signed(&s,&org,&job,name,id,"artifact-upload")?}),
        ));
    }
    let a = catalog.entries.get(name).ok_or_else(missing)?;
    let id = a.id;
    let response = match method.as_str() {
        "FinalizeArtifact" => {
            let parts = a
                .manifest
                .as_ref()
                .ok_or_else(|| bad("artifact upload incomplete"))?;
            let size = p
                .size
                .as_ref()
                .and_then(|v| v.as_u64().or_else(|| v.as_str()?.parse().ok()));
            if a.producer != job.index {
                return Err(unauthorized());
            }
            if size != Some(a.bytes()) {
                return Err(bad("artifact size mismatch"));
            }
            let store = crate::artifact_storage::chunks(&s, &org, a).await?;
            let sha = store.digest(&org, parts).await.map_err(unavailable)?;
            if p.hash
                .as_ref()
                .is_some_and(|h| h != &format!("sha256:{sha}"))
            {
                return Err(bad("artifact digest mismatch"));
            }
            write(
                &s,
                &org,
                &job,
                name,
                Write::Finalize {
                    id,
                    manifest: parts.clone(),
                    sha,
                },
            )
            .await?;
            json!({"ok":true,"artifact_id":id.to_string()})
        }
        "GetSignedArtifactURL" | "DeleteArtifact" => {
            if !a.visible(now)
                || p.workflow_job_run_backend_id
                    .as_ref()
                    .is_some_and(|j| j != &ident(&job.run, a))
            {
                return Err(missing());
            }
            if method == "DeleteArtifact" {
                write(&s, &org, &job, name, Write::Delete { id }).await?;
                json!({"ok":true,"artifact_id":id.to_string()})
            } else {
                json!({"signed_url":signed(&s,&org,&job,name,id,"artifact-download")?})
            }
        }
        _ => return Err(missing()),
    };
    Ok(Json(response))
}
#[derive(Deserialize)]
struct BlobQuery {
    sig: String,
    comp: Option<String>,
    blockid: Option<String>,
}
struct Blob {
    org: String,
    job: JobId,
    name: String,
    artifact: Artifact,
    version: Option<String>,
}
async fn authorized(s: &Api, path: (String, i64), query: &BlobQuery, kind: &str) -> Result<Blob> {
    let claims = auth::verify(&s.key, &query.sig, kind, s.now()).map_err(|_| unauthorized())?;
    let org = claims["org"].as_str().ok_or_else(unauthorized)?;
    let name = claims["name"].as_str().ok_or_else(unauthorized)?;
    let job: JobId = serde_json::from_value(claims["job"].clone()).map_err(|_| unauthorized())?;
    if path.0 != job.run || claims["id"].as_i64() != Some(path.1) {
        return Err(unauthorized());
    }
    let version = claims["version"].as_str().map(str::to_owned);
    let artifact = if version.is_some() {
        let scope = claims["scope"].as_str().ok_or_else(unauthorized)?;
        cache::catalog(s, org, scope)
            .await?
            .entries
            .get(name)
            .and_then(|e| e.blob().cloned())
    } else {
        catalog(s, org, &job.run).await?.entries.remove(name)
    }
    .filter(|a| a.id == path.1 && a.expires_ms.is_none_or(|t| s.clock.now_millis() < t))
    .ok_or_else(missing)?;
    Ok(Blob {
        org: org.into(),
        job,
        name: name.into(),
        artifact,
        version,
    })
}
#[derive(Deserialize)]
#[serde(rename = "BlockList", deny_unknown_fields)]
struct BlockList {
    #[serde(rename = "Latest", default)]
    latest: Vec<String>,
}
async fn upload(
    State(s): State<App>,
    Path(path): Path<(String, i64)>,
    Query(q): Query<BlobQuery>,
    body: Bytes,
) -> Result<Response> {
    let b = authorized(&s, path, &q, "artifact-upload").await?;
    let id = b.artifact.id;
    if b.artifact.digest.is_some() {
        return Err(Error(StatusCode::CONFLICT, "artifact finalized".into()));
    }
    if !s
        .read(&b.org, &b.job.run)
        .await?
        .job_active(b.job.index, s.clock.now_millis())
    {
        return Err(unauthorized());
    }
    let store = crate::artifact_storage::chunks(&s, &b.org, &b.artifact).await?;
    let op = match q.comp.as_deref() {
        None => Write::Put {
            id,
            chunk: store.put(&b.org, body).await.map_err(unavailable)?,
        },
        Some("block") => {
            let block = q
                .blockid
                .filter(|v| {
                    STANDARD
                        .decode(v)
                        .is_ok_and(|b| !b.is_empty() && b.len() <= 64)
                })
                .ok_or_else(|| bad("invalid block ID"))?;
            Write::Stage {
                id,
                block,
                chunk: store.put(&b.org, body).await.map_err(unavailable)?,
            }
        }
        Some("blocklist") => {
            if body.len() > 2 << 20 {
                return Err(bad("block list too large"));
            }
            let list: BlockList =
                quick_xml::de::from_reader(body.as_ref()).map_err(|_| bad("invalid block list"))?;
            Write::Commit {
                id,
                blocks: list.latest,
            }
        }
        _ => return Err(bad("unknown blob operation")),
    };
    if let Some(version) = &b.version {
        cache::write(&s, &b.org, &b.job, &b.name, version, op).await?;
    } else {
        write(&s, &b.org, &b.job, &b.name, op).await?;
    }
    Ok((
        StatusCode::CREATED,
        [
            ("etag", format!("\"{id}\"")),
            ("x-ms-request-id", Uuid::new_v4().to_string()),
        ],
    )
        .into_response())
}
async fn download(
    State(s): State<App>,
    Path(path): Path<(String, i64)>,
    Query(q): Query<BlobQuery>,
    headers: HeaderMap,
) -> Result<Response> {
    let b = authorized(&s, path, &q, "artifact-download").await?;
    if !b.artifact.visible(s.clock.now_millis()) {
        return Err(missing());
    }
    let store = crate::artifact_storage::chunks(&s, &b.org, &b.artifact).await?;
    let size = b.artifact.bytes();
    let mut response = Response::builder()
        .header(
            "content-type",
            if b.version.is_some() {
                "application/octet-stream"
            } else {
                "application/zip"
            },
        )
        .header("accept-ranges", "bytes")
        .header(
            "etag",
            format!("\"{}\"", b.artifact.digest.as_deref().unwrap_or_default()),
        )
        .header("x-ms-blob-type", "BlockBlob");
    let range = if let Some(raw) = headers.get("x-ms-range").or_else(|| headers.get("range")) {
        let Some(range) = raw.to_str().ok().and_then(|s| byte_range(s, size)) else {
            return Response::builder()
                .status(StatusCode::RANGE_NOT_SATISFIABLE)
                .header("content-range", format!("bytes */{size}"))
                .body(axum::body::Body::empty())
                .map_err(unavailable);
        };
        response = response.status(StatusCode::PARTIAL_CONTENT).header(
            "content-range",
            format!("bytes {}-{}/{size}", range.start, range.end - 1),
        );
        range
    } else {
        0..size
    };
    let parts = b.artifact.manifest.ok_or_else(missing)?;
    response
        .header("content-length", range.end - range.start)
        .body(store.body_range(b.org, parts, range))
        .map_err(unavailable)
}

fn byte_range(header: &str, size: u64) -> Option<std::ops::Range<u64>> {
    let (start, end) = header.strip_prefix("bytes=")?.split_once('-')?;
    if start.is_empty() {
        let suffix = end.parse::<u64>().ok()?;
        return (size > 0 && suffix > 0).then(|| size.saturating_sub(suffix)..size);
    }
    let from = start.parse::<u64>().ok()?;
    let to = if end.is_empty() {
        size
    } else {
        end.parse::<u64>().ok()?.saturating_add(1).min(size)
    };
    (from < to).then_some(from..to)
}
