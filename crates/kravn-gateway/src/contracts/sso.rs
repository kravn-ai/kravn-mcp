//! La configuración del ingreso con el proveedor de la empresa. Espejo de esa sección de `dtos.ts`.

use super::permissions::ROLES;
use super::schema::{array, boolean, object, one_of, string, Schema};
use serde::Deserialize;
use serde_json::json;
use std::sync::LazyLock;

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateAuthConfig {
    pub oauth_providers: Vec<ProviderInput>,
    pub saml: SamlInput,
    pub auto_provision: bool,
    pub default_role: String,
    pub admin_emails: Vec<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderInput {
    pub id: String,
    pub label: String,
    pub discovery_url: String,
    pub client_id: String,
    /// Sin él, queda el guardado.
    pub client_secret: Option<String>,
    pub scopes: Vec<String>,
    pub enabled: bool,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SamlInput {
    pub enabled: bool,
    pub label: String,
    pub entry_point: String,
    pub issuer: String,
    pub idp_issuer: String,
    /// Sin él, queda el guardado.
    pub idp_cert: Option<String>,
    pub email_attribute: String,
}

/// Los metadatos del proveedor, por dirección o pegados.
#[derive(Debug, Deserialize)]
pub struct ImportMetadata {
    pub url: String,
    pub xml: String,
}

pub static UPDATE_AUTH_CONFIG: LazyLock<Schema> = LazyLock::new(|| {
    let provider = object([
        (
            "id",
            string().min(1).max(40).pattern(
                "^[a-z0-9-]+$",
                Some("lowercase letters, numbers and dashes only"),
            ),
        ),
        ("label", string().min(1).max(60)),
        ("discoveryUrl", string().url()),
        ("clientId", string().min(1)),
        ("clientSecret", string().optional()),
        (
            "scopes",
            array(string()).default(json!(["openid", "email", "profile"])),
        ),
        ("enabled", boolean().default(true)),
    ]);
    let saml = object([
        ("enabled", boolean().default(false)),
        ("label", string().max(60).default("SAML")),
        ("entryPoint", string().default("")),
        ("issuer", string().default("kravn")),
        ("idpIssuer", string().default("")),
        ("idpCert", string().optional()),
        ("emailAttribute", string().default("email")),
    ]);
    object([
        ("oauthProviders", array(provider).default(json!([]))),
        ("saml", saml.default(json!({}))),
        ("autoProvision", boolean().default(true)),
        ("defaultRole", one_of(ROLES).default("viewer")),
        (
            "adminEmails",
            array(string().email().max(254)).max(50).default(json!([])),
        ),
    ])
});

pub static IMPORT_METADATA: LazyLock<Schema> =
    LazyLock::new(|| object([("url", string().default("")), ("xml", string().default(""))]));
