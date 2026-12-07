//! Drive the stock-runner HTTP contract through the real partition owner.
//! Socket-free: the only test adapters are Brando's memory log and stores.
use aws_lc_rs::{
    rand::SystemRandom,
    rsa::KeySize,
    signature::{KeyPair, RSA_PSS_SHA256, RsaKeyPair},
};
use axum::{
    Router,
    body::{Body, to_bytes},
    http::Request,
};
use base64::{
    Engine as _,
    engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD as B64},
};
use brokkr::{api, config::Config, host::Host};
use serde_json::{Value, json};
use tower::ServiceExt;
const ADMIN: &str = "a-test-admin-credential-of-32-characters";
async fn http(
    app: &Router,
    method: &str,
    path: &str,
    auth: &str,
    body: impl Into<Body>,
) -> (u16, Value) {
    let req = Request::builder()
        .method(method)
        .uri(path)
        .header("authorization", auth)
        .header("content-type", "application/json")
        .body(body.into())
        .unwrap();
    let r = app.clone().oneshot(req).await.unwrap();
    let status = r.status().as_u16();
    let b = to_bytes(r.into_body(), 8 << 20).await.unwrap();
    (
        status,
        if b.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&b).unwrap()
        },
    )
}
async fn ok(app: &Router, method: &str, path: &str, auth: &str, body: impl Into<Body>) -> Value {
    let (s, v) = http(app, method, path, auth, body).await;
    assert!((200..300).contains(&s), "{method} {path}: {s} {v}");
    v
}
fn assertion(pair: &RsaKeyPair, rid: &str, url: &str) -> String {
    let payload = json!({"iss":rid,"sub":rid,"aud":url,"exp":chrono::Utc::now().timestamp()+300});
    let input = format!(
        "{}.{}",
        B64.encode(br#"{"alg":"PS256"}"#),
        B64.encode(payload.to_string())
    );
    let mut sig = vec![0; pair.public_key().modulus_len()];
    pair.sign(
        &RSA_PSS_SHA256,
        &SystemRandom::new(),
        input.as_bytes(),
        &mut sig,
    )
    .unwrap();
    format!("{input}.{}", B64.encode(sig))
}
#[tokio::test]
async fn knowledge_credentials_are_write_only_and_bound_to_registered_https_endpoints() {
    let host = Host::open(true).await.unwrap();
    let mut cfg = config();
    cfg.organizations
        .get_mut("octo")
        .unwrap()
        .knowledge_endpoints
        .insert(
            "manuals".into(),
            brokkr::config::KnowledgeEndpoint::Https(
                "https://fixture.invalid/records".parse().unwrap(),
            ),
        );
    let app = api::application(cfg, &host).await.unwrap();
    let auth = format!("Bearer {ADMIN}");
    let base = "/api/orgs/octo/knowledge";
    let path = format!("{base}/bundles/manuals/reader");
    let value = json!({"token":"fixture-only-token"}).to_string();
    assert_eq!(
        http(&app, "PUT", &path, "Bearer other", value.clone())
            .await
            .0,
        401
    );
    assert_eq!(
        http(
            &app,
            "PUT",
            &format!("{base}/bundles/unknown/reader"),
            &auth,
            value.clone()
        )
        .await
        .0,
        422
    );
    assert_eq!(http(&app, "PUT", &path, &auth, value).await.0, 204);
    let public = ok(&app, "GET", base, &auth, "").await;
    assert_eq!(public["endpoints"]["manuals"], "https");
    assert!(!public.to_string().contains("fixture-only-token"));
    assert_eq!(http(&app, "GET", &path, &auth, "").await.0, 405);
    assert_eq!(http(&app, "DELETE", &path, &auth, "").await.0, 204);
    host.stop.request();
    host.owner.await.unwrap().unwrap();
}

#[tokio::test]
async fn searches_queue_independently_and_keep_the_evidence_they_used() {
    let host = Host::open(true).await.unwrap();
    let sample = tempfile::NamedTempFile::new().unwrap();
    let mut cfg = config();
    let org = cfg.organizations.get_mut("octo").unwrap();
    org.knowledge_endpoints.insert(
        "fixture".into(),
        brokkr::config::KnowledgeEndpoint::File(sample.path().into()),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let conn = org.git_connections.get_mut("forge").unwrap();
    conn.repository = Some("octo/skills".into());
    conn.origin = format!("http://{}", listener.local_addr().unwrap())
        .parse()
        .unwrap();
    let fixture=Router::new().route("/api/v1/repos/octo/skills/raw/hackman.yaml",axum::routing::get(||async{
        "sources:\n  offline:\n    type: connection\n    endpoint: fixture\n  guide:\n    type: documents\n    records: []"
    }));
    let forge = tokio::spawn(async move { axum::serve(listener, fixture).await.unwrap() });
    let snapshot = json!({"sources":{"offline":[{"id":"D1","title":"Procedure","text":"Synthetic evidence"}],"guide":[]}});
    std::fs::write(sample.path(), snapshot["sources"]["offline"].to_string()).unwrap();
    let app = api::application(cfg, &host).await.unwrap();
    let auth = format!("Bearer {ADMIN}");
    ok(
        &app,
        "PUT",
        "/api/orgs/octo/knowledge",
        &auth,
        json!({"repository":{"connection":"forge","commit":"a".repeat(40)}}).to_string(),
    )
    .await;
    forge.abort();
    let submit = |question: &'static str, key: &'static str| {
        let req = Request::post("/api/orgs/octo/search")
            .header("authorization", &auth)
            .header("content-type", "application/json")
            .header("idempotency-key", key)
            .body(Body::from(json!({"question":question}).to_string()))
            .unwrap();
        let app = app.clone();
        async move {
            let response = app.oneshot(req).await.unwrap();
            assert!(response.status().is_success());
            let bytes = to_bytes(response.into_body(), 8192).await.unwrap();
            serde_json::from_slice::<Value>(&bytes).unwrap()["run_id"]
                .as_str()
                .unwrap()
                .to_owned()
        }
    };
    let key = "00000000-0000-4000-8000-000000000011";
    let (one, two) = tokio::join!(
        submit("First?", key),
        submit("Second?", "00000000-0000-4000-8000-000000000022")
    );
    assert_ne!(one, two);
    assert_eq!(one, submit("First?", key).await);
    std::fs::write(sample.path(), "{}").unwrap();
    assert_eq!(one, submit("First?", key).await);
    for id in [&one, &two] {
        let path = format!("/api/orgs/octo/search/runs/{id}/evidence");
        assert_eq!(ok(&app, "GET", &path, &auth, "").await, snapshot);
    }
    let url = "/api/orgs/octo/search?active=true&limit=1";
    let first = ok(&app, "GET", url, &auth, "").await;
    let cursor = first["next"].as_str().unwrap();
    let second = ok(&app, "GET", &format!("{url}&before={cursor}"), &auth, "").await;
    assert_ne!(first["runs"][0]["id"], second["runs"][0]["id"]);
    assert!(second["next"].is_null());
    ok(
        &app,
        "POST",
        &format!("/api/orgs/octo/runs/{one}/cancel"),
        &auth,
        "",
    )
    .await;
    let active = ok(&app, "GET", url, &auth, "").await;
    assert_eq!(active["runs"][0]["id"], two);
    assert!(active["next"].is_null());
    assert_eq!(
        ok(&app, "GET", "/api/orgs/octo/search", &auth, "").await["runs"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    host.stop.request();
    host.owner.await.unwrap().unwrap();
}

async fn register(app: &Router) -> String {
    let reg = ok(
        app,
        "POST",
        "/api/orgs/octo/registration-token",
        &format!("Bearer {ADMIN}"),
        "",
    )
    .await;
    enroll(app, &reg).await
}

async fn enroll(app: &Router, reg: &Value) -> String {
    let token = format!("RemoteAuth {}", reg["token"].as_str().unwrap());
    let enrolled = ok(
        app,
        "POST",
        "/api/v3/actions/runner-registration",
        &token,
        "{}",
    )
    .await;
    let auth = format!("Bearer {}", enrolled["token"].as_str().unwrap());
    ok(
        app,
        "GET",
        "/octo/_apis/distributedtask/pools/0/agents",
        &auth,
        "",
    )
    .await;
    let pools = "/octo/_apis/distributedtask/pools";
    ok(app, "GET", pools, &auth, "").await;
    let pair = RsaKeyPair::generate(KeySize::Rsa2048).unwrap();
    let pubkey = pair.public_key();
    let v = json!({"name":"runner","labels":[{"name":"self-hosted"}],"authorization":{"publicKey":{"modulus":STANDARD.encode(pubkey.modulus().big_endian_without_leading_zero()),"exponent":STANDARD.encode(pubkey.exponent().big_endian_without_leading_zero())}}});
    let config = ok(
        app,
        "POST",
        "/octo/_apis/distributedtask/pools/1/agents",
        &auth,
        v.to_string(),
    )
    .await;
    let client = &config["authorization"];
    let jwt = assertion(
        &pair,
        client["clientId"].as_str().unwrap(),
        client["authorizationUrl"].as_str().unwrap(),
    );
    let probe = app
        .clone()
        .oneshot(Request::get(pools).body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(probe.status(), 401);
    assert_eq!(probe.headers()["www-authenticate"], "Bearer");
    let v = ok(
        app,
        "POST",
        "/octo/_apis/oauth2/token",
        "",
        format!("client_assertion={jwt}"),
    )
    .await;
    let listener = format!("Bearer {}", v["access_token"].as_str().unwrap());
    ok(app, "GET", pools, &listener, "").await;
    assert_eq!(
        http(
            app,
            "GET",
            "/other/_apis/distributedtask/pools",
            &listener,
            ""
        )
        .await
        .0,
        401
    );
    listener
}
fn config() -> Config {
    serde_json::from_value(json!({
        "listen":"127.0.0.1:4000", "public_url":"http://localhost:4000",
        "signing_key":"ef".repeat(32), "organizations":{
            "octo":{"admin_token":ADMIN,"git_connections":{"forge":{
                "origin":"http://forge.invalid","webhook_secret":ADMIN
            }}}, "other":{"admin_token":"unrelated-admin-credential-of-32-characters"}
        }
    }))
    .unwrap()
}
#[test]
fn search_uses_the_same_managed_pool_classification_as_job_pickup() {
    let mut cfg = config();
    for (pool, valid) in [("playlet-northline", true), ("stock", false)] {
        cfg.organizations
            .get_mut("octo")
            .unwrap()
            .search_runner_pool = Some(pool.into());
        assert_eq!(cfg.validate().is_ok(), valid, "{pool}");
    }
}

async fn assert_action_download_resolves_pin(app: &Router, plan: &str, job_auth: &str) {
    let pin = "a".repeat(40);
    let actions =
        json!({"actions":[{"nameWithOwner":"actions/hello-world-javascript-action","ref":pin}]});
    let info = ok(
        app,
        "POST",
        &format!("{plan}/actions/downloadinfo"),
        job_auth,
        actions.to_string(),
    )
    .await;
    assert_eq!(
        info["actions"][format!("actions/hello-world-javascript-action@{pin}")]["resolvedSha"],
        pin
    );
}

#[tokio::test]
async fn a_group_grant_reaches_assignment_through_stock_enrollment() {
    let host = Host::open(true).await.unwrap();
    let app = api::application(config(), &host).await.unwrap();
    let admin = format!("Bearer {ADMIN}");
    let request = Request::post("/api/orgs/octo/registration-token")
        .header("authorization", &admin)
        .header("x-brokkr-runner-group", "org/Builders")
        .body(Body::empty())
        .unwrap();
    let response = app.clone().oneshot(request).await.unwrap();
    assert_eq!(response.status(), 200);
    let reg =
        serde_json::from_slice(&to_bytes(response.into_body(), 16384).await.unwrap()).unwrap();
    let listener = enroll(&app, &reg).await;
    let yaml = "on: push\njobs:\n  build:\n    runs-on: {group: organization/builders, labels: self-hosted}\n    steps: [{run: echo}]";
    let run = ok(
        &app,
        "POST",
        "/api/orgs/octo/runs",
        &admin,
        json!({
            "event":{"name":"push","repo":"octo/demo","ref":"refs/heads/main","sha":"f".repeat(40)},
            "workflow":yaml
        })
        .to_string(),
    )
    .await;
    assert!(run["run_id"].is_string());
    let message = ok(
        &app,
        "GET",
        "/octo/_apis/distributedtask/pools/1/messages",
        &listener,
        "",
    )
    .await;
    assert!(message["body"].is_string());
}

#[tokio::test]
async fn stock_wire_registers_redelivers_and_finishes_an_unchanged_action() {
    let config = config();
    let host = Host::open(true).await.unwrap();
    let app = api::application(config, &host).await.unwrap();
    let auth = register(&app).await;
    let admin = format!("Bearer {ADMIN}");
    let yaml = include_str!("../../../conformance/00040_uses_action.yaml");
    let req = json!({"event":{"name":"push","repo":"octo/demo","ref":"refs/heads/main","sha":"f".repeat(40)},"workflow":yaml});
    let run = ok(&app, "POST", "/api/orgs/octo/runs", &admin, req.to_string()).await;
    let queue = "/octo/_apis/distributedtask/pools/1/messages";
    assert_eq!(
        http(
            &app,
            "GET",
            "/other/_apis/distributedtask/pools/1/messages",
            &auth,
            ""
        )
        .await
        .0,
        401
    );
    let first = ok(&app, "GET", queue, &auth, "").await;
    assert_eq!(ok(&app, "GET", queue, &auth, "").await, first);
    let message: Value = serde_json::from_str(first["body"].as_str().unwrap()).unwrap();
    assert_eq!(
        message["steps"][0]["reference"]["name"],
        "actions/hello-world-javascript-action"
    );
    let ack = format!("{queue}/{}", first["messageId"]);
    ok(&app, "DELETE", &ack, &auth, "").await;
    let url = format!(
        "/octo/_apis/distributedtask/scope/build/plans/{}/events",
        message["plan"]["planId"].as_str().unwrap()
    );
    let job_auth = job_bearer(&message);
    assert_eq!(http(&app, "POST", &url, &auth, "{}").await.0, 401);
    let plan = url.strip_suffix("/events").unwrap();
    assert_action_download_resolves_pin(&app, plan, &job_auth).await;
    let step = message["steps"][0]["id"].as_str().unwrap();
    let log = ok(
        &app,
        "POST",
        &format!("{plan}/logs"),
        &job_auth,
        json!({"path":format!("logs/{step}")}).to_string(),
    )
    .await;
    ok(
        &app,
        "POST",
        &format!("{plan}/logs/{}", log["id"]),
        &job_auth,
        "runner test output",
    )
    .await;
    ok(
        &app,
        "PATCH",
        &format!("{plan}/timelines/test/records"),
        &job_auth,
        json!({"value":[{"id":message["jobId"],"type":"Job","workerName":"stock-runner-01"},{"id":step,"type":"Task","state":"completed","result":"succeeded"},{"id":"extra-post","type":"Task","order":5,"name":"Post cleanup","result":"succeeded"}]}).to_string(),
    )
    .await;
    ok(
        &app,
        "PATCH",
        &format!("{plan}/timelines/test/records"),
        &job_auth,
        json!({"value":[{"id":step, "state":null, "result":null, "log":{"id":log["id"]}},
            {"id":message["jobId"],"workerName":null}]})
        .to_string(),
    )
    .await;
    let result =
        json!({"name":"JobCompleted","result":"succeeded","outputs":{"x":{"value":"yes"}}})
            .to_string();
    ok(&app, "POST", &url, &job_auth, result.clone()).await;
    ok(&app, "POST", &url, &job_auth, result).await;
    let shown = ok(
        &app,
        "GET",
        &format!("/api/orgs/octo/runs/{}", run["run_id"].as_str().unwrap()),
        &admin,
        "",
    )
    .await;
    assert_eq!(shown["conclusion"], "success");
    assert_eq!(
        shown["jobs"][0]["runner_steps"].as_array().unwrap().len(),
        1
    );
    assert_eq!(shown["jobs"][0]["runner_steps"][0]["name"], "Post cleanup");
    assert_eq!(shown["jobs"][0]["runner"], "stock-runner-01");
    assert_eq!(shown["jobs"][0]["steps"][0]["log"], "runner test output");
    assert_eq!(shown["jobs"][0]["steps"][0]["conclusion"], "success");
    assert_eq!(shown["jobs"][0]["outputs"]["x"], "yes");
    host.stop.request();
    host.owner.await.unwrap().unwrap();
}

#[tokio::test]
async fn only_an_active_permitted_job_can_exchange_its_bearer_for_workload_identity() {
    use aws_lc_rs::{
        encoding::{AsDer, Pkcs8V1Der},
        signature::{RSA_PKCS1_2048_8192_SHA256, RsaPublicKeyComponents},
    };
    let key = RsaKeyPair::generate(KeySize::Rsa2048).unwrap();
    let der: Pkcs8V1Der = key.as_der().unwrap();
    let private = tempfile::NamedTempFile::new().unwrap();
    std::fs::write(private.path(), der.as_ref()).unwrap();
    let mut config = config();
    config.oidc_key_file = Some(private.path().to_owned());
    let host = Host::open(true).await.unwrap();
    let app = api::application(config, &host).await.unwrap();
    let listener = register(&app).await;
    let admin = format!("Bearer {ADMIN}");
    let endpoint = "/oidc/token?api-version=2.0&audience=brokkr-test";
    for (yaml, permitted, environment) in [
        (
            include_str!("../../../conformance/00000_echo.yaml"),
            false,
            None,
        ),
        (
            include_str!("../../../conformance/00050_oidc.yaml"),
            true,
            None,
        ),
        (
            "on: push\npermissions: {id-token: write}\njobs: {deploy: {runs-on: self-hosted, environment: 'Prod:East', steps: [{run: deploy}]}}",
            true,
            Some("Prod:East"),
        ),
    ] {
        let event = json!({"event":{"name":"push","repo":"octo/demo","ref":"refs/heads/main"},"workflow":yaml});
        ok(
            &app,
            "POST",
            "/api/orgs/octo/runs",
            &admin,
            event.to_string(),
        )
        .await;
        let delivery = ok(
            &app,
            "GET",
            "/octo/_apis/distributedtask/pools/1/messages",
            &listener,
            "",
        )
        .await;
        let msg: Value = serde_json::from_str(delivery["body"].as_str().unwrap()).unwrap();
        let resource = &msg["resources"]["endpoints"][0];
        let bearer = format!(
            "Bearer {}",
            resource["authorization"]["parameters"]["AccessToken"]
                .as_str()
                .unwrap()
        );
        assert_eq!(
            resource["data"]["GenerateIdTokenUrl"].is_string(),
            permitted
        );
        let (s, v) = http(&app, "GET", endpoint, &bearer, "").await;
        if permitted {
            assert_eq!(s, 200);
            let token = v["value"].as_str().unwrap();
            let (signed, sig) = token.rsplit_once('.').unwrap();
            let keys = ok(&app, "GET", "/oidc/jwks", "", "").await;
            let jwk = &keys["keys"][0];
            let public = RsaPublicKeyComponents {
                n: B64.decode(jwk["n"].as_str().unwrap()).unwrap(),
                e: B64.decode(jwk["e"].as_str().unwrap()).unwrap(),
            };
            public
                .verify(
                    &RSA_PKCS1_2048_8192_SHA256,
                    signed.as_bytes(),
                    &B64.decode(sig).unwrap(),
                )
                .unwrap();
            let claims: Value =
                serde_json::from_slice(&B64.decode(signed.split_once('.').unwrap().1).unwrap())
                    .unwrap();
            assert_eq!(claims["environment"].as_str(), environment);
            assert_eq!(
                claims["sub"],
                if environment.is_some() {
                    "repo:octo/demo:environment:Prod%3AEast"
                } else {
                    "repo:octo/demo:ref:refs/heads/main"
                }
            );
            assert_eq!(claims["aud"], "brokkr-test");
        } else {
            assert_eq!(s, 401);
        }
        let plan = msg["plan"]["planId"].as_str().unwrap();
        ok(
            &app,
            "POST",
            &format!("/octo/_apis/distributedtask/scope/build/plans/{plan}/events"),
            &bearer,
            json!({"name":"JobCompleted","result":"succeeded"}).to_string(),
        )
        .await;
        assert_eq!(http(&app, "GET", endpoint, &bearer, "").await.0, 401);
    }
    host.stop.request();
    host.owner.await.unwrap().unwrap();
}

#[tokio::test]
async fn a_webhook_is_authenticated_before_selecting_a_repository() {
    let host = Host::open(true).await.unwrap();
    let app = api::application(config(), &host).await.unwrap();
    let body = r#"{"repository":{"full_name":"other/demo"}}"#;
    for (event, signed, expected) in [
        ("push", false, 401),
        ("push", true, 403),
        ("issues", true, 200),
    ] {
        let sig = if signed {
            hex::encode(brando_crypto::hmac_sha256(
                ADMIN.as_bytes(),
                body.as_bytes(),
            ))
        } else {
            String::new()
        };
        let req = Request::builder()
            .method("POST")
            .uri("/webhooks/git_repo/octo/forge")
            .header("x-gitea-signature", sig)
            .header("x-gitea-event", event)
            .body(Body::from(body))
            .unwrap();
        assert_eq!(
            app.clone().oneshot(req).await.unwrap().status().as_u16(),
            expected
        );
    }
    host.stop.request();
    host.owner.await.unwrap().unwrap();
}

#[tokio::test]
async fn repository_manual_runs_use_the_selected_revision_and_declared_inputs() {
    use axum::{Json, routing::get};
    let sha = "a".repeat(40);
    let yaml = "on:\n  workflow_dispatch:\n    inputs:\n      target:\n        type: choice\n        options: [test, lab]\n        required: true\njobs:\n  build:\n    runs-on: linux\n    steps: [{run: echo}]";
    let push = "on: push\njobs: {build: {runs-on: linux, steps: [{run: echo}]}}";
    let forge = Router::new()
        .route(
            "/api/v1/repos/octo/demo/branches/main",
            get(async || Json(json!({"commit":{"id":"a".repeat(40)}}))),
        )
        .route(
            "/api/v1/repos/octo/demo/raw/.github/workflows/manual.yml",
            get(
                async move |axum::extract::Query(q): axum::extract::Query<
                    std::collections::BTreeMap<String, String>,
                >| {
                    assert_eq!(q.get("ref"), Some(&"a".repeat(40)));
                    yaml
                },
            ),
        )
        .route(
            "/api/v1/repos/octo/demo/raw/.github/workflows/push.yml",
            get(async move || push),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut cfg = config();
    let conn = cfg
        .organizations
        .get_mut("octo")
        .unwrap()
        .git_connections
        .get_mut("forge")
        .unwrap();
    conn.repository = Some("octo/demo".into());
    conn.origin = format!("http://{}", listener.local_addr().unwrap())
        .parse()
        .unwrap();
    let forge = tokio::spawn(async move { axum::serve(listener, forge).await.unwrap() });
    let host = Host::open(true).await.unwrap();
    let app = api::application(cfg, &host).await.unwrap();
    let auth = format!("Bearer {ADMIN}");
    let base = "/api/orgs/octo/repositories/forge";
    let schema = ok(
        &app,
        "GET",
        &format!("{base}/workflows/manual.yml?sha={sha}"),
        &auth,
        "",
    )
    .await;
    assert_eq!(
        schema["inputs"]["target"]["options"],
        json!(["test", "lab"])
    );
    for (file, rev, inputs, status) in [
        ("push.yml", &sha, json!({}), 422),
        ("manual.yml", &"b".repeat(40), json!({"target":"lab"}), 422),
        ("manual.yml", &sha, json!({}), 422),
        ("manual.yml", &sha, json!({"target":"other"}), 422),
        ("manual.yml", &sha, json!({"target":"lab","extra":"x"}), 422),
        ("manual.yml", &sha, json!({"target":"lab"}), 200),
    ] {
        let req = Request::post(format!("{base}/runs"))
            .header("authorization", &auth)
            .header("content-type", "application/json")
            .header("idempotency-key", uuid::Uuid::new_v4().to_string())
            .body(Body::from(
                json!({"workflow":file,"branch":"main","sha":rev,"inputs":inputs}).to_string(),
            ))
            .unwrap();
        let response = app.clone().oneshot(req).await.unwrap();
        let actual = response.status().as_u16();
        let bytes = to_bytes(response.into_body(), 1 << 20).await.unwrap();
        assert_eq!(
            actual,
            status,
            "{file} {inputs}: {}",
            String::from_utf8_lossy(&bytes)
        );
    }
    host.stop.request();
    host.owner.await.unwrap().unwrap();
    forge.abort();
}

#[tokio::test]
async fn signed_dispatch_resolves_default_and_explicit_branches_on_the_forge() {
    use axum::{
        Json,
        extract::{Path, Query},
        routing::get,
    };
    use std::collections::BTreeMap;

    let forge = Router::new()
        .route("/api/v1/repos/octo/demo", get(async || Json(json!({"default_branch":"trunk"}))))
        .route("/api/v1/repos/octo/demo/branches/{branch}", get(async |Path(branch): Path<String>| {
            let marker = match branch.as_str() {
                "trunk" => "a",
                "release/test" => "b",
                _ => panic!("unexpected branch {branch}"),
            };
            Json(json!({"commit":{"id":marker.repeat(40)}}))
        }))
        .route("/api/v1/repos/octo/demo/contents/.github/workflows", get(async || {
            Json(json!([{"type":"file","name":"notify.yml"}]))
        }))
        .route("/api/v1/repos/octo/demo/raw/.github/workflows/notify.yml", get(async |Query(q): Query<BTreeMap<String,String>>| {
            format!("on: repository_dispatch\njobs:\n  notify:\n    name: '${{{{ github.ref }}}} at {}'\n    runs-on: linux\n    steps: [{{run: echo}}]", q["ref"])
        }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut cfg = config();
    cfg.organizations
        .get_mut("octo")
        .unwrap()
        .git_connections
        .get_mut("forge")
        .unwrap()
        .origin = format!("http://{}", listener.local_addr().unwrap())
        .parse()
        .unwrap();
    let server = tokio::spawn(async move { axum::serve(listener, forge).await.unwrap() });
    let host = Host::open(true).await.unwrap();
    let app = api::application(cfg, &host).await.unwrap();
    for (reference, branch, sha) in [
        (None, "trunk", "a"),
        (Some("refs/heads/release/test"), "release/test", "b"),
        (Some("release/test"), "release/test", "b"),
    ] {
        let mut body = json!({"repo":"octo/demo","event_type":"notify"});
        if let Some(reference) = reference {
            body["ref"] = json!(reference);
        }
        let bytes = body.to_string();
        let signature = hex::encode(brando_crypto::hmac_sha256(
            ADMIN.as_bytes(),
            bytes.as_bytes(),
        ));
        let req = Request::post("/webhooks/git_repo/octo/forge/dispatches")
            .header("x-hub-signature-256", format!("sha256={signature}"))
            .body(Body::from(bytes))
            .unwrap();
        let res = app.clone().oneshot(req).await.unwrap();
        assert_eq!(res.status(), 200);
        let result: Value =
            serde_json::from_slice(&to_bytes(res.into_body(), 4096).await.unwrap()).unwrap();
        assert_eq!(result["dispatched"], 1);
        let run = result["run_ids"][0].as_str().unwrap();
        let detail = ok(
            &app,
            "GET",
            &format!("/api/orgs/octo/runs/{run}"),
            &format!("Bearer {ADMIN}"),
            "",
        )
        .await;
        assert_eq!(
            detail["jobs"][0]["name"],
            format!("refs/heads/{branch} at {}", sha.repeat(40))
        );
    }
    server.abort();
    host.stop.request();
    host.owner.await.unwrap().unwrap();
}

#[tokio::test]
async fn signed_push_reads_matching_workflows_at_the_commit_and_deduplicates_delivery() {
    use axum::{Json, extract::Query, routing::get};
    use std::collections::HashMap;

    const SHA: &str = "1234567890123456789012345678901234567890";
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut cfg = config();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    cfg.git_origins.push(origin.parse().unwrap());
    let forge = Router::new()
        .route(
            "/api/v1/repos/octo/demo",
            get(|| async { Json(json!({"full_name":"octo/demo","default_branch":"main"})) }),
        )
        .route(
            "/api/v1/repos/octo/demo/contents/.github/workflows",
            get(|Query(params): Query<HashMap<String, String>>| async move {
                assert_eq!(params["ref"], SHA);
                Json(json!([{"type":"file","name":"ci.yml"},{"type":"file","name":"build.yml"},{"type":"file","name":"a-invalid.yml"}]))
            }),
        )
        .route(
            "/api/v1/repos/octo/demo/raw/.github/workflows/{file}",
            get(|axum::extract::Path(file): axum::extract::Path<String>,
                 Query(params): Query<HashMap<String, String>>,
                 headers: axum::http::HeaderMap| async move {
                assert_eq!(params["ref"], SHA);
                assert_eq!(headers["authorization"], "token fixture-read-token");
                match file.as_str() {
                    "a-invalid.yml" => "on: [",
                    "ci.yml" => "on:\n  push:\n    branches: ['release/v[0-9]+']\n    paths: ['src/**/*.jsx?']\njobs:\n  call:\n    uses: ./.github/workflows/build.yml",
                    "build.yml" => "on: workflow_call\njobs:\n  verify:\n    runs-on: self-hosted\n    steps: [{run: echo connected}]",
                    _ => panic!("unexpected workflow"),
                }
            }),
        );
    let server = tokio::spawn(async move { axum::serve(listener, forge).await.unwrap() });
    let host = Host::open(true).await.unwrap();
    let app = api::application(cfg, &host).await.unwrap();
    let connection = ok(&app, "POST", "/api/orgs/octo/repositories", &format!("Bearer {ADMIN}"),
        json!({"repository":"octo/demo","origin":origin,"webhook_secret":ADMIN,"api_token":"fixture-read-token"}).to_string()).await;
    let path = format!(
        "/webhooks/git_repo/octo/{}",
        connection["id"].as_str().unwrap()
    );
    let mut first = None;
    for (delivery, branch, changed, expected_runs) in [
        ("main", "main", "src/index.js", 0),
        ("docs", "release/v10", "docs/index.js", 0),
        ("test-delivery", "release/v10", "src/index.js", 1),
        ("test-delivery", "release/v10", "src/index.js", 1),
    ] {
        let body = json!({"repository":{"full_name":"octo/demo"},"ref":format!("refs/heads/{branch}"),"after":SHA,"commits":[{"modified":[changed]}]}).to_string();
        let signature = hex::encode(brando_crypto::hmac_sha256(
            ADMIN.as_bytes(),
            body.as_bytes(),
        ));
        let req = Request::post(&path)
            .header("x-gitea-event", "push")
            .header("x-gitea-signature", &signature)
            .header("x-gitea-delivery", delivery)
            .body(Body::from(body.clone()))
            .unwrap();
        let res = app.clone().oneshot(req).await.unwrap();
        assert_eq!(res.status(), 422);
        let result: Value =
            serde_json::from_slice(&to_bytes(res.into_body(), 4096).await.unwrap()).unwrap();
        assert_eq!(
            result["errors"],
            json!([{"workflow":"a-invalid.yml","status":422,"message":"invalid workflow file"}])
        );
        assert_eq!(result["dispatched"], expected_runs);
        if expected_runs == 0 {
            continue;
        }
        let id = result["run_ids"][0].as_str().unwrap().to_owned();
        if let Some(expected) = &first {
            assert_eq!(&id, expected);
        }
        first = Some(id);
    }
    let run = ok(
        &app,
        "GET",
        &format!("/api/orgs/octo/runs/{}", first.unwrap()),
        &format!("Bearer {ADMIN}"),
        "",
    )
    .await;
    assert!(run["jobs"].as_array().unwrap().iter().any(|job| {
        job["name"]
            .as_str()
            .is_some_and(|name| name.contains("verify"))
    }));
    server.abort();
    host.stop.request();
    host.owner.await.unwrap().unwrap();
}

const ARTIFACT_SERVICE: &str = "/twirp/github.actions.results.api.v1.ArtifactService";

async fn artifact_call(app: &Router, method: &str, auth: &str, body: Value) -> Value {
    ok(
        app,
        "POST",
        &format!("{ARTIFACT_SERVICE}/{method}"),
        auth,
        body.to_string(),
    )
    .await
}

fn job_bearer(msg: &Value) -> String {
    format!(
        "Bearer {}",
        msg["resources"]["endpoints"][0]["authorization"]["parameters"]["AccessToken"]
            .as_str()
            .unwrap()
    )
}

async fn delivered_job(app: &Router, listener: &str) -> (Value, String) {
    let delivery = ok(
        app,
        "GET",
        "/octo/_apis/distributedtask/pools/1/messages",
        listener,
        "",
    )
    .await;
    let msg: Value = serde_json::from_str(delivery["body"].as_str().unwrap()).unwrap();
    let resource = &msg["resources"]["endpoints"][0];
    assert_eq!(
        resource["data"]["ResultsServiceUrl"],
        "http://localhost:4000/"
    );
    let auth = job_bearer(&msg);
    (msg, auth)
}

fn signed_path(url: &Value) -> String {
    let url = url::Url::parse(url.as_str().unwrap()).unwrap();
    format!("{}?{}", url.path(), url.query().unwrap())
}

async fn blob_request(
    app: &Router,
    method: &str,
    path: &str,
    body: impl Into<Body>,
) -> (u16, Vec<u8>) {
    let request = Request::builder()
        .method(method)
        .uri(path)
        .body(body.into())
        .unwrap();
    let r = app.clone().oneshot(request).await.unwrap();
    (
        r.status().as_u16(),
        to_bytes(r.into_body(), 1 << 20).await.unwrap().to_vec(),
    )
}

#[tokio::test]
async fn forge_runs_pin_and_serve_the_brokkr_compatibility_archives() {
    let host = Host::open(true).await.unwrap();
    let app = api::application(config(), &host).await.unwrap();
    let listener = register(&app).await;
    let request = json!({"workflow": include_str!("../../../conformance/00070_artifacts.yaml"),
        "event":{"repo":"octo/demo","server_url":"https://forge.example","name":"push"}});
    ok(
        &app,
        "POST",
        "/api/orgs/octo/runs",
        &format!("Bearer {ADMIN}"),
        request.to_string(),
    )
    .await;
    let (msg, auth) = delivered_job(&app, &listener).await;
    let endpoint = format!(
        "/octo/_apis/distributedtask/scope/build/plans/{}/actions/downloadinfo",
        msg["plan"]["planId"].as_str().unwrap()
    );
    let cases = [
        ("actions/upload-artifact", "v4"),
        ("actions/download-artifact", "v4"),
        ("actions/attest-build-provenance", "v1"),
    ];
    let actions = cases.map(|(name, rev)| json!({"nameWithOwner":name,"ref":rev}));
    let request = json!({"actions":actions}).to_string();
    let first = ok(&app, "POST", &endpoint, &auth, request.clone()).await;
    assert_eq!(first, ok(&app, "POST", &endpoint, &auth, request).await);
    for (name, rev) in cases {
        let info = &first["actions"][format!("{name}@{rev}")];
        let url = url::Url::parse(info["tarballUrl"].as_str().unwrap()).unwrap();
        let (status, bytes) = blob_request(&app, "GET", url.path(), "").await;
        assert_eq!(status, 200);
        assert_eq!(brando_crypto::sha256_hex(&bytes), info["resolvedSha"]);
        let zip = url::Url::parse(info["zipballUrl"].as_str().unwrap()).unwrap();
        let (status, bytes) = blob_request(&app, "GET", zip.path(), "").await;
        assert_eq!(status, 200);
        assert!(bytes.starts_with(b"PK"));
    }
    let pin = "f".repeat(40);
    let matching_name = json!({"actions":[{"nameWithOwner":"actions/upload-artifact","ref":pin}]});
    let original = ok(&app, "POST", &endpoint, &auth, matching_name.to_string()).await;
    assert_eq!(
        original["actions"][format!("actions/upload-artifact@{pin}")]["resolvedSha"],
        pin
    );
}

#[tokio::test]
async fn cache_reservations_are_immutable_scoped_and_support_partial_downloads() {
    let host = Host::open(true).await.unwrap();
    let app = api::application(config(), &host).await.unwrap();
    let listener = register(&app).await;
    let request = json!({"workflow":"on: push\njobs: {build: {runs-on: self-hosted, steps: [{run: echo}]}}","event":{"repo":"octo/demo","ref":"refs/heads/main","name":"push"}});
    ok(
        &app,
        "POST",
        "/api/orgs/octo/runs",
        &format!("Bearer {ADMIN}"),
        request.to_string(),
    )
    .await;
    let (_, auth) = delivered_job(&app, &listener).await;
    let call = |method: &str, body: Value| {
        let path = format!("/twirp/github.actions.results.api.v1.CacheService/{method}");
        let (app, auth) = (&app, &auth);
        async move { ok(app, "POST", &path, auth, body.to_string()).await }
    };
    let spec = json!({"key":"prefix-exact","version":"linux-v1"});
    let upload = signed_path(&call("CreateCacheEntry", spec.clone()).await["signed_upload_url"]);
    assert_eq!(
        blob_request(&app, "PUT", &upload, "cached file").await.0,
        201
    );
    assert_eq!(
        call("GetCacheEntryDownloadURL", spec.clone()).await["ok"],
        false
    );
    let mut finalize = spec.clone();
    finalize["size_bytes"] = json!("11");
    assert_eq!(call("FinalizeCacheEntryUpload", finalize).await["ok"], true);
    assert_eq!(call("CreateCacheEntry", spec.clone()).await["ok"], false);
    assert_eq!(
        blob_request(&app, "PUT", &upload, "replacement").await.0,
        409
    );
    assert_eq!(
        call(
            "GetCacheEntryDownloadURL",
            json!({"key":"prefix-exact","version":"other"})
        )
        .await["ok"],
        false
    );
    let hit = call(
        "GetCacheEntryDownloadURL",
        json!({"key":"prefix-other","restore_keys":["prefix-"],"version":"linux-v1"}),
    )
    .await;
    assert_eq!(hit["matched_key"], "prefix-exact");
    let path = signed_path(&hit["signed_download_url"]);
    let req = Request::builder()
        .method("GET")
        .uri(&path)
        .header("x-ms-range", "bytes=7-10")
        .body(Body::empty())
        .unwrap();
    let res = app.clone().oneshot(req).await.unwrap();
    assert_eq!(res.status(), 206);
    assert_eq!(res.headers()["content-range"], "bytes 7-10/11");
    assert_eq!(&to_bytes(res.into_body(), 32).await.unwrap()[..], b"file");
    assert_eq!(
        artifact_call(&app, "ListArtifacts", &auth, json!({})).await["artifacts"],
        json!([])
    );
    host.stop.request();
    host.owner.await.unwrap().unwrap();
}

#[tokio::test]
async fn dependents_download_only_finalized_artifacts_in_committed_block_order() {
    let host = Host::open(true).await.unwrap();
    let app = api::application(config(), &host).await.unwrap();
    let listener = register(&app).await;
    let request = json!({"workflow":include_str!("../../../conformance/00070_artifacts.yaml"),"event":{"repo":"octo/demo","name":"push"}});
    let run = ok(
        &app,
        "POST",
        "/api/orgs/octo/runs",
        &format!("Bearer {ADMIN}"),
        request.to_string(),
    )
    .await;
    let (producer, auth) = delivered_job(&app, &listener).await;
    let request = json!({"workflow_run_backend_id":run["run_id"],"workflow_job_run_backend_id":producer["jobId"],"name":"my-artifact","version":4});
    let reply = artifact_call(&app, "CreateArtifact", &auth, request.clone()).await;
    let upload = signed_path(&reply["signed_upload_url"]);
    for (block_id, data) in [("Yg%3D%3D", "world"), ("YQ%3D%3D", "hello ")] {
        let block = format!("{upload}&comp=block&blockid={block_id}");
        assert_eq!(blob_request(&app, "PUT", &block, data).await.0, 201);
    }
    let blocks = "<BlockList><Latest>YQ==</Latest><Latest>Yg==</Latest></BlockList>";
    assert_eq!(
        blob_request(&app, "PUT", &format!("{upload}&comp=blocklist"), blocks)
            .await
            .0,
        201
    );
    assert_eq!(
        artifact_call(&app, "ListArtifacts", &auth, json!({})).await["artifacts"],
        json!([])
    );
    let mut finalize = request.clone();
    finalize["size"] = json!("11");
    finalize["hash"] = json!(format!(
        "sha256:{}",
        brando_crypto::sha256_hex(b"hello world")
    ));
    let final_id =
        artifact_call(&app, "FinalizeArtifact", &auth, finalize.clone()).await["artifact_id"]
            .clone();
    assert_eq!(
        artifact_call(&app, "FinalizeArtifact", &auth, finalize).await["artifact_id"],
        final_id
    );
    assert!(blob_request(&app, "PUT", &upload, "replaced").await.0 >= 400);
    let plan = producer["plan"]["planId"].as_str().unwrap();
    ok(
        &app,
        "POST",
        &format!("/octo/_apis/distributedtask/scope/build/plans/{plan}/events"),
        &auth,
        json!({"name":"JobCompleted","result":"succeeded"}).to_string(),
    )
    .await;
    let (_, consumer) = delivered_job(&app, &listener).await;
    let list = artifact_call(
        &app,
        "ListArtifacts",
        &consumer,
        json!({"id_filter":final_id}),
    )
    .await;
    assert_eq!(
        list["artifacts"][0]["workflow_job_run_backend_id"],
        producer["jobId"]
    );
    let created = list["artifacts"][0]["created_at"].as_str().unwrap();
    let parsed = chrono::DateTime::parse_from_rfc3339(created).unwrap();
    assert_eq!(
        created,
        parsed.to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
    );
    let response = artifact_call(&app, "GetSignedArtifactURL", &consumer, request).await;
    let download = signed_path(&response["signed_url"]);
    assert_eq!(
        blob_request(&app, "GET", &download, "").await,
        (200, b"hello world".to_vec())
    );
    assert!(blob_request(&app, "PUT", &download, "tamper").await.0 >= 400);
    assert_eq!(
        http(
            &app,
            "POST",
            &format!("{ARTIFACT_SERVICE}/ListArtifacts"),
            &auth,
            "{}"
        )
        .await
        .0,
        401
    );
    host.stop.request();
    host.owner.await.unwrap().unwrap();
}

#[tokio::test]
async fn finalized_build_subjects_are_signed_and_a_retry_returns_the_same_envelope() {
    use aws_lc_rs::{
        encoding::{AsDer, Pkcs8V1Der},
        signature::{RSA_PKCS1_2048_8192_SHA256, RsaPublicKeyComponents},
    };
    let key = RsaKeyPair::generate(KeySize::Rsa2048).unwrap();
    let der: Pkcs8V1Der = key.as_der().unwrap();
    let private = tempfile::NamedTempFile::new().unwrap();
    std::fs::write(private.path(), der.as_ref()).unwrap();
    let mut config = config();
    config.oidc_key_file = Some(private.path().to_owned());
    let host = Host::open(true).await.unwrap();
    let app = api::application(config, &host).await.unwrap();
    let listener = register(&app).await;
    let admin = format!("Bearer {ADMIN}");
    let req = json!({"workflow":include_str!("../../../conformance/00051_provenance.yaml"),"event":{"name":"push","repo":"octo/demo","ref":"refs/heads/main","sha":"a".repeat(40)}});
    let run = ok(&app, "POST", "/api/orgs/octo/runs", &admin, req.to_string()).await;
    let id = run["run_id"].as_str().unwrap();
    let path = format!("/api/orgs/octo/runs/{id}/provenance");
    assert_eq!(http(&app, "GET", &path, &admin, "").await.0, 404);
    let (msg, auth) = delivered_job(&app, &listener).await;
    let plan = msg["plan"]["planId"].as_str().unwrap();
    let subjects = json!([{"name":"artifact.txt","sha256":"bc".repeat(32)}]).to_string();
    ok(&app,"POST",&format!("/octo/_apis/distributedtask/scope/build/plans/{plan}/events"),&auth,json!({"name":"JobCompleted","result":"succeeded","outputs":{"subjects":{"value":subjects}}}).to_string()).await;
    let doc = ok(&app, "GET", &path, &admin, "").await;
    let envelope = &doc["envelope"];
    assert_eq!(doc, ok(&app, "GET", &path, &admin, "").await);
    let payload = STANDARD
        .decode(envelope["payload"].as_str().unwrap())
        .unwrap();
    let statement: Value = serde_json::from_slice(&payload).unwrap();
    assert_eq!(statement, doc["statement"]);
    assert_eq!(statement["subject"][0]["digest"]["sha256"], "bc".repeat(32));
    assert_eq!(
        statement["predicate"]["runDetails"]["metadata"]["invocationId"],
        id
    );
    let ty = envelope["payloadType"].as_str().unwrap();
    let mut pae = format!("DSSEv1 {} {ty} {} ", ty.len(), payload.len()).into_bytes();
    pae.extend(payload);
    let keys = ok(&app, "GET", "/oidc/jwks", "", "").await;
    let k = &keys["keys"][0];
    let verifier = RsaPublicKeyComponents {
        n: B64.decode(k["n"].as_str().unwrap()).unwrap(),
        e: B64.decode(k["e"].as_str().unwrap()).unwrap(),
    };
    verifier
        .verify(
            &RSA_PKCS1_2048_8192_SHA256,
            &pae,
            &STANDARD
                .decode(envelope["signatures"][0]["sig"].as_str().unwrap())
                .unwrap(),
        )
        .unwrap();
    host.stop.request();
    host.owner.await.unwrap().unwrap();
}

#[tokio::test]
async fn repository_history_filters_before_pagination_and_keeps_the_delivered_revision() {
    let host = Host::open(true).await.unwrap();
    let app = api::application(config(), &host).await.unwrap();
    let admin = format!("Bearer {ADMIN}");
    let url = "/api/orgs/octo/runs";
    for (repo, sha) in [("octo/demo", "a"), ("octo/other", "b"), ("octo/demo", "c")] {
        let body = json!({
            "workflow": include_str!("../../../conformance/00000_echo.yaml"),
            "event": {"name":"push","repo":repo,"ref":"refs/heads/topic","sha":sha.repeat(40)}
        });
        ok(&app, "POST", url, &admin, body.to_string()).await;
    }
    let url = format!("{url}?repository=octo%2Fdemo&limit=1");
    let first = ok(&app, "GET", &url, &admin, "").await;
    let before = first["next"].as_str().unwrap();
    let last = ok(&app, "GET", &format!("{url}&before={before}"), &admin, "").await;
    assert!(last["next"].is_null());
    let mut revisions = Vec::new();
    for page in [first, last] {
        let rows = page["runs"].as_array().unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["repository"], "octo/demo");
        assert_eq!(rows[0]["git_ref"], "refs/heads/topic");
        revisions.push(rows[0]["sha"].as_str().unwrap().to_owned());
    }
    revisions.sort();
    assert_eq!(revisions, ["a".repeat(40), "c".repeat(40)]);
    host.stop.request();
    host.owner.await.unwrap().unwrap();
}

#[tokio::test]
async fn run_history_is_tenant_scoped_and_live_lines_survive_reordered_callbacks() {
    let host = Host::open(true).await.unwrap();
    let app = api::application(config(), &host).await.unwrap();
    let listener = register(&app).await;
    let admin = format!("Bearer {ADMIN}");
    let req = json!({"workflow":include_str!("../../../conformance/00000_echo.yaml"),"event":{"name":"push","repo":"octo/demo"}});
    let first = ok(&app, "POST", "/api/orgs/octo/runs", &admin, req.to_string()).await;
    let (msg, auth) = delivered_job(&app, &listener).await;
    let id = first["run_id"].as_str().unwrap();
    let plan = msg["plan"]["planId"].as_str().unwrap();
    let step = msg["steps"][0]["id"].as_str().unwrap();
    let url = format!(
        "/octo/_apis/distributedtask/scope/build/plans/{plan}/timelines/t/records/job/feed"
    );
    for (line, content) in [(2, "two"), (1, "one"), (2, "two")] {
        ok(
            &app,
            "POST",
            &url,
            &auth,
            json!({"startLine":line,"stepId":step,"value":[content]}).to_string(),
        )
        .await;
    }
    let job_record = msg["jobId"].as_str().unwrap();
    let timeline =
        format!("/octo/_apis/distributedtask/scope/build/plans/{plan}/timelines/t/records");
    ok(
        &app,
        "POST",
        &format!("{timeline}/{job_record}/feed"),
        &auth,
        json!({"startLine":1,"value":["Starting sandbox"]}).to_string(),
    )
    .await;
    ok(
        &app,
        "PATCH",
        &timeline,
        &auth,
        json!([{"id":job_record,"issues":[{"type":"error","message":"Provisioning failed"}]}])
            .to_string(),
    )
    .await;
    let shown = ok(
        &app,
        "GET",
        &format!("/api/orgs/octo/runs/{id}"),
        &admin,
        "",
    )
    .await;
    assert_eq!(shown["jobs"][0]["log"], "Starting sandbox\n");
    assert_eq!(
        shown["jobs"][0]["issues"][0]["message"],
        "Provisioning failed"
    );
    assert_eq!(shown["jobs"][0]["steps"][0]["log"], "one\ntwo\n");
    ok(&app, "POST", "/api/orgs/octo/runs", &admin, req.to_string()).await;
    let p1 = ok(&app, "GET", "/api/orgs/octo/runs?limit=1", &admin, "").await;
    let after = p1["next"].as_str().unwrap();
    let p2 = ok(
        &app,
        "GET",
        &format!("/api/orgs/octo/runs?limit=1&before={after}"),
        &admin,
        "",
    )
    .await;
    assert_eq!(p1["runs"].as_array().unwrap().len(), 1);
    assert_ne!(p1["runs"][0]["id"], p2["runs"][0]["id"]);
    assert!(p2["next"].is_null());
    let other = "Bearer unrelated-admin-credential-of-32-characters";
    assert_eq!(
        ok(&app, "GET", "/api/orgs/other/runs", other, "").await["runs"],
        json!([])
    );
    host.stop.request();
    host.owner.await.unwrap().unwrap();
}

#[tokio::test]
async fn environment_settings_require_a_repository_and_stay_out_of_other_jobs() {
    let host = Host::open(true).await.unwrap();
    let app = api::application(config(), &host).await.unwrap();
    let admin = format!("Bearer {ADMIN}");
    let root = "/api/orgs/octo";
    for (resource, name) in [("variables", "TARGET"), ("secrets", "DEPLOY_KEY")] {
        let url = format!("{root}/{resource}/{name}");
        for (scope, status) in [
            ("environment=prod", 422),
            ("repo=octo/demo&environment=", 422),
            ("repo=other/demo&environment=prod", 403),
        ] {
            assert_eq!(
                http(
                    &app,
                    "PUT",
                    &format!("{url}?{scope}"),
                    &admin,
                    r#"{"value":"invalid"}"#
                )
                .await
                .0,
                status
            );
        }
        let res = app
            .clone()
            .oneshot(
                Request::put(format!("{url}?repo=octo/demo&enviroment=prod"))
                    .header("authorization", &admin)
                    .header("content-type", "application/json")
                    .body(Body::from(r#"{"value":"invalid"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), 400);

        ok(
            &app,
            "PUT",
            &format!("{url}?repo=octo/demo&environment=Prod"),
            &admin,
            r#"{"value":"only-production"}"#,
        )
        .await;
        for scope in [
            "",
            "?repo=octo/demo",
            "?repo=octo/demo&environment=staging",
            "?repo=octo/another&environment=prod",
        ] {
            let v = ok(
                &app,
                "GET",
                &format!("{root}/{resource}{scope}"),
                &admin,
                "",
            )
            .await;
            assert_eq!(v["entries"], json!([]));
        }
        let v = ok(
            &app,
            "GET",
            &format!("{root}/{resource}?repo=octo/demo&environment=PROD"),
            &admin,
            "",
        )
        .await;
        let expected = if resource == "secrets" {
            json!({"name":name})
        } else {
            json!({"name":name, "value":"only-production"})
        };
        assert_eq!(v["entries"], json!([expected]));
    }
    let runner = register(&app).await;
    ok(
        &app,
        "POST",
        "/api/orgs/octo/runs",
        &admin,
        json!({"workflow":"jobs: {build: {runs-on: self-hosted, steps: [{run: echo ready}]}}",
               "event":{"name":"push","repo":"octo/demo"}})
        .to_string(),
    )
    .await;
    let (message, _) = delivered_job(&app, &runner).await;
    assert!(message["variables"].get("DEPLOY_KEY").is_none());
    assert!(!message.to_string().contains("only-production"));
    host.stop.request();
    host.owner.await.unwrap().unwrap();
}

#[tokio::test]
async fn protected_environment_releases_its_secret_only_after_authorized_approval() {
    let mut cfg = config();
    cfg.organizations
        .get_mut("octo")
        .unwrap()
        .protected_environments
        .insert(
            "octo/demo".into(),
            vec!["production".to_owned().try_into().unwrap()],
        );
    let host = Host::open(true).await.unwrap();
    let app = api::application(cfg, &host).await.unwrap();
    let admin = format!("Bearer {ADMIN}");
    let root = "/api/orgs/octo";
    for (scope, value) in [("", "repo-value"), ("&environment=production", "env-value")] {
        ok(
            &app,
            "PUT",
            &format!("{root}/secrets/DEPLOY_KEY?repo=octo/demo{scope}"),
            &admin,
            json!({"value":value}).to_string(),
        )
        .await;
    }
    let workflow = "jobs: {deploy: {runs-on: self-hosted, environment: {name: Production, deployment: false}, steps: [{run: deploy}]}}";
    let submitted = ok(
        &app,
        "POST",
        &format!("{root}/runs"),
        &admin,
        json!({"workflow":workflow, "event":{"name":"push","repo":"octo/demo"}}).to_string(),
    )
    .await;
    let run = format!("{root}/runs/{}", submitted["run_id"].as_str().unwrap());
    let approval = format!("{run}/jobs/0/approve-environment");
    let get_job = || ok(&app, "GET", &run, &admin, "");
    assert_eq!(get_job().await["jobs"][0]["status"], "waiting_for_approval");
    assert_eq!(
        http(&app, "POST", &approval, "Bearer unknown", "").await.0,
        401
    );
    assert_eq!(
        get_job().await["jobs"][0]["environment"]["review"],
        "pending"
    );
    for _ in 0..2 {
        ok(&app, "POST", &approval, &admin, "").await;
    }
    let details = get_job().await;
    assert_eq!(
        details["jobs"][0]["environment"]["review"]["approved"]["by"],
        "organization bootstrap"
    );
    assert!(details["jobs"][0]["environment"]["target"]["deployment"].is_null());
    let runner = register(&app).await;
    let (message, _) = delivered_job(&app, &runner).await;
    assert_eq!(
        message["variables"]["DEPLOY_KEY"],
        json!({"value":"env-value","isSecret":true})
    );
    assert_eq!(message["actionsEnvironment"]["name"], "Production");
    host.stop.request();
    host.owner.await.unwrap().unwrap();
}

#[tokio::test]
async fn secret_rotation_preserves_an_unacknowledged_delivery_and_repo_values_shadow_org_values() {
    let host = Host::open(true).await.unwrap();
    let configured = |checkout: &str| {
        let mut cfg = config();
        cfg.organizations
            .get_mut("octo")
            .unwrap()
            .repositories
            .insert(
                "octo/demo".into(),
                brokkr::message::Workspace {
                    checkout_token: Some(checkout.into()),
                    ..Default::default()
                },
            );
        cfg
    };
    let app = api::application(configured("first-checkout"), &host)
        .await
        .unwrap();
    let admin = format!("Bearer {ADMIN}");
    let listener = register(&app).await;
    let path = "/api/orgs/octo/secrets/BUILD_KEY?repo=octo/demo";
    ok(
        &app,
        "PUT",
        "/api/orgs/octo/secrets/BUILD_KEY",
        &admin,
        r#"{"value":"org-wide"}"#,
    )
    .await;
    ok(&app, "PUT", path, &admin, r#"{"value":"first-value"}"#).await;
    let listed = ok(
        &app,
        "GET",
        "/api/orgs/octo/secrets?repo=octo/demo",
        &admin,
        "",
    )
    .await;
    assert!(listed.to_string().contains("BUILD_KEY"));
    assert!(!listed.to_string().contains("first-value"));
    let request = json!({"workflow":include_str!("../../../conformance/00020_needs.yaml"),"event":{"name":"push","repo":"octo/demo"}});
    ok(
        &app,
        "POST",
        "/api/orgs/octo/runs",
        &admin,
        request.to_string(),
    )
    .await;
    let (msg, auth) = delivered_job(&app, &listener).await;
    assert_eq!(
        msg["variables"]["BUILD_KEY"],
        json!({"value":"first-value","isSecret":true})
    );
    ok(&app, "PUT", path, &admin, r#"{"value":"second-value"}"#).await;
    assert_eq!(
        msg["variables"]["system.github.token"]["value"],
        "first-checkout"
    );
    drop(app);
    let app = api::application(configured("rotated-checkout"), &host)
        .await
        .unwrap();
    assert_eq!(delivered_job(&app, &listener).await.0, msg);
    ok(&app, "DELETE", path, &admin, "").await;
    let plan = msg["plan"]["planId"].as_str().unwrap();
    ok(
        &app,
        "POST",
        &format!("/octo/_apis/distributedtask/scope/build/plans/{plan}/events"),
        &auth,
        json!({"name":"JobCompleted","result":"succeeded"}).to_string(),
    )
    .await;
    let (next, _) = delivered_job(&app, &listener).await;
    assert_eq!(
        next["variables"]["system.github.token"]["value"],
        "rotated-checkout"
    );
    assert_eq!(next["variables"]["BUILD_KEY"]["value"], "org-wide");
    host.stop.request();
    host.owner.await.unwrap().unwrap();
}

#[tokio::test]
async fn a_store_change_preserves_the_artifact_destination_and_redacts_its_credentials() {
    let host = Host::open(true).await.unwrap();
    let mut config = config();
    config
        .artifact_origins
        .push("https://s3.test".parse().unwrap());
    let app = api::application(config, &host).await.unwrap();
    let admin = format!("Bearer {ADMIN}");
    let endpoint = "/api/orgs/octo/artifact-storage";
    let mut conn = json!({"endpoint":"https://s3.test","bucket":"builds","region":"us-east-1","access_key_id":"key-identity","secret_access_key":"first-secret"});
    assert_eq!(
        http(&app, "PUT", endpoint, "Bearer wrong", conn.to_string())
            .await
            .0,
        401
    );
    let mut unknown = conn.clone();
    unknown["endpoint"] = json!("https://other.test");
    assert_eq!(
        http(&app, "PUT", endpoint, &admin, unknown.to_string())
            .await
            .0,
        422
    );
    let store = ok(&app, "PUT", endpoint, &admin, conn.to_string()).await;
    conn["secret_access_key"] = json!("rotated-secret");
    assert_eq!(
        ok(&app, "PUT", endpoint, &admin, conn.to_string()).await,
        store
    );
    let list = ok(&app, "GET", endpoint, &admin, "").await;
    assert_eq!(list["active"], store["active"]);
    let listing = list.to_string();
    assert!(!listing.contains("secret") && !listing.contains("key-identity"));
    let listener = register(&app).await;
    let run=ok(&app,"POST","/api/orgs/octo/runs",&admin,json!({"workflow":include_str!("../../../conformance/00070_artifacts.yaml"),"event":{"repo":"octo/demo","name":"push"}}).to_string()).await;
    let (job, auth) = delivered_job(&app, &listener).await;
    let mut create = json!({"workflow_run_backend_id":run["run_id"],"workflow_job_run_backend_id":job["jobId"],"name":"external","version":4});
    let pinned = artifact_call(&app, "CreateArtifact", &auth, create.clone()).await;
    ok(&app, "DELETE", endpoint, &admin, "").await;
    assert!(ok(&app, "GET", endpoint, &admin, "").await["active"].is_null());
    let delete = format!("{endpoint}/{}", store["active"].as_str().unwrap());
    assert_eq!(http(&app, "DELETE", &delete, &admin, "").await.0, 409);
    let retry = artifact_call(&app, "CreateArtifact", &auth, create.clone()).await;
    let artifact_path = |v: &Value| {
        url::Url::parse(v["signed_upload_url"].as_str().unwrap())
            .unwrap()
            .path()
            .to_owned()
    };
    assert_eq!(artifact_path(&pinned), artifact_path(&retry));
    create["name"] = json!("internal");
    let internal = artifact_call(&app, "CreateArtifact", &auth, create.clone()).await;
    assert_eq!(
        blob_request(
            &app,
            "PUT",
            &signed_path(&internal["signed_upload_url"]),
            "new"
        )
        .await
        .0,
        201
    );
    create["size"] = json!("3");
    assert_eq!(
        artifact_call(&app, "FinalizeArtifact", &auth, create).await["ok"],
        true
    );
    let finish = format!(
        "/octo/_apis/distributedtask/scope/build/plans/{}/events",
        job["plan"]["planId"].as_str().unwrap()
    );
    ok(
        &app,
        "POST",
        &finish,
        &auth,
        json!({"name":"JobCompleted","result":"succeeded"}).to_string(),
    )
    .await;
    // An abandoned external upload has no readable manifest and now has no producer.
    ok(&app, "DELETE", &delete, &admin, "").await;
}

#[tokio::test]
async fn workspace_and_suite_runners_only_claim_work_from_their_own_pool() {
    use brokkr_engine::queue::{Operation, Reply, Request as Command};
    let key = config().validate().unwrap();
    let host = Host::open(true).await.unwrap();
    let workspace = api::application(config(), &host).await.unwrap();
    let suite = workspace.clone().layer(axum::middleware::map_request(
        |mut req: axum::extract::Request| async {
            req.headers_mut()
                .insert("x-brokkr-runner-pool", "test-suite".parse().unwrap());
            req
        },
    ));
    let workspace_token = register(&workspace).await;
    let suite_token = register(&suite).await;
    let pickup = |token: String| {
        let claims = brokkr::auth::verify(
            &key,
            token.strip_prefix("Bearer ").unwrap(),
            "listener",
            chrono::Utc::now().timestamp(),
        )
        .unwrap();
        let cmd = Command {
            org: "octo".into(),
            request: uuid::Uuid::new_v4().to_string(),
            operation: Operation::Pickup {
                backend: brokkr_agent::Backend::Stock,
                pool_routes: Default::default(),
                runner: claims["rid"].as_str().unwrap().into(),
                defaults: None,
            },
        };
        let asker = &host.asker;
        async move { brokkr::host::ask(asker, &cmd).await.unwrap() }
    };
    let submit = |app: Router| async move {
        let body = json!({"event":{"name":"push","repo":"octo/demo"}, "workflow":include_str!("../../../conformance/00000_echo.yaml")});
        ok(
            &app,
            "POST",
            "/api/orgs/octo/runs",
            &format!("Bearer {ADMIN}"),
            body.to_string(),
        )
        .await["run_id"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    let pooled = submit(suite).await;
    assert!(matches!(pickup(workspace_token.clone()).await, Reply::Idle));
    assert!(matches!(pickup(suite_token).await, Reply::Assignment(a) if a.id.run==pooled));
    let default = submit(workspace).await;
    assert!(matches!(pickup(workspace_token).await, Reply::Assignment(a) if a.id.run==default));
}

#[tokio::test]
async fn reusable_secret_inheritance_uses_the_resolved_forge_on_every_call() {
    use axum::routing::get;
    let pin = "a".repeat(40);
    let relay = format!(
        "on: workflow_call\njobs:\n  next:\n    uses: outsider/tools/.github/workflows/child.yml@{pin}\n    secrets: inherit"
    );
    let source = Router::new()
        .route(
            "/api/v1/repos/{owner}/{repo}/raw/.github/workflows/child.yml",
            get(async || "on: workflow_call\njobs: {work: {runs-on: linux, steps: [{run: echo}]}}"),
        )
        .route(
            "/api/v1/repos/partner/tools/raw/.github/workflows/relay.yml",
            get(async move || relay),
        );
    let mut cfg = config();
    let settings = cfg.organizations.get_mut("octo").unwrap();
    let mut servers = Vec::new();
    for repos in [
        &[
            "octo/demo",
            "octo/tools",
            "partner/tools",
            "outsider/tools",
            "unmapped/tools",
        ][..],
        &["octo/mirror", "partner/mirror"],
    ] {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin: url::Url = format!("http://{}", listener.local_addr().unwrap())
            .parse()
            .unwrap();
        for repo in repos {
            settings
                .gitea_actions
                .insert((*repo).into(), origin.clone());
        }
        settings.workflow_enterprises.insert(
            origin,
            [
                ("octo".into(), "acme".into()),
                ("partner".into(), "acme".into()),
                ("outsider".into(), "another".into()),
            ]
            .into(),
        );
        let source = source.clone();
        servers.push(tokio::spawn(async move {
            axum::serve(listener, source).await.unwrap()
        }));
    }
    let host = Host::open(true).await.unwrap();
    let app = api::application(cfg, &host).await.unwrap();
    for (target, file, expected) in [
        ("OCTO/tools", "child", 200),
        ("partner/tools", "child", 200),
        ("outsider/tools", "child", 422),
        ("unmapped/tools", "child", 422),
        ("octo/mirror", "child", 422),
        ("partner/mirror", "child", 422),
        ("partner/tools", "relay", 422),
    ] {
        let yaml = format!(
            "on: push\njobs:\n  invoke:\n    uses: {target}/.github/workflows/{file}.yml@{pin}\n    secrets: inherit"
        );
        let body = json!({"event":{"repo":"octo/demo","name":"push","sha":pin},"workflow":yaml});
        let (status, reply) = http(
            &app,
            "POST",
            "/api/orgs/octo/runs",
            &format!("Bearer {ADMIN}"),
            body.to_string(),
        )
        .await;
        assert_eq!(status, expected, "{target}/{file}: {reply}");
        if status == 422 {
            assert!(
                reply.to_string().contains("secret inheritance requires"),
                "{reply}"
            );
        }
    }
    for server in servers {
        server.abort();
    }
    host.stop.request();
    host.owner.await.unwrap().unwrap();
}

#[tokio::test]
async fn conflicting_concurrency_policy_is_a_workflow_validation_error() {
    let host = Host::open(true).await.unwrap();
    let app = api::application(config(), &host).await.unwrap();
    let source = r#"
on: push
concurrency:
  group: release
  queue: max
  cancel-in-progress: ${{ github.ref_name == 'main' }}
jobs:
  build:
    runs-on: linux
    steps: [{run: echo}]
"#;
    let body = json!({"event":{"name":"push","repo":"octo/demo","ref":"refs/heads/main"}, "workflow":source});
    let (status, error) = http(
        &app,
        "POST",
        "/api/orgs/octo/runs",
        &format!("Bearer {ADMIN}"),
        body.to_string(),
    )
    .await;
    assert_eq!(status, 422, "{error}");
    assert!(
        error
            .to_string()
            .contains("queue: max cannot cancel in-progress runs"),
        "{error}"
    );
}

#[tokio::test]
async fn busy_listener_does_not_lease_the_next_job_while_its_worker_exits() {
    let host = Host::open(true).await.unwrap();
    let app = api::application(config(), &host).await.unwrap();
    let listener = register(&app).await;
    let admin = format!("Bearer {ADMIN}");
    let body = json!({"event":{"name":"push","repo":"octo/demo"}, "workflow":include_str!("../../../conformance/00000_echo.yaml").replace("runs-on: self-hosted", "runs-on: self-hosted\n    cancel-timeout-minutes: 1501")});
    let run = ok(
        &app,
        "POST",
        "/api/orgs/octo/runs",
        &admin,
        body.to_string(),
    )
    .await;
    let queue = "/octo/_apis/distributedtask/pools/1/messages";
    assert!(
        ok(&app, "GET", &format!("{queue}?status=Busy"), &listener, "")
            .await
            .is_null()
    );
    let detail = format!("/api/orgs/octo/runs/{}", run["run_id"].as_str().unwrap());
    assert_eq!(
        ok(&app, "GET", &detail, &admin, "").await["status"],
        "queued"
    );
    let (job, _) = delivered_job(&app, &listener).await;
    assert_eq!(job["jobName"], "echo");
    ok(&app, "POST", &format!("{detail}/cancel"), &admin, "").await;
    let stop = ok(&app, "GET", &format!("{queue}?status=Busy"), &listener, "").await;
    assert_eq!(stop["messageType"], "JobCancellation");
    let body: Value = serde_json::from_str(stop["body"].as_str().unwrap()).unwrap();
    assert_eq!(body["timeout"], "1.01:01:00");
}
