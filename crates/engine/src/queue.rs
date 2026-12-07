//! One organization owns its active runs and runner leases. The Niro fold is
//! the sole authority for which service tasks can be claimed.
use anyhow::{Context, Result, ensure};
use brando::actor::{
    Actor, Ctx, Decision, Folding, Heard, Items, Queried, Reuses, Silent, Then, Timed, Told,
};
use brando_core::{identity::Kind, json::Json};
use brando_derive::{Item, command, query};
use held_size::HeldSize;
use niro::{
    engine::{Fact as ProcessFact, Input, InstanceState},
    instance::{Change, Rounds, Tokens, decide},
    model::time::Instant,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

use crate::runtime;
mod concurrency;
use concurrency::{GroupKey, Member};

pub struct Queue;

#[command(Queue, reply = Reply)]
#[derive(Clone, Debug)]
pub struct Request {
    #[route]
    pub org: String,
    #[key]
    pub request: String,
    pub operation: Operation,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum Operation {
    Account(crate::accounts::Update),
    Workspace(crate::workspace::Update),
    RecordProvenance {
        run: String,
        document: Json,
    },
    Cache {
        job: JobId,
        key: String,
        version: String,
        write: crate::artifacts::Write,
    },
    Artifact {
        job: JobId,
        name: String,
        write: crate::artifacts::Write,
    },
    Register {
        runner: String,
        credential: Credential,
    },
    PinAction {
        run: String,
        reference: String,
        sha: String,
    },
    Start {
        run: String,
        plan: Box<PreparedWorkflow>,
    },
    Pickup {
        #[serde(default)]
        backend: brokkr_agent::Backend,
        #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
        pool_routes: BTreeMap<String, String>,
        runner: String,
        defaults: Option<crate::artifacts::Chunk>,
    },
    Ack {
        runner: String,
        job: JobId,
    },
    AckStop {
        runner: String,
        job: JobId,
    },
    Renew {
        runner: String,
        job: JobId,
    },
    Finish {
        job: JobId,
        result: Outcome,
        outputs: BTreeMap<String, String>,
    },
    ApproveEnvironment {
        job: JobId,
        reviewer: String,
    },
    Cancel {
        run: String,
    },
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq, HeldSize)]
pub struct Credential {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pool: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<crate::runner_group::Membership>,
    pub modulus: String,
    pub exponent: String,
    pub labels: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq, HeldSize)]
pub struct JobId {
    pub run: String,
    pub index: usize,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, HeldSize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Success,
    Failure,
    Cancelled,
    TimedOut,
    Skipped,
}

impl Outcome {
    /// A hard failure in any member remains visible regardless of matrix expansion order.
    pub(crate) fn aggregate(results: impl Iterator<Item = Self>) -> Option<Self> {
        results.max_by_key(|outcome| match outcome {
            Self::Skipped => 0,
            Self::Success => 1,
            Self::Cancelled => 2,
            Self::Failure => 3,
            Self::TimedOut => 4,
        })
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, HeldSize)]
pub enum Delivery {
    Offered,
    Acknowledged,
    Stopping,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq, HeldSize)]
pub struct Lease {
    pub runner: String,
    pub started: i64,
    pub expires: i64,
    pub deadline: i64,
    pub delivery: Delivery,
}

#[derive(Clone, Debug, Serialize, Deserialize, HeldSize)]
pub struct Job {
    pub environment: Option<EnvironmentJob>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub continue_on_error: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub strategy: Option<crate::workflow::MatrixGroup>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub concurrency: Option<ConcurrencyGroup>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub agent: bool,
    pub spec: Json,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runner_group: Option<crate::runner_group::Selector>,
    pub labels: Vec<String>,
    pub timing: crate::workflow::JobTiming,
    pub lease: Option<Lease>,
    pub result: Option<Outcome>,
    pub outputs: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, HeldSize)]
pub struct EnvironmentJob {
    pub target: crate::workflow::JobEnvironment,
    pub review: EnvironmentReview,
}
#[derive(Debug, Clone, Serialize, Deserialize, HeldSize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum EnvironmentReview {
    Unrestricted,
    Pending,
    Approved { by: String },
}
impl Job {
    fn awaiting_environment_review(&self) -> bool {
        self.environment
            .as_ref()
            .is_some_and(|e| e.review == EnvironmentReview::Pending)
    }
    fn effective_result(&self, result: Outcome) -> Outcome {
        match result {
            Outcome::Failure if self.continue_on_error => Outcome::Success,
            other => other,
        }
    }

    fn conclusion(&self) -> Option<Outcome> {
        self.result.map(|outcome| self.effective_result(outcome))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, HeldSize)]
pub enum GroupPolicy {
    ReplacePending,
    ReplaceActive,
    Queue,
}

#[derive(Clone, Debug, Serialize, Deserialize, HeldSize)]
pub struct ConcurrencyGroup {
    pub repository: String,
    pub name: String,
    pub policy: GroupPolicy,
}

impl ConcurrencyGroup {
    fn key(&self) -> GroupKey {
        GroupKey(self.repository.clone(), self.name.clone())
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, HeldSize)]
pub struct Run {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<ConcurrencyGroup>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pool: Option<String>,
    pub name: String,
    pub xml: String,
    pub event: Json,
    pub tokens: Tokens,
    pub jobs: Vec<Job>,
    pub cancelled: bool,
    pub action_revisions: BTreeMap<String, String>,
}

impl Run {
    pub fn awaiting_environment_review(&self, index: usize) -> bool {
        !self.cancelled
            && self.job_phase(index) == Some(crate::agents::Phase::Queued)
            && self.jobs[index].awaiting_environment_review()
    }
    pub fn search_job(&self, repository: &str) -> Option<JobHeader> {
        let [job] = self.jobs.as_slice() else {
            return None;
        };
        if !job.agent || self.event.tree().ok()?["repo"].as_str()? != repository {
            return None;
        }
        let header: JobHeader = job.spec.read().ok()?;
        (header.key == "search").then_some(header)
    }

    pub fn job_active(&self, index: usize, now: i64) -> bool {
        !self.cancelled
            && self
                .jobs
                .get(index)
                .and_then(|j| j.lease.as_ref())
                .is_some_and(|l| {
                    l.delivery != Delivery::Stopping && now < l.expires.min(l.deadline)
                })
    }

    pub fn status(&self) -> &'static str {
        if self.outcome().is_some() {
            "completed"
        } else if self
            .jobs
            .iter()
            .any(|j| j.lease.is_some() || j.result.is_some())
        {
            "running"
        } else {
            "queued"
        }
    }
    pub fn outcome(&self) -> Option<Outcome> {
        if self.tokens.state() == InstanceState::Active {
            return None;
        }
        if self.cancelled {
            return Some(Outcome::Cancelled);
        }
        let outcome = Outcome::aggregate(self.jobs.iter().filter_map(Job::conclusion));
        match outcome {
            None | Some(Outcome::Skipped) => Some(Outcome::Success),
            completed => completed,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum Reply {
    Unregistered,
    PolicyDenied(String),
    Assignment(Box<Assignment>),
    Done,
    Idle,
    Job { id: JobId, started: i64 },
    Stop { id: JobId },
    Until(i64),
    Revision(String),
    ArtifactId(i64),
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum Event {
    GroupChanged {
        key: GroupKey,
        members: Vec<Member>,
    },
    WorkspacePinned {
        job: JobId,
        workspace: crate::workspace::DeliveryWorkspace,
    },
    AccountUpdated(crate::accounts::Update),
    WorkspaceUpdated(crate::workspace::Update),
    Clocked {
        run: String,
        at: i64,
    },
    Attested {
        run: String,
        document: Json,
    },
    CacheChanged {
        scope: String,
        key: String,
        owner: JobId,
        change: crate::artifacts::Change,
    },
    ArtifactChanged {
        run: String,
        name: String,
        change: crate::artifacts::Change,
    },
    Registered {
        runner: String,
        credential: Credential,
    },
    Submitted {
        run: String,
        value: Box<Run>,
    },
    Advanced {
        run: String,
        changes: Vec<Change>,
    },
    EnvironmentApproved {
        job: JobId,
        reviewer: String,
    },
    Leased {
        job: JobId,
        lease: Lease,
    },
    Finished {
        job: JobId,
        result: Outcome,
        outputs: BTreeMap<String, String>,
    },
    StopQueued {
        runner: String,
        job: JobId,
    },
    StopCleared {
        runner: String,
    },
    ActionPinned {
        run: String,
        reference: String,
        sha: String,
    },
    Cancelled(String),
}
#[derive(Clone, Serialize, Deserialize, Item)]
pub enum State {
    #[keyed(u64, most = 1)]
    Stores(crate::workspace::Stores),
    #[keyed(String, most = 65536)]
    Connection(Option<String>),
    #[keyed(u64, most = 65536)]
    Account(crate::accounts::Account),
    #[keyed(String, most = 65536)]
    Namespace(u64),
    #[keyed(String, most = 65536)]
    Grant(crate::accounts::Grant),
    #[keyed(crate::workspace::SettingsScope, most = 65536)]
    Settings(crate::workspace::Settings),
    #[keyed(String, most = 65536)]
    Started(i64),
    #[keyed(String, most = 65536)]
    Ended(i64),
    #[keyed(String, most = 65536)]
    Pending(Json),
    #[keyed(String, most = 65536)]
    Attestation(Json),
    #[keyed(String, most = 65536)]
    Artifacts(crate::artifacts::Catalog),
    #[keyed(String, most = 65536)]
    Runner(Credential),
    #[keyed(String, most = 65536)]
    Stop(JobId),
    #[keyed(String, most = 65536)]
    Run(Box<Run>),
    #[keyed(JobId, most = 65536)]
    Delivery(crate::workspace::DeliveryWorkspace),
    #[keyed(u64, most = 1)]
    Governance(String),
    #[keyed(u64, most = 1)]
    Knowledge(String),
    #[keyed(String, most = 65536)]
    Cache(crate::cache::Cache),
    #[keyed(GroupKey, most = 65536)]
    Group(Vec<Member>),
}

#[query(Queue, reply = View)]
pub struct Inspect {
    #[route]
    pub org: String,
    pub selection: Selection,
}

#[derive(Serialize, Deserialize)]
pub enum Selection {
    Agents(crate::agents::List),
    Knowledge,
    Governance,
    Stores,
    Connections,
    Account(crate::accounts::Lookup),
    Settings(crate::workspace::SettingsScope),
    History {
        #[serde(default)]
        active: bool,
        scope: crate::history::Scope,
        before: Option<crate::history::Cursor>,
        size: usize,
    },
    Evidence(String),
    Unsigned,
    Cache(String),
    Artifacts(String),
    Run(String),
    Runner(String),
    OwnedJob(String),
    PendingStop(String),
}

#[derive(Clone, Serialize, Deserialize)]
pub enum View {
    Agents(Vec<crate::agents::Session>),
    Knowledge(Option<String>),
    Governance(Option<String>),
    Stores(crate::workspace::Stores),
    Connections(BTreeMap<String, Option<String>>),
    Account(crate::accounts::Found),
    Settings(crate::workspace::Settings),
    History(Vec<crate::history::Summary>),
    Evidence {
        pending: Option<Json>,
        signed: Option<Json>,
    },
    Unsigned(Vec<String>),
    Cache(crate::cache::Cache),
    Artifacts(crate::artifacts::Catalog),
    Run(Option<Box<Run>>),
    Runner(Option<Credential>),
    OwnedJob(Option<JobId>),
    PendingStop(Option<JobId>),
}

impl Queried<Inspect> for Queue {
    fn read(items: &Items<State>, query: &Inspect) -> View {
        match &query.selection {
            Selection::Agents(list) => View::Agents(crate::agents::page(items, list)),
            Selection::Knowledge => View::Knowledge(items.get(State::KNOWLEDGE, &0).cloned()),
            Selection::Governance => View::Governance(items.get(State::GOVERNANCE, &0).cloned()),
            Selection::Stores => {
                View::Stores(items.get(State::STORES, &0).cloned().unwrap_or_default())
            }
            Selection::Connections => View::Connections(
                items
                    .each(State::CONNECTION)
                    .map(|(k, v)| (k, v.clone()))
                    .collect(),
            ),
            Selection::Account(key) => View::Account(crate::accounts::lookup(items, key)),
            Selection::Settings(repo) => View::Settings(
                items
                    .get(State::SETTINGS, repo)
                    .cloned()
                    .unwrap_or_default(),
            ),
            Selection::History {
                active,
                before,
                size,
                scope,
            } => View::History(crate::history::page(items, before, *size, scope, *active)),
            Selection::Evidence(run) => View::Evidence {
                pending: items.get(State::PENDING, run).cloned(),
                signed: items.get(State::ATTESTATION, run).cloned(),
            },
            Selection::Unsigned => {
                View::Unsigned(items.each(State::PENDING).map(|(k, _)| k).collect())
            }
            Selection::Cache(scope) => {
                View::Cache(items.get(State::CACHE, scope).cloned().unwrap_or_default())
            }
            Selection::Artifacts(run) => View::Artifacts(
                items
                    .get(State::ARTIFACTS, run)
                    .cloned()
                    .unwrap_or_default(),
            ),
            Selection::Run(id) => View::Run(items.get(State::RUN, id).cloned()),
            Selection::Runner(runner) => View::Runner(items.get(State::RUNNER, runner).cloned()),
            Selection::PendingStop(runner) => {
                View::PendingStop(items.get(State::STOP, runner).cloned())
            }
            Selection::OwnedJob(runner) => View::OwnedJob(
                items
                    .get(State::STOP, runner)
                    .cloned()
                    .or_else(|| owned(items, runner)),
            ),
        }
    }
}

fn owned(items: &Items<State>, runner: &str) -> Option<JobId> {
    items.each(State::RUN).find_map(|(run, r)| {
        r.jobs
            .iter()
            .position(|job| {
                job.lease
                    .as_ref()
                    .is_some_and(|lease| lease.runner == runner)
            })
            .map(|index| JobId { run, index })
    })
}

fn apply_changes(run: &mut Run, changes: &[Change]) {
    for change in changes {
        run.tokens.fold(change);
        if let Change::Fact(ProcessFact::GatewayDecided { flow, .. }) = change
            && let Some(i) = flow
                .as_str()
                .strip_prefix("skip")
                .and_then(|s| s.parse::<usize>().ok())
            && let Some(job) = run.jobs.get_mut(i)
        {
            job.result = Some(Outcome::Skipped);
        }
    }
}

enum RunChange<'a> {
    Advance(&'a [Change]),
    Stop(usize),
    Finish(usize, Outcome, &'a BTreeMap<String, String>),
    Cancel,
}
impl Event {
    fn run_change(&self) -> Option<(&String, RunChange<'_>)> {
        match self {
            Event::Advanced { run, changes } => Some((run, RunChange::Advance(changes))),
            Event::Finished {
                job,
                result,
                outputs,
            } => Some((&job.run, RunChange::Finish(job.index, *result, outputs))),
            Event::Cancelled(id) => Some((id, RunChange::Cancel)),
            Event::StopQueued { job, .. } => Some((&job.run, RunChange::Stop(job.index))),
            _ => None,
        }
    }
}
impl RunChange<'_> {
    fn apply(&self, run: &mut Run) {
        match self {
            Self::Advance(changes) => apply_changes(run, changes),
            Self::Stop(index) => {
                if let Some(lease) = &mut run.jobs[*index].lease {
                    lease.delivery = Delivery::Stopping;
                }
            }
            Self::Finish(index, result, outputs) => {
                let job = &mut run.jobs[*index];
                job.lease = None;
                job.result = Some(*result);
                job.outputs.clone_from(outputs);
            }
            Self::Cancel => {
                run.cancelled = true;
                for job in &mut run.jobs {
                    job.result.get_or_insert(Outcome::Cancelled);
                }
            }
        }
    }
}
fn fold_run(items: &mut Folding<'_, State>, id: &String, apply: impl FnOnce(&mut Run)) {
    if let Some(mut run) = items.get(State::RUN, id).cloned() {
        apply(&mut run);
        items.set(State::RUN, id, run);
    }
}

fn clock_run(items: &mut Folding<'_, State>, id: &String, at: i64) {
    let Some(run) = items.get(State::RUN, id) else {
        return;
    };
    let started = items.get(State::STARTED, id).copied();
    if run.outcome().is_some() {
        if let Some(data) = crate::provenance::evidence(id, run, started, at) {
            items.set(State::PENDING, id, data);
        }
        items.set(State::ENDED, id, at);
    } else if started.is_none() {
        items.set(State::STARTED, id, at);
    }
}

impl Actor for Queue {
    const KIND: Kind = Kind::new("brokkr_queue");
    type Command = Request;
    type Fact = Event;
    type Item = State;
    type Refusal = String;
    type Fanout = Silent;
    fn inputs(inputs: brando::actor::host::Inputs<Self>) -> brando::actor::host::Inputs<Self> {
        inputs.queried::<Inspect>().timed()
    }
    fn fold(items: &mut Folding<'_, State>, fact: &Event) {
        if let Some((id, change)) = fact.run_change() {
            fold_run(items, id, |run| change.apply(run));
        }
        match fact {
            Event::GroupChanged { key, members } => {
                if members.is_empty() {
                    items.remove(State::GROUP, key);
                } else {
                    items.set(State::GROUP, key, members.clone());
                }
            }
            Event::Registered { runner, credential } => {
                items.set(State::RUNNER, runner, credential.clone());
            }
            Event::Submitted { run, value } => {
                items.set(State::RUN, run, value.clone());
            }
            Event::WorkspacePinned { job, workspace } => {
                items.set(State::DELIVERY, job, workspace.clone());
            }
            Event::AccountUpdated(update) => {
                update.fold(items);
            }
            Event::WorkspaceUpdated(update) => {
                update.fold(items);
            }
            Event::Clocked { run, at } => {
                clock_run(items, run, *at);
            }
            Event::Attested { run, document } => {
                items.set(State::ATTESTATION, run, document.clone());
                items.remove(State::PENDING, run);
            }
            Event::CacheChanged {
                scope,
                key,
                owner,
                change,
            } => {
                let mut cache = items.get(State::CACHE, scope).cloned().unwrap_or_default();
                cache.fold(key, owner, change);
                items.set(State::CACHE, scope, cache);
            }
            Event::ArtifactChanged { run, name, change } => {
                let mut catalog = items
                    .get(State::ARTIFACTS, run)
                    .cloned()
                    .unwrap_or_default();
                catalog.fold(name, change);
                items.set(State::ARTIFACTS, run, catalog);
            }
            Event::StopQueued { runner, job } => {
                items.set(State::STOP, runner, job.clone());
            }
            Event::StopCleared { runner } => {
                items.remove(State::STOP, runner);
            }
            Event::ActionPinned {
                run,
                reference,
                sha,
            } => fold_run(items, run, |r| {
                r.action_revisions.insert(reference.clone(), sha.clone());
            }),
            Event::EnvironmentApproved { job, reviewer } => fold_run(items, &job.run, |run| {
                if let Some(environment) = &mut run.jobs[job.index].environment {
                    environment.review = EnvironmentReview::Approved {
                        by: reviewer.clone(),
                    };
                }
            }),
            Event::Leased { job, lease } => fold_run(items, &job.run, |r| {
                r.jobs[job.index].lease = Some(lease.clone())
            }),
            Event::Finished { job, .. } => {
                items.remove(State::DELIVERY, job);
            }
            Event::Advanced { .. } | Event::Cancelled(_) => {}
        }
    }
    fn decide(items: &Items<State>, cmd: &Request, ctx: &mut Ctx) -> Decision<Self> {
        match decision(items, &cmd.operation, ctx.now_ms()) {
            Ok((round, reply)) => round.answer(reply),
            Err(e) => Decision::refuse(e.to_string()),
        }
    }
}
impl Reuses for Queue {
    fn reused(_: &Items<State>, _: &Request) -> Told<Self> {
        Told::new()
    }
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum Alarm {
    Grant(String),
    Lease(JobId),
    Continue(String),
}

impl Timed for Queue {
    type Timer = Alarm;
    fn fired(items: &Items<State>, heard: &Heard<Alarm>, ctx: &mut Ctx) -> Then<Self> {
        let now = ctx.now_ms();
        match heard.read() {
            Some(Alarm::Grant(digest)) => match items.get(State::GRANT, digest) {
                Some(g) if g.expires <= now => {
                    Then::new().fact(Event::AccountUpdated(crate::accounts::Update::Revoked {
                        account: g.account,
                        digest: digest.clone(),
                    }))
                }
                _ => Then::new(),
            },
            Some(Alarm::Lease(id)) => {
                let Some(run) = items.get(State::RUN, &id.run) else {
                    return Then::new();
                };
                let Some(lease) = run.jobs.get(id.index).and_then(|j| j.lease.as_ref()) else {
                    return Then::new();
                };
                if now < lease.expires.min(lease.deadline) {
                    return Then::new();
                }
                let result = if lease.delivery == Delivery::Stopping || run.cancelled {
                    Outcome::Cancelled
                } else if now >= lease.deadline {
                    Outcome::TimedOut
                } else {
                    Outcome::Failure
                };
                let Ok(round) = finished(run, id, result, &BTreeMap::new(), now)
                    .and_then(|events| concurrency::schedule(items, events, now))
                else {
                    return Then::new().timer(Alarm::Lease(id.clone()), now + 1000);
                };
                if run.cancelled || lease.delivery == Delivery::Stopping {
                    round
                } else {
                    round.fact(Event::StopQueued {
                        runner: lease.runner.clone(),
                        job: id.clone(),
                    })
                }
            }
            Some(Alarm::Continue(id)) => items
                .get(State::RUN, id)
                .and_then(|r| {
                    advance(Vec::new(), id, r, &Input::Continue, now)
                        .and_then(|events| concurrency::schedule(items, events, now))
                        .ok()
                })
                .unwrap_or_default(),
            None => Then::new(),
        }
    }
}

fn advance(
    mut events: Vec<Event>,
    id: &str,
    run: &Run,
    input: &Input,
    now: i64,
) -> Result<Vec<Event>> {
    let definition =
        niro::compile(niro::Xml::new(&run.xml)).map_err(|why| anyhow::anyhow!("{why:?}"))?;
    record_changes(
        &mut events,
        id,
        process_changes(&definition, &run.tokens, input, now)?,
        now,
    );
    Ok(events)
}
fn process_changes(
    definition: &niro::Definition,
    tokens: &Tokens,
    input: &Input,
    now: i64,
) -> Result<Vec<Change>> {
    let at = Instant::from_unix_millis(now).context("invalid instant")?;
    decide(definition, tokens, input, at, Rounds::default()).map_err(|e| anyhow::anyhow!("{e:?}"))
}

fn record_changes(events: &mut Vec<Event>, id: &str, changes: Vec<Change>, now: i64) {
    events.push(Event::Advanced {
        run: id.into(),
        changes,
    });
    events.push(Event::Clocked {
        run: id.into(),
        at: now,
    });
}
fn finished(
    run: &Run,
    id: &JobId,
    result: Outcome,
    outputs: &BTreeMap<String, String>,
    now: i64,
) -> Result<Vec<Event>> {
    let round = vec![Event::Finished {
        job: id.clone(),
        result,
        outputs: outputs.clone(),
    }];
    if run.cancelled {
        return Ok(round);
    }
    let result = run.jobs[id.index].effective_result(result);
    let input = runtime::complete(id.index, result == Outcome::Success)?;
    let Some(group) = run.jobs[id.index]
        .strategy
        .as_ref()
        .filter(|g| g.fail_fast && matches!(result, Outcome::Failure | Outcome::TimedOut))
    else {
        return advance(round, &id.run, run, &input, now);
    };
    let definition =
        niro::compile(niro::Xml::new(&run.xml)).map_err(|e| anyhow::anyhow!("{e:?}"))?;
    let mut tokens = run.tokens.clone();
    let mut advance_job = |mut round: Vec<Event>, input: Input| -> Result<Vec<Event>> {
        let changes = decide(
            &definition,
            &tokens,
            &input,
            Instant::from_unix_millis(now).context("invalid instant")?,
            Rounds::default(),
        )
        .map_err(|e| anyhow::anyhow!("{e:?}"))?;
        for change in &changes {
            tokens.fold(change);
        }
        record_changes(&mut round, &id.run, changes, now);
        Ok(round)
    };
    let mut round = advance_job(round, input)?;
    for (index, other) in run.jobs.iter().enumerate() {
        if index == id.index
            || other.result.is_some()
            || !other.strategy.as_ref().is_some_and(|g| g.key == group.key)
            || !run.tokens.task_open(&runtime::activity(index)?)
        {
            continue;
        }
        let job = JobId {
            run: id.run.clone(),
            index,
        };
        if let Some(lease) = &other.lease {
            round.push(Event::StopQueued {
                runner: lease.runner.clone(),
                job: job.clone(),
            });
            continue;
        }
        round.push(Event::Finished {
            job,
            result: Outcome::Cancelled,
            outputs: BTreeMap::new(),
        });
        round = advance_job(round, runtime::complete(index, false)?)?;
    }
    Ok(round)
}
fn start_run(
    items: &Items<State>,
    run: &String,
    value: Run,
    definition: &niro::Definition,
    now: i64,
) -> Result<(Then<Queue>, Reply)> {
    ensure!(items.get(State::RUN, run).is_none(), "run exists");
    ensure!(
        items.count(State::RUN) < 65536,
        "organization run capacity reached"
    );
    let changes = process_changes(
        definition,
        &value.tokens,
        &runtime::start(value.jobs.len())?,
        now,
    )?;
    let mut events = vec![Event::Submitted {
        run: run.clone(),
        value: Box::new(value),
    }];
    record_changes(&mut events, run, changes, now);
    Ok((concurrency::schedule(items, events, now)?, Reply::Done))
}

fn decision(items: &Items<State>, op: &Operation, now: i64) -> Result<(Then<Queue>, Reply)> {
    let get = |id: &String| items.get(State::RUN, id).context("unknown run");
    match op {
        Operation::Account(update) => update.decide(items, now),
        Operation::Workspace(update) => update.decide(items, now),
        Operation::RecordProvenance { run, document } => {
            if items.get(State::ATTESTATION, run).is_some() {
                return Ok((Then::new(), Reply::Done));
            }
            ensure!(
                items.get(State::PENDING, run).is_some(),
                "no terminal build evidence"
            );
            Ok((
                Then::new().fact(Event::Attested {
                    run: run.clone(),
                    document: document.clone(),
                }),
                Reply::Done,
            ))
        }
        Operation::Cache {
            job,
            key,
            version,
            write,
        } => write_cache(items, job, key, version, write, now),
        Operation::Artifact { job, name, write } => write_artifact(items, job, name, write, now),
        Operation::Register { runner, credential } => {
            ensure!(items.get(State::RUNNER, runner).is_none(), "runner exists");
            Ok((
                Then::new().fact(Event::Registered {
                    runner: runner.clone(),
                    credential: credential.clone(),
                }),
                Reply::Done,
            ))
        }
        Operation::Start { run, plan } => {
            let definition =
                niro::compile(niro::Xml::new(&plan.xml)).map_err(|e| anyhow::anyhow!("{e:?}"))?;
            start_run(items, run, plan.instantiate()?, &definition, now)
        }
        Operation::ApproveEnvironment { job, reviewer } => {
            let run = get(&job.run)?;
            let target = run.jobs.get(job.index).context("unknown job")?;
            if matches!(target.environment.as_ref().map(|e| &e.review),
                Some(EnvironmentReview::Approved { by }) if by == reviewer)
            {
                return Ok((Then::new(), Reply::Done));
            }
            ensure!(
                run.awaiting_environment_review(job.index),
                "job is not waiting for environment approval"
            );
            Ok((
                Then::new().fact(Event::EnvironmentApproved {
                    job: job.clone(),
                    reviewer: reviewer.clone(),
                }),
                Reply::Done,
            ))
        }
        Operation::PinAction {
            run,
            reference,
            sha,
        } => pin_action(get(run)?, run, reference, sha),
        Operation::Pickup {
            backend,
            runner,
            defaults,
            pool_routes,
        } => pickup(items, runner, defaults.as_ref(), pool_routes, *backend, now),
        Operation::Cancel { run: id } => cancel(items, id, get(id)?, now),
        Operation::Finish {
            job,
            result,
            outputs,
        } => finish_lease(items, get(&job.run)?, job, *result, outputs, now),
        Operation::AckStop { runner, job } => {
            let round = if items.get(State::STOP, runner) == Some(job) {
                Then::new().fact(Event::StopCleared {
                    runner: runner.clone(),
                })
            } else {
                Then::new()
            };
            Ok((round, Reply::Done))
        }
        Operation::Ack { runner, job } | Operation::Renew { runner, job } => {
            let run = get(&job.run)?;
            let mut lease = run
                .jobs
                .get(job.index)
                .and_then(|j| j.lease.clone())
                .context("no active lease")?;
            ensure!(&lease.runner == runner, "lease owner mismatch");
            if matches!(op, Operation::Ack { .. }) {
                if lease.delivery == Delivery::Offered {
                    lease.delivery = Delivery::Acknowledged;
                }
            } else {
                ensure!(now < lease.expires.min(lease.deadline), "lease expired");
                if lease.delivery != Delivery::Stopping {
                    lease.expires = now + 130000;
                }
            }
            let until = lease.expires.min(lease.deadline);
            Ok((
                Then::new()
                    .fact(Event::Leased {
                        job: job.clone(),
                        lease,
                    })
                    .timer(Alarm::Lease(job.clone()), until),
                Reply::Until(until),
            ))
        }
    }
}
fn finish_lease(
    items: &Items<State>,
    run: &Run,
    job: &JobId,
    result: Outcome,
    outputs: &BTreeMap<String, String>,
    now: i64,
) -> Result<(Then<Queue>, Reply)> {
    let state = run.jobs.get(job.index).context("unknown job")?;
    if state.lease.is_none() && state.result.is_some() {
        return Ok((Then::new(), Reply::Done));
    }
    let lease = state.lease.as_ref().context("no active lease")?;
    let result = if lease.delivery == Delivery::Stopping || run.cancelled {
        Outcome::Cancelled
    } else if now >= lease.deadline {
        Outcome::TimedOut
    } else if now >= lease.expires {
        Outcome::Failure
    } else {
        result
    };
    let empty = BTreeMap::new();
    let outputs = if result == Outcome::Cancelled {
        &empty
    } else {
        outputs
    };
    Ok((
        concurrency::schedule(items, finished(run, job, result, outputs, now)?, now)?,
        Reply::Done,
    ))
}
fn cancel(items: &Items<State>, id: &str, run: &Run, now: i64) -> Result<(Then<Queue>, Reply)> {
    let round = if run.outcome().is_some() {
        Then::new()
    } else {
        concurrency::schedule(items, cancel_run(id, run, now)?, now)?
    };
    Ok((round, Reply::Done))
}

fn cancel_run(id: &str, run: &Run, now: i64) -> Result<Vec<Event>> {
    let mut round = vec![Event::Cancelled(id.into())];
    if run.tokens.state() != InstanceState::Active {
        return Ok(round);
    }
    for (index, job) in run.jobs.iter().enumerate() {
        if let Some(lease) = &job.lease {
            round.push(Event::StopQueued {
                runner: lease.runner.clone(),
                job: JobId {
                    run: id.into(),
                    index,
                },
            });
        }
    }
    advance(round, id, run, &Input::Cancel, now)
}
fn write_cache(
    items: &Items<State>,
    job: &JobId,
    key: &str,
    version: &str,
    write: &crate::artifacts::Write,
    now: i64,
) -> Result<(Then<Queue>, Reply)> {
    let run = items.get(State::RUN, &job.run).context("unknown run")?;
    ensure!(run.job_active(job.index, now), "inactive cache job");
    let scope = crate::cache::scope(run, version, false)?;
    let empty = crate::cache::Cache::default();
    let cache = items.get(State::CACHE, &scope).unwrap_or(&empty);
    let active = cache.entries.get(key).is_some_and(|entry| {
        items
            .get(State::RUN, &entry.owner.run)
            .is_some_and(|r| r.job_active(entry.owner.index, now))
    });
    let store = items
        .get(State::STORES, &0)
        .and_then(|r| r.active.as_deref());
    let (id, change) = cache.write(key, job, write, now, store, active)?;
    let round = match change {
        Some(change) => Then::new().fact(Event::CacheChanged {
            scope,
            key: key.to_owned(),
            owner: job.clone(),
            change,
        }),
        None => Then::new(),
    };
    Ok((round, Reply::ArtifactId(id)))
}
fn write_artifact(
    items: &Items<State>,
    job: &JobId,
    name: &str,
    write: &crate::artifacts::Write,
    now: i64,
) -> Result<(Then<Queue>, Reply)> {
    let run = items.get(State::RUN, &job.run).context("unknown run")?;
    ensure!(run.job_active(job.index, now), "inactive artifact job");
    let empty = crate::artifacts::Catalog::default();
    let catalog = items.get(State::ARTIFACTS, &job.run).unwrap_or(&empty);
    let store = items
        .get(State::STORES, &0)
        .and_then(|r| r.active.as_deref());
    let (id, change) = catalog.write(&job.run, job.index, name, write, now, store)?;
    let round = match change {
        Some(change) => Then::new().fact(Event::ArtifactChanged {
            run: job.run.clone(),
            name: name.into(),
            change,
        }),
        None => Then::new(),
    };
    Ok((round, Reply::ArtifactId(id)))
}

fn pin_action(state: &Run, run: &str, reference: &str, sha: &str) -> Result<(Then<Queue>, Reply)> {
    if let Some(stored) = state.action_revisions.get(reference) {
        return Ok((Then::new(), Reply::Revision(stored.clone())));
    }
    ensure!(
        state.action_revisions.len() < 4096
            && reference.len() <= 512
            && matches!(sha.len(), 40 | 64)
            && sha.bytes().all(|c| c.is_ascii_hexdigit()),
        "invalid action revision"
    );
    let fact = Event::ActionPinned {
        run: run.into(),
        reference: reference.into(),
        sha: sha.into(),
    };
    Ok((Then::new().fact(fact), Reply::Revision(sha.into())))
}
fn matrix_slot_available(job: &Job, run: &Run) -> bool {
    job.strategy.as_ref().is_none_or(|group| {
        run.jobs
            .iter()
            .filter(|other| {
                other.lease.is_some() && other.strategy.as_ref().is_some_and(|g| g.key == group.key)
            })
            .take(group.parallel)
            .count()
            < group.parallel
    })
}

fn claim(
    items: &Items<State>,
    runner: &str,
    credential: &Credential,
    pool_routes: &BTreeMap<String, String>,
    now: i64,
) -> Result<(Then<Queue>, Reply)> {
    let pool = credential.pool.as_deref();
    let runner_key = runner.to_owned();
    if let Some(id) = items.get(State::STOP, &runner_key) {
        return Ok((Then::new(), Reply::Stop { id: id.clone() }));
    }
    let ambiguous = credential.group.as_ref().is_some_and(|group| {
        items
            .each(State::RUNNER)
            .filter_map(|(_, runner)| runner.group.as_ref())
            .any(|other| group.same_name_in_other_scope(other))
    });
    let mut candidate = None;
    for (id, run) in items.each(State::RUN) {
        let destination = run
            .pool
            .as_ref()
            .map(|name| pool_routes.get(name).unwrap_or(name).as_str());
        for (index, job) in run.jobs.iter().enumerate() {
            let key = JobId {
                run: id.clone(),
                index,
            };
            if let Some(lease) = &job.lease
                && lease.runner == runner
            {
                return Ok((Then::new(), redeliver(key, lease, run.cancelled, now)));
            }
            if pool == destination
                && job.runner_group.as_ref().is_none_or(|wanted| {
                    credential
                        .group
                        .as_ref()
                        .is_some_and(|member| wanted.matches(member, ambiguous))
                })
                && concurrency::holds(items, run.group.as_ref(), &Member::Run(id.clone()))
                && concurrency::holds(items, job.concurrency.as_ref(), &Member::Job(key.clone()))
                && (!job.agent
                    || brokkr_agent::Backend::for_pool(pool) == brokkr_agent::Backend::Playlet)
                && !job.awaiting_environment_review()
                && matrix_slot_available(job, run)
                && job.lease.is_none()
                && candidate.is_none()
                && job.result.is_none()
                && run.tokens.task_open(&runtime::activity(index)?)
                && job
                    .labels
                    .iter()
                    .all(|l| credential.labels.iter().any(|s| s.eq_ignore_ascii_case(l)))
            {
                candidate = Some((key, job.timing.limits()?.timeout_ms()));
            }
        }
    }
    let Some((job, timeout)) = candidate else {
        return Ok((Then::new(), Reply::Idle));
    };
    let lease = Lease {
        runner: runner.into(),
        started: now,
        expires: now + 130000,
        deadline: now + timeout,
        delivery: Delivery::Offered,
    };
    let until = lease.expires.min(lease.deadline);
    Ok((
        Then::new()
            .fact(Event::Leased {
                job: job.clone(),
                lease,
            })
            .timer(Alarm::Lease(job.clone()), until),
        Reply::Job {
            id: job,
            started: now,
        },
    ))
}

fn redeliver(id: JobId, lease: &Lease, cancelled: bool, now: i64) -> Reply {
    if cancelled || lease.delivery != Delivery::Offered || now >= lease.expires.min(lease.deadline)
    {
        Reply::Idle
    } else {
        Reply::Job {
            id,
            started: lease.started,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Assignment {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub admission: Option<brokkr_agent::policy::WorkerProfile>,
    pub id: JobId,
    pub started: i64,
    pub workflow: String,
    pub repo: String,
    pub payload: JobPayload,
    pub job_count: usize,
    pub timeout_ms: i64,
    pub needs: BTreeMap<String, Dependency>,
    pub workspace: crate::workspace::DeliveryWorkspace,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Dependency {
    pub result: Option<Outcome>,
    pub outputs: BTreeMap<String, String>,
}

fn pickup(
    items: &Items<State>,
    runner: &String,
    defaults: Option<&crate::artifacts::Chunk>,
    pool_routes: &BTreeMap<String, String>,
    backend: brokkr_agent::Backend,
    now: i64,
) -> Result<(Then<Queue>, Reply)> {
    use crate::workspace::{DeliveryWorkspace, SettingsScope};
    let Some(credential) = items.get(State::RUNNER, runner) else {
        return Ok((Then::new(), Reply::Unregistered));
    };
    let registered_backend = brokkr_agent::Backend::for_pool(credential.pool.as_deref());
    if backend != registered_backend {
        return Ok((Then::new(), Reply::Unregistered));
    }
    let (mut round, reply) = claim(items, runner, credential, pool_routes, now)?;
    let Reply::Job { id, started } = reply else {
        return Ok((round, reply));
    };
    let admission = if registered_backend == brokkr_agent::Backend::Playlet {
        let registry: brokkr_agent::policy::Revision = items
            .get(State::GOVERNANCE, &0)
            .map(|raw| serde_json::from_str(raw))
            .transpose()?
            .unwrap_or_default();
        match brokkr_agent::policy::WorkerProfile::select(
            &registry.governance,
            runner,
            now.div_euclid(1000),
        ) {
            Ok(admission) => Some(admission),
            Err(error) => return Ok((Then::new(), Reply::PolicyDenied(error.to_string()))),
        }
    } else {
        None
    };
    let run = items
        .get(State::RUN, &id.run)
        .context("claimed run missing")?;
    let job = &run.jobs[id.index];
    let event = run.event.tree()?;
    let repo = event["repo"]
        .as_str()
        .context("missing repository")?
        .to_owned();
    let workspace = if let Some(v) = items.get(State::DELIVERY, &id) {
        v.clone()
    } else {
        let environment = job
            .environment
            .as_ref()
            .map(|env| -> Result<_> {
                let name = env.target.settings_name()?;
                let scope = SettingsScope::Environment {
                    repository: repo.clone(),
                    name: name.clone(),
                };
                Ok((
                    name,
                    items
                        .get(State::SETTINGS, &scope)
                        .cloned()
                        .unwrap_or_default(),
                ))
            })
            .transpose()?;
        let workspace = DeliveryWorkspace::Layers {
            environment,
            organization: items
                .get(State::SETTINGS, &SettingsScope::Organization)
                .cloned()
                .unwrap_or_default(),
            defaults: defaults.cloned(),
            repository: items
                .get(State::SETTINGS, &SettingsScope::Repository(repo.clone()))
                .cloned()
                .unwrap_or_default(),
        };
        round = round.fact(Event::WorkspacePinned {
            job: id.clone(),
            workspace: workspace.clone(),
        });
        workspace
    };
    let header: JobHeader = job.spec.read()?;
    let mut needs = BTreeMap::new();
    for &index in &header.needs {
        let dep = &run.jobs[index];
        let key = dep.spec.read::<JobHeader>()?.key;
        let group = needs.entry(key).or_insert_with(|| Dependency {
            result: None,
            outputs: BTreeMap::new(),
        });
        group.result = Outcome::aggregate(group.result.into_iter().chain(dep.conclusion()));
        group.outputs.extend(dep.outputs.clone());
    }
    Ok((
        round,
        Reply::Assignment(Box::new(Assignment {
            admission,
            id,
            started,
            workflow: run.name.clone(),
            repo,
            payload: JobPayload::Stored(header.source),
            job_count: run.jobs.len(),
            timeout_ms: job.timing.limits()?.timeout_ms(),
            needs,
            workspace,
        })),
    ))
}

/// Broker scheduling metadata and references to the immutable workflow input.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JobHeader {
    pub key: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub needs: Vec<usize>,
    pub id_token: bool,
    pub source: StoredPayload,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum JobPayload {
    Stored(StoredPayload),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StoredPayload {
    pub spec: crate::artifacts::Chunk,
    pub event: crate::artifacts::Chunk,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PreparedWorkflow {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<ConcurrencyGroup>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pool: Option<String>,
    pub name: String,
    pub xml: String,
    pub event: Json,
    /// Retains submission idempotency for changes to the source YAML.
    pub source_sha: String,
    pub jobs: Vec<PreparedJob>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PreparedJob {
    pub environment: Option<EnvironmentJob>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub continue_on_error: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub strategy: Option<crate::workflow::MatrixGroup>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub concurrency: Option<ConcurrencyGroup>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub agent: bool,
    pub header: JobHeader,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runner_group: Option<crate::runner_group::Selector>,
    pub labels: Vec<String>,
    pub timing: crate::workflow::JobTiming,
}

impl PreparedWorkflow {
    fn instantiate(&self) -> Result<Run> {
        let jobs = self
            .jobs
            .iter()
            .map(|input| {
                Ok(Job {
                    environment: input.environment.clone(),
                    continue_on_error: input.continue_on_error,
                    strategy: input.strategy.clone(),
                    concurrency: input.concurrency.clone(),
                    agent: input.agent,
                    spec: Json::of(&input.header)?,
                    runner_group: input.runner_group.clone(),
                    labels: input.labels.clone(),
                    timing: input.timing.clone(),
                    lease: None,
                    result: None,
                    outputs: BTreeMap::new(),
                })
            })
            .collect::<Result<_>>()?;
        Ok(Run {
            group: self.group.clone(),
            pool: self.pool.clone(),
            name: self.name.clone(),
            xml: self.xml.clone(),
            event: self.event.clone(),
            jobs,
            tokens: Tokens::new(),
            cancelled: false,
            action_revisions: BTreeMap::new(),
        })
    }
}
