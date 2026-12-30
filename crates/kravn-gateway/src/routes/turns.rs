//! Conversar: mandar un mensaje y recibir la respuesta, de una vez o a medida que avanza. Y probar una automatización.
//! Espejo de esa parte de `routes/chat.routes.ts`.

use crate::auth::guard::Session;
use crate::auth::AuthUser;
use crate::automations::{rules, runner};
use crate::chat::access::available_tools;
use crate::chat::turn::{self, Progress, Turn};
use crate::contracts::chat::{PostMessage, TestAutomation, POST_MESSAGE, TEST_AUTOMATION};
use crate::db::{attachments, automations};
use crate::http::{body::Payload, error::ApiError, sse, Json};
use crate::mcp::registry::describe;
use crate::otel;
use crate::services::App;
use anyhow::Result;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::sse::Event;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::Router;
use futures_util::{stream, StreamExt};
use serde_json::{json, Value};
use tokio::sync::mpsc::unbounded_channel;

pub fn routes() -> Router<App> {
    Router::new()
        .route("/api/chat/available-tools", get(tools))
        .route("/api/chat/conversations/{id}/messages", post(send))
        .route("/api/chat/conversations/{id}/messages/stream", post(follow))
        .route("/api/chat/automations/{id}/test", post(test))
}

async fn tools(State(app): State<App>, session: Session) -> Result<Json<Value>, ApiError> {
    let tools = available_tools(&app.db, &session.user).await?;
    Ok(Json(json!({ "tools": tools })))
}

/// La respuesta, con los archivos que hizo.
async fn reply(
    app: &App,
    user: &AuthUser,
    chat: &str,
    message: &PostMessage,
    report: turn::Report<'_>,
) -> Result<Value, String> {
    let turn = Turn {
        conversation_id: chat,
        content: &message.content,
        attachments: &message.attachment_ids,
        automated: false,
        task: None,
    };
    let done = async {
        let message = turn::send(app, user, turn, report).await?;
        let mut files = attachments::list(&app.db, &user.id, chat).await?;
        files.retain(|f| f.message_id.as_ref() == Some(&message.id));
        anyhow::Ok(json!({ "message": message, "attachments": files }))
    };
    done.await.map_err(|error| describe(&error))
}

async fn send(
    State(app): State<App>,
    session: Session,
    Path(id): Path<String>,
    body: Payload,
) -> Result<Json<Value>, ApiError> {
    let message: PostMessage = body.parse(&POST_MESSAGE)?;
    let reply = reply(&app, &session.user, &id, &message, &|_| {}).await;
    let reply = reply.map_err(|error| ApiError::bad_request("chat_failed", error))?;
    Ok(Json(reply))
}

/// Un turno puede tardar minutos: así la conexión nunca queda callada, y se ve qué está haciendo. El turno no depende
/// de ella: si se corta, la respuesta se guarda igual.
async fn follow(
    State(app): State<App>,
    session: Session,
    Path(id): Path<String>,
    body: Payload,
) -> Result<Response, ApiError> {
    let message: PostMessage = body.parse(&POST_MESSAGE)?;
    let (events, mut told) = unbounded_channel();
    tokio::spawn(otel::inherit(async move {
        let tell = |name: &'static str, data: Value| {
            let _ = events.send(Event::default().event(name).data(data.to_string()));
        };
        let report = |step: Progress| tell("progress", json!(step));
        match reply(&app, &session.user, &id, &message, &report).await {
            Ok(reply) => tell("done", reply),
            Err(message) => tell(
                "failed",
                json!({ "error": { "code": "chat_failed", "message": message } }),
            ),
        }
    }));
    let hello = stream::iter([Event::default().comment("connected")]);
    let events = stream::poll_fn(move |cx| told.poll_recv(cx));
    Ok(sse::stream(hello.chain(events), None))
}

/// Prueba una automatización con un aviso de muestra. Por defecto solo muestra qué le pediría al modelo.
async fn test(
    State(app): State<App>,
    session: Session,
    Path(id): Path<String>,
    body: Payload,
) -> Result<Response, ApiError> {
    let body = Payload {
        value: Some(body.value.unwrap_or_else(|| json!({}))),
        ..body
    };
    let sample: TestAutomation = body.parse(&TEST_AUTOMATION)?;
    let found = automations::by_id(&app.db, &session.user.id, &id).await?;
    let found = found.ok_or_else(|| ApiError::not_found("Automation not found."))?;
    let payload = match sample.payload {
        Value::Null => json!({}),
        payload => payload,
    };
    let verdict = rules::matches(&found.config.event_filter, &payload);
    if sample.dry_run {
        let memory = if found.config.memory_enabled {
            automations::recent_summaries(&app.db, &id, rules::RECALL).await?
        } else {
            Vec::new()
        };
        return Ok(Json(json!({
            "dryRun": true,
            "matched": verdict.is_ok(),
            "failedCondition": verdict.err(),
            "prompt": rules::prompt(&found.config, Some(&payload), &memory),
        }))
        .into_response());
    }
    if let Err(condition) = verdict {
        let message = format!("The filter would drop this payload ({condition}).");
        return Err(ApiError::bad_request("bad_request", message));
    }
    tokio::spawn(otel::inherit(async move {
        runner::run(&app, &found, "manual", Some(&payload)).await;
    }));
    let accepted = Json(json!({ "accepted": true }));
    Ok((StatusCode::ACCEPTED, accepted).into_response())
}
