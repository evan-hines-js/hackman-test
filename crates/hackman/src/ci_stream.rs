//! Replay durable step output and follow new records using the same cursor.
use crate::{App, Error, execution_view};
use axum::{
    extract::{Path, State},
    http::{HeaderMap, header},
    response::{
        IntoResponse, Response, Sse,
        sse::{Event, KeepAlive},
    },
};
use futures_util::{StreamExt, stream};
use std::{
    collections::VecDeque,
    io,
    time::{Duration, Instant},
};
use uuid::Uuid;

struct Reader {
    app: App,
    run: Uuid,
    cursor: i64,
    pending: VecDeque<(i64, String)>,
    next_check: Instant,
    ended: bool,
}
impl Reader {
    async fn next(mut self) -> anyhow::Result<Option<(Event, Self)>> {
        if self.ended {
            return Ok(None);
        }
        loop {
            if let Some((id, body)) = self.pending.pop_front() {
                self.cursor = id;
                return Ok(Some((Event::default().id(id.to_string()).data(body), self)));
            }
            // A stream can be the sole observer; finalize the run even without any UI polling.
            if Instant::now() >= self.next_check && !self.app.audit.archived(self.run)? {
                execution_view(&self.app, self.run).await?;
                self.next_check = Instant::now() + Duration::from_secs(3);
            }
            // Check completion before the cursor query to include a racing final record.
            let finished = self.app.audit.archived(self.run)?;
            self.pending
                .extend(self.app.audit.step_events(self.run, self.cursor)?);
            if !self.pending.is_empty() {
                continue;
            }
            if finished {
                self.ended = true;
                return Ok(Some((Event::default().event("complete").data(""), self)));
            }
            tokio::time::sleep(Duration::from_millis(350)).await;
        }
    }
}
pub async fn events(
    State(app): State<App>,
    Path(run): Path<Uuid>,
    headers: HeaderMap,
) -> Result<Response, Error> {
    if !app.audit.archived(run)? {
        app.store.run(run)?;
    }
    let cursor = headers
        .get("last-event-id")
        .and_then(|h| h.to_str().ok())
        .and_then(|s| s.parse::<i64>().ok())
        .unwrap_or(0);
    let reader = Reader {
        app,
        run,
        cursor,
        pending: VecDeque::new(),
        next_check: Instant::now(),
        ended: false,
    };
    let output = stream::try_unfold(reader, Reader::next).map(|res| res.map_err(io::Error::other));
    Ok((
        [
            (header::CACHE_CONTROL, "no-store"),
            (header::HeaderName::from_static("x-accel-buffering"), "no"),
        ],
        Sse::new(output).keep_alive(KeepAlive::default()),
    )
        .into_response())
}
