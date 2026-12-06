//! Immutable code revisions and their bindings to sandbox jobs.
use super::{App, Reply, SandboxPrograms, Store};
use crate::model::{Kind, Model};
use anyhow::{Context, Result, ensure};
use askama::Template;
use axum::{
    Json,
    extract::{Path, Query, State},
};
use niro::engine::{Job, JobOutcome, Worker, Working};
use playlet::{Binding, Playlet};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{collections::BTreeMap, sync::Arc};

pub const TEST_MODEL: &str = "_code-test";
const BINDING_FORMAT: &str = "application/vnd.playlet.code-ref";
const NS: &str = "urn:niro:bpmn:1";
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Registration {
    pub name: String,
    pub runtime: String,
    pub source: String,
}
impl Registration {
    pub(crate) fn validate(&self, runtimes: &SandboxPrograms) -> Result<()> {
        ensure!(
            runtimes.contains_key(&self.runtime),
            "Choose an admitted code runtime."
        );
        ensure!(
            !self.name.is_empty()
                && self.name.len() <= 128
                && self.name.split('/').all(|s| !s.is_empty()
                    && s.bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b))),
            "Use a code name containing letters, digits, hyphens, underscores and optional path segments."
        );
        ensure!(
            !self.source.trim().is_empty()
                && self.source.len() <= 65536
                && !self.source.contains('\0'),
            "Source must contain 1–65536 UTF-8 bytes and no NUL."
        );
        Ok(())
    }
}
#[derive(Deserialize)]
pub struct Filter {
    name: Option<String>,
}
pub async fn list(State(a): State<App>, Query(f): Query<Filter>) -> Reply {
    Ok(Json(
        json!({"binding_format":BINDING_FORMAT,"runtimes":a.code_runtimes,"versions":a.store.code_versions(f.name.as_deref())?}),
    ))
}
pub async fn register(State(a): State<App>, Json(p): Json<Registration>) -> Reply {
    if p.runtime == crate::image::RUNTIME {
        return Err(anyhow::anyhow!("Register an OCI image through /api/images").into());
    }
    p.validate(&a.code_runtimes)?;
    Ok(Json(json!(a.store.register_code(&p)?)))
}
pub async fn version(State(a): State<App>, Path(id): Path<i64>) -> Reply {
    Ok(Json(json!(a.store.code_version(id)?)))
}
pub async fn publish(State(a): State<App>, Path(id): Path<i64>) -> Reply {
    let v = a.store.code_version(id)?;
    ensure_runtime(&v, &a.code_runtimes)?;
    Ok(Json(json!(a.store.publish_code(id)?)))
}
fn ensure_runtime(v: &Version, runtimes: &SandboxPrograms) -> Result<()> {
    ensure!(
        runtimes.contains_key(&v.runtime),
        "Code runtime is unavailable."
    );
    Ok(())
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TestInput {
    #[serde(default)]
    variables: serde_json::Map<String, Value>,
}
pub async fn test(State(a): State<App>, Path(id): Path<i64>, Json(p): Json<TestInput>) -> Reply {
    let m = a.store.release(TEST_MODEL, id)?;
    let release = super::run::deploy(a.engine.as_ref(), &m, &[]).await?;
    super::launch_run(&a, TEST_MODEL.to_owned(), id, m, release, p.variables).await
}
#[derive(Serialize)]
pub struct Version {
    pub id: i64,
    pub handle: String,
    pub name: String,
    pub version: i64,
    pub runtime: String,
    pub source: String,
    pub published: bool,
}
#[derive(Template)]
#[template(path = "code-test.bpmn", escape = "html")]
struct TestProcess<'a> {
    binding_format: &'a str,
    id: i64,
    runtime: &'a str,
    handle: &'a str,
}
pub fn test_model(version: &Version) -> Result<Model> {
    Ok(Model {
        kind: Kind::Bpmn,
        name: format!("Test {}", version.handle),
        xml: TestProcess {
            binding_format: BINDING_FORMAT,
            id: version.id,
            runtime: &version.runtime,
            handle: &version.handle,
        }
        .render()?,
    })
}

/// Resolve model-owned references once, before starting the instance. Launch variables
/// and outputs from earlier tasks have no authority over the selected artifact.
pub fn bindings(
    store: &Store,
    m: &Model,
    runtimes: &SandboxPrograms,
    preview: Option<i64>,
) -> Result<BTreeMap<String, i64>> {
    let mut pins = BTreeMap::new();
    if m.kind != Kind::Bpmn {
        return Ok(pins);
    }
    let doc = roxmltree::Document::parse(&m.xml)?;
    for element in doc.descendants().filter(|n| n.is_element()) {
        let mut refs = element.children().filter(|n| {
            n.has_tag_name((
                "http://www.omg.org/spec/BPMN/20100524/MODEL",
                "documentation",
            )) && n.attribute("textFormat") == Some(BINDING_FORMAT)
        });
        let handle = refs.next().map(|n| n.text().unwrap_or("").trim());
        ensure!(
            refs.next().is_none(),
            "Choose only one code version per task."
        );
        let job = element.attribute((NS, "jobType")).unwrap_or_default();
        if handle.is_none() && !runtimes.contains_key(job) {
            continue;
        }
        ensure!(
            element.has_tag_name(("http://www.omg.org/spec/BPMN/20100524/MODEL", "serviceTask")),
            "Code bindings require a service task."
        );
        let node = element.attribute("id").context("Code task needs an id")?;
        let handle = handle.with_context(|| format!("Choose a code version for {node}"))?;
        let v = store
            .code_binding(handle)?
            .with_context(|| format!("Unknown code handle {handle}"))?;
        let (id, runtime, published) = v;
        ensure!(
            runtimes.contains_key(job) && runtime == job,
            "Code handle {handle} requires runtime {runtime}"
        );
        ensure!(
            published || preview == Some(id),
            "Publish {handle} before using it in a workflow."
        );
        pins.insert(node.to_owned(), id);
    }
    Ok(pins)
}

// Niro also supports exact decimals outside the range of ordinary JSON clients.
// Keep their tagged form when a JSON numeric round trip would change their value.
fn input_value(value: &niro::model::value::Value) -> Result<Value> {
    use niro::model::value::{Decimal, Value as Niro};
    match value {
        Niro::Number(d) => {
            let n = d.to_string().parse::<serde_json::Number>()?;
            if Decimal::parse(&n.to_string()).is_ok_and(|v| v == *d) {
                Ok(Value::Number(n))
            } else {
                Ok(serde_json::to_value(value)?)
            }
        }
        Niro::List(values) => Ok(Value::Array(
            values.iter().map(input_value).collect::<Result<_>>()?,
        )),
        Niro::Context(vars) => input_variables(vars),
        other => Ok(serde_json::to_value(other)?),
    }
}
fn input_variables(vars: &niro::model::value::Variables) -> Result<Value> {
    Ok(Value::Object(
        vars.iter()
            .map(|(key, val)| Ok((key.as_str().to_owned(), input_value(val)?)))
            .collect::<Result<_>>()?,
    ))
}

pub struct CodeWorker {
    pub store: Arc<Store>,
    pub playlet: Playlet,
}
impl CodeWorker {
    fn pinned_job(&self, job: &Job) -> Result<(Playlet, Job)> {
        let (activity, _) = job
            .task
            .opened(&job.instance)
            .context("Invalid task instance")?;
        let (source, handle) = self.store.pinned_code(
            job.instance.as_str(),
            activity.node().as_str(),
            job.job.as_str(),
        )?;
        let binding = Binding::new(activity.node())?;
        let mut work = job.clone();
        let variables = input_variables(&job.variables)?;
        let (worker, payload) = if job.job.as_str() == crate::image::RUNTIME {
            let task: crate::image::Workload = serde_json::from_str(&source)?;
            let worker = self
                .playlet
                .with_image(&task.image, &[&task.command[0], &task.workdir])?;
            (
                worker,
                json!({"task":task,"handle":handle,"variables":variables}),
            )
        } else {
            (
                self.playlet.clone(),
                json!({"source":source,"handle":handle,"variables":variables}),
            )
        };
        work.variables = binding.input(&payload);
        Ok((worker, work))
    }
}
impl Worker for CodeWorker {
    fn work<'a>(&'a self, job: &'a Job) -> Working<'a> {
        Box::pin(async move {
            match self.pinned_job(job) {
                Ok((worker, work)) => worker.work(&work).await,
                Err(e) => {
                    eprintln!("Code binding refused for {}: {e:#}", job.task.as_str());
                    JobOutcome::Refused
                }
            }
        })
    }
}
