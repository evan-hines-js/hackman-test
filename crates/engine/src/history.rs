//! Bounded, stable reverse-chronological pages across the organization's runs.
use crate::queue::{Outcome, State};
use brando::actor::Items;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub type Cursor = (i64, String);
#[derive(Clone, Serialize, Deserialize)]
pub struct Summary {
    pub id: String,
    pub workflow: String,
    pub repository: Option<String>,
    pub status: String,
    pub conclusion: Option<Outcome>,
    pub search_outcome: Option<String>,
    pub submitted_ms: i64,
    pub finished_ms: Option<i64>,
}
pub fn page(
    items: &Items<State>,
    before: &Option<Cursor>,
    size: usize,
    search_repository: Option<&str>,
    active: bool,
) -> Vec<Summary> {
    let mut page = BTreeMap::new();
    let size = size.clamp(1, 101);
    for (id, run) in items.each(State::RUN) {
        if active && run.outcome().is_some() {
            continue;
        }
        let submitted = items.get(State::STARTED, &id).copied().unwrap_or_default();
        let cursor = (submitted, id.clone());
        if before.as_ref().is_some_and(|first| &cursor >= first) {
            continue;
        }
        if page.len() == size
            && page
                .first_key_value()
                .is_some_and(|(last, _)| &cursor <= last)
        {
            continue;
        }
        let repository = run
            .event
            .tree()
            .ok()
            .and_then(|v| v["repo"].as_str().map(str::to_owned));
        if search_repository.is_some_and(|repo| run.search_job(repo).is_none()) {
            continue;
        }
        let summary = Summary {
            workflow: run.name.clone(),
            repository,
            status: run.status().into(),
            conclusion: run.outcome(),
            search_outcome: match run.jobs.as_slice() {
                [job] if job.service.as_deref() == Some(crate::knowledge::SEARCH_SERVICE) => {
                    job.outputs.get("search_outcome").cloned()
                }
                _ => None,
            },
            submitted_ms: submitted,
            finished_ms: items.get(State::ENDED, &id).copied(),
            id,
        };
        page.insert(cursor, summary);
        if page.len() > size {
            page.pop_first();
        }
    }
    page.into_values().rev().collect()
}
