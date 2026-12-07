//! Compatibility bindings for published studio models. The packaged program
//! runs in the same admitted OpenShell Python runtime as registered scripts.
use anyhow::{Context, Result, ensure};
use niro::engine::JobOutcome;
use rusqlite::{Connection, params};
use serde_json::{Value, json};

pub const JOBS: [&str; 6] = [
    "summarize-text",
    "timesheets-check",
    "timesheets-remind",
    "timesheets-escalate",
    "timesheets-reconcile",
    "timesheets-payroll-alert",
];
// Writes are restricted to delivery intents from packaged studio images.
pub fn complete(
    job: &str,
    outbox: &std::path::Path,
    report: playlet::Report,
) -> Result<JobOutcome> {
    ensure!(
        report.failure_message().is_none(),
        "Image command failed: {} {}",
        report.failure_message().unwrap_or_default(),
        report
            .outputs()
            .get("stderr")
            .map(String::as_str)
            .unwrap_or_default()
    );
    let mut output: Value = serde_json::from_str(
        report
            .outputs()
            .get("stdout")
            .context("Missing image stdout")?,
    )?;
    let receipts = match job {
        "timesheets-remind" => Some("member_messages"),
        "timesheets-escalate" => Some("hr_messages"),
        "timesheets-payroll-alert" => Some("accountant_messages"),
        _ => None,
    };
    if let Some(key) = receipts {
        record(outbox, &mut output, key)?;
    }
    Ok(JobOutcome::Completed {
        variables: serde_json::from_value(output)?,
    })
}
// Guest filesystems are ephemeral. Commit the trusted program's delivery requests
// to the existing demo outbox and return the same receipts on repeated calls.
fn record(outbox: &std::path::Path, output: &mut Value, key: &str) -> Result<()> {
    let mut db = Connection::open(outbox)?;
    let tx = db.transaction()?;
    tx.execute_batch("CREATE TABLE IF NOT EXISTS notifications(purpose TEXT,period_key TEXT,recipient TEXT,body TEXT NOT NULL,PRIMARY KEY(purpose,period_key,recipient))")?;
    let mut log = Vec::new();
    for item in output[key]
        .as_array_mut()
        .context("Missing sandbox delivery list")?
    {
        let m = item.as_object_mut().context("Invalid sandbox delivery")?;
        let purpose = m.remove("purpose").context("Missing purpose")?;
        let period = m.remove("period_key").context("Missing period")?;
        let address = m["address"].as_str().context("Missing address")?;
        let keys = (
            purpose.as_str().context("Invalid purpose")?,
            period.as_str().context("Invalid period")?,
            address,
        );
        let added = tx.execute(
            "INSERT INTO notifications VALUES(?1,?2,?3,?4) ON CONFLICT DO NOTHING",
            params![
                keys.0,
                keys.1,
                keys.2,
                m["message"].as_str().context("Missing body")?
            ],
        )?;
        let body: String = tx.query_row(
            "SELECT body FROM notifications WHERE purpose=?1 AND period_key=?2 AND recipient=?3",
            keys,
            |r| r.get(0),
        )?;
        let status = if added == 1 {
            "Recorded in demo outbox"
        } else {
            "Already recorded"
        };
        log.push(format!(
            "{status} · {} to {} ({address}) · {body}",
            m["channel"].as_str().context("Missing channel")?,
            m["recipient"].as_str().context("Missing recipient")?
        ));
        m.insert("delivery".into(), json!(status));
        m.insert("message".into(), json!(body));
    }
    tx.commit()?;
    output["log"] = json!(log);
    Ok(())
}
