//! Tenant-local view of individual agent jobs, including jobs in mixed workflows.
use crate::{
    queue::{JobHeader, Outcome, Run, State},
    runtime,
};
use brando::actor::Items;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub type Cursor = (i64, String, usize);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    Waiting,
    Queued,
    Running,
    Completed,
}

impl Run {
    pub fn job_phase(&self, index: usize) -> Option<Phase> {
        let job = self.jobs.get(index)?;
        Some(if job.result.is_some() {
            Phase::Completed
        } else if job.lease.is_some() {
            Phase::Running
        } else if self.tokens.task_open(&runtime::activity(index).ok()?) {
            Phase::Queued
        } else {
            Phase::Waiting
        })
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct List {
    pub phase: Option<Phase>,
    pub before: Option<Cursor>,
    pub limit: usize,
}
#[derive(Clone, Serialize, Deserialize)]
pub struct Session {
    pub run: String,
    pub index: usize,
    pub name: String,
    pub workflow: String,
    pub phase: Phase,
    pub conclusion: Option<Outcome>,
    pub submitted_ms: i64,
}
impl Session {
    pub fn cursor(&self) -> Cursor {
        (self.submitted_ms, self.run.clone(), self.index)
    }
}
pub fn page(items: &Items<State>, query: &List) -> Vec<Session> {
    let mut page = BTreeMap::new();
    let limit = query.limit.clamp(1, 101);
    for (id, run) in items.each(State::RUN) {
        let submitted = items.get(State::STARTED, &id).copied().unwrap_or_default();
        for (index, job) in run.jobs.iter().enumerate().filter(|(_, job)| job.agent) {
            let cursor = (submitted, id.clone(), index);
            if query.before.as_ref().is_some_and(|c| &cursor >= c)
                || (page.len() == limit
                    && page.first_key_value().is_some_and(|(c, _)| &cursor <= c))
            {
                continue;
            }
            let Some(phase) = run.job_phase(index) else {
                continue;
            };
            if query.phase.is_some_and(|filter| filter != phase) {
                continue;
            }
            let Ok(header) = job.spec.read::<JobHeader>() else {
                continue;
            };
            page.insert(
                cursor,
                Session {
                    run: id.clone(),
                    index,
                    name: header.name.unwrap_or(header.key),
                    workflow: run.name.clone(),
                    phase,
                    conclusion: job.result,
                    submitted_ms: submitted,
                },
            );
            if page.len() > limit {
                page.pop_first();
            }
        }
    }
    page.into_values().rev().collect()
}
