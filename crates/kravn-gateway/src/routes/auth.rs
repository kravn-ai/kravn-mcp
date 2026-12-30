//! Ingreso, registro y sesiones propias. Espejo de `routes/auth.routes.ts`.

use crate::auth::guard::Session;
use crate::auth::service::{Client, SignedIn};
use crate::auth::sso::AuthConfig;
use crate::contracts::auth::{LoginRequest, RegisterRequest, LOGIN, REGISTER};
use crate::crypto::HashTurn;
use crate::db::{sessions, tokens, users};
use crate::http::{body::Payload, error::ApiError, Json};
use crate::services::App;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::{delete, get, post};
use axum::Router;
use serde_json::{json, Value};

pub fn routes() -> Router<App> {
    Router::new()
        .route("/api/auth/login", post(login))
        .route("/api/auth/register", post(register))
        .route("/api/auth/exchange", post(exchange))
        .route("/api/auth/me", get(me))
        .route("/api/auth/logout", post(logout))
        .route("/api/auth/refresh", post(refresh))
        .route("/api/auth/sessions", get(list))
        .route("/api/auth/sessions/revoke-others", post(revoke_others))
        .route("/api/auth/sessions/{jti}", delete(revoke))
}

fn blocked(wait: u64) -> ApiError {
    let message = format!("Too many login attempts. Try again in {wait}s.");
    ApiError::too_many_attempts(message, wait)
}

async fn login(
    State(app): State<App>,
    client: Client,
    body: Payload,
) -> Result<Json<SignedIn>, ApiError> {
    let settings = app.settings.get();
    if !settings.auth.password_login_enabled {
        return Err(ApiError::forbidden(
            "password_login_disabled",
            "Local password login is disabled. Use single sign-on.",
        ));
    }
    let request: LoginRequest = body.parse(&LOGIN)?;
    let limit = &settings.auth.login_rate_limit;
    let by_ip = format!("ip:{}", client.ip);
    let by_email = format!("email:{}", request.email.to_lowercase());
    // Con el correo bloqueado no se mira la contraseña, salvo desde una IP que no falló nunca: si no, cualquiera
    // dejaría afuera a otra persona probando claves con su dirección. Quien prueba desde muchas IP tiene un solo
    // intento en cada una.
    let check = || async {
        if limit.enabled {
            let logins = &app.logins;
            let mut wait = logins.blocked_for(&by_ip, limit.max_attempts).await;
            if wait.is_none() && logins.blocked_for(&by_ip, 1).await.is_some() {
                wait = logins.blocked_for(&by_email, limit.max_attempts).await;
            }
            if let Some(wait) = wait {
                return Err(blocked(wait));
            }
        }
        Ok(())
    };
    check().await?;
    // En una ráfaga todos pasan ese control antes de que se anote el primer fallo: se repite al llegar el
    // turno de calcular.
    let turn = HashTurn::wait().await;
    check().await?;
    let attempt = app.auth.login(turn, &request.email, &request.password);
    let user = match attempt.await {
        Ok(user) => user,
        Err(error) if limit.enabled && error.status() == StatusCode::UNAUTHORIZED => {
            let mut wait = None;
            for key in [&by_ip, &by_email] {
                app.logins.record_failure(key, limit.window_seconds).await;
                wait = wait.max(app.logins.blocked_for(key, limit.max_attempts).await);
            }
            return Err(wait.map_or(error, blocked));
        }
        Err(error) => return Err(error),
    };
    // El de la IP queda: con una cuenta propia se lo podría reiniciar cada tanto y seguir probando con las ajenas.
    if limit.enabled {
        app.logins.clear(&by_email).await;
    }
    Ok(Json(app.auth.open_session(&user, &client).await?))
}

async fn register(
    State(app): State<App>,
    client: Client,
    body: Payload,
) -> Result<(StatusCode, Json<SignedIn>), ApiError> {
    let settings = app.settings.get();
    if !settings.auth.password_login_enabled {
        return Err(ApiError::forbidden(
            "password_login_disabled",
            "Local accounts are disabled. Use single sign-on.",
        ));
    }
    let limit = &settings.auth.login_rate_limit;
    let key = format!("reg:{}", client.ip);
    if limit.enabled {
        if let Some(wait) = app.logins.blocked_for(&key, limit.max_attempts).await {
            let message = format!("Too many attempts. Try again in {wait}s.");
            return Err(ApiError::too_many_attempts(message, wait));
        }
    }
    let request: RegisterRequest = body.parse(&REGISTER)?;
    // El correo de un administrador de SSO solo puede tener cuenta entrando por SSO: si no, alguien podría
    // crearla antes, con su propia contraseña.
    let sso = AuthConfig::load(&app.db).await?;
    if sso.is_admin_email(&request.email) {
        return Err(ApiError::forbidden(
            "reserved_email",
            "This email is reserved for single sign-on.",
        ));
    }
    let user = match app.auth.register(&request).await {
        Ok(user) => user,
        Err(error) => {
            if limit.enabled && error.status().is_client_error() {
                app.logins.record_failure(&key, limit.window_seconds).await;
            }
            return Err(error);
        }
    };
    let signed_in = app.auth.open_session(&user, &client).await?;
    Ok((StatusCode::CREATED, Json(signed_in)))
}

async fn exchange(
    State(app): State<App>,
    client: Client,
    body: Payload,
) -> Result<Json<SignedIn>, ApiError> {
    let code = body.value.as_ref().and_then(|v| v["code"].as_str());
    let Some(code) = code.filter(|c| !c.is_empty()) else {
        return Err(ApiError::bad_request("invalid_request", "Missing code."));
    };
    Ok(Json(app.auth.exchange(code, &client).await?))
}

async fn me(session: Session) -> Json<Value> {
    Json(json!({ "user": session.user }))
}

async fn logout(State(app): State<App>, session: Session) -> Result<Json<Value>, ApiError> {
    app.auth.close_session(&session.jti).await?;
    Ok(Json(json!({ "ok": true })))
}

/// Cambia el token por uno nuevo y anula el anterior.
async fn refresh(
    State(app): State<App>,
    session: Session,
    client: Client,
) -> Result<Json<SignedIn>, ApiError> {
    let user = users::by_id(&app.db, &session.user.id).await?;
    let Some(user) = user.filter(|u| !u.disabled) else {
        return Err(ApiError::unauthorized(
            "unauthenticated",
            "Session no longer valid.",
        ));
    };
    let signed_in = app.auth.open_session(&user, &client).await?;
    app.auth.close_session(&session.jti).await?;
    Ok(Json(signed_in))
}

async fn list(State(app): State<App>, session: Session) -> Result<Json<Value>, ApiError> {
    let open = sessions::active_for_user(&app.db, &session.user.id).await?;
    let list: Vec<Value> = open
        .into_iter()
        .map(|s| {
            json!({
                "jti": s.jti,
                "createdAt": s.created_at,
                "lastSeenAt": s.last_seen_at,
                "expiresAt": s.expires_at,
                "ip": s.ip,
                "userAgent": s.user_agent,
                "current": s.jti == session.jti,
            })
        })
        .collect();
    Ok(Json(json!({ "sessions": list })))
}

/// Cierra una sesión propia. La de otro responde igual que una que no existe.
async fn revoke(
    State(app): State<App>,
    session: Session,
    Path(jti): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let found = sessions::get(&app.db, &jti).await?;
    if found.is_none_or(|s| s.user_id != session.user.id) {
        return Err(ApiError::not_found("Session not found."));
    }
    app.auth.close_session(&jti).await?;
    Ok(Json(json!({ "ok": true })))
}

async fn revoke_others(State(app): State<App>, session: Session) -> Result<Json<Value>, ApiError> {
    let closed = sessions::revoke_all(&app.db, &session.user.id, Some(&session.jti)).await?;
    for jti in &closed {
        tokens::revoke(&app.db, jti).await?;
    }
    Ok(Json(json!({ "ok": true, "revoked": closed.len() })))
}
