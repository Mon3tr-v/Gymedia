use std::convert::Infallible;
use std::time::Duration;

use axum::extract::State;
use axum::response::sse::{Event, KeepAlive, Sse};
use chrono::Utc;
use futures::stream::Stream;
use serde_json::json;
use tokio_stream::wrappers::errors::BroadcastStreamRecvError;
use tokio_stream::wrappers::BroadcastStream;
use tokio_stream::StreamExt;

use crate::state::AppState;

/// Server-Sent Events stream. Authenticated via `?token=<JWT>` (checked by require_auth middleware).
/// If the in-process broadcast receiver lags behind, emit a synthetic `resync` event so clients
/// reload state instead of silently missing events.
pub async fn sse(
    State(state): State<AppState>,
) -> Sse<impl Stream<Item = Result<Event, Infallible>>> {
    let rx = state.bus.subscribe();
    let stream = BroadcastStream::new(rx).map(|res| {
        let event = match res {
            Ok(msg) => Event::default().data(msg),
            Err(BroadcastStreamRecvError::Lagged(skipped)) => {
                let payload = json!({
                    "type": "resync",
                    "payload": { "skipped": skipped },
                    "ts": Utc::now().timestamp_millis(),
                });
                Event::default().data(payload.to_string())
            }
        };
        Ok::<Event, Infallible>(event)
    });
    Sse::new(stream).keep_alive(
        KeepAlive::new()
            .interval(Duration::from_secs(15))
            .text("keepalive"),
    )
}
