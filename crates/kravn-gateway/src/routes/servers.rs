//! Los servidores MCP conectados. Espejo de `routes/servers.routes.ts`. La vuelta de una autorización está en
//! `server_oauth`.

use crate::auth::guard::Session;
use crate::auth::upstream_oauth::OperatorConfig;
use crate::contracts::registry::{ServerFields, CREATE_SERVER, UPDATE_SERVER};
use crate::db::servers::{self, Server};
use crate::http::{base_url::BaseUrl, body::Payload, error::ApiError, Json};
use crate::mcp::registry::describe;
use crate::services::App;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::Router;
use serde_json::{json, Map, Value};

pub fn routes() -> Router<App> {
    Router::new()
        .route("/api/servers", get(list).post(create))
        .route("/api/servers/plugin-instance", post(create_instance))
        .route("/api/servers/{id}", get(show).patch(update).delete(remove))
        .route("/api/servers/{id}/sync", post(sync))
        .route(
            "/api/servers/{id}/plugin-config",
            get(show_config).patch(configure),
        )
        .route("/api/servers/{id}/oauth/authorize", post(authorize))
        .route(
            "/api/servers/{id}/oauth/config",
            get(show_oauth).put(save_oauth),
        )
}

fn missing() -> ApiError {
    ApiError::not_found("Server not found.")
}

fn no_instance() -> ApiError {
    ApiError::not_found("Plugin instance not found.")
}

/// Un servidor `stdio` corre un programa en la máquina del gateway. Solo lo maneja un administrador, y solo si
/// la instalación lo permite.
fn check_stdio(app: &App, session: &Session, is_stdio: bool) -> Result<(), ApiError> {
    if !is_stdio {
        return Ok(());
    }
    if !app.env.allow_stdio {
        return Err(ApiError::forbidden(
            "stdio_disabled",
            "Local (stdio) MCP servers are disabled on this deployment.",
        ));
    }
    if session.user.role != "admin" {
        return Err(ApiError::forbidden(
            "stdio_forbidden",
            "Only an admin can create or run a local (stdio) MCP server.",
        ));
    }
    Ok(())
}

async fn find(app: &App, id: &str) -> Result<Server, ApiError> {
    servers::by_id(&app.db, id).await?.ok_or_else(missing)
}

async fn list(State(app): State<App>, session: Session) -> Result<Json<Value>, ApiError> {
    session.require("servers.read")?;
    Ok(Json(json!({ "servers": servers::list(&app.db).await? })))
}

async fn show(
    State(app): State<App>,
    session: Session,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    session.require("servers.read")?;
    Ok(Json(json!({ "server": find(&app, &id).await? })))
}

async fn create(
    State(app): State<App>,
    session: Session,
    body: Payload,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    session.require("servers.write")?;
    let request: ServerFields = body.parse(&CREATE_SERVER)?;
    let is_stdio = request.transport.as_deref() == Some("stdio");
    check_stdio(&app, &session, is_stdio)?;
    let server = app.registry.create(request).await;
    let server = server.map_err(|e| ApiError::bad_request("create_failed", describe(&e)))?;
    Ok((StatusCode::CREATED, Json(json!({ "server": server }))))
}

async fn update(
    State(app): State<App>,
    session: Session,
    Path(id): Path<String>,
    body: Payload,
) -> Result<Json<Value>, ApiError> {
    session.require("servers.write")?;
    let request: ServerFields = body.parse(&UPDATE_SERVER)?;
    let before = find(&app, &id).await?;
    // Tampoco se puede convertir en uno: sería otra forma de correr un programa.
    let is_stdio = before.transport == "stdio" || request.transport.as_deref() == Some("stdio");
    check_stdio(&app, &session, is_stdio)?;
    let server = app.registry.update(&id, request).await;
    let server = server.map_err(|e| ApiError::bad_request("update_failed", describe(&e)))?;
    Ok(Json(json!({ "server": server.ok_or_else(missing)? })))
}

async fn remove(
    State(app): State<App>,
    session: Session,
    Path(id): Path<String>,
) -> Result<StatusCode, ApiError> {
    session.require("servers.delete")?;
    app.registry.delete(&id).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn sync(
    State(app): State<App>,
    session: Session,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    session.require("servers.write")?;
    let server = find(&app, &id).await?;
    check_stdio(&app, &session, server.transport == "stdio")?;
    let server = app.registry.sync(&id).await?.ok_or_else(missing)?;
    Ok(Json(json!({ "server": server })))
}

fn config(body: &Value) -> Map<String, Value> {
    body["config"].as_object().cloned().unwrap_or_default()
}

async fn create_instance(
    State(app): State<App>,
    session: Session,
    body: Payload,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    session.require("servers.write")?;
    let body = body.value.unwrap_or_default();
    let text = |field: &str| body[field].as_str().filter(|text| !text.is_empty());
    let (Some(kind), Some(name)) = (text("typeId"), text("name")) else {
        return Err(ApiError::bad_request(
            "invalid",
            "typeId and name are required.",
        ));
    };
    // El mismo largo que en los demás servidores.
    let name: String = name.chars().take(120).collect();
    let server = app.registry.create_instance(kind, &name, config(&body));
    let server = server.await;
    let server = server.map_err(|e| ApiError::bad_request("create_failed", describe(&e)))?;
    Ok((StatusCode::CREATED, Json(json!({ "server": server }))))
}

/// La configuración sin sus secretos: de cada uno solo se dice si está.
async fn show_config(
    State(app): State<App>,
    session: Session,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    session.require("servers.read")?;
    let shown = app.registry.show_instance(&id).await?;
    let (config, secrets) = shown.ok_or_else(no_instance)?;
    Ok(Json(json!({ "config": config, "secretsSet": secrets })))
}

async fn configure(
    State(app): State<App>,
    session: Session,
    Path(id): Path<String>,
    body: Payload,
) -> Result<Json<Value>, ApiError> {
    session.require("servers.write")?;
    let config = config(&body.value.unwrap_or_default());
    let server = app.registry.configure_instance(&id, config).await;
    let server = server.map_err(|e| ApiError::bad_request("update_failed", describe(&e)))?;
    Ok(Json(json!({ "server": server.ok_or_else(no_instance)? })))
}

/// Empieza el ingreso con el proveedor del servidor. Contesta a dónde tiene que ir el navegador, que después
/// vuelve por `/oauth/upstream/callback`.
async fn authorize(
    State(app): State<App>,
    session: Session,
    Path(id): Path<String>,
    base: BaseUrl,
    body: Payload,
) -> Result<Json<Value>, ApiError> {
    session.require("servers.write")?;
    let server = find(&app, &id).await?;
    let config = OperatorConfig::from_body(&body.value.unwrap_or_default());
    let url = app.upstream_oauth.start(&server, &base.0, &config).await?;
    Ok(Json(json!({ "authorizationUrl": url })))
}

async fn show_oauth(
    State(app): State<App>,
    session: Session,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    session.require("servers.read")?;
    let server = find(&app, &id).await?;
    let config = app.upstream_oauth.view_config(&server).await?;
    Ok(Json(json!({ "config": config })))
}

async fn save_oauth(
    State(app): State<App>,
    session: Session,
    Path(id): Path<String>,
    body: Payload,
) -> Result<StatusCode, ApiError> {
    session.require("servers.write")?;
    let config = OperatorConfig::from_body(&body.value.unwrap_or_default());
    let server = find(&app, &id).await?;
    app.upstream_oauth.save_config(&server, config).await?;
    Ok(StatusCode::NO_CONTENT)
}
