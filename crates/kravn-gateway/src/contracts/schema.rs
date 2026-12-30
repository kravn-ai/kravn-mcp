//! Validador de los contratos: la parte de zod que usa `packages/contracts`, con el mismo resultado.
//!
//! El TS devuelve los errores de zod en `details` y en algunos `message`, y el panel los muestra. Por eso
//! acá se copian sus reglas y sus textos: qué se completa por defecto, qué claves se descartan, en qué
//! orden salen los problemas y cómo se escriben. `tests/contracts.rs` lo compara con respuestas reales de
//! zod, generadas por `parity/vectors/contracts.mjs`.

use regex::Regex;
use serde::de::DeserializeOwned;
use serde_json::{json, Map, Value};
use std::sync::LazyLock;

/// Un dato que no cumple el contrato, con la forma de un `ZodIssue`.
#[derive(Debug, Clone, PartialEq)]
pub struct Issue(pub Value);

impl Issue {
    /// Ruta unida con puntos, como la arma `flattenZod` del TS.
    pub fn path(&self) -> String {
        let parts = self.0["path"].as_array().map(Vec::as_slice).unwrap_or(&[]);
        parts
            .iter()
            .map(|p| p.as_str().map_or_else(|| p.to_string(), str::to_owned))
            .collect::<Vec<_>>()
            .join(".")
    }

    pub fn message(&self) -> &str {
        self.0["message"].as_str().unwrap_or_default()
    }
}

/// Todos los problemas de un dato. Su texto es el `message` de un `ZodError`: los problemas en JSON.
#[derive(Debug, Clone, PartialEq)]
pub struct Issues(pub Vec<Issue>);

impl Issues {
    /// Lo que el TS manda en `error.details`.
    pub fn details(&self) -> Value {
        self.0
            .iter()
            .map(|i| json!({ "path": i.path(), "message": i.message() }))
            .collect()
    }
}

impl std::fmt::Display for Issues {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let list: Vec<&Value> = self.0.iter().map(|i| &i.0).collect();
        f.write_str(&serde_json::to_string_pretty(&list).unwrap_or_default())
    }
}

impl std::error::Error for Issues {}

type Refine = fn(&Value) -> Option<Refusal>;

/// Rechazo de una regla propia: dónde, relativo al dato, y con qué mensaje.
pub struct Refusal {
    pub path: &'static [&'static str],
    pub message: &'static str,
}

enum Check {
    Min(u64),
    Max(u64),
    Email,
    Url,
    Trim,
    Lowercase,
    Pattern(Regex, Option<&'static str>),
}

enum Kind {
    String(Vec<Check>),
    Number {
        int: bool,
        min: Option<(i64, bool)>,
        max: Option<i64>,
    },
    Bool,
    Enum(&'static [&'static str]),
    Literal(&'static str),
    Array {
        item: Box<Schema>,
        min: Option<u64>,
        max: Option<u64>,
    },
    Object {
        fields: Vec<(&'static str, Schema)>,
        passthrough: bool,
    },
    Record(Box<Schema>),
    Union(Vec<Schema>),
    Unknown,
}

pub struct Schema {
    kind: Kind,
    optional: bool,
    nullable: bool,
    default: Option<Value>,
    refines: Vec<Refine>,
}

fn new(kind: Kind) -> Schema {
    Schema {
        kind,
        optional: false,
        nullable: false,
        default: None,
        refines: Vec::new(),
    }
}

pub fn string() -> Schema {
    new(Kind::String(Vec::new()))
}
pub fn number() -> Schema {
    new(Kind::Number {
        int: false,
        min: None,
        max: None,
    })
}
pub fn int() -> Schema {
    new(Kind::Number {
        int: true,
        min: None,
        max: None,
    })
}
pub fn boolean() -> Schema {
    new(Kind::Bool)
}
pub fn one_of(options: &'static [&'static str]) -> Schema {
    new(Kind::Enum(options))
}
pub fn literal(value: &'static str) -> Schema {
    new(Kind::Literal(value))
}
pub fn array(item: Schema) -> Schema {
    new(Kind::Array {
        item: Box::new(item),
        min: None,
        max: None,
    })
}
pub fn object<const N: usize>(fields: [(&'static str, Schema); N]) -> Schema {
    new(Kind::Object {
        fields: fields.into(),
        passthrough: false,
    })
}
pub fn record(value: Schema) -> Schema {
    new(Kind::Record(Box::new(value)))
}
pub fn union<const N: usize>(options: [Schema; N]) -> Schema {
    new(Kind::Union(options.into()))
}
pub fn unknown() -> Schema {
    new(Kind::Unknown)
}

impl Schema {
    fn check(mut self, check: Check) -> Self {
        match &mut self.kind {
            Kind::String(checks) => checks.push(check),
            _ => unreachable!("esa regla es solo para textos"),
        }
        self
    }

    /// Mínimo de caracteres, de elementos o de valor, según el tipo.
    pub fn min(mut self, n: u64) -> Self {
        match &mut self.kind {
            Kind::Number { min, .. } => *min = Some((n as i64, true)),
            Kind::Array { min, .. } => *min = Some(n),
            _ => return self.check(Check::Min(n)),
        }
        self
    }
    pub fn max(mut self, n: u64) -> Self {
        match &mut self.kind {
            Kind::Number { max, .. } => *max = Some(n as i64),
            Kind::Array { max, .. } => *max = Some(n),
            _ => return self.check(Check::Max(n)),
        }
        self
    }
    pub fn positive(mut self) -> Self {
        match &mut self.kind {
            Kind::Number { min, .. } => *min = Some((0, false)),
            _ => unreachable!("positive es solo para números"),
        }
        self
    }
    pub fn email(self) -> Self {
        self.check(Check::Email)
    }
    pub fn url(self) -> Self {
        self.check(Check::Url)
    }
    pub fn trim(self) -> Self {
        self.check(Check::Trim)
    }
    pub fn lowercase(self) -> Self {
        self.check(Check::Lowercase)
    }
    /// `message` es el texto propio de la regla; sin él vale el de zod.
    pub fn pattern(self, regex: &str, message: Option<&'static str>) -> Self {
        let regex = Regex::new(regex).expect("expresión regular válida");
        self.check(Check::Pattern(regex, message))
    }
    pub fn passthrough(mut self) -> Self {
        match &mut self.kind {
            Kind::Object { passthrough, .. } => *passthrough = true,
            _ => unreachable!("passthrough es solo para objetos"),
        }
        self
    }
    pub fn optional(mut self) -> Self {
        self.optional = true;
        self
    }
    pub fn nullable(mut self) -> Self {
        self.nullable = true;
        self
    }
    pub fn default(mut self, value: impl Into<Value>) -> Self {
        self.default = Some(value.into());
        self
    }
    /// Regla propia. Como en zod, corre aunque otra regla haya fallado, salvo que el tipo esté mal.
    pub fn refine(mut self, rule: Refine) -> Self {
        self.refines.push(rule);
        self
    }

    /// Valida un dato. `None` es el `undefined` de JavaScript: lo que no vino.
    pub fn parse(&self, input: Option<&Value>) -> Result<Value, Issues> {
        let mut run = Run::default();
        let value = self.walk(input, &mut run);
        match value {
            Some(value) if run.issues.is_empty() => Ok(value.unwrap_or(Value::Null)),
            _ => Err(Issues(run.issues)),
        }
    }

    /// Valida y deja el dato en su tipo.
    pub fn parse_as<T: DeserializeOwned>(&self, input: Option<&Value>) -> Result<T, Issues> {
        let value = self.parse(input)?;
        Ok(serde_json::from_value(value).expect("el contrato y el tipo describen lo mismo"))
    }

    /// `None` si el tipo está mal y no hay dato que seguir mirando (`INVALID` en zod). Adentro, `None` es
    /// un opcional que no vino.
    fn walk(&self, input: Option<&Value>, run: &mut Run) -> Option<Option<Value>> {
        let input = match (input, &self.default) {
            (None, Some(default)) => Some(default),
            (None, None) if self.optional => return Some(None),
            (Some(Value::Null), _) if self.nullable => return Some(Some(Value::Null)),
            (input, _) => input,
        };
        let value = self.typed(input, run)?;
        for rule in &self.refines {
            if let Some(refusal) = rule(&value) {
                let (mut path, message) = (run.path.clone(), refusal.message);
                path.extend(refusal.path.iter().map(|p| json!(p)));
                // `superRefine` nombra el lugar y `refine` no: zod escribe las claves en otro orden.
                run.push(if refusal.path.is_empty() {
                    json!({ "code": "custom", "message": message, "path": path })
                } else {
                    json!({ "code": "custom", "path": path, "message": message })
                });
            }
        }
        Some(Some(value))
    }

    fn typed(&self, input: Option<&Value>, run: &mut Run) -> Option<Value> {
        match &self.kind {
            Kind::String(checks) => match input {
                Some(Value::String(text)) => Some(check_string(text, checks, run)),
                _ => run.wrong_type("string", input),
            },
            Kind::Number { int, min, max } => match input {
                Some(Value::Number(n)) => Some(check_number(n, *int, *min, *max, run)),
                _ => run.wrong_type("number", input),
            },
            Kind::Bool => match input {
                Some(Value::Bool(b)) => Some(json!(b)),
                _ => run.wrong_type("boolean", input),
            },
            Kind::Enum(options) => check_enum(input, options, run),
            Kind::Literal(expected) => {
                if input.and_then(Value::as_str) == Some(expected) {
                    return Some(json!(expected));
                }
                let mut issue = Map::new();
                if let Some(received) = input {
                    issue.insert("received".into(), received.clone());
                }
                issue.insert("code".into(), json!("invalid_literal"));
                issue.insert("expected".into(), json!(expected));
                issue.insert("path".into(), json!(run.path));
                let message = format!("Invalid literal value, expected {}", json!(expected));
                issue.insert("message".into(), json!(message));
                run.push(Value::Object(issue));
                None
            }
            Kind::Array { item, min, max } => {
                let Some(Value::Array(items)) = input else {
                    return run.wrong_type("array", input);
                };
                let len = items.len() as u64;
                if let Some(min) = min.filter(|min| len < *min) {
                    run.too_small("array", min as i64, true, |n| {
                        format!("Array must contain at least {n} element(s)")
                    });
                }
                if let Some(max) = max.filter(|max| len > *max) {
                    run.too_big("array", max as i64, |n| {
                        format!("Array must contain at most {n} element(s)")
                    });
                }
                let mut out = Some(Vec::with_capacity(items.len()));
                for (i, value) in items.iter().enumerate() {
                    let parsed = run.at(json!(i), |run| item.walk(Some(value), run));
                    match (parsed, &mut out) {
                        (Some(value), Some(out)) => out.push(value.unwrap_or(Value::Null)),
                        _ => out = None,
                    }
                }
                out.map(Value::Array)
            }
            Kind::Object {
                fields,
                passthrough,
            } => {
                let Some(Value::Object(map)) = input else {
                    return run.wrong_type("object", input);
                };
                let mut out = Some(Map::new());
                for (name, field) in fields {
                    let parsed = run.at(json!(name), |run| field.walk(map.get(*name), run));
                    match (parsed, &mut out) {
                        (Some(Some(value)), Some(out)) => {
                            out.insert((*name).into(), value);
                        }
                        (Some(None), _) => {}
                        _ => out = None,
                    }
                }
                if let (true, Some(out)) = (passthrough, &mut out) {
                    for (key, value) in map {
                        if !fields.iter().any(|(name, _)| name == key) {
                            out.insert(key.clone(), value.clone());
                        }
                    }
                }
                out.map(Value::Object)
            }
            Kind::Record(item) => {
                let Some(Value::Object(map)) = input else {
                    return run.wrong_type("object", input);
                };
                let mut out = Some(Map::new());
                for (key, value) in map {
                    let parsed = run.at(json!(key), |run| item.walk(Some(value), run));
                    match (parsed, &mut out) {
                        (Some(value), Some(out)) => {
                            out.insert(key.clone(), value.unwrap_or(Value::Null));
                        }
                        _ => out = None,
                    }
                }
                out.map(Value::Object)
            }
            Kind::Union(options) => check_union(input, options, run),
            Kind::Unknown => Some(input.cloned().unwrap_or(Value::Null)),
        }
    }
}

/// El estado de una validación: por dónde va y qué encontró.
#[derive(Default)]
struct Run {
    path: Vec<Value>,
    issues: Vec<Issue>,
}

impl Run {
    fn push(&mut self, issue: Value) {
        self.issues.push(Issue(issue));
    }

    fn at<T>(&mut self, key: Value, f: impl FnOnce(&mut Self) -> T) -> T {
        self.path.push(key);
        let out = f(self);
        self.path.pop();
        out
    }

    fn wrong_type<T>(&mut self, expected: &str, input: Option<&Value>) -> Option<T> {
        let received = type_name(input);
        let message = match input {
            None => "Required".to_owned(),
            Some(_) => format!("Expected {expected}, received {received}"),
        };
        self.push(json!({
            "code": "invalid_type", "expected": expected, "received": received,
            "path": self.path, "message": message,
        }));
        None
    }

    fn too_small(&mut self, kind: &str, n: i64, inclusive: bool, text: impl Fn(i64) -> String) {
        self.push(json!({
            "code": "too_small", "minimum": n, "type": kind, "inclusive": inclusive, "exact": false,
            "message": text(n), "path": self.path,
        }));
    }

    fn too_big(&mut self, kind: &str, n: i64, text: impl Fn(i64) -> String) {
        self.push(json!({
            "code": "too_big", "maximum": n, "type": kind, "inclusive": true, "exact": false,
            "message": text(n), "path": self.path,
        }));
    }

    fn bad_string(&mut self, validation: &str, message: &str) {
        self.push(json!({
            "validation": validation, "code": "invalid_string", "message": message, "path": self.path,
        }));
    }
}

fn type_name(input: Option<&Value>) -> &'static str {
    match input {
        None => "undefined",
        Some(Value::Null) => "null",
        Some(Value::Bool(_)) => "boolean",
        Some(Value::Number(_)) => "number",
        Some(Value::String(_)) => "string",
        Some(Value::Array(_)) => "array",
        Some(Value::Object(_)) => "object",
    }
}

fn check_string(text: &str, checks: &[Check], run: &mut Run) -> Value {
    let mut text = text.to_owned();
    for check in checks {
        // JavaScript mide en unidades UTF-16: un emoji vale dos.
        let len = || text.encode_utf16().count() as u64;
        match check {
            Check::Min(n) if len() < *n => run.too_small("string", *n as i64, true, |n| {
                format!("String must contain at least {n} character(s)")
            }),
            Check::Max(n) if len() > *n => run.too_big("string", *n as i64, |n| {
                format!("String must contain at most {n} character(s)")
            }),
            Check::Min(_) | Check::Max(_) => {}
            Check::Email if !is_email(&text) => run.bad_string("email", "Invalid email"),
            Check::Url if url::Url::parse(&text).is_err() => run.bad_string("url", "Invalid url"),
            Check::Email | Check::Url => {}
            Check::Pattern(regex, message) => {
                if !regex.is_match(&text) {
                    run.bad_string("regex", message.unwrap_or("Invalid"));
                }
            }
            Check::Trim => text = text.trim().to_owned(),
            Check::Lowercase => text = text.to_lowercase(),
        }
    }
    json!(text)
}

/// La expresión de zod, con sus dos condiciones previas escritas aparte: `regex` no mira hacia adelante.
fn is_email(text: &str) -> bool {
    static EMAIL: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^(?i-u)[A-Z0-9_'+\-.]*[A-Z0-9_+-]@([A-Z0-9][A-Z0-9\-]*\.)+[A-Z]{2,}$").unwrap()
    });
    !text.starts_with('.') && !text.contains("..") && EMAIL.is_match(text)
}

fn check_number(
    n: &serde_json::Number,
    int: bool,
    min: Option<(i64, bool)>,
    max: Option<i64>,
    run: &mut Run,
) -> Value {
    let value = n.as_f64().unwrap_or(f64::MAX);
    if int && value.fract() != 0.0 {
        run.push(json!({
            "code": "invalid_type", "expected": "integer", "received": "float",
            "message": "Expected integer, received float", "path": run.path,
        }));
    }
    if let Some((min, inclusive)) = min {
        let limit = min as f64;
        if value < limit || (!inclusive && value == limit) {
            let than = if inclusive {
                "greater than or equal to"
            } else {
                "greater than"
            };
            run.too_small("number", min, inclusive, |n| {
                format!("Number must be {than} {n}")
            });
        }
    }
    if let Some(max) = max.filter(|max| value > *max as f64) {
        run.too_big("number", max, |n| {
            format!("Number must be less than or equal to {n}")
        });
    }
    // En JavaScript `10.0` y `10` son el mismo número, y así se vuelve a escribir.
    if value.fract() == 0.0 && value.abs() < 9e15 {
        return json!(value as i64);
    }
    Value::Number(n.clone())
}

fn check_enum(input: Option<&Value>, options: &[&str], run: &mut Run) -> Option<Value> {
    let expected = || {
        let quoted: Vec<String> = options.iter().map(|o| format!("'{o}'")).collect();
        quoted.join(" | ")
    };
    let Some(Value::String(text)) = input else {
        let received = type_name(input);
        let message = match input {
            None => "Required".to_owned(),
            Some(_) => format!("Expected {}, received {received}", expected()),
        };
        run.push(json!({
            "expected": expected(), "received": received, "code": "invalid_type",
            "path": run.path, "message": message,
        }));
        return None;
    };
    if options.contains(&text.as_str()) {
        return Some(json!(text));
    }
    run.push(json!({
        "received": text, "code": "invalid_enum_value", "options": options, "path": run.path,
        "message": format!("Invalid enum value. Expected {}, received '{text}'", expected()),
    }));
    None
}

/// Vale la primera opción que cumple. Si ninguna cumple pero una acertó el tipo, sus problemas son los que
/// se muestran.
fn check_union(input: Option<&Value>, options: &[Schema], run: &mut Run) -> Option<Value> {
    let mut near: Option<(Value, Vec<Issue>)> = None;
    let mut errors = Vec::new();
    for option in options {
        let mut attempt = Run {
            path: run.path.clone(),
            issues: Vec::new(),
        };
        let value = option.walk(input, &mut attempt);
        match value {
            Some(value) if attempt.issues.is_empty() => return value,
            Some(value) if near.is_none() => {
                near = Some((value.unwrap_or(Value::Null), attempt.issues.clone()));
            }
            _ => {}
        }
        errors.push(attempt.issues);
    }
    if let Some((value, issues)) = near {
        run.issues.extend(issues);
        return Some(value);
    }
    let errors: Vec<Value> = errors
        .into_iter()
        .map(|issues| {
            let issues: Vec<Value> = issues.into_iter().map(|i| i.0).collect();
            json!({ "issues": issues, "name": "ZodError" })
        })
        .collect();
    run.push(json!({
        "code": "invalid_union", "unionErrors": errors, "path": run.path, "message": "Invalid input",
    }));
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn messages(schema: &Schema, input: Value) -> Vec<String> {
        let issues = schema.parse(Some(&input)).unwrap_err();
        issues
            .0
            .iter()
            .map(|i| format!("{}: {}", i.path(), i.message()))
            .collect()
    }

    #[test]
    fn unknown_keys_are_dropped_and_defaults_filled_in_schema_order() {
        let schema = object([("b", string().default("x")), ("a", int().optional())]);
        let out = schema.parse(Some(&json!({ "z": 1, "a": 2.0 }))).unwrap();
        assert_eq!(out.to_string(), r#"{"b":"x","a":2}"#);
        assert_eq!(
            schema.parse(Some(&json!({}))).unwrap().to_string(),
            r#"{"b":"x"}"#
        );
    }

    #[test]
    fn passthrough_keeps_the_unknown_keys() {
        let schema = object([("a", int())]).passthrough();
        let out = schema.parse(Some(&json!({ "z": 1, "a": 2 }))).unwrap();
        assert_eq!(out.to_string(), r#"{"a":2,"z":1}"#);
    }

    #[test]
    fn null_is_only_valid_when_nullable() {
        assert_eq!(
            string().nullable().parse(Some(&Value::Null)).unwrap(),
            Value::Null
        );
        let optional = string().optional();
        assert_eq!(
            messages(&optional, Value::Null),
            [": Expected string, received null"]
        );
    }

    #[test]
    fn lists_report_the_index_of_each_bad_item() {
        let schema = object([("ids", array(string().min(1)).min(1).max(2))]);
        assert_eq!(
            messages(&schema, json!({ "ids": ["a", "", 3] })),
            [
                "ids: Array must contain at most 2 element(s)",
                "ids.1: String must contain at least 1 character(s)",
                "ids.2: Expected string, received number",
            ]
        );
        assert_eq!(
            messages(&schema, json!({ "ids": [] })),
            ["ids: Array must contain at least 1 element(s)"]
        );
    }

    #[test]
    fn records_validate_every_value() {
        let schema = record(string());
        assert_eq!(
            messages(&schema, json!({ "a": "x", "b": 1 })),
            ["b: Expected string, received number"]
        );
        assert_eq!(
            schema.parse(Some(&json!({ "a": "x" }))).unwrap(),
            json!({ "a": "x" })
        );
    }

    #[test]
    fn text_transforms_apply_in_the_declared_order() {
        let schema = string().trim().lowercase().min(2);
        assert_eq!(schema.parse(Some(&json!("  AB "))).unwrap(), json!("ab"));
        assert_eq!(
            messages(&schema, json!("  A ")),
            [": String must contain at least 2 character(s)"]
        );
    }

    #[test]
    fn a_pattern_uses_its_own_message_when_it_has_one() {
        assert_eq!(
            messages(&string().pattern("^a$", Some("solo a")), json!("b")),
            [": solo a"]
        );
        assert_eq!(
            messages(&string().pattern("^a$", None), json!("b")),
            [": Invalid"]
        );
    }

    #[test]
    fn plain_numbers_accept_decimals() {
        assert_eq!(number().parse(Some(&json!(1.5))).unwrap(), json!(1.5));
        assert_eq!(
            messages(&number().min(2), json!(1.5)),
            [": Number must be greater than or equal to 2"]
        );
    }

    #[test]
    fn the_typed_result_uses_the_validated_value() {
        #[derive(serde::Deserialize)]
        struct Out {
            name: String,
        }
        let schema = object([("name", string().default("Ana"))]);
        assert_eq!(
            schema.parse_as::<Out>(Some(&json!({}))).unwrap().name,
            "Ana"
        );
    }
}
