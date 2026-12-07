use anyhow::{Result, ensure};
use brokkr_engine::{
    calls::{Location, Resolver, compile},
    queue::{Dependency, Outcome},
    workflow::JobSpec,
};
use serde_json::json;
use std::collections::BTreeMap;
fn content_chunk(data: &[u8]) -> brokkr_engine::artifacts::Chunk {
    brokkr_engine::artifacts::Chunk {
        sha: brando_crypto::sha256_hex(data),
        bytes: data.len() as u64,
    }
}

struct Library;
impl Resolver for Library {
    async fn read(&self, location: &Location) -> Result<(String, String)> {
        ensure!(
            location.repository == "example/tools"
                && location.file == "child.yml"
                && location.revision == "main",
            "unexpected workflow location"
        );
        Ok((
            "c".repeat(40),
            r#"on:
  workflow_call:
    inputs:
      flag: {type: boolean, required: true}
    secrets:
      named: {}
    outputs:
      answer: {value: '${{ jobs.work.outputs.answer }}'}
jobs:
  work:
    name: Work ${{ inputs.flag }}
    if: inputs.flag
    runs-on: ${{ inputs.flag && 'linux' || 'windows' }}
    outputs:
      answer: '${{ steps.calculate.outputs.answer }}'
    steps:
      - id: calculate
        run: echo answer=done >> "$GITHUB_OUTPUT"
"#
            .into(),
        ))
    }
}
#[tokio::test]
async fn call_bindings_survive_storage_and_only_declared_outputs_return() {
    let yaml = r#"
on:
  workflow_dispatch:
    inputs:
      flag: {type: boolean, default: false}
jobs:
  invoke:
    name: Release ${{ github.ref_name }}
    uses: example/tools/.github/workflows/child.yml@main
    with: {flag: true}
    secrets: {named: '${{ secrets.CALLER_KEY }}'}
  verify:
    needs: invoke
    runs-on: self-hosted
    steps: [{run: echo}]
"#;
    let event = json!({"repo":"example/app","name":"workflow_dispatch","ref":"refs/tags/v2","sha":"a".repeat(40)});
    let wf = compile(yaml, &event, &Library).await.unwrap();
    let mut payloads = Vec::new();
    wf.prepare(|data| {
        let chunk = content_chunk(&data);
        payloads.push(data);
        std::future::ready(Ok(chunk))
    })
    .await
    .unwrap();
    let work: JobSpec = serde_json::from_slice(&payloads[1]).unwrap();
    let verify: JobSpec = serde_json::from_slice(&payloads[2]).unwrap();
    assert_eq!(work.inputs["flag"], true);
    assert_eq!(work.name, "Release v2 / Work true");
    assert_eq!(work.labels, ["linux"]);
    assert_eq!(verify.inputs["flag"], false);
    assert_eq!(
        work.call_scope.unwrap().secrets.unwrap(),
        BTreeMap::from([("named".into(), "CALLER_KEY".into())])
    );
    let dep = Dependency {
        result: Some(Outcome::Success),
        outputs: BTreeMap::from([
            ("answer".into(), "done".into()),
            ("internal".into(), "hidden".into()),
        ]),
    };
    let caller =
        verify.dependencies.unwrap()["invoke"].materialize(&BTreeMap::from([(work.key, dep)]));
    assert_eq!(
        caller.outputs,
        BTreeMap::from([("answer".into(), "done".into())])
    );
}

#[tokio::test]
async fn reusable_workflows_cannot_gain_the_callers_withheld_identity_permission() {
    struct Child(&'static str);
    impl Resolver for Child {
        async fn read(&self, _: &Location) -> Result<(String, String)> {
            Ok((
                "c".repeat(40),
                format!(
                    "on: workflow_call\njobs:\n  work:\n    permissions: {}\n    runs-on: linux\n    steps: [{{run: echo}}]",
                    self.0
                ),
            ))
        }
    }
    let event = json!({"repo":"example/app","sha":"a".repeat(40),"name":"push"});
    for (caller, child, expected) in [
        ("{id-token: write}", "{id-token: write}", Some(true)),
        ("{id-token: write}", "{}", Some(false)),
        ("{}", "{id-token: write}", None),
        ("{}", "{unknown: write}", None),
    ] {
        let source = format!(
            "on: push\npermissions: {caller}\njobs:\n  invoke:\n    uses: example/tools/.github/workflows/child.yml@main"
        );
        let compiled = compile(&source, &event, &Child(child)).await;
        if let Some(permitted) = expected {
            let run = compiled
                .unwrap()
                .prepare(|body| std::future::ready(Ok(content_chunk(&body))))
                .await
                .unwrap();
            assert_eq!(run.jobs[0].header.id_token, permitted);
        } else {
            assert!(compiled.is_err(), "{caller} -> {child}");
        }
    }
}

#[tokio::test]
async fn compiling_a_reusable_call_preserves_or_refuses_its_concurrency_constraint() {
    struct Child(&'static str);
    impl Resolver for Child {
        async fn read(&self, _: &Location) -> Result<(String, String)> {
            let group = self.0;
            Ok((
                "c".repeat(40),
                format!(
                    "on: workflow_call\n{group}jobs:\n  work:\n    runs-on: linux\n    steps: [{{run: echo}}]"
                ),
            ))
        }
    }
    let event = json!({"repo":"example/app","sha":"a".repeat(40),"name":"push"});
    for (group, child) in [
        ("    concurrency: deploy\n", ""),
        ("", "concurrency: deploy\n"),
    ] {
        let source = format!(
            "on: push\njobs:\n  invoke:\n{group}    uses: example/tools/.github/workflows/child.yml@main"
        );
        let error = compile(&source, &event, &Child(child))
            .await
            .err()
            .expect("unsupported call scope");
        assert!(
            error.to_string().contains("requires a call scope"),
            "{error}"
        );
    }
}
