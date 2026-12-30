//! Los avisos en vivo del panel. Espejo de `routes/events.routes.ts`.

use crate::auth::guard::Session;
use crate::events::Change;
use crate::http::{error::ApiError, sse};
use crate::services::App;
use axum::extract::State;
use axum::response::sse::Event;
use axum::response::Response;
use axum::routing::get;
use axum::Router;
use futures_util::{stream, StreamExt};
use std::time::Duration;
use tokio::sync::broadcast::error::RecvError;

/// Cada cuánto se vuelve a mirar si la sesión sigue abierta.
const RECHECK: Duration = Duration::from_secs(30);

pub fn routes() -> Router<App> {
    Router::new().route("/api/events", get(follow))
}

async fn follow(State(app): State<App>, session: Session) -> Result<Response, ApiError> {
    let hello = [
        Event::default().retry(Duration::from_secs(3)),
        Event::default().comment("connected"),
    ];
    let changes = stream::unfold(app.events.follow(), |mut live| async move {
        let changes = match live.recv().await {
            Ok(change) => vec![change],
            // Se perdió alguno, no se sabe cuál.
            Err(RecvError::Lagged(_)) => vec![Change::Registry, Change::Approvals],
            Err(RecvError::Closed) => return None,
        };
        Some((stream::iter(changes), live))
    });
    let changes = changes
        .flatten()
        .map(|change| Event::default().event(change.name()).data("{}"));
    let over = async move {
        let closed = async {
            while session.is_open(&app).await {
                tokio::time::sleep(RECHECK).await;
            }
        };
        tokio::select! {
            () = app.stopping.cancelled() => {}
            () = closed => {}
        }
    };
    Ok(sse::stream(
        stream::iter(hello).chain(changes).take_until(over),
        None,
    ))
}
