mod audit;
mod builtins;
mod ci_state;
mod ci_stream;
mod code;
mod image;
mod local;
mod model;
mod review;
mod run;
mod security;
mod services;
mod store;
use anyhow::{Context, Result};
use askama::Template;
use axum::{
    Json, Router,
    extract::{Path, Request, State},
    http::{StatusCode, header},
    middleware::{self, Next},
    response::{Html, IntoResponse, Response},
    routing::{get, post},
};
use model::{AGENT, Kind, Model};
use niro::engine::{Engine, Workers};
use niro::model::text::JobType;
use run::{Release, Run};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{collections::HashMap, path::PathBuf, sync::Arc};
use store::Store;
use uuid::Uuid;
include!(concat!(env!("OUT_DIR"), "/assets.rs"));
type SandboxPrograms = std::collections::BTreeMap<String, String>;
type Pins = HashMap<(String, i64), Release>;
struct Host {
    repository_ci_origin: Option<String>,
    security: Arc<security::Security>,
    demo: std::collections::BTreeMap<String, Vec<Value>>,
    store: Arc<Store>,
    code_runtimes: SandboxPrograms,
    services: Arc<services::Services>,
    audit: Arc<audit::Audit>,
    engine: Arc<dyn Engine>,
    history: local::History,
    pins: tokio::sync::Mutex<Pins>,
    sandbox: SandboxPrograms,
}
type App = Arc<Host>;
struct Error(anyhow::Error);
impl From<anyhow::Error> for Error {
    fn from(e: anyhow::Error) -> Self {
        Self(e)
    }
}
impl IntoResponse for Error {
    fn into_response(self) -> Response {
        let code = if self
            .0
            .downcast_ref::<rusqlite::Error>()
            .is_some_and(|e| matches!(e, rusqlite::Error::QueryReturnedNoRows))
        {
            StatusCode::NOT_FOUND
        } else if self
            .0
            .downcast_ref::<niro::engine::EngineError>()
            .is_some_and(|e| matches!(e, niro::engine::EngineError::Unavailable(_)))
        {
            StatusCode::SERVICE_UNAVAILABLE
        } else {
            StatusCode::UNPROCESSABLE_ENTITY
        };
        (code, Json(json!({"error":format!("{:#}",self.0)}))).into_response()
    }
}
type Reply = std::result::Result<Json<Value>, Error>;
const BPMN: &str = include_str!("../models/triage.bpmn");
const CMMN: &str = include_str!("../models/case.cmmn");
fn workers(
    data: &std::path::Path,
    audit: &Arc<audit::Audit>,
    store: &Arc<Store>,
    security: &Arc<security::Security>,
) -> Result<(Workers, SandboxPrograms, Arc<services::Services>)> {
    let profile = std::env::var("HACKMAN_IMAGE_PROFILE").unwrap_or_else(|_| "images".into());
    let Some(playlet) = services::worker("HACKMAN_IMAGE_GOVERNANCE", &profile)? else {
        return Ok((Workers::new(), SandboxPrograms::new(), Default::default()));
    };
    let services = services::Services::load(store, &playlet)?;
    let handler = code::CodeWorker {
        security: security.clone(),
        audit: audit.clone(),
        store: store.clone(),
        playlet,
        services: services.clone(),
        outbox: data.join("demo-timesheets.sqlite"),
    };
    let mut programs = SandboxPrograms::new();
    let mut workers = Workers::new();
    for name in std::iter::once(image::RUNTIME).chain(services.aliases.keys().map(String::as_str)) {
        workers = workers
            .with(JobType::new(name)?, audit.worker(handler.clone()))
            .map_err(|_| anyhow::anyhow!("Duplicate image job {name}"))?;
        programs.insert(name.to_owned(), "/playlet-task".into());
    }
    Ok((workers, programs, services))
}
#[tokio::main]
async fn main() -> Result<()> {
    let dir = std::env::var_os("HACKMAN_DATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(".hackman"));
    std::fs::create_dir_all(&dir)?;
    let lock = std::fs::File::create(dir.join("host.lock"))?;
    fs2::FileExt::try_lock_exclusive(&lock)
        .context("Another Hackman host already owns this workspace.")?;
    let store = Arc::new(Store::open(&dir.join("studio.sqlite"))?);
    let audit = audit::Audit::open(&dir.join("execution-audit.sqlite"))?;
    let security = Arc::new(security::Security::open(
        &dir.join("security.sqlite"),
        std::env::var("HACKMAN_SECURITY_ADMIN_TOKEN").ok(),
    )?);
    let (workers, sandbox, services) = workers(&dir, &audit, &store, &security)?;
    let (engine, history) = local::open(workers)?;
    let demo = std::env::var_os("HACKMAN_DEMO_SCENARIOS")
        .map(|file| -> Result<_> { Ok(serde_json::from_reader(std::fs::File::open(file)?)?) })
        .transpose()?
        .unwrap_or_default();
    let repository_ci_origin = std::env::var("HACKMAN_REPOSITORY_CI_ORIGIN")
        .ok()
        .map(|value| -> Result<String> {
            let uri: axum::http::Uri = value.parse()?;
            anyhow::ensure!(
                matches!(uri.scheme_str(), Some("http" | "https"))
                    && uri.authority().is_some_and(|a| !a.as_str().contains('@'))
                    && matches!(uri.path(), "" | "/")
                    && uri.query().is_none(),
                "HACKMAN_REPOSITORY_CI_ORIGIN must be an HTTP(S) origin"
            );
            Ok(value.trim_end_matches('/').to_owned())
        })
        .transpose()?;
    let app = Arc::new(Host {
        repository_ci_origin,
        demo,
        security,
        store,
        code_runtimes: sandbox
            .iter()
            .filter(|(k, _)| matches!(k.as_str(), "python-script" | "oci-image"))
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect(),
        services,
        audit,
        engine: Arc::new(engine),
        history,
        pins: Default::default(),
        sandbox,
    });
    for (id, kind, name, xml) in [
        (
            "months-end",
            Kind::Bpmn,
            "Month's End",
            include_str!("../models/months-end.bpmn"),
        ),
        ("triage", Kind::Bpmn, "Request triage", BPMN),
        (
            "parallel-review",
            Kind::Bpmn,
            "Parallel review",
            include_str!("../models/parallel.bpmn"),
        ),
        ("case-review", Kind::Cmmn, "Document review", CMMN),
    ] {
        let m = Model {
            name: name.into(),
            kind,
            xml: xml.into(),
        };
        app.store.create(id, &m)?;
        let d = app.store.draft(id)?;
        if d["version"] == 0 && d["edit"] == 1 {
            app.store.save(id, 1, &m, true)?;
        }
    }
    for (id, v, m) in app.store.releases()? {
        let mut pins = app.pins.lock().await;
        let release = deploy(&app, &pins, &m).await?;
        pins.insert((id, v), release);
    }
    let socket = tokio::net::TcpListener::bind((
        "127.0.0.1",
        std::env::var("HACKMAN_PORT")
            .unwrap_or_else(|_| "4178".into())
            .parse::<u16>()?,
    ))
    .await?;
    eprintln!("Hackman is listening at http://{}", socket.local_addr()?);
    let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
    axum::serve(socket, routes(app.clone()))
        .with_graceful_shutdown(async move {
            tokio::select! { _ = term.recv() => (), _ = tokio::signal::ctrl_c() => () }
        })
        .await?;
    if let Err(error) = runs(State(app)).await {
        eprintln!("Could not archive execution history: {:#}", error.0);
    }
    Ok(())
}
fn routes(app: App) -> Router {
    Router::new()
        .route("/", get(ci_home))
        .route("/models", get(shell))
        .route("/executions", get(shell))
        .route("/ci", get(ci_home))
        .route("/ci/", get(ci_shell))
        .route("/ci/builds/{id}", get(ci_shell))
        .route("/api/ci/builds/{id}/events", get(ci_stream::events))
        .route("/ci/conformance", get(ci_shell))
        .route(
            "/security",
            get(|| async { axum::response::Redirect::permanent("/security/") }),
        )
        .route("/security/", get(security_shell))
        .route(
            "/ci/policies",
            get(|| async { axum::response::Redirect::permanent("/security/") }),
        )
        .route("/api/security", get(security::view).put(security::save))
        .route("/api/security/preview", post(security::check))
        .route("/api/security/review", post(security::decide))
        .route("/ci/workflows", get(ci_shell))
        .route("/ci/workflows/{id}", get(ci_shell))
        .route("/api/ci/workflows", get(ci_workflows))
        .route("/api/ci/builds", get(ci_builds))
        .route("/api/ci/policies", get(ci_policies))
        .route("/models/{id}", get(shell))
        .route("/executions/{id}", get(shell))
        .route("/api/code", get(code::list).post(code::register))
        .route("/api/code/{id}", get(code::version))
        .route("/api/code/{id}/publish", post(code::publish))
        .route("/api/code/{id}/tests", post(code::test))
        .route("/api/demo/{id}/reset", post(reset_demo))
        .route("/api/library", get(library))
        .route("/api/models", post(create))
        .route("/api/import/gha", post(import_gha))
        .route("/api/models/{id}", get(draft).put(save).delete(archive))
        .route("/api/models/{id}/publish", post(publish))
        .route("/api/models/{id}/versions/{version}", get(publication))
        .route("/api/images", post(image::register))
        .route("/api/validate", post(validate))
        .route("/api/runs", get(runs).post(start))
        .route("/api/runs/{id}", get(inspect))
        .route("/api/runs/{id}/log", get(execution_log))
        .route("/api/runs/{id}/review", post(review))
        .route("/api/runs/{id}/signal", post(signal))
        .fallback(get(static_file))
        .layer(middleware::from_fn(loopback))
        .with_state(app)
}
async fn loopback(req: Request, next: Next) -> Response {
    let host = req
        .headers()
        .get(header::HOST)
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default();
    let authority = host.parse::<axum::http::uri::Authority>().ok();
    if !authority.is_some_and(|v| matches!(v.host(), "localhost" | "127.0.0.1"))
        || req
            .headers()
            .get(header::ORIGIN)
            .is_some_and(|v| v.to_str().ok() != Some(&format!("http://{host}")))
    {
        return StatusCode::FORBIDDEN.into_response();
    }
    next.run(req).await
}
#[derive(Template)]
#[template(path = "workspace.html")]
struct Shell {
    title: &'static str,
}
async fn shell() -> Html<String> {
    Html(
        Shell {
            title: "Model studio",
        }
        .render()
        .expect("render shell"),
    )
}
async fn ci_home() -> axum::response::Redirect {
    axum::response::Redirect::temporary("/ci/")
}

#[derive(Template)]
#[template(path = "ci.html")]
struct CiShell<'a> {
    repository_ci_origin: Option<&'a str>,
}

async fn ci_shell(State(app): State<App>) -> Html<String> {
    Html(
        CiShell {
            repository_ci_origin: app.repository_ci_origin.as_deref(),
        }
        .render()
        .expect("render CI"),
    )
}

#[derive(Template)]
#[template(path = "security.html")]
struct SecurityShell;

async fn security_shell() -> Html<String> {
    Html(SecurityShell.render().expect("render security"))
}
async fn ci_policies(State(a): State<App>) -> Reply {
    Ok(Json(json!(a.services.profiles)))
}
async fn ci_workflows(State(a): State<App>) -> Reply {
    let mut found = vec![];
    for row in a.store.list()? {
        let id = row["id"].as_str().context("Missing workflow id")?;
        let d = a.store.draft(id)?;
        if d["model"]["xml"]
            .as_str()
            .is_some_and(ci_state::is_workflow)
        {
            found.push(row);
        }
    }
    Ok(Json(json!(found)))
}
async fn ci_builds(State(a): State<App>) -> Reply {
    let Json(mut all) = runs(State(a)).await?;
    all.as_array_mut()
        .context("Expected a list of runs")?
        .retain(|row| row["ci_status"].is_string());
    Ok(Json(all))
}
async fn static_file(uri: axum::http::Uri) -> Response {
    let path = uri.path().trim_start_matches('/');
    match asset(path) {
        Some(bytes) => (
            [(
                header::CONTENT_TYPE,
                mime_guess::from_path(path)
                    .first_raw()
                    .unwrap_or("application/octet-stream"),
            )],
            bytes,
        )
            .into_response(),
        None => StatusCode::NOT_FOUND.into_response(),
    }
}
async fn library(State(a): State<App>) -> Reply {
    let models = a.store.list()?;
    let visible: std::collections::BTreeSet<_> =
        models.iter().filter_map(|m| m["id"].as_str()).collect();
    let processes: std::collections::BTreeSet<_> = a
        .pins
        .lock()
        .await
        .iter()
        .filter(|((id, _), _)| visible.contains(id.as_str()))
        .filter_map(|(_, release)| match release {
            Release::Process(p, _) => Some(p.process.as_str().to_owned()),
            _ => None,
        })
        .collect();
    let sandbox_types: std::collections::BTreeSet<_> = a
        .sandbox
        .keys()
        .map(String::as_str)
        .chain([AGENT, gha::process::JOB_TYPE])
        .collect();
    Ok(Json(
        json!({"input_format":model::INPUT_FORMAT,"gha_type":gha::process::JOB_TYPE,"sandbox_types":sandbox_types,"processes":processes,"models":models,"native":Vec::<String>::new(),"image_handles":a.services.handles,"sandbox_programs":a.sandbox,"agent_type":AGENT}),
    ))
}
#[derive(Deserialize)]
struct New {
    name: String,
    kind: Kind,
    xml: Option<String>,
}
async fn create(State(a): State<App>, Json(p): Json<New>) -> Reply {
    let id = Uuid::new_v4().to_string();
    let name = p.name.trim();
    if name.is_empty() {
        return Err(Error(anyhow::anyhow!("Enter a model name.")));
    }
    let xml = p.xml.unwrap_or_else(|| {
        match p.kind {
            Kind::Bpmn => include_str!("../models/empty.bpmn"),
            Kind::Cmmn => include_str!("../models/empty.cmmn"),
        }
        .replace("NEW_ID", &format!("model_{}", id.replace('-', "_")))
    });
    a.store.create(
        &id,
        &Model {
            name: name.into(),
            kind: p.kind,
            xml,
        },
    )?;
    Ok(Json(a.store.draft(&id)?))
}
#[derive(Deserialize)]
struct Import {
    yaml: String,
}
async fn import_gha(State(a): State<App>, Json(p): Json<Import>) -> Reply {
    let model = Model::workflow(&p.yaml)?;
    let id = Uuid::new_v4().to_string();
    a.store.create(&id, &model)?;
    Ok(Json(a.store.draft(&id)?))
}
async fn draft(State(a): State<App>, Path(id): Path<String>) -> Reply {
    Ok(Json(a.store.draft(&id)?))
}
async fn archive(State(a): State<App>, Path(id): Path<String>) -> Reply {
    a.store.archive(&id)?;
    Ok(Json(json!({"archived": true})))
}
#[derive(Deserialize)]
struct DemoRound {
    round: i64,
}
async fn reset_demo(
    State(a): State<App>,
    Path(id): Path<String>,
    Json(p): Json<DemoRound>,
) -> Reply {
    if !a.demo.contains_key(&id) {
        return Err(Error(anyhow::anyhow!(
            "No demo scenarios configured for this workflow"
        )));
    }
    Ok(Json(json!({"round":a.store.reset_demo(&id,p.round)?})))
}
async fn publication(State(a): State<App>, Path((id, version)): Path<(String, i64)>) -> Reply {
    let model = a.store.release(&id, version)?;
    let pins = a.pins.lock().await;
    let schema = match pins.get(&(id.clone(), version)) {
        Some(Release::Process(_, Some(inputs))) => Some(&inputs.schema),
        _ => None,
    };
    let demo = match a.demo.get(&id) {
        Some(scenarios) => Some(json!({"round":a.store.demo_round(&id)?,"scenarios":scenarios})),
        None => None,
    };
    Ok(Json(
        json!({"model":model,"input_schema":schema,"demo":demo}),
    ))
}
#[derive(Deserialize)]
struct Edit {
    edit: i64,
    model: Model,
}
async fn save(State(a): State<App>, Path(id): Path<String>, Json(p): Json<Edit>) -> Reply {
    Ok(Json(a.store.save(&id, p.edit, &p.model, false)?))
}
async fn deploy(a: &Host, pins: &Pins, m: &Model) -> Result<Release> {
    let mut processes = pins
        .values()
        .filter_map(|p| match p {
            Release::Process(d, _) => Some(d.clone()),
            _ => None,
        })
        .collect::<Vec<_>>();
    processes.sort_by_key(|d| std::cmp::Reverse(d.version));
    run::deploy(a.engine.as_ref(), m, &processes).await
}
async fn publish(State(a): State<App>, Path(id): Path<String>, Json(p): Json<Edit>) -> Reply {
    let mut pins = a.pins.lock().await;
    if a.store.draft(&id)?["edit"] != p.edit {
        return Err(Error(anyhow::anyhow!(
            "Draft changed. Reload before publishing."
        )));
    }
    code::bindings(&a.store, &p.model, &a.code_runtimes, None)?;
    let release = deploy(&a, &pins, &p.model).await?;
    let d = a.store.save(&id, p.edit, &p.model, true)?;
    pins.insert((id, d["version"].as_i64().unwrap()), release);
    Ok(Json(d))
}
async fn validate(State(a): State<App>, Json(m): Json<Model>) -> Reply {
    m.compile()?;
    code::bindings(&a.store, &m, &a.code_runtimes, None)?;
    Ok(Json(json!({"valid":true})))
}
#[derive(Deserialize)]
struct Launch {
    model_id: String,
    version: Option<i64>,
    #[serde(default)]
    variables: serde_json::Map<String, Value>,
}
async fn start(State(a): State<App>, Json(p): Json<Launch>) -> Reply {
    if a.store.archived(&p.model_id)? {
        return Err(Error(anyhow::anyhow!("This model has been archived.")));
    }
    let version = match p.version {
        Some(version) => version,
        None => a.store.draft(&p.model_id)?["version"]
            .as_i64()
            .context("Publish the model before running.")?,
    };
    let m = a.store.release(&p.model_id, version)?;
    let release = a
        .pins
        .lock()
        .await
        .get(&(p.model_id.clone(), version))
        .cloned()
        .context("Publish the model before running.")?;
    launch_run(&a, p.model_id, version, m, release, p.variables).await
}
async fn launch_run(
    a: &App,
    model_id: String,
    version: i64,
    m: Model,
    release: Release,
    variables: serde_json::Map<String, Value>,
) -> Reply {
    let id = Uuid::new_v4();
    let preview = (model_id == code::TEST_MODEL).then_some(version);
    let bindings = code::bindings(&a.store, &m, &a.code_runtimes, preview)?;
    a.store.pin_code(id, &bindings)?;
    let r = Run {
        demo_round: if a.demo.contains_key(&model_id) {
            a.store.demo_round(&model_id)?
        } else {
            0
        },
        id,
        model_id,
        version,
        name: m.name.clone(),
        started: std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as i64,
    };
    a.store.insert_run(&r)?;
    if let Err(error) = run::start(
        a.engine.as_ref(),
        id,
        &m,
        &release,
        variables,
        &a.sandbox,
        &bindings,
    )
    .await
    {
        a.store.remove_run(r.id)?;
        return Err(Error(error));
    }
    Ok(Json(json!({"id":id})))
}
async fn runs(State(a): State<App>) -> Reply {
    let mut list = a.audit.summaries()?;
    let archived: std::collections::BTreeSet<_> = list
        .iter()
        .filter_map(|v| v["id"].as_str().map(str::to_owned))
        .collect();
    for r in a.store.runs()? {
        if archived.contains(&r.id.to_string()) {
            continue;
        }
        let document = execution_view(&a, r.id).await?;
        list.push(json!({"id":r.id,"model_id":r.model_id,"name":r.name,"version":r.version,"started":r.started,"status":document["run"]["status"],"failed_steps":document["run"]["failed_steps"],"ci_status":document["run"]["ci_status"]}));
    }
    list.sort_by_key(|v| std::cmp::Reverse(v["started"].as_i64()));
    Ok(Json(json!(list)))
}
async fn execution_view(a: &App, id: Uuid) -> anyhow::Result<Value> {
    if let Some(document) = a.audit.get(id)? {
        return Ok(document);
    }
    let r = a.store.run(id)?;
    let m = a.store.release(&r.model_id, r.version)?;
    let mut v = r.view(a.engine.as_ref(), &m).await?;
    if m.kind == Kind::Bpmn {
        v["events"] = a.history.events(id)?;
    }
    v["worker_calls"] = json!(a.audit.calls(id)?);
    ci_state::annotate(&m.xml, &mut v)?;
    let finished = matches!(v["status"].as_str(), Some("Completed" | "Ended" | "Failed"));
    let doc = json!({"run":v,"model":m});
    if finished {
        a.audit.save(id, r.started, &doc)?;
    }
    Ok(doc)
}
async fn inspect(State(a): State<App>, Path(id): Path<Uuid>) -> Reply {
    Ok(Json(execution_view(&a, id).await?))
}
async fn execution_log(
    State(a): State<App>,
    Path(id): Path<Uuid>,
) -> Result<impl IntoResponse, Error> {
    let doc = execution_view(&a, id).await?;
    let mut events: Vec<_> = ["events", "worker_calls"]
        .iter()
        .flat_map(|k| doc["run"][*k].as_array().into_iter().flatten().cloned())
        .collect();
    events.sort_by_key(|e| e["timestamp_ms"].as_u64());
    let mut log = String::new();
    for mut event in events {
        event["run_id"] = json!(id);
        log.push_str(&event.to_string());
        log.push('\n');
    }
    Ok((
        [
            (
                axum::http::header::CONTENT_TYPE,
                "application/x-ndjson".to_string(),
            ),
            (
                axum::http::header::CONTENT_DISPOSITION,
                format!("attachment; filename=\"{id}-events.jsonl\""),
            ),
        ],
        log,
    ))
}
#[derive(Deserialize)]
struct Review {
    task: String,
    #[serde(default)]
    note: String,
    approved: Option<bool>,
}
async fn act(a: App, id: Uuid, p: Review, review: bool) -> Reply {
    let r = a.store.run(id)?;
    let m = a.store.release(&r.model_id, r.version)?;
    r.act(a.engine.as_ref(), &m, &p, review).await?;
    Ok(Json(json!({"ok":true})))
}
async fn review(State(a): State<App>, Path(id): Path<Uuid>, Json(p): Json<Review>) -> Reply {
    act(a, id, p, true).await
}
async fn signal(State(a): State<App>, Path(id): Path<Uuid>, Json(p): Json<Review>) -> Reply {
    act(a, id, p, false).await
}
