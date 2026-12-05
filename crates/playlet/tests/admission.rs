use async_trait::async_trait;
use playlet::{AdmissionError, Gate, Inventory, Policy};
use serde_json::json;

const HASH: &str = "sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
const LOCAL: &str = "sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

struct Node;
#[async_trait]
impl Inventory for Node {
    type Error = &'static str;
    async fn sandbox_handler(&self, pod: &str) -> Result<String, Self::Error> {
        match pod {
            "managed" => Ok("playlet".into()),
            "ordinary" => Ok("".into()),
            _ => Err("missing pod"),
        }
    }
    async fn container_sandbox(&self, container: &str) -> Result<String, Self::Error> {
        match container {
            "first" => Ok("managed".into()),
            "second" => Ok("ordinary".into()),
            _ => Err("missing container"),
        }
    }
    async fn image_digests(&self, id: &str) -> Result<Vec<String>, Self::Error> {
        match id {
            LOCAL => Ok(vec![format!("example.org/build@{HASH}")]),
            _ => Err("missing image"),
        }
    }
}

fn gate() -> Gate<Node> {
    let rules = json!([{"image":format!("example.org/build@{HASH}"),"args":["serve"]}]);
    Gate::new(serde_json::from_value(rules).unwrap(), Node)
}

#[tokio::test]
async fn managed_workload_requires_the_same_pinned_image_argv_and_isolation() {
    let runtime = gate();
    let pinned = format!("example.org/build@{HASH}");
    let args = ["serve".into()];
    for image in [&*pinned, LOCAL] {
        assert!(
            runtime
                .container("managed", image, &[], &args, true)
                .await
                .is_ok()
        );
        for (cmd, args, isolated) in [
            (vec!["sh".into()], args.to_vec(), true),
            (vec![], vec!["other".into()], true),
            (vec![], args.to_vec(), false),
        ] {
            assert!(matches!(
                runtime
                    .container("managed", image, &cmd, &args, isolated)
                    .await,
                Err(AdmissionError::Denied(_))
            ));
        }
    }
    for other in [
        "example.org/build:latest".into(),
        format!("other.org/build@{HASH}"),
    ] {
        assert!(matches!(
            runtime.container("managed", &other, &[], &args, true).await,
            Err(AdmissionError::Denied(_))
        ));
    }
    assert!(matches!(
        runtime.container("managed", HASH, &[], &args, true).await,
        Err(AdmissionError::Backend("missing image"))
    ));
    assert!(runtime.sandbox("playlet", true).is_ok());
    assert!(runtime.sandbox("playlet", false).is_err());
}

#[tokio::test]
async fn existing_objects_are_classified_by_runtime_ownership_on_every_start() {
    for runtime in [gate(), gate()] {
        assert!(runtime.sandbox("", false).is_ok());
        assert!(
            runtime
                .container("ordinary", "ordinary:v1", &[], &[], false)
                .await
                .is_ok()
        );
        assert!(matches!(
            runtime.debug_access("first").await,
            Err(AdmissionError::Denied(_))
        ));
        assert!(runtime.debug_access("second").await.is_ok());
        assert!(matches!(
            runtime.debug_access("missing").await,
            Err(AdmissionError::Backend("missing container"))
        ));
        assert!(matches!(
            runtime.container("missing", LOCAL, &[], &[], true).await,
            Err(AdmissionError::Backend("missing pod"))
        ));
    }
}

#[test]
fn invalid_policies_never_reach_the_gate() {
    for image in ["", "latest", HASH, "name@sha256:f"] {
        assert!(serde_json::from_value::<Policy>(json!([{"image":image}])).is_err());
    }
    assert!(
        serde_json::from_value::<Policy>(json!([{"image":format!("x@{HASH}"),"comand":[]}]))
            .is_err()
    );
}
