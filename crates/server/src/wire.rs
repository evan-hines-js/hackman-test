use crate::{
    api::{Api, App, Result, bad, bearer, json_response, missing, unauthorized, unavailable},
    auth, message,
};
use axum::{
    Router,
    body::Bytes,
    extract::{Path, Query, State},
    http::{HeaderMap, Method, StatusCode},
    response::{IntoResponse, Response},
    routing::{any, post},
};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use brokkr_engine::queue::{Credential, JobId, Operation, Outcome, Reply, Selection, View};
use serde_json::{Value, json};
use std::{collections::BTreeMap, time::Duration};
use uuid::Uuid;

pub fn router() -> Router<App> {
    Router::new()
        .merge(crate::action_bundles::router())
        .route("/api/v3/actions/runner-registration", post(register))
        .route("/{org}/_apis", any(locations))
        .route("/{org}/_apis/", any(locations))
        .route("/{org}/_apis/{*path}", any(dispatch))
}
async fn locations(method: Method) -> Result<Response> {
    if method != Method::OPTIONS {
        return Err(missing());
    }
    Ok((
        [(axum::http::header::CONTENT_TYPE, "application/json")],
        include_str!("locations.json"),
    )
        .into_response())
}
async fn register(State(s): State<App>, h: HeaderMap) -> Result<Response> {
    let c = auth::verify(&s.key, bearer(&h, "RemoteAuth ")?, "registration", s.now())
        .map_err(|_| unauthorized())?;
    let org = c["org"].as_str().ok_or_else(unauthorized)?;
    if !s.known_org(org).await? {
        return Err(unauthorized());
    }
    Ok(json_response(
        json!({"url":s.org_url(org),"token_schema":"OAuthAccessToken","use_v2_flow":false,"token":auth::mint(&s.key,"enroll",org,s.now(),600,json!({"rid":Uuid::new_v4().to_string(),"pool":c["pool"],"group":c["group"]})).map_err(unavailable)?}),
    ))
}
fn claims(s: &Api, h: &HeaderMap, kind: &str, org: &str) -> Result<Value> {
    let c =
        auth::verify(&s.key, bearer(h, "Bearer ")?, kind, s.now()).map_err(|_| unauthorized())?;
    if c["org"] != org {
        return Err(unauthorized());
    }
    Ok(c)
}
// The upstream listener probes pools after saving its RSA credential. The
// Bearer challenge triggers its OAuth client-assertion exchange.
fn authorize_discovery(s: &Api, h: &HeaderMap, org: &str) -> Result<()> {
    claims(s, h, "enroll", org)
        .or_else(|_| claims(s, h, "listener", org))
        .map(|_| ())
}
fn read(body: &[u8]) -> Result<Value> {
    serde_json::from_slice(body).map_err(|_| bad("invalid JSON"))
}
fn string<'a>(v: &'a Value, key: &str) -> Result<&'a str> {
    v[key].as_str().ok_or_else(|| bad("missing string field"))
}
#[derive(serde::Deserialize)]
struct ListenerQuery {
    status: Option<String>,
    #[serde(default)]
    backend: brokkr_agent::Backend,
}
async fn dispatch(
    State(s): State<App>,
    Path((org, path)): Path<(String, String)>,
    method: Method,
    Query(query): Query<ListenerQuery>,
    h: HeaderMap,
    body: Bytes,
) -> Result<Response> {
    let path = path.to_ascii_lowercase();
    let parts: Vec<_> = path.trim_matches('/').split('/').collect();
    if method == Method::GET && parts == ["distributedtask", "pools", "1", "messages"] {
        let token = claims(&s, &h, "listener", &org)?;
        let busy = query
            .status
            .as_deref()
            .is_some_and(|s| s.eq_ignore_ascii_case("busy"));
        return deliver(&s, &org, string(&token, "rid")?, busy, query.backend).await;
    }
    if !s.known_org(&org).await? {
        return Err(missing());
    }
    match (method.as_str(), parts.as_slice()) {
        ("GET", ["connectiondata"]) => Ok(json_response(
            json!({"instanceId":"11111111-1111-1111-1111-111111111111","deploymentType":1,"locationServiceData":{"serviceOwner":"00000000-0000-0000-0000-000000000000","accessMappings":[{"displayName":"Public","moniker":"PublicAccessMapping","accessPoint":format!("{}/",s.org_url(&org)),"virtualDirectory":""}],"defaultAccessMappingMoniker":"PublicAccessMapping","lastChangeId":1,"lastChangeId64":1,"clientCacheFresh":false,"serviceDefinitions":[]}}),
        )),
        ("GET", ["distributedtask", "pools"]) => {
            authorize_discovery(&s, &h, &org)?;
            Ok(json_response(
                json!({"count":1,"value":[{"id":1,"name":"Default","isHosted":true,"isInternal":true,"poolType":"automation","size":1,"isLegacy":false}]}),
            ))
        }
        ("GET", ["distributedtask", "pools", "0" | "1", "agents"]) => {
            authorize_discovery(&s, &h, &org)?;
            Ok(json_response(json!({"count":0,"value":[]})))
        }
        ("POST", ["distributedtask", "pools", "1", "agents"]) => {
            enroll(&s, &org, &h, read(&body)?).await
        }
        ("POST", ["oauth2", "token"]) => oauth(&s, &org, &body).await,
        (_, ["distributedtask", "pools", "1", rest @ ..]) => {
            listener(&s, &org, &method, rest, &h, &body).await
        }
        (_, ["distributedtask", _scope, _hub, "plans", plan, rest @ ..]) => {
            worker(&s, &org, &method, plan, rest, &h, &body).await
        }
        _ => Err(missing()),
    }
}

async fn enroll(s: &Api, org: &str, h: &HeaderMap, mut v: Value) -> Result<Response> {
    let c = claims(s, h, "enroll", org)?;
    let rid = string(&c, "rid")?;
    let key = &v["authorization"]["publicKey"];
    let modulus = string(key, "modulus")?.to_owned();
    let exponent = string(key, "exponent")?.to_owned();
    let n = STANDARD
        .decode(&modulus)
        .map_err(|_| bad("invalid runner key"))?;
    if !(256..=1024).contains(&n.len()) || STANDARD.decode(&exponent).is_err() {
        return Err(bad("invalid runner key"));
    }
    let labels = v["labels"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|v| v["name"].as_str().or_else(|| v.as_str()))
        .map(str::to_owned)
        .collect();
    s.send(
        org,
        format!("register/{rid}"),
        Operation::Register {
            runner: rid.into(),
            credential: Credential {
                group: serde_json::from_value(c["group"].clone()).map_err(|_| unauthorized())?,
                pool: c["pool"].as_str().map(str::to_owned),
                modulus,
                exponent,
                labels,
            },
        },
    )
    .await?;
    v["id"] = json!(agent_number(rid));
    v["provisioningState"] = json!("Provisioned");
    v["authorization"]["clientId"] = json!(rid);
    v["authorization"]["authorizationUrl"] =
        json!(format!("{}/_apis/oauth2/token", s.org_url(org)));
    Ok(json_response(v))
}
fn agent_number(rid: &str) -> i32 {
    let b = brando_crypto::sha256(rid.as_bytes());
    i32::from_be_bytes([0, b[0], b[1], b[2]]) + 1
}
async fn oauth(s: &Api, org: &str, body: &[u8]) -> Result<Response> {
    let p: BTreeMap<String, String> =
        serde_urlencoded::from_bytes(body).map_err(|_| unauthorized())?;
    let jwt = p.get("client_assertion").ok_or_else(unauthorized)?;
    let rid = auth::assertion_issuer(jwt).map_err(|_| unauthorized())?;
    let cred = s.runner(org, &rid).await?;
    auth::assertion(
        jwt,
        &cred,
        &rid,
        &format!("{}/_apis/oauth2/token", s.org_url(org)),
        s.now(),
    )
    .map_err(|_| unauthorized())?;
    Ok(json_response(
        json!({"access_token":auth::mint(&s.key,"listener",org,s.now(),3600,json!({"rid":rid})).map_err(unavailable)?,"token_type":"Bearer","expires_in":3600}),
    ))
}

async fn listener(
    s: &Api,
    org: &str,
    method: &Method,
    path: &[&str],
    h: &HeaderMap,
    body: &[u8],
) -> Result<Response> {
    let c = claims(s, h, "listener", org)?;
    let rid = string(&c, "rid")?;
    match (method.as_str(), path) {
        ("GET", ["backend"]) => {
            let credential = s.runner(org, rid).await?;
            Ok(json_response(json!(brokkr_agent::Backend::for_pool(
                credential.pool.as_deref()
            ))))
        }
        ("POST", ["sessions"]) => {
            let v = read(body)?;
            Ok(json_response(
                json!({"sessionId":Uuid::new_v4().to_string(),"ownerName":v["ownerName"],"agent":v["agent"],"useFipsEncryption":false}),
            ))
        }
        ("DELETE", ["sessions", _]) => Ok(StatusCode::NO_CONTENT.into_response()),
        ("DELETE", ["messages", n]) | ("PATCH", ["jobrequests", n]) => {
            let ack = *method == Method::DELETE;
            let id: i64 = n.parse().map_err(|_| missing())?;
            let View::OwnedJob(owned) = s.query(org, Selection::OwnedJob(rid.into())).await? else {
                return Err(unavailable("unexpected lease view"));
            };
            let Some(job) = owned else {
                return if ack {
                    Ok(StatusCode::NO_CONTENT.into_response())
                } else {
                    Err(missing())
                };
            };
            if id != message::number(&job, false) && !(ack && id == message::number(&job, true)) {
                return if ack {
                    Ok(StatusCode::NO_CONTENT.into_response())
                } else {
                    Err(missing())
                };
            }
            let op = if ack && id == message::number(&job, true) {
                Operation::AckStop {
                    runner: rid.into(),
                    job,
                }
            } else if ack {
                Operation::Ack {
                    runner: rid.into(),
                    job,
                }
            } else {
                Operation::Renew {
                    runner: rid.into(),
                    job,
                }
            };
            let reply = s
                .send(org, format!("listener/{}", Uuid::new_v4()), op)
                .await?;
            if ack {
                return Ok(StatusCode::NO_CONTENT.into_response());
            }
            let Reply::Until(ms) = reply else {
                return Err(unavailable("expected lease"));
            };
            Ok(json_response(
                json!({"requestId":id,"lockedUntil":chrono::DateTime::from_timestamp_millis(ms)}),
            ))
        }
        _ => Err(missing()),
    }
}
async fn deliver(
    s: &Api,
    org: &str,
    rid: &str,
    busy: bool,
    backend: brokkr_agent::Backend,
) -> Result<Response> {
    let mut wake = s.wake.subscribe();
    let reply = if busy {
        // The listener can receive cancellation while its previous worker exits.
        // Leasing its next assignment here can strand that job until lease expiry.
        let View::PendingStop(stop) = s.query(org, Selection::PendingStop(rid.into())).await?
        else {
            return Err(unavailable("unexpected listener view"));
        };
        stop.map_or(Reply::Idle, |id| Reply::Stop { id })
    } else {
        s.send(
            org,
            format!("poll/{}", Uuid::new_v4()),
            Operation::Pickup {
                backend,
                runner: rid.into(),
                defaults: s.defaults.get(org).cloned(),
                pool_routes: s
                    .config
                    .organizations
                    .get(org)
                    .map(|o| o.runner_pool_routes.clone())
                    .unwrap_or_default(),
            },
        )
        .await?
    };
    match reply {
        Reply::Unregistered => Err(unauthorized()),
        Reply::PolicyDenied(reason) => Err(crate::api::Error(StatusCode::FORBIDDEN, reason)),
        Reply::Idle => {
            let _ = tokio::time::timeout(Duration::from_secs(10), wake.changed()).await;
            Ok(StatusCode::OK.into_response())
        }
        Reply::Stop { id } => {
            let run = s.read(org, &id.run).await?;
            let job = run.jobs.get(id.index).ok_or_else(missing)?;
            let seconds = job
                .timing
                .limits()
                .map_err(unavailable)?
                .cancel_grace_seconds
                .map_or(30, |grace| grace.get());
            let clock = format!(
                "{:02}:{:02}:{:02}",
                seconds / 3600 % 24,
                seconds / 60 % 60,
                seconds % 60
            );
            let days = seconds / 86400;
            let timeout = if days == 0 {
                clock
            } else {
                format!("{days}.{clock}")
            };
            Ok(envelope(
                "JobCancellation",
                message::number(&id, true),
                json!({"jobId":message::guid(&id,"job").to_string(),"timeout":timeout}),
            ))
        }
        Reply::Assignment(assignment) => {
            let id = &assignment.id;
            let brokkr_engine::queue::JobPayload::Stored(source) = &assignment.payload;
            s.events.changed(org);
            let (spec, event) = tokio::try_join!(
                s.chunks
                    .json::<brokkr_engine::workflow::JobSpec>(org, &source.spec),
                s.chunks.json::<Value>(org, &source.event),
            )
            .map_err(unavailable)?;
            let ws = if spec.agent.is_some() {
                message::Workspace::default()
            } else {
                crate::workspace::resolve(
                    s,
                    org,
                    &assignment.repo,
                    &assignment.workspace,
                    spec.call_scope.as_ref(),
                )
                .await?
            };
            let plan = message::guid(id, "plan").to_string();
            let access=auth::mint(&s.key,"job",org,assignment.started/1000,assignment.timeout_ms/1000+600,json!({"id":id,"orch_id":plan,"scp":format!("Actions.Results:{}:{}",id.run,message::guid(id,"job"))})).map_err(unavailable)?;
            let mut msg = message::build(
                &assignment,
                &spec,
                &event,
                &format!("{}/", s.org_url(org)),
                &access,
                &ws,
            )
            .map_err(unavailable)?;
            if let Some(admission) = &assignment.admission {
                msg["brokkrAdmission"] = json!(admission);
            }
            msg["resources"]["endpoints"][0]["data"]["ResultsServiceUrl"] =
                json!(s.config.public_url.as_str());
            msg["resources"]["endpoints"][0]["data"]["CacheServerUrl"] =
                json!(s.config.public_url.as_str());
            msg["variables"]["actions_uses_cache_service_v2"] = json!({"value":"true"});
            if s.oidc.is_some() && spec.id_token {
                msg["resources"]["endpoints"][0]["data"]["GenerateIdTokenUrl"] =
                    json!(format!("{}/oidc/token?api-version=2.0", s.config.origin()));
            }
            Ok(envelope(
                "PipelineAgentJobRequest",
                message::number(id, false),
                msg,
            ))
        }
        _ => Err(unavailable("unexpected poll reply")),
    }
}
fn envelope(kind: &str, id: i64, body: Value) -> Response {
    json_response(json!({"messageType":kind,"messageId":id,"body":body.to_string()}))
}

async fn worker(
    s: &Api,
    org: &str,
    method: &Method,
    plan: &str,
    path: &[&str],
    h: &HeaderMap,
    body: &[u8],
) -> Result<Response> {
    let c = claims(s, h, "job", org)?;
    let id: JobId = serde_json::from_value(c["id"].clone()).map_err(|_| unauthorized())?;
    if message::guid(&id, "plan").to_string() != plan {
        return Err(unauthorized());
    }
    let run = s.read(org, &id.run).await?;
    let j = run.jobs.get(id.index).ok_or_else(unauthorized)?;
    if j.lease.is_none() && !(method == Method::POST && path == ["events"]) {
        return Err(unauthorized());
    }
    match (method.as_str(), path) {
        ("POST", ["events"]) => {
            let event = read(body)?;
            if event["name"] == "JobCompleted" {
                let result = conclusion(string(&event, "result")?);
                let outputs = event["outputs"]
                    .as_object()
                    .into_iter()
                    .flatten()
                    .filter_map(|(k, v)| {
                        v.as_str()
                            .or_else(|| v["value"].as_str())
                            .map(|v| (k.clone(), v.into()))
                    })
                    .collect();
                s.send(
                    org,
                    format!("complete/{plan}"),
                    Operation::Finish {
                        job: id,
                        result,
                        outputs,
                    },
                )
                .await?;
                s.signal();
                s.events.changed(org);
            }
            Ok(json_response(json!({})))
        }
        ("PATCH", ["timelines", _, "records"]) => {
            let value = read(body)?;
            let rows = value
                .as_array()
                .or_else(|| value["value"].as_array())
                .ok_or_else(|| bad("missing records"))?;
            s.logs.records(plan, rows).await.map_err(unavailable)?;
            s.events.changed(org);
            Ok(json_response(json!({"count":rows.len(),"value":rows})))
        }
        ("POST", ["logs"]) => {
            let v = read(body)?;
            let id = s
                .logs
                .create(plan, string(&v, "path")?)
                .await
                .map_err(unavailable)?;
            Ok(log_reply(id))
        }
        ("POST", ["logs", n]) => {
            let id = n.parse().map_err(|_| missing())?;
            s.logs
                .append(plan, id, &String::from_utf8_lossy(body))
                .await
                .map_err(unavailable)?;
            s.events.changed(org);
            Ok(log_reply(id))
        }
        ("POST", ["timelines", _, "records", record, "feed"]) => {
            #[derive(serde::Deserialize)]
            #[serde(rename_all = "camelCase")]
            struct Feed {
                step_id: Option<String>,
                start_line: i64,
                value: Vec<String>,
            }
            let feed: Feed =
                serde_json::from_slice(body).map_err(|_| bad("invalid timeline feed"))?;
            s.logs
                .feed(
                    plan,
                    feed.step_id.as_deref().unwrap_or(record),
                    feed.start_line,
                    &feed.value,
                )
                .await
                .map_err(unavailable)?;
            s.events.changed(org);
            Ok(json_response(json!({})))
        }
        ("POST", ["actions", "downloadinfo"]) => download(s, org, &id, &run, read(body)?).await,
        _ => Err(missing()),
    }
}
pub(crate) fn conclusion(result: &str) -> Outcome {
    match result.to_ascii_lowercase().as_str() {
        "succeeded" | "succeededwithissues" => Outcome::Success,
        "skipped" => Outcome::Skipped,
        "canceled" | "cancelled" => Outcome::Cancelled,
        _ => Outcome::Failure,
    }
}
fn log_reply(id: i32) -> Response {
    json_response(json!({"id":id,"path":format!("logs\\{id}"),"location":null}))
}
async fn forge_artifacts(
    s: &Api,
    org: &str,
    job: &JobId,
    run: &brokkr_engine::queue::Run,
) -> Result<bool> {
    let header: brokkr_engine::queue::JobHeader =
        run.jobs[job.index].spec.read().map_err(unavailable)?;
    let event = s
        .chunks
        .json(org, &header.source.event)
        .await
        .map_err(unavailable)?;
    Ok(crate::action_bundles::needs_artifact_compatibility(&event))
}
async fn download(
    s: &Api,
    org: &str,
    job: &JobId,
    state: &brokkr_engine::queue::Run,
    body: Value,
) -> Result<Response> {
    let run = job.run.as_str();

    let mut infos = json!({});
    for action in body["actions"]
        .as_array()
        .ok_or_else(|| bad("actions array required"))?
    {
        let name = string(action, "nameWithOwner")?;
        let rev = string(action, "ref")?;
        let (owner, repo) = brokkr_engine::workflow::repository_parts(name)
            .ok_or_else(|| bad("invalid action repository"))?;
        let reference = format!("{name}@{rev}");
        let mirror = s
            .config
            .organizations
            .get(org)
            .and_then(|o| o.gitea_actions.get(&name.to_ascii_lowercase()));
        let pinned = state.action_revisions.get(&reference);
        let mut bundle = crate::action_bundles::candidate(name, rev);
        if mirror.is_some() {
            bundle = None;
        }
        if bundle.is_some()
            && rev == "v4"
            && pinned.is_none()
            && !forge_artifacts(s, org, job, state).await?
        {
            bundle = None;
        }
        let sha = if let Some(sha) = pinned {
            sha.clone()
        } else if let Some(b) = bundle {
            b.revision().to_owned()
        } else if rev.len() == 40 && rev.bytes().all(|b| b.is_ascii_hexdigit()) {
            rev.to_owned()
        } else {
            let mut url = match mirror {
                Some(origin) => origin.join("api/v1/").map_err(unavailable)?,
                None => url::Url::parse("https://api.github.com").map_err(unavailable)?,
            };
            url.path_segments_mut()
                .map_err(|_| bad("invalid URL"))?
                .pop_if_empty()
                .extend(if mirror.is_some() {
                    vec!["repos", owner, repo, "git", "commits", rev]
                } else {
                    vec!["repos", owner, repo, "commits", rev]
                });
            let v: Value = s
                .http
                .get(url)
                .send()
                .await
                .map_err(unavailable)?
                .error_for_status()
                .map_err(unavailable)?
                .json()
                .await
                .map_err(unavailable)?;
            let sha = string(&v, "sha")?;
            if sha.len() != 40 || !sha.bytes().all(|b| b.is_ascii_hexdigit()) {
                return Err(unavailable("forge returned an invalid commit SHA"));
            }
            sha.to_owned()
        };
        let op = Operation::PinAction {
            run: run.into(),
            reference: reference.clone(),
            sha: sha.clone(),
        };
        let Reply::Revision(sha) = s
            .send(org, format!("pin/{run}/{reference}/{sha}"), op)
            .await?
        else {
            return Err(unavailable("unexpected action revision"));
        };
        if sha.len() == 64 {
            let b = bundle
                .filter(|b| b.revision() == sha)
                .ok_or_else(|| unavailable("pinned action archive unavailable"))?;
            infos[reference] = b.info(s.config.origin(), name, rev);
            continue;
        }
        let (tar, zip) = match mirror {
            Some(origin) => {
                let archive = format!("{origin}api/v1/repos/{name}/archive/{sha}");
                (format!("{archive}.tar.gz"), format!("{archive}.zip"))
            }
            None => (
                format!("https://codeload.github.com/{name}/tar.gz/{sha}"),
                format!("https://codeload.github.com/{name}/zip/{sha}"),
            ),
        };
        infos[reference] = json!({"nameWithOwner":name,"resolvedNameWithOwner":name,"ref":rev,"resolvedSha":sha,"tarballUrl":tar,"zipballUrl":zip});
    }
    Ok(json_response(json!({"actions":infos})))
}
