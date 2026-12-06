//! Timeline callbacks and log bytes are read projections, separate from the
//! actor's decision state. A log handle is only valid under its own plan.
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use sqlx::PgPool;
use std::{collections::BTreeMap, sync::Mutex};

#[derive(Default)]
pub struct Buffer {
    next: i32,
    lines: BTreeMap<(String, String, i64), String>,
    logs: BTreeMap<(String, i32), (String, String)>,
    records: BTreeMap<(String, String), Value>,
}
impl Buffer {
    fn text(&self, plan: &str, record: &str) -> String {
        let text: String = self
            .logs
            .iter()
            .filter(|((p, _), (r, _))| p == plan && r == record)
            .map(|(_, (_, v))| v.as_str())
            .collect();
        if !text.is_empty() {
            return text;
        }
        let start = (plan.to_owned(), record.to_owned(), 0);
        let end = (plan.to_owned(), record.to_owned(), i64::MAX);
        self.lines
            .range(start..=end)
            .map(|(_, v)| format!("{v}\n"))
            .collect()
    }
}
pub enum Logs {
    Postgres(PgPool),
    Memory(Mutex<Buffer>),
}
impl Logs {
    pub async fn open(pool: Option<PgPool>) -> Result<Self> {
        let Some(db) = pool else {
            return Ok(Self::Memory(Mutex::default()));
        };
        sqlx::raw_sql(include_str!("schema.sql"))
            .execute(&db)
            .await?;
        Ok(Self::Postgres(db))
    }
    pub async fn create(&self, plan: &str, path: &str) -> Result<i32> {
        let record = path.rsplit(['\\', '/']).next().unwrap_or(path);
        match self {
            Self::Postgres(db) => Ok(sqlx::query_scalar(
                "INSERT INTO brokkr_logs(plan,record) VALUES($1,$2) RETURNING id",
            )
            .bind(plan)
            .bind(record)
            .fetch_one(db)
            .await?),
            Self::Memory(buf) => {
                let mut b = buf
                    .lock()
                    .map_err(|_| anyhow::anyhow!("log store unavailable"))?;
                b.next = b.next.checked_add(1).context("no log ids")?;
                let id = b.next;
                b.logs
                    .insert((plan.into(), id), (record.into(), String::new()));
                Ok(id)
            }
        }
    }
    pub async fn append(&self, plan: &str, id: i32, text: &str) -> Result<()> {
        match self {
            Self::Postgres(db) => {
                let n=sqlx::query("INSERT INTO brokkr_log_chunks(log_id,content) SELECT id,$3 FROM brokkr_logs WHERE plan=$1 AND id=$2").bind(plan).bind(id).bind(text).execute(db).await?.rows_affected();
                ensure!(n == 1, "unknown log");
            }
            Self::Memory(buf) => buf
                .lock()
                .map_err(|_| anyhow::anyhow!("log store unavailable"))?
                .logs
                .get_mut(&(plan.into(), id))
                .context("unknown log")?
                .1
                .push_str(text),
        }
        Ok(())
    }
    pub async fn records(&self, plan: &str, records: &[Value]) -> Result<()> {
        for v in records {
            let Some(id) = v["id"].as_str() else { continue };
            // VSS sends null for unchanged fields when it attaches the final log.
            let mut patch = v.as_object().context("invalid timeline record")?.clone();
            patch.retain(|_, value| !value.is_null());
            match self {
                Self::Postgres(db) => {
                    sqlx::query("INSERT INTO brokkr_timeline(plan,id,record) VALUES($1,$2,$3) ON CONFLICT(plan,id) DO UPDATE SET record=brokkr_timeline.record || EXCLUDED.record").bind(plan).bind(id).bind(sqlx::types::Json(&patch)).execute(db).await?;
                }
                Self::Memory(buf) => {
                    let mut b = buf
                        .lock()
                        .map_err(|_| anyhow::anyhow!("log store unavailable"))?;
                    let stored = b
                        .records
                        .entry((plan.into(), id.into()))
                        .or_insert_with(|| json!({}));
                    stored
                        .as_object_mut()
                        .context("invalid stored timeline record")?
                        .extend(patch);
                }
            }
        }
        Ok(())
    }
    pub async fn feed(&self, plan: &str, step: &str, start: i64, lines: &[String]) -> Result<()> {
        ensure!(
            start >= 0 && start.checked_add(i64::try_from(lines.len())?).is_some(),
            "invalid line number"
        );
        match self {
            Self::Postgres(db) => {
                sqlx::query("INSERT INTO brokkr_live_lines(plan,step,line,content) SELECT $1,$2,$3::bigint+idx-1,content FROM unnest($4::text[]) WITH ORDINALITY AS batch(content,idx) ON CONFLICT DO NOTHING")
                    .bind(plan).bind(step).bind(start).bind(lines).execute(db).await?;
            }
            Self::Memory(buf) => {
                let mut b = buf
                    .lock()
                    .map_err(|_| anyhow::anyhow!("log store unavailable"))?;
                for (i, text) in lines.iter().enumerate() {
                    b.lines
                        .entry((plan.into(), step.into(), start + i as i64))
                        .or_insert_with(|| text.clone());
                }
            }
        }
        Ok(())
    }
    /// Stock runners allocate fresh record IDs for job setup and action cleanup.
    pub async fn tasks(&self, plan: &str) -> Result<Vec<Value>> {
        match self {
            Self::Postgres(db) => Ok(sqlx::query_scalar(
                "SELECT record FROM brokkr_timeline WHERE plan=$1 AND lower(record->>'type')='task'",
            ).bind(plan).fetch_all(db).await?),
            Self::Memory(buf) => {
                let buf = buf.lock().map_err(|_| anyhow::anyhow!("log store unavailable"))?;
                Ok(buf.records.iter().filter(|((p, _), v)| p == plan &&
                    v["type"].as_str().is_some_and(|t| t.eq_ignore_ascii_case("task")))
                    .map(|(_, v)| v.clone()).collect())
            }
        }
    }

    pub async fn read(&self, plan: &str, record: &str) -> Result<(Value, String)> {
        match self {
            Self::Postgres(db) => {
                let timeline = sqlx::query_scalar(
                    "SELECT record FROM brokkr_timeline WHERE plan=$1 AND id=$2",
                )
                .bind(plan)
                .bind(record)
                .fetch_optional(db)
                .await?
                .unwrap_or(Value::Null);
                let log=sqlx::query_scalar("SELECT COALESCE((SELECT string_agg(c.content,'' ORDER BY c.seq) FROM brokkr_logs l JOIN brokkr_log_chunks c ON c.log_id=l.id WHERE l.plan=$1 AND l.record=$2), (SELECT string_agg(content || chr(10),'' ORDER BY line) FROM brokkr_live_lines WHERE plan=$1 AND step=$2),'')").bind(plan).bind(record).fetch_one(db).await?;
                Ok((timeline, log))
            }
            Self::Memory(buf) => {
                let b = buf
                    .lock()
                    .map_err(|_| anyhow::anyhow!("log store unavailable"))?;
                Ok((
                    b.records
                        .get(&(plan.into(), record.into()))
                        .cloned()
                        .unwrap_or_default(),
                    b.text(plan, record),
                ))
            }
        }
    }
}
