//! Ford walks two tenants with the same run and runner identifiers. Decisions
//! and replay use Brando's production actor, fold, command route and timer.
use brando::actor::{
    Actor, Ctx, Heard, Timed,
    state::{self, HeldRows, Rows},
};
use brando_core::{identity::Identified, json::Json};
use brando_sim::{
    regression::Regressions,
    run::Turns,
    world::{Digester, World},
};
use brokkr_engine::queue::*;
use ford::seed::{ChaCha20Rng, RngCore, Seed};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, path::PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
enum Action {
    Start(u8),
    Poll(u8, u8),
    Ack(u8, u8),
    Finish(u8, bool),
    AckStop(u8, u8),
    Cancel(u8),
    Disconnect(u8),
    Restart,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
enum Violation {
    Replay,
    ChangedOtherTenant,
    ClaimedTwice,
    CompletedTwice,
    MissingLease,
    UnknownRun,
    CancelledReopened,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
enum Phase {
    Empty,
    Active,
    Terminal,
}

struct Org {
    log: Vec<Event>,
    rows: Rows<State>,
}
impl Default for Org {
    fn default() -> Self {
        let mut org = Self {
            log: Vec::new(),
            rows: Rows::new(),
        };
        for r in ["0", "1"] {
            org.record(&[Event::Registered {
                runner: r.into(),
                credential: Credential {
                    pool: None,
                    modulus: "n".into(),
                    exponent: "e".into(),
                    labels: vec!["self-hosted".into()],
                },
            }]);
        }
        org
    }
}
impl Org {
    fn check(&self) -> Result<(), Violation> {
        let mut finished = BTreeMap::new();
        for fact in &self.log {
            if let Event::Finished { job, .. } = fact
                && finished.insert(job.index, ()).is_some()
            {
                return Err(Violation::CompletedTwice);
            }
        }
        let mut held = std::collections::BTreeSet::new();
        let leases = self
            .run()
            .into_iter()
            .flat_map(|run| run.jobs)
            .filter_map(|job| job.lease);
        for lease in leases {
            if !held.insert(lease.runner) {
                return Err(Violation::ClaimedTwice);
            }
        }
        Ok(())
    }

    fn record(&mut self, facts: &[Event]) {
        for fact in facts {
            state::fold::<Queue>(&mut self.rows, fact).unwrap();
            self.log.push(fact.clone());
        }
    }
    fn run(&self) -> Option<Run> {
        use brando::actor::Queried;
        let rows = HeldRows::of(self.rows.clone());
        match Queue::read(
            &state::items(&rows),
            &Inspect {
                org: String::new(),
                selection: Selection::Run("run".into()),
            },
        ) {
            View::Run(run) => run.map(|r| *r),
            _ => unreachable!(),
        }
    }
    fn replay(&self) -> Rows<State> {
        let mut rows = Rows::new();
        for fact in &self.log {
            state::fold::<Queue>(&mut rows, fact).unwrap();
        }
        rows
    }
}
#[derive(Default)]
struct QueueWorld {
    orgs: [Org; 2],
    turn: u32,
    now: i64,
}
fn job(index: usize) -> JobId {
    JobId {
        run: "run".into(),
        index,
    }
}
impl QueueWorld {
    fn fire_leases(&mut self, org: u8) {
        let target = &mut self.orgs[usize::from(org)];
        if let Some(run) = target.run() {
            for i in 0..run.jobs.len() {
                let held = HeldRows::of(target.rows.clone());
                let route = Request {
                    org: org.to_string(),
                    request: "timer".into(),
                    operation: Operation::Cancel { run: "run".into() },
                }
                .route();
                let mut ctx = Ctx::at(self.now, route, 0, brando_crypto::sha256);
                let then = Queue::fired(
                    &state::items(&held),
                    &Heard::Read(Alarm::Lease(job(i))),
                    &mut ctx,
                );
                target.record(then.open().facts());
            }
        }
    }

    fn issue(&mut self, org: u8, operation: Operation) -> Result<(), Violation> {
        let target = &mut self.orgs[usize::from(org)];
        let before = target.run();
        let cmd = Request {
            org: org.to_string(),
            request: self.turn.to_string(),
            operation,
        };
        let held = HeldRows::of(target.rows.clone());
        let mut ctx = Ctx::at(self.now, cmd.route(), 0, brando_crypto::sha256);
        let decision = Queue::decide(&state::items(&held), &cmd, &mut ctx);
        if let Some(Reply::Assignment(assignment)) = decision.reply()
            && let Some(lease) = before
                .as_ref()
                .and_then(|r| r.jobs[assignment.id.index].lease.as_ref())
        {
            let Operation::Pickup { runner, .. } = &cmd.operation else {
                return Err(Violation::MissingLease);
            };
            if runner != &lease.runner {
                return Err(Violation::ClaimedTwice);
            }
        }
        target.record(decision.facts());
        if let (Some(old), Some(new)) = (before, target.run())
            && old.outcome().is_some()
            && old.outcome() != new.outcome()
        {
            return Err(Violation::CancelledReopened);
        }
        Ok(())
    }
}
impl World for QueueWorld {
    type Action = Action;
    type Violation = Violation;
    type State = Phase;
    type Fault = ();
    const SEEDS: u64 = 32;
    async fn build(_: Seed, _: Turns<()>) -> Self {
        Self::default()
    }
    fn draw(&self, rng: &mut ChaCha20Rng) -> Option<Action> {
        if self.turn >= 64 {
            return None;
        }
        let org = (rng.next_u32() % 2) as u8;
        let runner = (rng.next_u32() % 2) as u8;
        Some(match self.turn {
            0 => Action::Start(0),
            1 => Action::Start(1),
            _ => match rng.next_u32() % 14 {
                0..=4 => Action::Poll(org, runner),
                5 | 6 => Action::Ack(org, runner),
                7 | 8 => Action::Finish(org, runner == 1),
                9 => Action::Cancel(org),
                10 => Action::Disconnect(org),
                11 => Action::Start(org),
                12 => Action::AckStop(org, runner),
                _ => Action::Restart,
            },
        })
    }
    async fn step(&mut self, a: &Action) -> Result<(), Violation> {
        self.turn += 1;
        self.now += 1000;
        let (org, op) = match *a {
            Action::Start(org) => (
                org,
                Operation::Submit {
                    run: "run".into(),
                    workflow: include_str!("../../../conformance/00020_needs.yaml").into(),
                    event: Json::from(&serde_json::json!({"repo":format!("{org}/demo")})),
                },
            ),
            Action::Poll(org, r) => (
                org,
                Operation::Pickup {
                    runner: r.to_string(),
                    defaults: None,
                },
            ),
            Action::Ack(org, r) => (
                org,
                Operation::Ack {
                    runner: r.to_string(),
                    job: job(0),
                },
            ),
            Action::AckStop(org, runner) => (
                org,
                Operation::AckStop {
                    runner: runner.to_string(),
                    job: job(0),
                },
            ),
            Action::Cancel(org) => (org, Operation::Cancel { run: "run".into() }),
            Action::Finish(org, success) => {
                let index = self.orgs[usize::from(org)]
                    .run()
                    .and_then(|r| r.jobs.iter().position(|j| j.lease.is_some()))
                    .unwrap_or(0);
                (
                    org,
                    Operation::Finish {
                        job: job(index),
                        result: if success {
                            Outcome::Success
                        } else {
                            Outcome::Failure
                        },
                        outputs: BTreeMap::new(),
                    },
                )
            }
            Action::Disconnect(org) => {
                self.now += 131000;
                self.fire_leases(org);
                return Ok(());
            }
            Action::Restart => {
                for org in &mut self.orgs {
                    org.rows = org.replay();
                }
                return Ok(());
            }
        };
        let other = usize::from(1 - org);
        let before = serde_json::to_vec(&self.orgs[other].rows).unwrap();
        self.issue(org, op)?;
        if before != serde_json::to_vec(&self.orgs[other].rows).unwrap() {
            return Err(Violation::ChangedOtherTenant);
        }
        Ok(())
    }
    fn check(&self) -> Result<(), Violation> {
        for org in &self.orgs {
            org.check()?;
        }
        Ok(())
    }
    async fn settled(&mut self) -> Result<(), Violation> {
        for org in &self.orgs {
            if serde_json::to_vec(&org.rows).unwrap() != serde_json::to_vec(&org.replay()).unwrap()
            {
                return Err(Violation::Replay);
            }
        }
        Ok(())
    }
    fn observe(&self, d: &mut Digester) {
        for o in &self.orgs {
            d.write(&o.rows);
        }
    }
    fn state(&self) -> Phase {
        match self.orgs[0].run() {
            None => Phase::Empty,
            Some(r) if r.outcome().is_some() => Phase::Terminal,
            _ => Phase::Active,
        }
    }
}

#[tokio::test(flavor = "current_thread", start_paused = true)]
async fn queue_world_preserves_leases_and_terminal_results_across_replay() {
    let suite = Regressions::new(
        "queue",
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/regressions"),
    )
    .unwrap();
    suite.replay_committed::<QueueWorld>().await.unwrap();
    assert!(
        suite
            .explore::<QueueWorld>()
            .await
            .unwrap()
            .pinned
            .is_empty()
    );
}

#[tokio::test]
async fn a_reconnected_runner_can_acknowledge_a_stop_after_replay() {
    let mut world = QueueWorld::default();
    for action in [
        Action::Start(0),
        Action::Poll(0, 0),
        Action::Disconnect(0),
        Action::Restart,
    ] {
        world.step(&action).await.unwrap();
    }
    let stopped = || Selection::OwnedJob("0".into());
    fn inspect(org: &Org, selection: Selection) -> View {
        use brando::actor::Queried;
        let held = HeldRows::of(org.rows.clone());
        Queue::read(
            &state::items(&held),
            &Inspect {
                org: "0".into(),
                selection,
            },
        )
    }
    assert!(matches!(inspect(&world.orgs[0],stopped()), View::OwnedJob(Some(id)) if id==job(0)));
    let expired_outcome = world.orgs[0].run().unwrap().jobs[0].result;
    let prior_facts = world.orgs[0].log.len();
    world.step(&Action::Finish(0, true)).await.unwrap();
    assert_eq!(world.orgs[0].log.len(), prior_facts);
    assert_eq!(world.orgs[0].run().unwrap().jobs[0].result, expired_outcome);
    world.step(&Action::AckStop(0, 0)).await.unwrap();
    world.step(&Action::Restart).await.unwrap();
    assert!(matches!(
        inspect(&world.orgs[0], stopped()),
        View::OwnedJob(None)
    ));
}
