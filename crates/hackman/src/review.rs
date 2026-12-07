use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
#[derive(Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Guide {
    pub reviewer: String,
    pub instructions: String,
    pub approval: bool,
}
pub fn guides(xml: &str) -> Result<BTreeMap<String, Guide>> {
    let doc = roxmltree::Document::parse(xml)?;
    let mut out = BTreeMap::new();
    const BPMN: &str = "http://www.omg.org/spec/BPMN/20100524/MODEL";
    for entry in doc.descendants().filter(|n| {
        n.has_tag_name((BPMN, "documentation"))
            && n.attribute("textFormat") == Some("application/vnd.hackman.review+json")
    }) {
        let node = entry.parent_element().context("Review task is missing")?;
        ensure!(
            node.has_tag_name((BPMN, "userTask")),
            "Review settings belong to a human task"
        );
        let key = node
            .attribute("id")
            .context("Human review needs a node ID")?;
        let guide = serde_json::from_str(entry.text().unwrap_or_default())
            .with_context(|| format!("Invalid review settings on {key}"))?;
        ensure!(
            out.insert(key.into(), guide).is_none(),
            "Duplicate review settings on {key}"
        );
    }
    Ok(out)
}
