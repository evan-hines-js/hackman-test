//! Operational records captured at Niro's worker boundary and terminal views.
use anyhow::Result;
use niro::engine::{Job, JobOutcome, Worker, Working};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};
use std::{
    path::Path,
    sync::{Arc, Mutex},
    time::{Instant, SystemTime, UNIX_EPOCH},
};
use uuid::Uuid;

pub struct Audit(Mutex<Connection>);
impl Audit {
    pub fn open(path: &Path) -> Result<Arc<Self>> {
        let db = Connection::open(path)?;
        db.execute_batch("PRAGMA journal_mode=WAL;
        CREATE TABLE IF NOT EXISTS calls(run TEXT NOT NULL,body TEXT NOT NULL);
        CREATE INDEX IF NOT EXISTS calls_by_run ON calls(run);
        CREATE TABLE IF NOT EXISTS finished(id TEXT PRIMARY KEY,started INTEGER NOT NULL,document TEXT NOT NULL);")?;
        Ok(Arc::new(Self(Mutex::new(db))))
    }
    pub fn worker<T: Worker>(self: &Arc<Self>, inner: T) -> impl Worker + use<T> {
        Traced {
            inner,
            audit: self.clone(),
        }
    }
    pub(crate) fn record(
        &self,
        job: &Job,
        event: &str,
        elapsed: Option<u64>,
        outcome: Option<&str>,
    ) {
        let timestamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as u64;
        let node = job
            .task
            .opened(&job.instance)
            .map(|(activity, _)| activity.node().to_string());
        let line = json!({"node":node,"run_id":job.instance,"task":job.task,"service":job.job,"attempt":job.attempt,"timestamp_ms":timestamp,"event":event,"elapsed_ms":elapsed,"outcome":outcome,"source":"Niro job worker"});
        eprintln!("{line}");
        if let Err(e) = self.0.lock().unwrap().execute(
            "INSERT INTO calls VALUES(?1,?2)",
            params![job.instance.to_string(), line.to_string()],
        ) {
            eprintln!("Could not persist worker log for {}: {e}", job.instance);
        }
    }
    pub fn calls(&self, id: Uuid) -> Result<Vec<Value>> {
        let db = self.0.lock().unwrap();
        let mut q = db.prepare("SELECT body FROM calls WHERE run=? ORDER BY rowid")?;
        q.query_map([id.to_string()], |r| r.get::<_, String>(0))?
            .map(|s| Ok(serde_json::from_str(&s?)?))
            .collect()
    }
    pub fn save(&self, id: Uuid, started: i64, doc: &Value) -> Result<()> {
        self.0.lock().unwrap().execute(
            "INSERT OR IGNORE INTO finished VALUES(?1,?2,?3)",
            params![id.to_string(), started, doc.to_string()],
        )?;
        Ok(())
    }
    pub fn get(&self, id: Uuid) -> Result<Option<Value>> {
        let row: Option<String> = self
            .0
            .lock()
            .unwrap()
            .query_row(
                "SELECT document FROM finished WHERE id=?",
                [id.to_string()],
                |r| r.get(0),
            )
            .optional()?;
        Ok(row.map(|s| serde_json::from_str(&s)).transpose()?)
    }
    pub fn summaries(&self) -> Result<Vec<Value>> {
        let db = self.0.lock().unwrap();
        let mut q=db.prepare("SELECT json_object('id',id,'started',started,'name',json_extract(document,'$.run.name'),'version',json_extract(document,'$.run.version'),'status',json_extract(document,'$.run.status')) FROM finished ORDER BY started DESC")?;
        q.query_map([], |r| r.get::<_, String>(0))?
            .map(|s| Ok(serde_json::from_str(&s?)?))
            .collect()
    }
}
struct Traced<T> {
    inner: T,
    audit: Arc<Audit>,
}
impl<T: Worker> Worker for Traced<T> {
    fn work<'a>(&'a self, job: &'a Job) -> Working<'a> {
        Box::pin(async move {
            self.audit.record(job, "Worker started", None, None);
            let start = Instant::now();
            let result = self.inner.work(job).await;
            let outcome = match &result {
                JobOutcome::Completed { .. } => "completed",
                JobOutcome::Failed { .. } => "failed",
                JobOutcome::Refused => "refused",
                JobOutcome::Uncertain => "uncertain",
            };
            self.audit.record(
                job,
                "Worker finished",
                Some(start.elapsed().as_millis() as u64),
                Some(outcome),
            );
            result
        })
    }
}
