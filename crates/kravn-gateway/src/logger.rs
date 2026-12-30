//! Logs. En producción, una línea JSON por evento con los campos de pino (`level` numérico, `time` en
//! milisegundos, `msg`), para que lo que ya lee los del TS siga sirviendo. En desarrollo, texto legible.

use serde_json::{json, Map, Value};
use std::fmt;
use tracing::field::{Field, Visit};
use tracing::{Event, Level, Subscriber};
use tracing_subscriber::fmt::format::Writer;
use tracing_subscriber::fmt::{FmtContext, FormatEvent, FormatFields};
use tracing_subscriber::registry::LookupSpan;
use tracing_subscriber::EnvFilter;

pub fn init(production: bool) {
    let level = level_from(std::env::var("LOG_LEVEL").ok().as_deref());
    // sqlx anota cada consulta: solo interesan sus problemas.
    let filter = EnvFilter::new(format!("{level},sqlx=warn"));
    let builder = tracing_subscriber::fmt().with_env_filter(filter);
    if production {
        builder.event_format(Pino).init();
    } else {
        builder.init();
    }
}

fn level_from(value: Option<&str>) -> &'static str {
    match value.unwrap_or_default() {
        "trace" => "trace",
        "debug" => "debug",
        "warn" => "warn",
        "error" | "fatal" => "error",
        "silent" => "off",
        _ => "info",
    }
}

struct Pino;

struct Fields(Map<String, Value>);

impl Fields {
    fn add(&mut self, field: &Field, value: Value) {
        let name = match field.name() {
            "message" => "msg",
            name => name,
        };
        self.0.insert(name.to_owned(), value);
    }
}

impl Visit for Fields {
    fn record_i64(&mut self, field: &Field, value: i64) {
        self.add(field, json!(value));
    }
    fn record_u64(&mut self, field: &Field, value: u64) {
        self.add(field, json!(value));
    }
    fn record_bool(&mut self, field: &Field, value: bool) {
        self.add(field, json!(value));
    }
    fn record_str(&mut self, field: &Field, value: &str) {
        self.add(field, json!(value));
    }
    fn record_debug(&mut self, field: &Field, value: &dyn fmt::Debug) {
        self.add(field, json!(format!("{value:?}")));
    }
}

fn line(level: &Level, time: i64, fields: Map<String, Value>) -> String {
    let level = match *level {
        Level::TRACE => 10,
        Level::DEBUG => 20,
        Level::INFO => 30,
        Level::WARN => 40,
        Level::ERROR => 50,
    };
    let mut out = Map::new();
    out.insert("level".into(), json!(level));
    out.insert("time".into(), json!(time));
    out.insert("pid".into(), json!(std::process::id()));
    out.extend(fields);
    Value::Object(out).to_string()
}

impl<S, N> FormatEvent<S, N> for Pino
where
    S: Subscriber + for<'a> LookupSpan<'a>,
    N: for<'a> FormatFields<'a> + 'static,
{
    fn format_event(
        &self,
        _: &FmtContext<'_, S, N>,
        mut writer: Writer<'_>,
        event: &Event<'_>,
    ) -> fmt::Result {
        let mut fields = Fields(Map::new());
        event.record(&mut fields);
        let now = time::OffsetDateTime::now_utc().unix_timestamp_nanos() / 1_000_000;
        writeln!(
            writer,
            "{}",
            line(event.metadata().level(), now as i64, fields.0)
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_line_has_the_pino_fields_and_stays_in_one_line() {
        let mut fields = Map::new();
        fields.insert("msg".into(), json!("a\nb"));
        let text = line(&Level::WARN, 5, fields);
        assert!(!text.contains('\n'));
        let parsed: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(
            (&parsed["level"], &parsed["time"], &parsed["msg"]),
            (&json!(40), &json!(5), &json!("a\nb"))
        );
    }

    #[test]
    fn unknown_levels_fall_back_to_info() {
        assert_eq!(level_from(None), "info");
        assert_eq!(level_from(Some("fatal")), "error");
        assert_eq!(level_from(Some("silent")), "off");
        assert_eq!(level_from(Some("x")), "info");
    }
}
