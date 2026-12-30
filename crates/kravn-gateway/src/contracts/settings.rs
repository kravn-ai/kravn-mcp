//! Configuración de la aplicación: la que se guarda en la base y se edita desde el panel. Espejo de
//! `settings.ts`: mismos campos, valores por defecto y límites.

use super::schema::{
    array, boolean, int, literal, object, one_of, string, union, Issues, Refusal, Schema,
};
use super::{DEFAULT_LOCALE, LOCALE_CODES};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::sync::LazyLock;

/// Los campos del formulario del panel, sacados de `SETTINGS_UI`.
pub static SETTINGS_UI: LazyLock<Value> = LazyLock::new(|| {
    serde_json::from_str(include_str!("settings-ui.json")).expect("settings-ui.json es JSON válido")
});

/// Direcciones de metadatos de las nubes. Quedan bloqueadas aunque se permitan las redes privadas.
const DEFAULT_BLOCKED_HOSTS: &[&str] = &[
    "169.254.169.254",          // AWS, Azure y GCP
    "100.100.100.200",          // Alibaba
    "169.254.170.2",            // tareas de ECS
    "metadata.google.internal", // GCP por nombre
    "metadata",
];

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppSettings {
    pub general: General,
    pub security: Security,
    pub governance: Governance,
    pub mcp: Mcp,
    pub a2a: A2a,
    pub federation: Federation,
    pub auth: Auth,
    pub observability: Observability,
    pub branding: Branding,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct General {
    pub instance_name: String,
    /// Vacía: la dirección se deduce de cada pedido.
    pub public_url: String,
    pub locale: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Security {
    pub ssrf_allow_private_networks: bool,
    pub ssrf_blocked_hosts: Vec<String>,
    pub csrf_enabled: bool,
    pub trusted_origins: Vec<String>,
    pub rate_limit_enabled: bool,
    pub rate_limit_per_minute: u64,
    pub allowed_models: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Governance {
    pub tool_pinning: String,
    pub daily_token_budget: u64,
    pub daily_call_budget: u64,
    pub budget_action: String,
    pub chat_max_tool_rounds: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Mcp {
    pub enable_streamable_http: bool,
    pub enable_sse: bool,
    pub enable_stdio: bool,
    pub request_timeout_ms: u64,
    pub keep_alive_interval_ms: u64,
    pub max_content_size_bytes: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct A2a {
    pub server_enabled: bool,
    pub expose_agents: bool,
    pub expose_endpoints: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Federation {
    pub auto_reconnect: bool,
    pub health_check_interval_ms: u64,
    pub allow_all_domains: bool,
    pub allowed_domains: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Auth {
    pub public_registration_enabled: bool,
    pub session_ttl_minutes: u64,
    /// Minutos sin actividad que cierran la sesión. 0: solo vale `session_ttl_minutes`.
    pub idle_timeout_minutes: u64,
    pub password_login_enabled: bool,
    pub login_rate_limit: LoginRateLimit,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LoginRateLimit {
    pub enabled: bool,
    pub max_attempts: u64,
    pub window_seconds: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Observability {
    pub metrics_enabled: bool,
    pub otlp_endpoint: String,
    pub log_level: String,
    pub audit_webhook_url: String,
}

/// Marca propia de la empresa. Es pública: el ingreso la muestra antes de autenticar.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Branding {
    pub brand_name: String,
    pub tagline: String,
    pub logo_data_uri: String,
    pub primary_color: String,
    pub css_override: String,
}

fn section<const N: usize>(fields: [(&'static str, Schema); N]) -> Schema {
    object(fields).default(json!({}))
}

fn strings() -> Schema {
    array(string()).default(json!([]))
}

pub static SETTINGS: LazyLock<Schema> = LazyLock::new(|| {
    section([
        (
            "general",
            section([
                ("instanceName", string().min(1).max(80).default("Kravn")),
                (
                    "publicUrl",
                    union([string().url(), literal("")]).default(""),
                ),
                ("locale", one_of(LOCALE_CODES).default(DEFAULT_LOCALE)),
            ]),
        ),
        (
            "security",
            section([
                ("ssrfAllowPrivateNetworks", boolean().default(true)),
                (
                    "ssrfBlockedHosts",
                    array(string()).default(json!(DEFAULT_BLOCKED_HOSTS)),
                ),
                ("csrfEnabled", boolean().default(true)),
                ("trustedOrigins", strings()),
                ("rateLimitEnabled", boolean().default(true)),
                (
                    "rateLimitPerMinute",
                    int().positive().max(100_000).default(600),
                ),
                ("allowedModels", strings()),
            ]),
        ),
        (
            "governance",
            section([
                (
                    "toolPinning",
                    one_of(&["off", "audit", "enforce"]).default("off"),
                ),
                ("dailyTokenBudget", int().min(0).default(0)),
                ("dailyCallBudget", int().min(0).default(0)),
                ("budgetAction", one_of(&["warn", "block"]).default("warn")),
                ("chatMaxToolRounds", int().min(1).max(40).default(12)),
            ]),
        ),
        (
            "mcp",
            section([
                ("enableStreamableHttp", boolean().default(true)),
                ("enableSse", boolean().default(true)),
                ("enableStdio", boolean().default(false)),
                (
                    "requestTimeoutMs",
                    int().positive().max(600_000).default(30_000),
                ),
                (
                    "keepAliveIntervalMs",
                    int().positive().max(600_000).default(30_000),
                ),
                ("maxContentSizeBytes", int().positive().default(1_048_576)),
            ]),
        ),
        (
            "a2a",
            section([
                ("serverEnabled", boolean().default(false)),
                ("exposeAgents", boolean().default(true)),
                ("exposeEndpoints", boolean().default(false)),
            ]),
        ),
        (
            "federation",
            section([
                ("autoReconnect", boolean().default(true)),
                (
                    "healthCheckIntervalMs",
                    int().positive().max(3_600_000).default(60_000),
                ),
                ("allowAllDomains", boolean().default(false)),
                ("allowedDomains", strings()),
            ]),
        ),
        (
            "auth",
            section([
                ("publicRegistrationEnabled", boolean().default(false)),
                (
                    "sessionTtlMinutes",
                    int().positive().max(43_200).default(720),
                ),
                ("idleTimeoutMinutes", int().min(0).max(43_200).default(0)),
                ("passwordLoginEnabled", boolean().default(true)),
                (
                    "loginRateLimit",
                    section([
                        ("enabled", boolean().default(true)),
                        ("maxAttempts", int().positive().max(10_000).default(10)),
                        ("windowSeconds", int().positive().max(86_400).default(300)),
                    ]),
                ),
            ]),
        ),
        (
            "observability",
            section([
                ("metricsEnabled", boolean().default(true)),
                ("otlpEndpoint", string().default("")),
                (
                    "logLevel",
                    one_of(&["fatal", "error", "warn", "info", "debug", "trace"]).default("info"),
                ),
                ("auditWebhookUrl", string().default("")),
            ]),
        ),
        (
            "branding",
            section([
                ("brandName", string().max(80).default("")),
                ("tagline", string().max(160).default("")),
                (
                    "logoDataUri",
                    string().max(512_000).refine(logo_is_an_image).default(""),
                ),
                (
                    "primaryColor",
                    string().refine(color_is_hexadecimal).default(""),
                ),
                ("cssOverride", string().max(20_000).default("")),
            ]),
        ),
    ])
    .refine(domains_do_not_contradict)
});

fn refuse(message: &'static str) -> Option<Refusal> {
    Some(Refusal { path: &[], message })
}

fn logo_is_an_image(value: &Value) -> Option<Refusal> {
    let text = value.as_str()?;
    if text.is_empty() || text.starts_with("data:image/") {
        return None;
    }
    refuse("Logo must be an image data URI.")
}

/// Solo hexadecimal: el color se inyecta en el CSS del panel.
fn color_is_hexadecimal(value: &Value) -> Option<Refusal> {
    let text = value.as_str()?;
    let digits = text.strip_prefix('#').unwrap_or_default();
    let hex = (3..=8).contains(&digits.len()) && digits.bytes().all(|b| b.is_ascii_hexdigit());
    if text.is_empty() || hex {
        return None;
    }
    refuse("Use a hex colour like #325ea8.")
}

fn domains_do_not_contradict(value: &Value) -> Option<Refusal> {
    let federation = &value["federation"];
    let listed = federation["allowedDomains"]
        .as_array()
        .is_some_and(|domains| !domains.is_empty());
    (federation["allowAllDomains"] == true && listed).then_some(Refusal {
        path: &["federation", "allowAllDomains"],
        message: "allowAllDomains cannot be combined with a non-empty allowedDomains list.",
    })
}

impl Default for AppSettings {
    fn default() -> Self {
        SETTINGS
            .parse_as(None)
            .expect("los valores por defecto cumplen el contrato")
    }
}

impl AppSettings {
    /// Suma un cambio parcial y vuelve a validar todo. Un `null` no borra: deja el valor que había. Una
    /// lista reemplaza a la anterior entera.
    pub fn merged(&self, patch: &Value) -> Result<Self, Issues> {
        let current = serde_json::to_value(self).expect("la configuración se escribe como JSON");
        SETTINGS.parse_as(Some(&deep_merge(Some(&current), patch)))
    }
}

fn deep_merge(base: Option<&Value>, patch: &Value) -> Value {
    match patch {
        Value::Null => base.cloned().unwrap_or(Value::Null),
        Value::Object(changes) => {
            let mut out = base.and_then(Value::as_object).cloned().unwrap_or_default();
            for (key, change) in changes {
                let previous = out.get(key).cloned();
                // Sin valor previo, un `null` sigue siendo "no vino": no se agrega la clave.
                if change.is_null() && previous.is_none() {
                    continue;
                }
                out.insert(key.clone(), deep_merge(previous.as_ref(), change));
            }
            Value::Object(out)
        }
        other => other.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_partial_change_keeps_everything_else() {
        let next = AppSettings::default()
            .merged(&json!({ "auth": { "loginRateLimit": { "maxAttempts": 3 } } }))
            .unwrap();
        assert_eq!(next.auth.login_rate_limit.max_attempts, 3);
        assert_eq!(next.auth.login_rate_limit.window_seconds, 300);
        assert_eq!(next.general.instance_name, "Kravn");
    }

    #[test]
    fn a_list_is_replaced_whole() {
        let next = AppSettings::default()
            .merged(&json!({ "security": { "ssrfBlockedHosts": ["solo.este"] } }))
            .unwrap();
        assert_eq!(next.security.ssrf_blocked_hosts, ["solo.este"]);
    }

    #[test]
    fn metadata_addresses_are_blocked_by_default() {
        let hosts = AppSettings::default().security.ssrf_blocked_hosts;
        assert!(hosts.iter().any(|h| h == "169.254.169.254"));
        assert_eq!(hosts.len(), 5);
    }

    #[test]
    fn the_form_only_shows_fields_that_exist() {
        let settings = serde_json::to_value(AppSettings::default()).unwrap();
        for group in SETTINGS_UI.as_array().unwrap() {
            for field in group["fields"].as_array().unwrap() {
                let path = field["path"].as_str().unwrap();
                let pointer = format!("/{}", path.replace('.', "/"));
                assert!(settings.pointer(&pointer).is_some(), "{path}");
            }
        }
    }
}
