//! La pantalla de registros: los últimos sucesos y los que van llegando. Espejo de `routes/logs.routes.ts`.

use crate::auth::guard::Session;
use crate::auth::jwt::{Scope, Subject};
use crate::contracts::permissions::{permission_matches, permissions_for_role};
use crate::db::{tokens, users};
use crate::http::{error::ApiError, query::Query, Json};
use crate::logstore::Entry;
use crate::services::App;
use axum::extract::State;
use axum::http::{header, HeaderValue};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::Router;
use futures_util::{stream, Stream, StreamExt};
use serde_json::{json, Value};
use std::convert::Infallible;
use std::time::Duration;
use tokio::sync::broadcast::error::RecvError;

/// Cada cuánto se vuelve a mirar si quien está mirando todavía puede.
const RECHECK: Duration = Duration::from_secs(30);

pub fn routes() -> Router<App> {
    Router::new()
        .route("/api/logs", get(recent))
        .route("/api/logs/stream-ticket", post(ticket))
        .route("/api/logs/stream", get(live))
}

async fn recent(
    State(app): State<App>,
    session: Session,
    query: Query,
) -> Result<Json<Value>, ApiError> {
    session.require("logs.read")?;
    let limit = query.number("limit", 200, 1, 500) as usize;
    Ok(Json(json!({ "logs": app.logs.recent(limit) })))
}

/// Un pase de un minuto para abrir los sucesos en vivo. El navegador no puede mandar encabezados ahí, y el
/// token de sesión no puede ir en la dirección, que queda en logs e historiales.
async fn ticket(State(app): State<App>, session: Session) -> Result<Json<Value>, ApiError> {
    session.require("logs.read")?;
    let subject = Subject {
        user_id: &session.user.id,
        email: &session.user.email,
        role: &session.user.role,
    };
    let scope = Some(Scope::LogStream);
    let (ticket, _) = app.jwt.sign(subject, scope, time::Duration::MINUTE)?;
    Ok(Json(json!({ "ticket": ticket })))
}

/// El pase abre una sola conexión: quien lo copie llega tarde.
async fn viewer(app: &App, ticket: &str) -> anyhow::Result<Option<String>> {
    let Ok(claims) = app.jwt.verify(ticket) else {
        return Ok(None);
    };
    if claims.scope() != Some(Scope::LogStream.name())
        || !tokens::consume(&app.db, &claims.jti).await
    {
        return Ok(None);
    }
    let allowed = can_read(app, &claims.sub).await?;
    Ok(allowed.then_some(claims.sub))
}

async fn can_read(app: &App, user_id: &str) -> anyhow::Result<bool> {
    let user = users::by_id(&app.db, user_id).await?;
    Ok(user.is_some_and(|u| {
        !u.disabled && permission_matches(permissions_for_role(&u.role), "logs.read")
    }))
}

/// Termina cuando se apaga el gateway, o cuando a quien mira le quitan el permiso.
async fn until_over(app: App, user_id: String) {
    let revoked = async {
        while matches!(can_read(&app, &user_id).await, Ok(true)) {
            tokio::time::sleep(RECHECK).await;
        }
    };
    tokio::select! {
        () = app.stopping.cancelled() => {}
        () = revoked => {}
    }
}

async fn live(State(app): State<App>, query: Query) -> Result<Response, ApiError> {
    let ticket = query.text("ticket").unwrap_or_default();
    let viewer = viewer(&app, ticket)
        .await?
        .ok_or_else(|| ApiError::unauthorized("unauthenticated", "Authentication required."))?;
    let keep_alive = KeepAlive::new()
        .interval(RECHECK)
        .event(Event::default().event("keepalive").data("{}"));
    let mut res = Sse::new(entries(&app, viewer))
        .keep_alive(keep_alive)
        .into_response();
    let headers = res.headers_mut();
    let no_cache = HeaderValue::from_static("no-cache, no-transform");
    headers.insert(header::CACHE_CONTROL, no_cache);
    headers.insert("x-accel-buffering", HeaderValue::from_static("no"));
    Ok(res)
}

fn entries(app: &App, viewer: String) -> impl Stream<Item = Result<Event, Infallible>> {
    let (past, live) = app.logs.follow(100);
    let live = stream::unfold(live, |mut live| async move {
        loop {
            match live.recv().await {
                Ok(entry) => return Some((entry, live)),
                // Un navegador muy lento pierde los más viejos y sigue con los nuevos.
                Err(RecvError::Lagged(_)) => {}
                Err(RecvError::Closed) => return None,
            }
        }
    });
    let event = |entry: Entry| Ok(Event::default().data(json!(entry).to_string()));
    stream::iter(past)
        .chain(live)
        .map(event)
        .take_until(until_over(app.clone(), viewer))
}
