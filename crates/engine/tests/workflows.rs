use brokkr_engine::workflow::Workflow;

#[test]
fn step_operation_survives_storage_and_rejects_mixed_fields() {
    use brokkr_engine::workflow::Step;
    use serde_json::json;

    for (value, title) in [
        (
            json!({"run":"echo first\necho second", "shell":"bash"}),
            "Run echo first",
        ),
        (
            json!({"uses":"actions/checkout@v4", "with":{"path":"repo"}}),
            "actions/checkout@v4",
        ),
        (json!({"name":"Greeting", "run":"echo hello"}), "Greeting"),
        (json!({"background": true, "run":"serve"}), "Run serve"),
        (json!({"wait":"producer"}), "Wait"),
        (json!({"wait":["first", "second"]}), "Wait"),
        (json!({"wait-all":null}), "Wait for all"),
        (json!({"wait-all":true}), "Wait for all"),
        (json!({"cancel":"server"}), "Cancel"),
    ] {
        let step: Step = serde_json::from_value(value).unwrap();
        let stored = serde_json::to_vec(&step).unwrap();
        let replay: Step = serde_json::from_slice(&stored).unwrap();
        assert_eq!(replay.display_name(), title);
        assert_eq!(serde_json::to_vec(&replay).unwrap(), stored);
    }
    for value in [
        json!({"name":"No operation"}),
        json!({"run":"echo hello","uses":"actions/checkout@v4"}),
        json!({"uses":"actions/checkout@v4","shell":"bash"}),
        json!({"run":"echo hello","with":{"path":"repo"}}),
        json!({"run":"echo hello","unknown-field":true}),
        json!({"wait":"server","cancel":"server"}),
        json!({"wait-all":null,"run":"echo hello"}),
        json!({"cancel":"server","background":true}),
        json!({"wait-all":false}),
    ] {
        assert!(
            serde_json::from_value::<Step>(value.clone()).is_err(),
            "{value}"
        );
    }
}

#[test]
fn background_controls_can_only_name_preceding_steps() {
    let source = |control: &str| {
        format!(
            "on: push\njobs:\n  test:\n    runs-on: local\n    steps:\n      - {{id: producer, run: build, background: true}}\n      - {control}\n      - {{id: later, run: finish}}"
        )
    };
    for valid in ["{wait: producer}", "{cancel: producer}", "{wait-all: null}"] {
        Workflow::parse(&source(valid)).unwrap().plan().unwrap();
    }
    for invalid in [
        "{wait: [producer, missing]}",
        "{cancel: later}",
        "{wait: producer, if: 'true'}",
        "{wait-all: null, timeout-minutes: 1}",
        "{cancel: producer, env: {A: value}}",
    ] {
        assert!(
            Workflow::parse(&source(invalid))
                .and_then(|w| w.plan())
                .is_err(),
            "{invalid}"
        );
    }
}

struct FixtureRepo;
impl brokkr_engine::calls::Resolver for FixtureRepo {
    async fn read(
        &self,
        location: &brokkr_engine::calls::Location,
    ) -> anyhow::Result<(String, String)> {
        anyhow::ensure!(
            location.repository == "octo/checkout-demo",
            "unknown fixture repo"
        );
        let path = std::path::Path::new("../../harness/fixtures/checkout-demo/.github/workflows")
            .join(&location.file);
        let source = std::fs::read_to_string(path)?;
        Ok((brando_crypto::sha256_hex(source.as_bytes()), source))
    }
}
#[tokio::test]
async fn every_runtime_fixture_is_admitted() {
    use brokkr_engine::{artifacts::Chunk, workflow::JobSpec};
    use std::collections::BTreeMap;

    let inventory: serde_json::Value =
        serde_json::from_str(include_str!("../../../harness/expected.json")).unwrap();
    for path in std::fs::read_dir("../../conformance").unwrap() {
        let path = path.unwrap().path();
        let name = path.file_stem().unwrap().to_str().unwrap();
        let yaml = std::fs::read_to_string(&path).unwrap();
        let case = &inventory[name];
        let mut event = case["event"].clone();
        if case["needs_git_repo"] == true {
            // The live harness supplies the commit of its seeded checkout at dispatch.
            event["sha"] = "1".repeat(40).into();
        }
        let plan = brokkr_engine::calls::compile(&yaml, &event, &FixtureRepo)
            .await
            .unwrap_or_else(|error| panic!("{name}: {error:#}"));
        let mut blobs = BTreeMap::new();
        let prepared = plan
            .prepare(|bytes| {
                let sha = brando_crypto::sha256_hex(&bytes);
                let chunk = Chunk {
                    sha: sha.clone(),
                    bytes: bytes.len() as u64,
                };
                blobs.insert(sha, bytes);
                std::future::ready(Ok(chunk))
            })
            .await
            .unwrap();
        let jobs: Vec<JobSpec> = prepared
            .jobs
            .iter()
            .map(|job| serde_json::from_slice(&blobs[&job.header.source.spec.sha]).unwrap())
            .collect();
        let restored = niro::compile(niro::Xml::new(&prepared.xml)).unwrap();
        assert_eq!(
            Process::compile(&jobs).unwrap().definition,
            restored,
            "{name}"
        );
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
fn named_success_waits_for_all_predecessors_and_selects_matrix_results_after_replay() {
    use brokkr_engine::runtime::{complete, start};
    let yaml = r#"
jobs:
  build:
    runs-on: linux
    strategy: {matrix: {edition: [one, two]}}
    steps: [{run: build}]
  lint:
    runs-on: linux
    steps: [{run: lint}]
  release:
    needs: [build, lint]
    if: success('build')
    runs-on: linux
    steps: [{run: release}]
"#;
    let jobs = Workflow::parse(yaml).unwrap().plan().unwrap();
    let process = Process::compile(&jobs).unwrap();
    for (second_build, lint, expected) in [(true, false, true), (false, true, false)] {
        let mut execution = Simulation::new(&process);
        execution.apply(start(jobs.len()).unwrap(), 0).unwrap();
        execution.apply(complete(0, true).unwrap(), 1).unwrap();
        execution
            .apply(complete(1, second_build).unwrap(), 2)
            .unwrap();
        execution.restore();
        assert!(!execution.open(3).unwrap());
        execution.apply(complete(2, lint).unwrap(), 3).unwrap();
        assert_eq!(execution.open(3).unwrap(), expected);
    }
}

#[tokio::test]
async fn a_skipped_reusable_call_also_skips_its_always_jobs_after_replay() {
    use brokkr_engine::calls::{Location, Resolver, compile};
    use brokkr_engine::runtime::{complete, start};
    struct Child;
    impl Resolver for Child {
        async fn read(&self, _: &Location) -> Result<(String, String)> {
            Ok((
                "a".repeat(40),
                r#"
on: workflow_call
jobs:
  work:
    runs-on: linux
    steps: [{run: work}]
  report:
    needs: work
    if: always()
    runs-on: linux
    steps: [{run: report}]
"#
                .into(),
            ))
        }
    }
    let yaml = r#"
on: push
jobs:
  build:
    runs-on: linux
    steps: [{run: build}]
  lint:
    runs-on: linux
    steps: [{run: lint}]
  release:
    needs: [build, lint]
    if: success('build')
    uses: example/tools/.github/workflows/child.yml@main
"#;
    let event = serde_json::json!({"repo":"example/app","name":"push","sha":"a".repeat(40)});
    let compiled = compile(yaml, &event, &Child).await.unwrap();
    let xml = compiled.process_xml().to_owned();
    let process = Process {
        definition: niro::compile(niro::Xml::new(&xml)).unwrap(),
        xml,
    };
    for build in [false, true] {
        let mut execution = Simulation::new(&process);
        execution.apply(start(4).unwrap(), 0).unwrap();
        execution.apply(complete(0, build).unwrap(), 1).unwrap();
        execution.restore();
        assert!(!execution.open(2).unwrap());
        execution.apply(complete(1, false).unwrap(), 2).unwrap();
        assert_eq!(execution.open(2).unwrap(), build);
        if build {
            execution.apply(complete(2, false).unwrap(), 3).unwrap();
            assert!(execution.open(3).unwrap());
        } else {
            assert!(matches!(execution.state(), InstanceState::Completed { .. }));
            assert!(!execution.open(3).unwrap());
        }
    }
}

#[test]
fn inverted_success_uses_the_completed_join_after_replay() {
    use brokkr_engine::runtime::{complete, start};
    let yaml = r#"
jobs:
  build:
    runs-on: linux
    strategy: {matrix: {edition: [one, two]}}
    steps: [{run: build}]
  report:
    needs: build
    if: ${{ !fromJSON(toJSON(success())) }}
    runs-on: linux
    steps: [{run: report}]
"#;
    let jobs = Workflow::parse(yaml).unwrap().plan().unwrap();
    let process = Process::compile(&jobs).unwrap();
    for (first, second) in [(false, true), (true, false), (true, true)] {
        let mut execution = Simulation::new(&process);
        execution.apply(start(3).unwrap(), 0).unwrap();
        execution.apply(complete(0, first).unwrap(), 1).unwrap();
        execution.restore();
        assert!(!execution.open(2).unwrap());
        execution.apply(complete(1, second).unwrap(), 2).unwrap();
        assert_eq!(execution.open(2).unwrap(), !(first && second));
    }
}

#[test]
fn always_job_waits_for_failed_and_skipped_dependencies() {
    use brokkr_engine::runtime::{complete, start};
    let jobs = Workflow::parse(include_str!(
        "../../../conformance/00080_job_condition.yaml"
    ))
    .unwrap()
    .plan()
    .unwrap();
    let process = Process::compile(&jobs).unwrap();
    let mut execution = Simulation::new(&process);
    execution.apply(start(jobs.len()).unwrap(), 0).unwrap();
    assert!(execution.open(0).unwrap());
    assert!(!execution.open(2).unwrap());
    execution.apply(complete(0, false).unwrap(), 1).unwrap();
    execution.restore();
    assert!(!execution.open(1).unwrap());
    assert!(execution.open(2).unwrap());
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
fn bpmn_and_typed_jobs_compile_to_the_same_definition() {
    let reference = niro::compile(niro::Xml::new(include_str!("fixtures/needs.bpmn"))).unwrap();
    let jobs = Workflow::parse(include_str!("../../../conformance/00020_needs.yaml"))
        .unwrap()
        .plan()
        .unwrap();
    let current = Process::compile(&jobs).unwrap();
    assert_eq!(reference, current.definition);
}

#[tokio::test]
async fn dispatch_inputs_gate_the_job_after_replay() {
    let workflow = include_str!("../../../conformance/00083_workflow_dispatch_inputs.yaml");
    for (enabled, count, expected) in [
        ("false", "7", true),
        ("true", "7", false),
        ("false", "8", false),
    ] {
        let event = serde_json::json!({
            "repo": "octo/demo", "name": "workflow_dispatch", "inputs": {"enabled": enabled, "count": count}
        });
        let compiled = brokkr_engine::calls::compile(workflow, &event, &FixtureRepo)
            .await
            .unwrap();
        let xml = compiled.process_xml();
        let process = Process {
            definition: niro::compile(niro::Xml::new(xml)).unwrap(),
            xml: xml.into(),
        };
        let mut execution = Simulation::new(&process);
        execution
            .apply(brokkr_engine::runtime::start(1).unwrap(), 0)
            .unwrap();
        execution.restore();
        assert_eq!(execution.open(0).unwrap(), expected);
    }
}

#[test]
fn runner_label_expressions_preserve_the_entire_selection() {
    let plan = |selection: &str| {
        let yaml = format!("jobs:\n  build:\n    runs-on: {selection}\n    steps: [{{run: echo}}]");
        Workflow::parse(&yaml)?.plan()
    };
    let jobs = plan(r#"${{ fromJSON('["self-hosted","linux"]') }}"#).unwrap();
    assert_eq!(jobs[0].labels, ["self-hosted", "linux"]);
    for selection in [
        "[]",
        "${{ fromJSON('[]') }}",
        "${{ fromJSON('[true]') }}",
        "${{ fromJSON('null') }}",
        "['']",
        "{group: ci, labels: []}",
    ] {
        assert!(plan(selection).is_err(), "{selection}");
    }
}

#[test]
fn numeric_overflow_inherits_the_enclosing_deadline() {
    let jobs = Workflow::parse(include_str!(
        "../../../conformance/00097_numeric_timeouts.yaml"
    ))
    .unwrap()
    .plan()
    .unwrap();
    assert_eq!(jobs.len(), 8);
    for job in &jobs {
        let expected_job_seconds = if job.key == "integer-regular" {
            600
        } else {
            21600
        };
        assert_eq!(
            job.timing.limits().unwrap().timeout_seconds.get(),
            expected_job_seconds,
            "{}",
            job.key
        );
        let expected_step_minutes = (job.key == "integer-verbose-serialzation").then_some(100);
        assert_eq!(
            job.steps[0].timeout_minutes.map(|n| n.get()),
            expected_step_minutes,
            "{}",
            job.key
        );
    }
    for invalid in ["0", "-2", "2.5", "true", "30000000000", "bad"] {
        let source = format!(
            "jobs: {{job: {{runs-on: linux, steps: [{{run: ok, timeout-minutes: {invalid}}}]}}}}"
        );
        assert!(Workflow::parse(&source).is_err(), "{invalid}");
    }
}

#[test]
fn matrix_job_deadlines_are_resolved_and_validated_per_job() {
    let source = r#"
jobs:
  build:
    runs-on: linux
    strategy:
      matrix:
        minutes: [1, 2.5]
    timeout-minutes: ${{ matrix.minutes }}
    cancel-timeout-minutes: ${{ matrix.minutes }}
    steps: [{run: build}]
"#;
    let jobs = Workflow::parse(source).unwrap().plan().unwrap();
    assert_eq!(
        jobs.iter()
            .map(|j| j.timing.limits().unwrap().timeout_seconds.get())
            .collect::<Vec<_>>(),
        [60, 150]
    );
    assert_eq!(
        jobs.iter()
            .map(|j| j
                .timing
                .limits()
                .unwrap()
                .cancel_grace_seconds
                .unwrap()
                .get())
            .collect::<Vec<_>>(),
        [60, 150]
    );
    let invalid_literal = source
        .replace("minutes: [1, 2.5]", "minutes: [bad]")
        .replace(
            "cancel-timeout-minutes: ${{ matrix.minutes }}",
            "cancel-timeout-minutes: -1",
        );
    assert!(Workflow::parse(&invalid_literal).unwrap().plan().is_err());
    for invalid in ["0", "-3", "43201", "bad"] {
        let yaml = source.replace("2.5", invalid);
        let jobs = Workflow::parse(&yaml).unwrap().plan().unwrap();
        assert!(jobs[0].timing.limits().is_ok());
        assert!(jobs[1].timing.limits().is_err());
        let literal = source.replace("${{ matrix.minutes }}", invalid);
        assert!(Workflow::parse(&literal).unwrap().plan().is_err());
    }
}

#[tokio::test]
async fn a_matching_repository_guard_still_requires_a_successful_dependency() {
    use brokkr_engine::runtime::{complete, start};
    let workflow = r#"
jobs:
  build:
    runs-on: local
    steps: [{run: build}]
  publish:
    if: CONDITION
    needs: build
    runs-on: local
    steps: [{run: publish}]
"#;
    for (guard, repo, build_passed, should_publish) in [
        ("github.repository == 'octo/app'", "octo/app", true, true),
        ("github.repository == 'octo/app'", "octo/app", false, false),
        ("github.repository == 'octo/app'", "octo/fork", true, false),
        (
            "always() && github.repository == 'octo/app'",
            "octo/app",
            false,
            true,
        ),
        (
            "always() && github.repository == 'octo/app'",
            "octo/fork",
            true,
            false,
        ),
        ("fromJSON(toJSON(always()))", "octo/app", false, true),
        ("'always()' == 'always()'", "octo/app", false, false),
        ("fromJSON(toJSON(true))", "octo/app", false, false),
        ("release ${{ false }}", "octo/app", true, true),
        ("release ${{ false }}", "octo/app", false, false),
        ("${{ false }}", "octo/app", true, false),
    ] {
        let compiled = brokkr_engine::calls::compile(
            &workflow.replace("CONDITION", &serde_json::to_string(guard).unwrap()),
            &serde_json::json!({"repo":repo,"name":"push"}),
            &FixtureRepo,
        )
        .await
        .unwrap();
        let definition = niro::compile(niro::Xml::new(compiled.process_xml())).unwrap();
        let process = Process {
            definition,
            xml: compiled.process_xml().to_owned(),
        };
        let mut execution = Simulation::new(&process);
        execution.apply(start(2).unwrap(), 0).unwrap();
        execution
            .apply(complete(0, build_passed).unwrap(), 1)
            .unwrap();
        execution.restore();
        assert_eq!(execution.open(1).unwrap(), should_publish);
    }
}
