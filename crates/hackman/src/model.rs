use anyhow::{Context, Result, ensure};
use niro::{Definition, Xml, case::CaseDefinition};
use serde::{Deserialize, Serialize};
pub const NATIVE: &str = "summarize-text";
pub const AGENT: &str = "agent-review";
#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Bpmn,
    Cmmn,
}
#[derive(Clone, Serialize, Deserialize)]
pub struct Model {
    pub name: String,
    pub kind: Kind,
    pub xml: String,
}
pub const INPUT_FORMAT: &str = "application/schema+yaml";
pub struct Inputs {
    pub schema: serde_json::Value,
    validator: jsonschema::Validator,
}
impl Inputs {
    fn read(xml: &str) -> Result<Option<std::sync::Arc<Self>>> {
        let doc = roxmltree::Document::parse(xml)?;
        let ns = "http://www.omg.org/spec/BPMN/20100524/MODEL";
        let mut declarations = doc
            .root_element()
            .children()
            .filter(|n| n.has_tag_name((ns, "process")))
            .flat_map(|p| p.children())
            .filter(|n| {
                n.has_tag_name((ns, "documentation"))
                    && n.attribute("textFormat") == Some(INPUT_FORMAT)
            });
        let Some(node) = declarations.next() else {
            return Ok(None);
        };
        ensure!(
            declarations.next().is_none(),
            "Declare the process input schema only once."
        );
        let schema: serde_json::Value = serde_yaml::from_str(node.text().unwrap_or_default())
            .context("Read the process input schema as YAML")?;
        ensure!(
            schema["type"] == "object",
            "The process input schema must declare type: object."
        );
        let validator =
            jsonschema::draft202012::new(&schema).context("Invalid process input schema")?;
        Ok(Some(std::sync::Arc::new(Self { schema, validator })))
    }
    pub fn check(&self, variables: &serde_json::Value) -> Result<()> {
        if let Err(error) = self.validator.validate(variables) {
            let path = error.instance_path().to_string();
            if path.is_empty() {
                anyhow::bail!("Invalid process inputs: {error}");
            }
            anyhow::bail!("Invalid process input at {path}: {error}");
        }
        Ok(())
    }
}
pub enum Compiled {
    Process(Definition, Option<std::sync::Arc<Inputs>>),
    Case(CaseDefinition),
}
impl Model {
    pub fn compile(&self) -> Result<Compiled> {
        ensure!(!self.name.trim().is_empty(), "Give the model a name.");
        match self.kind {
            Kind::Bpmn => {
                crate::review::guides(&self.xml)?;
                let def = niro::compile(Xml::new(&self.xml)).map_err(|e| anyhow::anyhow!("{e}"))?;
                Ok(Compiled::Process(def, Inputs::read(&self.xml)?))
            }
            Kind::Cmmn => niro::case::compile(Xml::new(&self.xml))
                .map(Compiled::Case)
                .map_err(|e| anyhow::anyhow!("{e}")),
        }
    }
    pub fn workflow(yaml: &str) -> Result<Self> {
        let workflow =
            gha::workflow::Workflow::parse(yaml).context("Read GitHub Actions workflow")?;
        let jobs = workflow.plan()?;
        let process = gha::process::Process::compile(&jobs)?;
        let m = Self {
            name: workflow.name.unwrap_or_else(|| "Imported workflow".into()),
            kind: Kind::Bpmn,
            xml: process.xml,
        };
        m.compile()?;
        Ok(m)
    }
}
