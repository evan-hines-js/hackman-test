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
    jobs: Vec<JobSpec>,
}

impl Process {
    /// Start this exact deployment with the expanded jobs hashed into its identity.
    pub fn start(&self, event: &serde_json::Value) -> Result<niro::engine::Input> {
        crate::runtime::submission(&self.jobs, event)
    }

    pub fn compile(jobs: &[JobSpec]) -> Result<Self> {
        ensure!(!jobs.is_empty(), "workflow has no jobs");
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
            let task = crate::runtime::activity(i)?.node().clone();
            graph.model.node(Node {
                id: task.clone(),
                name: Some(Label::new(&job.name)?),
                kind: NodeKind::Task(Task::Service {
                    job: JobType::new("gha-job")?,
                }),
            });
            let completed = if job.needs.is_empty() {
                graph.link(&entry, &task)?;
                task
            } else {
                graph.dependencies(i, &job.needs, &task)?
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
            jobs: jobs.to_vec(),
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
        needs: &[usize],
        task: &ElementId,
    ) -> Result<ElementId> {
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
        for predecessor in needs {
            self.link(&ElementId::new(format!("out{predecessor}"))?, &entry)?;
        }
        let merge = self.gateway(
            format!("merge{index}"),
            Gateway::Exclusive { default: None },
        )?;
        let condition = needs
            .iter()
            .map(|i| {
                Ok(format!(
                    "{} = true",
                    crate::runtime::binding(*i)?.success_variable()
                ))
            })
            .collect::<Result<Vec<_>>>()?
            .join(" and ");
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
