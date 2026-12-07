//! Ford walks two tenants with the same run and runner identifiers. Decisions
//! and replay use Brando's production actor, fold, command route and timer.
use brando::actor::{
    Actor, Ctx, Heard, Timed,
    state::{self, HeldRows, Rows},
};
use brando_core::identity::Identified;
use brando_sim::{
    regression::Regressions,
    run::Turns,
    world::{Digester, World},
};
use brokkr_engine::queue::*;
use ford::seed::{ChaCha20Rng, RngCore, Seed};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, path::PathBuf};

async fn prepare(source: &str, event: &serde_json::Value) -> PreparedWorkflow {
    use brokkr_engine::calls::{Location, Resolver, compile};
    struct Repository;
    impl Resolver for Repository {
        async fn read(&self, file: &Location) -> anyhow::Result<(String, String)> {
            anyhow::bail!("unknown simulation workflow {file:?}")
        }
    }
    compile(source, event, &Repository)
        .await
        .unwrap()
        .prepare(|data| async move {
            Ok(brokkr_engine::artifacts::Chunk {
                sha: brando_crypto::sha256_hex(&data),
                bytes: data.len() as u64,
            })
        })
        .await
        .unwrap()
}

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
                    group: None,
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
        self.named_run("run")
    }

    fn named_run(&self, id: &str) -> Option<Run> {
        use brando::actor::Queried;
        let rows = HeldRows::of(self.rows.clone());
        match Queue::read(
            &state::items(&rows),
            &Inspect {
                org: String::new(),
                selection: Selection::Run(id.into()),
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
                Operation::Start {
                    run: "run".into(),
                    plan: Box::new(
                        prepare(
                            include_str!("../../../conformance/00020_needs.yaml"),
                            &serde_json::json!({"repo":format!("{org}/demo")}),
                        )
                        .await,
                    ),
                },
            ),
            Action::Poll(org, r) => (
                org,
                Operation::Pickup {
                    backend: brokkr_agent::Backend::Stock,
                    pool_routes: Default::default(),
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
async fn rotating_an_environment_secret_during_replay_never_changes_a_repository_delivery() {
    use brokkr_engine::workspace::{DeliveryWorkspace, Kind, SettingsScope, Update};

    let mut world = QueueWorld::default();
    let repo = "0/demo".to_owned();
    let environment = SettingsScope::Environment {
        repository: repo.clone(),
        name: "Production".to_owned().try_into().unwrap(),
    };
    let setting = |scope, value: Option<&str>| {
        Operation::Workspace(Update::Set {
            scope,
            kind: Kind::Secret,
            name: "DEPLOY_KEY".into(),
            value: value.map(str::to_owned),
        })
    };
    world
        .issue(
            0,
            setting(SettingsScope::Repository(repo), Some("repo-ciphertext")),
        )
        .unwrap();
    world
        .issue(0, setting(environment.clone(), Some("env-first")))
        .unwrap();
    world.step(&Action::Start(0)).await.unwrap();
    world.step(&Action::Poll(0, 0)).await.unwrap();
    for value in [Some("env-second"), None] {
        world.issue(0, setting(environment.clone(), value)).unwrap();
        world.step(&Action::Restart).await.unwrap();
        world.step(&Action::Poll(0, 0)).await.unwrap();
        let held = HeldRows::of(world.orgs[0].rows.clone());
        let items = state::items(&held);
        let DeliveryWorkspace::Layers { repository, .. } =
            items.get(State::DELIVERY, &job(0)).unwrap();
        assert_eq!(repository.secrets["DEPLOY_KEY"], "repo-ciphertext");
        assert_eq!(
            items
                .get(State::SETTINGS, &environment)
                .and_then(|s| s.secrets.get("DEPLOY_KEY"))
                .map(String::as_str),
            value
        );
    }
}

#[tokio::test]
async fn workflow_concurrency_keeps_the_documented_pending_set_across_replay() {
    let event = serde_json::json!({"repo":"octo/demo","ref":"refs/heads/main"});
    for (options, count, winners) in [
        ("queue: max", 102, (0..101).collect::<Vec<_>>()),
        ("queue: single", 3, vec![0, 2]),
        (
            "cancel-in-progress: ${{ github.ref_name == 'main' }}",
            3,
            vec![2],
        ),
    ] {
        let source = format!(
            "on: push\nconcurrency:\n  group: ci-${{{{ github.ref_name }}}}\n  {options}\njobs: {{task: {{runs-on: self-hosted, steps: [{{run: echo}}]}}}}"
        );
        let plan = prepare(&source, &event).await;
        assert_eq!(plan.group.as_ref().unwrap().name, "ci-main");
        let mut world = QueueWorld::default();
        // Reverse lexical order so the next claim must follow admission order.
        let name = |index: usize| format!("build-{:03}", 200 - index);
        for i in 0..count {
            world
                .issue(
                    0,
                    Operation::Start {
                        run: name(i),
                        plan: Box::new(plan.clone()),
                    },
                )
                .unwrap();
        }
        world.step(&Action::Restart).await.unwrap();
        for i in 0..count {
            let cancelled = !winners.contains(&i);
            let run = world.orgs[0].named_run(&name(i)).unwrap();
            assert_eq!(
                run.outcome(),
                cancelled.then_some(Outcome::Cancelled),
                "{options} {i}"
            );
        }
        for i in winners {
            world.step(&Action::Poll(0, 0)).await.unwrap();
            let run = world.orgs[0].named_run(&name(i)).unwrap();
            assert_eq!(run.jobs[0].lease.as_ref().unwrap().runner, "0");
            world.step(&Action::Poll(0, 1)).await.unwrap();
            assert!(
                !world.orgs[0]
                    .log
                    .iter()
                    .any(|fact| matches!(fact, Event::Leased { lease, .. } if lease.runner == "1"))
            );
            world
                .issue(
                    0,
                    Operation::Finish {
                        job: JobId {
                            run: name(i),
                            index: 0,
                        },
                        result: Outcome::Success,
                        outputs: BTreeMap::new(),
                    },
                )
                .unwrap();
        }
    }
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

/// Explore both front ends and every ordering of expiry, restart and worker
/// protocol at the same pickup boundary used by the live listener.
#[tokio::test]
async fn sandbox_admission_is_atomic_with_the_lease_across_replay() {
    for job in [
        "runs-on: self-hosted\n    steps: [{run: echo ok}]",
        "uses: brokkr/agent@v1\n    with: {prompt: review}",
    ] {
        simulate_sandbox(job).await;
    }
}

async fn simulate_sandbox(job: &str) {
    let rule = serde_json::json!({"selector":{"env":"prod"},"requires":{"/providers":[]}});
    let source = format!("on: push\njobs:\n  task:\n    {job}");
    let mut plan = prepare(&source, &serde_json::json!({"repo":"0/demo"})).await;
    plan.pool = Some("playlet-ci".into());
    let mut world = QueueWorld::default();
    let runner = "sandbox";
    world
        .issue(
            0,
            Operation::Register {
                runner: runner.into(),
                credential: Credential {
                    group: None,
                    pool: plan.pool.clone(),
                    modulus: "n".into(),
                    exponent: "e".into(),
                    labels: vec!["self-hosted".into()],
                },
            },
        )
        .unwrap();
    world
        .issue(
            0,
            Operation::Start {
                run: "run".into(),
                plan: Box::new(plan),
            },
        )
        .unwrap();
    let mut current = None;
    for (number, exception) in [false, true, false].into_iter().enumerate() {
        let mut registry = serde_json::json!({"workers":{"sandbox":{"labels":{"env":"prod"},"sandbox":{"policy":{"version":1},"providers":["forge"]}}},
                "policies":{"production":rule},"exceptions":[]});
        if exception {
            registry["exceptions"] = serde_json::json!([{"worker":"sandbox","policy":"production","reason":"approved for test","expires_at":10,"approved_requirement":rule}]);
        }
        let document =
            serde_json::json!({"revision":number.to_string(),"governance":registry}).to_string();
        world
            .issue(
                0,
                Operation::Workspace(brokkr_engine::workspace::Update::Governance {
                    previous: current.replace(document.clone()),
                    document,
                    author: "admin".into(),
                }),
            )
            .unwrap();
        let org = &world.orgs[0];
        for rows in [&org.rows, &org.replay()] {
            check_sandbox_decisions(rows, exception);
        }
    }
}

fn check_sandbox_decisions(rows: &Rows<State>, exception: bool) {
    let held = HeldRows::of(rows.clone());
    for now in [9_999, 10_000, 10_001] {
        for backend in [brokkr_agent::Backend::Stock, brokkr_agent::Backend::Playlet] {
            let command = Request {
                org: "0".into(),
                request: "poll".into(),
                operation: Operation::Pickup {
                    runner: "sandbox".into(),
                    backend,
                    defaults: None,
                    pool_routes: BTreeMap::new(),
                },
            };
            let mut ctx = Ctx::at(now, command.route(), 0, brando_crypto::sha256);
            let decision = Queue::decide(&state::items(&held), &command, &mut ctx);
            let allowed = backend == brokkr_agent::Backend::Playlet && exception && now < 10_000;
            assert_eq!(
                decision
                    .facts()
                    .iter()
                    .any(|f| matches!(f, Event::Leased { .. })),
                allowed
            );
            if allowed {
                assert!(matches!(decision.reply(), Some(Reply::Assignment(a)) if
                    a.admission.as_ref().is_some_and(|admission| admission.admission().unwrap().disposition("production") == Some(brokkr_agent::policy::Disposition::Excepted))));
            } else if backend == brokkr_agent::Backend::Playlet {
                assert!(matches!(decision.reply(), Some(Reply::PolicyDenied(_))));
            } else {
                assert!(matches!(decision.reply(), Some(Reply::Unregistered)));
            }
        }
    }
}

#[tokio::test]
async fn allowed_matrix_failure_preserves_job_result_and_advances_dependents_after_replay() {
    let source = include_str!("../../../conformance/00090_job_continue_on_error.yaml");
    let plan = prepare(source, &serde_json::json!({"repo":"octo/demo"})).await;
    for (second_succeeds, expected) in [(true, Outcome::Success), (false, Outcome::Failure)] {
        let mut world = QueueWorld::default();
        world
            .issue(
                0,
                Operation::Start {
                    run: "run".into(),
                    plan: Box::new(plan.clone()),
                },
            )
            .unwrap();
        for succeeds in [false, second_succeeds] {
            world.step(&Action::Poll(0, 0)).await.unwrap();
            world.step(&Action::Finish(0, succeeds)).await.unwrap();
            world.step(&Action::Restart).await.unwrap();
        }
        if second_succeeds {
            world.step(&Action::Poll(0, 0)).await.unwrap();
            world.step(&Action::Finish(0, true)).await.unwrap();
        }
        let run = world.orgs[0].run().unwrap();
        assert_eq!(run.jobs[0].result, Some(Outcome::Failure));
        assert_eq!(run.jobs[1].result, Some(expected));
        assert_eq!(
            run.jobs[2].result,
            Some(if second_succeeds {
                Outcome::Success
            } else {
                Outcome::Skipped
            })
        );
        assert_eq!(run.outcome(), Some(expected));
        world.settled().await.unwrap();
    }
}

#[tokio::test]
async fn runner_groups_and_labels_constrain_pickup_after_replay() {
    for (request, with_enterprise, permitted) in [
        ("Builders", false, vec!["org"]),
        ("Builders", true, vec![]),
        ("organization/builders", true, vec!["org"]),
        ("ent/builders", true, vec!["ent"]),
    ] {
        check_runner_group(request, with_enterprise, &permitted).await;
    }
}

async fn check_runner_group(request: &str, with_enterprise: bool, permitted: &[&str]) {
    use brokkr_engine::runner_group::Selector;
    let mut world = QueueWorld::default();
    let source = format!(
        "on: push\njobs:\n  build:\n    runs-on: {{group: '{request}', labels: linux}}\n    steps: [{{run: echo}}]"
    );
    let plan = prepare(&source, &serde_json::json!({"repo":"0/demo"})).await;
    world
        .issue(
            0,
            Operation::Start {
                run: "run".into(),
                plan: Box::new(plan),
            },
        )
        .unwrap();
    for (id, group, os) in [
        ("org", Some("org/builders"), "linux"),
        ("ent", Some("enterprise/builders"), "linux"),
        ("windows", Some("org/builders"), "windows"),
        ("spoof", None, "linux"),
    ] {
        if id == "ent" && !with_enterprise {
            continue;
        }
        world
            .issue(
                0,
                Operation::Register {
                    runner: id.into(),
                    credential: Credential {
                        group: group.map(|g| Selector::parse(g).unwrap().registration()),
                        pool: None,
                        modulus: "n".into(),
                        exponent: "e".into(),
                        labels: vec![os.into(), "org/builders".into()],
                    },
                },
            )
            .unwrap();
    }
    let org = &world.orgs[0];
    for rows in [&org.rows, &org.replay()] {
        let held = HeldRows::of(rows.clone());
        for runner in ["org", "ent", "windows", "spoof"] {
            let cmd = Request {
                org: "0".into(),
                request: "poll".into(),
                operation: Operation::Pickup {
                    runner: runner.into(),
                    backend: brokkr_agent::Backend::Stock,
                    defaults: None,
                    pool_routes: BTreeMap::new(),
                },
            };
            let mut ctx = Ctx::at(1000, cmd.route(), 0, brando_crypto::sha256);
            let decision = Queue::decide(&state::items(&held), &cmd, &mut ctx);
            assert_eq!(
                decision
                    .facts()
                    .iter()
                    .any(|f| matches!(f, Event::Leased { .. })),
                permitted.contains(&runner),
                "{request} {runner}"
            );
        }
    }
}

#[tokio::test]
async fn jobs_and_runs_share_repository_groups_only_after_their_dependencies_open() {
    // The older workflow's deployment arrives last because its prerequisite is running.
    let event = serde_json::json!({"repo":"octo/demo","ref":"refs/heads/release"});
    let source = "on: push\njobs:\n  check: {runs-on: self-hosted, steps: [{run: check}]}\n  deploy:\n    needs: check\n    runs-on: self-hosted\n    concurrency: {group: PROD, cancel-in-progress: true}\n    steps: [{run: publish}]";
    let deploy = prepare(source, &event).await;
    let build = prepare("on: push\nconcurrency: prod\njobs: {build: {runs-on: self-hosted, steps: [{run: compile}]}}", &event).await;
    let mut world = QueueWorld::default();
    for (id, plan) in [("older", deploy), ("newer", build)] {
        world
            .issue(
                0,
                Operation::Start {
                    run: id.into(),
                    plan: Box::new(plan),
                },
            )
            .unwrap();
        world.step(&Action::Restart).await.unwrap();
    }
    for i in 0..2 {
        world.step(&Action::Poll(0, i)).await.unwrap();
    }
    let older = world.orgs[0].named_run("older").unwrap();
    let newer = world.orgs[0].named_run("newer").unwrap();
    assert!(older.jobs[0].lease.is_some() && older.jobs[1].lease.is_none());
    assert!(newer.jobs[0].lease.is_some());
    world
        .issue(
            0,
            Operation::Finish {
                job: JobId {
                    run: "older".into(),
                    index: 0,
                },
                result: Outcome::Success,
                outputs: BTreeMap::new(),
            },
        )
        .unwrap();
    world.step(&Action::Restart).await.unwrap();
    assert_eq!(
        world.orgs[0].named_run("newer").unwrap().outcome(),
        Some(Outcome::Cancelled)
    );
    assert_eq!(
        world.orgs[0].named_run("older").unwrap().jobs[1].result,
        None
    );
    let owner = older.jobs[0]
        .lease
        .as_ref()
        .unwrap()
        .runner
        .parse()
        .unwrap();
    world.step(&Action::Poll(0, owner)).await.unwrap();
    assert!(
        world.orgs[0].named_run("older").unwrap().jobs[1]
            .lease
            .is_none()
    );
    // Delivery of the stop message is insufficient to release the group.
    let draining = JobId {
        run: "newer".into(),
        index: 0,
    };
    world
        .issue(
            0,
            Operation::AckStop {
                runner: newer.jobs[0].lease.as_ref().unwrap().runner.clone(),
                job: draining.clone(),
            },
        )
        .unwrap();
    world.step(&Action::Poll(0, owner)).await.unwrap();
    assert!(
        world.orgs[0].named_run("older").unwrap().jobs[1]
            .lease
            .is_none()
    );
    world
        .issue(
            0,
            Operation::Finish {
                job: draining,
                result: Outcome::Success,
                outputs: BTreeMap::new(),
            },
        )
        .unwrap();
    world.step(&Action::Restart).await.unwrap();
    world.step(&Action::Poll(0, owner)).await.unwrap();
    assert!(
        world.orgs[0].named_run("older").unwrap().jobs[1]
            .lease
            .is_some()
    );
}

#[tokio::test]
async fn replacing_a_job_preserves_its_siblings_and_drives_failure_edges_on_replay() {
    let event = serde_json::json!({"repo":"octo/demo"});
    let member = "runs-on: self-hosted, concurrency: {group: deploy, cancel-in-progress: true}, steps: [{run: deploy}]";
    let source = format!(
        "on: push\njobs:\n  a: {{{member}}}\n  b: {{runs-on: self-hosted, steps: [{{run: other}}]}}\n  c: {{needs: a, runs-on: self-hosted, steps: [{{run: after}}]}}"
    );
    let first = prepare(&source, &event).await;
    let second = prepare(&format!("on: push\njobs: {{x: {{{member}}}}}"), &event).await;
    let mut world = QueueWorld::default();
    world
        .issue(
            0,
            Operation::Start {
                run: "prior".into(),
                plan: Box::new(first),
            },
        )
        .unwrap();
    world.step(&Action::Poll(0, 0)).await.unwrap();
    world
        .issue(
            0,
            Operation::Start {
                run: "replacement".into(),
                plan: Box::new(second),
            },
        )
        .unwrap();
    world.step(&Action::Restart).await.unwrap();
    assert_eq!(
        world.orgs[0].named_run("prior").unwrap().jobs[0]
            .lease
            .as_ref()
            .unwrap()
            .delivery,
        Delivery::Stopping
    );
    world
        .issue(
            0,
            Operation::Finish {
                job: JobId {
                    run: "prior".into(),
                    index: 0,
                },
                result: Outcome::Success,
                outputs: BTreeMap::from([("late".into(), "discard".into())]),
            },
        )
        .unwrap();
    world.step(&Action::Restart).await.unwrap();
    let old = world.orgs[0].named_run("prior").unwrap();
    assert!(!old.cancelled);
    assert!(old.jobs[0].outputs.is_empty());
    assert_eq!(
        old.jobs.iter().map(|job| job.result).collect::<Vec<_>>(),
        [Some(Outcome::Cancelled), None, Some(Outcome::Skipped)]
    );
    assert!(world.orgs[0].log.iter().any(
        |event| matches!(event,Event::StopQueued {job, ..} if job.run == "prior" && job.index == 0)
    ));
}

#[tokio::test]
async fn a_bad_evaluated_job_limit_never_gets_a_lease_and_an_independent_job_survives_replay() {
    let source = include_str!("../../../conformance/00096_job_settings_failure.yaml");
    let plan = prepare(source, &serde_json::json!({"repo":"0/demo"})).await;
    let mut world = QueueWorld::default();
    world
        .issue(
            0,
            Operation::Start {
                run: "run".into(),
                plan: Box::new(plan),
            },
        )
        .unwrap();
    world.step(&Action::Restart).await.unwrap();
    let run = world.orgs[0].run().unwrap();
    assert_eq!(run.jobs[1].result, Some(Outcome::Failure));
    assert!(run.jobs[1].lease.is_none());
    world.step(&Action::Poll(0, 0)).await.unwrap();
    world.step(&Action::Finish(0, true)).await.unwrap();
    world.step(&Action::Restart).await.unwrap();
    let run = world.orgs[0].run().unwrap();
    assert_eq!(run.jobs[0].result, Some(Outcome::Success));
    assert_eq!(run.outcome(), Some(Outcome::Failure));
    world.settled().await.unwrap();
}

#[tokio::test]
async fn environment_review_waits_for_dependencies_and_survives_replay_and_duplicate_approval() {
    use brokkr_engine::queue::EnvironmentReview;

    let mut plan = prepare(
        "jobs: {build: {runs-on: self-hosted, steps: [{run: build}]}, release: {needs: build, environment: prod, runs-on: self-hosted, steps: [{run: release}]}}",
        &serde_json::json!({"repo":"0/demo"}),
    ).await;
    plan.jobs[1].environment.as_mut().unwrap().review = EnvironmentReview::Pending;
    let mut world = QueueWorld::default();
    world
        .issue(
            0,
            Operation::Start {
                run: "run".into(),
                plan: Box::new(plan),
            },
        )
        .unwrap();
    let approval = || Operation::ApproveEnvironment {
        job: job(1),
        reviewer: "owner".into(),
    };
    world.issue(0, approval()).unwrap();
    assert!(!world.orgs[0].run().unwrap().awaiting_environment_review(1));
    world.step(&Action::Poll(0, 0)).await.unwrap();
    world.step(&Action::Finish(0, true)).await.unwrap();
    for _ in 0..2 {
        world.step(&Action::Restart).await.unwrap();
        world.step(&Action::Poll(0, 1)).await.unwrap();
        let run = world.orgs[0].run().unwrap();
        assert!(run.awaiting_environment_review(1));
        assert!(run.jobs[1].lease.is_none());
        let rows = HeldRows::of(world.orgs[0].rows.clone());
        assert!(state::items(&rows).get(State::DELIVERY, &job(1)).is_none());
    }
    for _ in 0..2 {
        world.issue(0, approval()).unwrap();
        world.step(&Action::Restart).await.unwrap();
    }
    assert_eq!(
        world.orgs[0]
            .log
            .iter()
            .filter(|e| matches!(e, Event::EnvironmentApproved { .. }))
            .count(),
        1
    );
    world.step(&Action::Poll(0, 1)).await.unwrap();
    assert!(world.orgs[0].run().unwrap().jobs[1].lease.is_some());
    world.step(&Action::Finish(0, true)).await.unwrap();
    world.step(&Action::Restart).await.unwrap();
    assert_eq!(
        world.orgs[0].run().unwrap().outcome(),
        Some(Outcome::Success)
    );
    world.settled().await.unwrap();
}
