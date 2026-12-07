use crate::{config::Config, host, logs::Logs};
use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, Path, Query, State},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use brando::actor::{Asker, Seen};
use brando_core::clock::Clock;
use brokkr_engine::queue::{
    Credential, Inspect, Operation, PreparedWorkflow, Reply, Request, Run, Selection, View,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{sync::Arc, time::Duration};
use uuid::Uuid;

pub struct Api {
    pub defaults: std::collections::BTreeMap<String, brokkr_engine::artifacts::Chunk>,
    pub policy: crate::access::Policy,
    pub http: reqwest::Client,
    pub oidc: Option<crate::oidc::Issuer>,
    pub config: Config,
    pub key: Vec<u8>,
    pub asker: Asker,
    pub logs: Logs,
    pub(crate) events: crate::events::Events,
    pub(crate) chunks: crate::chunks::Chunks,
    pub clock: Arc<dyn Clock>,
    pub wake: tokio::sync::watch::Sender<u64>,
}
pub type App = Arc<Api>;
pub struct Error(pub StatusCode, pub String);
pub type Result<T> = std::result::Result<T, Error>;
impl IntoResponse for Error {
    fn into_response(self) -> Response {
        let mut r = (self.0, Json(json!({"error":self.1}))).into_response();
        if self.0 == StatusCode::UNAUTHORIZED {
            r.headers_mut().insert(
                header::WWW_AUTHENTICATE,
                axum::http::HeaderValue::from_static("Bearer"),
            );
        }
        r
    }
}
pub fn unauthorized() -> Error {
    Error(StatusCode::UNAUTHORIZED, "unauthorized".into())
}
pub fn missing() -> Error {
    Error(StatusCode::NOT_FOUND, "not found".into())
}
pub fn bad(msg: &str) -> Error {
    Error(StatusCode::UNPROCESSABLE_ENTITY, msg.into())
}
pub fn unavailable(e: impl std::fmt::Display) -> Error {
    let reference = format!("HM-{}", Uuid::new_v4());
    tracing::error!(%reference, error=%e, "control plane unavailable");
    Error(
        StatusCode::SERVICE_UNAVAILABLE,
        format!(
            "Hackman could not complete this request. Retry in a moment. If it persists, give platform ops reference {reference}."
        ),
    )
}
pub fn bearer<'a>(h: &'a HeaderMap, prefix: &str) -> Result<&'a str> {
    h.get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix(prefix))
        .ok_or_else(unauthorized)
}
impl Api {
    pub fn now(&self) -> i64 {
        self.clock.now_millis() / 1000
    }
    pub fn org_url(&self, org: &str) -> String {
        format!("{}/{org}", self.config.origin())
    }
    pub fn signal(&self) {
        self.wake.send_modify(|n| *n = n.wrapping_add(1));
    }
    pub async fn send(&self, org: &str, key: String, op: Operation) -> Result<Reply> {
        host::ask(
            &self.asker,
            &Request {
                org: org.into(),
                request: key,
                operation: op,
            },
        )
        .await
        .map_err(|e| match e.downcast_ref::<host::Refusal>() {
            Some(why) => Error(StatusCode::CONFLICT, why.to_string()),
            None => unavailable(e),
        })
    }
    pub async fn read(&self, org: &str, id: &str) -> Result<Run> {
        match self.query(org, Selection::Run(id.into())).await? {
            View::Run(run) => run.map(|r| *r).ok_or_else(missing),
            _ => Err(unavailable("unexpected run view")),
        }
    }
    pub async fn active_job(
        &self,
        h: &HeaderMap,
    ) -> Result<(String, brokkr_engine::queue::JobId, Run)> {
        let claims = crate::auth::verify(&self.key, bearer(h, "Bearer ")?, "job", self.now())
            .map_err(|_| unauthorized())?;
        let org = claims["org"].as_str().ok_or_else(unauthorized)?;
        let id: brokkr_engine::queue::JobId =
            serde_json::from_value(claims["id"].clone()).map_err(|_| unauthorized())?;
        let run = self.read(org, &id.run).await?;
        if !run.job_active(id.index, self.clock.now_millis()) {
            return Err(unauthorized());
        }
        Ok((org.into(), id, run))
    }
    pub async fn runner(&self, org: &str, rid: &str) -> Result<Credential> {
        match self.query(org, Selection::Runner(rid.into())).await? {
            View::Runner(cred) => cred.ok_or_else(unauthorized),
            _ => Err(unavailable("unexpected runner view")),
        }
    }
    pub async fn query(&self, org: &str, selection: Selection) -> Result<View> {
        let q = Inspect {
            org: org.into(),
            selection,
        };
        match brando::actor::query(&self.asker, &q, Duration::from_secs(15))
            .await
            .map_err(unavailable)?
        {
            Seen::Seen(v) => Ok(v),
            _ => Err(unavailable("actor query timeout")),
        }
    }
}
pub fn router(state: App) -> Router {
    Router::new()
        .route("/health", get(|| async { StatusCode::NO_CONTENT }))
        .route("/api/orgs/{org}/runs", post(submit).get(history))
        .route("/api/orgs/{org}/runs/{id}", get(show))
        .route("/api/orgs/{org}/runs/{id}/cancel", post(cancel))
        .route(
            "/api/orgs/{org}/runs/{id}/jobs/{index}/approve-environment",
            post(approve_environment),
        )
        .route(
            "/api/orgs/{org}/registration-token",
            post(registration_token),
        )
        .merge(crate::wire::router())
        .merge(crate::access::router())
        .merge(crate::ui::router())
        .merge(crate::policies::router())
        .merge(crate::events::router())
        .merge(crate::connections::router())
        .merge(crate::artifact_storage::router())
        .merge(crate::login::router())
        .merge(crate::oidc::router())
        .merge(crate::provenance::router())
        .merge(crate::webhook::router())
        .merge(crate::reviews::router())
        .merge(crate::agents::router())
        .merge(crate::search::router())
        .merge(crate::knowledge::router())
        .merge(crate::workspace::router())
        .layer(DefaultBodyLimit::max(4 << 20))
        .merge(crate::artifacts::router())
        .layer(axum::middleware::from_fn(crate::ui::browser_sign_in))
        .with_state(state)
}
#[derive(Deserialize)]
pub struct Submission {
    workflow: String,
    event: Value,
}
#[derive(Deserialize)]
pub(crate) struct Paging {
    #[serde(default)]
    active: bool,
    limit: Option<usize>,
    before: Option<String>,
    repository: Option<String>,
}
async fn history(
    State(s): State<App>,
    Path(org): Path<String>,
    h: HeaderMap,
    Query(mut page): Query<Paging>,
) -> Result<Json<Value>> {
    s.authorize(&org, &h, crate::access::Action::View, false)
        .await?;
    let scope = page.repository.take().map_or(
        brokkr_engine::history::Scope::Organization,
        brokkr_engine::history::Scope::Repository,
    );
    history_page(&s, &org, page, scope).await
}
pub(crate) async fn history_page(
    s: &Api,
    org: &str,
    p: Paging,
    scope: brokkr_engine::history::Scope,
) -> Result<Json<Value>> {
    use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD as B64};
    let limit = p.limit.unwrap_or(50);
    if !(1..=100).contains(&limit) {
        return Err(bad("limit must be between 1 and 100"));
    }
    let before = p
        .before
        .map(|c| {
            B64.decode(c)
                .ok()
                .and_then(|b| serde_json::from_slice(&b).ok())
                .ok_or_else(|| bad("invalid history cursor"))
        })
        .transpose()?;
    let View::History(mut runs) = s
        .query(
            org,
            Selection::History {
                scope,
                active: p.active,
                before,
                size: limit + 1,
            },
        )
        .await?
    else {
        return Err(unavailable("unexpected history view"));
    };
    let next = if runs.len() > limit {
        runs.pop();
        let r = &runs[limit - 1];
        Some(B64.encode(serde_json::to_vec(&(r.submitted_ms, &r.id)).map_err(unavailable)?))
    } else {
        None
    };
    Ok(Json(json!({"runs":runs,"next":next})))
}

async fn submit(
    State(s): State<App>,
    Path(org): Path<String>,
    h: HeaderMap,
    Json(req): Json<Submission>,
) -> Result<Json<Value>> {
    s.authorize(&org, &h, crate::access::Action::Submit, true)
        .await?;
    let repo = req.event["repo"]
        .as_str()
        .ok_or_else(|| bad("event.repo is required"))?;
    if repo
        .split_once('/')
        .is_none_or(|(owner, name)| owner != org || name.is_empty() || name.contains('/'))
    {
        return Err(bad("repository owner must match organization"));
    }
    if req.event.get("token").is_some() {
        return Err(bad(
            "checkout credentials belong in repository configuration",
        ));
    }
    let key = h
        .get("idempotency-key")
        .map(|v| v.to_str().map(str::to_owned))
        .transpose()
        .map_err(|_| bad("invalid idempotency key"))?
        .unwrap_or_else(|| Uuid::new_v4().to_string());
    let id = dispatch(
        &s,
        &org,
        &key,
        req.workflow,
        &req.event,
        runner_pool(&h)?,
        None,
    )
    .await?;
    Ok(Json(json!({"run_id":id,"org":org})))
}
pub(crate) fn agent_request_id(headers: &HeaderMap) -> Result<Uuid> {
    headers
        .get("idempotency-key")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| Uuid::parse_str(v).ok())
        .ok_or_else(|| bad("Expected an agent request ID."))
}

pub(crate) async fn dispatch_agent(
    s: &Api,
    org: &str,
    key: &str,
    title: &str,
    job: &str,
    agent: Value,
    event: &Value,
) -> Result<String> {
    let timeout_minutes = if job == "search" { 30 } else { 10 };
    let workflow = json!({"name":title,"on":"workflow_dispatch","jobs":{(job):{"agent":agent,"timeout-minutes":timeout_minutes}}});
    dispatch(
        s,
        org,
        key,
        workflow.to_string(),
        event,
        Some(
            s.config
                .organizations
                .get(org)
                .and_then(|cfg| cfg.search_runner_pool.clone().filter(|_| job == "search"))
                .unwrap_or_else(|| brokkr_agent::POOL.into()),
        ),
        None,
    )
    .await
}

pub(crate) fn dispatch_id(org: &str, key: &str) -> Result<String> {
    let digest = brando_crypto::sha256(format!("{org}/{key}").as_bytes());
    Ok(Uuid::from_slice(&digest[..16])
        .map_err(unavailable)?
        .to_string())
}

pub async fn dispatch(
    s: &Api,
    org: &str,
    key: &str,
    workflow: String,
    event: &Value,
    pool: Option<String>,
    connection: Option<&crate::config::Connection>,
) -> Result<String> {
    let id = dispatch_id(org, key)?;
    let mut plan = prepare(s, org, &workflow, event, connection).await?;
    let has_agent = plan.jobs.iter().any(|job| job.agent);
    plan.pool = pool
        .or_else(|| {
            s.config
                .organizations
                .get(org)
                .and_then(|o| o.default_runner_pool.clone())
        })
        .or_else(|| has_agent.then(|| brokkr_agent::POOL.to_owned()));
    if has_agent
        && brokkr_agent::Backend::for_pool(plan.pool.as_deref()) != brokkr_agent::Backend::Playlet
    {
        return Err(bad("agent tasks require an OpenShell pool"));
    }
    let request = format!("submit/{id}");
    s.send(
        org,
        request,
        Operation::Start {
            run: id.clone(),
            plan: Box::new(plan),
        },
    )
    .await?;
    s.signal();
    s.events.changed(org);
    Ok(id)
}
async fn prepare(
    s: &Api,
    org: &str,
    yaml: &str,
    event: &Value,
    connection: Option<&crate::config::Connection>,
) -> Result<PreparedWorkflow> {
    let forge = crate::reusable::Forge {
        api: s,
        org,
        caller: event["repo"].as_str().unwrap_or_default(),
        connection,
    };
    let workflow = brokkr_engine::calls::compile(yaml, event, &forge)
        .await
        .map_err(|e| bad(&e.to_string()))?;
    let mut plan = workflow
        .prepare(|bytes| s.chunks.put(org, bytes.into()))
        .await
        .map_err(unavailable)?;
    if let Some(protected) = s
        .config
        .organizations
        .get(org)
        .and_then(|o| o.protected_environments.get(forge.caller))
    {
        for environment in plan
            .jobs
            .iter_mut()
            .filter_map(|job| job.environment.as_mut())
        {
            if protected.contains(&environment.target.settings_name().map_err(unavailable)?) {
                environment.review = brokkr_engine::queue::EnvironmentReview::Pending;
            }
        }
    }
    Ok(plan)
}

async fn approve_environment(
    State(s): State<App>,
    Path((org, run, index)): Path<(String, String, usize)>,
    h: HeaderMap,
) -> Result<StatusCode> {
    s.authorize(&org, &h, crate::access::Action::ReviewDeployment, true)
        .await?;
    let reviewer = crate::access::audit_author(&s, &h).await;
    s.send(
        &org,
        format!("approve-environment/{}", Uuid::new_v4()),
        Operation::ApproveEnvironment {
            job: brokkr_engine::queue::JobId { run, index },
            reviewer,
        },
    )
    .await?;
    s.signal();
    s.events.changed(&org);
    Ok(StatusCode::NO_CONTENT)
}

async fn cancel(
    State(s): State<App>,
    Path((org, id)): Path<(String, String)>,
    h: HeaderMap,
) -> Result<StatusCode> {
    s.authorize(&org, &h, crate::access::Action::Cancel, true)
        .await?;
    s.send(&org, format!("cancel/{id}"), Operation::Cancel { run: id })
        .await?;
    s.signal();
    s.events.changed(&org);
    Ok(StatusCode::NO_CONTENT)
}
fn runner_pool(headers: &HeaderMap) -> Result<Option<String>> {
    let Some(value) = headers.get("x-brokkr-runner-pool") else {
        return Ok(None);
    };
    let name = value
        .to_str()
        .map_err(|_| bad("invalid runner pool name"))?;
    if name.is_empty()
        || name.len() > 80
        || !name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
    {
        return Err(bad("invalid runner pool name"));
    }
    Ok(Some(name.to_owned()))
}
async fn registration_token(
    State(s): State<App>,
    Path(org): Path<String>,
    h: HeaderMap,
) -> Result<Json<Value>> {
    let pool = runner_pool(&h)?;
    let group_header = h.get("x-brokkr-runner-group");
    let permission = if group_header.is_some()
        || brokkr_agent::Backend::for_pool(pool.as_deref()) == brokkr_agent::Backend::Playlet
    {
        crate::access::Action::Policies
    } else {
        crate::access::Action::Runners
    };
    s.authorize(&org, &h, permission, true).await?;
    let group = group_header
        .map(|header| {
            let name = header
                .to_str()
                .map_err(|_| bad("invalid runner group header"))?;
            brokkr_engine::runner_group::Selector::parse(name)
                .map(|selector| selector.registration())
                .map_err(|e| bad(&e.to_string()))
        })
        .transpose()?;
    let token = crate::auth::mint(
        &s.key,
        "registration",
        &org,
        s.now(),
        600,
        json!({"pool":pool,"group":group}),
    )
    .map_err(unavailable)?;
    Ok(Json(json!({"token":token,"pool":pool})))
}
async fn show(
    State(s): State<App>,
    Path((org, id)): Path<(String, String)>,
    h: HeaderMap,
) -> Result<Json<Value>> {
    use crate::message::guid;
    use brokkr_engine::{queue::JobId, workflow::JobSpec};
    s.authorize(&org, &h, crate::access::Action::View, false)
        .await?;
    let run = s.read(&org, &id).await?;
    let mut jobs = vec![];
    for (index, j) in run.jobs.iter().enumerate() {
        let header: brokkr_engine::queue::JobHeader = j.spec.read().map_err(unavailable)?;
        let spec: JobSpec = s
            .chunks
            .json(&org, &header.source.spec)
            .await
            .map_err(unavailable)?;
        let job = JobId {
            run: id.clone(),
            index,
        };
        let plan = guid(&job, "plan").to_string();
        let (record, log) = s
            .logs
            .read(&plan, &guid(&job, "job").to_string())
            .await
            .map_err(unavailable)?;
        let mut steps = vec![];
        let mut declared = std::collections::BTreeSet::new();
        for (i, step) in spec.steps.iter().enumerate() {
            let rec = guid(&job, &format!("step{}", i + 1)).to_string();
            let (r, text) = s.logs.read(&plan, &rec).await.map_err(unavailable)?;
            let result = r["result"].as_str().map(crate::wire::conclusion);
            declared.insert(rec.clone());
            steps.push(json!({"id":rec,"order":r["order"],"name":step.display_name(),"status":r["state"],"conclusion":result,"log":text}));
        }
        let mut runner_steps = vec![];
        for r in s.logs.tasks(&plan).await.map_err(unavailable)? {
            let Some(rec) = r["id"].as_str() else {
                continue;
            };
            if declared.contains(rec) {
                continue;
            }
            let (_, text) = s.logs.read(&plan, rec).await.map_err(unavailable)?;
            runner_steps.push(
                json!({"id":rec,"order":r["order"],"name":r["name"],"status":r["state"],
                "conclusion":r["result"].as_str().map(crate::wire::conclusion),"log":text}),
            );
        }
        runner_steps.sort_by_key(|r| r["order"].as_i64());
        let status = if j.result.is_some() {
            "completed"
        } else if run.awaiting_environment_review(index) {
            "waiting_for_approval"
        } else if j.lease.is_some() {
            "running"
        } else {
            "queued"
        };
        let (timeout_ms, issues) = match &j.timing {
            brokkr_engine::workflow::JobTiming::Ready(limits) => {
                (Some(limits.timeout_ms()), record["issues"].clone())
            }
            brokkr_engine::workflow::JobTiming::Invalid(reason) => {
                (None, json!([{"type":"error","message":reason}]))
            }
        };
        jobs.push(json!({"key":spec.key,"environment":j.environment,"instruction":spec.agent.as_ref().map(|task| &task.prompt),"needs":header.needs,"phase":run.job_phase(index),"name":spec.name,"runner":record["workerName"].as_str().or_else(||j.lease.as_ref().map(|l|l.runner.as_str())),"log":log,"issues":issues,"agent":j.agent,"started_ms":j.lease.as_ref().map(|lease| lease.started),"timeout_ms":timeout_ms,"status":status,"conclusion":j.result,"outputs":j.outputs,"steps":steps,"runner_steps":runner_steps}));
    }
    let event = run.event.tree().map_err(unavailable)?;
    let outcome = run.outcome();
    let status = run.status();
    Ok(Json(
        json!({"id":id,"workflow":run.name,"pool":run.pool,"repository":event["repo"],"ref":event["ref"],"sha":event["sha"],"status":status,"conclusion":outcome,"jobs":jobs}),
    ))
}
pub fn json_response(value: impl Serialize) -> Response {
    Json(value).into_response()
}

pub async fn application(config: Config, host: &host::Host) -> anyhow::Result<Router> {
    let key = config.validate()?;
    let http = reqwest::Client::builder()
        .user_agent("brokkr")
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(15))
        .build()?;
    let oidc = config
        .oidc_key_file
        .as_ref()
        .map(crate::oidc::Issuer::open)
        .transpose()?;
    let mut state = Api {
        defaults: Default::default(),
        policy: crate::access::Policy::load()?,
        oidc,
        http,
        config,
        key,
        asker: host.asker.clone(),
        logs: Logs::open(host.database.clone()).await?,
        events: crate::events::Events::open(host.database.as_ref(), host.stop.clone()).await?,
        chunks: host.chunks.clone(),
        clock: Arc::new(brando::host::clock::SystemClock),
        wake: tokio::sync::watch::channel(0).0,
    };
    state.defaults = crate::workspace::publish_defaults(&state)
        .await
        .map_err(|e| anyhow::anyhow!("{}", e.1))?;
    let state = Arc::new(state);
    crate::provenance::start(&state, host.stop.clone());
    Ok(router(state))
}
