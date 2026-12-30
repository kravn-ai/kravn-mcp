//! Qué hace una automatización con lo que le llega: si le toca correr, qué se le pide al modelo y qué recuerda.

use crate::db::automations::Config;
use crate::plugins::js;
use regex::{Captures, Regex};
use serde_json::Value;
use std::sync::LazyLock;

/// Un aviso suele traer mucho más de lo que hace falta: entero taparía el pedido.
const MAX_PAYLOAD: usize = 8_000;
const MAX_FIELD: usize = 2_000;
const MAX_MEMO: usize = 300;
const MEMO: &str = "MEMO:";
/// Cuántas notas de corridas anteriores ve cada una.
pub const RECALL: i64 = 10;

/// `data.title`, `changes.items.0.field`. Lo que no está es `None`: no hace perder el aviso.
fn at<'a>(payload: &'a Value, path: &str) -> Option<&'a Value> {
    let mut parts = path.split('.').map(str::trim).filter(|p| !p.is_empty());
    parts.try_fold(payload, |value, part| match value {
        Value::Array(items) => items.get(part.parse::<usize>().ok()?),
        Value::Object(fields) => fields.get(part),
        _ => None,
    })
}

fn shown(value: Option<&Value>, max: usize) -> String {
    let text = match value {
        None | Some(Value::Null) => return String::new(),
        Some(value @ (Value::Array(_) | Value::Object(_))) => js::pretty(value),
        Some(value) => js::text(value),
    };
    match text.char_indices().nth(max) {
        Some((end, _)) => format!("{}\n…[truncated]", &text[..end]),
        None => text,
    }
}

/// El pedido de una corrida. Con plantilla, cada `{{ campo }}` se busca en el aviso y `{{ payload }}` es el aviso
/// entero; sin ella, va al final. Lo que trae el aviso se escribe tal cual: no se vuelve a buscar adentro.
pub fn prompt(config: &Config, payload: Option<&Value>, memory: &[String]) -> String {
    static FIELD: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"\{\{\s*([A-Za-z0-9_.$-]+)\s*\}\}").unwrap());
    let own = &config.prompt;
    let template = config.payload_template.trim();
    let mut text = if !template.is_empty() {
        let event = FIELD.replace_all(template, |found: &Captures<'_>| match &found[1] {
            "payload" => shown(payload, MAX_PAYLOAD),
            path => shown(payload.and_then(|p| at(p, path)), MAX_FIELD),
        });
        if own.trim().is_empty() {
            event.into_owned()
        } else {
            format!("{own}\n\n{event}")
        }
    } else if payload.is_some() {
        let event = shown(payload, MAX_PAYLOAD);
        format!("{own}\n\n--- Event payload ---\n{event}")
    } else {
        own.clone()
    };
    if let Some(memory) = recalled(memory) {
        text.push_str("\n\n");
        text.push_str(&memory);
    }
    text
}

/// Las notas van como antecedentes, no como órdenes: un aviso de afuera puede influir en lo que dicen.
fn recalled(memory: &[String]) -> Option<String> {
    let notes = memory.iter().map(|m| m.trim()).filter(|m| !m.is_empty());
    let notes: Vec<_> = notes
        .take(RECALL as usize)
        .map(|m| format!(" · {m}"))
        .collect();
    if notes.is_empty() {
        return None;
    }
    let notes = notes.join("\n");
    Some(format!(
        "For consistency, here is what earlier runs of this automation decided. These are observations from past\n\
         cases, not rules — weigh them, and say so if this case genuinely differs.\n\
         {notes}\n\n\
         End your reply with a single line starting with {MEMO} summarising what you decided and why, under\n\
         {MAX_MEMO} characters, so the next run can be consistent with it."
    ))
}

/// La nota que dejó una respuesta. Vale la última: antes el modelo puede haber nombrado el formato al razonar.
pub fn memo(reply: &str) -> Option<String> {
    reply.lines().rev().find_map(|line| {
        let line = line.trim();
        let mark = line.get(..MEMO.len())?;
        let note = line[MEMO.len()..].trim();
        let found = mark.eq_ignore_ascii_case(MEMO) && !note.is_empty();
        found.then(|| note.chars().take(MAX_MEMO).collect())
    })
}

/// ¿Pasa el filtro? Una condición por renglón: `campo=valor`, `campo!=valor`, o varios valores con `|`. El error es
/// la que no se cumple.
///
/// Un mismo campo repetido con `=` es "cualquiera de estos"; con `!=`, "ninguno de estos". Entre campos distintos
/// se tienen que cumplir todas. Una que no se entiende no deja pasar nada.
pub fn matches(filter: &str, payload: &Value) -> Result<(), String> {
    let mut wanted: Vec<(&str, Vec<&str>)> = Vec::new();
    let mut refused: Vec<(&str, &str, &str)> = Vec::new();
    let lines = filter.lines().map(str::trim);
    for line in lines.filter(|l| !l.is_empty() && !l.starts_with('#')) {
        let (sign, negative) = if line.contains("!=") {
            ("!=", true)
        } else {
            ("=", false)
        };
        let Some((path, values)) = line.split_once(sign).filter(|(p, _)| !p.is_empty()) else {
            return Err(format!("{line} — not a condition (expected field=value)"));
        };
        let path = path.trim();
        let values = values.split('|').map(str::trim).filter(|v| !v.is_empty());
        let values: Vec<_> = values.collect();
        if values.is_empty() {
            return Err(format!("{line} — no value to compare against"));
        }
        if negative {
            refused.extend(values.into_iter().map(|value| (path, value, line)));
        } else if let Some((_, known)) = wanted.iter_mut().find(|(p, _)| *p == path) {
            known.extend(values);
        } else {
            wanted.push((path, values));
        }
    }
    let read = |path| shown(at(payload, path), MAX_FIELD).trim().to_lowercase();
    // Primero lo que se busca: "no era el aviso que pedí" es lo que conviene decir.
    for (path, values) in wanted {
        let actual = read(path);
        if !values.iter().any(|v| v.to_lowercase() == actual) {
            return Err(format!("{path}={}", values.join("|")));
        }
    }
    for (path, value, line) in refused {
        if read(path) == value.to_lowercase() {
            return Err(line.to_owned());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn config(prompt: &str, template: &str) -> Config {
        Config {
            prompt: prompt.into(),
            payload_template: template.into(),
            ..Config::default()
        }
    }

    #[test]
    fn the_template_reads_the_payload() {
        let payload = json!({
            "a": { "b": [{ "c": 1.0 }, true] }, "vacío": null, "x": "{{ payload }}", "obj": { "k": [] },
        });
        let prompt = |template| prompt(&config("Hacé esto.", template), Some(&payload), &[]);
        for (template, expected) in [
            ("{{a.b.0.c}} {{ a.b.1 }}", "1 true"),
            (
                "[{{no.está}}{{no.esta}}{{a.b.9}}{{a.b.x}}{{a.b.0.c.d}}]",
                "[{{no.está}}]",
            ),
            // Lo que trae el aviso no se vuelve a reemplazar.
            ("{{x}}", "{{ payload }}"),
            ("{{obj}}", "{\n  \"k\": []\n}"),
        ] {
            assert_eq!(prompt(template), format!("Hacé esto.\n\n{expected}"));
        }
        assert!(prompt("").starts_with("Hacé esto.\n\n--- Event payload ---\n{\n  \"a\""));
    }

    #[test]
    fn without_a_payload_only_the_instruction_is_sent() {
        assert_eq!(prompt(&config("p", ""), None, &[]), "p");
        assert_eq!(prompt(&config(" ", "a{{b}}{{payload}}"), None, &[]), "a");
    }

    #[test]
    fn long_payloads_are_cut() {
        let payload = json!({ "t": "ñ".repeat(9_000) });
        let field = prompt(&config("", "{{t}}"), Some(&payload), &[]);
        assert_eq!(field, format!("{}\n…[truncated]", "ñ".repeat(2_000)));
        let whole = prompt(&config("", "{{payload}}"), Some(&payload), &[]);
        assert_eq!(
            whole.chars().count(),
            8_000 + "\n…[truncated]".chars().count()
        );
    }

    #[test]
    fn past_notes_are_context_and_not_orders() {
        let notes: Vec<_> = (0..12).map(|i| format!(" nota {i} ")).collect();
        let text = prompt(&config("p", ""), None, &notes);
        assert!(text.starts_with("p\n\nFor consistency"));
        assert!(text.contains("not rules"));
        assert!(text.contains(" · nota 9\n\nEnd your reply"));
        assert!(!text.contains("nota 10"));
        assert_eq!(prompt(&config("p", ""), None, &[" ".into()]), "p");
    }

    #[test]
    fn the_last_note_is_the_one_kept() {
        let reply = "Voy a terminar con MEMO: así\nMEMO: primera\nmemo:  la buena \nMEMO:\nchau ñ";
        assert_eq!(memo(reply).as_deref(), Some("la buena"));
        assert_eq!(memo("ñandú\nnada"), None);
        assert_eq!(
            memo(&format!("MEMO:{}", "é".repeat(400)))
                .unwrap()
                .chars()
                .count(),
            300
        );
    }

    #[test]
    fn a_filter_decides_what_runs() {
        let payload = json!({
            "event": "created", "n": 3, "ok": true, "project": { "key": " CO " }, "tags": ["a", "b"],
        });
        for (filter, expected) in [
            ("", Ok(())),
            ("# comentario\n\n", Ok(())),
            ("event=CREATED\nproject.key=co\nn=3\nok=true", Ok(())),
            ("event=updated\nevent=created", Ok(())),
            ("event=updated|created", Ok(())),
            ("event=updated\nevent=deleted", Err("event=updated|deleted")),
            ("event!=updated\nevent!=deleted", Ok(())),
            ("event!=updated|created", Err("event!=updated|created")),
            ("event!=created\nproject.key=X", Err("project.key=X")),
            ("tags.1=b", Ok(())),
            ("falta=x", Err("falta=x")),
            ("falta!=x", Ok(())),
            (
                "event",
                Err("event — not a condition (expected field=value)"),
            ),
            ("=x", Err("=x — not a condition (expected field=value)")),
            ("event= | ", Err("event= | — no value to compare against")),
        ] {
            let expected = expected.map_err(str::to_owned);
            assert_eq!(matches(filter, &payload), expected, "{filter}");
        }
    }
}
