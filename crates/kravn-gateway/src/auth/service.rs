//! Alta inicial, ingreso, registro y emisión de sesiones. Espejo de `auth/auth.service.ts`.

use super::jwt::{Jwt, Scope, Subject};
use super::AuthUser;
use crate::contracts::auth::{RegisterRequest, SetupRequest};
use crate::crypto::{hash_password, verify_password, HashTurn};
use crate::db::users::{self, NewUser, User};
use crate::db::{is_duplicate, now, sessions, teams, timestamp, tokens, Store};
use crate::http::error::ApiError;
use crate::settings::Settings;
use serde::Serialize;
use serde_json::json;
use std::sync::Arc;
use tokio::sync::Mutex;

/// Lo que recibe el panel al ingresar.
#[derive(Debug, Serialize)]
pub struct SignedIn {
    pub token: String,
    pub user: AuthUser,
}

/// Desde dónde se pide: queda en la lista de sesiones.
#[derive(Debug, Clone, Default)]
pub struct Client {
    pub ip: String,
    pub user_agent: String,
}

pub struct AuthService {
    db: Store,
    settings: Arc<Settings>,
    jwt: Arc<Jwt>,
    /// El alta inicial se atiende de a una: dos a la vez verían la base vacía y crearían dos dueños.
    setting_up: Mutex<()>,
}

impl AuthService {
    pub fn new(db: Store, settings: Arc<Settings>, jwt: Arc<Jwt>) -> Self {
        Self {
            db,
            settings,
            jwt,
            setting_up: Mutex::new(()),
        }
    }

    pub async fn setup_required(&self) -> anyhow::Result<bool> {
        Ok(users::count(&self.db).await? == 0)
    }

    async fn create_admin(&self, email: &str, name: &str, password: &str) -> anyhow::Result<User> {
        let password_hash = hash_password(password).await?;
        let user = NewUser {
            email,
            name,
            role: "admin",
            password_hash: &password_hash,
        };
        let user = users::create(&self.db, user).await?;
        teams::ensure_admin_membership(&self.db, &user.id).await?;
        Ok(user)
    }

    /// Crea el primer administrador con los datos del entorno, si vinieron y todavía no hay cuentas.
    pub async fn bootstrap(&self, email: &str, password: &str) -> anyhow::Result<()> {
        if email.is_empty() || password.is_empty() || !self.setup_required().await? {
            return Ok(());
        }
        self.create_admin(email, "Administrator", password).await?;
        tracing::info!(email, "bootstrapped admin user from environment");
        Ok(())
    }

    /// El asistente de la primera vez. Solo funciona mientras no haya cuentas.
    pub async fn setup(&self, request: &SetupRequest) -> Result<User, ApiError> {
        let _turn = self.setting_up.lock().await;
        if !self.setup_required().await? {
            return Err(ApiError::conflict(
                "already_initialized",
                "Kravn is already set up.",
            ));
        }
        let name = if request.name.is_empty() {
            "Administrator"
        } else {
            &request.name
        };
        let user = self
            .create_admin(&request.email, name, &request.password)
            .await?;
        if let Some(name) = &request.instance_name {
            self.settings
                .update(&json!({ "general": { "instanceName": name } }))
                .await?
                .map_err(anyhow::Error::from)?;
        }
        tracing::info!(email = %user.email, "initial admin created via setup wizard");
        Ok(user)
    }

    /// El turno lo pide quien llama, para volver a mirar el límite de intentos después de la espera.
    pub async fn login(
        &self,
        turn: HashTurn,
        email: &str,
        password: &str,
    ) -> Result<User, ApiError> {
        let user = users::by_email(&self.db, email).await?;
        // Sin cuenta se hace el mismo trabajo: si no, el tiempo de respuesta diría qué correos existen.
        let stored = user.as_ref().map_or(NO_ACCOUNT, |u| &u.password_hash);
        let matches = verify_password(turn, password, stored).await;
        match user {
            Some(user) if matches && user.disabled => Err(ApiError::account_disabled()),
            Some(user) if matches => Ok(user),
            _ => Err(ApiError::unauthorized(
                "invalid_credentials",
                "Invalid email or password.",
            )),
        }
    }

    pub async fn register(&self, request: &RegisterRequest) -> Result<User, ApiError> {
        if !self.settings.get().auth.public_registration_enabled {
            return Err(ApiError::forbidden(
                "registration_disabled",
                "Public registration is disabled.",
            ));
        }
        let taken = || ApiError::conflict("email_taken", "That email is already registered.");
        if users::by_email(&self.db, &request.email).await?.is_some() {
            return Err(taken());
        }
        let password_hash = hash_password(&request.password).await?;
        let user = NewUser {
            email: &request.email,
            name: &request.name,
            role: "viewer",
            password_hash: &password_hash,
        };
        match users::create(&self.db, user).await {
            Err(e) if is_duplicate(&e) => Err(taken()),
            other => Ok(other?),
        }
    }

    /// Abre una sesión: firma el token y la anota, para poder listarla, vencerla y cerrarla.
    pub async fn open_session(&self, user: &User, client: &Client) -> anyhow::Result<SignedIn> {
        let ttl = time::Duration::minutes(self.settings.get().auth.session_ttl_minutes as i64);
        let subject = Subject {
            user_id: &user.id,
            email: &user.email,
            role: &user.role,
        };
        let (token, jti) = self.jwt.sign(subject, None, ttl)?;
        let session = sessions::NewSession {
            jti: &jti,
            user_id: &user.id,
            expires_at: &timestamp(time::OffsetDateTime::now_utc() + ttl),
            ip: &client.ip,
            user_agent: &client.user_agent,
        };
        sessions::create(&self.db, session).await?;
        let teams = teams::ids_for_user(&self.db, &user.id).await?;
        let user = AuthUser::new(user, teams);
        Ok(SignedIn { token, user })
    }

    pub async fn close_session(&self, jti: &str) -> anyhow::Result<()> {
        tokens::revoke(&self.db, jti).await?;
        sessions::revoke(&self.db, jti).await
    }

    /// Cierra las sesiones de una cuenta y le quita los permisos a los clientes que conectó por OAuth.
    pub async fn sign_out_everywhere(
        &self,
        user_id: &str,
        except: Option<&str>,
    ) -> anyhow::Result<()> {
        users::drop_oauth_grants(&self.db, user_id).await?;
        for jti in sessions::revoke_all(&self.db, user_id, except).await? {
            tokens::revoke(&self.db, &jti).await?;
        }
        Ok(())
    }

    /// Cambia por una sesión el código de un solo uso con el que vuelve el ingreso por SSO. Así el token de
    /// sesión no pasa por la barra de direcciones.
    pub async fn exchange(&self, code: &str, client: &Client) -> Result<SignedIn, ApiError> {
        let invalid = |message| ApiError::unauthorized("invalid_code", message);
        let claims = self
            .jwt
            .verify(code)
            .map_err(|_| invalid("Invalid or expired handoff code."))?;
        if claims.scope() != Some(Scope::Handoff.name()) {
            return Err(invalid("Invalid handoff code."));
        }
        if !tokens::consume(&self.db, &claims.jti).await {
            return Err(invalid("Code already used."));
        }
        let Some(user) = users::by_id(&self.db, &claims.sub).await? else {
            return Err(invalid("Account no longer exists."));
        };
        if user.disabled {
            return Err(ApiError::account_disabled());
        }
        Ok(self.open_session(&user, client).await?)
    }
}

/// Un hash que no corresponde a ninguna contraseña, con el tamaño de los reales.
const NO_ACCOUNT: &str = "scrypt$AAAAAAAAAAAAAAAAAAAAAA==$AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA==";

/// Minutos desde la última actividad. `None` si la fecha guardada no se entiende.
pub(super) fn idle_time(last_seen_at: &str) -> Option<time::Duration> {
    use time::format_description::well_known::Rfc3339;
    let parse = |text: &str| time::OffsetDateTime::parse(text, &Rfc3339).ok();
    Some(parse(&now())? - parse(last_seen_at)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::testing::stores;

    async fn services() -> Vec<(Store, AuthService)> {
        let mut out = Vec::new();
        for db in stores().await {
            let settings = Arc::new(Settings::load(db.clone()).await.unwrap());
            let jwt = Arc::new(Jwt::new("secreto-de-prueba"));
            out.push((db.clone(), AuthService::new(db, settings, jwt)));
        }
        out
    }

    async fn login(auth: &AuthService, email: &str, password: &str) -> Result<User, ApiError> {
        auth.login(HashTurn::wait().await, email, password).await
    }

    fn request(email: &str) -> SetupRequest {
        SetupRequest {
            email: email.into(),
            password: "12345678".into(),
            name: String::new(),
            instance_name: Some("Mi Kravn".into()),
        }
    }

    #[tokio::test]
    async fn the_first_admin_is_created_once_and_can_enter_the_console() {
        for (db, auth) in services().await {
            let user = auth.setup(&request("Ana@B.co")).await.unwrap();
            assert_eq!(
                (user.role.as_str(), user.name.as_str()),
                ("admin", "Administrator")
            );
            assert_eq!(teams::ids_for_user(&db, &user.id).await.unwrap().len(), 1);
            assert_eq!(auth.settings.get().general.instance_name, "Mi Kravn");
            let again = auth.setup(&request("otro@b.co")).await.unwrap_err();
            assert_eq!(again.code(), "already_initialized");
        }
    }

    #[tokio::test]
    async fn two_setups_at_once_create_a_single_owner() {
        for (db, auth) in services().await {
            let (a, b) = (request("a@b.co"), request("b@b.co"));
            let (a, b) = tokio::join!(auth.setup(&a), auth.setup(&b));
            assert_eq!(a.is_ok() as u8 + b.is_ok() as u8, 1);
            assert_eq!(users::count(&db).await.unwrap(), 1);
        }
    }

    #[tokio::test]
    async fn the_environment_admin_is_only_for_an_empty_database() {
        for (db, auth) in services().await {
            auth.bootstrap("", "12345678").await.unwrap();
            assert!(auth.setup_required().await.unwrap());
            auth.bootstrap("a@b.co", "12345678").await.unwrap();
            auth.bootstrap("b@b.co", "12345678").await.unwrap();
            assert_eq!(users::count(&db).await.unwrap(), 1);
            assert!(login(&auth, "a@b.co", "12345678").await.is_ok());
        }
    }

    #[tokio::test]
    async fn a_wrong_password_and_a_missing_account_look_the_same() {
        for (db, auth) in services().await {
            auth.setup(&request("a@b.co")).await.unwrap();
            let wrong = login(&auth, "a@b.co", "otra").await.unwrap_err();
            let missing = login(&auth, "nadie@b.co", "otra").await.unwrap_err();
            assert_eq!(wrong.code(), "invalid_credentials");
            assert_eq!(wrong.code(), missing.code());
            db.run("UPDATE users SET disabled = 1", &[]).await.unwrap();
            // Que la cuenta está apagada solo lo sabe quien tiene la contraseña.
            let wrong = login(&auth, "a@b.co", "otra").await.unwrap_err();
            assert_eq!(wrong.code(), "invalid_credentials");
            let right = login(&auth, "a@b.co", "12345678").await.unwrap_err();
            assert_eq!(right.code(), "account_disabled");
        }
    }

    #[tokio::test]
    async fn a_handoff_code_opens_one_session() {
        for (_, auth) in services().await {
            let user = auth.setup(&request("a@b.co")).await.unwrap();
            let code = |scope| {
                let subject = Subject {
                    user_id: &user.id,
                    email: &user.email,
                    role: &user.role,
                };
                auth.jwt
                    .sign(subject, scope, time::Duration::MINUTE)
                    .unwrap()
                    .0
            };
            let client = Client::default();
            let handoff = code(Some(Scope::Handoff));
            assert!(auth.exchange(&handoff, &client).await.is_ok());
            let again = auth.exchange(&handoff, &client).await.unwrap_err();
            assert_eq!(again.code(), "invalid_code");
            for other in [code(None), code(Some(Scope::Mcp)), "basura".into()] {
                let refused = auth.exchange(&other, &client).await.unwrap_err();
                assert_eq!(refused.code(), "invalid_code");
            }
        }
    }

    #[test]
    fn idle_time_needs_a_readable_date() {
        assert!(idle_time("2020-01-01T00:00:00.000Z").unwrap() > time::Duration::DAY);
        assert_eq!(idle_time("ayer"), None);
    }
}
