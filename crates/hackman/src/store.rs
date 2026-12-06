//! The local host persists drafts, immutable publications and the preview session’s run references.
use crate::{model::Model, run::Run};
use anyhow::{Context, Result, ensure};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};
use std::{path::Path, sync::Mutex};
use uuid::Uuid;

pub struct Store(Mutex<Connection>);
impl Store {
    pub fn open(path: &Path) -> Result<Self> {
        let db = Connection::open(path)?;
        db.execute_batch("PRAGMA journal_mode=WAL;
          CREATE TABLE IF NOT EXISTS drafts(id TEXT PRIMARY KEY, edit INTEGER NOT NULL, body TEXT NOT NULL);
          CREATE TABLE IF NOT EXISTS releases(id TEXT NOT NULL, version INTEGER NOT NULL, body TEXT NOT NULL, PRIMARY KEY(id,version));
          CREATE TEMP TABLE IF NOT EXISTS runs(id TEXT PRIMARY KEY, body TEXT NOT NULL);")?;
        Ok(Self(Mutex::new(db)))
    }
    pub fn create(&self, id: &str, model: &Model) -> Result<()> {
        self.0.lock().unwrap().execute(
            "INSERT OR IGNORE INTO drafts VALUES(?,1,?)",
            params![id, serde_json::to_string(model)?],
        )?;
        Ok(())
    }
    pub fn list(&self) -> Result<Vec<Value>> {
        let db = self.0.lock().unwrap();
        let mut q=db.prepare("SELECT d.id,json_extract(d.body,'$.name'),json_extract(d.body,'$.kind'),coalesce(max(r.version),0) FROM drafts d LEFT JOIN releases r ON d.id=r.id GROUP BY d.id ORDER BY d.rowid")?;
        Ok(q.query_map([],|r|Ok(json!({"id":r.get::<_,String>(0)?,"name":r.get::<_,String>(1)?,"kind":r.get::<_,String>(2)?,"version":r.get::<_,i64>(3)?})))?.collect::<rusqlite::Result<_>>()?)
    }
    pub fn draft(&self, id: &str) -> Result<Value> {
        let db = self.0.lock().unwrap();
        let (edit,body,version):(i64,String,i64)=db.query_row("SELECT edit,body,(SELECT coalesce(max(version),0) FROM releases WHERE id=?1) FROM drafts WHERE id=?1",[id],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?)))?;
        Ok(
            json!({"id":id,"edit":edit,"version":version,"model":serde_json::from_str::<Model>(&body)?}),
        )
    }
    pub fn save(&self, id: &str, edit: i64, model: &Model, publish: bool) -> Result<Value> {
        ensure!(!model.name.trim().is_empty(), "Give the model a name.");
        if publish {
            model.compile()?;
        }
        let body = serde_json::to_string(model)?;
        let mut db = self.0.lock().unwrap();
        let tx = db.transaction()?;
        ensure!(
            tx.execute(
                "UPDATE drafts SET body=?1, edit=edit+1 WHERE id=?2 AND edit=?3",
                params![body, id, edit]
            )? == 1,
            "Draft changed in another window. Reload before saving."
        );
        if publish {
            let last: Option<String> = tx
                .query_row(
                    "SELECT body FROM releases WHERE id=? ORDER BY version DESC LIMIT 1",
                    [id],
                    |r| r.get(0),
                )
                .optional()?;
            if last.as_ref() != Some(&body) {
                tx.execute("INSERT INTO releases SELECT ?1,coalesce(max(version),0)+1,?2 FROM releases WHERE id=?1",params![id,body])?;
            }
        }
        let version: i64 = tx.query_row(
            "SELECT coalesce(max(version),0) FROM releases WHERE id=?",
            [id],
            |r| r.get(0),
        )?;
        tx.commit()?;
        Ok(json!({"id":id,"edit":edit+1,"version":version,"model":model}))
    }
    pub fn release(&self, id: &str, version: i64) -> Result<Model> {
        let body: String = self
            .0
            .lock()
            .unwrap()
            .query_row(
                "SELECT body FROM releases WHERE id=? AND version=?",
                params![id, version],
                |r| r.get(0),
            )
            .context("Publish this model before starting an execution.")?;
        Ok(serde_json::from_str(&body)?)
    }
    pub fn insert_run(&self, run: &Run) -> Result<()> {
        self.0.lock().unwrap().execute(
            "INSERT INTO runs VALUES(?,?)",
            params![run.id.to_string(), serde_json::to_string(run)?],
        )?;
        Ok(())
    }
    pub fn run(&self, id: Uuid) -> Result<Run> {
        let body: String = self.0.lock().unwrap().query_row(
            "SELECT body FROM runs WHERE id=?",
            [id.to_string()],
            |r| r.get(0),
        )?;
        Ok(serde_json::from_str(&body)?)
    }
    pub fn runs(&self) -> Result<Vec<Run>> {
        let db = self.0.lock().unwrap();
        let mut q = db.prepare("SELECT body FROM runs ORDER BY rowid DESC")?;
        q.query_map([], |r| r.get::<_, String>(0))?
            .map(|s| Ok(serde_json::from_str(&s?)?))
            .collect()
    }
    pub fn releases(&self) -> Result<Vec<(String, i64, Model)>> {
        let db = self.0.lock().unwrap();
        let mut q = db.prepare("SELECT id,version,body FROM releases ORDER BY rowid")?;
        let rows = q.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, String>(2)?,
            ))
        })?;
        rows.map(|row| {
            let (id, v, body) = row?;
            Ok((id, v, serde_json::from_str(&body)?))
        })
        .collect()
    }
}
