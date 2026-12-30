//! El HTML de las respuestas: convertido a Markdown, o sin lo que puede ejecutar algo.

use super::{each_text, on, Filter};
use crate::plugins::hooks::{Point, Verdict};
use crate::plugins::patterns::own;
use crate::plugins::sdk::Config;
use crate::text::html::{decode_entities, looks_html, neutralize_tags, to_markdown};
use anyhow::Result;
use regex::Regex;
use serde_json::Value;
use std::sync::LazyLock;

pub struct Markdown;

impl Filter for Markdown {
    fn apply(&self, _: Point, mut content: Value, _: &Config) -> Result<Verdict> {
        each_text(&mut content, &mut |text| {
            if looks_html(text) {
                *text = to_markdown(text);
            }
            Ok(())
        })?;
        Ok(Verdict::Go(content))
    }
}

pub struct Safe;

impl Filter for Safe {
    fn apply(&self, _: Point, mut content: Value, config: &Config) -> Result<Verdict> {
        let text_only = on(config, "textOnly");
        each_text(&mut content, &mut |text| {
            if looks_html(text) {
                *text = sanitize(text, text_only);
            }
            Ok(())
        })?;
        Ok(Verdict::Go(content))
    }
}

type Steps = LazyLock<Vec<(Regex, &'static str)>>;

fn steps<const N: usize>(steps: [(String, &'static str); N]) -> Vec<(Regex, &'static str)> {
    let steps = steps.into_iter();
    steps.map(|(re, to)| (own(&re, "gi"), to)).collect()
}

/// Comentarios y etiquetas peligrosas, con lo que tienen adentro.
static TAGS: Steps = LazyLock::new(|| {
    let whole = [
        "script", "style", "iframe", "object", "embed", "noscript", "template",
    ];
    let whole = whole.map(|tag| format!(r"{tag}\b[\s\S]*?<\/{tag}"));
    steps([
        (r"<!--[\s\S]*?-->".into(), ""),
        (format!("<(?:{})>", whole.join("|")), ""),
        (format!(r"<(?:{ALONE})\b[^<>]*>"), ""),
    ])
});

const ALONE: &str = "script|style|iframe|object|embed|link|meta|base|form";

/// Lo que ejecuta algo desde un atributo.
static ATTRIBUTES: Steps = LazyLock::new(|| {
    let link = r"(href|src|xlink:href)\s*=\s*";
    let scheme = r"(?:javascript|vbscript|data):";
    let blank = r"(?:\s|&#\w+;)*";
    steps([
        // Primero esto: sacarlo puede juntar dos pedazos que formen un `onclick`.
        (
            r#"\sstyle\s*=\s*(?:"[^"]*expression[^"]*"|'[^']*expression[^']*')"#.into(),
            "",
        ),
        // Antes de `on…` puede haber un espacio o una barra, como en `<svg/onload=…>`.
        (r#"[\s/]on[a-z]+\s*=\s*"[^"]*""#.into(), " "),
        (r"[\s/]on[a-z]+\s*=\s*'[^']*'".into(), " "),
        (r"[\s/]on[a-z]+\s*=\s*[^\s>]+".into(), " "),
        (format!(r#"{link}"{blank}{scheme}[^"]*""#), r##"$1="#""##),
        (format!("{link}'{blank}{scheme}[^']*'"), "$1='#'"),
        (format!(r"{link}{scheme}[^\s>]*"), r##"$1="#""##),
        // Una etiqueta peligrosa sin cerrar, o que se armó al sacar otra de adentro, queda como texto.
        (format!(r"<({ALONE})\b"), "&lt;$1"),
    ])
});

static TAG: LazyLock<Regex> = LazyLock::new(|| own("<[^<>]+>", "g"));
static SPACES: LazyLock<Regex> = LazyLock::new(|| own(r"\s{2,}", "g"));

fn run(steps: &Steps, mut html: String) -> String {
    for (regex, to) in steps.iter() {
        html = regex.replace_all(&html, *to).into_owned();
    }
    html
}

/// El TS no tocaba lo que pasa de 128 KB: alcanzaba con agrandar una página para que saliera entera.
fn sanitize(html: &str, text_only: bool) -> String {
    let html = run(&TAGS, html.to_owned());
    if text_only {
        let text = neutralize_tags(&decode_entities(&TAG.replace_all(&html, " ")));
        return SPACES.replace_all(&text, " ").trim().to_owned();
    }
    run(&ATTRIBUTES, html)
}
