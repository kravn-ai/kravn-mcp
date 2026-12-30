//! Los valores sueltos de JSON leídos como los lee JavaScript. Los plugins reciben argumentos de un modelo y
//! respuestas de otros sistemas: esto hace que un número escrito como texto, o un campo que falta, den lo
//! mismo que en el TS.

use anyhow::{bail, Result};
use percent_encoding::{utf8_percent_encode, AsciiSet, NON_ALPHANUMERIC};
use serde::Serialize;
use serde_json::ser::{Formatter, PrettyFormatter, Serializer};
use serde_json::{Map, Value};
use std::borrow::Borrow;
use std::io::{Result as IoResult, Write};
use time::{macros::format_description, OffsetDateTime};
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
        if n.abs() < 1.0 {
            text
        } else {
            text.replace('e', "e+")
        }
    }
}

/// `n.toFixed(digits)`: un empate va para arriba, y no al par como en Rust.
pub fn fixed(n: f64, digits: usize) -> String {
    let tie = (n * f64::powi(2.0, digits as i32 + 1)).abs() % 2.0 == 1.0;
    let n = if tie { n * (1.0 + f64::EPSILON) } else { n };
    // Sumar cero saca el signo de `-0`.
    format!("{:.digits$}", n + 0.0)
}

/// Un número como lo pone `JSON.stringify`: `2.0` es `2`, y lo que no es un número es `null`.
pub fn json_number(n: f64) -> Value {
    if n.fract() == 0.0 && n.abs() < 9e15 {
        (n as i64).into()
    } else {
        n.into()
    }
}

/// `date.toISOString()`.
pub fn iso(at: OffsetDateTime) -> String {
    let format =
        format_description!("[year]-[month]-[day]T[hour]:[minute]:[second].[subsecond digits:3]Z");
    at.to_offset(time::UtcOffset::UTC)
        .format(format)
        .expect("una fecha en UTC siempre se puede escribir")
}

/// `${value}`: lo que falta se ve como `undefined`.
pub fn shown(value: Option<&Value>) -> String {
    match value {
        None => "undefined".into(),
        Some(Value::Null) => "null".into(),
        Some(value) => text(value),
    }
}

/// Un objeto con los campos que no faltan, como lo escribe `JSON.stringify`.
pub fn object<'a, V: Borrow<Value>>(
    fields: impl IntoIterator<Item = (&'a str, Option<V>)>,
) -> Value {
    let fields = fields.into_iter();
    let present =
        fields.filter_map(|(name, value)| Some((name.to_owned(), value?.borrow().clone())));
    Value::Object(present.collect())
}

/// Escribe los números como JavaScript: `2.0` es `2`, y así un sistema que espera un entero lo acepta.
struct Numbers<F>(F);

impl<F: Formatter> Formatter for Numbers<F> {
    fn write_f64<W: ?Sized + Write>(&mut self, out: &mut W, n: f64) -> IoResult<()> {
        out.write_all(number_text(n).as_bytes())
    }
    fn begin_array<W: ?Sized + Write>(&mut self, out: &mut W) -> IoResult<()> {
        self.0.begin_array(out)
    }
    fn end_array<W: ?Sized + Write>(&mut self, out: &mut W) -> IoResult<()> {
        self.0.end_array(out)
    }
    fn begin_array_value<W: ?Sized + Write>(&mut self, out: &mut W, first: bool) -> IoResult<()> {
        self.0.begin_array_value(out, first)
    }
    fn end_array_value<W: ?Sized + Write>(&mut self, out: &mut W) -> IoResult<()> {
        self.0.end_array_value(out)
    }
    fn begin_object<W: ?Sized + Write>(&mut self, out: &mut W) -> IoResult<()> {
        self.0.begin_object(out)
    }
    fn end_object<W: ?Sized + Write>(&mut self, out: &mut W) -> IoResult<()> {
        self.0.end_object(out)
    }
    fn begin_object_key<W: ?Sized + Write>(&mut self, out: &mut W, first: bool) -> IoResult<()> {
        self.0.begin_object_key(out, first)
    }
    fn begin_object_value<W: ?Sized + Write>(&mut self, out: &mut W) -> IoResult<()> {
        self.0.begin_object_value(out)
    }
    fn end_object_value<W: ?Sized + Write>(&mut self, out: &mut W) -> IoResult<()> {
        self.0.end_object_value(out)
    }
}

fn write(value: &Value, format: impl Formatter) -> String {
    let mut out = Vec::new();
    let done = value.serialize(&mut Serializer::with_formatter(&mut out, Numbers(format)));
    done.expect("un JSON propio se puede escribir");
    String::from_utf8(out).expect("un JSON es UTF-8")
}

/// `JSON.stringify(value)`.
pub fn stringify(value: &Value) -> String {
    write(value, serde_json::ser::CompactFormatter)
}

/// `JSON.stringify(value, null, 2)`.
pub fn pretty(value: &Value) -> String {
    write(value, PrettyFormatter::new())
}

/// `String(args.name ?? '').trim()`.
pub fn arg(args: &Map<String, Value>, name: &str) -> String {
    raw_arg(args, name).trim().to_owned()
}

/// `String(args.name ?? '')`.
pub fn raw_arg(args: &Map<String, Value>, name: &str) -> String {
    args.get(name).map(text).unwrap_or_default()
}

/// `String(args.name ?? default)`.
pub fn arg_or(args: &Map<String, Value>, name: &str, default: &str) -> String {
    text_or(args.get(name).unwrap_or(&Value::Null), default)
}

/// Un sí o no. Los modelos a veces lo mandan como texto, y para JavaScript `"false"` es verdadero.
pub fn yes(value: &Value) -> bool {
    match value {
        Value::String(text) if text.trim().eq_ignore_ascii_case("false") => false,
        value => truthy(value),
    }
}

/// `yes(args.name)`.
pub fn flag(args: &Map<String, Value>, name: &str) -> bool {
    args.get(name).is_some_and(yes)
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

/// Un entero que hay que dar: en JavaScript, `null` y un texto vacío son cero.
pub fn whole(args: &Map<String, Value>, name: &str) -> Option<i64> {
    let value = args.get(name)?;
    if text(value).trim().is_empty() {
        return None;
    }
    let n = number(Some(value));
    n.is_finite().then_some(n as i64)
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
pub fn whole_limit(args: &Map<String, Value>, name: &str, default: f64, min: f64, max: f64) -> f64 {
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

/// `Object.entries(object)`: las claves que son un número van primero y en orden.
pub fn entries(object: &Map<String, Value>) -> Vec<(&String, &Value)> {
    let index = |key: &str| {
        let n = key.parse::<u32>().ok()?;
        (n != u32::MAX && n.to_string() == key).then_some(n)
    };
    let mut entries: Vec<_> = object.iter().collect();
    entries.sort_by_key(|(key, _)| index(key).map_or(u64::MAX, u64::from));
    entries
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

/// `new URLSearchParams(pairs).toString()`.
pub fn query(pairs: &[(&str, &str)]) -> String {
    let mut out = form_urlencoded::Serializer::new(String::new());
    out.extend_pairs(pairs).finish()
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
            (json!(1e-7), "1e-7"),
            (json!(0.000001), "0.000001"),
            (json!(-1.5e21), "-1.5e+21"),
            (json!(1e20), "100000000000000000000"),
        ] {
            assert_eq!(text(&value), expected);
        }
        assert_eq!(shown(None) + &shown(Some(&json!(null))), "undefinednull");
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
    fn arguments_from_a_model_are_read_with_care() {
        let args =
            json!({ "a": "[1]", "b": "", "c": { "x": 1 }, "d": "{", "e": "false", "f": 1.9 });
        let args = args.as_object().unwrap();
        assert_eq!(json_arg(args, "a").unwrap(), json!([1]));
        assert_eq!(json_arg(args, "b").unwrap(), Value::Null);
        assert_eq!(json_arg(args, "c").unwrap(), json!({ "x": 1 }));
        let error = json_arg(args, "d").unwrap_err().to_string();
        assert_eq!(error, "d must be valid JSON.");
        assert!(!yes(&args["e"]) && yes(&json!("yes")) && !yes(&json!(false)));
        assert_eq!(whole_limit(args, "f", 5.0, 1.0, 9.0), 1.0);
        assert_eq!(whole_limit(args, "z", 5.0, 1.0, 9.0), 5.0);
        let (nothing, x) = (Value::Null, json!(false));
        assert_eq!([round(2.5), round(-2.5), round(0.4)], [3.0, -2.0, 0.0]);
        assert_eq!(json_number(f64::NAN), Value::Null);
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
    fn json_is_written_like_in_javascript() {
        let value = json!({ "b": 2.0, "a": [1e21, 0.5, []], "c": {}, "d": "ñ\u{1}\n\u{2028}" });
        assert_eq!(
            stringify(&value),
            "{\"b\":2,\"a\":[1e+21,0.5,[]],\"c\":{},\"d\":\"ñ\\u0001\\n\u{2028}\"}"
        );
        assert_eq!(
            pretty(&json!({ "a": [1.0], "b": {} })),
            "{\n  \"a\": [\n    1\n  ],\n  \"b\": {}\n}"
        );
        let given = json!({ "a": 1, "b": null });
        let made = object([
            ("x", given.get("b")),
            ("y", given.get("c")),
            ("z", given.get("a")),
        ]);
        assert_eq!(stringify(&made), "{\"x\":null,\"z\":1}");
    }

    #[test]
    fn decimals_round_like_in_javascript() {
        for (n, expected) in [
            (0.125, "0.13"),
            (-0.125, "-0.13"),
            (0.375, "0.38"),
            (2.675, "2.67"),
            (1.005, "1.00"),
            (-0.0, "0.00"),
            (1234.5, "1234.50"),
        ] {
            assert_eq!(fixed(n, 2), expected, "{n}");
        }
        assert_eq!((fixed(0.5, 0), fixed(2.5, 0)), ("1".into(), "3".into()));
    }

    #[test]
    fn dates_are_written_with_milliseconds() {
        let at = OffsetDateTime::from_unix_timestamp_nanos(1_767_225_600_007_900_000).unwrap();
        assert_eq!(iso(at), "2026-01-01T00:00:00.007Z");
    }

    #[test]
    fn a_flag_or_a_number_written_as_text_means_what_it_says() {
        let args = json!({ "a": "false", "b": "true", "c": true, "d": "", "e": null, "f": "3.9", "g": "x" });
        let args = args.as_object().unwrap();
        let flags = ["a", "b", "c", "d", "e", "no"].map(|name| flag(args, name));
        assert_eq!(flags, [false, true, true, false, false, false]);
        let numbers = ["d", "e", "f", "g", "no"].map(|name| whole(args, name));
        assert_eq!(numbers, [None, None, Some(3), None, None]);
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

    #[test]
    fn keys_and_queries_come_out_like_in_javascript() {
        let ids = json!({ "b": 1, "10": 1, "01": 1, "2": 1, "-1": 1 });
        let keys = entries(ids.as_object().unwrap());
        let keys: Vec<_> = keys.into_iter().map(|(key, _)| key.as_str()).collect();
        assert_eq!(keys, ["2", "10", "b", "01", "-1"]);
        assert_eq!(
            query(&[("a", "b c&*~ñ"), ("$d", "")]),
            "a=b+c%26*%7E%C3%B1&%24d="
        );
    }
}
