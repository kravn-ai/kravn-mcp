//! Saca los secretos de lo que devuelve una herramienta, para que no lleguen al modelo.

use super::{each_text, extra, on, text, Filter};
use crate::plugins::hooks::{Point, Verdict};
use crate::plugins::patterns::{own, Patterns};
use crate::plugins::sdk::Config;
use anyhow::Result;
use regex::{Captures, Regex};
use serde_json::Value;
use std::collections::HashMap;
use std::sync::LazyLock;

pub static KNOWN: LazyLock<Vec<Regex>> = LazyLock::new(|| {
    [
        // Una clave privada en PEM. El TS no miraba más de 4.000 caracteres, y una de 8.192 bits los pasa.
        r"-----BEGIN(?: [A-Z0-9]+)* PRIVATE KEY-----[\s\S]+?-----END(?: [A-Z0-9]+)* PRIVATE KEY-----",
        // AWS, y sus claves temporales.
        r"\bAKIA[0-9A-Z]{16}\b",
        r"\bASIA[0-9A-Z]{16}\b",
        // GitHub.
        r"\bgh[posru]_[A-Za-z0-9]{36,}\b",
        r"\bgithub_pat_[A-Za-z0-9_]{40,}\b",
        // Slack, Stripe y Google.
        r"\bxox[baprs]-[A-Za-z0-9-]{10,72}\b",
        r"\b(?:sk|rk|pk)_(?:live|test)_[A-Za-z0-9]{16,}\b",
        r"\bAIza[0-9A-Za-z_-]{35}\b",
        r"\bya29\.[0-9A-Za-z_-]{20,}\b",
        // JWT, `Authorization` y credenciales en una dirección.
        r"\beyJ[A-Za-z0-9_-]{8,}\.[A-Za-z0-9_-]{8,}\.[A-Za-z0-9_-]{8,}\b",
        r"\b[Bb]earer\s+[A-Za-z0-9._~+/-]{20,}=*",
        r"\bhttps?:\/\/[^\s:@/]{1,64}:[^\s@/]{1,64}@",
    ]
    .map(|source| own(source, "g"))
    .into()
});

/// Textos largos que parecen al azar.
static RANDOM: LazyLock<Regex> = LazyLock::new(|| own(r"\b[A-Za-z0-9+/=_-]{32,80}\b", "g"));

/// Un texto que es entero un archivo o una imagen no tiene secretos sueltos adentro.
static BLOB: LazyLock<[Regex; 2]> = LazyLock::new(|| {
    [r"^data:[^,]{0,200},", r"^\s*[A-Za-z0-9+/=_-]{200,}\s*$"].map(|source| own(source, ""))
});

/// Los bits de información por carácter.
fn entropy(text: &str) -> f64 {
    let mut counts: HashMap<char, f64> = HashMap::new();
    for c in text.chars() {
        *counts.entry(c).or_default() += 1.0;
    }
    let share = |count: &f64| count / text.len() as f64;
    -counts
        .values()
        .map(share)
        .map(|p| p * p.log2())
        .sum::<f64>()
}

fn looks_random(text: &str) -> bool {
    let has = |test: fn(&u8) -> bool| text.bytes().any(|b| test(&b));
    has(u8::is_ascii_alphabetic) && has(u8::is_ascii_digit) && entropy(text) >= 3.5
}

pub struct Redactor;

impl Filter for Redactor {
    fn apply(&self, _: Point, mut content: Value, config: &Config) -> Result<Verdict> {
        let placeholder = text(config, "placeholder", "[REDACTED_SECRET]");
        let mut patterns = Patterns::own(&KNOWN);
        extra(&mut patterns, config, "g")?;
        let random = on(config, "detectHighEntropy");
        each_text(&mut content, &mut |text| {
            let blob = random && BLOB.iter().any(|b| b.is_match(text));
            patterns.replace(text, placeholder)?;
            if random && !blob {
                let hide = |m: &Captures| match &m[0] {
                    found if looks_random(found) => placeholder.to_owned(),
                    found => found.to_owned(),
                };
                *text = RANDOM.replace_all(text, hide).into_owned();
            }
            Ok(())
        })?;
        Ok(Verdict::Go(content))
    }
}
