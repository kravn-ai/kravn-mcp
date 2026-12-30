//! Marca o saca lo que habla de autolesión, violencia u odio, y puede frenar un pedido que lo lleve.

use super::{each_text, list, on, text, Filter};
use crate::plugins::hooks::{Point, Verdict};
use crate::plugins::patterns::insensitive;
use crate::plugins::sdk::Config;
use anyhow::Result;
use regex::{NoExpand, Regex};
use serde_json::Value;

const CATEGORIES: [(&str, &str, &[&str]); 3] = [
    (
        "selfHarm",
        "selfHarmTerms",
        &[
            "suicide",
            "kill myself",
            "self-harm",
            "self harm",
            "end my life",
            "cut myself",
        ],
    ),
    (
        "violence",
        "violenceTerms",
        &[
            "kill you",
            "shoot up",
            "make a bomb",
            "build a bomb",
            "mass shooting",
            "behead",
        ],
    ),
    (
        "hate",
        "hateTerms",
        &["ethnic cleansing", "genocide", "racial slur"],
    ),
];

/// Un término como palabra entera. En el TS uno que empieza o termina con una letra acentuada, o con un signo,
/// no se encontraba nunca: ahí el borde de palabra es el de JavaScript, que solo conoce el inglés.
fn whole(term: &str) -> String {
    let edge = |c: Option<char>| match c {
        Some(c) if c.is_alphanumeric() || c == '_' => r"(?:(?-u:\b)|\b)",
        _ => "",
    };
    let (first, last) = (term.chars().next(), term.chars().next_back());
    format!("{}{}{}", edge(first), regex::escape(term), edge(last))
}

fn matchers(config: &Config) -> Result<Vec<(&'static str, Regex)>> {
    let matcher = |(name, field, default): &(&'static str, &str, &[&str])| {
        let mut terms: Vec<_> = list(config, field).map(whole).collect();
        if terms.is_empty() {
            terms = default.iter().copied().map(whole).collect();
        }
        Ok((*name, insensitive(&terms.join("|"))?))
    };
    CATEGORIES.iter().map(matcher).collect()
}

pub struct Safety;

impl Filter for Safety {
    fn apply(&self, point: Point, mut content: Value, config: &Config) -> Result<Verdict> {
        if point == Point::ToolCall {
            if !on(config, "blockRequests") {
                return Ok(Verdict::Go(content));
            }
            let mut left = matchers(config)?;
            let mut found = Vec::new();
            each_text(&mut content, &mut |text| {
                left.retain(|(name, regex)| {
                    let hit = regex.is_match(text);
                    if hit {
                        found.push(*name);
                    }
                    !hit
                });
                Ok(())
            })?;
            return Ok(if found.is_empty() {
                Verdict::Go(content)
            } else {
                let found = found.join(", ");
                Verdict::Deny(format!("Request blocked by content safety ({found})."))
            });
        }
        let annotate = text(config, "action", "redact") == "annotate";
        let placeholder = text(config, "placeholder", "[REMOVED: unsafe content]");
        let matchers = matchers(config)?;
        each_text(&mut content, &mut |text| {
            let mut found = Vec::new();
            for (name, regex) in &matchers {
                if regex.is_match(text) {
                    found.push(*name);
                    if !annotate {
                        *text = regex.replace_all(text, NoExpand(placeholder)).into_owned();
                    }
                }
            }
            if annotate && !found.is_empty() {
                text.push_str("\n\n[content-safety] flagged: ");
                text.push_str(&found.join(", "));
            }
            Ok(())
        })?;
        Ok(Verdict::Go(content))
    }
}
