//! De HTML a Markdown: menos ruido, y muchos menos tokens para el modelo. Espejo de `lib/html.ts`.
//!
//! El HTML viene de afuera. Lo que sale no puede tener etiquetas vivas ni imágenes `data:`, y una celda no
//! puede romper su tabla.

use regex::{Captures, Regex};
use std::sync::LazyLock;

/// Lo más grande que se convierte, en caracteres. Lo que pasa de acá queda como vino.
pub const MAX_HTML: usize = 128 * 1024;

/// Una tabla con más celdas que esto no se empareja: unas filas muy desparejas ocuparían miles de veces lo que
/// ocupa el original.
const MAX_CELLS: usize = 50_000;

macro_rules! re {
    ($pattern:expr) => {{
        static RE: LazyLock<Regex> = LazyLock::new(|| Regex::new($pattern).expect("patrón propio"));
        &*RE
    }};
}

/// Un elemento con su contenido, para nombres de etiqueta que no se confunden entre sí.
macro_rules! element {
    ($name:literal) => {
        re!(concat!(
            r"(?is)<",
            $name,
            r"(?-u:\b)[^>]*>(.*?)</",
            $name,
            ">"
        ))
    };
}

pub fn too_large(html: &str) -> bool {
    html.len() > MAX_HTML && html.chars().nth(MAX_HTML).is_some()
}

fn code_point(digits: &str, radix: u32, literal: &str) -> String {
    let c = u32::from_str_radix(digits, radix)
        .ok()
        .and_then(char::from_u32);
    c.map_or(literal.to_owned(), String::from)
}

pub fn decode_entities(text: &str) -> String {
    let named =
        re!("&(amp|lt|gt|quot|#39|apos|nbsp);").replace_all(text, |m: &Captures| match &m[1] {
            "amp" => "&",
            "lt" => "<",
            "gt" => ">",
            "quot" => "\"",
            "nbsp" => " ",
            _ => "'",
        });
    let decimal = re!("&#([0-9]{1,7});");
    let decimal = decimal.replace_all(&named, |m: &Captures| code_point(&m[1], 10, &m[0]));
    let hex = re!("&#x([0-9a-fA-F]{1,6});");
    let hex = hex.replace_all(&decimal, |m: &Captures| code_point(&m[1], 16, &m[0]));
    hex.into_owned()
}

/// Hasta que no cambie más: así no sobrevive una entidad escrita dos veces, como `&amp;#124;`.
fn decode_fully(text: &str) -> String {
    let mut text = text.to_owned();
    for _ in 0..5 {
        let next = decode_entities(&text);
        if next == text {
            break;
        }
        text = next;
    }
    text
}

/// Un `<` que empieza una etiqueta deja de ser una: lo que escondía una entidad no vuelve a la vida.
pub fn neutralize_tags(text: &str) -> String {
    let tag = re!("<([a-zA-Z/!?])");
    tag.replace_all(text, "&lt;$1").into_owned()
}

pub fn looks_html(text: &str) -> bool {
    re!(r"(?is)</?[a-z].{0,200}?>").is_match(text)
}

/// Una imagen incrustada (`data:`) no le sirve al modelo y puede ser enorme: se va.
fn image_source(src: &str) -> &str {
    let plain = decode_fully(src);
    let refused = re!(r"(?i)^\s*(?:data|javascript|vbscript):").is_match(&plain);
    if refused || plain.chars().count() > 2048 {
        ""
    } else {
        src
    }
}

fn without_tags(html: &str) -> String {
    re!("<[^<>]+>").replace_all(html, "").into_owned()
}

fn cell(html: &str) -> String {
    let text = re!("<[^<>]+>").replace_all(html, " ");
    let text = neutralize_tags(&decode_fully(&text));
    let words: Vec<_> = text.split_whitespace().collect();
    words.join(" ").replace('|', "\\|")
}

fn table(html: &str) -> String {
    let cells = re!(r"(?is)<(?:td(?-u:\b)[^>]*>(.*?)</td|th(?-u:\b)[^>]*>(.*?)</th)>");
    let row = |m: Captures| -> Vec<String> {
        let found = cells.captures_iter(m.get(1).map_or("", |m| m.as_str()));
        found.map(|c| cell(group(&c))).collect()
    };
    let rows = element!("tr").captures_iter(html).map(row);
    let rows: Vec<_> = rows.filter(|row| !row.is_empty()).collect();
    let Some(width) = rows.iter().map(Vec::len).max() else {
        return String::new();
    };
    let pad = width * rows.len() <= MAX_CELLS;
    let mut out = String::new();
    for (i, row) in rows.iter().enumerate() {
        let missing = if pad { width - row.len() } else { 0 };
        if i > 0 {
            out.push('\n');
        }
        out.push_str("| ");
        out.push_str(&row.join(" | "));
        out.push_str(&" | ".repeat(missing));
        out.push_str(" |");
        if i == 0 {
            out.push_str("\n| ---");
            out.push_str(&" | ---".repeat(width - 1));
            out.push_str(" |");
        }
    }
    out
}

/// El primer grupo que participó: el contenido, en los patrones con una alternativa por etiqueta.
fn group<'a>(m: &Captures<'a>) -> &'a str {
    let found = m.iter().skip(1).flatten().next();
    found.map_or("", |m| m.as_str())
}

pub fn to_markdown(html: &str) -> String {
    if too_large(html) {
        return html.to_owned();
    }
    // Sin NUL en lo que entra, nadie puede falsificar la marca de una tabla.
    let mut s = html.replace('\0', "");
    let mut step = |re: &Regex, to: &dyn Fn(&Captures) -> String| {
        s = re.replace_all(&s, to).into_owned();
    };
    step(re!("(?s)<!--.*?-->"), &|_| String::new());
    step(
        re!(r"(?is)<(?:script(?-u:\b).*?</script|style(?-u:\b).*?</style)>"),
        &|_| String::new(),
    );
    // Las tablas salen terminadas y esperan aparte: el último paso no puede deshacer lo que se escapó.
    let tables = std::cell::RefCell::new(Vec::new());
    step(element!("table"), &|m| {
        let done = table(&m[1]);
        if done.is_empty() {
            return done;
        }
        let mut tables = tables.borrow_mut();
        tables.push(done);
        format!("\n\n\0T{}\0\n\n", tables.len() - 1)
    });
    step(
        re!(concat!(
            "(?is)<(?:h1[^>]*>(.*?)</h1|h2[^>]*>(.*?)</h2|h3[^>]*>(.*?)</h3",
            "|h4[^>]*>(.*?)</h4|h5[^>]*>(.*?)</h5|h6[^>]*>(.*?)</h6)>"
        )),
        &|m| {
            let level = (1..=6).find(|i| m.get(*i).is_some()).unwrap_or(1);
            format!("\n{} {}\n", "#".repeat(level), group(m).trim())
        },
    );
    step(
        re!(r"(?is)<(?:strong(?-u:\b)[^>]*>(.*?)</strong|b(?-u:\b)[^>]*>(.*?)</b)>"),
        &|m| format!("**{}**", group(m).trim()),
    );
    step(
        re!(r"(?is)<(?:em(?-u:\b)[^>]*>(.*?)</em|i(?-u:\b)[^>]*>(.*?)</i)>"),
        &|m| format!("*{}*", group(m).trim()),
    );
    step(
        re!(r#"(?is)<a(?-u:\b)[^>]*href=["']([^"']*)["'][^>]*>(.*?)</a>"#),
        &|m| format!("[{}]({})", m[2].trim(), &m[1]),
    );
    step(
        re!(r#"(?i)<img(?-u:\b)[^>]*alt=["']([^"']*)["'][^>]*src=["']([^"']*)["'][^>]*>"#),
        &|m| format!("![{}]({})", &m[1], image_source(&m[2])),
    );
    step(
        re!(r#"(?i)<img(?-u:\b)[^>]*src=["']([^"']*)["'][^>]*>"#),
        &|m| format!("![]({})", image_source(&m[1])),
    );
    step(element!("li"), &|m| format!("- {}\n", m[1].trim()));
    step(re!("(?i)</(?:ul|ol)>"), &|_| "\n".into());
    step(element!("pre"), &|m| {
        format!("\n```\n{}\n```\n", without_tags(&m[1]).trim())
    });
    step(element!("code"), &|m| format!("`{}`", without_tags(&m[1])));
    step(element!("blockquote"), &|m| {
        format!("\n> {}\n", without_tags(&m[1]).trim())
    });
    step(re!(r"(?i)<br\s*/?>"), &|_| "\n".into());
    step(re!("(?i)</p>"), &|_| "\n\n".into());
    step(re!(r"(?i)<p(?-u:\b)[^>]*>"), &|_| String::new());

    let s = without_tags(&s).replace("![]()", "");
    let s = neutralize_tags(&decode_entities(&s));
    let tables = tables.into_inner();
    let s = re!("\0T([0-9]+)\0").replace_all(&s, |m: &Captures| {
        let table = m[1].parse().ok().and_then(|i: usize| tables.get(i));
        table.cloned().unwrap_or_default()
    });
    let s = re!(r"\n{3,}").replace_all(&s, "\n\n");
    let s = re!(r"[ \t]+\n").replace_all(&s, "\n");
    s.trim().to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    #[test]
    fn it_converts_like_the_typescript() {
        let recorded = include_str!("../../tests/fixtures/text/html.json");
        let recorded: Vec<[Value; 3]> = serde_json::from_str(recorded).unwrap();
        assert!(recorded.len() > 40);
        for [html, markdown, looks] in recorded {
            let html = html.as_str().unwrap();
            assert_eq!(to_markdown(html), markdown.as_str().unwrap(), "{html:?}");
            assert_eq!(looks_html(html), looks.as_bool().unwrap(), "{html:?}");
        }
    }

    #[test]
    fn hostile_input_stays_small_and_fast() {
        let start = std::time::Instant::now();
        // Una fila enorme y miles cortas: emparejadas serían decenas de megas.
        let wide = "<td></td>".repeat(7_000);
        let html = format!(
            "<table><tr>{wide}</tr>{}</table>",
            "<tr><td></td></tr>".repeat(3_000)
        );
        assert!(!too_large(&html));
        assert!(to_markdown(&html).len() < 200_000);
        for piece in [
            "<",
            "<b>",
            "<a href='",
            "<table><tr><td>",
            "<!--",
            "&amp;",
            "<pre>",
            "\0T0\0",
            "<h1",
            "</",
        ] {
            to_markdown(&piece.repeat(MAX_HTML / piece.len()));
        }
        assert!(start.elapsed().as_secs() < 20, "{:?}", start.elapsed());
        // El tope cuenta caracteres. Lo que lo pasa queda como vino.
        assert_eq!(to_markdown(&"<br>ñ".repeat(20_000)).len(), 59_999);
        assert_eq!(to_markdown(&"<br>ñ".repeat(MAX_HTML)).len(), 6 * MAX_HTML);
    }
}
