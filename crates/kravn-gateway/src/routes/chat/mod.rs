//! El chat: todo lo de cada persona. Espejo de `routes/chat.routes.ts`.
//!
//! No pide permisos de la consola, solo una sesión. Lo que es de otro responde igual que lo que no existe.

mod attachments;
mod automations;
mod conversations;
mod personal;
mod projects;

use crate::auth::guard::Session;
use crate::auth::AuthUser;
use crate::chat::access::{can_use_agent, usable_tools};
use crate::db::projects::{self as db_projects, Project};
use crate::db::{agents, endpoints, llm, users};
use crate::http::{error::ApiError, Json};
use crate::mcp::access;
use crate::plugins::js::sort_key;
use crate::services::App;
use axum::extract::State;
use axum::routing::get;
use axum::Router;
use serde_json::{json, Value};

pub fn routes() -> Router<App> {
    Router::new()
        .route("/api/chat/options", get(options))
        .route("/api/chat/shareable-users", get(shareable_users))
        .route("/api/chat/agents", get(usable_agents))
        .merge(projects::routes())
        .merge(conversations::routes())
        .merge(attachments::routes())
        .merge(automations::routes())
        .merge(personal::routes())
}

/// Con qué puede hablar: los proveedores y los endpoints que tiene a mano.
async fn options(State(app): State<App>, session: Session) -> Result<Json<Value>, ApiError> {
    let providers = llm::list(&app.db).await?.into_iter();
    let providers = providers.filter(|p| p.enabled).map(|p| {
        json!({ "id": p.id, "name": p.name, "models": p.models, "defaultModel": p.default_model })
    });
    let endpoints = endpoints::list(&app.db).await?.into_iter();
    let endpoints = endpoints
        .filter(|e| e.enabled && access::can_use(e, &session.user))
        .map(|e| json!({ "slug": e.slug, "name": e.name }));
    Ok(Json(json!({
        "providers": providers.collect::<Vec<_>>(),
        "mcpEndpoints": endpoints.collect::<Vec<_>>(),
    })))
}

/// Con quiénes puede compartir un proyecto.
async fn shareable_users(
    State(app): State<App>,
    session: Session,
) -> Result<Json<Value>, ApiError> {
    let mut others = users::list(&app.db).await?;
    others.retain(|u| u.id != session.user.id && !u.disabled);
    others.sort_by_cached_key(|u| sort_key(if u.name.is_empty() { &u.email } else { &u.name }));
    let others = others
        .iter()
        .map(|u| json!({ "id": u.id, "email": u.email, "name": u.name }));
    Ok(Json(json!({ "users": others.collect::<Vec<_>>() })))
}

/// Los agentes que puede usar. Sus instrucciones y quién más los tiene son cosa de quien los administra.
async fn usable_agents(State(app): State<App>, session: Session) -> Result<Json<Value>, ApiError> {
    let usable = agents::list(&app.db).await?.into_iter();
    let usable = usable.filter(|a| can_use_agent(a, &session.user)).map(|a| {
        json!({
            "id": a.id, "name": a.name, "description": a.description, "providerId": a.provider_id,
            "model": a.model, "toolCount": a.tool_ids.len(),
        })
    });
    Ok(Json(json!({ "agents": usable.collect::<Vec<_>>() })))
}

async fn find_project(app: &App, user: &AuthUser, id: &str) -> Result<Project, ApiError> {
    let project = db_projects::by_id(&app.db, &user.id, id).await?;
    project.ok_or_else(|| ApiError::not_found("Project not found."))
}

/// Lo que se elige para una conversación o una automatización tiene que estar a su alcance. Vacío es no elegir nada.
async fn check_choices(
    app: &App,
    user: &AuthUser,
    project: Option<&str>,
    agent: Option<&str>,
) -> Result<(), ApiError> {
    if let Some(id) = project.filter(|id| !id.is_empty()) {
        find_project(app, user, id).await?;
    }
    if let Some(id) = agent.filter(|id| !id.is_empty()) {
        let agent = agents::by_id(&app.db, id).await?;
        if !agent.is_some_and(|agent| can_use_agent(&agent, user)) {
            return Err(ApiError::not_found("Agent not found."));
        }
    }
    Ok(())
}

/// Saca las herramientas a las que no llega, salvo las de `kept`.
async fn only_usable(
    app: &App,
    user: &AuthUser,
    tools: &mut Vec<String>,
    kept: &[String],
) -> Result<(), ApiError> {
    if !tools.is_empty() {
        let usable = usable_tools(&app.db, user).await?;
        tools.retain(|id| usable.contains(id) || kept.contains(id));
    }
    Ok(())
}
