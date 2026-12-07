//! Project worker outcomes once for live runs and their archived views.
use serde_json::{Value, json};

fn service(node: roxmltree::Node<'_, '_>) -> bool {
    node.has_tag_name(("http://www.omg.org/spec/BPMN/20100524/MODEL", "serviceTask"))
}

fn actions_task(node: roxmltree::Node<'_, '_>) -> bool {
    service(node)
        && (node.attribute(("urn:niro:bpmn:1", "jobType")) == Some(gha::process::JOB_TYPE)
            || node.children().any(|child| {
                child.tag_name().name() == "documentation"
                    && child.attribute("textFormat") == Some("application/vnd.hackman.actions")
            }))
}

pub fn is_workflow(xml: &str) -> bool {
    roxmltree::Document::parse(xml).is_ok_and(|doc| doc.descendants().any(actions_task))
}

pub fn annotate(xml: &str, run: &mut Value) -> anyhow::Result<()> {
    let doc = roxmltree::Document::parse(xml)?;
    let mut failed = Vec::new();
    let mut ci = false;
    for node in doc.descendants().filter(|n| service(*n)) {
        ci |= actions_task(node);
        let Some(id) = node.attribute("id") else {
            continue;
        };
        let value = &run["variables"][format!("{id}_result")];
        let parsed;
        let result = if let Some(s) = value.as_str() {
            parsed = serde_json::from_str::<Value>(s).unwrap_or_default();
            &parsed
        } else {
            value
        };
        if result["status"] == "failure" {
            failed.push(id);
        }
    }
    if ci {
        run["ci_status"] = match run["status"].as_str() {
            Some("Incident" | "Failed") => json!("Failed"),
            _ if !failed.is_empty() => json!("Failed"),
            Some("Completed") => json!("Succeeded"),
            _ => run["status"].clone(),
        };
    }
    run["failed_steps"] = json!(failed);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    const XML: &str = r#"<definitions xmlns="http://www.omg.org/spec/BPMN/20100524/MODEL" xmlns:n="urn:niro:bpmn:1"><process id="p"><serviceTask id="build" n:jobType="gha-job"/></process></definitions>"#;

    #[test]
    fn completed_process_preserves_the_ci_job_verdict_through_archival() {
        let mut run =
            json!({"status":"Completed","variables":{"custom_result":{"status":"failure"}}});
        annotate(XML, &mut run).unwrap();
        assert_eq!(run["ci_status"], "Succeeded");
        for value in [
            json!({"status":"failure"}),
            json!(r#"{"status":"failure"}"#),
        ] {
            run["variables"]["build_result"] = value;
            annotate(XML, &mut run).unwrap();
            let archived: Value =
                serde_json::from_slice(&serde_json::to_vec(&run).unwrap()).unwrap();
            assert_eq!(archived["status"], "Completed");
            assert_eq!(archived["ci_status"], "Failed");
            assert_eq!(archived["failed_steps"], json!(["build"]));
        }
    }
}
