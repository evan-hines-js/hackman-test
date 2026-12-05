//! Export a self-contained dashboard snapshot from a disposable Brando host.
use anyhow::{Context, Result, ensure};
use axum::{
    Router,
    body::{Body, to_bytes},
    http::Request,
};
use brokkr::{api, host::Host};
use serde_json::{Value, json};
use tower::ServiceExt;

async fn request(
    app: &Router,
    admin: &str,
    method: &str,
    path: &str,
    body: String,
) -> Result<String> {
    let req = Request::builder()
        .method(method)
        .uri(path)
        .header("authorization", format!("Bearer {admin}"))
        .header("content-type", "application/json")
        .body(Body::from(body))?;
    let resp = app.clone().oneshot(req).await?;
    ensure!(
        resp.status().is_success(),
        "{method} {path} returned {}",
        resp.status()
    );
    Ok(String::from_utf8(
        to_bytes(resp.into_body(), 8 << 20).await?.to_vec(),
    )?)
}

#[tokio::main]
async fn main() -> Result<()> {
    let admin = hex::encode(brando_crypto::random_bytes::<32>());
    let config = serde_json::from_value(json!({
        "listen":"127.0.0.1:4080", "public_url":"http://localhost:4080",
        "signing_key":hex::encode(brando_crypto::random_bytes::<32>()), "organizations":{"octo":{"admin_token":admin}}
    }))?;
    let host = Host::open(true).await?;
    let app = api::application(config, &host).await?;
    let base = "/api/orgs/octo/runs";
    let mut entries = serde_json::Map::new();
    for (workflow, cancel) in [
        (include_str!("../../../conformance/00020_needs.yaml"), false),
        (
            include_str!("../../../conformance/00030_matrix.yaml"),
            false,
        ),
        (include_str!("../../../conformance/00021_cancel.yaml"), true),
    ] {
        let body = json!({"workflow":workflow,"event":{"name":"push","repo":"octo/demo","ref":"refs/heads/main","sha":"a".repeat(40)}});
        let reply: Value =
            serde_json::from_str(&request(&app, &admin, "POST", base, body.to_string()).await?)?;
        let id = reply["run_id"].as_str().context("missing run id")?;
        let route = format!("{base}/{id}");
        if cancel {
            request(
                &app,
                &admin,
                "POST",
                &format!("{route}/cancel"),
                String::new(),
            )
            .await?;
        }
        let run: Value =
            serde_json::from_str(&request(&app, &admin, "GET", &route, String::new()).await?)?;
        let xml = request(&app, &admin, "GET", &format!("{route}/bpmn"), String::new()).await?;
        entries.insert(id.into(), json!({"run":run,"xml":xml}));
    }
    let page: Value =
        serde_json::from_str(&request(&app, &admin, "GET", base, String::new()).await?)?;
    let data = json!({"page":page,"runs":entries})
        .to_string()
        .replace('<', "\\u003c");
    let css = include_str!("../assets/brokkr.css");
    let renderer = include_str!("../assets/brokkr.js");
    let offline = include_str!("preview.js");
    let html = include_str!("../assets/workspace.html")
        .replace(r#"<link rel="stylesheet" href="/assets/brokkr.css">"#, &format!("<style>{css}</style>"))
        .replace(r#"<script src="/assets/brokkr.js" defer></script>"#, "")
        .replace("</body>", &format!(r#"<script type="application/json" id="preview-data">{data}</script><script>{renderer}</script><script>{offline}</script></body>"#));
    std::fs::write(
        std::env::args()
            .nth(1)
            .unwrap_or_else(|| "preview.html".into()),
        html,
    )?;
    host.stop.request();
    host.owner.await??;
    Ok(())
}
