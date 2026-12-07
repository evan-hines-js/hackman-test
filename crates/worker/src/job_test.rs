// Exercise the same host coordinator and guest executable as the worker, on disk
// with a local command transport. Supervisor receipts are tested in Playlet.
use super::*;
use std::{path::PathBuf, process::Stdio};
use tokio::{io::AsyncWriteExt, process::Command};

struct LocalGuest(tempfile::TempDir);

impl CommandHost for LocalGuest {
    async fn call(
        &self,
        _: &str,
        request: &Value,
        _: NonZeroU32,
        stop: impl Future<Output = ()> + Send,
    ) -> Result<Value, Fault> {
        let mut child = Command::new("node")
            .arg(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("guest/job.mjs"))
            .arg("--command")
            .env("GITHUB_WORKSPACE", self.0.path())
            .env("RUNNER_TEMP", self.0.path())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(&serde_json::to_vec(request).unwrap())
            .await
            .unwrap();
        let output = tokio::select! {
            biased;
            reply=child.wait_with_output()=>reply.unwrap(),
            ()=stop=>return Err(Fault::CommandCanceled),
        };
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        Ok(serde_json::from_slice(&output.stdout).unwrap())
    }
}

fn script(name: &str, body: &str) -> Value {
    json!({"id":name,"contextName":name,"condition":"success()","reference":{"type":"script"},
        "inputs":{"type":2,"map":[{"key":"script","value":body}]}})
}

fn control(name: &str, kind: &str, targets: &[&str]) -> Value {
    json!({"id":name,"contextName":name,"type":"backgroundStepControl","controlType":kind,"stepIds":targets})
}

async fn run(steps: Vec<Value>) -> Value {
    let job = json!({"contextData":{"github":{"event":{}}},"variables":{},"steps":steps,
        "saveContinuation":true});
    let host = LocalGuest(tempfile::tempdir().unwrap());
    let run = Coordinator {
        host: &host,
        id: "fixture",
        job: &job,
        timeout: NonZeroU32::new(15).unwrap(),
    };
    tokio::time::timeout(std::time::Duration::from_secs(20), run.run())
        .await
        .unwrap()
        .unwrap()
}

#[tokio::test]
#[ignore = "make check installs the locked guest packages before running this test"]
async fn background_guest_handoff_publishes_only_at_wait() {
    let mut producer = script(
        "producer",
        r#"
        touch ready
        for i in $(seq 1 100); do test ! -f release || break; sleep 0.05; done
        test -f release
        echo "receipt=joined" >> "$GITHUB_OUTPUT"
        echo "BEFORE=initial" >> "$GITHUB_ENV"
        echo "BG_READY=yes" >> "$GITHUB_ENV"
        echo /opt/test-bg >> "$GITHUB_PATH"
    "#,
    );
    producer["background"] = true.into();
    let mut release = script(
        "release",
        r#"
        for i in $(seq 1 100); do test ! -f ready || break; sleep 0.05; done
        test -f ready
        test -z "$BG_READY" && test -z "$RECEIPT"
        echo "BEFORE=foreground" >> "$GITHUB_ENV"
        echo "FOREGROUND=kept" >> "$GITHUB_ENV"
        echo /opt/test-fg >> "$GITHUB_PATH"
        touch release
    "#,
    );
    let env = json!({"type":2,"map":[{"key":"RECEIPT","value":{"type":3,"expr":"steps.producer.outputs.receipt"}}]});
    release["environment"] = env.clone();
    let mut check = script(
        "check",
        r#"
        test "$RECEIPT/$BG_READY/$BEFORE/$FOREGROUND" = "joined/yes/initial/kept"
        case "$PATH" in /opt/test-bg:/opt/test-fg:*) echo BACKGROUND_JOIN_OK;; *) exit 1;; esac
    "#,
    );
    check["environment"] = env;
    let reply = run(vec![
        script("initial", r#"echo "BEFORE=initial" >> "$GITHUB_ENV""#),
        producer,
        release,
        control("join", "wait", &["producer"]),
        check,
    ])
    .await;
    assert_eq!(reply["result"], "Succeeded", "{reply}");
    assert!(
        reply["records"][4]["log"]
            .as_str()
            .unwrap()
            .contains("BACKGROUND_JOIN_OK")
    );
}

#[tokio::test]
#[ignore = "make check installs the locked guest packages before running this test"]
async fn implicit_background_join_preserves_failures_and_explicit_cancel_records_outcome() {
    let mut failure = script("failure", "exit 7");
    failure["background"] = true.into();
    let failed = run(vec![failure, script("after", "echo completed")]).await;
    assert_eq!(failed["result"], "Failed");
    assert_eq!(failed["records"][1]["result"], "Succeeded");
    let mut service = script("service", "sleep 1");
    service["background"] = true.into();
    let cancelled = run(vec![service, control("stop", "cancel", &["service"])]).await;
    assert_eq!(cancelled["result"], "Canceled");
    assert_eq!(cancelled["records"][0]["result"], "Canceled");
    assert_eq!(cancelled["records"][1]["result"], "Succeeded");
}

use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
struct Slots {
    started: Semaphore,
    release: Semaphore,
    active: AtomicUsize,
    peak: AtomicUsize,
}
impl CommandHost for Slots {
    async fn call(
        &self,
        _: &str,
        input: &Value,
        _: NonZeroU32,
        _: impl Future<Output = ()> + Send,
    ) -> Result<Value, Fault> {
        let phase = &input["command"];
        let index = phase["index"].as_u64().unwrap_or_default() as usize;
        match phase["kind"].as_str().unwrap() {
            "step" if index < 11 => {
                assert!(index < 10, "the canceled eleventh command was dispatched");
                let count = self.active.fetch_add(1, SeqCst) + 1;
                self.peak.fetch_max(count, SeqCst);
                self.started.add_permits(1);
                self.release.acquire().await.unwrap().forget();
                self.active.fetch_sub(1, SeqCst);
                Ok(json!({"completion":{"index":index}}))
            }
            "cancel" => {
                assert_eq!(index, 10);
                Ok(json!({"completion":{"index":10,"cancelled":true}}))
            }
            "step" if index == 11 => {
                self.started.acquire_many(10).await.unwrap().forget();
                Ok(json!({"state":{}}))
            }
            "step" if index == 12 => {
                assert_eq!(input["joined"], json!([{"index":10,"cancelled":true}]));
                Ok(json!({"state":{}}))
            }
            "step" if index == 13 => {
                self.release.add_permits(10);
                Ok(json!({"state":{}}))
            }
            "prepare" => Ok(json!({"state":{}})),
            "finish" => Ok(input["joined"].clone()),
            other => panic!("unexpected command {other} at {index}"),
        }
    }
}

#[tokio::test]
async fn coordinator_cancels_a_queued_command_while_ten_background_commands_hold_slots() {
    let mut steps: Vec<_> = (0..11)
        .map(|i| json!({"background":true,"contextName":format!("service{i}")}))
        .collect();
    steps.extend([
        script("saturated", ""),
        control("stop", "cancel", &["service10"]),
        script("release", ""),
    ]);
    let job = json!({"steps":steps});
    let host = Slots {
        started: Semaphore::new(0),
        release: Semaphore::new(0),
        active: AtomicUsize::new(0),
        peak: AtomicUsize::new(0),
    };
    let run = Coordinator {
        host: &host,
        id: "slots",
        job: &job,
        timeout: NonZeroU32::new(5).unwrap(),
    };
    let outputs = tokio::time::timeout(std::time::Duration::from_secs(2), run.run())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(host.peak.load(SeqCst), 10);
    assert_eq!(
        outputs,
        Value::Array((0..10).map(|i| json!({"index":i})).collect())
    );
}
