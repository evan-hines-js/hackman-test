use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

type Map = BTreeMap<String, Value>;

/// Event fields shared by job planning and the runner's GitHub context.
pub fn github_event_context(event: &Value, repository: &str) -> Value {
    let reference = event["ref"].as_str().unwrap_or("refs/heads/main");
    let short_ref = reference
        .strip_prefix("refs/heads/")
        .or_else(|| reference.strip_prefix("refs/tags/"));
    json!({
        "event": event.get("github_event").unwrap_or(event),
        "event_name": event["name"].as_str().unwrap_or("push"),
        "repository": repository,
        "repository_owner": repository.split('/').next(),
        "ref": reference, "ref_name": short_ref.unwrap_or(reference),
        "ref_type": if reference.starts_with("refs/tags/") { "tag" } else { "branch" },
        "sha": event["sha"], "actor": event["actor"],
        "server_url": event["server_url"].as_str().unwrap_or("https://github.com"),
    })
}

/// Split the next Actions interpolation, preserving braces inside quoted expression strings.
pub fn next_interpolation(source: &str) -> Result<Option<(&str, &str, &str)>> {
    let Some((literal, rest)) = source.split_once("${{") else {
        return Ok(None);
    };
    let mut quoted = false;
    for (index, ch) in rest.char_indices() {
        if ch == '\'' {
            quoted = !quoted;
        } else if !quoted && rest[index..].starts_with("}}") {
            let expression = rest[..index].trim();
            ensure!(!expression.is_empty(), "empty Actions expression");
            return Ok(Some((literal, expression, &rest[index + 2..])));
        }
    }
    anyhow::bail!("unterminated Actions expression")
}

/// Compile Actions template syntax to the expression understood by both planning and runners.
pub fn template_expression(source: &str) -> Result<Option<std::borrow::Cow<'_, str>>> {
    let mut rest = source;
    let mut format = String::new();
    let mut args = Vec::new();
    while let Some((literal, expr, suffix)) = next_interpolation(rest)? {
        if literal.is_empty() && args.is_empty() && suffix.is_empty() {
            return Ok(Some(expr.into()));
        }
        format.push_str(&escape(literal));
        format.push_str(&format!("{{{}}}", args.len()));
        args.push(expr);
        rest = suffix;
    }
    if args.is_empty() {
        return Ok(None);
    }
    format.push_str(&escape(rest));
    Ok(Some(
        format!("format('{format}', {})", args.join(", ")).into(),
    ))
}
fn escape(s: &str) -> String {
    s.replace('\'', "''").replace('{', "{{").replace('}', "}}")
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub struct Step {
    pub name: Option<String>,
    pub id: Option<String>,
    #[serde(flatten)]
    pub operation: StepOperation,
    #[serde(default)]
    pub env: Map,
    #[serde(rename = "if")]
    pub condition: Option<Value>,
    #[serde(default)]
    pub continue_on_error: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_minutes: Option<std::num::NonZeroU32>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(untagged, rename_all_fields = "kebab-case", deny_unknown_fields)]
pub enum StepOperation {
    Run {
        run: String,
        working_directory: Option<String>,
        shell: Option<String>,
    },
    Uses {
        uses: String,
        #[serde(default)]
        with: Map,
    },
}

impl Step {
    pub fn display_name(&self) -> std::borrow::Cow<'_, str> {
        if let Some(name) = &self.name {
            return name.as_str().into();
        }
        match &self.operation {
            StepOperation::Uses { uses, .. } => uses.as_str().into(),
            StepOperation::Run { run, .. } => {
                format!("Run {}", run.lines().next().unwrap_or_default()).into()
            }
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
struct Job {
    #[serde(default)]
    name: Option<String>,
    needs: Option<Strings>,
    #[serde(rename = "if")]
    condition: Option<Value>,
    runs_on: Option<RunsOn>,
    container: Option<ContainerSpec>,
    #[serde(default)]
    services: BTreeMap<String, ContainerSpec>,
    #[serde(default)]
    steps: Vec<Step>,
    agent: Option<brokkr_agent::AgentTask>,
    uses: Option<String>,
    with: Option<Value>,
    secrets: Option<Value>,
    strategy: Option<Strategy>,
    #[serde(default)]
    outputs: Map,
    #[serde(default)]
    env: Map,
    defaults: Option<Defaults>,
    permissions: Option<crate::permissions::Permissions>,
    timeout_minutes: Option<JobTimeout>,
    cancel_timeout_minutes: Option<JobTimeout>,
    continue_on_error: Option<Value>,
}
#[derive(Deserialize)]
#[serde(untagged)]
enum JobTimeout {
    Minutes(f64),
    Template(String),
}

impl JobTimeout {
    fn seconds(&self, matrix: &Map, github: &Value) -> Result<std::num::NonZeroU32> {
        let minutes = self.minutes(matrix, github)?;
        ensure!(
            minutes.is_finite() && minutes > 0. && minutes <= 43200.,
            "invalid timeout"
        );
        std::num::NonZeroU32::new((minutes * 60.).ceil() as u32)
            .ok_or_else(|| anyhow::anyhow!("empty timeout"))
    }

    fn minutes(&self, matrix: &Map, github: &Value) -> Result<f64> {
        match self {
            Self::Minutes(value) => Ok(*value),
            Self::Template(template) => Ok(job_text(template, matrix, github)?.parse()?),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ContainerSpec {
    Image(String),
    Definition(ContainerDefinition),
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ContainerDefinition {
    image: String,
    #[serde(default, skip_serializing_if = "Map::is_empty")]
    env: Map,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    ports: Vec<ContainerPort>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    volumes: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    options: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    credentials: Option<RegistryCredentials>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(untagged)]
enum ContainerPort {
    Number(u16),
    Mapping(String),
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct RegistryCredentials {
    username: String,
    password: String,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Strings {
    One(String),
    Many(Vec<String>),
}
#[derive(Deserialize)]
#[serde(untagged, deny_unknown_fields)]
enum RunsOn {
    Labels(Strings),
    Group {
        group: String,
        labels: Option<Strings>,
    },
}

impl RunsOn {
    fn resolve(
        &self,
        matrix: &Map,
        github: &Value,
    ) -> Result<(Option<crate::runner_group::Selector>, Vec<String>)> {
        let (group, labels) = match self {
            Self::Labels(labels) => (None, Some(labels)),
            Self::Group { group, labels } => (
                Some(crate::runner_group::Selector::parse(&job_text(
                    group, matrix, github,
                )?)?),
                labels.as_ref(),
            ),
        };
        let labels = labels
            .into_iter()
            .flat_map(Strings::list)
            .map(|label| job_text(label, matrix, github))
            .collect::<Result<_>>()?;
        Ok((group, labels))
    }
}

impl Strings {
    fn list(&self) -> &[String] {
        match self {
            Self::One(s) => std::slice::from_ref(s),
            Self::Many(v) => v,
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Strategy {
    matrix: Map,
    #[serde(rename = "fail-fast")]
    fail_fast: Option<bool>,
    #[serde(rename = "max-parallel")]
    parallel: Option<std::num::NonZeroU32>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Defaults {
    run: BTreeMap<String, String>,
}

#[derive(Deserialize)]
#[serde(untagged, deny_unknown_fields, rename_all_fields = "kebab-case")]
pub(crate) enum Concurrency {
    Group(String),
    Options {
        group: String,
        #[serde(default)]
        cancel_in_progress: bool,
    },
}

impl Concurrency {
    pub(crate) fn resolve(
        &self,
        event: &Value,
        workflow: &str,
        inputs: &Map,
    ) -> Result<crate::queue::RunGroup> {
        let (source, replace) = match self {
            Self::Group(group) => (group, false),
            Self::Options {
                group,
                cancel_in_progress,
            } => (group, *cancel_in_progress),
        };
        let repo = event["repo"]
            .as_str()
            .ok_or_else(|| anyhow::anyhow!("concurrency requires a repository"))?;
        let mut rest = source.as_str();
        let mut key = String::new();
        while let Some((text, expression)) = rest.split_once("${{") {
            key.push_str(text);
            let (expression, remaining) = expression
                .split_once("}}")
                .ok_or_else(|| anyhow::anyhow!("unclosed concurrency expression"))?;
            let expression = expression.trim();
            let val = match expression {
                "github.workflow" => workflow.into(),
                "github.repository" => repo.into(),
                "github.ref" | "github.sha" | "github.actor" => scalar(&event[&expression[7..]]),
                _ if expression.starts_with("inputs.") => {
                    inputs.get(&expression[7..]).map(scalar).unwrap_or_default()
                }
                _ => anyhow::bail!("unsupported concurrency expression {expression}"),
            };
            key.push_str(&val);
            rest = remaining;
        }
        key.push_str(rest);
        ensure!(!key.is_empty(), "empty concurrency group");
        Ok(crate::queue::RunGroup {
            repository: repo.to_lowercase(),
            name: key.to_lowercase(),
            replace,
            order: 0,
        })
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Workflow {
    pub name: Option<String>,
    #[serde(rename = "description")]
    _description: Option<String>,
    pub(crate) concurrency: Option<Concurrency>,
    #[serde(default)]
    pub on: Value,
    #[serde(default)]
    env: Map,
    defaults: Option<Defaults>,
    pub(crate) permissions: Option<crate::permissions::Permissions>,
    jobs: BTreeMap<String, Job>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JobSpec {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<brokkr_agent::AgentTask>,
    #[serde(skip)]
    pub(crate) call: Option<crate::calls::Call>,
    #[serde(skip)]
    pub(crate) requested_permissions: Option<crate::permissions::Permissions>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub call_scope: Option<crate::calls::Scope>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dependencies: Option<BTreeMap<String, crate::calls::DependencyView>>,
    pub key: String,
    pub name: String,
    pub needs: Vec<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub condition: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub container: Option<ContainerSpec>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub services: BTreeMap<String, ContainerSpec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runner_group: Option<crate::runner_group::Selector>,
    pub labels: Vec<String>,
    pub matrix: Map,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub strategy: Option<MatrixGroup>,
    #[serde(default, skip_serializing_if = "Map::is_empty")]
    pub inputs: Map,
    pub steps: Vec<Step>,
    pub env: Map,
    pub defaults: BTreeMap<String, String>,
    pub outputs: Map,
    pub id_token: bool,
    pub timeout_seconds: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cancel_grace_seconds: Option<std::num::NonZeroU32>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub continue_on_error: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, held_size::HeldSize)]
pub struct MatrixGroup {
    pub key: String,
    pub index: usize,
    pub total: usize,
    pub parallel: usize,
    pub fail_fast: bool,
}

impl Job {
    fn is_call(&self) -> bool {
        self.uses.as_deref().is_some_and(|r| r != "brokkr/agent@v1")
    }
    fn agent_task(&self) -> Result<Option<brokkr_agent::AgentTask>> {
        if self.is_call() {
            return Ok(None);
        }
        ensure!(
            self.secrets.is_none(),
            "job secrets require a reusable workflow"
        );
        let task = match (&self.agent, self.uses.as_deref(), &self.with) {
            (None, None, None) => return Ok(None),
            (Some(task), None, None) => task.clone(),
            (None, Some("brokkr/agent@v1"), Some(inputs)) => {
                serde_json::from_value(inputs.clone())?
            }
            _ => anyhow::bail!("expected agent or uses: brokkr/agent@v1 with task inputs"),
        };
        task.validate()?;
        ensure!(
            self.steps.is_empty()
                && self.container.is_none()
                && self.services.is_empty()
                && self.runs_on.is_none()
                && self.outputs.is_empty()
                && self.env.is_empty()
                && self.strategy.is_none()
                && self.defaults.is_none()
                && self.permissions.is_none(),
            "agent tasks accept name, needs, and timeout-minutes"
        );
        if let Some(source) = &task.context {
            ensure!(
                self.needs
                    .as_ref()
                    .is_some_and(|n| n.list().contains(&source.job)),
                "agent context must name a direct dependency"
            );
        }
        Ok(Some(task))
    }
}

/// The two path components shared by action and reusable-workflow references.
pub fn repository_parts(full: &str) -> Option<(&str, &str)> {
    let (owner, repo) = full.split_once('/')?;
    [owner, repo]
        .iter()
        .all(|p| {
            !p.is_empty()
                && !matches!(*p, "." | "..")
                && p.bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
        })
        .then_some((owner, repo))
}

fn validate_id(id: &str, seen: &mut BTreeSet<String>) -> Result<()> {
    let valid = id.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
        && !id.starts_with("__")
        && id
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_');
    ensure!(valid, "invalid workflow identifier {id}");
    ensure!(
        seen.insert(id.to_ascii_lowercase()),
        "duplicate workflow identifier {id}"
    );
    Ok(())
}

// Validate the interface before a workflow is admitted, even if this run was
// triggered by a different event. Dispatch values are bound later at submission.
fn validate_event_interfaces(on: &Value) -> Result<()> {
    let Some(events) = on.as_object() else {
        return Ok(());
    };
    for (event, configuration) in events {
        let callable = event == "workflow_call";
        let dispatch = event == "workflow_dispatch";
        if !(callable || dispatch) {
            ensure!(
                configuration.get("inputs").is_none(),
                "{event} cannot declare inputs"
            );
            continue;
        }
        if configuration.is_null() {
            continue;
        }
        let sections = configuration
            .as_object()
            .ok_or_else(|| anyhow::anyhow!("{event} requires a mapping"))?;
        validate_interface_sections(event, sections)?;
    }
    Ok(())
}

fn validate_interface_sections(
    event: &str,
    sections: &serde_json::Map<String, Value>,
) -> Result<()> {
    let callable = event == "workflow_call";
    let dispatch = event == "workflow_dispatch";
    for (section, definitions) in sections {
        let allowed: &[&str] = match section.as_str() {
            "inputs" if callable => &["type", "default", "description", "required"],
            "inputs" => &["type", "default", "description", "required", "options"],
            "secrets" if callable => &["description", "required"],
            "outputs" if callable => &["description", "value"],
            _ if dispatch => continue,
            _ => anyhow::bail!("unknown {event} property {section}"),
        };
        if dispatch && definitions.is_null() {
            continue;
        }
        let definitions = definitions
            .as_object()
            .ok_or_else(|| anyhow::anyhow!("{event}.{section} requires a mapping"))?;
        for (name, declaration) in definitions {
            if (dispatch || section == "secrets") && declaration.is_null() {
                continue;
            }
            let fields = declaration
                .as_object()
                .ok_or_else(|| anyhow::anyhow!("{event}.{section}.{name} requires a mapping"))?;
            for key in fields.keys() {
                ensure!(
                    allowed.contains(&key.as_str()),
                    "unknown {event}.{section}.{name} property {key}"
                );
            }
            if section == "inputs" {
                let kind = fields.get("type").and_then(Value::as_str);
                ensure!(
                    matches!(kind, Some("boolean" | "number" | "string"))
                        || (dispatch
                            && (matches!(kind, Some("choice" | "environment"))
                                || !fields.contains_key("type"))),
                    "invalid or missing type for {event} input {name}"
                );
            }
            if section == "outputs" {
                ensure!(
                    fields.get("value").is_some_and(Value::is_string),
                    "workflow_call output {name} requires a value"
                );
            }
        }
    }
    Ok(())
}

fn validate_step_expressions(source: &str, bare_condition: bool) -> Result<()> {
    use github_actions_expressions::Expr;
    if bare_condition && !source.contains("${{") && !source.trim().is_empty() {
        Expr::parse(source.trim())?;
        return Ok(());
    }
    let mut remaining = source;
    while let Some((_, expression, suffix)) = next_interpolation(remaining)? {
        Expr::parse(expression)?;
        remaining = suffix;
    }
    Ok(())
}

fn validate_steps(steps: &[Step]) -> Result<()> {
    static REMOTE_ACTION: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"^[^/@:]+/[^/@:]+(?:/[^@]+)?@[^@]+$").unwrap()
    });
    let mut step_ids = BTreeSet::new();
    for step in steps {
        if let Some(id) = &step.id {
            validate_id(id, &mut step_ids)?;
        }
        if let StepOperation::Uses {
            uses: reference, ..
        } = &step.operation
        {
            let local = reference.strip_prefix("./").is_some_and(|p| !p.is_empty());
            let image = reference.strip_prefix("docker://").is_some_and(|p| {
                !p.is_empty() && !p.starts_with('-') && !p.contains(char::is_whitespace)
            });
            ensure!(
                local || image || REMOTE_ACTION.is_match(reference),
                "invalid action reference {reference}"
            );
        }
        if let Some(condition) = step.condition.as_ref().and_then(Value::as_str) {
            validate_step_expressions(condition, true)?;
        }
        if let StepOperation::Run { run: script, .. } = &step.operation {
            ensure!(
                script.encode_utf16().count() <= 21000,
                "step script exceeds 21000 characters"
            );
            validate_step_expressions(script, false)?;
        }
    }
    Ok(())
}

impl Workflow {
    pub fn parse(yaml: &str) -> Result<Self> {
        crate::yaml_tags::validate(yaml)?;
        Ok(serde_yaml::from_str(yaml)?)
    }

    pub fn plan(&self) -> Result<Vec<JobSpec>> {
        self.plan_with_context(&Value::Null)
    }

    pub(crate) fn plan_with_context(&self, github: &Value) -> Result<Vec<JobSpec>> {
        ensure!(!self.jobs.is_empty(), "workflow has no jobs");
        validate_event_interfaces(&self.on)?;
        let mut specs = Vec::new();
        let mut groups = BTreeMap::new();
        let mut job_ids = BTreeSet::new();
        for (key, job) in &self.jobs {
            validate_id(key, &mut job_ids)?;
            validate_steps(&job.steps)?;
            if !job.is_call() && job.agent_task()?.is_none() {
                ensure!(
                    job.runs_on.is_some() && !job.steps.is_empty(),
                    "{key}: job requires runs-on and steps"
                );
            }
            let matrix = combinations(job.strategy.as_ref())?;
            let first = specs.len();
            ensure!(first + matrix.len() <= 256, "workflow exceeds 256 jobs");
            let total = matrix.len();
            for (index, values) in matrix.into_iter().enumerate() {
                let mut spec = self.spec(key, job, values, github)?;
                spec.strategy = job.strategy.as_ref().map(|strategy| MatrixGroup {
                    key: key.clone(),
                    index,
                    total,
                    parallel: strategy.parallel.map_or(total, |n| n.get() as usize),
                    fail_fast: strategy.fail_fast.unwrap_or(true),
                });
                specs.push(spec);
            }
            groups.insert(key.clone(), first..specs.len());
        }
        for spec in &mut specs {
            let Some(needs) = &self.jobs[&spec.key].needs else {
                continue;
            };
            for name in needs.list() {
                let indices = groups
                    .get(name)
                    .ok_or_else(|| anyhow::anyhow!("{} needs unknown job {name}", spec.key))?;
                spec.needs.extend(indices.clone());
            }
            spec.needs.sort_unstable();
            spec.needs.dedup();
        }
        check_graph(&specs)?;
        Ok(specs)
    }

    fn spec(&self, key: &str, job: &Job, matrix: Map, github: &Value) -> Result<JobSpec> {
        let mut env = self.env.clone();
        env.extend(job.env.clone());
        let mut defaults = BTreeMap::new();
        for level in [self.defaults.as_ref(), job.defaults.as_ref()]
            .into_iter()
            .flatten()
        {
            defaults.extend(level.run.clone());
        }
        let base = job.name.as_deref().unwrap_or(key);
        let name = if base.contains("${{") {
            job_text(base, &matrix, github)?
        } else if matrix.is_empty() {
            base.into()
        } else {
            format!(
                "{base} ({})",
                matrix.values().map(scalar).collect::<Vec<_>>().join(", ")
            )
        };
        let perm = job.permissions.as_ref().or(self.permissions.as_ref());
        let resolve_timeout = |limit: &Option<JobTimeout>| {
            limit
                .as_ref()
                .map(|value| value.seconds(&matrix, github))
                .transpose()
        };
        let timeout_seconds =
            resolve_timeout(&job.timeout_minutes)?.map_or(21600, |seconds| seconds.get());
        let cancel_grace_seconds = resolve_timeout(&job.cancel_timeout_minutes)?;
        let (runner_group, labels) = job
            .runs_on
            .as_ref()
            .map(|r| r.resolve(&matrix, github))
            .transpose()?
            .unwrap_or_default();
        Ok(JobSpec {
            agent: job.agent_task()?,
            call: if job.is_call() {
                ensure!(
                    job.agent.is_none()
                        && job.runs_on.is_none()
                        && job.steps.is_empty()
                        && job.env.is_empty()
                        && job.outputs.is_empty()
                        && job.defaults.is_none()
                        && job.container.is_none()
                        && job.services.is_empty()
                        && job.timeout_minutes.is_none()
                        && job.cancel_timeout_minutes.is_none()
                        && job.continue_on_error.is_none(),
                    "a workflow call cannot also declare a runner job"
                );
                Some(crate::calls::Call::new(
                    job.uses.as_deref().unwrap(),
                    job.with.as_ref(),
                    job.secrets.as_ref(),
                )?)
            } else {
                None
            },
            requested_permissions: perm.cloned(),
            call_scope: None,
            dependencies: None,
            key: key.into(),
            name,
            needs: vec![],
            condition: crate::job_condition::condition(job.condition.as_ref(), github)?,
            container: job.container.clone(),
            services: job.services.clone(),
            runner_group,
            labels,
            strategy: None,
            continue_on_error: job.continue_on_error.as_ref().map_or(Ok(false), |v| {
                crate::job_condition::boolean_setting(v, github, &json!(matrix))
            })?,
            matrix,
            inputs: Map::new(),
            steps: job.steps.clone(),
            env,
            defaults,
            outputs: job.outputs.clone(),
            id_token: perm.is_some_and(crate::permissions::Permissions::permits_oidc),
            timeout_seconds: u64::from(timeout_seconds),
            cancel_grace_seconds,
        })
    }

    pub fn matches(&self, event: &Value) -> Result<bool> {
        let name = event["name"].as_str().unwrap_or("");
        let filter = match &self.on {
            Value::String(s) => return Ok(s == name),
            Value::Array(xs) => return Ok(xs.contains(&json!(name))),
            Value::Object(map) => match map.get(name) {
                Some(v) => v,
                None => return Ok(false),
            },
            _ => return Ok(false),
        };
        if let Some(types) = filter.get("types")
            && !strings(types).contains(&event["action"].as_str().unwrap_or(""))
        {
            return Ok(false);
        }
        let reference = event["ref"].as_str().unwrap_or("");
        let branch = match name {
            "push" if reference.starts_with("refs/tags/") => {
                return matches_ref(
                    filter,
                    "tags",
                    "branches",
                    reference.trim_start_matches("refs/tags/"),
                );
            }
            "push" => reference.strip_prefix("refs/heads/").unwrap_or(reference),
            "pull_request" | "pull_request_target" => {
                event["pull_request"]["base"]["ref"].as_str().unwrap_or("")
            }
            "workflow_run" => event["workflow_run"]["head_branch"].as_str().unwrap_or(""),
            _ => return Ok(true),
        };
        if !matches_ref(filter, "branches", "tags", branch)? {
            return Ok(false);
        }
        if filter.get("paths").is_none() && filter.get("paths-ignore").is_none() {
            return Ok(true);
        }
        let files = strings(&event["changed_files"]);
        let include = patterns(filter.get("paths"))?;
        let ignore = patterns(filter.get("paths-ignore"))?;
        Ok(files.iter().any(|file| {
            matches_patterns(&include, file, true) && !matches_patterns(&ignore, file, false)
        }))
    }
}

fn strings(value: &Value) -> Vec<&str> {
    match value {
        Value::Array(xs) => xs.iter().filter_map(Value::as_str).collect(),
        Value::String(s) => vec![s],
        _ => vec![],
    }
}

fn matches_ref(filter: &Value, kind: &str, other: &str, reference: &str) -> Result<bool> {
    let include = filter.get(kind);
    let ignore = filter.get(format!("{kind}-ignore"));
    if include.is_none() && ignore.is_none() {
        return Ok(filter.get(other).is_none() && filter.get(format!("{other}-ignore")).is_none());
    }
    Ok(matches_patterns(&patterns(include)?, reference, true)
        && !matches_patterns(&patterns(ignore)?, reference, false))
}

fn matches_patterns(patterns: &[(bool, regex::Regex)], value: &str, when_empty: bool) -> bool {
    if patterns.is_empty() {
        return when_empty;
    }
    patterns
        .iter()
        .rev()
        .find(|(_, pattern)| pattern.is_match(value))
        .is_some_and(|(include, _)| *include)
}

fn patterns(filter: Option<&Value>) -> Result<Vec<(bool, regex::Regex)>> {
    let mut compiled = Vec::new();
    for s in filter.into_iter().flat_map(strings) {
        let pattern = s.strip_prefix('!').unwrap_or(s);
        compiled.push((!s.starts_with('!'), compile_pattern(pattern)?));
    }
    Ok(compiled)
}

fn compile_pattern(pattern: &str) -> Result<regex::Regex> {
    let mut re = String::from(r"(?s)\A");
    let mut chars = pattern.chars().peekable();
    let mut repeatable = false;
    while let Some(c) = chars.next() {
        match c {
            '*' if chars.next_if_eq(&'*').is_some() => {
                if chars.next_if_eq(&'/').is_some() {
                    re.push_str("(?:.*/)?");
                } else {
                    re.push_str(".*");
                }
            }
            '*' => re.push_str("[^/]*"),
            '?' | '+' => {
                ensure!(repeatable, "filter quantifier needs a preceding character");
                re.push(c);
            }
            '[' => {
                static CLASS: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
                    regex::Regex::new(r"\A(?:[a-z]-[a-z]|[A-Z]-[A-Z]|[0-9]-[0-9]|[a-zA-Z0-9])+\z")
                        .unwrap()
                });
                let mut class = String::new();
                loop {
                    match chars.next() {
                        Some(']') => break,
                        Some(ch) => class.push(ch),
                        None => anyhow::bail!("unterminated Actions filter class"),
                    }
                }
                ensure!(CLASS.is_match(&class), "invalid Actions filter class");
                re.push('[');
                re.push_str(&class);
                re.push(']');
            }
            '\\' => {
                let literal = chars
                    .next()
                    .ok_or_else(|| anyhow::anyhow!("incomplete filter escape"))?;
                re.push_str(&regex::escape(&literal.to_string()));
            }
            _ => re.push_str(&regex::escape(&c.to_string())),
        }
        repeatable = !matches!(c, '*' | '+' | '?');
    }
    Ok(regex::Regex::new(&(re + r"\z"))?)
}

pub fn scalar(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Null => String::new(),
        _ => v.to_string(),
    }
}
fn job_text(source: &str, matrix: &Map, github: &Value) -> Result<String> {
    let mut rendered = String::new();
    let mut rest = source;
    while let Some((prefix, expr, suffix)) = next_interpolation(rest)? {
        rendered.push_str(prefix);
        let value = if let Some(axis) = expr.strip_prefix("matrix.") {
            matrix.get(axis)
        } else if let Some(field) = expr.strip_prefix("github.") {
            ensure!(
                github.is_object(),
                "job expression {expr} requires an event"
            );
            let mut parts = field.split('.');
            let key = parts.next().unwrap_or_default();
            let root = github
                .get(key)
                .ok_or_else(|| anyhow::anyhow!("GitHub field {key} unavailable during planning"))?;
            parts.try_fold(root, |node, part| node.get(part))
        } else {
            anyhow::bail!("unsupported job expression {expr}");
        };
        if let Some(value) = value {
            rendered.push_str(&scalar(value));
        }
        rest = suffix;
    }
    rendered.push_str(rest);
    Ok(rendered)
}

fn combinations(strategy: Option<&Strategy>) -> Result<Vec<Map>> {
    let mut rows = vec![Map::new()];
    let Some(strategy) = strategy else {
        return Ok(rows);
    };
    for (axis, vs) in &strategy.matrix {
        if matches!(axis.as_str(), "include" | "exclude") {
            continue;
        }
        let vs = vs
            .as_array()
            .ok_or_else(|| anyhow::anyhow!("matrix {axis} must be an array"))?;
        ensure!(
            !vs.is_empty() && rows.len().saturating_mul(vs.len()) <= 256,
            "empty or oversized matrix"
        );
        rows = rows
            .into_iter()
            .flat_map(|row| {
                vs.iter().map(move |v| {
                    let mut next = row.clone();
                    next.insert(axis.clone(), v.clone());
                    next
                })
            })
            .collect();
    }
    let entries = |field| -> Result<Vec<&serde_json::Map<String, Value>>> {
        let Some(list) = strategy.matrix.get(field) else {
            return Ok(Vec::new());
        };
        list.as_array()
            .ok_or_else(|| anyhow::anyhow!("matrix {field} must be an array"))?
            .iter()
            .map(|item| {
                item.as_object()
                    .ok_or_else(|| anyhow::anyhow!("matrix {field} entries must be mappings"))
            })
            .collect()
    };
    for exclusion in entries("exclude")? {
        rows.retain(|row| !exclusion.iter().all(|(k, v)| row.get(k) == Some(v)));
    }
    if rows.first().is_some_and(Map::is_empty) {
        rows.clear();
    }
    let original = rows.clone();
    for inclusion in entries("include")? {
        let mut matched = false;
        for (index, base) in original.iter().enumerate() {
            if inclusion
                .iter()
                .all(|(k, v)| base.get(k).is_none_or(|old| old == v))
            {
                rows[index].extend(inclusion.clone());
                matched = true;
            }
        }
        if !matched {
            rows.push(inclusion.clone().into_iter().collect());
            ensure!(rows.len() <= 256, "matrix exceeds 256 jobs");
        }
    }
    Ok(rows)
}
fn check_graph(jobs: &[JobSpec]) -> Result<()> {
    let mut done = BTreeSet::new();
    while done.len() < jobs.len() {
        let prev = done.len();
        for (i, job) in jobs.iter().enumerate() {
            if job.needs.iter().all(|n| done.contains(n)) {
                done.insert(i);
            }
        }
        ensure!(prev < done.len(), "dependency cycle among jobs");
    }
    Ok(())
}
