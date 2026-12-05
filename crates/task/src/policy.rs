//! Central admission runs against the fully specified OpenShell launch configuration.
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Revision {
    pub revision: Option<String>,
    pub governance: Governance,
}

pub type Labels = BTreeMap<String, String>;
pub type Checks = BTreeMap<String, Value>;

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Governance {
    pub agents: BTreeMap<String, Profile>,
    pub policies: BTreeMap<String, Requirement>,
    pub exceptions: Vec<Exception>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Profile {
    pub labels: Labels,
    pub sandbox: Sandbox,
    #[serde(default)]
    pub additional: Checks,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
#[serde(deny_unknown_fields, default)]
pub struct Sandbox {
    pub tasks: BTreeMap<String, Entrypoint>,
    pub workflow_steps: bool,
    pub policy: Value,
    pub source: Option<ImageSource>,
    pub provision_timeout_seconds: Option<std::num::NonZeroU32>,
    pub create_retry_seconds: Option<u32>,
    pub providers: Vec<String>,
    pub environment: Labels,
    pub annotations: Labels,
    pub cpu: Option<String>,
    pub memory: Option<String>,
    pub gpu: Option<u32>,
    pub driver_config: Option<Value>,
    pub expose: Option<u16>,
    pub expose_authorization_mode: Option<String>,
    pub restart_policy: Option<String>,
    pub tty: bool,
    pub approval_mode: Option<String>,
}

/// The profile owns argv. Workflow input is delivered exclusively on stdin.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Entrypoint {
    pub program: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub output: OutputFormat,
}

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OutputFormat {
    #[default]
    Text,
    Report,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ImageSource {
    Image(String),
    Template(String),
    RootfsArchive(String),
}

pub struct Launch<'a> {
    pub source: &'a ImageSource,
    pub handler: Handler<'a>,
}

pub enum Handler<'a> {
    WorkflowSteps,
    Task(&'a Entrypoint),
}

impl Sandbox {
    pub fn handler(&self, service: Option<&str>) -> Option<Launch<'_>> {
        let source = self.source.as_ref()?;
        let handler = match service {
            Some(name) => self.tasks.get(name).map(Handler::Task),
            None => self.workflow_steps.then_some(Handler::WorkflowSteps),
        }?;
        Some(Launch { source, handler })
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Requirement {
    pub selector: Labels,
    pub requires: Checks,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Exception {
    pub agent: String,
    pub policy: String,
    // Bind the approval to the exact requirement that was reviewed.
    pub approved_requirement: Requirement,
    pub reason: String,
    pub expires_at: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Admission {
    pub labels: Labels,
    pub sandbox: Sandbox,
    pub required: Vec<String>,
    pub excepted: Vec<String>,
}

fn validate_checks(checks: &Checks) -> Result<()> {
    let shape = serde_json::to_value(Sandbox::default())?;
    for pointer in checks.keys() {
        let root = pointer.strip_prefix('/').and_then(|p| p.split('/').next());
        ensure!(
            root.is_some_and(|r| shape.get(r).is_some()),
            "unknown sandbox field in {pointer}"
        );
    }
    Ok(())
}

fn enforce(checks: &Checks, spec: &Value, name: &str) -> Result<()> {
    for (field, expected) in checks {
        ensure!(
            spec.pointer(field) == Some(expected),
            "{name} requires a different value for {field}"
        );
    }
    Ok(())
}

fn inherit_sections(spec: &mut Value, checks: &Checks) {
    // A centrally assigned native policy section can be inherited.
    // Existing sections are checked as a whole, including empty allowlists.
    for (pointer, value) in checks {
        if let Some(section) = pointer.strip_prefix("/policy/")
            && !section.is_empty()
            && !section.contains(['/', '~'])
            && let Some(policy) = spec["policy"].as_object_mut()
        {
            policy
                .entry(section.to_owned())
                .or_insert_with(|| value.clone());
        }
    }
}

impl Sandbox {
    fn validate(&self) -> Result<()> {
        openshell_policy_schema::parse_policy_bytes(&serde_json::to_vec(&self.policy)?)
            .map_err(|e| anyhow::anyhow!("OpenShell policy: {e:#}"))?;
        ensure!(
            self.source.is_some() || (self.tasks.is_empty() && !self.workflow_steps),
            "select a sandbox source before enabling workloads"
        );
        if let Some(ImageSource::Template(name)) = &self.source {
            ensure!(
                !name.trim().is_empty() && !name.contains(['\0', '\n', '\r']),
                "invalid sandbox template name"
            );
        }
        for (name, value) in &self.environment {
            ensure!(
                !name.contains(['\n', '\r', '\0']),
                "OpenShell environment variable names must be single-line text"
            );
            ensure!(
                !value.contains(['\n', '\r', '\0']),
                "OpenShell environment variable {name} must be single-line text. Use compact JSON for configuration."
            );
        }
        for (name, entry) in &self.tasks {
            ensure!(crate::valid_service(name), "invalid task service name");
            ensure!(
                entry.program.starts_with('/')
                    && !entry.program.contains('\0')
                    && entry.args.iter().all(|arg| !arg.contains('\0')),
                "task {name} needs an absolute executable and valid argv"
            );
        }
        if let Some(ImageSource::Image(image)) = &self.source {
            ensure!(
                image
                    .rsplit_once("@sha256:")
                    .is_some_and(|(repo, digest)| !repo.is_empty()
                        && !repo.starts_with('/')
                        && !repo.starts_with('.')
                        && digest.len() == 64
                        && digest.bytes().all(|b| b.is_ascii_hexdigit())),
                "sandbox image must be pinned by digest"
            );
        }
        if let Some(ImageSource::RootfsArchive(name)) = &self.source {
            ensure!(
                !name.starts_with('.')
                    && name
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
                    && [".tar", ".tar.gz", ".tgz"]
                        .iter()
                        .any(|ext| name.ends_with(ext)),
                "select a rootfs archive from the worker image directory"
            );
        }
        ensure!(
            self.driver_config.as_ref().is_none_or(Value::is_object),
            "driver configuration must be a driver-keyed object"
        );
        ensure!(
            self.expose != Some(0) && self.gpu != Some(0),
            "exposed ports and GPU counts must be positive"
        );
        for (value, choices) in [
            (self.approval_mode.as_deref(), &["manual", "auto"][..]),
            (
                self.restart_policy.as_deref(),
                &["never", "on-failure", "always"][..],
            ),
            (
                self.expose_authorization_mode.as_deref(),
                &["strip", "bearer-passthrough"][..],
            ),
        ] {
            ensure!(
                value.is_none_or(|v| choices.contains(&v)),
                "invalid sandbox mode"
            );
        }
        Ok(())
    }
}

impl Governance {
    pub fn validate(&self) -> Result<()> {
        for (name, rule) in &self.policies {
            ensure!(
                !name.trim().is_empty() && !rule.requires.is_empty(),
                "policy requires a name and at least one check"
            );
            validate_checks(&rule.requires)?;
        }
        for (id, agent) in &self.agents {
            ensure!(!id.trim().is_empty(), "agent identity required");
            agent.sandbox.validate()?;
            for key in agent
                .labels
                .keys()
                .chain(agent.sandbox.environment.keys())
                .chain(agent.sandbox.annotations.keys())
            {
                ensure!(
                    !key.is_empty() && !key.contains('='),
                    "invalid metadata key"
                );
            }
            validate_checks(&agent.additional)?;
        }
        for waiver in &self.exceptions {
            ensure!(
                self.agents.contains_key(&waiver.agent)
                    && self.policies.contains_key(&waiver.policy)
                    && !waiver.reason.trim().is_empty()
                    && waiver.expires_at > 0,
                "exception requires a known agent, policy, reason and expiry"
            );
        }
        Ok(())
    }

    pub fn admit(&self, id: &str, now: i64) -> Result<Admission> {
        let agent = self
            .agents
            .get(id)
            .context("agent has no centrally assigned profile")?;
        let mut spec = serde_json::to_value(&agent.sandbox)?;
        // These native settings can only remove capabilities. Other local checks
        // are admission predicates and cannot mutate the launch configuration.
        for (pointer, value) in &agent.additional {
            let restrictive = match pointer.as_str() {
                "/providers" => value.as_array().is_some_and(Vec::is_empty),
                "/policy/network_policies" => {
                    value.as_object().is_some_and(serde_json::Map::is_empty)
                }
                "/approval_mode" => value.as_str() == Some("manual"),
                _ => false,
            };
            if restrictive && let Some(field) = spec.pointer_mut(pointer) {
                *field = value.clone();
            }
        }
        let mut required = vec![];
        let mut excepted = vec![];
        for (name, rule) in &self.policies {
            if !rule
                .selector
                .iter()
                .all(|(k, v)| agent.labels.get(k) == Some(v))
            {
                continue;
            }
            if self.exceptions.iter().any(|e| {
                e.agent == id
                    && e.policy == *name
                    && e.approved_requirement == *rule
                    && now < e.expires_at
            }) {
                excepted.push(name.clone());
            } else {
                inherit_sections(&mut spec, &rule.requires);
                required.push(name.clone());
            }
        }
        for name in &required {
            enforce(&self.policies[name].requires, &spec, name)?;
        }
        enforce(&agent.additional, &spec, "agent policy")?;
        let sandbox: Sandbox = serde_json::from_value(spec)?;
        sandbox.validate()?;
        Ok(Admission {
            labels: agent.labels.clone(),
            sandbox,
            required,
            excepted,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn config() -> Governance {
        serde_json::from_value(json!({
            "agents":{"a":{"labels":{"env":"prod"},"sandbox":{"policy":{"version":1}}}},
            "policies":{"protected":{"selector":{"env":"prod"},"requires":{"/policy/network_policies":{}}}},
            "exceptions":[]
        })).unwrap()
    }

    #[test]
    fn required_section_is_inherited_and_cannot_be_overridden() {
        let mut g = config();
        assert_eq!(
            g.admit("a", 0).unwrap().sandbox.policy["network_policies"],
            json!({})
        );
        assert!(g.admit("unknown", 0).is_err());
        g.agents.get_mut("a").unwrap().sandbox.policy["network_policies"] = json!({"forge":{}});
        assert!(g.admit("a", 0).is_err());
    }

    #[test]
    fn environment_validation_names_the_key_without_disclosing_the_value() {
        let mut g = config();
        for suffix in ["\n", "\r", "\0"] {
            g.agents
                .get_mut("a")
                .unwrap()
                .sandbox
                .environment
                .insert("CONFIG".into(), format!("private{suffix}"));
            let message = g.validate().unwrap_err().to_string();
            assert!(message.contains("CONFIG") && !message.contains("private"));
            assert!(g.admit("a", 0).is_err());
        }
    }

    #[test]
    fn native_schema_checks_profile_and_inherited_settings() {
        let mut g = config();
        g.policies
            .get_mut("protected")
            .unwrap()
            .requires
            .insert("/policy/filesystem_policy".into(), json!({"read_only": 3}));
        assert!(g.admit("a", 0).is_err());
        g.agents.get_mut("a").unwrap().sandbox.policy["filesystem_policy"] =
            json!({"read_only": 3});
        assert!(g.validate().is_err());
    }

    #[test]
    fn exception_is_bound_to_agent_policy_contents_and_expiry() {
        let mut g = config();
        g.agents.get_mut("a").unwrap().sandbox.policy["network_policies"] = json!({"forge":{}});
        g.agents.insert("b".into(), g.agents["a"].clone());
        g.exceptions.push(Exception {
            agent: "a".into(),
            policy: "protected".into(),
            approved_requirement: g.policies["protected"].clone(),
            expires_at: 10,
            reason: "migration".into(),
        });
        assert_eq!(g.admit("a", 9).unwrap().excepted, ["protected"]);
        assert!(g.admit("b", 9).is_err());
        assert!(g.admit("a", 10).is_err());
        g.policies
            .get_mut("protected")
            .unwrap()
            .requires
            .insert("/providers".into(), json!([]));
        assert!(g.admit("a", 9).is_err());
    }

    #[test]
    fn local_checks_can_remove_access_and_cannot_grant_access() {
        let mut g = config();
        let agent = g.agents.get_mut("a").unwrap();
        agent.sandbox.providers = vec!["forge".into()];
        agent.additional.insert("/providers".into(), json!([]));
        assert!(g.admit("a", 1).unwrap().sandbox.providers.is_empty());
        g.agents
            .get_mut("a")
            .unwrap()
            .additional
            .insert("/policy/network_policies".into(), json!({"external":{}}));
        assert!(g.admit("a", 1).is_err());
    }
}
