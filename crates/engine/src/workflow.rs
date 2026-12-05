use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

type Map = BTreeMap<String, Value>;

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub struct Step {
    pub name: Option<String>,
    pub id: Option<String>,
    pub run: Option<String>,
    pub uses: Option<String>,
    #[serde(default)]
    pub with: Map,
    #[serde(default)]
    pub env: Map,
    #[serde(rename = "if")]
    pub condition: Option<Value>,
    #[serde(default)]
    pub continue_on_error: bool,
    pub working_directory: Option<String>,
    pub shell: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
struct Job {
    #[serde(default)]
    name: Option<String>,
    needs: Option<Strings>,
    runs_on: Option<Strings>,
    #[serde(default)]
    steps: Vec<Step>,
    agent: Option<brokkr_agent::AgentTask>,
    uses: Option<String>,
    with: Option<brokkr_agent::AgentTask>,
    strategy: Option<Strategy>,
    #[serde(default)]
    outputs: Map,
    #[serde(default)]
    env: Map,
    defaults: Option<Defaults>,
    permissions: Option<Value>,
    timeout_minutes: Option<f64>,
}
#[derive(Deserialize)]
#[serde(untagged)]
enum Strings {
    One(String),
    Many(Vec<String>),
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
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Defaults {
    run: BTreeMap<String, String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Workflow {
    pub name: Option<String>,
    #[serde(default)]
    pub on: Value,
    #[serde(default)]
    env: Map,
    defaults: Option<Defaults>,
    permissions: Option<Value>,
    jobs: BTreeMap<String, Job>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JobSpec {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<brokkr_agent::AgentTask>,
    pub key: String,
    pub name: String,
    pub needs: Vec<usize>,
    pub labels: Vec<String>,
    pub matrix: Map,
    pub steps: Vec<Step>,
    pub env: Map,
    pub defaults: BTreeMap<String, String>,
    pub outputs: Map,
    pub id_token: bool,
    pub timeout_seconds: u64,
}

impl Job {
    fn agent_task(&self) -> Result<Option<&brokkr_agent::AgentTask>> {
        let task = match (&self.agent, self.uses.as_deref(), &self.with) {
            (None, None, None) => return Ok(None),
            (Some(task), None, None) | (None, Some("brokkr/agent@v1"), Some(task)) => task,
            _ => anyhow::bail!("expected agent or uses: brokkr/agent@v1 with task inputs"),
        };
        task.validate()?;
        ensure!(
            self.steps.is_empty()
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

impl Workflow {
    pub fn parse(yaml: &str) -> Result<Self> {
        Ok(serde_yaml::from_str(yaml)?)
    }

    pub fn plan(&self) -> Result<Vec<JobSpec>> {
        ensure!(!self.jobs.is_empty(), "workflow has no jobs");
        let mut specs = Vec::new();
        let mut groups = BTreeMap::new();
        for (key, job) in &self.jobs {
            if job.agent_task()?.is_none() {
                ensure!(
                    job.runs_on.is_some() && !job.steps.is_empty(),
                    "{key}: job requires runs-on and steps"
                );
            }
            ensure!(
                job.steps
                    .iter()
                    .all(|s| s.run.is_some() != s.uses.is_some()),
                "{key}: each step requires one run or uses"
            );
            let matrix = combinations(job.strategy.as_ref())?;
            let first = specs.len();
            ensure!(first + matrix.len() <= 256, "workflow exceeds 256 jobs");
            for values in matrix {
                specs.push(self.spec(key, job, values)?);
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

    fn spec(&self, key: &str, job: &Job, matrix: Map) -> Result<JobSpec> {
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
        let name = if matrix.is_empty() {
            base.into()
        } else {
            format!(
                "{base} ({})",
                matrix.values().map(scalar).collect::<Vec<_>>().join(", ")
            )
        };
        let perm = job.permissions.as_ref().or(self.permissions.as_ref());
        let minutes = job.timeout_minutes.unwrap_or(360.);
        ensure!(
            minutes.is_finite() && minutes > 0. && minutes <= 43200.,
            "invalid timeout for {key}"
        );
        Ok(JobSpec {
            agent: job.agent_task()?.cloned(),
            key: key.into(),
            name,
            needs: vec![],
            labels: job
                .runs_on
                .as_ref()
                .map_or_else(Vec::new, |r| r.list().to_vec()),
            matrix,
            steps: job.steps.clone(),
            env,
            defaults,
            outputs: job.outputs.clone(),
            id_token: perm.is_some_and(|p| p == "write-all" || p["id-token"] == "write"),
            timeout_seconds: (minutes * 60.).ceil() as u64,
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
        if name == "repository_dispatch" {
            return Ok(filter
                .get("types")
                .is_none_or(|x| strings(x).contains(&event["action"].as_str().unwrap_or(""))));
        }
        if name != "push" {
            return Ok(true);
        }
        let branch = event["ref"]
            .as_str()
            .and_then(|s| s.strip_prefix("refs/heads/"));
        let paths = strings(&event["changed_files"]);
        Ok(patterns(
            filter.get("branches"),
            &branch.into_iter().collect::<Vec<_>>(),
        )? && patterns(filter.get("paths"), &paths)?)
    }
}

fn strings(value: &Value) -> Vec<&str> {
    match value {
        Value::Array(xs) => xs.iter().filter_map(Value::as_str).collect(),
        Value::String(s) => vec![s],
        _ => vec![],
    }
}
fn patterns(filter: Option<&Value>, candidates: &[&str]) -> Result<bool> {
    let Some(filter) = filter else {
        return Ok(true);
    };
    let mut positive = vec![];
    let mut negative = vec![];
    for s in strings(filter) {
        let (pattern, set) = match s.strip_prefix('!') {
            Some(p) => (p, &mut negative),
            None => (s, &mut positive),
        };
        let mut regex = String::from(r"\A");
        let mut chars = pattern.chars().peekable();
        while let Some(c) = chars.next() {
            match c {
                '*' if chars.next_if_eq(&'*').is_some() => regex.push_str(".*"),
                '*' => regex.push_str("[^/]*"),
                '?' => regex.push_str("[^/]"),
                _ => regex.push_str(&regex::escape(&c.to_string())),
            }
        }
        set.push(regex::Regex::new(&(regex + r"\z"))?);
    }
    Ok(candidates.iter().any(|s| {
        (positive.is_empty() || positive.iter().any(|re| re.is_match(s)))
            && !negative.iter().any(|re| re.is_match(s))
    }))
}
pub fn scalar(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Null => String::new(),
        _ => v.to_string(),
    }
}
fn combinations(strategy: Option<&Strategy>) -> Result<Vec<Map>> {
    let mut rows = vec![Map::new()];
    let Some(strategy) = strategy else {
        return Ok(rows);
    };
    for (axis, vs) in &strategy.matrix {
        ensure!(
            axis != "include" && axis != "exclude",
            "unsupported matrix field {axis}"
        );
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
