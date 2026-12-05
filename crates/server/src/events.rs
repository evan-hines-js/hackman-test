//! Refresh notices carry a tenant slug internally. Each browser sees only
//! empty refresh events and reads its actual data through the authorized API.
use crate::{
    access::Action,
    api::{App, Result},
};
use axum::{
    Router,
    extract::{Path, State},
    http::HeaderMap,
    response::sse::{Event, KeepAlive, Sse},
    routing::get,
};
use brando::host::shutdown::Shutdown;
use futures_util::{Stream, stream};
use sqlx::{PgPool, postgres::PgListener};
use std::{collections::BTreeSet, convert::Infallible, time::Duration};
use tokio::sync::{broadcast, mpsc};

const CHANNEL: &str = "brokkr_ui_changes";
pub struct Events {
    local: broadcast::Sender<String>,
    publish: Option<mpsc::Sender<String>>,
}
impl Events {
    pub async fn open(db: Option<&PgPool>, stop: Shutdown) -> anyhow::Result<Self> {
        let (local, _) = broadcast::channel(256);
        let Some(db) = db else {
            return Ok(Self {
                local,
                publish: None,
            });
        };
        let mut listener = PgListener::connect_with(db).await?;
        listener.listen(CHANNEL).await?;
        let (publish, mut outgoing) = mpsc::channel::<String>(256);
        let peers = local.clone();
        let db = db.clone();
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    ()=stop.requested()=>return,
                    msg=listener.recv()=>match msg {
                        Ok(n)=>{let _=peers.send(n.payload().to_owned());}
                        Err(e)=>{tracing::warn!(error=%e,"UI notification listener unavailable");
                            tokio::time::sleep(Duration::from_secs(1)).await;}
                    },
                    msg=outgoing.recv()=>{
                        let Some(org)=msg else{return};
                        let mut orgs=BTreeSet::from([org]);
                        for _ in 0..255 {
                            let Ok(org)=outgoing.try_recv() else {break};
                            orgs.insert(org);
                        }
                        let orgs=orgs.into_iter().collect::<Vec<_>>();
                        if let Err(e)=sqlx::query("SELECT pg_notify($1,slug) FROM unnest($2::text[]) AS t(slug)")
                            .bind(CHANNEL).bind(orgs).execute(&db).await {
                            tracing::warn!(error=%e,"peer UI refresh deferred");
                        }
                    }
                }
            }
        });
        Ok(Self {
            local,
            publish: Some(publish),
        })
    }
    pub fn changed(&self, org: &str) {
        let _ = self.local.send(org.into());
        if let Some(p) = &self.publish {
            let _ = p.try_send(org.into());
        }
    }
}
pub fn router() -> Router<App> {
    Router::new().route("/api/orgs/{org}/events", get(subscribe))
}
async fn subscribe(
    State(s): State<App>,
    Path(org): Path<String>,
    headers: HeaderMap,
) -> Result<Sse<impl Stream<Item = std::result::Result<Event, Infallible>>>> {
    let rx = s.events.local.subscribe();
    s.authorize(&org, &headers, Action::View, false).await?;
    let interval = tokio::time::interval(Duration::from_secs(30));
    let updates = stream::unfold(
        (s, org, headers, rx, interval),
        |(s, org, h, mut rx, mut interval)| async move {
            // A periodic reconciliation includes timer-driven transitions and
            // catches notices missed during an API or PostgreSQL reconnect.
            loop {
                tokio::select! {
                    _=interval.tick()=>break,
                    notice=rx.recv()=>match notice {
                        Ok(tenant) if tenant==org=>break,
                        Err(broadcast::error::RecvError::Closed)=>return None,
                        _=>{}
                    }
                }
            }
            s.authorize(&org, &h, Action::View, false).await.ok()?;
            Some((
                Ok(Event::default().data("refresh")),
                (s, org, h, rx, interval),
            ))
        },
    );
    Ok(Sse::new(updates).keep_alive(KeepAlive::default()))
}
