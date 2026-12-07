//! Drive the browser and API through the same Brando directory and tenant owner.
use axum::{
    Router,
    body::{Body, to_bytes},
    http::{HeaderMap, Request, StatusCode},
};
use brokkr::{
    api,
    config::Config,
    host::{self, Host},
};
use brokkr_engine::{
    accounts::{Account, DIRECTORY, Group, Role, Update},
    queue::{Operation, Request as Command},
};
use serde_json::{Value, json};
use tower::ServiceExt;

const ORIGIN: &str = "https://brokkr.test";
const SESSION: &str = "operator-test-browser-credential";
fn config() -> Config {
    serde_json::from_value(json!({
        "listen":"127.0.0.1:4000","public_url":ORIGIN,"signing_key":"ef".repeat(32),
        "github":{"client_id":"test","client_secret":"github-secret"},
        "organizations":{"octo":{"github_id":123,"admin_token":"a-test-admin-credential-of-32-characters"}}
    })).unwrap()
}
async fn signed_in(host: &Host, org: &str, role: Role, credential: &str) {
    let account = Account {
        id: 5,
        login: "ada".into(),
        email: None,
        groups: [(
            org.into(),
            Group {
                provider: 123,
                role,
            },
        )]
        .into_iter()
        .collect(),
    };
    host::ask(
        &host.asker,
        &Command {
            org: DIRECTORY.into(),
            request: credential.into(),
            operation: Operation::Account(Update::SignedIn {
                account,
                digest: brando_crypto::sha256_hex(credential.as_bytes()),
                expires: chrono::Utc::now().timestamp_millis() + 60_000,
            }),
        },
    )
    .await
    .unwrap();
}
async fn call(
    app: &Router,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: Value,
) -> (StatusCode, HeaderMap, String) {
    let mut req = Request::builder()
        .method(method)
        .uri(path)
        .header("content-type", "application/json");
    for (name, v) in headers {
        req = req.header(*name, *v);
    }
    let response = app
        .clone()
        .oneshot(req.body(Body::from(body.to_string())).unwrap())
        .await
        .unwrap();
    let (parts, body) = response.into_parts();
    (
        parts.status,
        parts.headers,
        String::from_utf8(to_bytes(body, 4 << 20).await.unwrap().to_vec()).unwrap(),
    )
}

#[tokio::test]
async fn github_challenge_is_bound_to_a_secure_cookie_and_rejects_another_state() {
    let host = Host::open(true).await.unwrap();
    let app = api::application(config(), &host).await.unwrap();
    let (status, headers, _) = call(&app, "GET", "/auth/github", &[], Value::Null).await;
    assert!(status.is_redirection());
    let location = url::Url::parse(headers["location"].to_str().unwrap()).unwrap();
    assert_eq!(location.host_str(), Some("github.com"));
    let params: std::collections::HashMap<_, _> = location.query_pairs().collect();
    assert_eq!(params["code_challenge_method"], "S256");
    assert_eq!(params["code_challenge"].len(), 43);
    let cookies = headers["set-cookie"].to_str().unwrap();
    assert!(
        cookies.contains("HttpOnly")
            && cookies.contains("Secure")
            && cookies.contains("SameSite=Lax")
    );
    let cookie = cookies.split(';').next().unwrap();
    assert_eq!(
        call(
            &app,
            "GET",
            "/auth/github/callback?state=another&code=test",
            &[("cookie", cookie)],
            Value::Null
        )
        .await
        .0,
        401
    );
    assert_eq!(
        call(&app, "GET", "/runs", &[], Value::Null).await.1["location"],
        "/sign-in"
    );
}

#[tokio::test]
async fn ordinary_runner_management_cannot_issue_group_membership() {
    let host = Host::open(true).await.unwrap();
    let app = api::application(config(), &host).await.unwrap();
    signed_in(&host, "octo", Role::Maintainer, SESSION).await;
    let cookie = format!("brokkr_session={SESSION}");
    let mut headers = vec![("cookie", cookie.as_str()), ("origin", ORIGIN)];
    let path = "/api/orgs/octo/registration-token";
    assert_eq!(call(&app, "POST", path, &headers, Value::Null).await.0, 200);
    headers.push(("x-brokkr-runner-group", "org/builders"));
    assert_eq!(call(&app, "POST", path, &headers, Value::Null).await.0, 403);
}

#[tokio::test]
async fn browser_key_observes_current_membership_and_can_be_revoked() {
    let host = Host::open(true).await.unwrap();
    let app = api::application(config(), &host).await.unwrap();
    signed_in(&host, "octo", Role::Member, SESSION).await;
    let cookie = format!("brokkr_session={SESSION}");
    let read = [("cookie", cookie.as_str())];
    let write = [("cookie", cookie.as_str()), ("origin", ORIGIN)];
    assert_eq!(call(&app, "GET", "/runs", &read, Value::Null).await.0, 200);
    assert_eq!(
        call(
            &app,
            "POST",
            "/api/orgs/octo/registration-token",
            &write,
            Value::Null
        )
        .await
        .0,
        403
    );
    let grant = json!({"label":"ci","expires_ms":chrono::Utc::now().timestamp_millis()+45_000});
    assert_eq!(
        call(&app, "POST", "/api/account/keys", &read, grant.clone())
            .await
            .0,
        403
    );
    let (status, _, raw) = call(&app, "POST", "/api/account/keys", &write, grant).await;
    assert_eq!(status, 200, "{raw}");
    let key: Value = serde_json::from_str(&raw).unwrap();
    let token = format!("Bearer {}", key["token"].as_str().unwrap());
    let auth = [("authorization", token.as_str())];
    assert_eq!(
        call(&app, "GET", "/api/orgs/octo/runs", &auth, Value::Null)
            .await
            .0,
        200
    );
    assert_eq!(
        call(&app, "GET", "/api/orgs/other/runs", &auth, Value::Null)
            .await
            .0,
        403
    );
    signed_in(&host, "other", Role::Owner, "second-sign-in").await;
    assert_eq!(
        call(&app, "GET", "/api/orgs/octo/runs", &auth, Value::Null)
            .await
            .0,
        403
    );
    assert_eq!(
        call(&app, "GET", "/api/orgs/other/runs", &auth, Value::Null)
            .await
            .0,
        200
    );
    let path = format!("/api/account/keys/{}", key["id"].as_str().unwrap());
    assert_eq!(
        call(&app, "DELETE", &path, &write, Value::Null).await.0,
        204
    );
    assert_eq!(
        call(&app, "GET", "/api/account", &auth, Value::Null)
            .await
            .0,
        401
    );
    assert!(
        call(&app, "POST", "/sign-out", &write, Value::Null)
            .await
            .0
            .is_redirection()
    );
    assert_eq!(
        call(&app, "GET", "/api/account", &read, Value::Null)
            .await
            .0,
        401
    );
}

#[tokio::test]
async fn an_operator_downloads_the_exact_bpmn_pinned_to_a_run() {
    let host = Host::open(true).await.unwrap();
    let app = api::application(config(), &host).await.unwrap();
    signed_in(&host, "octo", Role::Admin, SESSION).await;
    let cookie = format!("brokkr_session={SESSION}");
    let headers = [("cookie", cookie.as_str()), ("origin", ORIGIN)];
    let workflow = include_str!("../../../conformance/00020_needs.yaml");
    let submission = json!({"workflow":workflow,"event":{"repo":"octo/demo","name":"push"}});
    let (status, _, raw) = call(&app, "POST", "/api/orgs/octo/runs", &headers, submission).await;
    assert_eq!(status, 200, "{raw}");
    let id = serde_json::from_str::<Value>(&raw).unwrap()["run_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let (status, headers, xml) = call(
        &app,
        "GET",
        &format!("/api/orgs/octo/runs/{id}/bpmn"),
        &headers,
        Value::Null,
    )
    .await;
    assert_eq!(status, 200);
    assert_eq!(headers["content-type"], "application/xml");
    let jobs = brokkr_engine::workflow::Workflow::parse(workflow)
        .unwrap()
        .plan()
        .unwrap();
    assert_eq!(
        xml,
        brokkr_engine::process::Process::compile(&jobs).unwrap().xml
    );
}

#[tokio::test]
async fn a_browser_refreshes_on_tenant_changes_and_the_stream_ends_on_revocation() {
    use futures_util::{FutureExt, StreamExt};
    let host = Host::open(true).await.unwrap();
    let app = api::application(config(), &host).await.unwrap();
    signed_in(&host, "octo", Role::Member, SESSION).await;
    let cookie = format!("brokkr_session={SESSION}");
    let req = Request::builder()
        .uri("/api/orgs/octo/events")
        .header("cookie", &cookie)
        .body(Body::empty())
        .unwrap();
    let response = app.clone().oneshot(req).await.unwrap();
    assert_eq!(response.headers()["content-type"], "text/event-stream");
    let mut stream = response.into_body().into_data_stream();
    assert_eq!(stream.next().await.unwrap().unwrap(), "data: refresh\n\n");
    assert!(stream.next().now_or_never().is_none());
    let admin = [(
        "authorization",
        "Bearer a-test-admin-credential-of-32-characters",
    )];
    let submit = || json!({"workflow":include_str!("../../../conformance/00000_echo.yaml"),"event":{"name":"push","repo":"octo/demo"}});
    assert_eq!(
        call(&app, "POST", "/api/orgs/octo/runs", &admin, submit())
            .await
            .0,
        200
    );
    assert_eq!(stream.next().await.unwrap().unwrap(), "data: refresh\n\n");
    let write = [("cookie", cookie.as_str()), ("origin", ORIGIN)];
    assert!(
        call(&app, "POST", "/sign-out", &write, Value::Null)
            .await
            .0
            .is_redirection()
    );
    assert_eq!(
        call(&app, "POST", "/api/orgs/octo/runs", &admin, submit())
            .await
            .0,
        200
    );
    assert!(stream.next().await.is_none());
}

#[tokio::test]
async fn loopback_grant_only_reads_its_own_dashboard_until_expiry() {
    let cfg = config();
    let now = chrono::Utc::now().timestamp();
    let token = brokkr::viewer::token(&cfg, "octo", 4080, now).unwrap();
    let expired = brokkr::viewer::token(&cfg, "octo", 4080, now - 1800).unwrap();
    let host = Host::open(true).await.unwrap();
    let app = api::application(cfg, &host).await.unwrap();
    let exchange = |host, origin, token: &str| {
        let app = app.clone();
        let auth = format!("Bearer {token}");
        async move {
            call(
                &app,
                "POST",
                "/auth/view",
                &[("host", host), ("origin", origin), ("authorization", &auth)],
                Value::Null,
            )
            .await
        }
    };
    let origin = "http://127.0.0.1:4080";
    let local = "127.0.0.1:4080";
    assert_eq!(exchange(local, origin, &expired).await.0, 401);
    assert_eq!(exchange(local, "https://other.test", &token).await.0, 401);
    assert_eq!(exchange("other.test", origin, &token).await.0, 401);
    let (status, h, _) = exchange(local, origin, &token).await;
    assert_eq!(status, 204);
    let cookie = h["set-cookie"].to_str().unwrap().split(';').next().unwrap();
    let headers = [("host", local), ("cookie", cookie)];
    for path in [
        "/",
        "/api/account",
        "/api/orgs/octo/runs",
        "/api/orgs/octo/connections",
    ] {
        assert_eq!(
            call(&app, "GET", path, &headers, Value::Null).await.0,
            200,
            "{path}"
        );
    }
    assert_eq!(
        call(&app, "GET", "/api/orgs/other/runs", &headers, Value::Null)
            .await
            .0,
        403
    );
    assert_eq!(
        call(&app, "GET", "/api/orgs/octo/secrets", &headers, Value::Null)
            .await
            .0,
        403
    );
    assert_eq!(
        call(
            &app,
            "POST",
            "/api/orgs/octo/registration-token",
            &headers,
            Value::Null
        )
        .await
        .0,
        403
    );
    assert_eq!(
        call(&app, "GET", "/api/account/keys", &headers, Value::Null)
            .await
            .0,
        401
    );
}

#[tokio::test]
async fn keycloak_grants_follow_the_issuer_and_subject_and_require_same_origin_writes() {
    let mut cfg = config();
    cfg.keycloak = Some(
        serde_json::from_value(json!({
            "issuer":"https://login.example/realms/lab",
            "client_id":"brokkr",
            "client_secret":"test-credential",
            "subjects":{"alice-id":{"octo":"admin"}}
        }))
        .unwrap(),
    );
    let key = cfg.validate().unwrap();
    let host = Host::open(true).await.unwrap();
    let app = api::application(cfg, &host).await.unwrap();
    let material = |iss: &str, sub: &str| {
        let claims = json!({"iss":iss,"sub":sub,"name":"Alice"});
        format!(
            "brokkr_keycloak={}",
            brokkr::auth::mint(
                &key,
                "keycloak-ui",
                "",
                chrono::Utc::now().timestamp(),
                60,
                claims
            )
            .unwrap()
        )
    };
    let issuer = "https://login.example/realms/lab";
    for invalid in [
        material(issuer, "unassigned"),
        material("https://other.example", "alice-id"),
    ] {
        assert_eq!(
            call(
                &app,
                "GET",
                "/api/account",
                &[("cookie", &invalid)],
                Value::Null
            )
            .await
            .0,
            401
        );
    }
    let valid = material(issuer, "alice-id");
    let read = [("cookie", valid.as_str())];
    let (_, _, body) = call(&app, "GET", "/api/account", &read, Value::Null).await;
    assert_eq!(
        serde_json::from_str::<Value>(&body).unwrap()["organizations"]["octo"]["role"],
        "admin"
    );
    let enroll = "/api/orgs/octo/registration-token";
    assert_eq!(call(&app, "POST", enroll, &read, Value::Null).await.0, 403);
    let same = [("cookie", valid.as_str()), ("origin", ORIGIN)];
    assert_eq!(call(&app, "POST", enroll, &same, Value::Null).await.0, 200);
    assert_eq!(
        call(
            &app,
            "GET",
            "/api/orgs/another/connections",
            &read,
            Value::Null
        )
        .await
        .0,
        403
    );
    assert_eq!(
        call(
            &app,
            "GET",
            "/auth/keycloak/callback?code=test&state=bogus",
            &read,
            Value::Null
        )
        .await
        .0,
        401
    );
}

async fn agent_command(host: &Host, operation: Operation) -> brokkr_engine::queue::Reply {
    host::ask(
        &host.asker,
        &Command {
            org: "octo".into(),
            request: uuid::Uuid::new_v4().to_string(),
            operation,
        },
    )
    .await
    .unwrap()
}

fn agent_pickup() -> Operation {
    Operation::Pickup {
        runner: "local-worker".into(),
        backend: brokkr_agent::Backend::Playlet,
        pool_routes: Default::default(),
        defaults: None,
    }
}

async fn enroll_test_agent(host: &Host) {
    use brokkr_engine::{
        queue::{Credential, Reply},
        workspace::Update as WorkspaceUpdate,
    };
    agent_command(
        host,
        Operation::Register {
            runner: "local-worker".into(),
            credential: Credential {
                group: None,
                pool: Some(brokkr_agent::POOL.into()),
                modulus: "n".into(),
                exponent: "e".into(),
                labels: vec!["self-hosted".into()],
            },
        },
    )
    .await;
    assert!(matches!(
        agent_command(host, agent_pickup()).await,
        Reply::PolicyDenied(_)
    ));
    agent_command(host, Operation::Workspace(WorkspaceUpdate::Governance{previous:None,document:json!({"revision":"test","governance":{"workers":{"local-worker":{"labels":{},"sandbox":{"policy":{"version":1}}}},"policies":{},"exceptions":[]}}).to_string(),author:"admin".into()})).await;
}

#[tokio::test]
async fn workspace_tracks_agent_leases_and_delivers_the_previous_stage_result() {
    use brokkr_engine::queue::{Outcome, Reply};
    let host = Host::open(true).await.unwrap();
    let app = api::application(config(), &host).await.unwrap();
    signed_in(&host, "octo", Role::Admin, SESSION).await;
    let cookie = format!("brokkr_session={SESSION}");
    let headers = [
        ("cookie", cookie.as_str()),
        ("origin", ORIGIN),
        ("idempotency-key", "49a9a1da-733d-4487-9c88-010ce2e606d9"),
    ];
    let base = "/api/orgs/octo/agents";
    let plan = json!({"title":"Prepare a handover","stages":[{"name":"Collect records","instruction":"Collect the project records."},{"name":"Summarize","instruction":"Summarize the supplied records."}]});
    let api = async |method: &str, path: &str, body: Value| -> Value {
        let (status, _, raw) = call(&app, method, path, &headers, body).await;
        assert_eq!(status, 200, "{method} {path}: {raw}");
        serde_json::from_str(&raw).unwrap()
    };
    let created = api("POST", base, plan.clone()).await;
    assert_eq!(api("POST", base, plan.clone()).await, created);
    let id = created["run_id"].as_str().unwrap();
    let first = api("GET", &format!("{base}?limit=1"), Value::Null).await;
    let second = api(
        "GET",
        &format!("{base}?limit=1&before={}", first["next"].as_str().unwrap()),
        Value::Null,
    )
    .await;
    assert_ne!(
        first["sessions"][0]["index"],
        second["sessions"][0]["index"]
    );
    assert!(second["next"].is_null());
    let phase = async |state: &str| {
        api("GET", &format!("{base}?phase={state}"), Value::Null).await["sessions"]
            .as_array()
            .unwrap()
            .clone()
    };
    assert_eq!(phase("waiting").await[0]["name"], "Summarize");
    assert_eq!(phase("queued").await[0]["name"], "Collect records");
    assert!(phase("running").await.is_empty());

    enroll_test_agent(&host).await;
    let Reply::Assignment(first) = agent_command(&host, agent_pickup()).await else {
        panic!("expected the first stage")
    };
    assert_eq!(phase("running").await[0]["index"], 0);
    let detail = api("GET", &format!("/api/orgs/octo/runs/{id}"), Value::Null).await;
    assert_eq!(detail["jobs"][0]["runner"], "local-worker");
    assert_eq!(detail["jobs"][1]["needs"], json!([0]));
    agent_command(
        &host,
        Operation::Finish {
            job: first.id.clone(),
            result: Outcome::Success,
            outputs: [("result".into(), "Inspection 42".into())].into(),
        },
    )
    .await;
    let Reply::Assignment(second) = agent_command(&host, agent_pickup()).await else {
        panic!("expected the dependent stage")
    };
    assert_eq!(second.id.index, 1);
    assert_eq!(second.needs["stage_01"].outputs["result"], "Inspection 42");
    assert_eq!(phase("completed").await[0]["name"], "Collect records");
    assert_eq!(phase("running").await[0]["name"], "Summarize");
    agent_command(
        &host,
        Operation::Finish {
            job: second.id.clone(),
            result: Outcome::Success,
            outputs: [("result".into(), "Summary of inspection 42".into())].into(),
        },
    )
    .await;
    assert_eq!(phase("completed").await.len(), 2);
    assert!(phase("running").await.is_empty());
    assert_eq!(
        call(&app, "GET", "/api/orgs/other/agents", &headers, Value::Null)
            .await
            .0,
        403
    );
    signed_in(&host, "octo", Role::Member, "new-login").await;
    assert_eq!(call(&app, "POST", base, &headers, plan).await.0, 403);
}
