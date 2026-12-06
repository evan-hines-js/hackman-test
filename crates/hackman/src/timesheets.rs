//! The Month's End example. Niro owns routing; these workers implement the
//! demo timesheet source and a durable, idempotent notification outbox.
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
    Reconcile,
    NotifyPayroll,
}
impl Action {
    pub const ALL: [Self; 5] = [
        Self::Check,
        Self::Remind,
        Self::Escalate,
        Self::Reconcile,
        Self::NotifyPayroll,
    ];
    pub fn service(self) -> &'static str {
        match self {
            Self::Check => "timesheets-check",
            Self::Remind => "timesheets-remind",
            Self::Escalate => "timesheets-escalate",
            Self::Reconcile => "timesheets-reconcile",
            Self::NotifyPayroll => "timesheets-payroll-alert",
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

// The synthetic source has a timesheet for each member and Friday in the
// reporting month. All comparisons use Detroit local wall time.
const SHEETS: &str = "WITH RECURSIVE weeks(friday) AS (
 SELECT date(?1||'-01','weekday 5') UNION ALL
 SELECT date(friday,'+7 days') FROM weeks WHERE substr(date(friday,'+7 days'),1,7)=?1
), members(member,email) AS (VALUES ('Avery Chen','avery@example.invalid'),
 ('Morgan Lee','morgan@example.invalid'),('Sam Rivera','sam@example.invalid'))
SELECT member,email,friday,date(friday,'+3 days')||' 09:00',
 CASE member WHEN 'Avery Chen' THEN friday||' 16:00'
 WHEN 'Sam Rivera' THEN date(friday,'+3 days')||' 09:30'
 ELSE date(friday,'start of month','+1 month','+1 day')||' 08:30' END
 FROM weeks CROSS JOIN members ORDER BY member,friday";

fn execute(path: &Path, action: Action, input: &Value) -> Result<Value> {
    let mut db = Connection::open(path)?;
    let day = input["as_of"]
        .as_str()
        .context("Set a reporting date in YYYY-MM-DD format.")?;
    let requested = input
        .get("period")
        .and_then(Value::as_str)
        .unwrap_or("current");
    let period:String=db.query_row("SELECT CASE ?2 WHEN 'current' THEN substr(?1,1,7) WHEN 'previous' THEN strftime('%Y-%m',?1,'start of month','-1 month') ELSE ?2 END",params![day,requested],|r|r.get(0))?;
    let valid:bool=db.query_row("SELECT length(?1)=10 AND date(?1,'+0 days') IS ?1 AND length(?2)=7 AND date(?2||'-01','+0 days') IS (?2||'-01')",params![day,period],|r|r.get(0))?;
    ensure!(valid, "Use a valid reporting date and payroll month.");
    let close: String =
        db.query_row("SELECT date(?1||'-01','+1 month')", [&period], |r| r.get(0))?;
    let until_close: i64 = db.query_row(
        "SELECT cast(julianday(?1)-julianday(?2) AS integer)",
        [&close, day],
        |r| r.get(0),
    )?;
    if matches!(action, Action::Check | Action::Reconcile) {
        return check(
            &db,
            day,
            &period,
            &close,
            until_close,
            matches!(action, Action::Reconcile),
        );
    }
    deliver_notifications(&mut db, day, &period, &close, action, input)
}

fn deliver_notifications(
    db: &mut Connection,
    day: &str,
    period: &str,
    close: &str,
    action: Action,
    input: &Value,
) -> Result<Value> {
    let transaction = db.transaction()?;
    transaction.execute_batch("CREATE TABLE IF NOT EXISTS notifications(purpose TEXT,period_key TEXT,recipient TEXT,body TEXT NOT NULL,PRIMARY KEY(purpose,period_key,recipient))")?;
    let mut messages = vec![];
    let mut log = vec![];
    let mut deliver = |purpose: &str,
                       key: &str,
                       name: &str,
                       address: &str,
                       channel: &str,
                       body: String|
     -> Result<()> {
        let inserted = transaction.execute(
            "INSERT INTO notifications VALUES(?1,?2,?3,?4) ON CONFLICT DO NOTHING",
            params![purpose, key, address, body],
        )?;
        let recorded: String = transaction.query_row(
            "SELECT body FROM notifications WHERE purpose=?1 AND period_key=?2 AND recipient=?3",
            params![purpose, key, address],
            |r| r.get(0),
        )?;
        let status = if inserted == 1 {
            "Recorded in demo outbox"
        } else {
            "Already recorded"
        };
        messages.push(json!({"recipient":name,"address":address,"channel":channel,"message":recorded,"delivery":status}));
        log.push(format!(
            "{status} · {channel} to {name} ({address}) · {recorded}"
        ));
        Ok(())
    };
    let key = match action {
        Action::NotifyPayroll => {
            ensure!(
                day >= close && input["reconciled_clean"] == true,
                "A clean post-deadline reconciliation is required."
            );
            deliver(
                "payroll",
                period,
                "Accountant",
                "payroll@example.invalid",
                "email",
                format!(
                    "Payroll {period} reconciled. All expected timesheets are filed. Ready for payment review."
                ),
            )?;
            "accountant_messages"
        }
        Action::Remind | Action::Escalate => {
            let rows = input["outstanding"]
                .as_array()
                .context("Run the timesheet check before delivery.")?;
            let mut listing = vec![];
            for row in rows {
                let member = row["member"].as_str().context("Missing member")?;
                let weeks = row["weeks"].as_str().context("Missing reporting weeks")?;
                if matches!(action, Action::Remind) {
                    let addr = row["email"].as_str().context("Missing email")?;
                    deliver(
                        "member",
                        &format!("{period}/{day}"),
                        member,
                        addr,
                        "email",
                        format!(
                            "Please submit your outstanding time for the weeks ending {weeks}."
                        ),
                    )?;
                } else {
                    listing.push(format!("{member}: {weeks}"));
                }
            }
            if matches!(action, Action::Escalate) && !listing.is_empty() {
                deliver(
                    "hr",
                    period,
                    "Casey Park (HR)",
                    "demo-hr",
                    "Slack",
                    format!(
                        "Payroll {period} closes in two days. Outstanding: {}.",
                        listing.join("; ")
                    ),
                )?;
            }
            if matches!(action, Action::Remind) {
                "member_messages"
            } else {
                "hr_messages"
            }
        }
        _ => unreachable!(),
    };
    transaction.commit()?;
    Ok(json!({(key):messages,"log":log}))
}

fn check(
    db: &Connection,
    day: &str,
    period: &str,
    close: &str,
    until_close: i64,
    reconcile: bool,
) -> Result<Value> {
    let cutoff = format!("{day} 09:00");

    let mut stmt = db.prepare(SHEETS)?;
    let mut sheets = stmt.query([&period])?;
    let mut audit = vec![];
    let mut missing = std::collections::BTreeMap::<(String, String), Vec<String>>::new();
    let mut checked = 0;
    while let Some(row) = sheets.next()? {
        let (name, email, week, due, filed): (String, String, String, String, String) = (
            row.get(0)?,
            row.get(1)?,
            row.get(2)?,
            row.get(3)?,
            row.get(4)?,
        );
        let weekly = cutoff == due;
        let close_check = matches!(until_close, 3 | 5) && due <= cutoff;
        if !reconcile && !(weekly || close_check) {
            continue;
        }
        checked += 1;
        if filed <= cutoff {
            audit.push(format!(
                "{name} · week ending {week} · filed {filed} Detroit · skipped."
            ));
        } else {
            audit.push(format!("{name} · week ending {week} · no submission as of {cutoff} Detroit (Monday cutoff {due})."));
            missing.entry((name, email)).or_default().push(week);
        }
    }
    let rows:Vec<_>=missing.into_iter().map(|((member,email),weeks)| json!({"member":member,"email":email,"weeks":weeks.join(", ")})).collect();
    if reconcile {
        ensure!(
            day >= close,
            "Payroll reconciliation requires the reporting month to be closed."
        );
        let clean = checked > 0 && rows.is_empty();
        audit.push(format!(
            "Payroll {period}: {checked} expected member-weeks checked; {}.",
            if clean {
                "all filed, ready for accountant review"
            } else {
                "missing submissions, accountant alert held"
            }
        ));
        return Ok(json!({"reconciled_clean":clean,"unreconciled":rows,"log":audit}));
    }
    let monday: bool = db.query_row("SELECT strftime('%w',?1)='1'", [day], |r| r.get(0))?;
    if checked == 0 {
        audit.push(format!(
            "No member or HR reminder due for {period} at {cutoff} Detroit."
        ));
    }
    Ok(
        json!({"outstanding":rows,"payroll_month":period,"after_deadline":day>=close,"send_reminders":!rows.is_empty() && (monday||until_close==5),"notify_hr":!rows.is_empty() && until_close==3,"log":audit}),
    )
}
