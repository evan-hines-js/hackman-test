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
            !self.name.starts_with("studio/")
                && !self.name.is_empty()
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
        json!({"binding_format":BINDING_FORMAT,"runtimes":a.code_runtimes.iter().filter(|(k,_)|k.as_str()==crate::image::RUNTIME).collect::<BTreeMap<_,_>>(),"versions":a.store.code_versions(f.name.as_deref())?}),
    ))
}
pub async fn register(State(a): State<App>, Json(p): Json<Registration>) -> Reply {
    if p.runtime == crate::image::RUNTIME {
        return Err(anyhow::anyhow!("Register an OCI image through /api/images").into());
    }
    p.validate(&a.code_runtimes)?;
    let mut task = a
        .services
        .aliases
        .get("python-script")
        .context("Python image is unavailable")?
        .clone();
    task.adapter = None;
    task.command.push(p.source);
    Ok(Json(json!(a.store.register_code(&Registration {
        name: p.name,
        runtime: crate::image::RUNTIME.into(),
        source: serde_json::to_string(&task).context("Encoding image specification")?
    })?)))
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
pub(crate) fn input_variables(vars: &niro::model::value::Variables) -> Result<Value> {
    Ok(Value::Object(
        vars.iter()
            .map(|(key, val)| Ok((key.as_str().to_owned(), input_value(val)?)))
            .collect::<Result<_>>()?,
    ))
}

#[derive(Clone)]
pub struct CodeWorker {
    pub security: Arc<crate::security::Security>,
    pub audit: Arc<crate::audit::Audit>,
    pub store: Arc<Store>,
    pub playlet: Playlet,
    pub services: Arc<crate::services::Services>,
    pub outbox: std::path::PathBuf,
}
impl CodeWorker {
    fn workload(&self, job: &Job, node: &str) -> Result<(crate::image::Workload, String)> {
        let name = job.job.as_str();
        if name == crate::image::RUNTIME || name == "python-script" {
            let (source, handle) = self.store.pinned_code(job.instance.as_str(), node, name)?;
            if name == crate::image::RUNTIME {
                return Ok((serde_json::from_str(&source)?, handle));
            }
            let mut task = self
                .services
                .aliases
                .get(name)
                .context("Missing Python image")?
                .clone();
            task.command.push(source);
            return Ok((task, handle));
        }
        Ok((
            self.services
                .aliases
                .get(name)
                .context("Missing service image")?
                .clone(),
            self.services
                .handles
                .get(name)
                .context("Missing image handle")?
                .clone(),
        ))
    }
    async fn execute(&self, job: &Job) -> Result<JobOutcome> {
        let (activity, _) = job
            .task
            .opened(&job.instance)
            .context("Invalid task instance")?;
        let binding = Binding::new(activity.node())?;
        let (task, handle) = self.workload(job, activity.node().as_str())?;
        let adapter = task.adapter.as_deref().unwrap_or_default();
        let worker = if adapter == "kimai-payroll" {
            self.services
                .payroll
                .as_ref()
                .context("Missing payroll policy")?
        } else if adapter == gha::process::JOB_TYPE {
            self.services.actions.as_ref().unwrap_or(&self.playlet)
        } else if adapter == crate::model::AGENT {
            self.services
                .agent
                .as_ref()
                .context("OpenCode image policy is unavailable")?
        } else {
            &self.playlet
        };
        let run = self.store.run(job.instance.as_str().parse()?)?;
        let publication = self.store.release(&run.model_id, run.version)?;
        let node = activity.node().as_str();
        let policy = crate::security::node_request(&publication.xml, node)?;
        let scope = crate::security::Scope {
            profile_digest: brando_crypto::sha256_hex(&serde_json::to_vec(
                &worker.policy_assignments()?,
            )?),
            image: task.image.clone(),
            model: run.model_id,
            version: run.version,
            node: node.into(),
            step: None,
            profile: worker.profile().into(),
        };
        let command = task.registered_command(&handle)?;
        let variables = match adapter {
            crate::model::AGENT => {
                let args = binding.arguments(&job.variables)?.unwrap_or_default();
                let mut vars = input_variables(&job.variables)?;
                let obj = vars.as_object_mut().context("Expected process variables")?;
                obj.remove(&format!("{}_input", activity.node().as_str()));
                if let Some(fields) = args["fields"].as_array() {
                    obj.retain(|key, _| fields.iter().any(|field| field.as_str() == Some(key)));
                }
                json!({"prompt":args["prompt"],"variables":vars})
            }
            gha::process::JOB_TYPE => {
                let mut plan = binding
                    .arguments(&job.variables)?
                    .context("Missing Actions plan")?;
                plan["job"] = crate::security::published_plan(&publication.xml, node)?;
                if let Some(key) = &self.services.artifact_key {
                    let id = job.instance.as_str();
                    let mac = brando_crypto::hmac_sha256(key.as_bytes(), id.as_bytes());
                    let signed: String = mac.iter().map(|b| format!("{b:02x}")).collect();
                    plan["run_id"] = json!(id);
                    plan["artifact_token"] = json!(signed);
                }
                plan
            }
            _ => {
                let mut vars = input_variables(&job.variables)?;
                let args = vars
                    .as_object_mut()
                    .context("Expected workflow variables")?;
                args.remove("_hackman_demo_round");
                if run.demo_round > 0 {
                    args.insert("_hackman_demo_round".into(), json!(run.demo_round));
                }
                vars
            }
        };
        let calls = dispatch_plan(adapter, scope, policy, variables)?;
        let outcome = self
            .dispatch(job, &binding, &command, worker, calls)
            .await?;
        if (adapter == "kimai-payroll" || crate::builtins::JOBS.contains(&adapter))
            && let JobOutcome::Completed { variables } = &outcome
        {
            return crate::builtins::complete(
                adapter,
                &self.outbox,
                binding.report(variables)?.context("Missing image report")?,
            );
        }
        Ok(outcome)
    }
    async fn dispatch(
        &self,
        job: &Job,
        binding: &Binding,
        command: &playlet::ImageCommand,
        worker: &Playlet,
        calls: Vec<Invocation>,
    ) -> Result<JobOutcome> {
        let profile = worker.policy_assignments()?;
        let total = calls.len();
        let mut checkpoint = None;
        let mut logs = String::new();
        let mut outcome = None;
        for (index, (scope, policy, variables)) in calls.into_iter().enumerate() {
            let (constraints, decision) = self.security.resolve(&scope, &profile, &policy)?;
            let prefix = scope
                .step
                .map_or_else(String::new, |i| format!("Step {} · ", i + 1));
            self.audit
                .record(job, &format!("{prefix}{decision}"), None, None);
            let admitted = worker.constrained(constraints)?;
            let invocation = playlet::Invocation::Image {
                command,
                variables: Some(&variables),
                workspace: playlet::Workspace {
                    restore: checkpoint.as_ref(),
                    capture: index + 1 < total,
                },
                progress: scope.step.is_some(),
            };
            let audit = self.audit.clone();
            let original = job.clone();
            let step_index = scope.step;
            let output = match admitted
                .invoke(
                    crate::image::RUNTIME,
                    job.task.as_str(),
                    invocation,
                    move |phase| {
                        audit.progress(&original, step_index, &prefix, phase);
                    },
                )
                .await
            {
                Ok(output) => output,
                Err(outcome) => return Ok(outcome),
            };
            checkpoint = output.checkpoint;
            let result = binding.completed(output.report);
            if total > 1
                && let JobOutcome::Completed { variables } = &result
                && let Some(done) =
                    append_step_report(binding, variables, &mut logs, index + 1 == total)?
            {
                return Ok(done);
            }
            outcome = Some(result);
        }
        outcome.context("Missing task result")
    }
}
fn append_step_report(
    binding: &Binding,
    variables: &niro::model::value::Variables,
    logs: &mut String,
    last: bool,
) -> Result<Option<JobOutcome>> {
    let report = binding
        .report(variables)?
        .context("Missing CI step report")?;
    if let Some(stdout) = report.outputs().get("stdout") {
        if !logs.is_empty() {
            logs.push('\n');
        }
        logs.push_str(stdout);
    }
    if last {
        let mut outputs = report.outputs().clone();
        let mut start = logs.len().saturating_sub(63000);
        while !logs.is_char_boundary(start) {
            start += 1;
        }
        outputs.insert("stdout".into(), logs[start..].to_owned());
        let combined = if let Some(reason) = report.failure_message() {
            playlet::Report::failure(reason.into(), outputs)?
        } else {
            playlet::Report::success(outputs)?
        };
        return Ok(Some(binding.completed(combined)));
    }
    Ok(None)
}
type Invocation = (crate::security::Scope, crate::security::Request, Value);
fn dispatch_plan(
    adapter: &str,
    scope: crate::security::Scope,
    policy: crate::security::Request,
    variables: Value,
) -> Result<Vec<Invocation>> {
    let mut calls = vec![];
    if adapter == gha::process::JOB_TYPE {
        let plan = &variables["job"];
        let policy = policy.with_env(&plan["env"])?;
        let steps = plan["steps"].as_array().context("Expected CI steps")?;
        ensure!(!steps.is_empty(), "CI job has no steps");
        for (i, step) in steps.iter().enumerate() {
            let mut input = variables.clone();
            input["job"]["steps"] = json!([step]);
            input["step_index"] = json!(i);
            input["save_state"] = json!(i + 1 < steps.len());
            let mut scope = scope.clone();
            scope.step = Some(i);
            calls.push((scope, policy.clone().with_env(&step["env"])?, input));
        }
    } else {
        calls.push((scope, policy, variables));
    }
    Ok(calls)
}
impl Worker for CodeWorker {
    fn work<'a>(&'a self, job: &'a Job) -> Working<'a> {
        Box::pin(async move {
            self.execute(job).await.unwrap_or_else(|e| {
                self.audit
                    .record(job, &format!("Dispatch refused: {e:#}"), None, None);
                eprintln!("Image task {} failed: {e:#}", job.task.as_str());
                JobOutcome::Failed {
                    code: niro::model::text::ErrorCode::new("STUDIO_IMAGE_TASK_FAILED")
                        .expect("static code"),
                }
            })
        })
    }
}
