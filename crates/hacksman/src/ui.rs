//! Mount under the host's authentication and authorization for this Niro space.
//! The index stores immutable submissions. Every execution read goes to Niro.
use crate::Search;
use anyhow::{Context, Result};
use axum::{
    Json, Router,
    extract::{Path, Query, State},
    http::StatusCode,
    response::Html,
    routing::get,
};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use std::{fs, io::Write, path::PathBuf, sync::Arc};
use uuid::Uuid;

struct App {
    search: Search,
    directory: PathBuf,
}

impl Search {
    /// The mount belongs to one authorized space. The index directory is shared
    /// by that space's control-plane replicas and persists across restarts.
    pub fn router(self, index: PathBuf) -> Result<Router> {
        let directory = index.join(self.scope());
        fs::create_dir_all(&directory)?;
        Ok(Router::new()
            .route(
                "/",
                get(|| async { Html(include_str!("../assets/search.html")) }),
            )
            .route("/jobs", get(list))
            .route("/jobs/{id}", get(detail).put(submit))
            .with_state(Arc::new(App {
                search: self,
                directory,
            })))
    }
}

impl App {
    fn remember(&self, id: Uuid, question: &str) -> Result<bool> {
        let path = self.directory.join(id.to_string());
        let mut draft = tempfile::NamedTempFile::new_in(&self.directory)?;
        draft.write_all(question.as_bytes())?;
        draft.as_file().sync_all()?;
        match draft.persist_noclobber(&path) {
            Ok(_) => {
                fs::File::open(&self.directory)?.sync_all()?;
            }
            Err(e) if e.error.kind() == std::io::ErrorKind::AlreadyExists => {
                return Ok(fs::read_to_string(path)? == question);
            }
            Err(e) => return Err(e.into()),
        }
        Ok(true)
    }
}

type ApiError = (StatusCode, String);
fn unavailable(error: anyhow::Error) -> ApiError {
    let reference = Uuid::new_v4();
    eprintln!("hacksman_search {reference}: {error:#}");
    (
        StatusCode::SERVICE_UNAVAILABLE,
        format!("Search unavailable. Retry with the same job ID. Give ops reference {reference}."),
    )
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Question {
    question: String,
}
#[derive(Serialize)]
struct Row {
    id: Uuid,
    question: String,
}
#[derive(Deserialize, Default)]
struct Page {
    #[serde(default)]
    offset: usize,
}

async fn list(
    State(app): State<Arc<App>>,
    Query(page): Query<Page>,
) -> Result<Json<Value>, ApiError> {
    const PAGE_SIZE: usize = 16;
    let directory = app.directory.clone();
    let rows = tokio::task::spawn_blocking(move || -> Result<(usize, Vec<Row>)> {
        let mut rows = Vec::new();
        for entry in fs::read_dir(&directory)? {
            let entry = entry?;
            if let Ok(id) = Uuid::parse_str(&entry.file_name().to_string_lossy()) {
                rows.push((
                    entry.metadata()?.modified()?,
                    Row {
                        id,
                        question: fs::read_to_string(entry.path())?,
                    },
                ));
            }
        }
        rows.sort_by_key(|(at, row)| std::cmp::Reverse((*at, row.id)));
        Ok((
            rows.len(),
            rows.into_iter()
                .skip(page.offset)
                .take(PAGE_SIZE)
                .map(|(_, row)| row)
                .collect(),
        ))
    })
    .await
    .context("read search index")
    .map_err(unavailable)?
    .map_err(unavailable)?;
    let (total, rows) = rows;
    let mut pending = tokio::task::JoinSet::new();
    for (index, row) in rows.into_iter().enumerate() {
        let app = app.clone();
        pending.spawn(async move {
            let state = match app.search.get(row.id).await {
                Ok(Some(view)) if !view.incidents.is_empty() => "needs_attention",
                Ok(Some(view)) => match view.state {
                    niro::engine::InstanceState::Active => "in_progress",
                    niro::engine::InstanceState::Completed { .. } => "completed",
                    niro::engine::InstanceState::Failed { .. } => "failed",
                    niro::engine::InstanceState::Terminated { .. } => "terminated",
                },
                Ok(None) => "awaiting_submission",
                Err(_) => "status_unavailable",
            };
            (
                index,
                json!({"id":row.id,"question":row.question,"status":state}),
            )
        });
    }
    let mut result = std::collections::BTreeMap::new();
    while let Some(item) = pending.join_next().await {
        let (index, row) = item.context("read search status").map_err(unavailable)?;
        result.insert(index, row);
    }
    Ok(Json(
        json!({"total":total,"page_size":PAGE_SIZE,"jobs":result.into_values().collect::<Vec<_>>()}),
    ))
}
async fn submit(
    State(app): State<Arc<App>>,
    Path(id): Path<Uuid>,
    Json(input): Json<Question>,
) -> Result<StatusCode, ApiError> {
    let question = input.question.trim();
    if question.is_empty() || question.len() > 8192 {
        return Err((
            StatusCode::BAD_REQUEST,
            "Enter a question of at most 8192 UTF-8 bytes.".into(),
        ));
    }
    let copy = app.clone();
    let text = question.to_owned();
    let same_question = tokio::task::spawn_blocking(move || copy.remember(id, &text))
        .await
        .context("record question")
        .map_err(unavailable)?
        .map_err(unavailable)?;
    if !same_question {
        return Err((
            StatusCode::CONFLICT,
            "Job ID already belongs to a different question.".into(),
        ));
    }
    app.search.submit(id, question).await.map_err(unavailable)?;
    Ok(StatusCode::ACCEPTED)
}
async fn detail(
    State(app): State<Arc<App>>,
    Path(id): Path<Uuid>,
) -> Result<Json<Value>, ApiError> {
    let question = tokio::fs::read_to_string(app.directory.join(id.to_string()))
        .await
        .map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                (
                    StatusCode::NOT_FOUND,
                    "Unknown search in this workspace.".into(),
                )
            } else {
                unavailable(e.into())
            }
        })?;
    let view = app.search.get(id).await.map_err(unavailable)?;
    let Some(view) = view else {
        return Ok(Json(
            json!({"question":question,"state":"awaiting_submission"}),
        ));
    };
    let report = app
        .search
        .binding
        .report(&view.variables)
        .map_err(unavailable)?;
    Ok(Json(
        json!({"question":question,"state":view.state, "incidents":view.incidents, "report":report}),
    ))
}
