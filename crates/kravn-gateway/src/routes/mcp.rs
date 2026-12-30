//! Donde se conectan los clientes MCP. Espejo de `routes/mcp.routes.ts`.
//!
//! `/endpoints/<slug>/mcp` es un endpoint, con su propio acceso. `/servers/<slug>/mcp` es su nombre anterior,
//! que siguen usando los clientes ya configurados. `/mcp` es el catálogo entero, sin control de acceso por
//! equipo: solo para administradores.

use crate::auth::guard::{bearer, token_user};
use crate::auth::AuthUser;
use crate::contracts::permissions::permission_matches;
use crate::db::endpoints;
use crate::http::{base_url::BaseUrl, body::Payload, error::ApiError, Json};
use crate::logstore::Level;
use crate::mcp::access::can_use;
use crate::mcp::downstream::{answer, Scope};
use crate::services::App;
use axum::extract::{Path, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{post, MethodRouter};
use axum::Router;
use serde_json::json;

pub fn routes() -> Router<App> {
    Router::new()
        .route("/mcp", no_stream(post(everything)))
        .route("/endpoints/{slug}/mcp", no_stream(post(endpoint)))
        .route("/servers/{slug}/mcp", no_stream(post(endpoint)))
}

/// El protocolo pide un 405 cuando no se transmite: con otra respuesta, un cliente cree que la dirección está
/// mal.
fn no_stream(routes: MethodRouter<App>) -> MethodRouter<App> {
    let refuse = || async {
        ApiError::new(
            StatusCode::METHOD_NOT_ALLOWED,
            "method_not_allowed",
            "This MCP endpoint only accepts POST.",
        )
    };
    routes.get(refuse).delete(refuse)
}

fn with_challenge(error: ApiError, challenge: &str) -> Response {
    let mut res = error.into_response();
    let challenge: String = challenge.chars().filter(|c| !c.is_control()).collect();
    if let Ok(value) = HeaderValue::from_bytes(challenge.as_bytes()) {
        res.headers_mut().insert(header::WWW_AUTHENTICATE, value);
    }
    res
}

/// Quién es no alcanza. El encabezado le dice al cliente que el problema es de permisos y no de credenciales.
fn forbidden(message: String) -> Response {
    let text = message.replace(['\r', '\n', '"', '\\'], " ");
    let challenge = format!(
        "Bearer error=\"insufficient_scope\", error_description=\"{}\"",
        text.trim()
    );
    with_challenge(ApiError::forbidden("forbidden", message), &challenge)
}

/// La persona detrás del pedido. Sin una, la respuesta le dice al cliente dónde iniciar sesión.
async fn consumer(app: &App, headers: &HeaderMap, base: &BaseUrl) -> Result<AuthUser, Response> {
    let user = match bearer(headers) {
        Some(token) => token_user(app, token).await,
        None => None,
    };
    let Some(user) = user else {
        let error = ApiError::unauthorized("unauthenticated", "Authentication required.");
        let base = base.0.replace(['"', '\\'], "");
        let challenge =
            format!("Bearer resource_metadata=\"{base}/.well-known/oauth-protected-resource\"");
        return Err(with_challenge(error, &challenge));
    };
    if !permission_matches(&user.permissions, "mcp.invoke") {
        let message = "Your account is not permitted to invoke MCP tools.";
        return Err(forbidden(message.into()));
    }
    Ok(user)
}

fn failed(error: anyhow::Error) -> Response {
    ApiError::from(error).into_response()
}

async fn reply(app: &App, scope: &Scope, body: Payload, user: Option<&AuthUser>) -> Response {
    let body = body.value.unwrap_or_default();
    match answer(&app.registry, scope, &body, user).await {
        Some(answer) => Json(answer).into_response(),
        None => StatusCode::ACCEPTED.into_response(),
    }
}

async fn everything(
    State(app): State<App>,
    headers: HeaderMap,
    base: BaseUrl,
    body: Payload,
) -> Result<Response, Response> {
    let user = consumer(&app, &headers, &base).await?;
    if user.role != "admin" {
        let message = "The global MCP catalog is admin-only. Connect to a specific MCP endpoint (/endpoints/<slug>/mcp) instead.";
        return Err(forbidden(message.into()));
    }
    let all = app.registry.listing().await.map_err(failed)?;
    let scope = Scope::everything(&all);
    Ok(reply(&app, &scope, body, Some(&user)).await)
}

async fn endpoint(
    State(app): State<App>,
    Path(slug): Path<String>,
    headers: HeaderMap,
    base: BaseUrl,
    body: Payload,
) -> Result<Response, Response> {
    let found = endpoints::by_slug(&app.db, &slug).await.map_err(failed)?;
    let Some(endpoint) = found.filter(|e| e.enabled) else {
        return Err(ApiError::not_found("No such MCP endpoint.").into_response());
    };
    let mut user = None;
    if endpoint.access != "public" {
        let found = consumer(&app, &headers, &base).await?;
        if !can_use(&endpoint, &found) {
            // Del otro lado solo se ve que no lo dejaron entrar: acá queda por qué.
            app.logs.add(
                Level::Warn,
                format!("MCP access denied: \"{}\" is not in a team allowed to use endpoint \"{slug}\"", found.email),
                Some(json!({
                    "event": "mcp.access.denied", "endpoint": slug, "userId": found.id, "userEmail": found.email,
                    "userTeams": found.teams, "allowedTeams": endpoint.allowed_teams,
                })),
            );
            return Err(forbidden(format!(
                "Access to the MCP endpoint \"{slug}\" is restricted to specific teams and your account is not a member of one. \
                 Ask a Kravn administrator to grant one of your teams access to this endpoint."
            )));
        }
        user = Some(found);
    }
    let scope = Scope::of(&app.registry, &endpoint, user.as_ref()).await;
    let scope = scope.map_err(failed)?;
    Ok(reply(&app, &scope, body, user.as_ref()).await)
}
