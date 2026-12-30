//! Los prompts que se escriben en Kravn, con la sintaxis de Jinja2. Espejo de `prompts/render.ts`.
//!
//! Los procesa el mismo Nunjucks que en el TS, adentro de QuickJS: imitarlo en Rust deja afuera filtros y
//! formas de mostrar los valores que los prompts ya usan. Desde una plantilla se puede llegar a correr
//! JavaScript. Acá no importa: el motor es nuevo en cada uso, no tiene a qué acceder y tiene límites.

use crate::db::prompts::Argument;
use anyhow::{anyhow, bail, Result};
use rquickjs::{context::EvalOptions, Context, Ctx, Function, Runtime};
use serde_json::{Map, Value};
use std::time::{Duration, Instant};
use tokio::sync::Semaphore;

const NUNJUCKS: &str = include_str!("../assets/nunjucks.min.js");
const SETUP: &str = "
const engine = new nunjucks.Environment({ getSource: () => null }, { autoescape: false, throwOnUndefined: false, trimBlocks: true, lstripBlocks: true });
globalThis.render = (template, values) => engine.renderString(template, JSON.parse(values)).toWellFormed();
";
const TIME: Duration = Duration::from_secs(1);
const MEMORY: usize = 64 << 20;
const MAX_OUTPUT: usize = 2 * 1024 * 1024;

/// Cuántas se procesan a la vez. Las demás esperan.
static TURNS: Semaphore = Semaphore::const_new(4);

pub async fn render(template: &str, values: &Map<String, Value>) -> Result<String> {
    let (template, values) = (template.to_owned(), serde_json::to_string(values)?);
    let _turn = TURNS.acquire().await?;
    tokio::task::spawn_blocking(move || run(template, values)).await?
}

fn run(template: String, values: String) -> Result<String> {
    let runtime = Runtime::new()?;
    runtime.set_memory_limit(MEMORY);
    let end = Instant::now() + TIME;
    runtime.set_interrupt_handler(Some(Box::new(move || Instant::now() > end)));
    let text = Context::full(&runtime)?.with(|ctx: Ctx| {
        let mut options = EvalOptions::default();
        options.strict = false;
        let done = ctx
            .eval_with_options::<(), _>(NUNJUCKS, options)
            .and_then(|()| ctx.eval::<(), _>(SETUP))
            .and_then(|()| ctx.globals().get::<_, Function>("render"))
            .and_then(|render| render.call::<_, String>((template, values)));
        done.map_err(|error| {
            let thrown = ctx.catch();
            let message = thrown.as_exception().and_then(|e| e.message());
            anyhow!(message.unwrap_or_else(|| error.to_string()))
        })
    });
    if Instant::now() > end {
        bail!("The template takes too long to render.");
    }
    let text = text?;
    if text.len() > MAX_OUTPUT {
        bail!("The rendered text is too long.");
    }
    Ok(text)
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

    async fn show(template: &str, values: Value) -> Result<String, String> {
        let done = render(template, values.as_object().unwrap()).await;
        done.map_err(|e| e.to_string())
    }

    /// Generado con `parity/vectors/templates.mjs`.
    #[tokio::test]
    async fn templates_come_out_like_in_the_ts() {
        let recorded: Value =
            serde_json::from_str(include_str!("../tests/fixtures/templates.json")).unwrap();
        for case in recorded["cases"].as_array().unwrap() {
            let template = case["template"].as_str().unwrap();
            let got = show(template, recorded["values"].clone()).await;
            let expected = case["text"].as_str().map(str::to_owned);
            let expected = expected.ok_or(case["error"].as_str().unwrap_or_default().to_owned());
            assert_eq!(got, expected, "{template}");
        }
    }

    #[tokio::test]
    async fn a_template_cannot_take_the_gateway_down() {
        for bomb in [
            "{% for a in range(99999) %}{% for b in range(99999) %}{% endfor %}{% endfor %}",
            "{{ ''.constructor.constructor('while (true) {}')() }}",
        ] {
            let error = show(bomb, json!({})).await.unwrap_err();
            assert_eq!(error, "The template takes too long to render.");
        }
        let huge = "{% for a in range(5000) %}{{ x }}{% endfor %}";
        let values = json!({ "x": "y".repeat(1000) });
        assert_eq!(
            show(huge, values).await.unwrap_err(),
            "The rendered text is too long."
        );
        let endless = "{% macro m(x) %}{{ m(x ~ x) }}{% endmacro %}{{ m('abcdefgh') }}";
        assert!(show(endless, json!({})).await.is_err());
        let grow =
            "{% set x = 'a' %}{% for i in range(60) %}{% set x = x ~ x %}{% endfor %}{{ x }}";
        assert!(show(grow, json!({})).await.is_err());
    }

    /// En el TS esto llega al proceso del gateway.
    #[tokio::test]
    async fn a_template_reaches_nothing_outside() {
        let run = |code: &str| format!("{{{{ ''.constructor.constructor(\"{code}\")() }}}}");
        for name in ["process", "require", "fetch", "std", "os"] {
            let seen = show(&run(&format!("return typeof {name}")), json!({})).await;
            assert_eq!(seen.unwrap(), "undefined", "{name}");
        }
        let left = run("globalThis.secreto = 1");
        show(&left, json!({})).await.unwrap();
        let seen = show(&run("return typeof secreto"), json!({})).await;
        assert_eq!(seen.unwrap(), "undefined");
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
