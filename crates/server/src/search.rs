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
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

const FIXTURE: &str = include_str!("../fixtures/claims.json");

#[derive(Clone, Copy, Default, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "snake_case")]
enum Source {
    #[default]
    Synthetic,
    PledgeSoak,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Record {
    id: String,
    service: String,
    status: String,
    history: Vec<(String, String)>,
    provider: Option<String>,
    member: Option<String>,
    billed: Option<u64>,
    paid: Option<u64>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Evidence {
    label: String,
    captured_at: Option<String>,
    claims: Vec<Record>,
}

pub fn router() -> Router<App> {
    Router::new()
        .route("/api/orgs/{org}/search/sources", get(sources))
        .route("/api/orgs/{org}/search/claims", get(claims))
        .route("/api/orgs/{org}/search/runs/{id}/evidence", get(saved))
        .route("/api/orgs/{org}/search", get(jobs).post(ask))
}

fn repository(org: &str) -> String {
    format!("{org}/demo-claims")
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
    let mut sources = vec![Source::Synthetic];
    if s.config
        .organizations
        .get(&org)
        .is_some_and(|o| o.pledge_soak.is_some())
    {
        sources.push(Source::PledgeSoak);
    }
    Ok(Json(json!({"sources": sources})))
}

async fn evidence(s: &App, org: &str, source: Source) -> Result<Evidence> {
    match source {
        Source::Synthetic => Ok(Evidence {
            label: "Synthetic claims".into(),
            captured_at: None,
            claims: serde_json::from_str(FIXTURE).map_err(unavailable)?,
        }),
        Source::PledgeSoak => {
            let path = s
                .config
                .organizations
                .get(org)
                .and_then(|o| o.pledge_soak.as_ref())
                .ok_or_else(missing)?;
            let bytes = tokio::fs::read(path)
                .await
                .map_err(|_| unavailable("The Pledge soak snapshot is unavailable."))?;
            if bytes.len() > 48 * 1024 {
                return Err(unavailable("The soak snapshot exceeds the search limit."));
            }
            serde_json::from_slice(&bytes).map_err(unavailable)
        }
    }
}

#[derive(Default, Deserialize)]
struct Selection {
    #[serde(default)]
    source: Source,
}

async fn claims(
    State(s): State<App>,
    Path(org): Path<String>,
    h: HeaderMap,
    Query(q): Query<Selection>,
) -> Result<Json<Evidence>> {
    s.authorize(&org, &h, Action::View, false).await?;
    Ok(Json(evidence(&s, &org, q.source).await?))
}

async fn saved(
    State(s): State<App>,
    Path((org, id)): Path<(String, String)>,
    h: HeaderMap,
) -> Result<Json<Evidence>> {
    s.authorize(&org, &h, Action::View, false).await?;
    let run = s.read(&org, &id).await?;
    let header = run.search_job(&repository(&org)).ok_or_else(missing)?;
    let event: Value = s
        .chunks
        .json(&org, &header.source.event)
        .await
        .map_err(unavailable)?;
    if event["search_evidence"].is_null()
        && event["sha"].as_str() == Some(&brando_crypto::sha256_hex(FIXTURE.as_bytes())[..40])
    {
        return Ok(Json(evidence(&s, &org, Source::Synthetic).await?));
    }
    Ok(Json(
        serde_json::from_value(event["search_evidence"].clone()).map_err(unavailable)?,
    ))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Question {
    question: String,
    #[serde(default)]
    source: Source,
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
    let snapshot = evidence(&s, &org, input.source).await?;
    let records = serde_json::to_string(&snapshot).map_err(unavailable)?;
    let digest = brando_crypto::sha256_hex(records.as_bytes());
    let request = serde_json::to_vec(&(input.source, question)).map_err(unavailable)?;
    let key = format!(
        "claims-search/{request_id}/{}",
        brando_crypto::sha256_hex(&request)
    );
    let prompt = format!(
        "Answer the question from the supplied claim records only. Check each record's history. Cite each matching claim by its exact id and quote the dated history entry supporting your answer. Use the date of that event, keeping later events such as payment separate. For counts, list the matching IDs. If the data is insufficient, say what is missing. Give the answer in plain text under 150 words.\n\nRecords:\n{records}\n\nQuestion: {question}"
    );
    let event = json!({"repo":repository(&org),"name":"workflow_dispatch","ref":"refs/heads/claim-search","sha":&digest[..40],"search_evidence":snapshot});
    let id =
        crate::api::dispatch_agent(&s, &org, &key, question, "search", &prompt, &event).await?;
    Ok(Json(json!({"run_id":id})))
}
