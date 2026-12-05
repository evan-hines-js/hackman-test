#[cfg(test)]
mod action_lookup_test;
mod client;
mod guest;
mod openshell;
mod progress;
mod search_result;
use anyhow::{Context, Result, ensure};
use client::{Listener, string};
use guest::Guest;
use progress::{Feed, JobLog};
use reqwest::Method;
use serde_json::{Value, json};
use std::{env, time::Duration};

fn transient(e: &anyhow::Error) -> bool {
    e.downcast_ref::<reqwest::Error>().is_some_and(|r| {
        r.status()
            .is_none_or(|s| s.is_server_error() || s.as_u16() == 429)
    })
}

async fn monitor(listener: &mut Listener, job: &Value) -> Result<()> {
    loop {
        let stop = match listener.call(Method::GET, "messages?status=Busy").await {
            Ok(response) => response,
            Err(e) if transient(&e) => {
                tokio::time::sleep(Duration::from_secs(1)).await;
                continue;
            }
            Err(e) => return Err(e),
        };
        if let Some(stop) = stop {
            ensure!(
                stop["messageType"] == "JobCancellation",
                "unexpected busy delivery"
            );
            let body: Value = serde_json::from_str(string(&stop, "body")?)?;
            ensure!(body["jobId"] == job["jobId"], "invalid cancellation");
            let id = stop["messageId"]
                .as_i64()
                .context("missing cancellation id")?;
            listener
                .call(Method::DELETE, &format!("messages/{id}"))
                .await?;
            return Ok(());
        }
        if let Err(e) = listener
            .call(Method::PATCH, &format!("jobrequests/{}", job["requestId"]))
            .await
            && !transient(&e)
        {
            return Err(e);
        }
    }
}

fn plan_endpoint<'a>(listener: &Listener, job: &'a Value) -> Result<(url::Url, &'a str)> {
    let plan = &job["plan"];
    let url = listener.base.join(&format!(
        "_apis/distributedtask/{}/{}/plans/{}/",
        string(plan, "scopeIdentifier")?,
        string(plan, "planType")?,
        string(plan, "planId")?
    ))?;
    Ok((
        url,
        string(
            &job["resources"]["endpoints"][0]["authorization"]["parameters"],
            "AccessToken",
        )?,
    ))
}

async fn resolve_actions(
    http: &reqwest::Client,
    base: url::Url,
    token: &str,
    job: &Value,
) -> Result<Value> {
    let mut actions = Vec::new();
    for step in job["steps"].as_array().context("steps")? {
        let r = &step["reference"];
        if r["repositoryType"] == "GitHub" {
            actions.push(json!({"nameWithOwner":r["name"],"ref":r["ref"]}));
        }
    }
    if actions.is_empty() {
        return Ok(json!({}));
    }
    let url = base.join("actions/downloadinfo")?;
    let body = json!({"actions": actions});
    resolve_action_info(http, url, token, &body).await
}

async fn resolve_action_info(
    http: &reqwest::Client,
    url: url::Url,
    token: &str,
    body: &Value,
) -> Result<Value> {
    let mut retries = 0;
    loop {
        let response = http
            .post(url.clone())
            .bearer_auth(token)
            .json(body)
            .send()
            .await;
        match response.and_then(reqwest::Response::error_for_status) {
            Ok(response) => {
                let reply: Value = response.json().await?;
                return Ok(reply["actions"].clone());
            }
            Err(error) => {
                let error = anyhow::Error::from(error);
                if retries >= 3 || !transient(&error) {
                    return Err(error);
                }
                retries += 1;
                tokio::time::sleep(Duration::from_secs(retries)).await;
            }
        }
    }
}

async fn report(listener: &Listener, job: &Value, result: &Value) -> Result<()> {
    let (url, bearer) = plan_endpoint(listener, job)?;
    let timeline = format!("timelines/{}/records", string(&job["timeline"], "id")?);
    let mut rows = vec![
        json!({"id":job["jobId"],"workerName":listener.client_id(),"issues":result["issues"]}),
    ];
    let expected = job["steps"].as_array().context("steps")?;
    if let Some(records) = result["records"].as_array() {
        ensure!(
            records.len() == expected.len(),
            "guest returned incomplete step records"
        );
        for (record, step) in records.iter().zip(expected) {
            ensure!(record["id"] == step["id"], "guest step identity mismatch");
            let step_id = string(step, "id")?;
            let log = string(record, "log")?;
            if !log.is_empty() {
                listener
                    .http
                    .post(url.join(&format!("{timeline}/{step_id}/feed"))?)
                    .bearer_auth(bearer)
                    .json(&json!({"startLine":1,"value":log.lines().collect::<Vec<_>>()}))
                    .send()
                    .await?
                    .error_for_status()?;
            }
            rows.push(json!({"id":step_id,"state":"completed","result":record["result"]}));
        }
    }
    listener
        .http
        .patch(url.join(&timeline)?)
        .bearer_auth(bearer)
        .json(&rows)
        .send()
        .await?
        .error_for_status()?;
    listener
        .http
        .post(url.join("events")?)
        .bearer_auth(bearer)
        .json(&json!({"name":"JobCompleted","result":result["result"],"outputs":result["outputs"]}))
        .send()
        .await?
        .error_for_status()?;
    Ok(())
}
enum Executor {
    Guest(Guest),
    OpenShell(openshell::OpenShell),
}
impl Executor {
    async fn run(&self, job: &Value, actions: Value, log: &JobLog) -> Result<Value> {
        match self {
            Self::Guest(guest) => {
                ensure!(
                    job.get("brokkrAdmission").is_none() && job.get("agentInvocation").is_none(),
                    "governed assignment requires OpenShell"
                );
                guest.run(job, actions).await
            }
            Self::OpenShell(shell) => {
                let admission = serde_json::from_value(
                    job.get("brokkrAdmission")
                        .context("missing broker admission")?
                        .clone(),
                )?;
                let workload = match job.get("agentInvocation") {
                    None => openshell::Workload::Workflow(guest::assignment(job, actions)?),
                    Some(invocation) => match serde_json::from_value(invocation.clone())? {
                        brokkr_agent::AgentInvocation::Ready(input) => {
                            openshell::Workload::Agent(input)
                        }
                        brokkr_agent::AgentInvocation::MissingContext => {
                            return Err(openshell::StageError(
                                "The required upstream output is missing. Check the predecessor job and its output name before retrying.",
                            )
                            .into());
                        }
                    },
                };
                shell.run(job, workload, &admission, log).await
            }
        }
    }
}

async fn work(listener: &mut Listener, guest: &Executor, msg: Value) -> Result<()> {
    let id = msg["messageId"].as_i64().context("message id")?;
    // A cancellation may arrive just after the broker fenced the active lease.
    if msg["messageType"] == "JobCancellation" {
        listener
            .call(Method::DELETE, &format!("messages/{id}"))
            .await?;
        return Ok(());
    }
    ensure!(
        msg["messageType"] == "PipelineAgentJobRequest",
        "unexpected assignment"
    );
    let job: Value = serde_json::from_str(string(&msg, "body")?)?;
    listener
        .call(Method::DELETE, &format!("messages/{id}"))
        .await?;
    let http = listener.http.clone();
    let (plan, token) = plan_endpoint(listener, &job)?;
    let feed = format!(
        "timelines/{}/records/{}/feed",
        string(&job["timeline"], "id")?,
        string(&job, "jobId")?
    );
    let (log, mut progress) = Feed::open(http.clone(), plan.join(&feed)?, token);
    log.write("Runner accepted the job.");
    let execution = async {
        let actions =
            resolve_actions(&http, plan, token, &job)
                .await
                .context(openshell::StageError(
                    "The worker could not resolve the workflow actions. Check the action references and the worker’s access to their repositories.",
                ))?;
        guest.run(&job, actions, &log).await
    };
    let outcome = {
        let supervised = async {
            tokio::select! {
                result=execution=>result,
                stop=monitor(listener,&job)=>{stop?;Ok(json!({"result":"Canceled"}))}
            }
        };
        tokio::pin!(supervised);
        tokio::select! {
            result = &mut supervised => result,
            () = progress.follow() => supervised.await,
        }
    };
    let result = match outcome {
        Ok(result) => result,
        Err(error) => {
            let reference = format!("HM-{}", string(&job, "jobId")?);
            eprintln!("job execution failed [{reference}]: {error:#}");
            let message = error
                .downcast_ref::<openshell::StageError>()
                .map(|e| e.0)
                .unwrap_or("The worker stopped before returning a result. Give platform ops the reference below to find the underlying error in the worker log.");
            let message = format!("{message} Ops reference: {reference}");
            json!({"result":"Failed","issues":[{"type":"error","message":message}]})
        }
    };
    // All callbacks are idempotent at the plan and step IDs, including timeline feeds.
    for attempt in 1..=12 {
        let delivery = async {
            progress.flush().await?;
            report(listener, &job, &result).await
        };
        match delivery.await {
            Ok(()) => return Ok(()),
            Err(e) if attempt == 12 || !transient(&e) => return Err(e),
            Err(_) => tokio::time::sleep(Duration::from_secs(attempt.min(5))).await,
        }
    }
    Ok(())
}
#[tokio::main]
async fn main() -> Result<()> {
    let mut listener = if let Ok(file) = env::var("BROKKR_RUNNER_IDENTITY") {
        Listener::restore(serde_json::from_reader(std::fs::File::open(file)?)?)?
    } else {
        let mut grant = String::new();
        std::io::stdin().read_line(&mut grant)?;
        Listener::enroll(
            &env::var("BROKKR_URL")?,
            &env::var("BROKKR_ORG")?,
            grant.trim(),
        )
        .await?
    };
    if env::args().nth(1).as_deref() == Some("enroll") {
        println!("{}", listener.identity()?);
        return Ok(());
    }
    let backend: brokkr_agent::Backend = serde_json::from_value(
        listener
            .call(Method::GET, "backend")
            .await?
            .context("missing registered runner backend")?,
    )?;
    let guest = match backend {
        brokkr_agent::Backend::OpenShell => {
            let image = env::var("BROKKR_OPENSHELL_IMAGE")
                .context("OpenShell image is required for this runner identity")?;
            ensure!(
                image == "/usr/local/share/brokkr/agent-rootfs.tar.gz"
                    || image.rsplit_once("@sha256:").is_some_and(
                        |(_, d)| d.len() == 64 && d.bytes().all(|b| b.is_ascii_hexdigit())
                    ),
                "provide the packaged rootfs or pin the sandbox image by digest"
            );
            Executor::OpenShell(openshell::OpenShell { image })
        }
        brokkr_agent::Backend::Stock => anyhow::bail!("identity is registered for a stock runner"),
        brokkr_agent::Backend::Libkrun => Executor::Guest(Guest {
            launcher: env::var("BROKKR_VM")
                .unwrap_or_else(|_| "brokkr-vm".into())
                .into(),
            image: std::fs::canonicalize(env::var("BROKKR_GUEST_IMAGE")?)?,
            network: env::var("BROKKR_GUEST_NETWORK").is_ok_and(|s| s == "inet"),
            resolver: std::fs::read_to_string("/etc/resolv.conf").unwrap_or_default(),
            git_mirror: env::var("BROKKR_GUEST_GIT_MIRROR")
                .ok()
                .map(|s| serde_json::from_str(&s))
                .transpose()?,
        }),
    };
    let poll = if backend == brokkr_agent::Backend::OpenShell {
        "messages?openshell=true"
    } else {
        "messages"
    };
    // Let an in-flight pickup and its job finish before closing the listener.
    let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
    let shutdown = tokio::spawn(async move { term.recv().await });
    println!("Listening for Jobs");
    while !shutdown.is_finished() {
        match listener.call(Method::GET, poll).await {
            Ok(Some(msg)) => match work(&mut listener, &guest, msg).await {
                // Completion or renewal can race cancellation or reassignment. The broker
                // fenced this job, so the listener can safely accept the next assignment.
                Err(e)
                    if e.downcast_ref::<reqwest::Error>()
                        .and_then(reqwest::Error::status)
                        == Some(reqwest::StatusCode::CONFLICT) =>
                {
                    eprintln!("job lease closed by broker")
                }
                result => result?,
            },
            Ok(None) => {}
            Err(e)
                if backend == brokkr_agent::Backend::OpenShell
                    && e.downcast_ref::<reqwest::Error>()
                        .and_then(reqwest::Error::status)
                        == Some(reqwest::StatusCode::FORBIDDEN) =>
            {
                eprintln!("Broker denied sandbox admission; waiting for policy update");
                tokio::time::sleep(Duration::from_secs(5)).await;
            }
            Err(e) if transient(&e) => tokio::time::sleep(Duration::from_secs(1)).await,
            Err(e) => return Err(e),
        }
    }
    Ok(())
}
