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
    pub submitted_ms: i64,
    pub finished_ms: Option<i64>,
}
pub fn page(items: &Items<State>, before: &Option<Cursor>, size: usize) -> Vec<Summary> {
    let mut page = BTreeMap::new();
    let size = size.clamp(1, 101);
    for (id, run) in items.each(State::RUN) {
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
        let summary = Summary {
            workflow: run.name.clone(),
            repository,
            status: run.status().into(),
            conclusion: run.outcome(),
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
