//! La puerta de la API de control. Espejo de `auth/plugin.ts`.
//!
//! Un manejador que pide `Session` solo corre con una sesión válida. Lo que administra la plataforma pide
//! además un permiso con `session.require(…)`.

use super::service::idle_time;
use super::{jwt::Scope, AuthUser};
use crate::contracts::permissions::{permission_matches, PLATFORM_ADMIN_TEAM_ID};
use crate::db::{sessions, teams, tokens, users};
use crate::http::{audit::Actor, error::ApiError};
use crate::services::App;
use axum::extract::FromRequestParts;
use axum::http::{header, request::Parts, HeaderMap, Method};
use percent_encoding::percent_decode_str;
use time::Duration;

const TOKEN_COOKIE: &str = "kravn_token";
const CSRF_COOKIE: &str = "kravn_csrf";
/// La última actividad se anota como mucho una vez por minuto, para no escribir en cada pedido.
const TOUCH_EVERY: Duration = Duration::MINUTE;

pub struct Session {
    pub user: AuthUser,
    pub jti: String,
}

impl Session {
    /// Deja pasar a la consola solo a su equipo, y a lo pedido solo con ese permiso. Un administrador entra
    /// siempre: que falte su fila en el equipo no puede dejarlo afuera.
    pub fn require(&self, permission: &str) -> Result<(), ApiError> {
        let user = &self.user;
        if user.role != "admin" && !user.teams.iter().any(|t| t == PLATFORM_ADMIN_TEAM_ID) {
            return Err(ApiError::forbidden(
                "not_platform_admin",
                "Access to the administration console is restricted to the Platform Administrator Team.",
            ));
        }
        if !permission_matches(&user.permissions, permission) {
            return Err(ApiError::forbidden(
                "forbidden",
                "You do not have permission to do that.",
            ));
        }
        Ok(())
    }
}

impl Session {
    /// Para lo que queda abierto: si mientras tanto la cerraron o deshabilitaron la cuenta, da `false`.
    pub async fn is_open(&self, app: &App) -> bool {
        let check = async {
            let revoked = tokens::is_revoked(&app.db, &self.jti).await?;
            let closed = sessions::get(&app.db, &self.jti)
                .await?
                .is_some_and(|s| s.revoked);
            let user = users::by_id(&app.db, &self.user.id).await?;
            Ok(!revoked && !closed && user.is_some_and(|u| !u.disabled))
        };
        let open: anyhow::Result<bool> = check.await;
        open.unwrap_or(false)
    }
}

pub fn bearer(headers: &HeaderMap) -> Option<&str> {
    let value = headers.get(header::AUTHORIZATION)?.to_str().ok()?;
    Some(value.strip_prefix("Bearer ")?.trim())
}

/// La persona detrás de un token de sesión o de OAuth, para lo que no pasa por `Session`. Lo que falle
/// adentro niega. Los tokens de un solo uso no sirven: valen solo donde se canjean.
pub async fn token_user(app: &App, token: &str) -> Option<AuthUser> {
    let claims = app.jwt.verify(token).ok()?;
    if claims.scope().is_some_and(|s| s != Scope::Mcp.name()) {
        return None;
    }
    let check = async {
        if tokens::is_revoked(&app.db, &claims.jti).await? {
            return Ok(None);
        }
        let Some(user) = users::by_id(&app.db, &claims.sub).await? else {
            return Ok(None);
        };
        if user.disabled {
            return Ok(None);
        }
        let teams = teams::ids_for_user(&app.db, &user.id).await?;
        Ok(Some(AuthUser::new(&user, teams)))
    };
    let result: anyhow::Result<Option<AuthUser>> = check.await;
    result.unwrap_or_else(|error| {
        tracing::error!(error = %format!("{error:#}"), "authentication check failed; denying");
        None
    })
}

pub fn cookie(headers: &HeaderMap, name: &str) -> Option<String> {
    let all = headers.get_all(header::COOKIE);
    let mut pairs = all
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .filter_map(|pair| pair.trim().split_once('='));
    let (_, value) = pairs.find(|(key, _)| *key == name)?;
    let value = value.trim_matches('"');
    Some(percent_decode_str(value).decode_utf8_lossy().into_owned())
}

fn unauthenticated() -> ApiError {
    ApiError::unauthorized("unauthenticated", "Authentication required.")
}

/// Lo que falle adentro niega el acceso: una base caída no puede abrir la puerta.
fn denied(error: anyhow::Error) -> ApiError {
    tracing::error!(error = %format!("{error:#}"), "authentication check failed; denying");
    ApiError::unauthorized("invalid_token", "Invalid or expired token.")
}

/// Un token que llega en una cookie lo manda el navegador solo, también desde otro sitio. Para cambiar algo
/// tiene que venir además el valor de la cookie CSRF en un encabezado, que otro sitio no puede leer.
fn check_csrf(parts: &Parts) -> Result<(), ApiError> {
    if matches!(parts.method, Method::GET | Method::HEAD | Method::OPTIONS) {
        return Ok(());
    }
    let sent = parts
        .headers
        .get("x-csrf-token")
        .and_then(|v| v.to_str().ok());
    match (cookie(&parts.headers, CSRF_COOKIE), sent) {
        (Some(expected), Some(sent)) if !sent.is_empty() && expected == sent => Ok(()),
        _ => Err(ApiError::forbidden(
            "csrf",
            "Invalid or missing CSRF token.",
        )),
    }
}

impl FromRequestParts<App> for Session {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, app: &App) -> Result<Self, ApiError> {
        let from_header = bearer(&parts.headers).map(str::to_owned);
        let from_cookie = from_header.is_none();
        let token = from_header
            .or_else(|| cookie(&parts.headers, TOKEN_COOKIE).filter(|t| !t.is_empty()))
            .ok_or_else(unauthenticated)?;

        let claims = app
            .jwt
            .verify(&token)
            .map_err(|_| ApiError::unauthorized("invalid_token", "Invalid or expired token."))?;
        // Un token con alcance vale solo en su propio endpoint.
        if claims.scope().is_some() {
            return Err(ApiError::forbidden(
                "wrong_scope",
                "This token cannot access the control-plane API.",
            ));
        }

        let revoked = || ApiError::unauthorized("token_revoked", "Session expired.");
        let is_revoked = tokens::is_revoked(&app.db, &claims.jti).await;
        if is_revoked.unwrap_or_else(|error| {
            tracing::error!(error = %format!("{error:#}"), "revocation check failed; denying");
            true
        }) {
            return Err(revoked());
        }

        let session = sessions::get(&app.db, &claims.jti).await.map_err(denied)?;
        if let Some(session) = session {
            if session.revoked {
                return Err(revoked());
            }
            let limit = Duration::minutes(app.settings.get().auth.idle_timeout_minutes as i64);
            let idle = idle_time(&session.last_seen_at).unwrap_or_default();
            if limit > Duration::ZERO && idle > limit {
                app.auth.close_session(&claims.jti).await.map_err(denied)?;
                return Err(ApiError::unauthorized(
                    "session_idle",
                    "Session timed out due to inactivity.",
                ));
            }
            if idle > TOUCH_EVERY {
                let (db, jti) = (app.db.clone(), claims.jti.clone());
                tokio::spawn(async move {
                    if let Err(error) = sessions::touch(&db, &jti).await {
                        tracing::warn!(error = %format!("{error:#}"), "cannot record session activity");
                    }
                });
            }
        }

        let user = users::by_id(&app.db, &claims.sub)
            .await
            .map_err(denied)?
            .ok_or_else(|| ApiError::unauthorized("unknown_user", "Account no longer exists."))?;
        if user.disabled {
            return Err(ApiError::account_disabled());
        }
        if from_cookie && app.settings.get().security.csrf_enabled {
            check_csrf(parts)?;
        }

        let teams = teams::ids_for_user(&app.db, &user.id)
            .await
            .map_err(denied)?;
        let user = AuthUser::new(&user, teams);
        if let Some(actor) = parts.extensions.get::<Actor>() {
            actor.set(&user);
        }
        Ok(Self {
            user,
            jti: claims.jti,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn session(role: &str, permissions: &[&str], teams: &[&str]) -> Session {
        let owned = |list: &[&str]| list.iter().map(|s| s.to_string()).collect();
        Session {
            jti: "j".into(),
            user: AuthUser {
                id: "u".into(),
                email: "a@b.co".into(),
                name: String::new(),
                role: role.into(),
                permissions: owned(permissions),
                teams: owned(teams),
            },
        }
    }

    #[test]
    fn the_console_is_closed_to_whoever_only_consumes() {
        let consumer = session("viewer", &["settings.read"], &["otro"]);
        let refused = consumer.require("settings.read").unwrap_err();
        assert_eq!(refused.code(), "not_platform_admin");
    }

    #[test]
    fn being_in_the_team_does_not_add_permissions() {
        let member = session("viewer", &["settings.read"], &[PLATFORM_ADMIN_TEAM_ID]);
        assert!(member.require("settings.read").is_ok());
        let refused = member.require("settings.write").unwrap_err();
        assert_eq!(refused.code(), "forbidden");
    }

    #[test]
    fn an_admin_enters_even_outside_the_team() {
        assert!(session("admin", &["*"], &[]).require("users.write").is_ok());
    }

    #[test]
    fn cookies_are_read_by_exact_name_and_decoded() {
        let mut headers = HeaderMap::new();
        headers.insert(
            header::COOKIE,
            "x_kravn_token=no; kravn_token=a%2Bb; kravn_csrf=\"c\""
                .parse()
                .unwrap(),
        );
        assert_eq!(cookie(&headers, TOKEN_COOKIE).as_deref(), Some("a+b"));
        assert_eq!(cookie(&headers, CSRF_COOKIE).as_deref(), Some("c"));
        assert_eq!(cookie(&headers, "token"), None);
    }

    #[test]
    fn only_the_bearer_scheme_counts() {
        let with = |value: &str| {
            let mut headers = HeaderMap::new();
            headers.insert(header::AUTHORIZATION, value.parse().unwrap());
            bearer(&headers).map(str::to_owned)
        };
        assert_eq!(with("Bearer  abc ").as_deref(), Some("abc"));
        assert_eq!(with("Basic abc"), None);
        assert_eq!(with("bearer abc"), None);
    }
}
