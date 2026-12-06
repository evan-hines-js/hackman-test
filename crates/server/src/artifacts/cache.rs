//! CacheService v2 RPCs use the same signed block-blob transport as artifacts.
use super::*;
use brokkr_engine::cache::{Cache, scope};

pub(super) async fn catalog(s: &Api, org: &str, scope: &str) -> Result<Cache> {
    match s.query(org, Selection::Cache(scope.into())).await? {
        View::Cache(entries) => Ok(entries),
        _ => Err(unavailable("unexpected cache view")),
    }
}

pub(super) async fn write(
    s: &Api,
    org: &str,
    job: &JobId,
    key: &str,
    version: &str,
    write: Write,
) -> Result<i64> {
    let op = Operation::Cache {
        job: job.clone(),
        key: key.into(),
        version: version.into(),
        write,
    };
    match s.send(org, format!("cache/{}", Uuid::new_v4()), op).await? {
        Reply::ArtifactId(id) => Ok(id),
        _ => Err(unavailable("unexpected cache reply")),
    }
}

#[derive(Deserialize)]
pub(super) struct Request {
    key: String,
    version: String,
    #[serde(default, alias = "restoreKeys")]
    restore_keys: Vec<String>,
    #[serde(alias = "sizeBytes")]
    size_bytes: Option<Value>,
}

pub(super) async fn rpc(
    State(s): State<App>,
    Path(method): Path<String>,
    headers: HeaderMap,
    Json(p): Json<Request>,
) -> Result<Json<Value>> {
    let (org, job, run) = s.active_job(&headers).await?;
    let branch = scope(&run, &p.version, false).map_err(|e| bad(&e.to_string()))?;
    let signed = |key: &str, scope: &str, id: i64, kind| {
        signed_blob(
            &s,
            &org,
            &job,
            id,
            kind,
            json!({"job":job,"id":id,"name":key,"version":p.version,"scope":scope}),
        )
    };
    let now = s.clock.now_millis();
    let response = match method.as_str() {
        "CreateCacheEntry" => {
            match write(
                &s,
                &org,
                &job,
                &p.key,
                &p.version,
                Write::Create { expires_ms: None },
            )
            .await
            {
                Ok(id) => {
                    json!({"ok":true,"signed_upload_url":signed(&p.key,&branch,id,"artifact-upload")?})
                }
                Err(e) if e.1.contains("cache key already reserved") => json!({"ok":false}),
                Err(e) => return Err(e),
            }
        }
        "FinalizeCacheEntryUpload" => {
            let cache = catalog(&s, &org, &branch).await?;
            let entry = cache.entries.get(&p.key).ok_or_else(missing)?;
            if entry.owner != job {
                return Err(unauthorized());
            }
            let blob = entry.blob().ok_or_else(missing)?;
            let parts = blob
                .manifest
                .as_ref()
                .ok_or_else(|| bad("cache upload incomplete"))?;
            let size = p
                .size_bytes
                .as_ref()
                .and_then(|v| v.as_u64().or_else(|| v.as_str()?.parse().ok()));
            if size.is_some_and(|bytes| bytes != blob.bytes()) {
                return Err(bad("cache size mismatch"));
            }
            let store = crate::artifact_storage::chunks(&s, &org, blob).await?;
            let sha = store.digest(&org, parts).await.map_err(unavailable)?;
            let id = write(
                &s,
                &org,
                &job,
                &p.key,
                &p.version,
                Write::Finalize {
                    id: blob.id,
                    manifest: parts.clone(),
                    sha,
                },
            )
            .await?;
            json!({"ok":true,"entry_id":id.to_string()})
        }
        "GetCacheEntryDownloadURL" => {
            let default = scope(&run, &p.version, true)
                .ok()
                .filter(|other| *other != branch);
            for allowed in std::iter::once(branch).chain(default) {
                let cache = catalog(&s, &org, &allowed).await?;
                if let Some((key, entry)) = cache.find(&p.key, &p.restore_keys, now) {
                    let id = entry.blob().ok_or_else(missing)?.id;
                    return Ok(Json(
                        json!({"ok":true,"matched_key":key,"signed_download_url":signed(key,&allowed,id,"artifact-download")?}),
                    ));
                }
            }
            json!({"ok":false})
        }
        _ => return Err(missing()),
    };
    Ok(Json(response))
}
