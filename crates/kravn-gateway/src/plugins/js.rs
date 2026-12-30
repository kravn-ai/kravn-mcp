//! Los valores sueltos de JSON leídos como los lee JavaScript. Los plugins reciben argumentos de un modelo y
//! respuestas de otros sistemas: esto hace que un número escrito como texto, o un campo que falta, den lo
//! mismo que en el TS.

use anyhow::{bail, Result};
use percent_encoding::{utf8_percent_encode, AsciiSet, NON_ALPHANUMERIC};
use serde_json::{Map, Value};
use unicode_normalization::char::is_combining_mark;
use unicode_normalization::UnicodeNormalization;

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
    } else if (1e-6..1e21).contains(&n.abs()) {
        n.to_string()
    } else {
        let text = format!("{n:e}");
        match text.split_once("e-") {
            Some(_) => text,
            None => text.replace('e', "e+"),
        }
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

/// `Math.trunc(Number(args.name)) || default`, dentro de un rango.
pub fn whole(args: &Map<String, Value>, name: &str, default: f64, min: f64, max: f64) -> f64 {
    let n = number(args.get(name)).trunc();
    let n = if n.is_nan() || n == 0.0 { default } else { n };
    n.clamp(min, max)
}

/// `Math.round(n)`: los medios van para arriba.
pub fn round(n: f64) -> f64 {
    let floor = n.floor();
    if n - floor >= 0.5 {
        floor + 1.0
    } else {
        floor
    }
}

/// `n.toFixed(digits)`. Un empate exacto se aleja del cero; Rust lo lleva al par más cercano.
pub fn fixed(n: f64, digits: i32) -> String {
    let power = 10f64.powi(digits);
    let scaled = n.abs() * power;
    let tie = scaled.fract() == 0.5 && n.abs().mul_add(power, -scaled) == 0.0;
    let n = if tie {
        (scaled.ceil() / power).copysign(n)
    } else {
        n + 0.0
    };
    format!("{n:.*}", digits as usize)
}

/// Un número como lo pone `JSON.stringify`: `2.0` es `2`, y lo que no es un número es `null`.
pub fn json_number(n: f64) -> Value {
    if n.fract() == 0.0 && n.abs() < 9e15 {
        (n as i64).into()
    } else {
        n.into()
    }
}

fn tidy(value: &Value) -> Value {
    match value {
        Value::Number(n) if n.is_f64() => json_number(n.as_f64().unwrap_or(f64::NAN)),
        Value::Array(items) => items.iter().map(tidy).collect(),
        Value::Object(fields) => {
            Value::Object(fields.iter().map(|(k, v)| (k.clone(), tidy(v))).collect())
        }
        other => other.clone(),
    }
}

/// `JSON.stringify(value)`.
pub fn json(value: &Value) -> String {
    tidy(value).to_string()
}

/// `JSON.stringify(value, null, 2)`.
pub fn pretty(value: &Value) -> String {
    format!("{:#}", tidy(value))
}

/// Un argumento que es un JSON, ya armado o escrito como texto. `Null` si falta.
pub fn json_arg(args: &Map<String, Value>, name: &str) -> Result<Value> {
    match args.get(name) {
        None => Ok(Value::Null),
        Some(Value::String(text)) if text.is_empty() => Ok(Value::Null),
        Some(Value::String(text)) => match serde_json::from_str(text) {
            Ok(value) => Ok(value),
            Err(_) => bail!("{name} must be valid JSON."),
        },
        Some(value) => Ok(value.clone()),
    }
}

/// Un sí o no que puso un modelo. El texto `"false"` es un no, aunque para JavaScript sea un sí.
pub fn flag(value: &Value) -> bool {
    truthy(value) && value.as_str() != Some("false")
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

/// `a ?? b ?? c`. `Null` si faltan todos.
pub fn given<'a>(values: impl IntoIterator<Item = &'a Value>) -> &'a Value {
    let found = values.into_iter().find(|v| !v.is_null());
    found.unwrap_or(&Value::Null)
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

/// Para ordenar nombres como `localeCompare`: primero signos, después números y letras; los acentos y las
/// mayúsculas solo desempatan.
pub fn sort_key(text: &str) -> impl Ord {
    const SIGNS: &str = " _-,;:!?.'\"()[]{}@*/\\&#%`^+<=>|~$";
    let rank = |c: char| match SIGNS.find(c) {
        Some(at) => (0, at as u32),
        None => (1, c as u32),
    };
    let letters = || text.nfd().filter(|c| !is_combining_mark(*c));
    let base: Vec<_> = letters().flat_map(char::to_lowercase).map(rank).collect();
    let accents: String = text.to_lowercase().nfd().collect();
    let capitals: Vec<_> = letters().map(char::is_uppercase).collect();
    (base, accents, capitals)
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
        for (n, expected) in [
            (1e21, "1e+21"),
            (-1.5e-7, "-1.5e-7"),
            (1e20, "100000000000000000000"),
            (0.000001, "0.000001"),
        ] {
            assert_eq!(number_text(n), expected);
        }
        assert_eq!(encode("a b/ñ'(1)~"), "a%20b%2F%C3%B1'(1)~");
        assert_eq!(first([&json!(""), &json!(0), &json!("x")]), "x");
        assert_eq!(
            (clip("ñandú", 5), clip("ñandú", 2)),
            ("ñandú".into(), "ña…".into())
        );
    }

    #[test]
    fn numbers_and_json_are_written_like_in_javascript() {
        for (n, expected) in [
            (0.25, "0.3"),
            (0.75, "0.8"),
            (1.45, "1.4"),
            (-0.25, "-0.3"),
            (-0.0, "0.0"),
            (7.5, "7.5"),
            (f64::NAN, "NaN"),
        ] {
            assert_eq!(fixed(n, 1), expected, "{n}");
        }
        assert_eq!([round(2.5), round(-2.5), round(0.4)], [3.0, -2.0, 0.0]);
        assert_eq!(json(&json!({ "a": [1500.0, 0.5] })), r#"{"a":[1500,0.5]}"#);
        assert_eq!(pretty(&json!([2.0, {}])), "[\n  2,\n  {}\n]");
        assert_eq!(json_number(f64::NAN), Value::Null);
    }

    #[test]
    fn arguments_from_a_model_are_read_with_care() {
        let args =
            json!({ "a": "[1]", "b": "", "c": { "x": 1 }, "d": "{", "e": "false", "f": 1.9 });
        let args = args.as_object().unwrap();
        assert_eq!(json_arg(args, "a").unwrap(), json!([1]));
        assert_eq!(json_arg(args, "b").unwrap(), Value::Null);
        assert_eq!(json_arg(args, "c").unwrap(), json!({ "x": 1 }));
        let error = json_arg(args, "d").unwrap_err().to_string();
        assert_eq!(error, "d must be valid JSON.");
        assert!(!flag(&args["e"]) && flag(&json!("yes")) && !flag(&json!(false)));
        assert_eq!(whole(args, "f", 5.0, 1.0, 9.0), 1.0);
        assert_eq!(whole(args, "z", 5.0, 1.0, 9.0), 5.0);
        let (nothing, x) = (Value::Null, json!(false));
        assert_eq!(given([&nothing, &x]), &x);
    }

    #[test]
    fn names_sort_like_in_javascript() {
        // El orden que da `localeCompare` en Node.
        let names = [
            "_x", "-a", "(p)", "@b", "1 n", "10", "2", "a", "A", "á", "ab", "area", "Área", "B",
            "módulo", "zeta", "Zeta",
        ];
        let mut sorted = names;
        sorted.reverse();
        sorted.sort_by_cached_key(|n| sort_key(n));
        assert_eq!(sorted, names);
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
