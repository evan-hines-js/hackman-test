//! Capture terminal build evidence from the exact inputs, pinned actions and
//! outputs that the queue folded. A signer can retry this snapshot after replay.
use crate::queue::Run;
use brando_core::json::Json;
use serde_json::{Value, json};

pub fn evidence(id: &str, run: &Run, started: Option<i64>, finished: i64) -> Option<Json> {
    let event = run.event.tree().ok()?;
    let repo = event["repo"].as_str()?;
    let reference = event["ref"].as_str().unwrap_or("refs/heads/main");
    let subjects: Vec<_> = run
        .jobs
        .iter()
        .filter_map(|j| j.outputs.get("subjects"))
        .filter_map(|raw| serde_json::from_str::<Vec<Value>>(raw).ok())
        .flatten()
        .filter_map(subject)
        .collect();
    if subjects.is_empty() {
        return None;
    }
    let path = event["workflow_path"].as_str().unwrap_or(&run.name);
    let mut materials = vec![];
    if let Some(sha) = event["sha"].as_str() {
        materials.push(json!({"uri":format!("git+{repo}@{reference}"),"digest":{"gitCommit":sha}}));
    }
    for (action, sha) in &run.action_revisions {
        materials.push(if sha.len() == 64 {
            json!({"uri":format!("urn:brokkr:action:{action}"),"digest":{"sha256":sha}})
        } else {
            json!({"uri":format!("git+https://github.com/{action}"),"digest":{"gitCommit":sha}})
        });
    }
    Some(Json::from(
        &json!({"subjects":subjects,"run":id,"repository":repo,"reference":reference,
        "path":path,"materials":materials,"outcome":run.outcome(),"started":started,"finished":finished}),
    ))
}
fn subject(raw: Value) -> Option<Value> {
    let name = raw["name"].as_str().filter(|n| !n.is_empty())?;
    let digests = match raw.get("digest") {
        Some(v) => v.clone(),
        None => json!({"sha256":raw["sha256"].as_str()?}),
    };
    let algorithms = digests.as_object()?;
    if algorithms.is_empty()
        || !algorithms.iter().all(|(k, v)| {
            !k.is_empty()
                && v.as_str().is_some_and(|d| {
                    !d.is_empty()
                        && d.bytes().all(|c| c.is_ascii_hexdigit())
                        && match k.as_str() {
                            "sha256" => d.len() == 64,
                            "sha512" => d.len() == 128,
                            "sha1" => d.len() == 40,
                            _ => true,
                        }
                })
        })
    {
        return None;
    }
    Some(json!({"name":name,"digest":digests}))
}
