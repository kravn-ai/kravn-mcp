//! Ingreso con el proveedor de la empresa. Espejo de `auth/sso.service.ts`: la configuración guardada, los
//! dos ingresos y a qué cuenta corresponde quien entra. Cómo se habla con cada proveedor está en `oidc` y
//! `saml`.

pub mod metadata;
pub mod oidc;
mod saml;
mod xmldsig;

use super::jwt::{Scope, Subject};
use crate::contracts::sso::UpdateAuthConfig;
use crate::crypto::{hash_password, new_jti, Encryptor};
use crate::db::settings::{read, write, Document};
use crate::db::users::{self, Changes, NewUser, User};
use crate::db::{is_duplicate, teams, tokens, Store};
use crate::http::error::ApiError;
use crate::services::Services;
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::time::Duration;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct OAuthProvider {
    pub id: String,
    pub label: String,
    pub discovery_url: String,
    pub client_id: String,
    pub client_secret_enc: String,
    pub scopes: Vec<String>,
    pub enabled: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Saml {
    pub enabled: bool,
    pub label: String,
    pub entry_point: String,
    pub issuer: String,
    pub idp_issuer: String,
    pub idp_cert_enc: String,
    pub email_attribute: String,
}

impl Default for Saml {
    fn default() -> Self {
        Self {
            enabled: false,
            label: "SAML".into(),
            entry_point: String::new(),
            issuer: "kravn".into(),
            idp_issuer: String::new(),
            idp_cert_enc: String::new(),
            email_attribute: "email".into(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct AuthConfig {
    pub oauth_providers: Vec<OAuthProvider>,
    pub saml: Saml,
    pub auto_provision: bool,
    pub default_role: String,
    /// En minúsculas. Quien ingresa por SSO con uno de estos correos queda como administrador.
    pub admin_emails: Vec<String>,
}

impl Default for AuthConfig {
    fn default() -> Self {
        Self {
            oauth_providers: Vec::new(),
            saml: Saml::default(),
            auto_provision: true,
            default_role: "viewer".into(),
            admin_emails: Vec::new(),
        }
    }
}

/// Un botón de ingreso del panel. No lleva secretos.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Method {
    pub kind: &'static str,
    pub id: String,
    pub label: String,
}

impl AuthConfig {
    /// Si no se entiende, falla. Seguir con una vacía perdería la lista de correos reservados para los
    /// administradores, y cualquiera podría registrarlos.
    pub async fn load(db: &Store) -> Result<Self> {
        match read(db, Document::Auth).await? {
            Some(stored) => {
                serde_json::from_str(&stored).context("stored SSO configuration is not readable")
            }
            None => Ok(Self::default()),
        }
    }

    pub async fn save(&self, db: &Store) -> Result<()> {
        write(db, Document::Auth, &serde_json::to_string(self)?).await?;
        tracing::info!("SSO/auth configuration updated");
        Ok(())
    }

    /// Esta configuración con un cambio del panel. Los secretos que no vinieron quedan como estaban: el panel
    /// nunca los recibe, así que no los puede devolver.
    pub fn updated(&self, input: UpdateAuthConfig, encryptor: &Encryptor) -> Result<Self> {
        let mut admin_emails: Vec<String> = Vec::new();
        for email in input.admin_emails {
            let email = email.trim().to_lowercase();
            if !email.is_empty() && !admin_emails.contains(&email) {
                admin_emails.push(email);
            }
        }
        let providers = input.oauth_providers.into_iter().map(|p| {
            let secret = p.client_secret.filter(|s| !s.is_empty());
            let client_secret_enc = match secret {
                Some(secret) => encryptor.encrypt(&secret)?,
                None => {
                    let previous = self.oauth_providers.iter().find(|old| old.id == p.id);
                    previous
                        .map(|old| old.client_secret_enc.clone())
                        .unwrap_or_default()
                }
            };
            Ok(OAuthProvider {
                id: p.id,
                label: p.label,
                discovery_url: p.discovery_url,
                client_id: p.client_id,
                client_secret_enc,
                scopes: p.scopes,
                enabled: p.enabled,
            })
        });
        let saml = input.saml;
        let idp_cert_enc = match saml.idp_cert.filter(|c| !c.is_empty()) {
            Some(certificate) => {
                encryptor.encrypt(&metadata::normalize_certificates(&certificate))?
            }
            None => self.saml.idp_cert_enc.clone(),
        };
        Ok(Self {
            oauth_providers: providers.collect::<Result<_>>()?,
            saml: Saml {
                enabled: saml.enabled,
                label: saml.label,
                entry_point: saml.entry_point,
                issuer: saml.issuer,
                idp_issuer: saml.idp_issuer,
                idp_cert_enc,
                email_attribute: saml.email_attribute,
            },
            auto_provision: input.auto_provision,
            default_role: input.default_role,
            admin_emails,
        })
    }

    /// Lo que ve el panel: de los secretos, solo si están.
    pub fn view(&self, base_url: &str) -> Value {
        let providers = self.oauth_providers.iter().map(|p| {
            json!({
                "id": p.id,
                "label": p.label,
                "discoveryUrl": p.discovery_url,
                "clientId": p.client_id,
                "clientSecretSet": !p.client_secret_enc.is_empty(),
                "scopes": p.scopes,
                "enabled": p.enabled,
            })
        });
        json!({
            "oauthProviders": providers.collect::<Vec<_>>(),
            "saml": {
                "enabled": self.saml.enabled,
                "label": self.saml.label,
                "entryPoint": self.saml.entry_point,
                "issuer": self.saml.issuer,
                "idpIssuer": self.saml.idp_issuer,
                "idpCertSet": !self.saml.idp_cert_enc.is_empty(),
                "emailAttribute": self.saml.email_attribute,
            },
            "autoProvision": self.auto_provision,
            "defaultRole": self.default_role,
            "adminEmails": self.admin_emails,
            "samlCallbackUrl": saml_callback(base_url),
        })
    }

    fn provider(&self, id: &str) -> Result<&OAuthProvider, ApiError> {
        let mut enabled = self.oauth_providers.iter().filter(|p| p.enabled);
        enabled
            .find(|p| p.id == id)
            .ok_or_else(|| ApiError::not_found("Unknown or disabled provider."))
    }

    /// Los que están prendidos y completos.
    pub fn methods(&self) -> Vec<Method> {
        let mut out: Vec<Method> = self
            .oauth_providers
            .iter()
            .filter(|p| p.enabled && !p.client_id.is_empty() && !p.discovery_url.is_empty())
            .map(|p| Method {
                kind: "oauth",
                id: p.id.clone(),
                label: p.label.clone(),
            })
            .collect();
        let saml = &self.saml;
        if saml.enabled && !saml.entry_point.is_empty() && !saml.idp_cert_enc.is_empty() {
            let label = if saml.label.is_empty() {
                "SAML"
            } else {
                &saml.label
            };
            out.push(Method {
                kind: "saml",
                id: "saml".into(),
                label: label.into(),
            });
        }
        out
    }

    pub fn is_admin_email(&self, email: &str) -> bool {
        self.admin_emails.contains(&email.trim().to_lowercase())
    }

    /// ¿Un administrador puede entrar por SSO? Hace falta para apagar las contraseñas sin dejar a todos
    /// afuera.
    pub fn has_reachable_admin(&self) -> bool {
        !self.methods().is_empty() && !self.admin_emails.is_empty()
    }
}

fn saml_callback(base_url: &str) -> String {
    format!("{base_url}/api/auth/sso/saml/callback")
}

/// Cuánto puede tardar alguien en ingresar en su proveedor.
const PENDING_FOR: Duration = Duration::from_secs(10 * 60);

fn pending_key(state: &str) -> String {
    format!("sso:pending:{state}")
}

/// Empieza un ingreso con OIDC: a dónde mandar el navegador.
pub async fn oauth_start(
    app: &Services,
    id: &str,
    base_url: &str,
    return_to: &str,
) -> Result<String, ApiError> {
    let config = AuthConfig::load(&app.db).await?;
    let provider = config.provider(id)?;
    let redirect_uri = format!("{base_url}/api/auth/sso/oauth/{id}/callback");
    let start = app.oidc.start(provider, redirect_uri, return_to);
    let (url, state, pending) = start.await?;
    let pending = serde_json::to_string(&pending).map_err(anyhow::Error::from)?;
    let key = pending_key(&state);
    app.shared.set(&key, &pending, PENDING_FOR).await;
    Ok(url)
}

/// El ingreso que empezó con este estado. Solo lo recibe el primero que lo pide.
pub async fn oauth_pending(
    app: &Services,
    id: &str,
    state: Option<&str>,
) -> Result<oidc::Pending, ApiError> {
    let stored = match state {
        Some(state) => app.shared.take(&pending_key(state)).await,
        None => None,
    };
    stored
        .and_then(|text| serde_json::from_str::<oidc::Pending>(&text).ok())
        .filter(|pending| pending.provider_id == id)
        .ok_or_else(|| {
            ApiError::bad_request("invalid_state", "Login session expired, please retry.")
        })
}

/// Termina un ingreso con OIDC. Devuelve el código de un solo uso con el que el panel abre la sesión.
pub async fn oauth_finish(
    app: &Services,
    pending: &oidc::Pending,
    answer: impl Fn(&str) -> Option<String>,
) -> Result<String, ApiError> {
    let config = AuthConfig::load(&app.db).await?;
    let provider = config.provider(&pending.provider_id)?;
    let secret = app.encryptor.decrypt(&provider.client_secret_enc)?;
    let finish = app.oidc.finish(provider, &secret, pending, answer);
    let who = finish.await?;
    sign_in(app, &config, &who.email, &who.name).await
}

fn saml_disabled() -> ApiError {
    ApiError::not_found("SAML is not enabled.")
}

pub async fn saml_start(
    app: &Services,
    base_url: &str,
    return_to: &str,
) -> Result<String, ApiError> {
    let config = AuthConfig::load(&app.db).await?;
    if !config.saml.enabled {
        return Err(saml_disabled());
    }
    let callback_url = saml_callback(base_url);
    let provider = config.saml.provider("", &callback_url);
    saml::request_url(&config.saml.entry_point, &provider, return_to)
        .map_err(|error| ApiError::bad_request("saml_failed", error.to_string()))
}

pub async fn saml_finish(
    app: &Services,
    base_url: &str,
    response: &str,
) -> Result<String, ApiError> {
    let config = AuthConfig::load(&app.db).await?;
    if !config.saml.enabled {
        return Err(saml_disabled());
    }
    let certificates = app.encryptor.decrypt(&config.saml.idp_cert_enc)?;
    let callback_url = saml_callback(base_url);
    let provider = config.saml.provider(&certificates, &callback_url);
    let now = time::OffsetDateTime::now_utc();
    let invalid = |message: String| ApiError::bad_request("saml_invalid", message);
    let who = saml::read_response(response, &provider, now).map_err(|e| invalid(e.to_string()))?;
    // Quien copie la respuesta de otro mientras todavía vale no puede volver a usarla.
    let used: String = Sha256::digest(who.assertion.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    if !tokens::consume(&app.db, &format!("saml:{used}")).await {
        return Err(invalid("This SAML response was already used.".into()));
    }
    sign_in(app, &config, &who.email, &who.name).await
}

impl Saml {
    fn provider<'a>(&'a self, certificates: &'a str, callback_url: &'a str) -> saml::Provider<'a> {
        let or = |value: &'a str, default| if value.is_empty() { default } else { value };
        saml::Provider {
            audience: or(&self.issuer, "kravn"),
            issuer: &self.idp_issuer,
            certificates,
            callback_url,
            email_attribute: or(&self.email_attribute, "email"),
        }
    }
}

/// Encuentra o crea la cuenta de quien ingresó, y firma el código con el que vuelve el navegador.
async fn sign_in(
    app: &Services,
    config: &AuthConfig,
    email: &str,
    name: &str,
) -> Result<String, ApiError> {
    let written = email.trim();
    let email = written.to_lowercase();
    // El signo de kelvin (K) pasa a minúscula como una k común: sería entrar con el correo de otro.
    if email.is_ascii() && !written.is_ascii() {
        return Err(ApiError::bad_request(
            "no_email",
            "The identity provider returned an email with characters that imitate others.",
        ));
    }
    let user = match users::by_email(&app.db, &email).await? {
        Some(user) => user,
        None => match create(app, config, &email, name).await? {
            Some(user) => user,
            // Otro ingreso de la misma persona la creó recién.
            None => users::by_email(&app.db, &email)
                .await?
                .context("the account created by another sign-in is gone")?,
        },
    };
    if user.disabled {
        return Err(ApiError::account_disabled());
    }
    let user = as_configured(app, config, user).await?;
    let subject = Subject {
        user_id: &user.id,
        email: &user.email,
        role: &user.role,
    };
    let ttl = time::Duration::minutes(2);
    let (code, _) = app.jwt.sign(subject, Some(Scope::Handoff), ttl)?;
    Ok(code)
}

/// Una contraseña que nadie conoce: a estas cuentas se entra solo por SSO.
async fn unusable_password() -> Result<String> {
    hash_password(&(new_jti() + &new_jti())).await
}

/// `None` si la cuenta ya existía.
async fn create(
    app: &Services,
    config: &AuthConfig,
    email: &str,
    name: &str,
) -> Result<Option<User>, ApiError> {
    let is_admin = config.is_admin_email(email);
    // La lista de administradores es un permiso explícito: vale aunque no se creen cuentas nuevas.
    if !config.auto_provision && !is_admin {
        return Err(ApiError::forbidden(
            "not_provisioned",
            "No account exists for this identity and auto-provisioning is off.",
        ));
    }
    let role = if is_admin {
        "admin"
    } else {
        &config.default_role
    };
    let new = NewUser {
        email,
        name: if name.is_empty() { email } else { name },
        role,
        password_hash: &unusable_password().await?,
    };
    match users::create(&app.db, new).await {
        Err(e) if is_duplicate(&e) => Ok(None),
        other => Ok(Some(other?)),
    }
}

/// Le da a la cuenta lo que le corresponde por la lista de administradores.
async fn as_configured(app: &Services, config: &AuthConfig, user: User) -> Result<User, ApiError> {
    let mut user = user;
    if config.is_admin_email(&user.email) && user.role != "admin" {
        // Alguien pudo haber registrado este correo antes de que se lo designara: esa contraseña y esas
        // sesiones no pueden quedar con permisos de administrador. Se cierran antes de dar el rol.
        let password = Changes {
            password_hash: Some(unusable_password().await?),
            ..Changes::default()
        };
        users::update(&app.db, &user.id, password).await?;
        app.auth.sign_out_everywhere(&user.id, None).await?;
        let role = Changes {
            role: Some("admin".into()),
            ..Changes::default()
        };
        users::update(&app.db, &user.id, role).await?;
        user.role = "admin".into();
        tracing::info!(email = %user.email, "SSO user promoted to admin (adminEmails); local password reset");
    }
    if user.role == "admin" {
        teams::ensure_admin_membership(&app.db, &user.id).await?;
    }
    Ok(user)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::{settings::write, testing::stores};

    fn config(json: &str) -> AuthConfig {
        serde_json::from_str(json).unwrap()
    }

    #[test]
    fn only_complete_and_enabled_methods_are_offered() {
        let c = config(
            r#"{"oauthProviders":[
                {"id":"a","label":"Entra","discoveryUrl":"https://x","clientId":"1","enabled":true},
                {"id":"b","label":"Apagado","discoveryUrl":"https://x","clientId":"1","enabled":false},
                {"id":"c","label":"Incompleto","discoveryUrl":"","clientId":"1","enabled":true}],
              "saml":{"enabled":true,"label":"","entryPoint":"https://idp","idpCertEnc":"enc:v1:x"}}"#,
        );
        let ids: Vec<_> = c.methods().into_iter().map(|m| (m.kind, m.label)).collect();
        assert_eq!(ids, [("oauth", "Entra".into()), ("saml", "SAML".into())]);
    }

    #[test]
    fn saml_without_a_certificate_is_not_offered() {
        let c = config(r#"{"saml":{"enabled":true,"entryPoint":"https://idp"}}"#);
        assert!(c.methods().is_empty());
    }

    #[test]
    fn an_admin_is_reachable_only_with_a_method_and_an_email() {
        let saml = r#""saml":{"enabled":true,"entryPoint":"https://idp","idpCertEnc":"x"}"#;
        assert!(!config(&format!("{{{saml}}}")).has_reachable_admin());
        assert!(!config(r#"{"adminEmails":["a@b.co"]}"#).has_reachable_admin());
        let both = config(&format!(r#"{{{saml},"adminEmails":["a@b.co"]}}"#));
        assert!(both.has_reachable_admin());
        assert!(both.is_admin_email(" A@B.co ") && !both.is_admin_email("otro@b.co"));
    }

    #[tokio::test]
    async fn a_damaged_configuration_is_an_error_and_not_an_empty_one() {
        for db in stores().await {
            assert!(AuthConfig::load(&db).await.unwrap().methods().is_empty());
            write(&db, Document::Auth, "{roto").await.unwrap();
            assert!(AuthConfig::load(&db).await.is_err());
        }
    }

    #[test]
    fn a_provider_with_missing_fields_does_not_lose_the_rest() {
        let c = config(r#"{"oauthProviders":[{"id":"a"}],"adminEmails":["a@b.co"]}"#);
        assert!(c.methods().is_empty() && c.is_admin_email("a@b.co"));
    }
}
