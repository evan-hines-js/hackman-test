//! The Month's End example. Niro owns routing; these workers implement the
//! demo timesheet source and a durable, idempotent Slack outbox.
use anyhow::{Context, Result, ensure};
use niro::{
    engine::{Job, JobOutcome, Worker, Working},
    model::text::ErrorCode,
};
use rusqlite::{Connection, params};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

#[derive(Clone, Copy)]
pub enum Action {
    Check,
    Remind,
    Escalate,
}
impl Action {
    pub const ALL: [Self; 3] = [Self::Check, Self::Remind, Self::Escalate];
    pub fn service(self) -> &'static str {
        match self {
            Self::Check => "timesheets-check",
            Self::Remind => "timesheets-remind",
            Self::Escalate => "timesheets-escalate",
        }
    }
}

pub struct Timesheets(pub Action, pub PathBuf);
impl Worker for Timesheets {
    fn work<'a>(&'a self, job: &'a Job) -> Working<'a> {
        Box::pin(async move {
            let result = (|| {
                let input = serde_json::to_value(&job.variables)?;
                let output = execute(&self.1, self.0, &input)?;
                eprintln!(
                    "{}",
                    json!({"event":"timesheets.task.completed","run_id":job.instance.to_string(),"service":self.0.service(),"reporting_date":input["as_of"],"output":output})
                );
                Ok::<_, anyhow::Error>(JobOutcome::Completed {
                    variables: serde_json::from_value(output)?,
                })
            })();
            result.unwrap_or_else(|error| {
                eprintln!(
                    "Month's End {} for run {}: {error:#}",
                    self.0.service(),
                    job.instance
                );
                JobOutcome::Failed {
                    code: ErrorCode::new("TIMESHEETS_CHECK_DATE_OR_OUTBOX").unwrap(),
                }
            })
        })
    }
}

// One on-time contributor, one who submits three days later, and one who
// hasn't filed. Project these sample records as of the requested calendar date.
const OUTSTANDING: &str = "WITH RECURSIVE weeks(due) AS (
  SELECT date(?1,'start of month','weekday 5') UNION ALL
  SELECT date(due,'+7 days') FROM weeks WHERE date(due,'+7 days') <= ?1
), roster(member,lag_days) AS (VALUES ('Avery Chen',0),('Sam Rivera',3),('Morgan Lee',NULL))
SELECT member, group_concat(due, ', ' ORDER BY due) FROM roster CROSS JOIN weeks
WHERE due <= ?1 AND (lag_days IS NULL OR date(due,'+'||lag_days||' days') > ?1)
GROUP BY member ORDER BY member";

fn execute(path: &Path, action: Action, input: &Value) -> Result<Value> {
    let mut db = Connection::open(path)?;
    let day = input["as_of"]
        .as_str()
        .context("Choose a reporting date (YYYY-MM-DD).")?;
    ensure!(
        db.query_row(
            "SELECT length(?1)=10 AND date(?1,'+0 days') IS ?1",
            [day],
            |r| r.get::<_, bool>(0)
        )?,
        "Use a valid reporting date (YYYY-MM-DD)."
    );
    if matches!(action, Action::Check) {
        let (weekly, remaining): (bool,i64) = db.query_row("SELECT strftime('%w',?1)='5', cast(julianday(date(?1,'start of month','+1 month','-1 day')) - julianday(?1) AS integer)",[day],|r|Ok((r.get(0)?,r.get(1)?)))?;
        let mut stmt = db.prepare(OUTSTANDING)?;
        let rows = stmt
            .query_map([day], |r| {
                Ok(json!({"member":r.get::<_,String>(0)?, "weeks":r.get::<_,String>(1)?}))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        return Ok(
            json!({"outstanding":rows,"send_reminders":!rows.is_empty() && (weekly || remaining==4),"notify_hr":!rows.is_empty() && remaining==2}),
        );
    }
    let rows = input["outstanding"]
        .as_array()
        .context("Run the timesheet check before delivery.")?;
    let mut messages = vec![];
    let transaction = db.transaction()?;
    transaction.execute_batch(
        "CREATE TABLE IF NOT EXISTS slack_outbox(
       sent_on TEXT NOT NULL, recipient TEXT NOT NULL, body TEXT NOT NULL,
       PRIMARY KEY(sent_on,recipient))",
    )?;
    let mut deliver = |recipient: &str, body: String| -> Result<()> {
        let inserted=transaction.execute("INSERT INTO slack_outbox(sent_on,recipient,body) VALUES(?1,?2,?3) ON CONFLICT(sent_on,recipient) DO NOTHING",params![day,recipient,body])?;
        let recorded: String = transaction.query_row(
            "SELECT body FROM slack_outbox WHERE sent_on=?1 AND recipient=?2",
            params![day, recipient],
            |r| r.get(0),
        )?;
        messages.push(json!({"recipient":recipient,"message":recorded,"delivery":if inserted==1 {"Recorded in demo Slack outbox"} else {"Already recorded"}}));
        Ok(())
    };
    let mut summary = vec![];
    for row in rows {
        let member = row["member"].as_str().context("Missing member")?;
        let weeks = row["weeks"].as_str().context("Missing reporting weeks")?;
        match action {
            Action::Remind => deliver(
                member,
                format!("Please submit your time for the weeks ending {weeks}."),
            )?,
            Action::Escalate => summary.push(format!("{member}: {weeks}")),
            Action::Check => unreachable!(),
        }
    }
    if matches!(action, Action::Escalate) && !summary.is_empty() {
        deliver(
            "Casey Park (HR)",
            format!(
                "Month end is two days away. Outstanding timesheets as of {day}: {}.",
                summary.join("; ")
            ),
        )?;
    }
    transaction.commit()?;
    let key = if matches!(action, Action::Remind) {
        "member_messages"
    } else {
        "hr_messages"
    };
    Ok(json!({(key):messages}))
}
