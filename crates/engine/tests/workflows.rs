use brokkr_engine::workflow::Workflow;

#[test]
fn every_legacy_workflow_plans_without_a_runner() {
    for path in std::fs::read_dir("../../conformance").unwrap() {
        let path = path.unwrap().path();
        let yaml = std::fs::read_to_string(&path).unwrap();
        let plan = Workflow::parse(&yaml).and_then(|wf| wf.plan());
        let jobs = plan.unwrap();
        let process = Process::compile(&jobs).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
        let restored = niro::compile(niro::Xml::new(&process.xml)).unwrap();
        assert_eq!(process.definition, restored, "{}", path.display());
    }
}

#[test]
fn a_dependency_waits_for_every_matrix_sibling() {
    let wf = Workflow::parse("jobs:\n  build:\n    runs-on: local\n    strategy: {matrix: {os: [linux, mac]}}\n    steps: [{run: echo}]\n  publish:\n    runs-on: local\n    needs: build\n    steps: [{run: echo}]").unwrap();
    let jobs = wf.plan().unwrap();
    assert_eq!(jobs.len(), 3);
    assert_eq!(jobs[2].needs, [0, 1]);
}

fn fork_join() -> (brokkr_engine::process::Process, usize) {
    let jobs=Workflow::parse("jobs:\n  build:\n    runs-on: local\n    strategy: {matrix: {os: [linux, mac]}}\n    steps: [{run: build}]\n  release:\n    needs: build\n    runs-on: local\n    steps: [{run: release}]").unwrap().plan().unwrap();
    (
        brokkr_engine::process::Process::compile(&jobs).unwrap(),
        jobs.len(),
    )
}

#[test]
fn a_failed_matrix_branch_skips_release_even_after_replay() {
    use brokkr_engine::runtime::*;
    use niro::engine::InstanceState;
    let (process, n) = fork_join();
    let mut run = Simulation::new(&process);
    run.apply(start(n).unwrap(), 0).unwrap();
    assert!(run.open(0).unwrap() && run.open(1).unwrap());
    run.apply(complete(1, false).unwrap(), 10).unwrap();
    run.restore();
    assert!(!run.open(2).unwrap());
    run.apply(complete(0, true).unwrap(), 20).unwrap();
    assert!(!run.open(2).unwrap());
    assert!(matches!(run.state(), InstanceState::Completed { .. }));
    assert!(run.apply(complete(0, true).unwrap(), 30).is_err());
}

#[test]
fn a_matrix_join_opens_release_once_and_cancellation_withdraws_it() {
    use brokkr_engine::runtime::*;
    let (process, n) = fork_join();
    let mut run = Simulation::new(&process);
    run.apply(start(n).unwrap(), 0).unwrap();
    run.apply(complete(0, true).unwrap(), 1).unwrap();
    assert!(!run.open(2).unwrap());
    run.apply(complete(1, true).unwrap(), 2).unwrap();
    assert!(run.open(2).unwrap());
    run.apply(niro::engine::Input::Cancel, 3).unwrap();
    run.restore();
    assert!(!run.open(2).unwrap());
}

#[test]
fn changing_only_the_script_changes_the_deployment_digest() {
    let digest = |cmd| {
        let jobs = Workflow::parse(&format!(
            "jobs: {{build: {{runs-on: local, steps: [{{run: {cmd}}}]}}}}"
        ))
        .unwrap()
        .plan()
        .unwrap();
        brokkr_engine::process::Process::compile(&jobs)
            .unwrap()
            .definition
            .digest()
    };
    assert_ne!(digest("build"), digest("release"));
}

use anyhow::{Context, Result};
use brokkr_engine::{process::Process, runtime::activity};
use niro::{
    engine::{Input, InstanceState},
    instance::{Change, Rounds, Tokens, decide},
    model::time::Instant,
};
struct Simulation<'a> {
    process: &'a Process,
    changes: Vec<Change>,
    tokens: Tokens,
}
impl<'a> Simulation<'a> {
    fn new(process: &'a Process) -> Self {
        Self {
            process,
            changes: vec![],
            tokens: Tokens::new(),
        }
    }

    fn apply(&mut self, input: Input, millis: i64) -> Result<()> {
        let at = Instant::from_unix_millis(millis).context("invalid simulation time")?;
        let changes = decide(
            &self.process.definition,
            &self.tokens,
            &input,
            at,
            Rounds::default(),
        )
        .map_err(|e| anyhow::anyhow!("{e:?}"))?;
        for change in &changes {
            self.tokens.fold(change);
        }
        self.changes.extend(changes);
        Ok(())
    }

    fn restore(&mut self) {
        self.tokens = Tokens::replayed(&self.changes);
    }
    fn open(&self, job: usize) -> Result<bool> {
        Ok(self.tokens.task_open(&activity(job)?))
    }
    fn state(&self) -> InstanceState {
        self.tokens.state()
    }
}

#[test]
fn exported_bpmn_names_the_jobs_and_escapes_their_display_names() {
    let workflow = Workflow::parse(
        "jobs: {build: {name: 'Build & verify', runs-on: local, steps: [{run: echo}]}}",
    )
    .unwrap();
    let process = Process::compile(&workflow.plan().unwrap()).unwrap();
    assert!(process.xml.contains(r#"name="Build &amp; verify""#));
}

#[test]
fn dependency_workflow_matches_its_bpmn_fixture() {
    let expected = niro::compile(niro::Xml::new(include_str!("fixtures/needs.bpmn"))).unwrap();
    let jobs = Workflow::parse(include_str!("../../../conformance/00020_needs.yaml"))
        .unwrap()
        .plan()
        .unwrap();
    let current = Process::compile(&jobs).unwrap();
    assert_eq!(expected, current.definition);
}

#[test]
fn named_tasks_compose_without_inheriting_workflow_privileges() {
    let yaml = r#"
env: {PRIVATE: internal}
permissions: write-all
jobs:
  prepare:
    runs-on: local
    steps: [{run: build}]
  report:
    needs: prepare
    task:
      service: ledger
      input: {quarter: 4}
      context: {job: prepare, output: artifact}
  deliver:
    needs: report
    task: {service: notify, input: null, context: {job: report, output: result}}
"#;
    let jobs = Workflow::parse(yaml).unwrap().plan().unwrap();
    let build = &jobs.iter().find(|j| j.key == "prepare").unwrap();
    assert!(build.id_token());
    assert_eq!(build.step_plan().unwrap().env["PRIVATE"], "internal");
    for job in jobs.iter().filter(|j| j.task().is_some()) {
        assert!(!job.id_token());
        let saved = serde_json::to_value(job).unwrap();
        assert!(
            saved.get("env").is_none()
                && saved.get("steps").is_none()
                && saved.get("id_token").is_none()
        );
        let restored: brokkr_engine::workflow::JobSpec = serde_json::from_value(saved).unwrap();
        assert_eq!(
            restored.task().unwrap().service,
            job.task().unwrap().service
        );
    }
    let process = Process::compile(&jobs).unwrap();
    assert_eq!(
        niro::compile(niro::Xml::new(&process.xml)).unwrap(),
        process.definition
    );
    for extra in [
        "steps: []",
        "permissions: write-all",
        "runs-on: local",
        "program: /bin/sh",
    ] {
        assert!(
            Workflow::parse(&format!(
                "jobs:\n  test:\n    task: {{service: audit, input: null}}\n    {extra}"
            ))
            .is_err()
        );
    }
}
