//! Los parámetros de la dirección (`?a=1`), leídos con las reglas de JavaScript que usa el TS.

use axum::extract::FromRequestParts;
use axum::http::request::Parts;
use std::convert::Infallible;

#[derive(Debug, Default)]
pub struct Query(Vec<(String, String)>);

impl Query {
    /// Sin espacios en los bordes. Vacío es como si no viniera.
    pub fn text(&self, name: &str) -> Option<&str> {
        let (_, value) = self.0.iter().find(|(key, _)| key == name)?;
        Some(value.trim()).filter(|v| !v.is_empty())
    }

    /// Tal como vino, también vacío o con espacios. Para lo que hay que devolver sin cambios.
    pub fn raw(&self, name: &str) -> Option<&str> {
        let (_, value) = self.0.iter().find(|(key, _)| key == name)?;
        Some(value)
    }

    /// Un número entero dentro del rango. Lo que no es un número, o es cero, vale el valor por defecto.
    pub fn number(&self, name: &str, default: u64, min: u64, max: u64) -> u64 {
        let value = self.text(name).and_then(|v| v.parse::<f64>().ok());
        let value = value.filter(|v| !v.is_nan() && v.trunc() != 0.0);
        // La conversión satura: un negativo queda en 0 y un infinito en el máximo.
        value.map_or(default, |v| v as u64).clamp(min, max)
    }
}

impl<S: Sync> FromRequestParts<S> for Query {
    type Rejection = Infallible;

    async fn from_request_parts(parts: &mut Parts, _: &S) -> Result<Self, Infallible> {
        let query = parts.uri.query().unwrap_or_default();
        Ok(Self(
            form_urlencoded::parse(query.as_bytes())
                .into_owned()
                .collect(),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_stay_in_range_whatever_arrives() {
        let limit = |value: &str| {
            let query = Query(vec![("limit".into(), value.into())]);
            query.number("limit", 100, 1, 500)
        };
        let cases = [
            ("20", 20),
            ("20.9", 20),
            ("0", 100),
            ("", 100),
            ("x", 100),
            ("-5", 1),
            ("9e9", 500),
        ];
        for (value, expected) in cases {
            assert_eq!(limit(value), expected, "{value}");
        }
        assert_eq!(Query::default().number("limit", 100, 1, 500), 100);
    }

    #[test]
    fn blank_text_is_missing_text() {
        let query = Query(vec![("a".into(), "  ".into()), ("b".into(), " x ".into())]);
        assert_eq!(
            (query.text("a"), query.text("b"), query.text("c")),
            (None, Some("x"), None)
        );
        assert_eq!(
            (query.raw("a"), query.raw("b"), query.raw("c")),
            (Some("  "), Some(" x "), None)
        );
    }
}
