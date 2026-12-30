//! Los contratos de la API: espejo de `packages/contracts`, que sigue siendo el que usan los paneles.

pub mod a2a;
pub mod auth;
pub mod chat;
pub mod llm;
pub mod permissions;
pub mod registry;
pub mod schema;
pub mod settings;
pub mod sso;
pub mod users;

/// Idiomas del producto. Los textos viven en cada panel; acá solo se valida el código.
pub const LOCALE_CODES: &[&str] = &["en", "es-AR", "fr-FR", "pt-PT"];
pub const DEFAULT_LOCALE: &str = "en";
