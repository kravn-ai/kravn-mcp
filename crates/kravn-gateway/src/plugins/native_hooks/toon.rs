//! Vuelve a escribir las respuestas en JSON como TOON, que dice lo mismo con muchos menos tokens.

use super::Filter;
use crate::plugins::hooks::{Point, Verdict};
use crate::plugins::js;
use crate::plugins::sdk::Config;
use anyhow::Result;
use serde_json::{Map, Value};

pub struct Encoder;

impl Filter for Encoder {
    fn apply(&self, _: Point, mut content: Value, config: &Config) -> Result<Verdict> {
        let min = config
            .get("minItems")
            .and_then(Value::as_f64)
            .unwrap_or(3.0);
        let long = |value: &Value| value.as_array().is_some_and(|a| a.len() as f64 >= min);
        let blocks = content.get_mut("content").and_then(Value::as_array_mut);
        for block in blocks.into_iter().flatten() {
            if block["type"] != "text" {
                continue;
            }
            let Some(text) = block["text"].as_str() else {
                continue;
            };
            let Ok(parsed) = serde_json::from_str::<Value>(text) else {
                continue;
            };
            // En algo chico no se ahorra nada.
            let fields = parsed.as_object();
            if long(&parsed) || fields.is_some_and(|f| f.values().any(long)) {
                block["text"] = encode(&parsed).into();
                block["_format"] = "toon".into();
            }
        }
        Ok(Verdict::Go(content))
    }
}

fn is_scalar(value: &Value) -> bool {
    !value.is_array() && !value.is_object()
}

fn scalar(value: &Value) -> String {
    let text = match value {
        Value::Null => return "null".into(),
        Value::String(text) => text,
        other => return js::text(other),
    };
    let blank = |c: Option<char>| c.is_none_or(char::is_whitespace);
    let quoted = blank(text.chars().next())
        || blank(text.chars().next_back())
        || text.starts_with('-')
        || text.contains(|c: char| c < ' ' || ",:\"\\[]{}".contains(c));
    if !quoted {
        return text.clone();
    }
    let mut out = String::from("\"");
    for c in text.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn scalars<'a>(values: impl Iterator<Item = &'a Value>) -> String {
    values.map(scalar).collect::<Vec<_>>().join(",")
}

/// Las filas de una tabla: objetos con las mismas claves, en el mismo orden, y sin nada anidado.
fn rows(items: &[Value]) -> Option<Vec<&Map<String, Value>>> {
    let rows: Vec<_> = items.iter().map(Value::as_object).collect::<Option<_>>()?;
    let first = rows.first()?;
    let same =
        |row: &&Map<String, Value>| row.keys().eq(first.keys()) && row.values().all(is_scalar);
    rows.iter().all(same).then_some(rows)
}

fn pad(depth: usize) -> String {
    "  ".repeat(depth)
}

fn field(key: &str, value: &Value, depth: usize, out: &mut Vec<String>) {
    let start = format!("{}{key}", pad(depth));
    let deeper = pad(depth + 1);
    match value {
        Value::Array(items) => {
            let count = items.len();
            if let Some(rows) = rows(items) {
                let keys: Vec<_> = rows[0].keys().map(String::as_str).collect();
                out.push(format!("{start}[{count}]{{{}}}:", keys.join(",")));
                let rows = rows.iter().map(|row| scalars(row.values()));
                out.extend(rows.map(|row| format!("{deeper}{row}")));
            } else if items.iter().all(is_scalar) {
                out.push(format!("{start}[{count}]: {}", scalars(items.iter())));
            } else {
                out.push(format!("{start}[{count}]:"));
                for item in items {
                    if is_scalar(item) {
                        out.push(format!("{deeper}- {}", scalar(item)));
                    } else {
                        out.push(format!("{deeper}-"));
                        fields(item, depth + 2, out);
                    }
                }
            }
        }
        Value::Object(_) => {
            out.push(format!("{start}:"));
            fields(value, depth + 1, out);
        }
        value => out.push(format!("{start}: {}", scalar(value))),
    }
}

/// Los campos de un objeto. Una lista adentro de otra se escribe con su posición como clave.
fn fields(value: &Value, depth: usize, out: &mut Vec<String>) {
    match value {
        Value::Object(map) => map.iter().for_each(|(k, v)| field(k, v, depth, out)),
        Value::Array(items) => {
            let items = items.iter().enumerate();
            items.for_each(|(i, v)| field(&i.to_string(), v, depth, out));
        }
        value => out.push(format!("{}{}", pad(depth), scalar(value))),
    }
}

/// Solo listas y objetos: a otra cosa no se llega.
fn encode(value: &Value) -> String {
    let mut out = Vec::new();
    match value {
        Value::Array(_) => field("data", value, 0, &mut out),
        value => fields(value, 0, &mut out),
    }
    out.join("\n")
}
