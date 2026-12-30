//! OAuth para los clientes MCP. Espejo de `routes/oauth.routes.ts`. Lo que pide el estándar está en la raíz;
//! lo que usa la pantalla de consentimiento, en `/api` y con sesión.

use crate::auth::guard::{cookie, Session};
use crate::auth::oauth::{self, Consent, OAuthError, Start, PENDING_FOR};
use crate::auth::rate_limit::RateLimiter;
use crate::auth::service::Client;
use crate::http::{base_url::BaseUrl, body::Payload, error::ApiError, query::Query, Json};
use crate::plugins::js::encode;
use crate::services::App;
use axum::extract::{Path, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::Router;
use serde_json::{json, Value};

const BINDING_COOKIE: &str = "kravn_oauth_binding";
const WINDOW_SECONDS: u64 = 300;
const MAX_REGISTRATIONS: u64 = 40;
const MAX_REQUESTS: u64 = 240;

const NO_STORE: [(header::HeaderName, &str); 1] = [(header::CACHE_CONTROL, "no-store")];

pub fn routes() -> Router<App> {
    let mut router = Router::new()
        .route("/.well-known/openid-configuration", get(server_metadata))
        .route("/oauth/register", post(register))
        .route("/oauth/authorize", get(authorize))
        .route("/oauth/token", post(token))
        .route("/api/oauth/consent/{id}", get(consent))
        .route("/api/oauth/consent/{id}/decision", post(decide));
    // Los clientes agregan al final la ruta del endpoint que quieren usar.
    for end in ["", "/", "/{*endpoint}"] {
        let server = format!("/.well-known/oauth-authorization-server{end}");
        let resource = format!("/.well-known/oauth-protected-resource{end}");
        router = router
            .route(&server, get(server_metadata))
            .route(&resource, get(resource_metadata));
    }
    router
}

impl IntoResponse for OAuthError {
    fn into_response(self) -> Response {
        let body = json!({ "error": self.error, "error_description": self.description });
        (self.status, Json(body)).into_response()
    }
}

/// Cuenta el pedido, y contesta por él si esa dirección ya hizo demasiados.
async fn limited(app: &App, client: &Client, what: &str, max: u64) -> Option<Response> {
    let limiter = RateLimiter::new(app.shared.clone(), "oauth");
    let key = format!("{what}:{}", client.ip);
    limiter.record_failure(&key, WINDOW_SECONDS).await;
    let wait = limiter.blocked_for(&key, max).await?;
    let error = OAuthError {
        status: StatusCode::TOO_MANY_REQUESTS,
        error: "temporarily_unavailable",
        description: "Too many requests.".into(),
    };
    Some(([(header::RETRY_AFTER, wait.to_string())], error).into_response())
}

async fn server_metadata(BaseUrl(base): BaseUrl) -> Response {
    (NO_STORE, Json(oauth::server_metadata(&base))).into_response()
}

async fn resource_metadata(BaseUrl(base): BaseUrl) -> Response {
    (NO_STORE, Json(oauth::resource_metadata(&base))).into_response()
}

async fn register(State(app): State<App>, client: Client, body: Payload) -> Response {
    if let Some(refused) = limited(&app, &client, "oreg", MAX_REGISTRATIONS).await {
        return refused;
    }
    let body = body.value.unwrap_or_default();
    match oauth::register(&app, &body).await {
        Ok(made) => (StatusCode::CREATED, Json(made)).into_response(),
        Err(error) => error.into_response(),
    }
}

async fn authorize(
    State(app): State<App>,
    client: Client,
    query: Query,
) -> Result<Response, ApiError> {
    if let Some(refused) = limited(&app, &client, "oflow", MAX_REQUESTS).await {
        return Ok(refused);
    }
    if let Err(error) = crate::db::oauth::clean(&app.db).await {
        tracing::warn!(error = %format!("{error:#}"), "cannot delete expired OAuth requests");
    }
    let redirect = |url: String| (StatusCode::FOUND, [(header::LOCATION, url)]);
    Ok(match oauth::authorize(&app, &query).await? {
        Start::Redirect(url) => redirect(url).into_response(),
        Start::Refused(message) => (
            StatusCode::BAD_REQUEST,
            [(header::CONTENT_TYPE, "text/html")],
            format!(
                "<!doctype html><meta charset=\"utf-8\"><title>Authorization error</title>\
                 <body style=\"font-family:system-ui;max-width:32rem;margin:4rem auto;color:#1f2937\">\
                 <h2>Authorization error</h2><p>{message}</p></body>"
            ),
        )
            .into_response(),
        Start::Consent { id, binding } => {
            let secure = if app.env.production { " Secure;" } else { "" };
            let seconds = PENDING_FOR.whole_seconds();
            let cookie = format!(
                "{BINDING_COOKIE}={binding}; Max-Age={seconds}; Path=/; HttpOnly;{secure} SameSite=Lax"
            );
            let to = redirect(format!("/oauth/consent?req={}", encode(&id)));
            ([(header::SET_COOKIE, cookie)], to).into_response()
        }
    })
}

async fn token(State(app): State<App>, client: Client, body: Payload) -> Response {
    let answer = match limited(&app, &client, "oflow", MAX_REQUESTS).await {
        Some(refused) => refused,
        None => {
            let body = body.value.unwrap_or_default();
            match oauth::token(&app, &body).await {
                Ok(tokens) => Json(tokens).into_response(),
                Err(error) => error.into_response(),
            }
        }
    };
    (NO_STORE, answer).into_response()
}

fn binding(headers: &HeaderMap) -> String {
    cookie(headers, BINDING_COOKIE).unwrap_or_default()
}

/// La ve quien ingresó, tenga los permisos que tenga: el token que se da vale solo por lo que esa persona ya
/// puede usar.
async fn consent(
    State(app): State<App>,
    _: Session,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Result<Json<Value>, OAuthError> {
    let consent: Consent = oauth::consent(&app, &id, &binding(&headers)).await?;
    Ok(Json(json!({ "consent": consent })))
}

async fn decide(
    State(app): State<App>,
    session: Session,
    Path(id): Path<String>,
    headers: HeaderMap,
    body: Payload,
) -> Result<Json<Value>, OAuthError> {
    let approved = body.value.unwrap_or_default()["approve"] == true;
    let (binding, user) = (binding(&headers), &session.user.id);
    let redirect = oauth::decide(&app, &id, &binding, user, approved).await?;
    Ok(Json(json!({ "redirect": redirect })))
}
