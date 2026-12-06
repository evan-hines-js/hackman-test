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
pub enum Compiled {
    Process(Definition),
    Case(CaseDefinition),
}
impl Model {
    pub fn compile(&self) -> Result<Compiled> {
        ensure!(!self.name.trim().is_empty(), "Give the model a name.");
        match self.kind {
            Kind::Bpmn => niro::compile(Xml::new(&self.xml))
                .map(Compiled::Process)
                .map_err(|e| anyhow::anyhow!("{e}")),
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
