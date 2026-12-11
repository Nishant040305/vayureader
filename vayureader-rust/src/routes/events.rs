use crate::{error::ApiError, services::auth, state::AppState};
use axum::{
    Router,
    extract::{OriginalUri, State},
    http::{HeaderMap, Method},
    response::sse::{Event, Sse},
    routing::get,
};
use futures_util::Stream;
use std::{convert::Infallible, time::Duration};
use tokio::sync::broadcast;

pub fn router() -> Router<AppState> {
    Router::new().route("/", get(events))
}

async fn events(
    State(state): State<AppState>,
    headers: HeaderMap,
    method: Method,
    OriginalUri(uri): OriginalUri,
) -> Result<Sse<impl Stream<Item = Result<Event, Infallible>>>, ApiError> {
    let _principal = auth::require_unified(&state, &headers, &method, &uri).await?;
    let receiver = state.0.events.subscribe();
    let stream = async_stream::stream! {
        yield Ok(Event::default().event("connected").data(r#"{"message":"Connected to event stream"}"#));
        let mut receiver=receiver;
        let mut heartbeat=tokio::time::interval(Duration::from_secs(30));
        loop { tokio::select! {
            item=receiver.recv()=>match item {
                Ok(event)=>yield Ok(Event::default().event(event.name).data(event.data.to_string())),
                Err(broadcast::error::RecvError::Lagged(skipped))=>yield Ok(Event::default().comment(format!("skipped {skipped} events"))),
                Err(broadcast::error::RecvError::Closed)=>break,
            },
            _=heartbeat.tick()=>yield Ok(Event::default().comment("heartbeat")),
        }}
    };
    Ok(Sse::new(stream).keep_alive(
        axum::response::sse::KeepAlive::new()
            .interval(Duration::from_secs(30))
            .text("heartbeat"),
    ))
}
