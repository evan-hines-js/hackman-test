//! The terminal fact fold leaves a signing request. Publishing its DSSE
//! document clears that request in the same Brando round as recording it.
use crate::api::{Api, App, Result, missing, unavailable};
use axum::{
    Json, Router,
    extract::{Path, State},
    http::HeaderMap,
    routing::get,
};
use brando::host::shutdown::Shutdown;
use brokkr_engine::queue::{Operation, Selection, View};
use serde_json::{Value, json};
use std::{sync::Arc, time::Duration};

pub fn router() -> Router<App> {
    Router::new().route("/api/orgs/{org}/runs/{run}/provenance", get(show))
}
fn date(value: &Value) -> Option<String> {
    chrono::DateTime::from_timestamp_millis(value.as_i64()?).map(|d| d.to_rfc3339())
}
fn statement(s: &Api, e: &Value) -> Value {
    json!({"_type":"https://in-toto.io/Statement/v1","subject":e["subjects"],"predicateType":"https://slsa.dev/provenance/v1",
        "predicate":{"buildDefinition":{"buildType":"https://brokkr.dev/buildtypes/workflow/v1",
            "externalParameters":{"workflow":{"repository":e["repository"],"ref":e["reference"],"path":e["path"]}},
            "internalParameters":{},"resolvedDependencies":e["materials"]},
            "runDetails":{"builder":{"id":format!("{}/brokkr",s.config.origin())},
                "metadata":{"invocationId":e["run"],"startedOn":date(&e["started"]),"finishedOn":date(&e["finished"]),"outcome":e["outcome"]}}}})
}
async fn materialize(s: &Api, org: &str, run: &str) -> Result<Option<Value>> {
    let View::Evidence { pending, signed } = s.query(org, Selection::Evidence(run.into())).await?
    else {
        return Err(unavailable("unexpected evidence view"));
    };
    if let Some(doc) = signed {
        return Ok(Some(doc.tree().map_err(unavailable)?));
    }
    let Some(pending) = pending else {
        return Ok(None);
    };
    let signer = s
        .oidc
        .as_ref()
        .ok_or_else(|| unavailable("build signing key unavailable"))?;
    let e = pending.tree().map_err(unavailable)?;
    let statement = statement(s, &e);
    let envelope = signer.dsse(&statement).map_err(unavailable)?;
    let doc = json!({"subjects":e["subjects"],"statement":statement,"envelope":envelope});
    let request = format!(
        "attest/{run}/{}",
        brando_crypto::sha256_hex(&serde_json::to_vec(&doc).map_err(unavailable)?)
    );
    s.send(
        org,
        request,
        Operation::RecordProvenance {
            run: run.into(),
            document: brando_core::json::Json::from(&doc),
        },
    )
    .await?;
    // Multiple signers may race during a key rotation. Return the winner.
    let View::Evidence {
        signed: Some(doc), ..
    } = s.query(org, Selection::Evidence(run.into())).await?
    else {
        return Err(unavailable("missing signed evidence"));
    };
    Ok(Some(doc.tree().map_err(unavailable)?))
}
async fn show(
    State(s): State<App>,
    Path((org, run)): Path<(String, String)>,
    headers: HeaderMap,
) -> Result<Json<Value>> {
    s.authorize(&org, &headers, crate::access::Action::View, false)
        .await?;
    Ok(Json(
        materialize(&s, &org, &run).await?.ok_or_else(missing)?,
    ))
}
async fn reconcile(s: &Api) {
    let mut orgs = std::collections::BTreeSet::from_iter(s.config.organizations.keys().cloned());
    if let Ok(brokkr_engine::accounts::Found::Namespaces(names)) =
        crate::access::lookup(s, brokkr_engine::accounts::Lookup::Namespaces).await
    {
        orgs.extend(names);
    }
    for org in &orgs {
        let Ok(View::Unsigned(pending)) = s.query(org, Selection::Unsigned).await else {
            continue;
        };
        for run in pending {
            if let Err(err) = materialize(s, org, &run).await {
                tracing::warn!(status=%err.0,org,run,"build evidence still pending");
            }
        }
    }
}
pub fn start(s: &App, stop: Shutdown) {
    if s.oidc.is_none() {
        return;
    }
    let mut wake = s.wake.subscribe();
    let weak = Arc::downgrade(s);
    tokio::spawn(async move {
        loop {
            let Some(app) = weak.upgrade() else { return };
            tokio::select! {()=stop.requested()=>return,()=reconcile(&app)=>{}}
            drop(app);
            tokio::select! {
                ()=stop.requested()=>return,
                changed=wake.changed()=>if changed.is_err(){return},
                ()=tokio::time::sleep(Duration::from_secs(30))=>{},
            }
        }
    });
}
