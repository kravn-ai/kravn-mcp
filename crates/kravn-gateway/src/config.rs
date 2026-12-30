//! Variables de arranque. Espejo de `apps/gateway/src/config/env.ts` para `PORT` y `HOST`.
//!
//! `PORT`: entero positivo, por defecto 8080. Cualquier otro valor frena el arranque (fail-closed),
//! igual que el zod del TS.

use anyhow::{bail, Context, Result};

pub const DEFAULT_PORT: u16 = 8080;
pub const DEFAULT_HOST: &str = "0.0.0.0";

pub fn port_from(env: Option<&str>) -> Result<u16> {
    let Some(raw) = env else {
        return Ok(DEFAULT_PORT);
    };
    let port: u16 = raw
        .trim()
        .parse()
        .with_context(|| format!("PORT no es un número válido: {raw:?}"))?;
    if port == 0 {
        bail!("PORT tiene que ser un entero positivo, llegó 0");
    }
    Ok(port)
}

pub fn host_from(env: Option<&str>) -> String {
    match env.map(str::trim).filter(|h| !h.is_empty()) {
        Some(h) => h.to_string(),
        None => DEFAULT_HOST.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn port_defaults_to_8080() {
        assert_eq!(port_from(None).unwrap(), 8080);
    }

    #[test]
    fn port_accepts_a_positive_number() {
        assert_eq!(port_from(Some("3000")).unwrap(), 3000);
        assert_eq!(port_from(Some(" 9000 ")).unwrap(), 9000);
    }

    #[test]
    fn port_rejects_zero_text_and_out_of_range() {
        assert!(port_from(Some("0")).is_err());
        assert!(port_from(Some("abc")).is_err());
        assert!(port_from(Some("70000")).is_err());
        assert!(port_from(Some("")).is_err());
    }

    #[test]
    fn host_defaults_to_all_interfaces() {
        assert_eq!(host_from(None), "0.0.0.0");
        assert_eq!(host_from(Some("  ")), "0.0.0.0");
        assert_eq!(host_from(Some("127.0.0.1")), "127.0.0.1");
    }
}
