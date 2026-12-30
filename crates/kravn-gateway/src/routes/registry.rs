//! El catálogo y las definiciones de herramientas que cambiaron. Espejo de `routes/registry.routes.ts`.

use crate::auth::guard::Session;
use crate::contracts::registry::{Invoke, INVOKE};
use crate::db::{catalog, fingerprints};
use crate::http::{body::Payload, error::ApiError, Json};
use crate::mcp::{definition, registry::describe};
use crate::plugins::sdk::Call;
use crate::services::App;
use axum::extract::{Path, State};
use axum::routing::{get, patch, post};
use axum::Router;
use serde_json::{json, Value};

pub fn routes() -> Router<App> {
    Router::new()
        .route("/api/tools", get(tools))
        .route("/api/resources", get(resources))
        .route("/api/prompts", get(prompts))
        .route("/api/tools/{id}", patch(update_tool))
        .route("/api/tools/{id}/invoke", post(invoke))
        .route("/api/tool-changes", get(changes))
        .route("/api/tool-changes/{id}/approve", post(approve))
}

async fn tools(State(app): State<App>, session: Session) -> Result<Json<Value>, ApiError> {
    session.require("registry.read")?;
    Ok(Json(json!({ "tools": catalog::tools(&app.db).await? })))
}

async fn resources(State(app): State<App>, session: Session) -> Result<Json<Value>, ApiError> {
    session.require("registry.read")?;
    let resources = catalog::resources(&app.db).await?;
    Ok(Json(json!({ "resources": resources })))
}

async fn prompts(State(app): State<App>, session: Session) -> Result<Json<Value>, ApiError> {
    session.require("registry.read")?;
    Ok(Json(json!({ "prompts": catalog::prompts(&app.db).await? })))
}

async fn update_tool(
    State(app): State<App>,
    session: Session,
    Path(id): Path<String>,
    body: Payload,
) -> Result<Json<Value>, ApiError> {
    session.require("registry.write")?;
    if let Some(enabled) = body.value.unwrap_or_default()["enabled"].as_bool() {
        catalog::enable_tool(&app.db, &id, enabled).await?;
        app.registry.changed();
    }
    let tool = catalog::tool_by_id(&app.db, &id).await?;
    let tool = tool.ok_or_else(|| ApiError::not_found("Tool not found."))?;
    Ok(Json(json!({ "tool": tool })))
}

/// Prueba una herramienta desde el panel. No pasa por ningún endpoint, así que se saltea su acceso y los
/// límites de cada equipo: tiene que seguir siendo solo para administradores.
async fn invoke(
    State(app): State<App>,
    session: Session,
    Path(id): Path<String>,
    body: Payload,
) -> Result<Json<Value>, ApiError> {
    session.require("registry.read")?;
    if session.user.role != "admin" {
        return Err(ApiError::forbidden(
            "forbidden",
            "The raw tool playground is admin-only; invoke via a virtual server.",
        ));
    }
    let empty = json!({});
    let request: Invoke = INVOKE.parse_as(Some(body.value.as_ref().unwrap_or(&empty)))?;
    let user = Some(&session.user);
    let result = app
        .registry
        .invoke(&id, request.arguments, user, Call::default());
    let result = result.await;
    let result = result.map_err(|e| ApiError::bad_request("invoke_failed", describe(&e)))?;
    Ok(Json(json!({ "result": result })))
}

async fn changes(State(app): State<App>, session: Session) -> Result<Json<Value>, ApiError> {
    session.require("servers.read")?;
    let changes = fingerprints::changed(&app.db).await?;
    let changes: Vec<_> = changes.iter().map(definition::view).collect();
    Ok(Json(json!({ "changes": changes })))
}

/// Con `pendingHash`, el de la definición que se vio, aprueba esa y no una que haya llegado después. El panel
/// todavía no lo manda.
async fn approve(
    State(app): State<App>,
    session: Session,
    Path(id): Path<String>,
    body: Payload,
) -> Result<Json<Value>, ApiError> {
    session.require("servers.write")?;
    let body = body.value.unwrap_or_default();
    let seen = body["pendingHash"].as_str();
    let registry = &app.registry;
    let done = registry.approve_definition(&id, seen, &session.user).await;
    done.map_err(|e| ApiError::bad_request("approve_failed", describe(&e)))?;
    Ok(Json(json!({ "ok": true })))
}
