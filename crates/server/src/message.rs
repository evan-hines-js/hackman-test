//! Stock actions/runner evaluates template tokens and executes the original
//! steps. The control plane supplies their typed wire representation.
use anyhow::Result;
use brokkr_engine::{
    queue::{Assignment, JobId},
    template::{self, Scalar},
    workflow::{JobSpec, Step, StepOperation, scalar},
};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use uuid::Uuid;

pub fn guid(id: &JobId, field: &str) -> Uuid {
    let hash = brando_crypto::sha256(format!("brokkr/{}/{}/{field}", id.run, id.index).as_bytes());
    let mut bytes = [0; 16];
    bytes.copy_from_slice(&hash[..16]);
    Uuid::from_bytes(bytes)
}
pub fn number(id: &JobId, cancel: bool) -> i64 {
    let guid = guid(id, "request");
    let mut bytes = [0; 8];
    bytes[2..].copy_from_slice(&guid.as_bytes()[..6]);
    i64::from_be_bytes(bytes) * 2 + 1 + i64::from(cancel)
}

fn token(s: &str) -> Result<Value> {
    Ok(match template::expression(s)? {
        Some(expr) => json!({"type":3,"expr":expr}),
        None => json!(s),
    })
}
fn mapping(v: &Value) -> Result<Value> {
    Ok(match v {
        Value::Object(map) => {
            let mut entries = Vec::with_capacity(map.len());
            for (key, value) in map {
                let key = match template::parse(key)? {
                    Scalar::Literal(s) => json!(s),
                    Scalar::Expression(expr) => json!({"type":3,"expr":expr}),
                    Scalar::Insert => json!({"type":4,"directive":"insert"}),
                };
                entries.push(json!({"key":key,"value":mapping(value)?}));
            }
            json!({"type":2,"map":entries})
        }
        Value::Array(items) => {
            json!({"type":1,"seq":items.iter().map(mapping).collect::<Result<Vec<_>>>()?})
        }
        _ => token(&scalar(v))?,
    })
}
fn context(v: &Value) -> Value {
    match v {
        Value::Array(a) => json!({"t":1,"a":a.iter().map(context).collect::<Vec<_>>()}),
        Value::Object(m) => {
            json!({"t":2,"d":m.iter().map(|(k,v)|json!({"k":k,"v":context(v)})).collect::<Vec<_>>()})
        }
        _ => v.clone(),
    }
}
fn condition(v: Option<&Value>) -> Result<String> {
    let Some(s) = v.map(scalar) else {
        return Ok("success()".into());
    };
    let expr = s.trim();
    let template = template::expression(expr)?;
    let expr = template.as_deref().unwrap_or(expr);
    Ok(if has_status_function(expr) {
        expr.into()
    } else {
        format!("success() && ({expr})")
    })
}
fn has_status_function(expr: &str) -> bool {
    let mut quoted = false;
    let mut word = String::new();
    for c in expr.chars() {
        if c == '\'' {
            quoted = !quoted;
        }
        if quoted {
            word.clear();
            continue;
        }
        if c.is_ascii_alphanumeric() || c == '_' {
            word.push(c.to_ascii_lowercase());
            continue;
        }
        if c == '('
            && matches!(
                word.as_str(),
                "success" | "failure" | "cancelled" | "always"
            )
        {
            return true;
        }
        if !c.is_whitespace() {
            word.clear();
        }
    }
    false
}

fn reference(uses: &str) -> Value {
    if let Some(path) = uses.strip_prefix("./") {
        return json!({"type":"repository","repositoryType":"self","path":path});
    }
    if let Some(image) = uses.strip_prefix("docker://") {
        return json!({"type":"containerRegistry","image":image});
    }
    let (name, rev) = uses.split_once('@').unwrap_or((uses, "main"));
    let mut parts = name.splitn(3, '/');
    let name = format!(
        "{}/{}",
        parts.next().unwrap_or_default(),
        parts.next().unwrap_or_default()
    );
    json!({"type":"repository","repositoryType":"GitHub","name":name,"ref":rev,"path":parts.next().unwrap_or_default()})
}
fn step(id: &JobId, index: usize, s: &Step) -> Result<Value> {
    let number = index + 1;
    let name = s.display_name();
    let display = if s.name.is_some() {
        token(&name)?
    } else {
        // A generated title can end in the middle of a multiline expression.
        token(&name).unwrap_or_else(|_| json!(name))
    };
    let mut v = json!({"id":guid(id,&format!("step{number}")).to_string(),"name":format!("step_{number}"),"contextName":s.id.clone().unwrap_or_else(||format!("step_{number}")),"continueOnError":s.continue_on_error,"displayNameToken":display});
    let (reference, inputs, background) = match &s.operation {
        StepOperation::Uses {
            uses,
            with,
            background,
        } => (reference(uses), json!(with), background),
        StepOperation::Run {
            run,
            working_directory,
            shell,
            background,
        } => {
            let mut inputs = json!({"script":run});
            if let Some(shell) = shell {
                inputs["shell"] = json!(shell);
            }
            if let Some(directory) = working_directory {
                inputs["workingDirectory"] = json!(directory);
            }
            (json!({"type":"script"}), inputs, background)
        }
        StepOperation::Control(control) => {
            v["type"] = json!("backgroundStepControl");
            v["controlType"] = json!(control.keyword());
            v["stepIds"] = json!(control.targets());
            v["condition"] = json!("always()");
            return Ok(v);
        }
    };
    v["type"] = json!("action");
    v["reference"] = reference;
    v["inputs"] = mapping(&inputs)?;
    v["condition"] = json!(condition(s.condition.as_ref())?);
    if *background {
        v["background"] = json!(true);
    }
    if let Some(minutes) = s.timeout_minutes {
        v["timeoutInMinutes"] = json!(minutes);
    }
    if !s.env.is_empty() {
        v["environment"] = mapping(&json!(s.env))?;
    }
    Ok(v)
}

#[derive(Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct Workspace {
    #[serde(default)]
    pub secrets: BTreeMap<String, String>,
    #[serde(default)]
    pub vars: BTreeMap<String, String>,
    pub checkout_token: Option<String>,
}
fn snapshot_refs(sources: &Value) -> Vec<String> {
    let mut refs = Vec::new();
    for (source, docs) in sources.as_object().into_iter().flatten() {
        let ids = docs
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|doc| doc["id"].as_str());
        refs.extend(ids.map(|id| format!("{source}/{id}")));
    }
    refs
}

pub fn build(
    assignment: &Assignment,
    spec: &JobSpec,
    event: &Value,
    base: &str,
    access: &str,
    workspace: &Workspace,
) -> Result<Value> {
    let id = &assignment.id;
    let repo = assignment.repo.as_str();
    // A repository checkout credential cannot express a called workflow's reduced permissions.
    let token = if spec.call_scope.is_some() {
        ""
    } else {
        workspace.checkout_token.as_deref().unwrap_or_default()
    };
    let projected;
    let needs = match &spec.dependencies {
        None => &assignment.needs,
        Some(bindings) => {
            projected = bindings
                .iter()
                .map(|(name, view)| (name.clone(), view.materialize(&assignment.needs)))
                .collect();
            &projected
        }
    };
    let local_job = spec.key.rsplit('.').next().unwrap_or(&spec.key);
    let mut github = brokkr_engine::workflow::github_event_context(event, repo);
    github["workflow"] = json!(assignment.workflow);
    github["run_id"] = json!(id.run);
    github["run_number"] = json!("1");
    github["run_attempt"] = json!("1");
    github["job"] = json!(local_job);
    github["token"] = json!(token);
    let mut variables = json!({});
    for (name, value) in &workspace.secrets {
        variables[name] = json!({"value":value,"isSecret":true});
    }
    variables["system.github.token"] = json!({"value":token,"isSecret":true});
    let mut context_data = json!({"github":context(&github),"strategy":context(&json!({"fail-fast":true,"job-index":id.index,"job-total":assignment.job_count})),"matrix":if spec.matrix.is_empty(){Value::Null}else{context(&json!(spec.matrix))},"needs":context(&json!(needs)),"vars":context(&json!(workspace.vars))});
    if let Some(g) = &spec.strategy {
        context_data["strategy"] = context(
            &json!({"fail-fast":g.fail_fast,"job-index":g.index,"job-total":g.total,"max-parallel":g.parallel}),
        );
    }
    if !spec.inputs.is_empty() {
        context_data["inputs"] = context(&json!(spec.inputs));
    }
    if needs.is_empty() {
        context_data.as_object_mut().map(|m| m.remove("needs"));
    }
    let env = [&spec.workflow_env, &spec.env]
        .into_iter()
        .filter(|layer| !layer.is_empty())
        .map(|layer| mapping(&json!(layer)))
        .collect::<Result<Vec<_>>>()?;
    let defaults = if spec.defaults.is_empty() {
        vec![]
    } else {
        vec![mapping(&json!({"run":spec.defaults}))?]
    };
    let mut msg = json!({"messageType":"PipelineAgentJobRequest","plan":{"scopeIdentifier":"00000000-0000-0000-0000-000000000001","planType":"Build","version":8,"planId":guid(id,"plan").to_string()},"timeline":{"id":guid(id,"timeline").to_string()},"jobId":guid(id,"job").to_string(),"jobName":local_job,"jobDisplayName":spec.name,"requestId":number(id,false),"resources":{"endpoints":[{"id":"00000000-0000-0000-0000-000000000000","name":"SystemVssConnection","url":base,"authorization":{"scheme":"OAuth","parameters":{"AccessToken":access}},"data":{}}]},"variables":variables,"contextData":context_data,"environmentVariables":env,"defaults":defaults,"steps":spec.steps.iter().enumerate().map(|(i,s)|step(id,i,s)).collect::<Result<Vec<_>>>()?});
    if let Some(snapshot) = &spec.snapshot {
        // A condition is evaluated by the runner at the post-job boundary.
        // Encode it as literal expression text, so step outputs remain available.
        msg["snapshot"] = mapping(&serde_json::to_value(snapshot)?)?;
        msg["variables"]["actions_snapshot_preflight_image_gen_pool_check"] =
            json!({"value":"true","isSecret":false});
    }
    if let Some(target) = &spec.environment {
        msg["actionsEnvironment"] = json!({"name":target.name, "url":target.deployment.as_ref().and_then(|d| d.url.as_ref())});
    }
    if let Some(image) = &spec.container {
        msg["jobContainer"] = mapping(&json!(image))?;
    }
    if !spec.services.is_empty() {
        msg["jobServiceContainers"] = mapping(&json!(spec.services))?;
    }
    msg["brokkrTimeoutSeconds"] = json!(spec.timing.limits()?.timeout_seconds);
    if let Some(task) = &spec.agent {
        // Missing predecessor output is a task failure, never a failed poll that strands a lease.
        let context = task
            .context
            .as_ref()
            .and_then(|source| needs.get(&source.job)?.outputs.get(&source.output));
        msg["agentInvocation"] = json!(if task.context.is_some() && context.is_none() {
            brokkr_agent::AgentInvocation::MissingContext
        } else {
            brokkr_agent::AgentInvocation::Ready(brokkr_agent::AgentInput {
                prompt: match (&task.skills, &assignment.admission) {
                    (Some(skills), Some(admission)) => {
                        format!(
                            "{}\n\n{}",
                            skills.instructions(&admission.admission()?),
                            task.prompt
                        )
                    }
                    _ => task.prompt.clone(),
                },
                context: context.cloned(),
                search: event
                    .get("search_evidence")
                    .map(|evidence| brokkr_agent::SearchInput {
                        live: evidence["tool_sources"]
                            .as_object()
                            .is_some_and(|sources| !sources.is_empty()),
                        snapshot_refs: snapshot_refs(&evidence["sources"]),
                    }),
            })
        });
    }
    if !spec.outputs.is_empty() {
        msg["jobOutputs"] = mapping(&json!(spec.outputs))?;
    }
    Ok(msg)
}
