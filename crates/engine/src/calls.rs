//! Resolve reusable workflows before persisting the executable job graph.
//! Each called job retains the caller's event and receives its own inputs and secret scope.
use crate::{
    permissions::Permissions,
    process::CompiledWorkflow,
    queue::{Dependency, Outcome},
    workflow::{JobSpec, Workflow},
};
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

type Inputs = BTreeMap<String, Value>;

#[derive(Clone, Debug)]
pub struct Call {
    reference: String,
    inputs: Inputs,
    secrets: Option<Value>,
}
impl Call {
    pub(crate) fn new(
        reference: &str,
        inputs: Option<&Value>,
        secrets: Option<&Value>,
    ) -> Result<Self> {
        Location::parse(reference, "owner/repo", "caller")?;
        let inputs = inputs
            .map(|v| serde_json::from_value(v.clone()))
            .transpose()?
            .unwrap_or_default();
        ensure!(
            secrets.is_none_or(|v| v == "inherit" || v.is_object()),
            "expected a secrets mapping or inherit"
        );
        Ok(Self {
            reference: reference.into(),
            inputs,
            secrets: secrets.cloned(),
        })
    }
}

#[derive(Clone, Debug, Ord, PartialOrd, Eq, PartialEq)]
pub struct Location {
    pub repository: String,
    pub file: String,
    pub revision: String,
}
impl Location {
    fn parse(reference: &str, repository: &str, revision: &str) -> Result<Self> {
        let (repo, file, rev) = if let Some(file) = reference.strip_prefix("./.github/workflows/") {
            (repository, file, revision)
        } else {
            let (path, rev) = reference
                .rsplit_once('@')
                .context("workflow requires a revision")?;
            let (repo, file) = path
                .split_once("/.github/workflows/")
                .context("invalid reusable workflow path")?;
            (repo, file, rev)
        };
        let part = |s: &str| {
            !s.is_empty()
                && s != "."
                && s != ".."
                && s.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
        };
        ensure!(
            crate::workflow::repository_parts(repo).is_some(),
            "invalid workflow repository"
        );
        ensure!(
            part(file) && (file.ends_with(".yml") || file.ends_with(".yaml")),
            "invalid workflow file"
        );
        ensure!(
            !rev.is_empty() && !rev.starts_with('-') && rev.split('/').all(part),
            "invalid workflow revision"
        );
        Ok(Self {
            repository: repo.into(),
            file: file.into(),
            revision: rev.into(),
        })
    }
}
pub trait Resolver: Sync {
    /// Resolvers with trusted forge membership information may authorize inter-repository inheritance.
    fn allows_secret_inheritance(&self, caller: &str, target: &str) -> Result<bool> {
        Ok(caller == target)
    }

    /// Fetch through a trusted forge, returning the immutable commit and the source at that commit.
    fn read(&self, location: &Location) -> impl Future<Output = Result<(String, String)>> + Send;
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Scope {
    #[serde(default)]
    pub display_name: String,
    pub repository: String,
    pub revision: String,
    pub file: String,
    /// None inherits the enclosing repository's secrets. Some(empty) passes none.
    pub secrets: Option<BTreeMap<String, String>>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Output {
    job: String,
    output: String,
}
#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct DependencyView {
    members: Vec<String>,
    exports: Option<BTreeMap<String, Vec<Output>>>,
}
impl DependencyView {
    fn sources(&self, output: &str) -> Vec<Output> {
        match &self.exports {
            Some(exports) => exports.get(output).cloned().unwrap_or_default(),
            None => self
                .members
                .iter()
                .map(|job| Output {
                    job: job.clone(),
                    output: output.into(),
                })
                .collect(),
        }
    }
    pub fn materialize(&self, needs: &BTreeMap<String, Dependency>) -> Dependency {
        let mut result: Option<Outcome> = None;
        let mut outputs = BTreeMap::new();
        for dep in self.members.iter().filter_map(|key| needs.get(key)) {
            result = Outcome::aggregate(result.into_iter().chain(dep.result));
            if self.exports.is_none() {
                outputs.extend(dep.outputs.clone());
            }
        }
        for (name, sources) in self.exports.iter().flatten() {
            let last = sources.iter().rev().find_map(|source| {
                needs
                    .get(&source.job)?
                    .outputs
                    .get(&source.output)
                    .filter(|v| !v.is_empty())
            });
            if let Some(value) = last {
                outputs.insert(name.clone(), value.clone());
            }
        }
        Dependency { result, outputs }
    }
}

#[derive(Clone, Default)]
struct Expansion {
    indices: BTreeSet<usize>,
    view: DependencyView,
}
impl Expansion {
    fn from_call(children: &BTreeMap<String, Self>, interface: &Value) -> Result<Self> {
        let mut result = Self::default();
        for child in children.values() {
            result.merge(child);
        }
        let mut outputs = BTreeMap::new();
        for (name, decl) in interface["outputs"].as_object().into_iter().flatten() {
            let expr =
                expression(&decl["value"]).context("expected a workflow output expression")?;
            let parts: Vec<_> = expr.split('.').collect();
            ensure!(
                parts.len() == 4 && parts[0] == "jobs" && parts[2] == "outputs",
                "unsupported workflow output expression {expr}"
            );
            let producer = children
                .get(parts[1])
                .context("workflow output references unknown job")?;
            outputs.insert(name.clone(), producer.view.sources(parts[3]));
        }
        result.view.exports = Some(outputs);
        Ok(result)
    }
    fn merge(&mut self, other: &Self) {
        self.indices.extend(&other.indices);
        self.view.members.extend(other.view.members.clone());
        if let Some(exports) = &other.view.exports {
            let all = self.view.exports.get_or_insert_with(BTreeMap::new);
            for (k, v) in exports {
                all.entry(k.clone()).or_default().extend(v.clone());
            }
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(default, rename_all = "kebab-case")]
pub struct CompileOptions {
    max_nested_reusable_workflows_depth: usize,
    max_job_limit: usize,
    max_file_size: usize,
    max_result_size: usize,
    max_depth: usize,
    permissions_policy: String,
}
impl Default for CompileOptions {
    fn default() -> Self {
        Self {
            max_nested_reusable_workflows_depth: 9,
            max_job_limit: 256,
            max_file_size: 1024 * 1024,
            max_result_size: 10 * 1024 * 1024,
            max_depth: 40,
            permissions_policy: "LimitedRead".into(),
        }
    }
}
fn string_bytes(s: &str) -> usize {
    26 + 2 * s.encode_utf16().count()
}
fn measure(value: &serde_yaml::Value, depth: usize, max: usize) -> Result<usize> {
    use serde_yaml::Value::*;
    let mut bytes = 24;
    match value {
        Mapping(map) => {
            ensure!(depth < max, "maximum object depth exceeded");
            for (k, v) in map {
                bytes += measure(k, depth + 1, max)? + measure(v, depth + 1, max)?;
            }
        }
        Sequence(seq) => {
            ensure!(depth < max, "maximum object depth exceeded");
            for v in seq {
                bytes += measure(v, depth + 1, max)?;
            }
        }
        Tagged(v) => return measure(&v.value, depth, max),
        String(s) => bytes += string_bytes(s),
        _ => {}
    }
    Ok(bytes)
}

impl CompileOptions {
    fn read_workflow(&self, source: &str, file: &str, used: &mut usize) -> Result<Workflow> {
        ensure!(
            source.encode_utf16().count() <= self.max_file_size,
            "workflow exceeds maximum file size"
        );
        // The upstream template reader charges 24 bytes per token and a UTF-16 string
        // allocation (26 bytes plus contents) for file names, strings and expressions.
        let doc: serde_yaml::Value = serde_yaml::from_str(source)?;
        *used += string_bytes(file) + measure(&doc, 0, self.max_depth)?;
        ensure!(
            *used <= self.max_result_size,
            "maximum workflow object size exceeded"
        );
        Workflow::parse(source)
    }
}

struct Compiler<'a, R> {
    resolver: &'a R,
    options: &'a CompileOptions,
    github: Value,
    planned: usize,
    template_bytes: usize,
    files: BTreeMap<Location, (String, String)>,
    jobs: Vec<JobSpec>,
    active: BTreeSet<Location>,
}

pub async fn compile(
    yaml: &str,
    event: &Value,
    resolver: &impl Resolver,
) -> Result<CompiledWorkflow> {
    compile_with_options(yaml, event, resolver, &CompileOptions::default()).await
}
pub async fn compile_with_options(
    yaml: &str,
    event: &Value,
    resolver: &impl Resolver,
    options: &CompileOptions,
) -> Result<CompiledWorkflow> {
    let mut template_bytes = 0;
    let workflow = options.read_workflow(
        yaml,
        event["workflow_path"]
            .as_str()
            .unwrap_or(".github/workflows/workflow.yml"),
        &mut template_bytes,
    )?;
    let mut github =
        crate::workflow::github_event_context(event, event["repo"].as_str().unwrap_or_default());
    github["workflow"] = workflow.name.as_deref().unwrap_or_default().into();
    let inputs =
        crate::process::dispatch_values(&workflow.on["workflow_dispatch"]["inputs"], event)?;
    let group = workflow
        .concurrency
        .as_ref()
        .map(|c| {
            c.resolve(&[
                ("github", &github),
                ("inputs", &serde_json::to_value(&inputs)?),
            ])
        })
        .transpose()?;
    let jobs = workflow.plan_with_context(&github, &inputs)?;
    ensure!(
        jobs.len() <= options.max_job_limit,
        "workflow exceeds job limit"
    );
    if jobs.iter().all(|job| job.call.is_none()) {
        return CompiledWorkflow::with_jobs(yaml, workflow, jobs, event, group);
    }
    let mut compiler = Compiler {
        resolver,
        options,
        github,
        planned: 0,
        template_bytes,
        files: BTreeMap::new(),
        jobs: Vec::new(),
        active: BTreeSet::new(),
    };
    let default = match options.permissions_policy.as_str() {
        "Write" => serde_json::json!("write-all"),
        "Read" => serde_json::json!("read-all"),
        "LimitedRead" => serde_json::json!({"contents":"read","packages":"read"}),
        policy => bail!("unsupported permissions policy {policy}"),
    };
    let allowed = Permissions::try_from(default)?;
    compiler
        .expand(
            jobs,
            event["repo"]
                .as_str()
                .context("workflow call requires a repository")?,
            event["sha"].as_str().unwrap_or(""),
            "",
            &inputs,
            None,
            &[],
            &allowed,
            &crate::job_condition::JobGate::always(),
        )
        .await?;
    CompiledWorkflow::with_jobs(yaml, workflow, compiler.jobs, event, group)
}

impl<R: Resolver> Compiler<'_, R> {
    async fn called_workflow(
        &mut self,
        reference: &str,
        repo: &str,
        rev: &str,
    ) -> Result<(Location, Workflow)> {
        if reference.starts_with("./") {
            ensure!(
                matches!(rev.len(), 40 | 64) && rev.bytes().all(|b| b.is_ascii_hexdigit()),
                "local workflow call requires the caller commit SHA"
            );
        }
        let target = Location::parse(reference, repo, rev)?;
        ensure!(
            self.active.len() < self.options.max_nested_reusable_workflows_depth,
            "reusable workflow nesting limit exceeded"
        );
        if !self.files.contains_key(&target) {
            ensure!(
                self.files.len() < 50,
                "too many reusable workflow references"
            );
            let source = self.resolver.read(&target).await?;
            self.files.insert(target.clone(), source);
        }
        let (sha, source) = self.files[&target].clone();
        let pinned = Location {
            revision: sha.clone(),
            ..target.clone()
        };
        ensure!(
            self.active.insert(pinned.clone()),
            "cyclic reusable workflow call"
        );
        let child = self.options.read_workflow(
            &source,
            &format!(
                "{}/.github/workflows/{}@{}",
                target.repository, target.file, sha
            ),
            &mut self.template_bytes,
        )?;

        ensure!(
            child.on == "workflow_call"
                || child.on.get("workflow_call").is_some()
                || child
                    .on
                    .as_array()
                    .is_some_and(|a| a.iter().any(|v| v == "workflow_call")),
            "called workflow must declare workflow_call"
        );
        Ok((pinned, child))
    }

    #[allow(clippy::too_many_arguments)]
    async fn expand(
        &mut self,
        jobs: Vec<JobSpec>,
        repo: &str,
        rev: &str,
        prefix: &str,
        inputs: &Inputs,
        scope: Option<&Scope>,
        before: &[usize],
        allowed: &Permissions,
        gate: &crate::job_condition::JobGate,
    ) -> Result<BTreeMap<String, Expansion>> {
        self.planned += jobs.len();
        ensure!(
            self.planned <= self.options.max_job_limit,
            "workflow exceeds expanded job limit"
        );
        let mut pending: BTreeMap<_, _> = jobs.into_iter().enumerate().collect();
        let mut finished = BTreeMap::<usize, (String, Expansion)>::new();
        let mut groups = BTreeMap::<String, Expansion>::new();
        while !pending.is_empty() {
            let index = *pending
                .iter()
                .find(|(_, j)| j.needs.iter().all(|i| finished.contains_key(i)))
                .context("cyclic job dependencies")?
                .0;
            let mut job = pending.remove(&index).unwrap();
            let permissions =
                allowed.resolve(job.requested_permissions.as_ref(), scope.is_some())?;
            let local = job.key.clone();
            let dependencies = bind_needs(&mut job, &finished, before, gate);
            let mut result = Expansion::default();
            if let Some(call) = job.call.take() {
                let (pinned, child) = self.called_workflow(&call.reference, repo, rev).await?;
                ensure!(
                    job.concurrency.is_none() && child.concurrency.is_none(),
                    "concurrency spanning a reusable workflow call requires a call scope"
                );
                let target = &pinned;
                let sha = &pinned.revision;
                permissions.resolve(child.permissions.as_ref(), true)?;
                let interface = &child.on["workflow_call"];
                let bound = bind_inputs(interface, &call.inputs, inputs, &job.matrix)?;
                let secrets = bind_secrets(
                    interface,
                    call.secrets.as_ref(),
                    scope,
                    self.resolver,
                    repo,
                    &target.repository,
                )?;
                let child_scope = Scope {
                    display_name: scope.map_or_else(
                        || job.name.clone(),
                        |parent| format!("{} / {}", parent.display_name, job.name),
                    ),
                    repository: target.repository.clone(),
                    revision: sha.clone(),
                    file: target.file.clone(),
                    secrets,
                };
                let child_prefix = format!("{prefix}{local}.{index}.");
                let children = Box::pin(self.expand(
                    child.plan_with_context(&self.github, &bound)?,
                    &target.repository,
                    sha,
                    &child_prefix,
                    &bound,
                    Some(&child_scope),
                    &job.needs,
                    &permissions,
                    &job.condition,
                ))
                .await?;
                result = Expansion::from_call(&children, interface)?;
                self.active.remove(&pinned);
            } else {
                ensure!(self.jobs.len() < 256, "expanded workflow exceeds 256 jobs");
                bind_call_scope(&mut job, scope, prefix)?;
                job.id_token = permissions.permits_oidc();
                job.dependencies =
                    Some(dependencies.into_iter().map(|(k, v)| (k, v.view)).collect());
                job.key = format!("{prefix}{local}");
                result.indices.insert(self.jobs.len());
                result.view.members.push(job.key.clone());
                self.jobs.push(job);
            }
            groups.entry(local.clone()).or_default().merge(&result);
            finished.insert(index, (local, result));
        }
        Ok(groups)
    }
}
fn bind_call_scope(job: &mut JobSpec, scope: Option<&Scope>, prefix: &str) -> Result<()> {
    if let Some(scope) = scope {
        ensure!(
            job.agent.is_none(),
            "agent calls do not implement reusable workflow secret scoping"
        );
        job.call_scope = Some(scope.clone());
        job.name = format!("{} / {}", scope.display_name, job.name);
        if let Some(group) = &mut job.strategy {
            group.key = format!("{prefix}{}", group.key);
        }
    }
    Ok(())
}

// Rebase dependencies into the expanded graph before applying the caller's gate.
fn bind_needs(
    job: &mut JobSpec,
    finished: &BTreeMap<usize, (String, Expansion)>,
    before: &[usize],
    gate: &crate::job_condition::JobGate,
) -> BTreeMap<String, Expansion> {
    let mut dependencies = BTreeMap::<String, Expansion>::new();
    for i in &job.needs {
        let (name, dep) = &finished[i];
        dependencies.entry(name.clone()).or_default().merge(dep);
    }
    job.needs = dependencies
        .values()
        .flat_map(|e| e.indices.iter().copied())
        .collect();
    if job.needs.is_empty() {
        job.needs.extend(before);
    }
    job.needs.sort_unstable();
    job.needs.dedup();
    job.condition = job
        .condition
        .rebase(&|i| finished[&i].1.indices.clone())
        .and(gate);
    dependencies
}
fn expression(value: &Value) -> Option<&str> {
    value
        .as_str()?
        .trim()
        .strip_prefix("${{")?
        .strip_suffix("}}")
        .map(str::trim)
}
fn bind_inputs(
    schema: &Value,
    supplied: &Inputs,
    parent: &Inputs,
    matrix: &Inputs,
) -> Result<Inputs> {
    let mut inputs = Inputs::new();
    for key in supplied.keys() {
        ensure!(
            schema["inputs"].get(key).is_some(),
            "unknown workflow input {key}"
        );
    }
    for (key, decl) in schema["inputs"].as_object().into_iter().flatten() {
        let kind = decl["type"].as_str().context("missing input type")?;
        let value = supplied.get(key).or_else(|| decl.get("default"));
        ensure!(
            value.is_some() || decl["required"] != true,
            "required workflow input {key} missing"
        );
        let mut value = value.cloned().unwrap_or_else(|| match kind {
            "boolean" => false.into(),
            "number" => 0.into(),
            _ => "".into(),
        });
        if let Some(expr) = expression(&value) {
            let (ctx, name) = expr
                .split_once('.')
                .context("unsupported workflow input expression")?;
            let source = match ctx {
                "inputs" => parent,
                "matrix" => matrix,
                _ => bail!("unsupported workflow input context {ctx}"),
            };
            value = source
                .get(name)
                .context("unknown workflow input binding")?
                .clone();
        } else {
            ensure!(
                !value.as_str().is_some_and(|s| s.contains("${{")),
                "unsupported workflow input interpolation"
            );
        }
        if kind == "string" && !value.is_array() && !value.is_object() {
            value = crate::workflow::scalar(&value).into();
        }
        ensure!(
            match kind {
                "string" => value.is_string(),
                "boolean" => value.is_boolean(),
                "number" => value.is_number(),
                _ => false,
            },
            "incorrect type for workflow input {key}"
        );
        inputs.insert(key.clone(), value);
    }
    Ok(inputs)
}
fn bind_secrets(
    schema: &Value,
    passed: Option<&Value>,
    parent: Option<&Scope>,
    resolver: &impl Resolver,
    caller: &str,
    target: &str,
) -> Result<Option<BTreeMap<String, String>>> {
    if passed.is_some_and(|v| v == "inherit") {
        ensure!(
            resolver.allows_secret_inheritance(caller, target)?,
            "secret inheritance requires the same forge and organization or enterprise"
        );
        return Ok(parent.and_then(|s| s.secrets.clone()));
    }
    let mut out = BTreeMap::new();
    let declarations = &schema["secrets"];
    for (key, val) in passed.and_then(Value::as_object).into_iter().flatten() {
        ensure!(
            declarations.get(key).is_some(),
            "undeclared workflow secret {key}"
        );
        let name = expression(val)
            .and_then(|expr| expr.strip_prefix("secrets."))
            .context("expected a named secret binding")?;
        if let Some(allowed) = parent.and_then(|s| s.secrets.as_ref()) {
            if let Some(origin) = allowed.get(name) {
                out.insert(key.clone(), origin.clone());
            }
        } else {
            out.insert(key.clone(), name.to_owned());
        }
    }
    for (key, decl) in declarations.as_object().into_iter().flatten() {
        ensure!(
            decl["required"] != true || out.contains_key(key),
            "required workflow secret {key} missing"
        );
    }
    Ok(Some(out))
}
