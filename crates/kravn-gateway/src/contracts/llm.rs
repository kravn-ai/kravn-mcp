//! Los proveedores de modelos. Espejo de esa sección de `dtos.ts` y `entities.ts`.

use super::schema::{array, boolean, object, one_of, string, Schema};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::sync::LazyLock;

const PROVIDER_TYPES: &[&str] = &[
    "openai",
    "anthropic",
    "gemini",
    "azure-openai",
    "ollama",
    "openai-compatible",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ProviderType {
    #[serde(rename = "openai")]
    OpenAi,
    Anthropic,
    Gemini,
    #[serde(rename = "azure-openai")]
    AzureOpenAi,
    Ollama,
    #[serde(rename = "openai-compatible")]
    OpenAiCompatible,
}

impl ProviderType {
    /// La dirección si no se configura otra. Vacía: hay que configurarla.
    pub fn default_base(self) -> &'static str {
        match self {
            Self::OpenAi => "https://api.openai.com/v1",
            Self::Anthropic => "https://api.anthropic.com",
            Self::Gemini => "https://generativelanguage.googleapis.com",
            Self::Ollama => "http://localhost:11434/v1",
            Self::AzureOpenAi | Self::OpenAiCompatible => "",
        }
    }

    /// Modelos conocidos, para cuando no se le pueden pedir al proveedor.
    pub fn known_models(self) -> &'static [&'static str] {
        match self {
            Self::OpenAi => &[
                "gpt-4o",
                "gpt-4o-mini",
                "gpt-4.1",
                "gpt-4.1-mini",
                "gpt-4.1-nano",
                "o3",
                "o4-mini",
            ],
            Self::Anthropic => &[
                "claude-opus-4-8",
                "claude-opus-4-7",
                "claude-opus-4-6",
                "claude-sonnet-5",
                "claude-sonnet-4-6",
                "claude-haiku-4-5",
            ],
            Self::Gemini => &[
                "gemini-2.5-pro",
                "gemini-2.5-flash",
                "gemini-2.5-flash-lite",
                "gemini-2.0-flash",
                "gemini-1.5-pro",
                "gemini-1.5-flash",
            ],
            Self::AzureOpenAi => &["gpt-4o", "gpt-4o-mini", "gpt-4.1"],
            Self::Ollama => &["llama3.1", "llama3.2", "qwen2.5", "mistral", "phi3"],
            Self::OpenAiCompatible => &[],
        }
    }
}

/// `api_key` llega en claro, se guarda cifrada y no se vuelve a mostrar.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateProvider {
    pub name: String,
    #[serde(rename = "type")]
    pub kind: ProviderType,
    pub base_url: String,
    pub api_key: String,
    pub default_model: String,
    pub models: Vec<String>,
    pub enabled: bool,
}

/// Solo cambia lo que viene. Una clave vacía deja la que estaba.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateProvider {
    pub name: Option<String>,
    pub base_url: Option<String>,
    pub api_key: Option<String>,
    pub default_model: Option<String>,
    pub models: Option<Vec<String>>,
    pub enabled: Option<bool>,
}

#[derive(Deserialize)]
pub struct TestProvider {
    pub model: String,
}

/// De quién se piden los modelos: un proveedor guardado, o los datos de uno que todavía no se guardó.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiscoverModels {
    pub provider_id: Option<String>,
    #[serde(rename = "type")]
    pub kind: Option<ProviderType>,
    pub base_url: Option<String>,
    pub api_key: Option<String>,
}

pub static CREATE_PROVIDER: LazyLock<Schema> = LazyLock::new(|| {
    object([
        ("name", string().min(1).max(120)),
        ("type", one_of(PROVIDER_TYPES)),
        ("baseUrl", string().default("")),
        ("apiKey", string().default("")),
        ("defaultModel", string().default("")),
        ("models", array(string()).default(json!([]))),
        ("enabled", boolean().default(true)),
    ])
});

pub static UPDATE_PROVIDER: LazyLock<Schema> = LazyLock::new(|| {
    object([
        ("name", string().min(1).max(120).optional()),
        ("baseUrl", string().optional()),
        ("apiKey", string().optional()),
        ("defaultModel", string().optional()),
        ("models", array(string()).optional()),
        ("enabled", boolean().optional()),
    ])
});

pub static TEST_PROVIDER: LazyLock<Schema> =
    LazyLock::new(|| object([("model", string().default(""))]));

pub static DISCOVER_MODELS: LazyLock<Schema> = LazyLock::new(|| {
    object([
        ("providerId", string().optional()),
        ("type", one_of(PROVIDER_TYPES).optional()),
        ("baseUrl", string().optional()),
        ("apiKey", string().optional()),
    ])
});
