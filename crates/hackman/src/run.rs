//! Presentation of Niro's engine responses. All mutations go through its Engine port.
use crate::model::{Compiled, Kind, Model};
use anyhow::{Context, Result, bail};
use niro::{
    WaitKind,
    case::run::{CaseId, CaseState, ItemStatus},
    engine::{
        Deployment, Engine, InstanceId, InstanceState, Message, MessageId, Published, Space,
        TaskAct, TaskId, TaskKind, WaitOn,
    },
    model::{
        text::VariableName,
        value::{Value, Variables},
    },
};
use serde::{Deserialize, Serialize};
use serde_json::{Value as Json, json};
use uuid::Uuid;
pub fn space() -> Space {
    Space(niro::engine::Owner::new("studio").expect("static workspace name"))
}
fn var(name: &str) -> VariableName {
    VariableName::new(name).expect("static variable")
}
#[derive(Clone, Serialize, Deserialize)]
pub struct Run {
    #[serde(default)]
    pub demo_round: i64,
    pub id: Uuid,
    pub model_id: String,
    pub version: i64,
    pub name: String,
    pub started: i64,
}
#[derive(Clone)]
pub enum Release {
    Process(Deployment, Option<std::sync::Arc<crate::model::Inputs>>),
    Case(niro::case::run::CaseDeployment),
}
pub async fn deploy(
    engine: &dyn Engine,
    model: &Model,
    processes: &[Deployment],
) -> Result<Release> {
    match model.compile()? {
        Compiled::Process(_, inputs) => Ok(Release::Process(
            engine.deploy(&model.xml, &space()).await?,
            inputs,
        )),
        Compiled::Case(def) => {
            let mut inputs = vec![];
            for reference in def.processes() {
                let id = &reference.process;
                if inputs.iter().any(|d: &Deployment| &d.process == id) {
                    continue;
                }
                inputs.push(
                    processes
                        .iter()
                        .find(|p| &p.process == id)
                        .with_context(|| {
                            format!("Publish the referenced BPMN process '{id}' first.")
                        })?
                        .clone(),
                );
            }
            Ok(Release::Case(
                engine.deploy_case(&model.xml, &space(), &inputs).await?,
            ))
        }
    }
}
fn prompt_args(node: roxmltree::Node, prompt: &str) -> Result<Json> {
    let mut args = json!({"prompt":prompt});
    if let Some(fields) = node
        .children()
        .find(|n| n.attribute("textFormat") == Some("application/vnd.hackman.prompt-fields+json"))
    {
        let fields: Vec<String> = serde_json::from_str(fields.text().unwrap_or_default())
            .context("Invalid prompt input fields")?;
        args["fields"] = json!(fields);
    }
    Ok(args)
}
pub async fn start(
    engine: &dyn Engine,
    id: Uuid,
    model: &Model,
    release: &Release,
    variables: serde_json::Map<String, Json>,
    sandbox: &crate::SandboxPrograms,
    code: &std::collections::BTreeMap<String, i64>,
) -> Result<()> {
    match release {
        Release::Case(deployment) => {
            anyhow::ensure!(
                variables.is_empty(),
                "This case accepts no launch variables."
            );
            engine
                .open_case(deployment, &CaseId::new(id.to_string())?, &space())
                .await?;
        }
        Release::Process(deployment, inputs) => {
            let doc = roxmltree::Document::parse(&model.xml)?;
            let source = Json::Object(variables);
            if let Some(inputs) = inputs {
                inputs.check(&source)?;
            }
            let mut vars: Variables =
                serde_json::from_value(source.clone()).context("Invalid Niro process variables")?;
            for node in doc
                .descendants()
                .filter(|n| n.tag_name().name() == "serviceTask")
            {
                let Some(job) = node.attribute(("urn:niro:bpmn:1", "jobType")) else {
                    continue;
                };
                let actions_doc = node
                    .children()
                    .find(|n| {
                        n.tag_name().name() == "documentation"
                            && n.attribute("textFormat") == Some("application/vnd.hackman.actions")
                    })
                    .and_then(|n| n.text());
                let prompt_doc = node
                    .children()
                    .find(|n| {
                        n.tag_name().name() == "documentation"
                            && n.attribute("textFormat") == Some("application/vnd.hackman.prompt")
                    })
                    .and_then(|n| n.text());
                if node.attribute("id").is_some_and(|id| code.contains_key(id))
                    && prompt_doc.is_none()
                    && actions_doc.is_none()
                {
                    continue;
                }
                if crate::builtins::JOBS.contains(&job)
                    || (!sandbox.contains_key(job) && job != gha::process::JOB_TYPE)
                {
                    continue;
                }
                let at = niro::model::text::ElementId::new(
                    node.attribute("id").context("Service node has no id")?,
                )?;
                let binding = playlet::Binding::new(&at)?;
                let doc = node
                    .children()
                    .find(|n| {
                        n.tag_name().name() == "documentation"
                            && matches!(n.attribute("textFormat"), None | Some("text/plain"))
                    })
                    .and_then(|n| n.text());
                let inputs = if job == gha::process::JOB_TYPE || actions_doc.is_some() {
                    let plan: gha::workflow::JobSpec = serde_json::from_str(
                        actions_doc.or(doc).context("Missing Actions job plan")?,
                    )
                    .context("Invalid Actions job plan")?;
                    gha::runtime::job_input(&at, &plan, &source)?
                } else {
                    let args = prompt_args(node, prompt_doc.or(doc).unwrap_or_default())?;
                    binding.input(&args)
                };
                vars.merge(&inputs);
            }
            deployment
                .start(engine, &InstanceId::new(id.to_string())?, &space(), vars)
                .await?;
        }
    }
    Ok(())
}
impl Run {
    pub async fn view(&self, engine: &dyn Engine, model: &Model) -> Result<Json> {
        let mut data = match model.kind {
            Kind::Bpmn => process_view(
                engine
                    .instance(&InstanceId::new(self.id.to_string())?)
                    .await?
                    .context("Niro has no such process instance.")?,
            )?,
            Kind::Cmmn => case_view(
                engine
                    .case(&CaseId::new(self.id.to_string())?)
                    .await?
                    .context("Niro has no such case.")?,
            ),
        };
        if model.kind == Kind::Bpmn
            && let Some(reviews) = data["reviews"].as_array_mut()
            && !reviews.is_empty()
        {
            let guides = crate::review::guides(&model.xml)?;
            for task in reviews {
                task["guide"] =
                    serde_json::to_value(task["node"].as_str().and_then(|n| guides.get(n)))?;
            }
        }
        let metadata = serde_json::to_value(self)?;
        data.as_object_mut()
            .unwrap()
            .extend(metadata.as_object().unwrap().clone());
        Ok(data)
    }
    pub async fn act(
        &self,
        engine: &dyn Engine,
        model: &Model,
        request: &crate::Review,
        review: bool,
    ) -> Result<()> {
        let reference = request.task.as_str();
        let note = request.note.as_str();
        let view = self.view(engine, model).await?;
        let group = if review { "reviews" } else { "signals" };
        let target = view[group]
            .as_array()
            .and_then(|v| v.iter().find(|v| v["task"] == reference))
            .context("This task is no longer waiting on this execution.")?;
        let key = Uuid::new_v4().to_string();
        if review {
            let mut variables = Variables::new().with(var("review_note"), Value::Text(note.into()));
            if target["guide"]["approval"] == true {
                let approved = request
                    .approved
                    .context("Choose Approve or Hold before completing this review.")?;
                variables = variables.with(var("review_approved"), Value::Truth(approved));
            }
            engine
                .act(
                    &TaskId::new(reference)?,
                    &key,
                    &TaskAct::Complete {
                        by: None,
                        variables,
                    },
                )
                .await?;
        } else {
            let Compiled::Process(def, _) = model.compile()? else {
                bail!("Only BPMN processes receive messages")
            };
            let name = def
                .waits()
                .into_iter()
                .find_map(|w| match w.kind {
                    WaitKind::Message { name, .. } if target["node"] == w.node.as_str() => {
                        Some(name.clone())
                    }
                    _ => None,
                })
                .context("Missing message name")?;
            let msg = Message {
                id: MessageId::new(key)?,
                name,
                key: None,
                variables: Variables::new().with(var("signal_payload"), Value::Text(note.into())),
            };
            anyhow::ensure!(
                msg.correlate(engine, Some(&InstanceId::new(self.id.to_string())?))
                    .await?
                    == Published::Correlated,
                "Niro found no open receiver for this message."
            );
        }
        Ok(())
    }
}

fn process_view(instance: niro::engine::InstanceView) -> Result<Json> {
    let mut active = vec![];
    let mut reviews = vec![];
    let mut signals = vec![];
    for wait in &instance.waits {
        active.push(wait.at.node());
        match &wait.on {
            WaitOn::Task(t) if matches!(t.kind, TaskKind::User) => {
                reviews.push(json!({"task":t.id,"node":wait.at.node()}))
            }
            WaitOn::Message => {
                signals.push(json!({"task":wait.at.to_string(),"node":wait.at.node()}))
            }
            _ => (),
        }
    }
    active.extend(instance.arrivals.iter().map(|a| &a.join));
    let status = match instance.state {
        InstanceState::Completed { .. } => "Completed",
        InstanceState::Failed { .. } => "Failed",
        InstanceState::Terminated { .. } => "Ended",
        InstanceState::Active if !instance.incidents.is_empty() => "Incident",
        InstanceState::Active if !reviews.is_empty() => "Awaiting review",
        InstanceState::Active if !signals.is_empty() => "Parked",
        _ => "Running",
    };
    let detail = instance
        .incidents
        .iter()
        .map(|i| {
            format!(
                "Incident {} at {} ({:?}). Check the registered worker and the task inputs.",
                i.id, i.activity, i.cause
            )
        })
        .collect::<Vec<_>>()
        .join("\n");
    Ok(
        json!({"status":status,"active":active,"reviews":reviews,"signals":signals,"variables":instance.variables,"events":[],"detail":detail}),
    )
}
fn case_view(case: niro::case::run::CaseView) -> Json {
    let reviews: Vec<_> = case
        .tasks
        .iter()
        .map(|t| json!({"task":t.task,"node":t.instance.item()}))
        .collect();
    let active: Vec<_> = case
        .items
        .iter()
        .filter(|i| i.status == ItemStatus::Active)
        .map(|i| i.instance.item())
        .collect();
    let events: Vec<_> = case
        .items
        .iter()
        .map(|i| json!({"event":format!("{:?}",i.status),"node":i.instance.item()}))
        .collect();
    let status = match case.state {
        CaseState::Completed => "Completed",
        CaseState::Terminated => "Ended",
        CaseState::Active if !reviews.is_empty() => "Awaiting review",
        _ => "Running",
    };
    json!({"status":status,"active":active,"reviews":reviews,"signals":[],"variables":{},"events":events,"detail":null})
}
