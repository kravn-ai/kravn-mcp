//! Configuración de arranque: lo único que viene del entorno. Espejo de `config/env.ts`.
//!
//! Todo lo demás es configuración de la aplicación, que vive en la base (`settings`). Kravn tiene que
//! arrancar sin ninguna de estas variables. Un valor inválido corta el arranque con un mensaje claro.

mod database;
mod proxy;
pub mod secret;

pub use database::Database;
pub use proxy::TrustProxy;

use anyhow::{bail, Context, Result};
use std::collections::HashMap;
use std::path::PathBuf;

/// Qué parte del producto sirve este proceso. La misma imagen corre en pods distintos.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    All,
    /// Consola de administración y endpoints MCP.
    Gateway,
    /// Chat de los usuarios finales.
    Chat,
}

impl Role {
    pub fn serves_gateway(self) -> bool {
        self != Self::Chat
    }
    pub fn serves_chat(self) -> bool {
        self != Self::Gateway
    }
    pub fn name(self) -> &'static str {
        match self {
            Self::All => "all",
            Self::Gateway => "gateway",
            Self::Chat => "chat",
        }
    }
}

#[derive(Debug, Clone)]
pub struct Env {
    pub production: bool,
    pub port: u16,
    pub host: String,
    pub data_dir: PathBuf,
    pub database: Database,
    /// `KRAVN_SECRET` tal como vino. El que se usa lo resuelve `secret::resolve`.
    pub raw_secret: String,
    pub public_url: String,
    pub admin_email: String,
    pub admin_password: String,
    pub static_dir: Option<PathBuf>,
    pub plugins_dir: PathBuf,
    /// Dónde está el Python de `kravn_run_python`, si no es al lado del programa.
    pub python_dir: Option<PathBuf>,
    pub role: Role,
    /// Dirección del chat de usuarios finales, a donde vuelve el ingreso con SSO.
    pub client_url: String,
    pub metrics_token: String,
    /// Autoridades de certificación propias, en PEM, para los servidores de la empresa. Con el nombre que
    /// usaba Node, porque las instalaciones ya lo tienen.
    pub extra_ca: Option<String>,
    pub allow_stdio: bool,
    pub trust_proxy: TrustProxy,
}

/// Variables del TS que todavía no se portaron y cambian la seguridad o los datos. Ignorarlas en silencio
/// sería peor que no arrancar.
const NOT_PORTED: &[(&str, &str)] = &[
    ("KRAVN_REDIS_URL", "shared state across replicas"),
    ("KRAVN_KMS_PROVIDER", "the encryption key in a KMS"),
    ("KRAVN_OTEL_ENABLED", "OpenTelemetry tracing"),
];

impl Env {
    pub fn from_process() -> Result<Self> {
        Self::load(&std::env::vars().collect())
    }

    pub fn load(vars: &HashMap<String, String>) -> Result<Self> {
        let get = |name: &str| vars.get(name).cloned().unwrap_or_default();
        let choice = |name: &str, options: &[&str], default: &str| -> Result<String> {
            let value = vars.get(name).map_or(default, String::as_str);
            if !options.contains(&value) {
                bail!("{name} must be one of {options:?} (got: {value:?})");
            }
            Ok(value.to_owned())
        };

        for (name, what) in NOT_PORTED {
            if !matches!(get(name).trim(), "" | "none" | "false") {
                bail!("{name}: {what} is not available in the Rust version yet");
            }
        }

        let data_dir = absolute(vars.get("KRAVN_DATA_DIR").map_or("./data", String::as_str))?;
        let path = |name: &str| -> Result<Option<PathBuf>> {
            Some(get(name))
                .filter(|v| !v.is_empty())
                .map(|v| absolute(&v))
                .transpose()
        };
        let public_url = get("KRAVN_PUBLIC_URL");
        Ok(Self {
            production: choice(
                "NODE_ENV",
                &["development", "production", "test"],
                "production",
            )? == "production",
            port: port_from(vars.get("PORT").map(String::as_str))?,
            host: vars
                .get("HOST")
                .cloned()
                .unwrap_or_else(|| "0.0.0.0".into()),
            database: Database::resolve(&get("DATABASE_URL"), &get("KRAVN_DB_SCHEMA"), &data_dir)?,
            raw_secret: get("KRAVN_SECRET"),
            public_url: public_url
                .strip_suffix('/')
                .unwrap_or(&public_url)
                .to_owned(),
            admin_email: get("KRAVN_ADMIN_EMAIL").trim().to_lowercase(),
            admin_password: get("KRAVN_ADMIN_PASSWORD"),
            static_dir: path("KRAVN_STATIC_DIR")?,
            plugins_dir: path("KRAVN_PLUGINS_DIR")?.unwrap_or_else(|| data_dir.join("plugins")),
            python_dir: path("KRAVN_PYTHON_DIR")?,
            role: match choice("KRAVN_ROLE", &["all", "gateway", "chat"], "all")?.as_str() {
                "gateway" => Role::Gateway,
                "chat" => Role::Chat,
                _ => Role::All,
            },
            client_url: absolute_url("KRAVN_CLIENT_URL", &get("KRAVN_CLIENT_URL"))?,
            metrics_token: get("KRAVN_METRICS_TOKEN"),
            extra_ca: path("NODE_EXTRA_CA_CERTS")?
                .map(|file| {
                    let pem = std::fs::read_to_string(&file)?;
                    reqwest::Certificate::from_pem_bundle(pem.as_bytes())?;
                    anyhow::Ok(pem)
                })
                .transpose()
                .context("NODE_EXTRA_CA_CERTS: the certificates cannot be read")?,
            allow_stdio: choice("KRAVN_ALLOW_STDIO", &["true", "false"], "true")? == "true",
            trust_proxy: TrustProxy::parse(
                vars.get("KRAVN_TRUST_PROXY").map_or("1", String::as_str),
            )?,
            data_dir,
        })
    }
}

fn absolute(path: &str) -> Result<PathBuf> {
    std::path::absolute(path).with_context(|| format!("invalid path: {path:?}"))
}

fn port_from(value: Option<&str>) -> Result<u16> {
    let Some(value) = value else { return Ok(8080) };
    match value.trim().parse() {
        Ok(port) if port > 0 => Ok(port),
        _ => bail!("PORT must be a number between 1 and 65535 (got: {value:?})"),
    }
}

/// Una dirección http(s) completa, sin la barra final. Vacía queda vacía.
fn absolute_url(name: &str, value: &str) -> Result<String> {
    let trimmed = value.trim();
    let trimmed = trimmed.strip_suffix('/').unwrap_or(trimmed);
    if trimmed.is_empty() {
        return Ok(String::new());
    }
    match url::Url::parse(trimmed) {
        Ok(url) if matches!(url.scheme(), "http" | "https") => Ok(trimmed.to_owned()),
        _ => bail!("{name} must be an absolute http(s) URL (got: {value:?})"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn load(vars: &[(&str, &str)]) -> Result<Env> {
        let owned = vars.iter().map(|(k, v)| (k.to_string(), v.to_string()));
        Env::load(&owned.collect())
    }

    #[test]
    fn it_boots_with_nothing_set() {
        let env = load(&[]).unwrap();
        assert!(env.production && env.allow_stdio);
        assert_eq!((env.port, env.host.as_str()), (8080, "0.0.0.0"));
        assert_eq!(env.role, Role::All);
        assert!(env.data_dir.is_absolute() && env.data_dir.ends_with("data"));
        assert_eq!(env.plugins_dir, env.data_dir.join("plugins"));
        assert_eq!(env.static_dir, None);
    }

    #[test]
    fn the_port_has_to_be_a_real_port() {
        assert_eq!(load(&[("PORT", "3000")]).unwrap().port, 3000);
        for bad in ["0", "", "abc", "65536", "-1", "80.5"] {
            assert!(load(&[("PORT", bad)]).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn urls_lose_the_final_slash() {
        let env = load(&[
            ("KRAVN_PUBLIC_URL", "https://k.example/"),
            ("KRAVN_CLIENT_URL", " https://chat.example/ "),
        ])
        .unwrap();
        assert_eq!(env.public_url, "https://k.example");
        assert_eq!(env.client_url, "https://chat.example");
    }

    #[test]
    fn the_client_url_cannot_be_relative_or_of_another_scheme() {
        for bad in ["//evil", "chat.example", "javascript:alert(1)"] {
            assert!(load(&[("KRAVN_CLIENT_URL", bad)]).is_err(), "{bad}");
        }
    }

    #[test]
    fn the_admin_email_is_normalized() {
        let env = load(&[("KRAVN_ADMIN_EMAIL", " Ana@B.CO ")]).unwrap();
        assert_eq!(env.admin_email, "ana@b.co");
    }

    #[test]
    fn each_role_serves_its_part() {
        let chat = load(&[("KRAVN_ROLE", "chat")]).unwrap().role;
        assert!(chat.serves_chat() && !chat.serves_gateway());
        let gateway = load(&[("KRAVN_ROLE", "gateway")]).unwrap().role;
        assert!(gateway.serves_gateway() && !gateway.serves_chat());
        assert!(load(&[("KRAVN_ROLE", "otro")]).is_err());
    }

    #[test]
    fn what_is_not_ported_stops_the_boot_instead_of_being_ignored() {
        for (name, value) in [
            ("KRAVN_REDIS_URL", "redis://x"),
            ("KRAVN_KMS_PROVIDER", "vault"),
            ("KRAVN_OTEL_ENABLED", "true"),
        ] {
            let error = load(&[(name, value)]).unwrap_err().to_string();
            assert!(error.contains(name), "{error}");
        }
        assert!(load(&[
            ("KRAVN_KMS_PROVIDER", "none"),
            ("KRAVN_OTEL_ENABLED", "false")
        ])
        .is_ok());
    }
}
