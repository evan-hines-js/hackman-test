//! Brando pins the current store to each new artifact. Retired stores remain
//! available to the artifacts that still reference them; keys can rotate.
use crate::{
    access::Action,
    api::{Api, App, Result, bad, missing, unavailable},
    chunks::Chunks,
    s3::Connection,
    workspace::{open, seal},
};
use axum::{
    Json, Router,
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    routing::{delete, get},
};
use brokkr_engine::{
    artifacts::Artifact,
    queue::{Operation, Selection, View},
    workspace::{Stores, Update},
};
use serde_json::{Value, json};
use std::sync::Arc;
use uuid::Uuid;
const LABEL: &str = "brokkr.artifact-store.v1";

pub fn router() -> Router<App> {
    Router::new()
        .route(
            "/api/orgs/{org}/artifact-storage",
            get(list).put(put).delete(reset),
        )
        .route("/api/orgs/{org}/artifact-storage/{id}", delete(remove))
}
async fn registry(s: &Api, org: &str) -> Result<Stores> {
    let View::Stores(stores) = s.query(org, Selection::Stores).await? else {
        return Err(unavailable("unexpected artifact storage view"));
    };
    Ok(stores)
}
fn decode(s: &Api, org: &str, id: &str, sealed: &str) -> Result<Connection> {
    let aad = serde_json::to_vec(&(org, id)).map_err(unavailable)?;
    serde_json::from_slice(&open(s, LABEL, &aad, sealed)?).map_err(unavailable)
}
pub async fn chunks(s: &Api, org: &str, a: &Artifact) -> Result<Chunks> {
    let Some(id) = &a.store else {
        return Ok(s.chunks.clone());
    };
    let stores = registry(s, org).await?;
    let encrypted = stores
        .connections
        .get(id)
        .ok_or_else(|| unavailable("missing pinned artifact store"))?;
    let conn = decode(s, org, id, encrypted)?;
    if !s.config.artifact_origins.contains(&conn.endpoint) {
        return Err(unavailable(
            "pinned S3 endpoint is outside configured origins",
        ));
    }
    Ok(Chunks::S3(s.http.clone(), Arc::new(conn)))
}
async fn list(State(s): State<App>, Path(org): Path<String>, h: HeaderMap) -> Result<Json<Value>> {
    s.authorize(&org, &h, Action::Connections, false).await?;
    let stores = registry(&s, &org).await?;
    let mut rows = vec![];
    for (id, entry) in stores.connections {
        let c = decode(&s, &org, &id, &entry)?;
        rows.push(json!({"id":id,"endpoint":c.endpoint,"bucket":c.bucket,"region":c.region}));
    }
    Ok(Json(json!({"active":stores.active,"stores":rows})))
}
async fn update(s: &Api, org: &str, change: Update) -> Result<()> {
    s.send(
        org,
        format!("artifact-storage/{}", Uuid::new_v4()),
        Operation::Workspace(change),
    )
    .await?;
    Ok(())
}
async fn put(
    State(s): State<App>,
    Path(org): Path<String>,
    h: HeaderMap,
    Json(conn): Json<Connection>,
) -> Result<Json<Value>> {
    s.authorize(&org, &h, Action::Connections, true).await?;
    conn.validate().map_err(|_| bad("invalid S3 connection"))?;
    if !s.config.artifact_origins.contains(&conn.endpoint) {
        return Err(bad("S3 endpoint is outside configured origins"));
    }
    let id = conn.id();
    let aad = serde_json::to_vec(&(&org, &id)).map_err(unavailable)?;
    let sealed = seal(
        &s,
        LABEL,
        &aad,
        &serde_json::to_vec(&conn).map_err(unavailable)?,
    )?;
    update(
        &s,
        &org,
        Update::Store {
            id: id.clone(),
            sealed,
        },
    )
    .await?;
    Ok(Json(json!({"active":id})))
}
async fn reset(State(s): State<App>, Path(org): Path<String>, h: HeaderMap) -> Result<StatusCode> {
    s.authorize(&org, &h, Action::Connections, true).await?;
    update(&s, &org, Update::InternalStore).await?;
    Ok(StatusCode::NO_CONTENT)
}
async fn remove(
    State(s): State<App>,
    Path((org, id)): Path<(String, String)>,
    h: HeaderMap,
) -> Result<StatusCode> {
    s.authorize(&org, &h, Action::Connections, true).await?;
    if !registry(&s, &org).await?.connections.contains_key(&id) {
        return Err(missing());
    }
    update(&s, &org, Update::RemoveStore(id)).await?;
    Ok(StatusCode::NO_CONTENT)
}
