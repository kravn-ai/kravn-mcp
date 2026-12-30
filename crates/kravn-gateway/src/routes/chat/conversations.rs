//! Las conversaciones. Mandar un mensaje va aparte.

use super::check_choices;
use crate::auth::guard::Session;
use crate::auth::AuthUser;
use crate::contracts::chat::{
    CreateConversation, UpdateConversation, CREATE_CONVERSATION, UPDATE_CONVERSATION,
};
use crate::db::attachments;
use crate::db::conversations::{self, Conversation, NewConversation};
use crate::http::{body::Payload, error::ApiError, query::Query, Json};
use crate::services::App;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::get;
use axum::Router;
use serde_json::{json, Value};

pub fn routes() -> Router<App> {
    Router::new()
        .route("/api/chat/conversations", get(list).post(create))
        .route(
            "/api/chat/conversations/{id}",
            get(show).put(update).delete(remove),
        )
}

pub async fn find(app: &App, user: &AuthUser, id: &str) -> Result<Conversation, ApiError> {
    let conversation = conversations::by_id(&app.db, &user.id, id).await?;
    conversation.ok_or_else(|| ApiError::not_found("Conversation not found."))
}

async fn list(
    State(app): State<App>,
    session: Session,
    query: Query,
) -> Result<Json<Value>, ApiError> {
    let archived = query.text("archived") == Some("1");
    let conversations = conversations::list(&app.db, &session.user.id, archived).await?;
    Ok(Json(json!({ "conversations": conversations })))
}

async fn create(
    State(app): State<App>,
    session: Session,
    body: Payload,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let request: CreateConversation = body.parse(&CREATE_CONVERSATION)?;
    let (project, agent) = (request.project_id, request.agent_id);
    check_choices(&app, &session.user, project.as_deref(), agent.as_deref()).await?;
    let new = NewConversation {
        project_id: project.filter(|id| !id.is_empty()),
        title: request.title,
        provider_id: request.provider_id,
        model: request.model,
        vserver_slug: request.vserver_slug,
        agent_id: agent.filter(|id| !id.is_empty()),
        ..NewConversation::default()
    };
    let conversation = conversations::create(&app.db, &session.user.id, new).await?;
    Ok((
        StatusCode::CREATED,
        Json(json!({ "conversation": conversation })),
    ))
}

async fn show(
    State(app): State<App>,
    session: Session,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let conversation = find(&app, &session.user, &id).await?;
    Ok(Json(json!({
        "conversation": conversation,
        "messages": conversations::messages(&app.db, &session.user.id, &id).await?,
        "attachments": attachments::list(&app.db, &session.user.id, &id).await?,
    })))
}

async fn update(
    State(app): State<App>,
    session: Session,
    Path(id): Path<String>,
    body: Payload,
) -> Result<Json<Value>, ApiError> {
    let mut request: UpdateConversation = body.parse(&UPDATE_CONVERSATION)?;
    find(&app, &session.user, &id).await?;
    let project = request.project_id.take();
    check_choices(
        &app,
        &session.user,
        project.as_ref().and_then(Option::as_deref),
        None,
    )
    .await?;
    let changes = UpdateConversation {
        title: request.title.map(|title| title.trim().to_owned()),
        project_id: project.map(|id| id.filter(|id| !id.is_empty())),
        ..request
    };
    conversations::update(&app.db, &session.user.id, &id, changes).await?;
    let conversation = find(&app, &session.user, &id).await?;
    Ok(Json(json!({ "conversation": conversation })))
}

async fn remove(
    State(app): State<App>,
    session: Session,
    Path(id): Path<String>,
) -> Result<StatusCode, ApiError> {
    conversations::delete(&app.db, &session.user.id, &id).await?;
    Ok(StatusCode::NO_CONTENT)
}
