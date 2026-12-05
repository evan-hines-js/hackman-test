//! Synthetic claims are the only evidence authorized for this demo collection.
use crate::{
    access::Action,
    api::{App, Result, bad},
};
use axum::{
    Json, Router,
    extract::{Path, State},
    http::HeaderMap,
    routing::{get, post},
};
use serde::Deserialize;
use serde_json::{Value, json};

const CLAIMS: &str = include_str!("../fixtures/claims.json");

pub fn router() -> Router<App> {
    Router::new()
        .route("/api/orgs/{org}/search/claims", get(claims))
        .route("/api/orgs/{org}/search", post(ask))
}

async fn claims(
    State(s): State<App>,
    Path(org): Path<String>,
    h: HeaderMap,
) -> Result<impl axum::response::IntoResponse> {
    s.authorize(&org, &h, Action::View, false).await?;
    Ok((
        [(axum::http::header::CONTENT_TYPE, "application/json")],
        CLAIMS,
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
    let evidence = brando_crypto::sha256_hex(CLAIMS.as_bytes());
    let key = format!(
        "claims-search/{evidence}/{request_id}/{}",
        brando_crypto::sha256_hex(question.as_bytes())
    );
    let prompt = format!(
        "Answer the question using only the following synthetic claim records. Check the timeline, including changes of status. Cite each matching claim by its exact CLM identifier and the supporting date or amount. For counts, list the matching claim IDs. If the records cannot answer, say so. Use plain text, under 150 words.\n\nRecords:\n{CLAIMS}\n\nQuestion: {question}"
    );
    let event = json!({"repo":format!("{org}/demo-claims"),"name":"workflow_dispatch","ref":"refs/heads/demo-claims","sha":&evidence[..40]});
    let id =
        crate::api::dispatch_agent(&s, &org, &key, question, "search", &prompt, &event).await?;
    Ok(Json(json!({"run_id":id})))
}
