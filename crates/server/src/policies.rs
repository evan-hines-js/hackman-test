//! Organization policy and label ownership are independent of workflow inputs.
use crate::{
    access::{self, Action},
    api::{Api, App, Result, bad, unavailable},
};
use axum::{
    Json, Router,
    extract::{Path, State},
    http::HeaderMap,
    routing::get,
};
use brokkr_agent::policy::{Admission, Checks, Revision};
use brokkr_engine::{
    queue::{Operation, Selection, View},
    workspace::Update,
};
use serde::Deserialize;
use uuid::Uuid;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Local {
    revision: Option<String>,
    additional: Checks,
}

pub fn router() -> Router<App> {
    Router::new()
        .route(
            "/api/orgs/{org}/sandbox-policies",
            get(get_document).put(put_document),
        )
        .route(
            "/api/orgs/{org}/sandbox-policies/agents/{agent}",
            get(preview).put(put_additional),
        )
}

async fn load(s: &Api, org: &str) -> Result<(Option<String>, Revision)> {
    let View::Governance(raw) = s.query(org, Selection::Governance).await? else {
        return Err(unavailable("unexpected governance view"));
    };
    let rev = raw
        .as_deref()
        .map(serde_json::from_str)
        .transpose()
        .map_err(unavailable)?
        .unwrap_or_default();
    Ok((raw, rev))
}

async fn get_document(
    State(s): State<App>,
    Path(org): Path<String>,
    h: HeaderMap,
) -> Result<Json<Revision>> {
    s.authorize(&org, &h, Action::Runners, false).await?;
    Ok(Json(load(&s, &org).await?.1))
}
async fn preview(
    State(s): State<App>,
    Path((org, agent)): Path<(String, String)>,
    h: HeaderMap,
) -> Result<Json<Admission>> {
    s.authorize(&org, &h, Action::Runners, false).await?;
    Ok(Json(resolve(&s, &org, &agent).await?))
}
pub async fn resolve(s: &Api, org: &str, agent: &str) -> Result<Admission> {
    load(s, org)
        .await?
        .1
        .governance
        .admit(agent, s.now())
        .map_err(|e| bad(&e.to_string()))
}
async fn update(
    s: &Api,
    org: &str,
    h: &HeaderMap,
    previous: Option<String>,
    mut doc: Revision,
) -> Result<Json<Revision>> {
    doc.governance.validate().map_err(|e| bad(&e.to_string()))?;
    doc.revision = Some(Uuid::new_v4().to_string());
    let document = serde_json::to_string(&doc).map_err(unavailable)?;
    if document.len() > 256 * 1024 {
        return Err(bad("organization policy exceeds 256 KiB"));
    }
    let author = if let Some((name, _)) = crate::keycloak::identity(s, h) {
        name
    } else if let Ok((acct, _, _)) = access::human(s, h, false).await {
        format!("account/{}", acct.id)
    } else {
        "organization bootstrap".into()
    };
    let op = Update::Governance {
        previous,
        document,
        author,
    };
    s.send(
        org,
        format!("sandbox-policy/{}", Uuid::new_v4()),
        Operation::Workspace(op),
    )
    .await?;
    Ok(Json(doc))
}
fn revision_matches(expected: Option<&str>, actual: Option<&str>) -> Result<()> {
    if expected != actual {
        return Err(crate::api::Error(
            axum::http::StatusCode::CONFLICT,
            "Policy changed. Reload before saving.".into(),
        ));
    }
    Ok(())
}
async fn put_document(
    State(s): State<App>,
    Path(org): Path<String>,
    h: HeaderMap,
    Json(doc): Json<Revision>,
) -> Result<Json<Revision>> {
    s.authorize(&org, &h, Action::Policies, true).await?;
    let (raw, current) = load(&s, &org).await?;
    revision_matches(doc.revision.as_deref(), current.revision.as_deref())?;
    update(&s, &org, &h, raw, doc).await
}
async fn put_additional(
    State(s): State<App>,
    Path((org, agent)): Path<(String, String)>,
    h: HeaderMap,
    Json(local): Json<Local>,
) -> Result<Json<Revision>> {
    s.authorize(&org, &h, Action::Runners, true).await?;
    let (raw, mut doc) = load(&s, &org).await?;
    revision_matches(local.revision.as_deref(), doc.revision.as_deref())?;
    doc.governance
        .agents
        .get_mut(&agent)
        .ok_or_else(crate::api::missing)?
        .additional = local.additional;
    update(&s, &org, &h, raw, doc).await
}
