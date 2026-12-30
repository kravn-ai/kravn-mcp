//! `KRAVN_OTEL_ENABLED` y las variables estándar `OTEL_*`: a dónde se mandan las trazas.

use super::Hidden;
use percent_encoding::percent_decode_str;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Otel {
    /// Dirección completa, con `/v1/traces`.
    pub endpoint: String,
    /// Suelen llevar la clave del colector.
    pub headers: Vec<(String, Hidden)>,
    pub service: String,
}

impl Otel {
    /// La variable propia de las trazas gana sobre la general, y se usa tal cual: así lo pide el estándar.
    pub fn resolve(get: impl Fn(&str) -> String) -> Self {
        let value = |name: &str| Some(get(name).trim().to_owned()).filter(|v| !v.is_empty());
        let endpoint = value("OTEL_EXPORTER_OTLP_TRACES_ENDPOINT").unwrap_or_else(|| {
            let base = value("OTEL_EXPORTER_OTLP_ENDPOINT");
            let base = base.as_deref().unwrap_or("http://localhost:4318");
            format!("{}/v1/traces", base.trim_end_matches('/'))
        });
        let headers = value("OTEL_EXPORTER_OTLP_TRACES_HEADERS")
            .or_else(|| value("OTEL_EXPORTER_OTLP_HEADERS"));
        Self {
            endpoint,
            headers: headers.as_deref().map(pairs).unwrap_or_default(),
            service: value("OTEL_SERVICE_NAME").unwrap_or_else(|| "kravn-gateway".into()),
        }
    }
}

/// `nombre=valor,otro=valor`, con los valores escapados como en una URL.
fn pairs(text: &str) -> Vec<(String, Hidden)> {
    let pairs = text.split(',').filter_map(|pair| pair.split_once('='));
    pairs
        .map(|(name, value)| {
            let value = percent_decode_str(value.trim()).decode_utf8_lossy();
            (name.trim().to_owned(), Hidden(value.into_owned()))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn resolve(vars: &[(&str, &str)]) -> Otel {
        Otel::resolve(|name| {
            let found = vars.iter().find(|(k, _)| *k == name);
            found.map(|(_, v)| v.to_string()).unwrap_or_default()
        })
    }

    #[test]
    fn the_standard_variables_are_read() {
        let otel = resolve(&[]);
        assert_eq!(otel.endpoint, "http://localhost:4318/v1/traces");
        assert_eq!(otel.service, "kravn-gateway");
        let otel = resolve(&[
            ("OTEL_EXPORTER_OTLP_ENDPOINT", "https://otel.example/"),
            (
                "OTEL_EXPORTER_OTLP_HEADERS",
                "api-key=s3creta%3D, x-team = uno ,roto",
            ),
            ("OTEL_SERVICE_NAME", "kravn-prod"),
        ]);
        assert_eq!(otel.endpoint, "https://otel.example/v1/traces");
        assert_eq!(otel.service, "kravn-prod");
        let expected = [("api-key", "s3creta="), ("x-team", "uno")];
        assert_eq!(
            otel.headers,
            expected.map(|(k, v)| (k.into(), Hidden(v.into())))
        );
        assert!(!format!("{otel:?}").contains("s3creta"));
    }

    #[test]
    fn the_endpoint_of_traces_is_used_as_it_is() {
        let otel = resolve(&[
            ("OTEL_EXPORTER_OTLP_ENDPOINT", "https://otel.example"),
            (
                "OTEL_EXPORTER_OTLP_TRACES_ENDPOINT",
                "https://trazas.example/x",
            ),
        ]);
        assert_eq!(otel.endpoint, "https://trazas.example/x");
    }
}
