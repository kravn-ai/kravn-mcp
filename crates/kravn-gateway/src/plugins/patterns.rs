//! Expresiones regulares escritas para JavaScript, que es como las escribe quien configura un gancho.
//!
//! Casi todas pasan a `regex`, que siempre tarda en proporción al texto. Lo que `regex` no tiene (mirar
//! alrededor, repetir un grupo) corre en un motor de JavaScript con el tiempo contado: el texto es de afuera y
//! puede estar hecho para que tarde. Una expresión que no se entiende o que se pasa del tiempo es un error: el
//! gancho que la usa no puede dar por bueno lo que no llegó a revisar.

use anyhow::{anyhow, Result};
use regex::{NoExpand, Regex, RegexBuilder};
use rquickjs::{Context, Ctx, Function, Runtime};
use std::cell::Cell;
use std::iter::Peekable;
use std::str::Chars;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Cuánto puede tardar el motor de JavaScript en todo lo que hace un gancho con un contenido.
const BUDGET: Duration = Duration::from_secs(1);
const MEMORY: usize = 256 << 20;

/// `\s` de JavaScript.
const SPACE: &str =
    r"\t-\r \x{a0}\x{1680}\x{2000}-\x{200a}\x{2028}\x{2029}\x{202f}\x{205f}\x{3000}\x{feff}";

enum Pattern {
    Own(&'static Regex),
    Linear(Regex),
    /// Su lugar en el motor.
    Engine(usize),
}

/// Las expresiones de un gancho, listas para usar con un contenido.
#[derive(Default)]
pub struct Patterns {
    list: Vec<Pattern>,
    engine: Option<Engine>,
}

impl Patterns {
    pub fn own(own: &'static [Regex]) -> Self {
        Self {
            list: own.iter().map(Pattern::Own).collect(),
            engine: None,
        }
    }

    /// Agrega una frase, que se busca sin mirar mayúsculas.
    pub fn phrase(&mut self, phrase: &str) -> Result<()> {
        let regex = insensitive(&regex::escape(phrase))?;
        self.list.push(Pattern::Linear(regex));
        Ok(())
    }

    /// Agrega una expresión de JavaScript.
    pub fn add(&mut self, source: &str, flags: &str) -> Result<()> {
        self.list.push(match translate(source, flags) {
            Some(regex) => Pattern::Linear(regex),
            None => {
                if self.engine.is_none() {
                    self.engine = Some(Engine::new()?);
                }
                let engine = self.engine.as_ref().expect("recién creado");
                Pattern::Engine(engine.call("add", (source, flags))?)
            }
        });
        Ok(())
    }

    pub fn is_empty(&self) -> bool {
        self.list.is_empty()
    }

    pub fn found(&self, text: &str) -> Result<bool> {
        for pattern in &self.list {
            if self.matches(pattern, text)? {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Cambia todo lo que encuentra, una expresión después de la otra. Dice si había algo.
    pub fn replace(&self, text: &mut String, with: &str) -> Result<bool> {
        let mut found = false;
        for pattern in &self.list {
            if !self.matches(pattern, text)? {
                continue;
            }
            found = true;
            // El reemplazo va tal cual: en el TS, un `$&` volvía a poner lo que se quería sacar.
            *text = match pattern {
                Pattern::Own(regex) => regex.replace_all(text, NoExpand(with)).into_owned(),
                Pattern::Linear(regex) => regex.replace_all(text, NoExpand(with)).into_owned(),
                Pattern::Engine(at) => self.engine("replace", (*at, text.as_str(), with))?,
            };
        }
        Ok(found)
    }

    fn matches(&self, pattern: &Pattern, text: &str) -> Result<bool> {
        match pattern {
            Pattern::Own(regex) => Ok(regex.is_match(text)),
            Pattern::Linear(regex) => Ok(regex.is_match(text)),
            Pattern::Engine(at) => self.engine("test", (*at, text)),
        }
    }

    fn engine<A, R>(&self, name: &str, args: A) -> Result<R>
    where
        A: for<'js> rquickjs::function::IntoArgs<'js>,
        R: for<'js> rquickjs::FromJs<'js>,
    {
        let engine = self.engine.as_ref();
        engine
            .expect("se crea con el primer patrón")
            .call(name, args)
    }
}

/// Una expresión propia, escrita igual que en el TS.
pub fn own(source: &str, flags: &str) -> Regex {
    translate(source, flags).expect("patrón propio")
}

pub fn insensitive(source: &str) -> Result<Regex> {
    let regex = RegexBuilder::new(source).case_insensitive(true).build();
    regex.map_err(|_| anyhow!("the phrase is too long"))
}

/// Un motor de JavaScript que solo mira textos.
struct Engine {
    context: Context,
    deadline: Arc<Mutex<Instant>>,
    left: Cell<Duration>,
}

const HELPERS: &str = r"
const all = [];
globalThis.add = (source, flags) => all.push(new RegExp(source, flags)) - 1;
globalThis.test = (at, text) => { all[at].lastIndex = 0; return all[at].test(text); };
globalThis.replace = (at, text, to) => { all[at].lastIndex = 0; return text.replace(all[at], () => to).toWellFormed(); };
";

impl Engine {
    fn new() -> Result<Self> {
        let runtime = Runtime::new()?;
        runtime.set_memory_limit(MEMORY);
        let deadline = Arc::new(Mutex::new(Instant::now() + BUDGET));
        let limit = deadline.clone();
        runtime.set_interrupt_handler(Some(Box::new(move || {
            Instant::now() > *limit.lock().unwrap_or_else(|e| e.into_inner())
        })));
        let context = Context::full(&runtime)?;
        context.with(|ctx| ctx.eval::<(), _>(HELPERS))?;
        Ok(Self {
            context,
            deadline,
            left: Cell::new(BUDGET),
        })
    }

    fn call<A, R>(&self, name: &str, args: A) -> Result<R>
    where
        A: for<'js> rquickjs::function::IntoArgs<'js>,
        R: for<'js> rquickjs::FromJs<'js>,
    {
        let start = Instant::now();
        *self.deadline.lock().unwrap_or_else(|e| e.into_inner()) = start + self.left.get();
        let result = self.context.with(|ctx: Ctx| {
            let function: Function = ctx.globals().get(name)?;
            function.call(args).map_err(|error| {
                let thrown = ctx.catch();
                match thrown.as_exception().and_then(|e| e.message()) {
                    Some(message) => anyhow!("{message}"),
                    None => anyhow!("{error}"),
                }
            })
        });
        let left = self.left.get().saturating_sub(start.elapsed());
        self.left.set(left);
        if left.is_zero() {
            return Err(anyhow!("the pattern took too long on this content"));
        }
        result
    }
}

/// La misma expresión para `regex`, con lo que quiere decir en JavaScript. `None` si usa algo que `regex` no
/// tiene, o que no vale la pena traducir: ante la duda, que lo diga el motor de JavaScript.
fn translate(source: &str, flags: &str) -> Option<Regex> {
    if flags.chars().any(|f| !"gims".contains(f)) || has_repeated(flags) {
        return None;
    }
    let mut out = String::new();
    let mut rest = source.chars().peekable();
    // Si lo último se puede repetir. Repetir otra cosa es un error en JavaScript, y en `regex` no siempre.
    let mut repeatable = false;
    while let Some(c) = rest.next() {
        let mut atom = true;
        match c {
            '\\' => match rest.next()? {
                'b' => {
                    out.push_str(r"(?-u:\b)");
                    atom = false;
                }
                c => match set(c) {
                    Some((negated, set)) => {
                        let not = if negated { "^" } else { "" };
                        out.push_str(&format!("[{not}{set}]"));
                    }
                    None => out.push_str(&single(c, &mut rest)?),
                },
            },
            '.' if flags.contains('s') => out.push_str("(?s:.)"),
            '.' => out.push_str(r"[^\n\r\x{2028}\x{2029}]"),
            '[' => class(&mut out, &mut rest)?,
            '(' => {
                out.push('(');
                if rest.next_if_eq(&'?').is_some() {
                    out.push('?');
                    let kind = rest.next().filter(|c| ":<".contains(*c))?;
                    out.push(kind);
                    if kind == '<' {
                        // Un nombre. `(?<=` y `(?<!` miran para atrás.
                        out.push(rest.next().filter(char::is_ascii_alphabetic)?);
                    }
                }
                atom = false;
            }
            ')' => out.push(')'),
            '|' => {
                out.push('|');
                atom = false;
            }
            '^' | '$' if flags.contains('m') => return None,
            '^' | '$' => {
                out.push_str(if c == '^' { r"\A" } else { r"\z" });
                atom = false;
            }
            '*' | '+' | '?' | '{' => {
                if !repeatable {
                    return None;
                }
                out.push(c);
                if c == '{' {
                    let mut count = String::new();
                    while let Some(c) = rest.next_if(|c| c.is_ascii_digit() || *c == ',') {
                        count.push(c);
                    }
                    let (min, max) = count.split_once(',').unwrap_or((&count, ""));
                    if min.is_empty() || max.contains(',') || rest.next()? != '}' {
                        return None;
                    }
                    out.push_str(&count);
                    out.push('}');
                }
                if rest.next_if_eq(&'?').is_some() {
                    out.push('?');
                }
                atom = false;
            }
            ']' | '}' => return None,
            c => out.push_str(&literal(c)?),
        }
        repeatable = atom;
    }
    let regex = RegexBuilder::new(&out)
        .case_insensitive(flags.contains('i'))
        .build();
    regex.ok()
}

fn has_repeated(flags: &str) -> bool {
    flags.char_indices().any(|(i, f)| flags[..i].contains(f))
}

/// `\d`, `\w` y `\s`, que en JavaScript no miran más allá del inglés, y si están negadas.
fn set(c: char) -> Option<(bool, &'static str)> {
    let set = match c.to_ascii_lowercase() {
        'd' => "0-9",
        'w' => "0-9A-Za-z_",
        's' => SPACE,
        _ => return None,
    };
    Some((c.is_ascii_uppercase(), set))
}

/// Un carácter tal cual. Los que ocupan dos lugares en JavaScript se repiten y se cuentan distinto.
fn literal(c: char) -> Option<String> {
    (c.len_utf16() == 1).then(|| regex::escape(&c.to_string()))
}

/// Lo que sigue a una barra, cuando es un solo carácter.
fn single(c: char, rest: &mut Peekable<Chars>) -> Option<String> {
    let digits = match c {
        'n' | 'r' | 't' | 'f' | 'v' => return Some(format!("\\{c}")),
        'x' => 2,
        'u' => 4,
        c if c.is_ascii_alphanumeric() => return None,
        c => return literal(c),
    };
    let hex: String = rest.by_ref().take(digits).collect();
    if hex.len() != digits || !hex.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    let c = char::from_u32(u32::from_str_radix(&hex, 16).ok()?)?;
    Some(format!("\\x{{{:x}}}", u32::from(c)))
}

/// Un conjunto entre corchetes. El primero ya se leyó.
fn class(out: &mut String, rest: &mut Peekable<Chars>) -> Option<()> {
    out.push('[');
    if rest.next_if_eq(&'^').is_some() {
        out.push('^');
    }
    if rest.peek() == Some(&']') {
        return None;
    }
    // Si un guion acá arma un rango con lo anterior.
    let mut open = false;
    loop {
        match rest.next()? {
            ']' => break,
            '-' if open => {
                let mut ahead = rest.clone();
                let next = ahead.next()?;
                let is_set = next == '\\' && set(ahead.next()?).is_some();
                if next == ']' || is_set {
                    out.push_str("\\-");
                } else {
                    out.push('-');
                    match rest.next()? {
                        '\\' => out.push_str(&in_class(rest)?),
                        c => out.push_str(&literal(c)?),
                    }
                }
                open = false;
            }
            '\\' => match rest.peek().copied().and_then(set) {
                Some((negated, set)) => {
                    rest.next();
                    let not = if negated { "^" } else { "" };
                    out.push_str(&format!("[{not}{set}]"));
                    open = false;
                }
                None => {
                    out.push_str(&in_class(rest)?);
                    open = true;
                }
            },
            c => {
                out.push_str(&literal(c)?);
                open = true;
            }
        }
    }
    out.push(']');
    Some(())
}

fn in_class(rest: &mut Peekable<Chars>) -> Option<String> {
    match rest.next()? {
        // Adentro de un conjunto es el carácter de retroceso.
        'b' => Some(r"\x08".into()),
        c => single(c, rest),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEXTS: [&str; 12] = [
        "",
        "abc ABC 123",
        "a-b_c.d/e\\f",
        "ñandú día 日本 éa",
        "uno\ndos\r\ntres\u{2028}cuatro",
        "x{2} [y] (z) ^$ a|b && ~~ --",
        "\u{a0}\u{feff}\u{85} \t\u{b}",
        "٣ ７ 3",
        "aaa aab baa",
        "#<p>&amp;</p>\"'`",
        "2026-01-01T10:00",
        "s S ſ k K \u{212a}",
    ];

    /// Lo que se traduce da lo mismo que en el motor de JavaScript.
    #[test]
    fn translated_patterns_mean_the_same() {
        let sources = [
            r"\d+",
            r"\D",
            r"\w+",
            r"\W+",
            r"\s",
            r"\S+",
            r"\bd",
            r"a\b",
            r".",
            r".+",
            "^a",
            "e$",
            r"^\s*$",
            r"[\d-x]",
            r"[\w-.]",
            r"[a-]",
            r"[-a]",
            r"[a-c-e]",
            r"[^\s\w]",
            r"[^\W]",
            r"[[a]",
            r"[&&~~]",
            r"[a&&b]",
            r"[\]\\^]",
            r"[\x41-\x43]",
            r"[\b]",
            r"\x41",
            r"\u00f1",
            r"[\u00e0-\u00ff]",
            r"\.",
            r"\/",
            r"\-",
            r"\<p",
            r"\>",
            "<p>",
            "a|b|",
            "(a)(b)?",
            "(?:ab)+",
            "(?<n>a)b",
            "a{2}",
            "a{2,}",
            "a{1,2}?",
            "a+?b",
            "a*b",
            "ñ+",
            "#",
            " ",
            r"\(z\)",
            "[(z)]",
            r"\&\~",
            "\"'`",
            r"[^\n]+",
            r"\r?\n",
            r"--",
            "\u{212a}",
        ];
        let engine = Engine::new().unwrap();
        for source in sources {
            for flags in ["g", "gi", "gs", "gis"] {
                let regex = translate(source, flags);
                let regex = regex.unwrap_or_else(|| panic!("no se tradujo {source}"));
                let at: usize = engine.call("add", (source, flags)).unwrap();
                for text in TEXTS {
                    // `regex` también junta la K de los grados y la s larga: encuentra de más, no de menos.
                    if flags.contains('i') && text.contains('\u{212a}') {
                        continue;
                    }
                    let expected: String = engine.call("replace", (at, text, "·")).unwrap();
                    let found = regex.replace_all(text, NoExpand("·"));
                    // Los vacíos pegados a otra coincidencia se cuentan distinto.
                    let tidy = |s: &str| s.replace("··", "·").replace("··", "·");
                    assert_eq!(tidy(&found), tidy(&expected), "/{source}/{flags} {text:?}");
                }
            }
        }
    }

    #[test]
    fn what_javascript_rejects_is_rejected() {
        for source in [
            "(",
            ")",
            "[",
            "a**",
            "*",
            "^*",
            r"\b+",
            "a{2,1}",
            "[z-a]",
            "(?<n>a)(?<n>b)",
            r"\",
            "a++",
            "(?=",
            "+a",
        ] {
            assert!(translate(source, "g").is_none(), "{source}");
            assert!(Patterns::default().add(source, "g").is_err(), "{source}");
        }
        for flags in ["gg", "gx", "uv"] {
            assert!(Patterns::default().add("a", flags).is_err(), "{flags}");
        }
    }

    #[test]
    fn the_rest_runs_in_the_engine() {
        for (source, flags, text, expected) in [
            ("(?<=a)b", "g", "ab cb", "a· cb"),
            ("a(?!b)", "gi", "ab Ac", "ab ·c"),
            (r"(\w)\1", "g", "aab bb", "·b ·"),
            ("^x$", "gm", "x\ny\nx", "·\ny\n·"),
            ("x", "gy", "xxax", "··ax"),
            (r"\u{1f600}", "gu", "a😀", "a·"),
            ("[^]b", "g", "ab", "·"),
            ("a{", "g", "a{", "·"),
            (r"\Bb", "g", "ab b", "a· b"),
            ("😀", "g", "a😀b", "a·b"),
        ] {
            assert!(translate(source, flags).is_none(), "{source}");
            let mut patterns = Patterns::default();
            patterns.add(source, flags).unwrap();
            let mut text = text.to_owned();
            assert!(patterns.found(&text).unwrap() && patterns.replace(&mut text, "·").unwrap());
            assert_eq!(text, expected, "/{source}/{flags}");
        }
    }

    #[test]
    fn a_hostile_text_does_not_take_forever() {
        let hostile = "a".repeat(100_000);
        let start = Instant::now();
        // Con `regex` no hay forma de que tarde.
        let mut linear = Patterns::default();
        linear.add("(a+)+$x", "g").unwrap();
        assert!(!linear.found(&hostile).unwrap());
        for source in ["(?=(a+)+b)", r"(a*)*\1b", "(?=.*b)c"] {
            let mut patterns = Patterns::default();
            patterns.add(source, "g").unwrap();
            let error = patterns.found(&hostile).unwrap_err().to_string();
            assert_eq!(
                error, "the pattern took too long on this content",
                "{source}"
            );
        }
        assert!(
            start.elapsed() < Duration::from_secs(8),
            "{:?}",
            start.elapsed()
        );
    }
}
