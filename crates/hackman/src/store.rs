//! The local host persists drafts, immutable publications and the preview session’s run references.
use crate::{code::Version, model::Model, run::Run};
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
          CREATE TABLE IF NOT EXISTS demo_rounds(model TEXT PRIMARY KEY,round INTEGER NOT NULL);
          CREATE TABLE IF NOT EXISTS drafts(id TEXT PRIMARY KEY, edit INTEGER NOT NULL, body TEXT NOT NULL);
          CREATE TABLE IF NOT EXISTS archived_models(id TEXT PRIMARY KEY REFERENCES drafts(id));
          CREATE TABLE IF NOT EXISTS releases(id TEXT NOT NULL, version INTEGER NOT NULL, body TEXT NOT NULL, PRIMARY KEY(id,version));
          CREATE TABLE IF NOT EXISTS code_versions(
            id INTEGER PRIMARY KEY, name TEXT NOT NULL, version INTEGER NOT NULL,
            runtime TEXT NOT NULL, source TEXT NOT NULL, published INTEGER NOT NULL DEFAULT 0,
            handle TEXT GENERATED ALWAYS AS (name || '@' || version) STORED UNIQUE, UNIQUE(name,version));
          CREATE TEMP TABLE code_pins(instance TEXT NOT NULL,node TEXT NOT NULL,code INTEGER NOT NULL,PRIMARY KEY(instance,node));
          CREATE TEMP TABLE IF NOT EXISTS runs(id TEXT PRIMARY KEY, body TEXT NOT NULL);")?;
        Ok(Self(Mutex::new(db)))
    }
    pub fn demo_round(&self, id: &str) -> Result<i64> {
        Ok(self.0.lock().unwrap().query_row(
            "SELECT coalesce((SELECT round FROM demo_rounds WHERE model=?),0)",
            [id],
            |r| r.get(0),
        )?)
    }
    pub fn reset_demo(&self, id: &str, expected: i64) -> Result<i64> {
        let mut db = self.0.lock().unwrap();
        let tx = db.transaction()?;
        tx.execute("INSERT OR IGNORE INTO demo_rounds VALUES(?,0)", [id])?;
        ensure!(
            tx.execute(
                "UPDATE demo_rounds SET round=round+1 WHERE model=? AND round=?",
                params![id, expected]
            )? == 1,
            "Demo round changed. Reopen Run to use the current round."
        );
        tx.commit()?;
        Ok(expected + 1)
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
        let mut q=db.prepare("SELECT d.id,json_extract(d.body,'$.name'),json_extract(d.body,'$.kind'),coalesce(max(r.version),0) FROM drafts d LEFT JOIN releases r ON d.id=r.id WHERE d.id NOT IN (SELECT id FROM archived_models) GROUP BY d.id ORDER BY d.rowid")?;
        Ok(q.query_map([],|r|Ok(json!({"id":r.get::<_,String>(0)?,"name":r.get::<_,String>(1)?,"kind":r.get::<_,String>(2)?,"version":r.get::<_,i64>(3)?})))?.collect::<rusqlite::Result<_>>()?)
    }
    pub fn archived(&self, id: &str) -> Result<bool> {
        Ok(self.0.lock().unwrap().query_row(
            "SELECT EXISTS(SELECT 1 FROM archived_models WHERE id=?)",
            [id],
            |row| row.get(0),
        )?)
    }
    pub fn archive(&self, id: &str) -> Result<()> {
        self.draft(id)?;
        self.0
            .lock()
            .unwrap()
            .execute("INSERT OR IGNORE INTO archived_models VALUES(?)", [id])?;
        Ok(())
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
                "UPDATE drafts SET body=?1, edit=edit+1 WHERE id=?2 AND edit=?3 AND id NOT IN (SELECT id FROM archived_models)",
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
        if id == crate::code::TEST_MODEL {
            return crate::code::test_model(&self.code_version(version)?);
        }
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
    pub fn remove_run(&self, id: Uuid) -> Result<()> {
        self.0
            .lock()
            .unwrap()
            .execute("DELETE FROM runs WHERE id=?", [id.to_string()])?;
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

impl Store {
    pub fn register_code(&self, spec: &crate::code::Registration) -> Result<Version> {
        let mut db = self.0.lock().unwrap();
        let tx = db.transaction()?;
        // Retrying a registration of the current source returns the same immutable revision.
        let latest = tx.query_row("SELECT id,runtime=?2 AND source=?3 FROM code_versions WHERE name=?1 ORDER BY version DESC LIMIT 1",
            params![spec.name,spec.runtime,spec.source], |r| Ok((r.get::<_,i64>(0)?,r.get::<_,bool>(1)?))).optional()?;
        let id = if let Some((id, true)) = latest {
            id
        } else {
            tx.query_row("INSERT INTO code_versions(name,version,runtime,source) SELECT ?1,coalesce(max(version),0)+1,?2,?3 FROM code_versions WHERE name=?1 RETURNING id",
              params![spec.name,spec.runtime,spec.source],|r|r.get(0))?
        };
        tx.commit()?;
        drop(db);
        self.code_version(id)
    }
    pub fn code_versions(&self, name: Option<&str>) -> Result<Vec<Value>> {
        let db = self.0.lock().unwrap();
        let mut q = db.prepare("SELECT id,handle,runtime,published FROM code_versions WHERE ?1 IS NULL OR name=?1 ORDER BY name,version DESC")?;
        Ok(q.query_map([name],|r| Ok(json!({"id":r.get::<_,i64>(0)?,"handle":r.get::<_,String>(1)?,"runtime":r.get::<_,String>(2)?,"published":r.get::<_,bool>(3)?})))?.collect::<rusqlite::Result<_>>()?)
    }
    pub fn code_version(&self, id: i64) -> Result<Version> {
        Ok(self.0.lock().unwrap().query_row(
            "SELECT handle,name,version,runtime,source,published FROM code_versions WHERE id=?",
            [id],
            |row| {
                Ok(Version {
                    id,
                    handle: row.get(0)?,
                    name: row.get(1)?,
                    version: row.get(2)?,
                    runtime: row.get(3)?,
                    source: row.get(4)?,
                    published: row.get(5)?,
                })
            },
        )?)
    }
    pub fn publish_code(&self, id: i64) -> Result<Version> {
        self.0
            .lock()
            .unwrap()
            .execute("UPDATE code_versions SET published=1 WHERE id=?", [id])?;
        self.code_version(id)
    }
    pub fn code_binding(&self, handle: &str) -> Result<Option<(i64, String, bool)>> {
        Ok(self
            .0
            .lock()
            .unwrap()
            .query_row(
                "SELECT id,runtime,published FROM code_versions WHERE handle=?",
                [handle],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?)
    }
    pub fn pin_code(
        &self,
        instance: Uuid,
        pins: &std::collections::BTreeMap<String, i64>,
    ) -> Result<()> {
        if pins.is_empty() {
            return Ok(());
        }
        let mut db = self.0.lock().unwrap();
        let tx = db.transaction()?;
        for (node, id) in pins {
            tx.execute(
                "INSERT INTO code_pins VALUES(?1,?2,?3)",
                params![instance.to_string(), node, id],
            )?;
        }
        tx.commit()?;
        Ok(())
    }
    pub fn pinned_code(
        &self,
        instance: &str,
        node: &str,
        runtime: &str,
    ) -> Result<(String, String)> {
        Ok(self.0.lock().unwrap().query_row("SELECT v.source,v.handle FROM code_pins p JOIN code_versions v ON p.code=v.id WHERE p.instance=? AND p.node=? AND v.runtime=?",params![instance,node,runtime],|r|Ok((r.get(0)?,r.get(1)?)))?)
    }
}
