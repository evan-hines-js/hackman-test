//! Stock actions/runner evaluates template tokens and executes the original
//! steps. The control plane supplies their typed wire representation.
use anyhow::Result;
use brokkr_engine::{
    queue::{Assignment, JobId},
    workflow::{JobSpec, Step, next_interpolation, scalar},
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

pub fn token(s: &str) -> Value {
    let mut rest = s;
    let mut format = String::new();
    let mut args = vec![];
    loop {
        let (literal, expr, suffix) = match next_interpolation(rest) {
            Ok(Some(parts)) => parts,
            Ok(None) => break,
            Err(_) => return json!(s),
        };
        if literal.is_empty() && args.is_empty() && suffix.is_empty() {
            return json!({"type":3,"expr":expr});
        }
        format.push_str(&escape(literal));
        format.push_str(&format!("{{{}}}", args.len()));
        args.push(expr);
        rest = suffix;
    }
    if args.is_empty() {
        return json!(s);
    }
    format.push_str(&escape(rest));
    json!({"type":3,"expr":format!("format('{format}', {})",args.join(", "))})
}
fn escape(s: &str) -> String {
    s.replace('\'', "''").replace('{', "{{").replace('}', "}}")
}
fn mapping(v: &Value) -> Value {
    match v {
        Value::Object(map) => {
            json!({"type":2,"map":map.iter().map(|(k,v)|json!({"key":k,"value":mapping(v)})).collect::<Vec<_>>()})
        }
        Value::Array(items) => {
            json!({"type":1,"seq":items.iter().map(mapping).collect::<Vec<_>>()})
        }
        _ => token(&scalar(v)),
    }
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
fn condition(v: Option<&Value>) -> String {
    let Some(s) = v.map(scalar) else {
        return "success()".into();
    };
    let expr = s.trim();
    let expr = expr
        .strip_prefix("${{")
        .and_then(|x| x.strip_suffix("}}"))
        .unwrap_or(expr)
        .trim();
    if has_status_function(expr) {
        expr.into()
    } else {
        format!("success() && ({expr})")
    }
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
fn step(id: &JobId, index: usize, s: &Step) -> Value {
    let number = index + 1;
    let (reference, inputs) = match &s.uses {
        Some(action) => (reference(action), json!(s.with)),
        None => {
            let mut i = json!({"script":s.run});
            if let Some(v) = &s.shell {
                i["shell"] = json!(v);
            }
            if let Some(v) = &s.working_directory {
                i["workingDirectory"] = json!(v);
            }
            (json!({"type":"script"}), i)
        }
    };
    let name = s
        .name
        .clone()
        .or_else(|| s.uses.clone())
        .unwrap_or_else(|| {
            format!(
                "Run {}",
                s.run
                    .as_deref()
                    .unwrap_or_default()
                    .lines()
                    .next()
                    .unwrap_or_default()
            )
        });
    let mut v = json!({"id":guid(id,&format!("step{number}")).to_string(),"type":"action","name":format!("step_{number}"),"contextName":s.id.clone().unwrap_or_else(||format!("step_{number}")),"condition":condition(s.condition.as_ref()),"continueOnError":s.continue_on_error,"displayNameToken":token(&name),"reference":reference,"inputs":mapping(&inputs)});
    if let Some(minutes) = s.timeout_minutes {
        v["timeoutInMinutes"] = json!(minutes);
    }
    if !s.env.is_empty() {
        v["environment"] = mapping(&json!(s.env));
    }
    v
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

fn scoped_variables(spec: &JobSpec, workspace: &Workspace, token: &str) -> Value {
    let mut variables = json!({"system.github.token":{"value":token,"isSecret":true}});
    if let Some(names) = spec
        .call_scope
        .as_ref()
        .and_then(|scope| scope.secrets.as_ref())
    {
        for (alias, source) in names {
            if let Some(value) = workspace.secrets.get(source) {
                variables[alias] = json!({"value":value,"isSecret":true});
            }
        }
    } else {
        for (k, v) in &workspace.secrets {
            variables[k] = json!({"value":v,"isSecret":true});
        }
    }
    variables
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
    let git_ref = event["ref"].as_str().unwrap_or("refs/heads/main");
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
    let github = json!({"event":event.get("github_event").unwrap_or(event),"event_name":event["name"].as_str().unwrap_or("push"),"repository":repo,"repository_owner":repo.split('/').next(),"ref":git_ref,"ref_name":git_ref.strip_prefix("refs/heads/").or_else(||git_ref.strip_prefix("refs/tags/")).unwrap_or(git_ref),"ref_type":if git_ref.starts_with("refs/tags/"){"tag"}else{"branch"},"sha":event["sha"],"workflow":assignment.workflow,"run_id":id.run,"run_number":"1","run_attempt":"1","job":local_job,"actor":event["actor"],"server_url":event["server_url"].as_str().unwrap_or("https://github.com"),"token":token});
    let variables = scoped_variables(spec, workspace, token);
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
    let env = if spec.env.is_empty() {
        vec![]
    } else {
        vec![mapping(&json!(spec.env))]
    };
    let defaults = if spec.defaults.is_empty() {
        vec![]
    } else {
        vec![mapping(&json!({"run":spec.defaults}))]
    };
    let mut msg = json!({"messageType":"PipelineAgentJobRequest","plan":{"scopeIdentifier":"00000000-0000-0000-0000-000000000001","planType":"Build","version":8,"planId":guid(id,"plan").to_string()},"timeline":{"id":guid(id,"timeline").to_string()},"jobId":guid(id,"job").to_string(),"jobName":local_job,"jobDisplayName":spec.name,"requestId":number(id,false),"resources":{"endpoints":[{"id":"00000000-0000-0000-0000-000000000000","name":"SystemVssConnection","url":base,"authorization":{"scheme":"OAuth","parameters":{"AccessToken":access}},"data":{}}]},"variables":variables,"contextData":context_data,"environmentVariables":env,"defaults":defaults,"steps":spec.steps.iter().enumerate().map(|(i,s)|step(id,i,s)).collect::<Vec<_>>()});
    if let Some(image) = &spec.container {
        msg["jobContainer"] = mapping(&json!(image));
    }
    if !spec.services.is_empty() {
        msg["jobServiceContainers"] = mapping(&json!(spec.services));
    }
    msg["brokkrTimeoutSeconds"] = json!(spec.timeout_seconds);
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
        msg["jobOutputs"] = mapping(&json!(spec.outputs));
    }
    Ok(msg)
}
