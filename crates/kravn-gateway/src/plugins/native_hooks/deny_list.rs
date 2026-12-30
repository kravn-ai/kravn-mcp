//! Frena los pedidos que tienen algo de una lista de prohibidos, y lo saca de las respuestas.

use super::{each_text, list, on, text, Filter};
use crate::plugins::hooks::{Kind, Point, Verdict};
use crate::plugins::patterns::{own, Patterns};
use crate::plugins::sdk::Config;
use anyhow::{Context as _, Result};
use regex::Regex;
use serde_json::Value;
use std::sync::LazyLock;

static REGEX: LazyLock<Regex> = LazyLock::new(|| own(r"^\/(.+)\/([gimsuy]*)$", ""));

/// Cada entrada es una frase, o una expresión escrita `/así/i`.
fn patterns(config: &Config) -> Result<Patterns> {
    let mut patterns = Patterns::default();
    for entry in list(config, "patterns") {
        match REGEX.captures(entry) {
            None => patterns.phrase(entry)?,
            Some(parts) => {
                let mut flags = parts[2].to_owned();
                if !flags.contains('g') {
                    flags.push('g');
                }
                let added = patterns.add(&parts[1], &flags);
                added.with_context(|| format!("the pattern '{entry}' cannot be used"))?;
            }
        }
    }
    Ok(patterns)
}

pub struct DenyList;

impl Filter for DenyList {
    fn apply(&self, point: Point, mut content: Value, config: &Config) -> Result<Verdict> {
        let request = point.kind() == Kind::Pre;
        let skip = if request {
            "skipRequests"
        } else {
            "skipResults"
        };
        if on(config, skip) {
            return Ok(Verdict::Go(content));
        }
        let patterns = patterns(config)?;
        if patterns.is_empty() {
            return Ok(Verdict::Go(content));
        }
        if !request {
            let placeholder = text(config, "placeholder", "[BLOCKED]");
            each_text(&mut content, &mut |text| {
                patterns.replace(text, placeholder).map(|_| ())
            })?;
            return Ok(Verdict::Go(content));
        }
        let mut found = false;
        each_text(&mut content, &mut |text| {
            found = found || patterns.found(text)?;
            Ok(())
        })?;
        Ok(if found {
            let default = "Request blocked by deny-list policy.";
            Verdict::Deny(text(config, "denyMessage", default).to_owned())
        } else {
            Verdict::Go(content)
        })
    }
}
