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

const FIXTURE: &str = include_str!("../fixtures/claims.json");

pub fn router() -> Router<App> {
    Router::new()
        .route("/api/orgs/{org}/search/sources", get(sources))
        .route("/api/orgs/{org}/search/archive", get(archived_jobs))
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

async fn archived_jobs(
    State(s): State<App>,
    Path(org): Path<String>,
    h: HeaderMap,
    Query(page): Query<crate::api::Paging>,
) -> Result<Json<Value>> {
    s.authorize(&org, &h, Action::View, false).await?;
    crate::api::history_page(&s, &org, page, Some(format!("{org}/demo-claims"))).await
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
    let header = run
        .search_job(&repository(&org))
        .or_else(|| run.search_job(&format!("{org}/demo-claims")))
        .ok_or_else(missing)?;
    let event: Value = s
        .chunks
        .json(&org, &header.source.event)
        .await
        .map_err(unavailable)?;
    if !event["search_evidence"].is_null() {
        return Ok(Json(event["search_evidence"].clone()));
    }
    if event["sha"].as_str() == Some(&brando_crypto::sha256_hex(FIXTURE.as_bytes())[..40]) {
        return Ok(Json(
            json!({"label":"Synthetic claims","claims":serde_json::from_str::<Value>(FIXTURE).map_err(unavailable)?}),
        ));
    }
    Err(missing())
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
    let prompt = format!(
        "Choose the sources needed for this question. Cite the records that support your findings as [source/id]. Investigate missing or conflicting evidence using the available tool budget. Explain any remaining gaps and how they affect the answer. Keep the answer under 150 words.\n\nEvidence:\n{records}\n\nQuestion: {question}"
    );
    let task = json!({"prompt":prompt,"skills":catalog.skills});
    let event = json!({"repo":repository(&org),"name":"workflow_dispatch","ref":"refs/heads/knowledge-search","sha":&digest[..40],"search_evidence":snapshot,"publication":catalog.publication});
    let id = crate::api::dispatch_agent(&s, &org, &key, question, "search", task, &event).await?;
    Ok(Json(json!({"run_id":id})))
}

/// Earlier guests stored the disposition in the limitations list. Keep the
/// original narrative available as a draft in the run detail representation.
pub(crate) fn present_outputs(outputs: &mut std::collections::BTreeMap<String, String>) {
    let Some(notes) = outputs
        .get("limitations")
        .and_then(|raw| serde_json::from_str::<Vec<String>>(raw).ok())
    else {
        return;
    };
    if !notes.iter().any(|note| {
        note == "The tool-call budget was exhausted before a fully supported answer was recorded."
    }) {
        return;
    }
    let Some(draft) = outputs.remove("result") else {
        return;
    };
    let empty = notes.iter().any(|note| {
        note == "No identifiable records were returned by a source or included in the snapshot."
    });
    let message = if empty {
        "Inconclusive. The lookups returned no identifiable records. They cannot establish whether matching events exist elsewhere."
    } else {
        "Inconclusive. The search used its tool-call budget before it could support a complete answer. Review the source reads and model draft."
    };
    outputs.insert("draft".into(), draft);
    outputs.insert("result".into(), message.into());
    outputs.insert("search_outcome".into(), "inconclusive".into());
}
