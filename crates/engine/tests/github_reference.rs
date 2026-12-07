// Upstream reader cases exercise admission only. No workflow commands are executed.
use brokkr_engine::{
    calls::{self, Location, Resolver},
    workflow::Workflow,
};
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Deserialize)]
struct Case {
    name: String,
    workflow: String,
    accept: bool,
    sources: BTreeMap<String, String>,
    settings: String,
}

#[derive(Deserialize)]
struct HostedVerdict {
    workflow_sha256: String,
    accept: bool,
    evidence: String,
}

struct ReferenceFiles(BTreeMap<String, String>);
impl Resolver for ReferenceFiles {
    fn allows_secret_inheritance(&self, caller: &str, target: &str) -> anyhow::Result<bool> {
        // The fixture resolver serves a single forge. Only repositories bundled with
        // the case can be read, and their owner is given by the fixture path.
        let caller_owner = caller.split_once('/').map(|(owner, _)| owner);
        let target_owner = target.split_once('/').map(|(owner, _)| owner);
        Ok(caller_owner.is_some() && caller_owner == target_owner)
    }

    async fn read(&self, location: &Location) -> anyhow::Result<(String, String)> {
        let key = format!(
            "{}/.github/workflows/{}@{}",
            location.repository, location.file, location.revision
        );
        let file = self
            .0
            .get(&key)
            .ok_or_else(|| anyhow::anyhow!("unknown reference {key}"))?;
        Ok((brando_crypto::sha256_hex(file.as_bytes()), file.clone()))
    }
}

#[tokio::test]
async fn upstream_workflow_admission() {
    let mut differences = BTreeSet::new();
    let mut hosted: BTreeMap<String, HostedVerdict> = serde_json::from_str(include_str!(
        "../../../harness/reference/hosted-admission.json"
    ))
    .expect("invalid hosted admission evidence");
    for line in include_str!("../../../harness/reference/workflows.jsonl").lines() {
        let case: Case = serde_json::from_str(line).expect("invalid reference fixture");
        // Upstream reusable workflows use the contoso organization for secret inheritance.
        let event = serde_json::json!({"name":"push","repo":"contoso/caller","workflow_path":format!(".github/workflows/{}",case.name),"sha":"1111111111111111111111111111111111111111"});
        let options = serde_yaml::from_str(&case.settings).unwrap();
        let result = calls::compile_with_options(
            &case.workflow,
            &event,
            &ReferenceFiles(case.sources),
            &options,
        )
        .await;
        let current = hosted.remove(&case.name).map(|verdict| {
            assert_eq!(
                brando_crypto::sha256_hex(case.workflow.as_bytes()),
                verdict.workflow_sha256,
                "recheck hosted evidence after a fixture changes"
            );
            assert_eq!(
                result.is_ok(),
                verdict.accept,
                "{}: {}",
                case.name,
                verdict.evidence
            );
            verdict.accept
        });
        let expected = if std::env::var_os("GHA_STRICT_REFERENCE").is_some() {
            current.unwrap_or(case.accept)
        } else {
            case.accept
        };
        if result.is_ok() == expected {
            continue;
        }
        if let Err(reason) = &result {
            eprintln!("{}: {reason:#}", case.name);
        }
        let kind = if case.accept {
            "rejected-valid"
        } else {
            "accepted-invalid"
        };
        differences.insert(format!("{kind} {}", case.name));
    }
    assert!(hosted.is_empty(), "hosted evidence names a missing fixture");
    check_gaps(
        &differences,
        include_str!("../../../harness/reference/admission-gaps.txt"),
    );
}

fn check_gaps(differences: &BTreeSet<String>, known: &str) {
    let baseline: BTreeSet<_> = if std::env::var_os("GHA_STRICT_REFERENCE").is_some() {
        BTreeSet::new()
    } else {
        known.lines().map(str::to_owned).collect()
    };
    for item in differences.difference(&baseline) {
        eprintln!("NEW {item}");
    }
    for item in baseline.difference(differences) {
        eprintln!("RESOLVED {item}");
    }
    assert!(
        *differences == baseline,
        "upstream admission discrepancies changed"
    );
}

#[test]
fn every_documented_event_selects_only_matching_workflows() {
    let events: BTreeMap<String, Vec<String>> =
        serde_json::from_str(include_str!("../../../harness/reference/events.json")).unwrap();
    for event in events.keys() {
        for selection in [
            event.clone(),
            format!("[{event}]"),
            format!("{{{event}: {{}}}}"),
        ] {
            let yaml = format!(
                "on: {selection}\njobs: {{job: {{runs-on: self-hosted, steps: [{{run: echo}}]}}}}"
            );
            let workflow = Workflow::parse(&yaml).unwrap();
            for candidate in events.keys() {
                assert_eq!(
                    workflow
                        .matches(&serde_json::json!({"name":candidate}))
                        .unwrap(),
                    event == candidate,
                    "on: {selection} with {candidate}"
                );
            }
        }
    }
}

#[test]
fn activity_and_ref_filters() {
    use serde_json::{Value, json};
    let mut differences = BTreeSet::new();
    let mut check = |case: &str, on: Value, payload: Value, expected| {
        let yaml =
            json!({"on":on,"jobs":{"test":{"runs-on":"self-hosted","steps":[{"run":"echo"}]}}});
        let actual = Workflow::parse(&yaml.to_string())
            .unwrap()
            .matches(&payload)
            .unwrap();
        if actual != expected {
            differences.insert(case.to_owned());
        }
    };
    let events: BTreeMap<String, Vec<String>> =
        serde_json::from_str(include_str!("../../../harness/reference/events.json")).unwrap();
    for (event, actions) in events {
        for action in actions {
            let filter = json!({&event: {"types":[&action]}});
            check(
                &format!("{event}/{action}: match"),
                filter.clone(),
                json!({"name":event,"action":action}),
                true,
            );
            check(
                &format!("{event}/{action}: exclude"),
                filter,
                json!({"name":event,"action":"other-activity"}),
                false,
            );
        }
    }
    let push = json!({"name":"push","ref":"refs/heads/release/v2","changed_files":["src/lib.rs","notes.md"]});
    let tag = json!({"name":"push","ref":"refs/tags/v2","changed_files":[]});
    check(
        "push: branch and path",
        json!({"push":{"branches":["release/**"],"paths":["src/**"]}}),
        push.clone(),
        true,
    );
    check(
        "push: branch negation order",
        json!({"push":{"branches":["release/**","!release/v2"]}}),
        push.clone(),
        false,
    );
    check(
        "push: ignored branch",
        json!({"push":{"branches-ignore":["release/**"]}}),
        push.clone(),
        false,
    );
    check(
        "push: all changed paths ignored",
        json!({"push":{"paths-ignore":["src/**","*.md"]}}),
        push.clone(),
        false,
    );
    check(
        "push: tag filter excludes branch",
        json!({"push":{"tags":["v*"]}}),
        push,
        false,
    );
    check(
        "push: matching tag",
        json!({"push":{"tags":["v*"]}}),
        tag.clone(),
        true,
    );
    check(
        "push: ignored tag",
        json!({"push":{"tags-ignore":["v*"]}}),
        tag,
        false,
    );
    check(
        "pull request: base branch filter",
        json!({"pull_request":{"branches":["main"]}}),
        json!({"name":"pull_request","ref":"refs/pull/42/merge","pull_request":{"base":{"ref":"dev"}}}),
        false,
    );
    for (path, expected) in [
        ("site.js", true),
        ("ui/site.jsx", true),
        ("site.jst", false),
        ("site.jsxx", false),
        ("docs/site.jsx", false),
        ("docs/keep/site.js", true),
    ] {
        check(
            path,
            json!({"push":{"paths":["**/*.jsx?", "!docs/**", "docs/keep/**"]}}),
            json!({"name":"push","ref":"refs/heads/main","changed_files":[path]}),
            expected,
        );
    }
    for (tag, expected) in [
        ("v1.10.1", true),
        ("v2.0.0", true),
        ("v1.x.2", false),
        ("v3.0.1", false),
    ] {
        check(
            tag,
            json!({"push":{"tags":["v[12].[0-9]+.[0-9]+"]}}),
            json!({"name":"push","ref":format!("refs/tags/{tag}")}),
            expected,
        );
    }
    for (pattern, file, expected) in [
        (r"file\[a\]\?\+.js", "file[a]?+.js", true),
        ("[a-zA-Z0-9]+.js", "bC42.js", true),
        ("[a-zA-Z0-9]+.js", "b/C42.js", false),
    ] {
        check(
            file,
            json!({"push":{"paths":[pattern]}}),
            json!({"name":"push","ref":"refs/heads/main","changed_files":[file]}),
            expected,
        );
    }
    check_gaps(
        &differences,
        include_str!("../../../harness/reference/filter-gaps.txt"),
    );
}
