//! Agent management reads the same organization-owned jobs that workers claim.
use crate::{
    access::Action,
    api::{App, Result, bad, unavailable},
};
use axum::{
    Json, Router,
    extract::{Path, Query, State},
    http::HeaderMap,
    routing::get,
};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD as B64};
use brokkr_engine::{
    agents::{List, Phase},
    queue::{Selection, View},
};
use serde::Deserialize;
use serde_json::{Value, json};

pub fn router() -> Router<App> {
    Router::new().route("/api/orgs/{org}/agents", get(list).post(start))
}
#[derive(Deserialize)]
struct Filter {
    phase: Option<Phase>,
    before: Option<String>,
    limit: Option<usize>,
}
async fn list(
    State(s): State<App>,
    Path(org): Path<String>,
    h: HeaderMap,
    Query(f): Query<Filter>,
) -> Result<Json<Value>> {
    s.authorize(&org, &h, Action::View, false).await?;
    let limit = f.limit.unwrap_or(40);
    if !(1..=100).contains(&limit) {
        return Err(bad("limit must be between 1 and 100"));
    }
    let before = f
        .before
        .map(|c| {
            B64.decode(c)
                .ok()
                .and_then(|b| serde_json::from_slice(&b).ok())
                .ok_or_else(|| bad("invalid agent cursor"))
        })
        .transpose()?;
    let View::Agents(mut sessions) = s
        .query(
            &org,
            Selection::Agents(List {
                phase: f.phase,
                before,
                limit: limit + 1,
            }),
        )
        .await?
    else {
        return Err(unavailable("unexpected agent view"));
    };
    let mut next = None;
    if sessions.len() > limit {
        sessions.pop();
        next = Some(
            B64.encode(serde_json::to_vec(&sessions[limit - 1].cursor()).map_err(unavailable)?),
        );
    }
    Ok(Json(json!({"sessions":sessions,"next":next})))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Assignment {
    title: String,
    stages: Vec<Stage>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Stage {
    name: String,
    instruction: String,
}
impl Assignment {
    fn workflow(&self) -> Result<Value> {
        if self.title.trim().is_empty()
            || self.title.len() > 256
            || !(1..=32).contains(&self.stages.len())
        {
            return Err(bad(
                "Give the assignment a title (up to 256 bytes) and 1 to 32 stages.",
            ));
        }
        let mut jobs = serde_json::Map::new();
        let mut previous: Option<String> = None;
        for (i, stage) in self.stages.iter().enumerate() {
            if stage.name.trim().is_empty() || stage.name.len() > 128 {
                return Err(bad("Each stage needs a name of 1 to 128 bytes."));
            }
            let task = brokkr_agent::AgentTask {
                prompt: stage.instruction.trim().into(),
                skills: None,
                context: previous.as_ref().map(|job| brokkr_agent::OutputRef {
                    job: job.clone(),
                    output: "result".into(),
                }),
            };
            task.validate().map_err(|e| bad(&e.to_string()))?;
            let mut job = json!({"name":stage.name.trim(),"agent":task,"timeout-minutes":30});
            if let Some(prev) = previous {
                job["needs"] = json!(prev);
            }
            let key = format!("stage_{:02}", i + 1);
            jobs.insert(key.clone(), job);
            previous = Some(key);
        }
        Ok(json!({"name":self.title.trim(),"on":"workflow_dispatch","jobs":jobs}))
    }
}
async fn start(
    State(s): State<App>,
    Path(org): Path<String>,
    h: HeaderMap,
    Json(plan): Json<Assignment>,
) -> Result<Json<Value>> {
    s.authorize(&org, &h, Action::Submit, true).await?;
    let id = crate::api::agent_request_id(&h)?;
    let workflow = plan.workflow()?.to_string();
    let key = format!("agent-assignment/{id}");
    let event = json!({"name":"workflow_dispatch","repo":format!("{org}/agent-workspace")});
    let id = crate::api::dispatch(&s, &org, &key, workflow, &event, None, None).await?;
    Ok(Json(json!({"run_id":id})))
}
