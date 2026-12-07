//! Compile expanded GitHub Actions jobs into Niro's typed BPMN model.
use crate::workflow::JobSpec;
use anyhow::{Context, Result, ensure};
use niro::{
    Definition, ModelBuilder,
    model::{
        element::{End, Gateway, Node, NodeKind, SequenceFlow, Start, Task},
        text::{ElementId, Expression, JobType, Label, Namespace},
    },
};

pub struct Process {
    pub xml: String,
    pub definition: Definition,
}

impl Process {
    pub fn compile(jobs: &[JobSpec]) -> Result<Self> {
        ensure!(!jobs.is_empty(), "workflow has no jobs");
        ensure!(
            jobs.iter().all(|job| job.call.is_none()),
            "reusable workflow requires a source resolver"
        );
        // A script-only change is a distinct deployment even when the DAG is identical.
        let digest = brando_crypto::sha256_hex(&serde_json::to_vec(jobs)?);
        let model = ModelBuilder::new(
            ElementId::new("definitions")?,
            Namespace::new("urn:brokkr")?,
            ElementId::new(format!("workflow_{digest}"))?,
        );
        let mut graph = Graph {
            model,
            next_flow: 0,
        };
        let start = graph.node("start", NodeKind::Start(Start::None))?;
        let end = graph.node("end", NodeKind::End(End::None))?;
        let mut successors = vec![0; jobs.len()];
        for job in jobs {
            for &need in &job.needs {
                *successors
                    .get_mut(need)
                    .context("invalid dependency index")? += 1;
            }
        }
        let roots = jobs.iter().filter(|j| j.needs.is_empty()).count();
        let entry = if roots > 1 {
            let fork = graph.gateway("fork", Gateway::Parallel)?;
            graph.link(&start, &fork)?;
            fork
        } else {
            start
        };
        let mut leaves = Vec::new();
        for (i, job) in jobs.iter().enumerate() {
            let task = ElementId::new(format!("job{i}"))?;
            graph.model.node(Node {
                id: task.clone(),
                name: Some(Label::new(&job.name)?),
                kind: NodeKind::Task(Task::Service {
                    job: JobType::new(if job.agent.is_some() {
                        brokkr_agent::JOB_TYPE
                    } else {
                        "brokkr.job"
                    })?,
                }),
            });
            let completed = if job.needs.is_empty() && job.condition != Some(false) {
                graph.link(&entry, &task)?;
                task
            } else {
                graph.dependencies(i, job, &task, &entry)?
            };
            let exit = if successors[i] > 1 {
                Gateway::Parallel
            } else {
                Gateway::Exclusive { default: None }
            };
            let out = graph.gateway(format!("out{i}"), exit)?;
            graph.link(&completed, &out)?;
            if successors[i] == 0 {
                leaves.push(out);
            }
        }
        let exit = if leaves.len() > 1 {
            let join = graph.gateway("finish", Gateway::Parallel)?;
            graph.link(&join, &end)?;
            join
        } else {
            end
        };
        for leaf in leaves {
            graph.link(&leaf, &exit)?;
        }
        let model = graph
            .model
            .build()
            .map_err(|why| anyhow::anyhow!("BPMN model: {why:?}"))?;
        let definition =
            niro::compile_model(&model).map_err(|why| anyhow::anyhow!("BPMN: {why:?}"))?;
        Ok(Self {
            xml: niro::write(&model),
            definition,
        })
    }
}

/// Ordinary connections retain the flow IDs used in persisted process instances.
/// Decision flows also have stable IDs because the queue folds their outcomes.
struct Graph {
    model: ModelBuilder,
    next_flow: usize,
}
impl Graph {
    fn node(&mut self, id: impl Into<String>, kind: NodeKind) -> Result<ElementId> {
        let id = ElementId::new(id)?;
        self.model.node(Node {
            id: id.clone(),
            name: None,
            kind,
        });
        Ok(id)
    }
    fn gateway(&mut self, id: impl Into<String>, kind: Gateway) -> Result<ElementId> {
        self.node(id, NodeKind::Gateway(kind))
    }
    fn flow(
        &mut self,
        id: ElementId,
        source: &ElementId,
        target: &ElementId,
        condition: Option<Expression>,
    ) {
        self.model.flow(SequenceFlow {
            id,
            name: None,
            source: source.clone(),
            target: target.clone(),
            condition,
        });
    }
    fn link(&mut self, source: &ElementId, target: &ElementId) -> Result<()> {
        let id = ElementId::new(format!("f{}", self.next_flow))?;
        self.next_flow += 1;
        self.flow(id, source, target, None);
        Ok(())
    }
    fn dependencies(
        &mut self,
        index: usize,
        job: &JobSpec,
        task: &ElementId,
        root: &ElementId,
    ) -> Result<ElementId> {
        let needs = &job.needs;
        let skip = ElementId::new(format!("skip{index}"))?;
        let guard = self.gateway(
            format!("guard{index}"),
            Gateway::Exclusive {
                default: Some(skip.clone()),
            },
        )?;
        let entry = if needs.len() > 1 {
            let join = self.gateway(format!("join{index}"), Gateway::Parallel)?;
            self.link(&join, &guard)?;
            join
        } else {
            guard.clone()
        };
        if needs.is_empty() {
            self.link(root, &entry)?;
        }
        for predecessor in needs {
            self.link(&ElementId::new(format!("out{predecessor}"))?, &entry)?;
        }
        let merge = self.gateway(
            format!("merge{index}"),
            Gateway::Exclusive { default: None },
        )?;
        let condition = job.condition.map_or_else(
            || {
                needs
                    .iter()
                    .map(|i| format!("ok{i} = true"))
                    .collect::<Vec<_>>()
                    .join(" and ")
            },
            |run| run.to_string(),
        );
        self.flow(
            ElementId::new(format!("take{index}"))?,
            &guard,
            task,
            Some(Expression::new(condition)?),
        );
        self.flow(skip, &guard, &merge, None);
        self.link(task, &merge)?;
        Ok(merge)
    }
}

/// The GHA adapter compiles one process. Live and simulated submissions use the
/// same materialization step with different immutable payload stores.
pub struct CompiledWorkflow {
    name: String,
    xml: String,
    source_sha: String,
    dispatch_inputs: serde_json::Value,
    concurrency: Option<crate::workflow::Concurrency>,
    jobs: Vec<JobSpec>,
}
impl CompiledWorkflow {
    pub fn process_xml(&self) -> &str {
        &self.xml
    }
    pub fn parse(yaml: &str) -> Result<Self> {
        let workflow = crate::workflow::Workflow::parse(yaml)?;
        let jobs = workflow.plan()?;
        Self::with_jobs(yaml, workflow, jobs)
    }
    pub(crate) fn with_jobs(
        yaml: &str,
        workflow: crate::workflow::Workflow,
        jobs: Vec<JobSpec>,
    ) -> Result<Self> {
        ensure!(
            jobs.iter().all(|job| job.call.is_none()),
            "reusable workflow sources are required"
        );
        Ok(Self {
            xml: Process::compile(&jobs)?.xml,
            concurrency: workflow.concurrency,
            dispatch_inputs: workflow.on["workflow_dispatch"]["inputs"].clone(),
            name: workflow.name.unwrap_or_default(),
            source_sha: brando_crypto::sha256_hex(yaml.as_bytes()),
            jobs,
        })
    }

    pub async fn prepare<Fut>(
        self,
        event: &serde_json::Value,
        mut store: impl FnMut(Vec<u8>) -> Fut,
    ) -> Result<crate::queue::PreparedWorkflow>
    where
        Fut: Future<Output = Result<crate::artifacts::Chunk>> + Send,
    {
        use crate::queue::{JobHeader, PreparedJob, PreparedWorkflow, StoredPayload};
        let event_ref = store(serde_json::to_vec(event)?).await?;
        let mut metadata = serde_json::Map::new();
        for key in ["repo", "ref", "sha", "actor", "name", "workflow_path"] {
            if let Some(v) = event.get(key) {
                metadata.insert(key.into(), v.clone());
            }
        }
        if let Some(branch) = event["repository"]["default_branch"].as_str() {
            metadata.insert("default_branch".into(), branch.into());
        }
        let mut jobs = Vec::with_capacity(self.jobs.len());
        let inputs = dispatch_values(&self.dispatch_inputs, event)?;
        let group = self
            .concurrency
            .as_ref()
            .map(|c| c.resolve(event, &self.name, &inputs))
            .transpose()?;
        for mut spec in self.jobs {
            if spec.call_scope.is_none() {
                spec.inputs.clone_from(&inputs);
            }
            let body = store(serde_json::to_vec(&spec)?).await?;
            jobs.push(PreparedJob {
                continue_on_error: spec.continue_on_error,
                strategy: spec.strategy,
                agent: spec.agent.is_some(),
                header: JobHeader {
                    cancel_grace_seconds: spec.cancel_grace_seconds,
                    name: (spec.name != spec.key).then_some(spec.name),
                    key: spec.key,
                    needs: spec.needs,
                    id_token: spec.id_token,
                    source: StoredPayload {
                        spec: body,
                        event: event_ref.clone(),
                    },
                },
                runner_group: spec.runner_group,
                labels: spec.labels,
                timeout_ms: i64::try_from(spec.timeout_seconds * 1000)?,
            });
        }
        Ok(PreparedWorkflow {
            group,
            pool: None,
            name: self.name,
            xml: self.xml,
            event: brando_core::json::Json::from(&serde_json::Value::Object(metadata)),
            jobs,
            source_sha: self.source_sha,
        })
    }
}

/// Keep the event payload intact; the separate inputs context carries the declared types.
pub(crate) fn dispatch_values(
    schema: &serde_json::Value,
    event: &serde_json::Value,
) -> Result<std::collections::BTreeMap<String, serde_json::Value>> {
    use serde_json::Value;
    let mut inputs = std::collections::BTreeMap::new();
    if event["name"] != "workflow_dispatch" {
        return Ok(inputs);
    }
    if let Some(provided) = event.get("inputs") {
        for name in provided
            .as_object()
            .context("workflow inputs must be an object")?
            .keys()
        {
            ensure!(schema.get(name).is_some(), "unknown workflow input {name}");
        }
    }
    for (name, declaration) in schema.as_object().into_iter().flatten() {
        let provided = event["inputs"]
            .get(name)
            .or_else(|| declaration.get("default"));
        ensure!(
            provided.is_some() || declaration["required"] != true,
            "missing workflow input {name}"
        );
        let value = match declaration["type"].as_str().unwrap_or("string") {
            "boolean" => match provided {
                None => Value::Bool(false),
                Some(Value::Bool(b)) => Value::Bool(*b),
                Some(v) => Value::Bool(
                    v.as_str()
                        .context("expected boolean input")?
                        .parse()
                        .context("invalid boolean input")?,
                ),
            },
            "number" => match provided {
                None => Value::from(0),
                Some(Value::Number(n)) => Value::Number(n.clone()),
                Some(v) => Value::Number(
                    v.as_str()
                        .context("expected numeric input")?
                        .parse()
                        .context("invalid numeric input")?,
                ),
            },
            "choice" => {
                let options = declaration["options"]
                    .as_array()
                    .context("choice input requires options")?;
                let selected = provided
                    .or_else(|| options.first())
                    .context("empty choice input")?;
                ensure!(options.contains(selected), "invalid choice for {name}");
                Value::String(selected.as_str().context("expected a text choice")?.into())
            }
            "environment" | "string" => {
                Value::String(provided.map(crate::workflow::scalar).unwrap_or_default())
            }
            kind => anyhow::bail!("unknown workflow input type {kind}"),
        };
        inputs.insert(name.clone(), value);
    }
    Ok(inputs)
}
