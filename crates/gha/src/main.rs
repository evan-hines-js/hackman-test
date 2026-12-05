//! Translate a GitHub Actions document to executable BPMN on stdout.
use anyhow::{Context, Result, ensure};
use gha::{process::Process, workflow::Workflow};
use std::io::Write;

fn main() -> Result<()> {
    let mut args = std::env::args_os().skip(1);
    let path = args.next().context("usage: gha WORKFLOW.yaml")?;
    ensure!(args.next().is_none(), "usage: gha WORKFLOW.yaml");
    let workflow = Workflow::parse(&std::fs::read_to_string(path)?)?;
    let process = Process::compile(&workflow.plan()?)?;
    std::io::stdout().lock().write_all(process.xml.as_bytes())?;
    Ok(())
}
