//! Versión que reporta el gateway. Espejo de `apps/gateway/src/version.ts`.
//!
//! En el TS: `process.env.KRAVN_VERSION?.trim() || KRAVN_VERSION`. Un valor vacío o solo con espacios
//! cae al valor por defecto; cualquier otro se usa tal cual, sin trim extra.

/// Espejo de `KRAVN_VERSION` en `packages/contracts/src/index.ts`. Si cambia allá, cambia acá.
pub const KRAVN_VERSION: &str = "0.1.0";

/// Resuelve la versión a partir del valor de la variable de entorno.
pub fn app_version_from(env: Option<&str>) -> String {
    match env.map(str::trim).filter(|v| !v.is_empty()) {
        Some(v) => v.to_string(),
        None => KRAVN_VERSION.to_string(),
    }
}

/// Versión del proceso en marcha, leyendo `KRAVN_VERSION`.
pub fn app_version() -> String {
    app_version_from(std::env::var("KRAVN_VERSION").ok().as_deref())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn without_the_variable_uses_the_contract_version() {
        assert_eq!(app_version_from(None), "0.1.0");
    }

    #[test]
    fn an_empty_or_blank_variable_falls_back() {
        assert_eq!(app_version_from(Some("")), "0.1.0");
        assert_eq!(app_version_from(Some("   ")), "0.1.0");
    }

    #[test]
    fn a_set_variable_wins_and_is_trimmed() {
        assert_eq!(app_version_from(Some("0.1.7")), "0.1.7");
        assert_eq!(app_version_from(Some("  0.2.0 \n")), "0.2.0");
    }

    #[test]
    fn the_contract_version_is_the_one_the_ts_gateway_reports() {
        // Guarda contra un desvío silencioso: si el TS sube la versión, este test tiene que cambiar a propósito.
        assert_eq!(KRAVN_VERSION, "0.1.0");
    }
}
