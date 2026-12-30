//! Los prompts que se escriben en Kravn, con la sintaxis de Jinja2. Espejo de `prompts/render.ts`.

use crate::db::prompts::Argument;
use anyhow::{anyhow, Result};
use minijinja::{AutoEscape, Environment, Error, ErrorKind, Output, State, UndefinedBehavior};
use serde_json::{Map, Value};
use std::sync::LazyLock;

/// Cuánto puede trabajar una plantilla: corta los bucles sin fin.
const FUEL: u64 = 1_000_000;
const MAX_OUTPUT: usize = 2 * 1024 * 1024;

static ENGINE: LazyLock<Environment<'static>> = LazyLock::new(|| {
    let mut engine = Environment::new();
    // Es texto para un modelo, no HTML.
    engine.set_auto_escape_callback(|_| AutoEscape::None);
    engine.set_trim_blocks(true);
    engine.set_lstrip_blocks(true);
    // Un argumento opcional que no vino queda vacío.
    engine.set_undefined_behavior(UndefinedBehavior::Chainable);
    engine.set_formatter(print);
    engine.set_fuel(Some(FUEL));
    minijinja_contrib::add_to_environment(&mut engine);
    engine
});

fn print(out: &mut Output, state: &State, value: &minijinja::Value) -> Result<(), Error> {
    if value.is_none() {
        return Ok(());
    }
    minijinja::escape_formatter(out, state, value)
}

/// Un destino con tope: una plantilla de pocas líneas puede armar un texto enorme.
#[derive(Default)]
struct Limited(Vec<u8>);

impl std::io::Write for Limited {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        if self.0.len() + bytes.len() > MAX_OUTPUT {
            return Err(std::io::Error::other("the text is too long"));
        }
        self.0.extend_from_slice(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn explain(error: &Error) -> anyhow::Error {
    match error.kind() {
        ErrorKind::OutOfFuel => anyhow!("The template takes too long to render."),
        ErrorKind::WriteFailure => anyhow!("The rendered text is too long."),
        _ => {
            let line = error.line().map(|n| format!(" (line {n})"));
            let detail = error.detail().map(|d| format!(": {d}"));
            let (detail, line) = (detail.unwrap_or_default(), line.unwrap_or_default());
            anyhow!("{}{detail}{line}", error.kind())
        }
    }
}

pub fn render(template: &str, values: &Map<String, Value>) -> Result<String> {
    let mut out = Limited::default();
    let done = ENGINE
        .template_from_str(template)
        .and_then(|t| t.render_captured_to(values, &mut out).map(drop));
    done.map_err(|e| explain(&e))?;
    Ok(String::from_utf8(out.0)?)
}

/// Los argumentos obligatorios que faltan o están vacíos.
pub fn missing<'a>(arguments: &'a [Argument], values: &Map<String, Value>) -> Vec<&'a str> {
    let blank = |value: Option<&Value>| match value {
        None | Some(Value::Null) => true,
        Some(value) => value == "",
    };
    let required = arguments.iter().filter(|a| a.required);
    required
        .map(|a| a.name.as_str())
        .filter(|name| blank(values.get(*name)))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn show(template: &str, values: Value) -> Result<String, String> {
        render(template, values.as_object().unwrap()).map_err(|e| e.to_string())
    }

    #[test]
    fn it_fills_a_template() {
        let template = "Hola {{ name | upper }}{{ a.b.c }}!\n{% if tags %}\n{% for t in tags %}\n- {{ t }}\n{% endfor %}\n{% endif %}\n<b>{{ html }}</b>{{ nada }}{{ nulo }}";
        let values = json!({ "name": "ana", "tags": ["x", 2], "html": "<i>", "nulo": null });
        assert_eq!(
            show(template, values).unwrap(),
            "Hola ANA!\n- x\n- 2\n<b><i></b>"
        );
    }

    #[test]
    fn a_broken_template_says_where() {
        let error = show("a\n{% if %}", json!({})).unwrap_err();
        assert!(error.contains("(line 2)"), "{error}");
        assert!(show("{{ x | nofilter }}", json!({})).is_err());
    }

    #[test]
    fn a_template_cannot_take_the_gateway_down() {
        let bomb = "{% for a in range(9999) %}{% for b in range(9999) %}{% endfor %}{% endfor %}";
        assert_eq!(
            show(bomb, json!({})).unwrap_err(),
            "The template takes too long to render."
        );
        let huge = "{% for a in range(5000) %}{{ x }}{% endfor %}";
        assert_eq!(
            show(huge, json!({ "x": "y".repeat(1000) })).unwrap_err(),
            "The rendered text is too long."
        );
    }

    #[test]
    fn required_arguments_cannot_be_blank() {
        let arguments: Vec<Argument> = serde_json::from_value(json!([
            { "name": "a", "required": true }, { "name": "b", "required": true },
            { "name": "c", "required": true }, { "name": "d" },
        ]))
        .unwrap();
        let values = json!({ "a": "", "b": 0 });
        assert_eq!(missing(&arguments, values.as_object().unwrap()), ["a", "c"]);
    }
}
