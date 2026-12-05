mod client;
mod guest;
use anyhow::{Context, Result, ensure};
use client::{Listener, string};
use guest::Guest;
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

async fn resolve_actions(listener: &Listener, job: &Value) -> Result<Value> {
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
    let (base, token) = plan_endpoint(listener, job)?;
    let reply: Value = listener
        .http
        .post(base.join("actions/downloadinfo")?)
        .bearer_auth(token)
        .json(&json!({"actions":actions}))
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    Ok(reply["actions"].clone())
}

async fn report(listener: &Listener, job: &Value, result: &Value) -> Result<()> {
    let (url, bearer) = plan_endpoint(listener, job)?;
    let timeline = format!("timelines/{}/records", string(&job["timeline"], "id")?);
    let mut rows = vec![json!({"id":job["jobId"],"workerName":"brokkr-libkrun"})];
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
async fn work(listener: &mut Listener, guest: &Guest, msg: Value) -> Result<()> {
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
    let actions = match resolve_actions(listener, &job).await {
        Ok(actions) => actions,
        Err(e) => {
            eprintln!("Action resolution failed: {e}");
            return report(listener, &job, &json!({"result":"Failed"})).await;
        }
    };
    let result = tokio::select! {
        result=guest.run(&job,actions)=> match result {
            Ok(result)=>result,
            Err(e)=>{eprintln!("libkrun execution failed: {e}");json!({"result":"Failed"})}
        },
        stop=monitor(listener,&job)=>{stop?;json!({"result":"Canceled"})}
    };
    // All callbacks are idempotent at the plan and step IDs, including timeline feeds.
    for attempt in 1..=12 {
        match report(listener, &job, &result).await {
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
    let guest = Guest {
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
    };
    println!("Listening for Jobs");
    loop {
        match listener.call(Method::GET, "messages").await {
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
            Err(e) if transient(&e) => tokio::time::sleep(Duration::from_secs(1)).await,
            Err(e) => return Err(e),
        }
    }
}
