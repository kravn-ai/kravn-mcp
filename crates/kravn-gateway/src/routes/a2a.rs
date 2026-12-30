//! Donde otros agentes le hacen encargos a Kravn, y lo que de eso ve el panel. Espejo de `routes/a2a.routes.ts`.

use crate::a2a::{self, Caller, Failure, Viewer, INVALID_REQUEST};
use crate::auth::guard::{bearer, token_user, Session};
use crate::auth::oauth::{scope_challenge, sign_in_challenge};
use crate::contracts::permissions::permission_matches;
use crate::db::a2a as store;
use crate::http::client::client_ip;
use crate::http::{base_url::BaseUrl, body::Payload, error::ApiError, query::Query, sse, Json};
use crate::otel;
use crate::services::App;
use axum::extract::State;
use axum::http::{header, Extensions, HeaderMap, HeaderValue};
use axum::response::sse::Event;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::Router;
use futures_util::{stream, StreamExt};
use serde_json::{json, Value};
use tokio::sync::mpsc::unbounded_channel;

pub fn routes() -> Router<App> {
    Router::new()
        .route("/.well-known/agent-card.json", get(card))
        .route("/a2a", post(call))
        .route("/api/a2a/card", get(preview))
        .route("/api/a2a/tasks", get(tasks))
}

fn off() -> ApiError {
    ApiError::not_found("A2A is not enabled on this instance.")
}

async fn card(State(app): State<App>, base: BaseUrl) -> Result<Response, ApiError> {
    if !a2a::is_enabled(&app) {
        return Err(off());
    }
    let card = a2a::card(&app, &base.0, Viewer::Anyone).await?;
    let no_store = [(header::CACHE_CONTROL, "no-store")];
    Ok((no_store, Json(card)).into_response())
}

fn refuse(error: ApiError, challenge: HeaderValue) -> Response {
    let challenge = [(header::WWW_AUTHENTICATE, challenge)];
    (challenge, error).into_response()
}

fn envelope(id: &Value, outcome: Result<Value, Failure>) -> Value {
    match outcome {
        Ok(result) => json!({ "jsonrpc": "2.0", "id": id, "result": result }),
        Err(failure) => json!({ "jsonrpc": "2.0", "id": id, "error": failure.json() }),
    }
}

async fn call(
    State(app): State<App>,
    base: BaseUrl,
    headers: HeaderMap,
    extensions: Extensions,
    body: Payload,
) -> Response {
    if !a2a::is_enabled(&app) {
        return off().into_response();
    }
    let user = match bearer(&headers) {
        Some(token) => token_user(&app, token).await,
        None => None,
    };
    let Some(user) = user else {
        let error = ApiError::unauthorized("unauthenticated", "Authentication required.");
        return refuse(error, sign_in_challenge(&base.0));
    };
    if !permission_matches(&user.permissions, "a2a.invoke") {
        let message = "Your account is not permitted to delegate A2A tasks.";
        let error = ApiError::forbidden("forbidden", message);
        return refuse(error, scope_challenge(message));
    }
    // Lo que no es un objeto no trae método.
    let body = body.value.filter(Value::is_object);
    let mut body = body.unwrap_or_else(|| json!({}));
    let id = body["id"].take();
    let Some(method) = body["method"].as_str().map(str::to_owned) else {
        let failure = Failure::new(INVALID_REQUEST, "Missing JSON-RPC method.");
        return Json(envelope(&id, Err(failure))).into_response();
    };
    if method == "agent/getAuthenticatedExtendedCard" {
        let card = a2a::card(&app, &base.0, Viewer::Person(&user)).await;
        return Json(envelope(&id, card.map_err(Failure::from))).into_response();
    }
    let params = body["params"].take();
    let ip = client_ip(&app.env, &headers, &extensions);
    let caller = Caller { user, ip };
    if matches!(method.as_str(), "message/stream" | "tasks/resubscribe") {
        return live(app, id, method, params, caller);
    }
    let outcome = a2a::call(&app, &method, &params, &caller).await;
    Json(envelope(&id, outcome)).into_response()
}

/// El encargo sigue aunque quien lo mira se vaya.
fn live(app: App, id: Value, method: String, params: Value, caller: Caller) -> Response {
    let (events, mut told) = unbounded_channel();
    let (failed, mut failure) = unbounded_channel();
    tokio::spawn(otel::inherit(async move {
        let done = if method == "message/stream" {
            a2a::stream(&app, &params, &caller, &events).await
        } else {
            a2a::follow(&app, &params, &caller, &events).await
        };
        if let Err(error) = done {
            let _ = failed.send(error);
        }
    }));
    let frames = stream::poll_fn(move |cx| told.poll_recv(cx)).map(Ok);
    let last = stream::poll_fn(move |cx| failure.poll_recv(cx)).map(Err);
    let frames = frames.chain(last).map(move |outcome| {
        let frame = envelope(&id, outcome).to_string();
        Event::default().event("message").data(frame)
    });
    let hello = stream::iter([Event::default().comment("connected")]);
    sse::stream(hello.chain(frames), None)
}

async fn preview(
    State(app): State<App>,
    session: Session,
    base: BaseUrl,
) -> Result<Json<Value>, ApiError> {
    session.require("settings.read")?;
    let card = a2a::card(&app, &base.0, Viewer::Operator).await?;
    let enabled = a2a::is_enabled(&app);
    Ok(Json(json!({ "card": card, "enabled": enabled })))
}

async fn tasks(
    State(app): State<App>,
    session: Session,
    query: Query,
) -> Result<Json<Value>, ApiError> {
    session.require("settings.read")?;
    let limit = query.number("limit", 100, 1, 500) as i64;
    let tasks = store::recent(&app.db, limit).await?;
    Ok(Json(json!({ "tasks": tasks })))
}
