//! Los valores sueltos de JSON leídos como los lee JavaScript. Los plugins reciben argumentos de un modelo y
//! respuestas de otros sistemas: esto hace que un número escrito como texto, o un campo que falta, den lo
//! mismo que en el TS.

use percent_encoding::{utf8_percent_encode, AsciiSet, NON_ALPHANUMERIC};
use serde_json::{Map, Value};

/// `String(value ?? '')`.
pub fn text(value: &Value) -> String {
    match value {
        Value::Null => String::new(),
        Value::String(text) => text.clone(),
        Value::Number(n) => n
            .as_f64()
            .filter(|_| n.is_f64())
            .map_or(n.to_string(), number_text),
        Value::Bool(b) => b.to_string(),
        Value::Array(items) => items.iter().map(text).collect::<Vec<_>>().join(","),
        Value::Object(_) => "[object Object]".into(),
    }
}

/// Un número como lo escribe JavaScript: `2.0` es `2`.
pub fn number_text(n: f64) -> String {
    if n.is_nan() {
        "NaN".into()
    } else if n == 0.0 {
        "0".into()
    } else if n.is_infinite() {
        if n > 0.0 { "Infinity" } else { "-Infinity" }.into()
    } else {
        n.to_string()
    }
}

/// `String(args.name ?? '').trim()`.
pub fn arg(args: &Map<String, Value>, name: &str) -> String {
    raw_arg(args, name).trim().to_owned()
}

/// `String(args.name ?? '')`.
pub fn raw_arg(args: &Map<String, Value>, name: &str) -> String {
    args.get(name).map(text).unwrap_or_default()
}

/// `Number(value)`. Lo que falta es `NaN`, igual que `undefined`.
pub fn number(value: Option<&Value>) -> f64 {
    match value {
        None => f64::NAN,
        Some(Value::Null) => 0.0,
        Some(Value::Bool(b)) => (*b).into(),
        Some(Value::Number(n)) => n.as_f64().unwrap_or(f64::NAN),
        Some(value @ (Value::String(_) | Value::Array(_))) => match text(value).trim() {
            "" => 0.0,
            // Rust acepta "inf" y "nan", que JavaScript no.
            text if text.contains(|c: char| c.is_ascii_alphabetic() && !"eE".contains(c)) => {
                f64::NAN
            }
            text => text.parse().unwrap_or(f64::NAN),
        },
        Some(Value::Object(_)) => f64::NAN,
    }
}

/// `Number(args.name) || default`, dentro de un rango.
pub fn limit(args: &Map<String, Value>, name: &str, default: f64, min: f64, max: f64) -> f64 {
    let n = number(args.get(name));
    let n = if n.is_nan() || n == 0.0 { default } else { n };
    n.clamp(min, max)
}

/// Lo que en JavaScript entra a un `if`.
pub fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().is_some_and(|n| n != 0.0),
        Value::String(text) => !text.is_empty(),
        Value::Array(_) | Value::Object(_) => true,
    }
}

/// `a || b || c`, como texto. Vacío si ninguno sirve.
pub fn first<'a>(values: impl IntoIterator<Item = &'a Value>) -> String {
    let found = values.into_iter().find(|v| truthy(v));
    found.map(text).unwrap_or_default()
}

/// El texto de un campo, o el alternativo si falta: `value ?? default`.
pub fn text_or(value: &Value, default: &str) -> String {
    if value.is_null() {
        default.to_owned()
    } else {
        text(value)
    }
}

/// `value ?? []`.
pub fn list(value: &Value) -> &[Value] {
    value.as_array().map_or(&[], Vec::as_slice)
}

/// Acorta un texto y lo marca con puntos suspensivos.
pub fn clip(text: &str, max: usize) -> String {
    match text.char_indices().nth(max) {
        Some((end, _)) => format!("{}…", &text[..end]),
        None => text.to_owned(),
    }
}

const COMPONENT: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'_')
    .remove(b'.')
    .remove(b'!')
    .remove(b'~')
    .remove(b'*')
    .remove(b'\'')
    .remove(b'(')
    .remove(b')');

/// `encodeURIComponent(text)`.
pub fn encode(text: &str) -> String {
    utf8_percent_encode(text, COMPONENT).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn values_read_like_in_javascript() {
        for (value, expected) in [
            (json!(null), ""),
            (json!(2.0), "2"),
            (json!(0.5), "0.5"),
            (json!(-0.0), "0"),
            (json!([1, null, "a"]), "1,,a"),
            (json!({}), "[object Object]"),
        ] {
            assert_eq!(text(&value), expected);
        }
        for (value, expected) in [
            (json!(" 12 "), 12.0),
            (json!(""), 0.0),
            (json!("1e3"), 1000.0),
            (json!(true), 1.0),
            (json!(["7"]), 7.0),
        ] {
            assert_eq!(number(Some(&value)), expected, "{value}");
        }
        for value in [json!("inf"), json!("nan"), json!("12px"), json!({})] {
            assert!(number(Some(&value)).is_nan(), "{value}");
        }
        assert_eq!(encode("a b/ñ'(1)~"), "a%20b%2F%C3%B1'(1)~");
        assert_eq!(first([&json!(""), &json!(0), &json!("x")]), "x");
        assert_eq!(
            (clip("ñandú", 5), clip("ñandú", 2)),
            ("ñandú".into(), "ña…".into())
        );
    }

    #[test]
    fn limits_stay_in_range() {
        let args = json!({ "a": "500", "b": 0, "c": -3, "d": "x" });
        let args = args.as_object().unwrap();
        let get = |name| limit(args, name, 25.0, 1.0, 50.0);
        assert_eq!(
            [get("a"), get("b"), get("c"), get("d"), get("e")],
            [50.0, 25.0, 1.0, 25.0, 25.0]
        );
    }
}
