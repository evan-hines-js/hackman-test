//! The same authorized snapshot supplies the search prompt and its source records.
use crate::{
    access::Action,
    api::{App, Result, bad, missing, unavailable},
};
use axum::{
    Json, Router,
    extract::{Path, Query, State},
    http::HeaderMap,
    routing::get,
};
use serde::Deserialize;
use serde_json::{Value, json};

pub fn router() -> Router<App> {
    Router::new()
        .route("/api/orgs/{org}/search/sources", get(sources))
        .route("/api/orgs/{org}/search/runs/{id}/evidence", get(saved))
        .route("/api/orgs/{org}/search", get(jobs).post(ask))
}
fn repository(org: &str) -> String {
    format!("{org}/knowledge-search")
}

async fn jobs(
    State(s): State<App>,
    Path(org): Path<String>,
    h: HeaderMap,
    Query(page): Query<crate::api::Paging>,
) -> Result<Json<Value>> {
    s.authorize(&org, &h, Action::View, false).await?;
    crate::api::history_page(&s, &org, page, Some(repository(&org))).await
}

async fn sources(
    State(s): State<App>,
    Path(org): Path<String>,
    h: HeaderMap,
) -> Result<Json<Value>> {
    s.authorize(&org, &h, Action::View, false).await?;
    let (_, catalog) = crate::knowledge::load(&s, &org).await?;
    Ok(Json(
        json!({"sources":catalog.sources.keys().collect::<Vec<_>>()}),
    ))
}

async fn saved(
    State(s): State<App>,
    Path((org, id)): Path<(String, String)>,
    h: HeaderMap,
) -> Result<Json<Value>> {
    s.authorize(&org, &h, Action::View, false).await?;
    let run = s.read(&org, &id).await?;
    let header = run.search_job(&repository(&org)).ok_or_else(missing)?;
    let spec: brokkr_engine::workflow::JobSpec = s
        .chunks
        .json(&org, &header.source.spec)
        .await
        .map_err(unavailable)?;
    Ok(Json(
        spec.task()
            .and_then(|task| task.input.get("evidence"))
            .cloned()
            .ok_or_else(missing)?,
    ))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Question {
    question: String,
}

async fn ask(
    State(s): State<App>,
    Path(org): Path<String>,
    h: HeaderMap,
    Json(input): Json<Question>,
) -> Result<Json<Value>> {
    s.authorize(&org, &h, Action::Search, true).await?;
    let question = input.question.trim();
    if question.is_empty() || question.len() > 512 {
        return Err(bad("Enter a question of 1 to 512 bytes."));
    }
    let request_id = crate::api::agent_request_id(&h)?;
    let key = format!(
        "knowledge-search/{request_id}/{}",
        brando_crypto::sha256_hex(question.as_bytes())
    );
    let id = crate::api::dispatch_id(&org, &key)?;
    match s.read(&org, &id).await {
        Ok(run) if run.search_job(&repository(&org)).is_some() => {
            return Ok(Json(json!({"run_id":id})));
        }
        Err(e) if e.0 != axum::http::StatusCode::NOT_FOUND => return Err(e),
        _ => {}
    }
    let (_, catalog) = crate::knowledge::load(&s, &org).await?;
    let snapshot = crate::knowledge::capture(&s, &org, &catalog).await?;
    let records = serde_json::to_string(&snapshot).map_err(unavailable)?;
    let digest = brando_crypto::sha256_hex(records.as_bytes());
    let task = hackman_task::Task {
        service: brokkr_engine::knowledge::SEARCH_SERVICE.into(),
        context: None,
        skills: Some(catalog.skills),
        input: json!({"prompt":question,"evidence":snapshot}),
    };
    let event = json!({"repo":repository(&org),"name":"workflow_dispatch","ref":"refs/heads/knowledge-search","sha":&digest[..40],"publication":catalog.publication});
    let id = crate::api::dispatch_task(
        &s,
        &org,
        &key,
        question,
        crate::api::TaskJob {
            key: "search",
            task,
            minutes: 30,
            pool: s
                .config
                .organizations
                .get(&org)
                .and_then(|o| o.search_runner_pool.clone()),
        },
        &event,
    )
    .await?;
    Ok(Json(json!({"run_id":id})))
}
