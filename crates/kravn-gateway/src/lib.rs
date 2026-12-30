//! El gateway MCP de Kravn en Rust: el port de `apps/gateway`. Cómo se trabaja cada parte está en
//! `.kravn/agents/porter.md`, y qué falta en `BUILD_PROGRESS.md`.

pub mod a2a;
pub mod approvals;
pub mod audit;
pub mod auth;
pub mod automations;
pub mod chat;
pub mod cluster;
pub mod config;
pub mod contracts;
pub mod crypto;
pub mod db;
pub mod events;
pub mod http;
pub mod interpreter;
pub mod llm;
pub mod logger;
pub mod logstore;
pub mod mcp;
pub mod metrics;
pub mod otel;
pub mod plugins;
pub mod routes;
pub mod scim;
pub mod services;
pub mod settings;
pub mod sse;
pub mod template;
pub mod usage;
pub mod version;

pub use kravn_connectors::{outbound, text, tls, worker};

use crate::http::{audit::changes, body, cors, detach, error::ApiError, log, security, ui};
use crate::services::App;
use axum::http::header;
use axum::middleware::{from_fn, from_fn_with_state, map_response};
use axum::response::{IntoResponse, Response};
use axum::Router;
use std::any::Any;
use tower_http::catch_panic::CatchPanicLayer;

/// Todas las rutas del rol que sirve este proceso, con la capa HTTP común.
pub fn app(services: App) -> Router {
    let role = services.env.role;
    let mut routes = Router::new()
        .merge(routes::system::routes())
        .merge(routes::setup::routes())
        .merge(routes::auth::routes())
        .merge(routes::sso::routes())
        .merge(routes::oauth::routes())
        .merge(routes::server_oauth::routes());
    let mut panel = ui::Ui::none();
    if role.serves_gateway() {
        routes = routes
            .merge(routes::settings::routes())
            .merge(routes::users::routes())
            .merge(routes::teams::routes())
            .merge(routes::scim::routes())
            .merge(routes::logs::routes())
            .merge(routes::llm::routes())
            .merge(routes::agents::routes())
            .merge(routes::servers::routes())
            .merge(routes::registry::routes())
            .merge(routes::endpoints::routes())
            .merge(routes::plugins::routes())
            .merge(routes::prompts::routes())
            .merge(routes::approvals::routes())
            .merge(routes::usage::routes())
            .merge(routes::overview::routes())
            .merge(routes::events::routes())
            .merge(routes::mcp::routes())
            .merge(routes::a2a::routes())
            .merge(routes::audit::routes());
        panel = ui::Ui::locate(services.env.static_dir.as_deref());
    }
    if role.serves_chat() {
        routes = routes
            .merge(routes::chat::routes())
            .merge(routes::turns::routes())
            .merge(routes::hooks::routes());
    }
    let unmatched = axum::routing::any(ui::fallback).with_state(panel);
    // Una ruta que existe con otro método responde como una que no existe, igual que Fastify.
    let routes = routes
        .route_layer(from_fn(metrics::remember_route))
        .method_not_allowed_fallback({
            let unmatched = unmatched.clone();
            move |req: axum::extract::Request| {
                use tower::ServiceExt;
                let unmatched: axum::routing::MethodRouter = unmatched.clone();
                async move { unmatched.oneshot(req).await.into_response() }
            }
        })
        .fallback_service(unmatched);
    // La capa común envuelve al enrutador entero, no a cada ruta. De afuera hacia adentro: log, métricas,
    // origen, headers de seguridad, fin asegurado, fallas, cuerpo y auditoría.
    let origins = cors::origins(&services.env);
    let traced = services.env.otel.is_some();
    let routes = Router::new()
        .fallback_service(routes.with_state(services.clone()))
        .layer(from_fn_with_state(services.clone(), changes))
        .layer(map_response(without_allow))
        .layer(from_fn(body::read))
        .layer(CatchPanicLayer::custom(panicked))
        .layer(from_fn(detach::run))
        .layer(from_fn(security::headers))
        .layer(from_fn_with_state(origins, cors::apply));
    // Las trazas van adentro de las métricas, que son las que averiguan qué ruta atendió.
    let routes = if traced {
        routes.layer(from_fn(otel::requests))
    } else {
        routes
    };
    routes
        .layer(from_fn_with_state(services, metrics::count))
        .layer(from_fn(log::requests))
}

/// axum agrega `Allow` a lo que no tiene ese método. Acá esas respuestas son un 404 o una pantalla.
async fn without_allow(mut res: Response) -> Response {
    res.headers_mut().remove(header::ALLOW);
    res
}

fn panicked(_: Box<dyn Any + Send>) -> Response {
    tracing::error!("a request handler panicked");
    ApiError::internal().into_response()
}
