//! Drive the checked-in BPMN with Niro's reducer and registered worker. Only the
//! OpenShell binary is simulated, so argv, stdin, cleanup and reports cross real pipes.
#![cfg(unix)]
use hacksman::SEARCH_BPMN;
use niro::{
    engine::{Input, InstanceId, InstanceState, Job, JobOutcome, TaskId, Workers},
    instance::{Change, Rounds, Tokens, decide},
    model::{
        text::{Activity, ElementId, JobType, VariableName},
        time::Instant,
        value::Value,
    },
};
use playlet::{Binding, Playlet, Report};
use serde_json::json;
use std::{fs, num::NonZeroU32, os::unix::fs::PermissionsExt, path::Path, time::Duration};
use tempfile::TempDir;

fn worker(dir: &Path, exec: &str, delete: &str, seconds: u32) -> Playlet {
    let cli = dir.join("openshell");
    let script = format!(
        r#"#!/bin/sh
set -eu
cd "$(dirname "$0")"
echo "$2" >> calls
case "$2" in
    create) test "$1" = sandbox && test -f "$6" ;;
    exec) printf '%s\n' "$@" > argv
          cat > input
          {exec} ;;
    delete) {delete} ;;
    *) exit 1 ;;
esac
"#
    );
    fs::write(&cli, script).unwrap();
    fs::set_permissions(&cli, fs::Permissions::from_mode(0o700)).unwrap();
    let governance = serde_json::from_value(json!({
        "workers":{"demo":{"labels":{},"sandbox":{
            "source":{"template":"demo"}, "policy":{"version":1},
            "tasks":{"knowledge-search":{"program":"/opt/investigate","args":["literal arg"],"output":"report"}}
        }}}, "policies":{}, "exceptions":[]
    })).unwrap();
    Playlet::new(
        governance,
        "demo".into(),
        NonZeroU32::new(seconds).unwrap(),
        cli,
    )
    .unwrap()
}

fn task() -> (Job, Activity, Binding) {
    let node = ElementId::new("search").unwrap();
    let binding = Binding::new(&node).unwrap();
    let instance = InstanceId::new("test-instance").unwrap();
    let activity = Activity::first(node);
    let job = Job {
        task: TaskId::opening(&instance, &activity, 0),
        instance,
        job: JobType::new("knowledge-search").unwrap(),
        attempt: 0,
        variables: binding
            .input(&json!({"prompt":"$(untrusted)", "evidence":{}}))
            .with(
                VariableName::new("unrelated").unwrap(),
                Value::Text("private".into()),
            ),
    };
    (job, activity, binding)
}

fn apply(def: &niro::Definition, tokens: &mut Tokens, input: Input, journal: &mut Vec<Change>) {
    let changes = decide(
        def,
        tokens,
        &input,
        Instant::from_unix_millis(0).unwrap(),
        Rounds::default(),
    )
    .unwrap();
    for change in &changes {
        tokens.fold(change);
    }
    journal.extend(changes);
}

#[tokio::test]
async fn reports_and_partial_findings_survive_bpmn_completion_and_replay() {
    let def = niro::compile(niro::Xml::new(SEARCH_BPMN)).unwrap();
    for failed in [false, true] {
        let dir = TempDir::new().unwrap();
        let (job, activity, binding) = task();
        let report = if failed {
            json!({"status":"failure","message":"backend offline","outputs":{"draft":"partial"}})
        } else {
            json!({"status":"success","outputs":{"result":"answer"}})
        };
        let w = worker(dir.path(), &format!("echo '{report}'"), "exit 0", 10);
        let workers = Workers::new().with(job.job.clone(), w).unwrap();
        let mut tokens = Tokens::new();
        let mut history = Vec::new();
        apply(
            &def,
            &mut tokens,
            Input::Start {
                variables: job.variables.clone(),
            },
            &mut history,
        );
        assert!(tokens.task_open(&activity));
        let niro::WaitKind::Job(kind) = def.waits()[0].kind else {
            panic!("expected service task")
        };
        let JobOutcome::Completed { variables } = workers.worker(kind).unwrap().work(&job).await
        else {
            panic!("guest report lost")
        };
        apply(
            &def,
            &mut tokens,
            Input::Complete {
                task: activity,
                variables,
            },
            &mut history,
        );
        let replay = Tokens::replayed(&history);
        assert_eq!(tokens.state(), replay.state());
        match (
            failed,
            replay.state(),
            binding.report(replay.variables()).unwrap().unwrap(),
        ) {
            (false, InstanceState::Completed { .. }, Report::Success { outputs }) => {
                assert_eq!(outputs["result"], "answer")
            }
            (true, InstanceState::Failed { code, .. }, Report::Failure { outputs, .. }) => {
                assert_eq!(outputs["draft"], "partial");
                assert_eq!(code.as_str(), "search_failed");
            }
            result => panic!("unexpected result {result:?}"),
        }
        let input: serde_json::Value =
            serde_json::from_slice(&fs::read(dir.path().join("input")).unwrap()).unwrap();
        assert_eq!(
            input,
            json!({"task_id":job.task.as_str(),"input":{"prompt":"$(untrusted)","evidence":{}}})
        );
        let argv = fs::read_to_string(dir.path().join("argv")).unwrap();
        assert!(argv.ends_with("--\n/opt/investigate\nliteral arg\n"));
        assert_eq!(
            fs::read_to_string(dir.path().join("calls")).unwrap(),
            "create\nexec\ndelete\n"
        );
    }
}

#[tokio::test]
async fn admission_faults_and_cleanup_have_distinct_outcomes() {
    use niro::engine::Worker;
    for (exec, delete, expected) in [
        ("printf junk", "exit 0", "playlet_invalid_output"),
        ("exit 1", "exit 0", "playlet_execution"),
        ("printf junk", "exit 1", "uncertain"),
        ("exec sleep 30", "exit 0", "uncertain"),
    ] {
        let dir = TempDir::new().unwrap();
        let w = worker(dir.path(), exec, delete, 1);
        let (mut job, _, _) = task();
        let allowed = job.job.clone();
        job.job = JobType::new("unapproved").unwrap();
        assert_eq!(w.work(&job).await, JobOutcome::Refused);
        assert!(!dir.path().join("calls").exists());
        job.job = allowed;
        match w.work(&job).await {
            JobOutcome::Failed { code } => assert_eq!(expected, code.as_str()),
            JobOutcome::Uncertain => assert_eq!(expected, "uncertain"),
            other => panic!("{other:?}"),
        }
        assert_eq!(
            fs::read_to_string(dir.path().join("calls")).unwrap(),
            "create\nexec\ndelete\n"
        );
    }
}

#[tokio::test]
async fn dropping_an_inflight_call_deletes_the_sandbox() {
    use niro::engine::Worker;
    let dir = TempDir::new().unwrap();
    let w = worker(dir.path(), "exec sleep 30", "exit 0", 60);
    let (job, _, _) = task();
    let run = tokio::spawn(async move { w.work(&job).await });
    let calls = dir.path().join("calls");
    wait_for(&calls, "exec").await;
    run.abort();
    wait_for(&calls, "delete").await;
}

async fn wait_for(calls: &Path, phase: &str) {
    tokio::time::timeout(Duration::from_secs(5), async {
        while !fs::read_to_string(calls)
            .unwrap_or_default()
            .lines()
            .any(|line| line == phase)
        {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
}
