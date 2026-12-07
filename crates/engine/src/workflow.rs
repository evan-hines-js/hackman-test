use crate::template::validate_map;
pub use crate::workflow_snapshot::ImageSnapshot;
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

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub struct Step {
    pub name: Option<String>,
    pub id: Option<String>,
    #[serde(flatten)]
    pub operation: StepOperation,
    #[serde(default, deserialize_with = "crate::workflow_yaml::string_map")]
    pub env: Map,
    #[serde(rename = "if")]
    pub condition: Option<Value>,
    #[serde(default)]
    pub continue_on_error: bool,
    #[serde(
        default,
        deserialize_with = "step_timeout",
        skip_serializing_if = "Option::is_none"
    )]
    pub timeout_minutes: Option<std::num::NonZeroU32>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(untagged, rename_all_fields = "kebab-case", deny_unknown_fields)]
pub enum StepOperation {
    Run {
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        background: bool,
        run: String,
        working_directory: Option<String>,
        shell: Option<String>,
    },
    Uses {
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        background: bool,
        uses: String,
        #[serde(default, deserialize_with = "crate::workflow_yaml::string_map")]
        with: Map,
    },
    Control(BackgroundControl),
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(untagged, deny_unknown_fields)]
pub enum BackgroundControl {
    Wait {
        #[serde(deserialize_with = "wait_targets")]
        wait: Vec<String>,
    },
    WaitAll {
        #[serde(rename = "wait-all", deserialize_with = "wait_all_marker")]
        wait_all: (),
    },
    Cancel {
        cancel: String,
    },
}

impl BackgroundControl {
    pub fn targets(&self) -> &[String] {
        match self {
            Self::Wait { wait } => wait,
            Self::Cancel { cancel } => std::slice::from_ref(cancel),
            Self::WaitAll { .. } => &[],
        }
    }

    pub fn keyword(&self) -> &'static str {
        match self {
            Self::Wait { .. } => "wait",
            Self::WaitAll { .. } => "wait-all",
            Self::Cancel { .. } => "cancel",
        }
    }
}

fn wait_targets<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Vec<String>, D::Error> {
    Ok(match Strings::deserialize(d)? {
        Strings::One(target) => vec![target],
        Strings::Many(targets) => targets,
    })
}

fn wait_all_marker<'de, D: serde::Deserializer<'de>>(d: D) -> Result<(), D::Error> {
    match Option::<bool>::deserialize(d)? {
        None | Some(true) => Ok(()),
        Some(false) => Err(serde::de::Error::custom("wait-all requires true or null")),
    }
}

impl Step {
    pub fn display_name(&self) -> std::borrow::Cow<'_, str> {
        if let Some(name) = &self.name {
            return name.as_str().into();
        }
        match &self.operation {
            StepOperation::Control(BackgroundControl::Wait { .. }) => "Wait".into(),
            StepOperation::Control(BackgroundControl::WaitAll { .. }) => "Wait for all".into(),
            StepOperation::Control(BackgroundControl::Cancel { .. }) => "Cancel".into(),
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
    environment: Option<AuthoredEnvironment>,
    snapshot: Option<ImageSnapshot>,
    concurrency: Option<Concurrency>,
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
    #[serde(default, deserialize_with = "crate::workflow_yaml::string_map")]
    outputs: Map,
    #[serde(default, deserialize_with = "crate::workflow_yaml::string_map")]
    env: Map,
    defaults: Option<Defaults>,
    permissions: Option<crate::permissions::Permissions>,
    timeout_minutes: Option<JobTimeout>,
    cancel_timeout_minutes: Option<JobTimeout>,
    continue_on_error: Option<Value>,
}
#[derive(Deserialize)]
#[serde(untagged, deny_unknown_fields)]
enum AuthoredEnvironment {
    Name(String),
    Mapping {
        name: String,
        url: Option<String>,
        deployment: Option<Value>,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize, held_size::HeldSize)]
pub struct JobEnvironment {
    pub name: String,
    /// A disabled deployment still references the environment and its protection rules.
    pub deployment: Option<Deployment>,
}
#[derive(Debug, Clone, Serialize, Deserialize, held_size::HeldSize)]
pub struct Deployment {
    pub url: Option<String>,
}
impl JobEnvironment {
    pub fn settings_name(&self) -> Result<crate::workspace::EnvironmentName> {
        self.name.clone().try_into()
    }
}
impl AuthoredEnvironment {
    fn resolve(&self, contexts: &[(&str, &Value)]) -> Result<Option<JobEnvironment>> {
        let (name, url, enabled) = match self {
            Self::Name(name) => (name, None, true),
            Self::Mapping {
                name,
                url,
                deployment,
            } => (
                name,
                url.as_deref(),
                deployment.as_ref().map_or(Ok(true), |v| {
                    crate::job_condition::boolean_setting(v, contexts)
                })?,
            ),
        };
        let name = job_text(name, contexts)?;
        if name.is_empty() {
            return Ok(None);
        }
        let target = JobEnvironment {
            name,
            deployment: if enabled {
                Some(Deployment {
                    url: url.map(|s| job_text(s, contexts)).transpose()?,
                })
            } else {
                None
            },
        };
        target.settings_name()?;
        Ok(Some(target))
    }
}

#[derive(Deserialize)]
#[serde(untagged)]
enum JobTimeout {
    Minutes(f64),
    Template(String),
}

// A numeric overflow is still a number in an Actions template. A non-finite
// duration contributes no timer of its own, so the enclosing deadline applies.
fn finite_minutes(minutes: f64, maximum: f64) -> Result<Option<f64>> {
    if !minutes.is_finite() {
        return Ok(None);
    }
    ensure!(minutes > 0. && minutes <= maximum, "invalid timeout");
    Ok(Some(minutes))
}

fn step_timeout<'de, D: serde::Deserializer<'de>>(
    input: D,
) -> std::result::Result<Option<std::num::NonZeroU32>, D::Error> {
    let Some(minutes) = Option::<f64>::deserialize(input)? else {
        return Ok(None);
    };
    let minutes = finite_minutes(minutes, f64::from(u32::MAX)).map_err(serde::de::Error::custom)?;
    match minutes {
        Some(n) if n.fract() != 0. => Err(serde::de::Error::custom(
            "step timeout requires whole minutes",
        )),
        Some(n) => Ok(std::num::NonZeroU32::new(n as u32)),
        None => Ok(None),
    }
}

impl JobTimeout {
    fn seconds(&self, contexts: &[(&str, &Value)]) -> Result<Option<std::num::NonZeroU32>> {
        let minutes = finite_minutes(self.minutes(contexts)?, 43200.)?;
        Ok(minutes.and_then(|n| std::num::NonZeroU32::new((n * 60.).ceil() as u32)))
    }

    fn minutes(&self, contexts: &[(&str, &Value)]) -> Result<f64> {
        match self {
            Self::Minutes(value) => Ok(*value),
            Self::Template(template) => Ok(job_text(template, contexts)?.parse()?),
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
    #[serde(
        default,
        skip_serializing_if = "Map::is_empty",
        deserialize_with = "crate::workflow_yaml::string_map"
    )]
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
        contexts: &[(&str, &Value)],
    ) -> Result<(Option<crate::runner_group::Selector>, Vec<String>)> {
        let (group, labels) = match self {
            Self::Labels(labels) => (None, Some(labels)),
            Self::Group { group, labels } => (
                Some(crate::runner_group::Selector::parse(&job_text(
                    group, contexts,
                )?)?),
                labels.as_ref(),
            ),
        };
        let Some(labels) = labels else {
            return Ok((group, Vec::new()));
        };
        let labels = match labels {
            Strings::One(source) => match job_value(source, contexts)? {
                github_actions_expressions::Evaluation::Array(values) => values
                    .into_iter()
                    .map(runner_label)
                    .collect::<Result<_>>()?,
                scalar => vec![runner_label(scalar)?],
            },
            Strings::Many(sources) => sources
                .iter()
                .map(|source| runner_label(job_value(source, contexts)?))
                .collect::<Result<_>>()?,
        };
        ensure!(!labels.is_empty(), "runs-on label selection is empty");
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

#[derive(Clone, Copy, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum PendingQueue {
    #[default]
    Single,
    Max,
}

#[derive(Deserialize)]
#[serde(untagged, deny_unknown_fields, rename_all_fields = "kebab-case")]
pub(crate) enum Concurrency {
    Group(String),
    Options {
        group: String,
        cancel_in_progress: Option<Value>,
        #[serde(default)]
        queue: PendingQueue,
    },
}

impl Concurrency {
    pub(crate) fn resolve(
        &self,
        contexts: &[(&str, &Value)],
    ) -> Result<crate::queue::ConcurrencyGroup> {
        use crate::queue::{ConcurrencyGroup, GroupPolicy};
        let repo = contexts
            .iter()
            .find(|(name, _)| *name == "github")
            .and_then(|(_, github)| github["repository"].as_str())
            .filter(|repo| !repo.is_empty())
            .ok_or_else(|| anyhow::anyhow!("concurrency requires a repository"))?;
        let (source, queue, cancel) = match self {
            Self::Group(group) => (group, PendingQueue::Single, None),
            Self::Options {
                group,
                queue,
                cancel_in_progress,
            } => (group, *queue, cancel_in_progress.as_ref()),
        };
        let replace = match cancel {
            None => false,
            Some(Value::Bool(value)) => *value,
            Some(Value::String(value)) => {
                let expr = crate::template::expression(value)?.ok_or_else(|| {
                    anyhow::anyhow!("cancel-in-progress requires a boolean or expression")
                })?;
                crate::job_condition::setting(&expr, contexts)?.as_boolean()
            }
            _ => anyhow::bail!("cancel-in-progress requires a boolean or expression"),
        };
        let policy = match (queue, replace) {
            (PendingQueue::Max, true) => anyhow::bail!("queue: max cannot cancel in-progress runs"),
            (PendingQueue::Max, false) => GroupPolicy::Queue,
            (PendingQueue::Single, true) => GroupPolicy::ReplaceActive,
            (PendingQueue::Single, false) => GroupPolicy::ReplacePending,
        };
        let key = match crate::template::expression(source)? {
            Some(expr) => crate::job_condition::setting(&expr, contexts)?
                .sema()
                .to_string(),
            None => source.clone(),
        };
        ensure!(!key.is_empty(), "empty concurrency group");
        Ok(ConcurrencyGroup {
            repository: repo.to_lowercase(),
            name: key.to_lowercase(),
            policy,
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
    #[serde(default, deserialize_with = "crate::workflow_yaml::string_map")]
    env: Map,
    defaults: Option<Defaults>,
    pub(crate) permissions: Option<crate::permissions::Permissions>,
    jobs: BTreeMap<String, Job>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JobSpec {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub snapshot: Option<ImageSnapshot>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub environment: Option<JobEnvironment>,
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
    pub(crate) condition: crate::job_condition::JobGate,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub container: Option<ContainerSpec>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub services: BTreeMap<String, ContainerSpec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runner_group: Option<crate::runner_group::Selector>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub concurrency: Option<crate::queue::ConcurrencyGroup>,
    pub labels: Vec<String>,
    pub matrix: Map,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub strategy: Option<MatrixGroup>,
    #[serde(default, skip_serializing_if = "Map::is_empty")]
    pub inputs: Map,
    pub steps: Vec<Step>,
    #[serde(default, skip_serializing_if = "Map::is_empty")]
    pub workflow_env: Map,
    pub env: Map,
    pub defaults: BTreeMap<String, String>,
    pub outputs: Map,
    pub id_token: bool,
    pub timing: JobTiming,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub continue_on_error: bool,
}

/// Expression evaluation can fail for one matrix member while its siblings run.
#[derive(Debug, Clone, Serialize, Deserialize, held_size::HeldSize)]
pub enum JobTiming {
    Ready(JobLimits),
    Invalid(String),
}

#[derive(Debug, Clone, Serialize, Deserialize, held_size::HeldSize)]
pub struct JobLimits {
    pub timeout_seconds: std::num::NonZeroU32,
    pub cancel_grace_seconds: Option<std::num::NonZeroU32>,
}

impl JobLimits {
    pub fn timeout_ms(&self) -> i64 {
        i64::from(self.timeout_seconds.get()) * 1000
    }
}

impl JobTiming {
    pub fn limits(&self) -> Result<&JobLimits> {
        match self {
            Self::Ready(limits) => Ok(limits),
            Self::Invalid(reason) => anyhow::bail!("{reason}"),
        }
    }

    fn resolve(job: &Job, contexts: &[(&str, &Value)]) -> Result<Self> {
        let mut timeout = None;
        let mut grace = None;
        let mut issue = None;
        for (field, setting, dest) in [
            ("timeout-minutes", &job.timeout_minutes, &mut timeout),
            (
                "cancel-timeout-minutes",
                &job.cancel_timeout_minutes,
                &mut grace,
            ),
        ] {
            let Some(setting) = setting else { continue };
            *dest = match setting.seconds(contexts) {
                Ok(seconds) => seconds,
                Err(error) if matches!(setting, JobTimeout::Template(text) if text.contains("${{")) =>
                {
                    issue.get_or_insert_with(|| format!("{field}: {error}"));
                    None
                }
                Err(error) => return Err(error.context(field)),
            };
        }
        if let Some(reason) = issue {
            return Ok(Self::Invalid(reason));
        }
        let limits = JobLimits {
            timeout_seconds: timeout.unwrap_or(std::num::NonZeroU32::new(21600).unwrap()),
            cancel_grace_seconds: grace,
        };
        Ok(Self::Ready(limits))
    }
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
        ensure!(
            self.snapshot.is_none(),
            "image snapshots require a runner job"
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
pub fn valid_repository_component(part: &str) -> bool {
    !part.is_empty()
        && !matches!(part, "." | "..")
        && part
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
}

pub fn repository_parts(full: &str) -> Option<(&str, &str)> {
    let (owner, repo) = full.split_once('/')?;
    (valid_repository_component(owner) && valid_repository_component(repo)).then_some((owner, repo))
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
    if let Some(expr) = crate::template::expression(source)? {
        Expr::parse(&expr)?;
    } else if bare_condition && !source.trim().is_empty() {
        Expr::parse(source.trim())?;
    }
    Ok(())
}

fn validate_steps(steps: &[Step]) -> Result<()> {
    static REMOTE_ACTION: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"^[^/@:]+/[^/@:]+(?:/[^@]+)?@[^@]+$").unwrap()
    });
    let mut step_ids = BTreeSet::new();
    for step in steps {
        if let StepOperation::Control(control) = &step.operation {
            ensure!(
                step.condition.is_none() && step.env.is_empty() && step.timeout_minutes.is_none(),
                "a background control step cannot declare if, env or timeout-minutes"
            );
            for name in control.targets() {
                ensure!(
                    step_ids.contains(&name.to_ascii_lowercase()),
                    "unknown preceding step {name}"
                );
            }
        }
        validate_map(&step.env)?;
        if let Some(id) = &step.id {
            validate_id(id, &mut step_ids)?;
        }
        if let StepOperation::Uses {
            uses: reference,
            with,
            ..
        } = &step.operation
        {
            validate_map(with)?;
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
        crate::calls::CompileOptions::default().read_workflow(yaml, "", &mut 0)
    }

    pub fn plan(&self) -> Result<Vec<JobSpec>> {
        self.plan_with_context(&Value::Null, &Map::new())
    }

    pub(crate) fn plan_with_context(&self, github: &Value, inputs: &Map) -> Result<Vec<JobSpec>> {
        ensure!(!self.jobs.is_empty(), "workflow has no jobs");
        validate_event_interfaces(&self.on)?;
        validate_map(&self.env)?;
        let mut batches = Vec::new();
        let mut count = 0;
        let mut groups = BTreeMap::new();
        let mut job_ids = BTreeSet::new();
        for (key, job) in &self.jobs {
            validate_id(key, &mut job_ids)?;
            validate_map(&job.env)?;
            validate_map(&job.outputs)?;
            validate_steps(&job.steps)?;
            if !job.is_call() && job.agent_task()?.is_none() {
                ensure!(
                    job.runs_on.is_some() && !job.steps.is_empty(),
                    "{key}: job requires runs-on and steps"
                );
            }
            let matrix = combinations(job.strategy.as_ref())?;
            let first = count;
            count += matrix.len();
            ensure!(count <= 256, "workflow exceeds 256 jobs");
            groups.insert(key.as_str(), first..count);
            batches.push((key, job, matrix));
        }
        let mut specs = Vec::with_capacity(count);
        let input_values = serde_json::to_value(inputs)?;
        let github_context = ("github", github);
        let inputs_context = ("inputs", &input_values);
        for (key, job, matrix) in batches {
            let mut dependencies = BTreeMap::new();
            for name in job.needs.as_ref().map_or(&[][..], Strings::list) {
                let range = groups
                    .get(name.as_str())
                    .ok_or_else(|| anyhow::anyhow!("{key} needs unknown job {name}"))?;
                dependencies.insert(name.as_str(), range.clone());
            }
            let gate = crate::job_condition::condition(
                job.condition.as_ref(),
                &[github_context, inputs_context],
                &dependencies,
            )?;
            let needs: BTreeSet<_> = dependencies.values().cloned().flatten().collect();
            let total = matrix.len();
            for (index, values) in matrix.into_iter().enumerate() {
                let matrix_values = serde_json::to_value(&values)?;
                let mut spec = self.spec(
                    key,
                    job,
                    values,
                    &[github_context, inputs_context, ("matrix", &matrix_values)],
                    needs.iter().copied().collect(),
                    gate.clone(),
                )?;
                spec.inputs.clone_from(inputs);
                spec.strategy = job.strategy.as_ref().map(|strategy| MatrixGroup {
                    key: key.clone(),
                    index,
                    total,
                    parallel: strategy.parallel.map_or(total, |n| n.get() as usize),
                    fail_fast: strategy.fail_fast.unwrap_or(true),
                });
                specs.push(spec);
            }
        }
        check_graph(&specs)?;
        Ok(specs)
    }

    fn spec(
        &self,
        key: &str,
        job: &Job,
        matrix: Map,
        contexts: &[(&str, &Value)],
        needs: Vec<usize>,
        condition: crate::job_condition::JobGate,
    ) -> Result<JobSpec> {
        let mut defaults = BTreeMap::new();
        for level in [self.defaults.as_ref(), job.defaults.as_ref()]
            .into_iter()
            .flatten()
        {
            defaults.extend(level.run.clone());
        }
        let base = job.name.as_deref().unwrap_or(key);
        let name = if base.contains("${{") {
            job_text(base, contexts)?
        } else if matrix.values().all(Value::is_null) {
            base.into()
        } else {
            format!(
                "{base} ({})",
                matrix
                    .values()
                    .filter(|v| !v.is_null())
                    .map(scalar)
                    .collect::<Vec<_>>()
                    .join(", ")
            )
        };
        let perm = job.permissions.as_ref().or(self.permissions.as_ref());
        let (runner_group, labels) = job
            .runs_on
            .as_ref()
            .map(|r| r.resolve(contexts))
            .transpose()?
            .unwrap_or_default();
        Ok(JobSpec {
            snapshot: job.snapshot.clone(),
            environment: job
                .environment
                .as_ref()
                .map(|e| e.resolve(contexts))
                .transpose()?
                .flatten(),
            agent: job.agent_task()?,
            call: if job.is_call() {
                ensure!(
                    job.agent.is_none()
                        && job.runs_on.is_none()
                        && job.steps.is_empty()
                        && job.env.is_empty()
                        && job.outputs.is_empty()
                        && job.defaults.is_none()
                        && job.environment.is_none()
                        && job.snapshot.is_none()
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
            needs,
            condition,
            container: job.container.clone(),
            services: job.services.clone(),
            concurrency: job
                .concurrency
                .as_ref()
                .map(|group| group.resolve(contexts))
                .transpose()?,
            runner_group,
            labels,
            strategy: None,
            continue_on_error: job.continue_on_error.as_ref().map_or(Ok(false), |v| {
                crate::job_condition::boolean_setting(v, contexts)
            })?,
            matrix,
            inputs: Map::new(),
            steps: job.steps.clone(),
            workflow_env: self.env.clone(),
            env: job.env.clone(),
            defaults,
            outputs: job.outputs.clone(),
            id_token: perm.is_some_and(crate::permissions::Permissions::permits_oidc),
            timing: JobTiming::resolve(job, contexts)?,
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
fn job_value(
    source: &str,
    contexts: &[(&str, &Value)],
) -> Result<github_actions_expressions::Evaluation> {
    match crate::template::expression(source)? {
        Some(expr) => crate::job_condition::setting(&expr, contexts),
        None => Ok(github_actions_expressions::Evaluation::String(
            source.into(),
        )),
    }
}

fn runner_label(value: github_actions_expressions::Evaluation) -> Result<String> {
    match value {
        github_actions_expressions::Evaluation::String(label) if !label.trim().is_empty() => {
            Ok(label)
        }
        _ => anyhow::bail!("runs-on requires nonempty string labels"),
    }
}

fn job_text(source: &str, contexts: &[(&str, &Value)]) -> Result<String> {
    Ok(job_value(source, contexts)?.sema().to_string())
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
