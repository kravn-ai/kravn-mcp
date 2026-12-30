//! Ingreso con el proveedor de la empresa. Espejo de `auth/sso.service.ts`; por ahora, la configuración
//! guardada y qué métodos ofrece. OIDC y SAML van en su propio slice.

use crate::db::settings::{read, Document};
use crate::db::Store;
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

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
