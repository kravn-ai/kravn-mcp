//! Una planilla como CSV, un bloque por hoja, con cada valor como se ve en pantalla. El TS usa SheetJS.

use super::extract::{decode, MAX_CHARS};
use super::html;
use super::xml::{parse, Node, Shape};
use anyhow::{anyhow, bail, Result};
use calamine::{Data, DataRef, Ods, Range, Reader, Xls, XlsError, Xlsb, Xlsx};
use ssf_rs::Value;
use std::collections::{BTreeMap, HashMap};
use std::fmt::Display;
use std::io::{Cursor, Read, Seek};
use time::macros::{datetime, format_description};
use time::PrimitiveDateTime;

/// Una celda: su lugar y su texto.
type Cells = BTreeMap<(u32, u32), String>;

/// El formato de los números que no tienen uno.
const GENERAL: &str = "General";
/// El de una fecha cuando el archivo no dice cuál: el que muestra Excel.
const DATE: &str = "m/d/yy";

pub fn to_text(file: &[u8]) -> Result<String> {
    let mut out = Sheets::default();
    match file {
        [b'P', b'K', 3, 4, ..] => packed(file, &mut out)?,
        [0xd0, 0xcf, 0x11, 0xe0, ..] => old(file, &mut out)?,
        _ => {
            let text = decode(file);
            if text.contains('\0') {
                bail!("the file is not a spreadsheet");
            }
            // Muchos sistemas guardan una página o un XML y le ponen `.xls`.
            if !text.trim_start().starts_with('<') {
                csv(&text, &mut out);
            } else if text.contains("urn:schemas-microsoft-com:office:spreadsheet") {
                xml(&text, &mut out)?;
            } else {
                out.title("Sheet1");
                out.text.push_str(&html::to_markdown(&text));
            }
        }
    }
    Ok(out.text)
}

#[derive(Default)]
struct Sheets {
    text: String,
}

impl Sheets {
    fn title(&mut self, name: &str) {
        if !self.text.is_empty() {
            self.text.push_str("\n\n");
        }
        self.text.push_str(&format!("# Sheet: {name}\n"));
    }

    /// Lo que pasa del tope no se escribe: después se corta ahí.
    fn full(&self) -> bool {
        self.text.len() > 4 * MAX_CHARS
    }

    fn add(&mut self, name: &str, cells: Cells) {
        self.title(name);
        let columns = || cells.keys().map(|(_, column)| *column);
        let (Some(((top, _), _)), Some(((bottom, _), _)), Some(left), Some(right)) = (
            cells.first_key_value(),
            cells.last_key_value(),
            columns().min(),
            columns().max(),
        ) else {
            return;
        };
        for row in *top..=*bottom {
            if row > *top {
                self.text.push('\n');
            }
            for column in left..=right {
                if column > left {
                    self.text.push(',');
                }
                if let Some(text) = cells.get(&(row, column)) {
                    self.cell(text);
                }
                // Dos celdas muy separadas llenarían la memoria de comas.
                if column % 1024 == 0 && self.full() {
                    return;
                }
            }
            if row % 1024 == 0 && self.full() {
                return;
            }
        }
    }

    fn cell(&mut self, text: &str) {
        if text.contains([',', '"', '\n', '\r']) {
            self.text.push('"');
            self.text.push_str(&text.replace('"', "\"\""));
            self.text.push('"');
        } else {
            self.text.push_str(text);
        }
    }
}

/// Junta las celdas de una hoja hasta que alcancen para llenar el tope.
#[derive(Default)]
struct Collected {
    cells: Cells,
    size: usize,
}

impl Collected {
    fn add(&mut self, row: u32, column: u32, text: String) -> bool {
        if !text.is_empty() {
            self.size += text.len().min(4 * MAX_CHARS) + 1;
            self.cells.insert((row, column), text);
        }
        self.size <= 4 * MAX_CHARS
    }
}

fn unreadable(error: impl Display) -> anyhow::Error {
    anyhow!("the spreadsheet could not be read: {error}")
}

fn packed(file: &[u8], out: &mut Sheets) -> Result<()> {
    let zip = zip::ZipArchive::new(Cursor::new(file)).map_err(unreadable)?;
    let has = |name: &str| zip.index_for_name(name).is_some();
    if has("xl/workbook.bin") {
        let mut book = Xlsb::new(Cursor::new(file)).map_err(unreadable)?;
        return simple(&mut book, out);
    }
    if has("content.xml") {
        let mut book = Ods::new(Cursor::new(file)).map_err(unreadable)?;
        return simple(&mut book, out);
    }
    let mut book = Xlsx::new(Cursor::new(file)).map_err(unreadable)?;
    let from_1904 = book.has_1904_epoch();
    for name in book.sheet_names() {
        let mut found = Collected::default();
        // Una hoja que es un gráfico no tiene celdas.
        if let Ok(mut reader) = book.worksheet_cells_reader(&name) {
            while let Some((cell, style)) = reader.next_cell_with_style_id().map_err(unreadable)? {
                let format = reader
                    .styles()
                    .get(style)
                    .and_then(|s| s.number_format.as_ref());
                let show = |n: f64| match format.map(|f| (f.format_id, &f.format_code)) {
                    // Los de fábrica cambian con el idioma: van los de Excel en inglés, como en el TS.
                    Some((Some(id @ ..50), _)) => built_in(id as u16, n, from_1904),
                    Some((_, code)) => number(n, code, from_1904),
                    None => number(n, GENERAL, from_1904),
                };
                let text = match cell.get_value() {
                    DataRef::Int(n) => show(*n as f64),
                    DataRef::Float(n) => show(*n),
                    DataRef::DateTime(at) => show(at.as_f64()),
                    DataRef::SharedString(text) => (*text).to_owned(),
                    other => plain(&other.clone().into()),
                };
                let (row, column) = cell.get_position();
                if !found.add(row, column, text) {
                    break;
                }
            }
        }
        out.add(&name, found.cells);
        if out.full() {
            break;
        }
    }
    Ok(())
}

/// Un número con un formato de Excel.
fn number(n: f64, format: &str, from_1904: bool) -> String {
    let value = Value::Num(n);
    let shown = ssf_rs::format(format, &value, from_1904);
    shown
        .or_else(|_| ssf_rs::format(GENERAL, &value, false))
        .unwrap_or_else(|_| n.to_string())
}

/// Lo mismo, con uno de los formatos de fábrica.
fn built_in(id: u16, n: f64, from_1904: bool) -> String {
    let shown = ssf_rs::format_id(id, &Value::Num(n), from_1904);
    shown.unwrap_or_else(|_| number(n, GENERAL, false))
}

fn plain(value: &Data) -> String {
    match value {
        Data::Empty => String::new(),
        Data::Bool(true) => "TRUE".into(),
        Data::Bool(false) => "FALSE".into(),
        Data::Int(n) => number(*n as f64, GENERAL, false),
        Data::Float(n) => number(*n, GENERAL, false),
        Data::DateTime(at) if at.is_duration() => number(at.as_f64(), "[h]:mm:ss", false),
        Data::DateTime(at) => number(at.as_f64(), DATE, false),
        other => other.to_string(),
    }
}

/// Los `.xlsb` y `.ods`: con los valores, sin sus formatos.
fn simple<R, F>(book: &mut R, out: &mut Sheets) -> Result<()>
where
    F: Read + Seek,
    R: Reader<F, Error: Display>,
{
    for name in book.sheet_names() {
        let mut found = Collected::default();
        // Una hoja que es un gráfico no tiene celdas.
        if let Ok(range) = book.worksheet_range(&name) {
            for (row, column, value) in used(&range) {
                if !found.add(row, column, plain(value)) {
                    break;
                }
            }
        }
        out.add(&name, found.cells);
        if out.full() {
            break;
        }
    }
    Ok(())
}

/// Las celdas con algo, con su lugar en la hoja.
fn used(range: &Range<Data>) -> impl Iterator<Item = (u32, u32, &Data)> {
    let (top, left) = range.start().unwrap_or_default();
    let cells = range.used_cells();
    cells.map(move |(row, column, value)| (top + row as u32, left + column as u32, value))
}

/// Un `.xls` de los de antes de 2007.
fn old(file: &[u8], out: &mut Sheets) -> Result<()> {
    let mut parts = cfb::CompoundFile::open(Cursor::new(file)).map_err(unreadable)?;
    if parts.is_stream("EncryptedPackage") {
        bail!("File is password-protected");
    }
    let names = ["Workbook", "Book"];
    let Some(name) = names.into_iter().find(|name| parts.is_stream(name)) else {
        bail!("the file is not a spreadsheet");
    };
    let mut stream = Vec::new();
    let mut part = parts.open_stream(name).map_err(unreadable)?;
    part.read_to_end(&mut stream).map_err(unreadable)?;
    let mut book = Xls::new(Cursor::new(file)).map_err(|error| match error {
        XlsError::Password => anyhow!("File is password-protected"),
        error => unreadable(error),
    })?;
    let from_1904 = book.has_1904_epoch();
    let styles = Styles::read(&stream);
    for (index, name) in book.sheet_names().into_iter().enumerate() {
        let formats = styles.of_sheet(&stream, index);
        let range = book.worksheet_range(&name).map_err(unreadable)?;
        let mut found = Collected::default();
        for (row, column, value) in used(&range) {
            let n = match value {
                Data::Int(n) => Some(*n as f64),
                Data::Float(n) => Some(*n),
                Data::DateTime(at) => Some(at.as_f64()),
                _ => None,
            };
            let text = match n.zip(formats.get(&(row, column))) {
                Some((n, id)) => match styles.codes.get(id) {
                    Some(code) => number(n, code, from_1904),
                    None => built_in(*id, n, from_1904),
                },
                None => plain(value),
            };
            if !found.add(row, column, text) {
                break;
            }
        }
        out.add(&name, found.cells);
        if out.full() {
            break;
        }
    }
    Ok(())
}

/// Los formatos de un `.xls`, que calamine no da: con solo el número, 26% sería 0.256.
#[derive(Default)]
struct Styles {
    /// El texto de cada formato propio.
    codes: HashMap<u16, String>,
    /// El formato de cada estilo de celda.
    cells: Vec<u16>,
    /// Dónde empieza cada hoja.
    sheets: Vec<usize>,
}

impl Styles {
    fn read(stream: &[u8]) -> Self {
        let mut out = Self::default();
        let mut wide = true;
        for (kind, data) in records(stream) {
            match kind {
                BOF => wide = u16_at(data, 0) == Some(0x0600),
                XF => out.cells.push(u16_at(data, 2).unwrap_or_default()),
                BOUND_SHEET => {
                    let at = data.first_chunk().map(|b| u32::from_le_bytes(*b));
                    out.sheets.push(at.unwrap_or(u32::MAX) as usize);
                }
                FORMAT => {
                    if let (Some(id), Some(code)) = (u16_at(data, 0), format_code(data, wide)) {
                        out.codes.insert(id, code);
                    }
                }
                EOF => break,
                _ => {}
            }
        }
        out
    }

    /// El formato de cada celda con un número.
    fn of_sheet(&self, stream: &[u8], index: usize) -> HashMap<(u32, u32), u16> {
        let mut out = HashMap::new();
        let from = self.sheets.get(index).and_then(|at| stream.get(*at..));
        // Los gráficos van adentro de la hoja, con su propio principio y fin.
        let mut depth = 0;
        for (kind, data) in records(from.unwrap_or_default()) {
            match kind {
                BOF => depth += 1,
                EOF if depth <= 1 => break,
                EOF => depth -= 1,
                NUMBER | RK | FORMULA | MUL_RK if depth == 1 => {
                    let (Some(row), Some(column)) = (u16_at(data, 0), u16_at(data, 2)) else {
                        continue;
                    };
                    // MULRK trae varias celdas seguidas, cada una con su estilo y su número.
                    let several = if kind == MUL_RK {
                        data.len().saturating_sub(6) / 6
                    } else {
                        1
                    };
                    for i in 0..several {
                        let style = u16_at(data, 4 + 6 * i).map(usize::from);
                        if let Some(id) = style.and_then(|style| self.cells.get(style)) {
                            out.insert((row.into(), u32::from(column) + i as u32), *id);
                        }
                    }
                }
                _ => {}
            }
        }
        out
    }
}

const FORMULA: u16 = 0x0006;
const EOF: u16 = 0x000a;
const BOUND_SHEET: u16 = 0x0085;
const MUL_RK: u16 = 0x00bd;
const XF: u16 = 0x00e0;
const NUMBER: u16 = 0x0203;
const RK: u16 = 0x027e;
const FORMAT: u16 = 0x041e;
const BOF: u16 = 0x0809;

fn u16_at(data: &[u8], at: usize) -> Option<u16> {
    let bytes = data.get(at..)?.first_chunk()?;
    Some(u16::from_le_bytes(*bytes))
}

/// Cada registro: qué es, cuánto mide y sus datos.
fn records(mut rest: &[u8]) -> impl Iterator<Item = (u16, &[u8])> {
    std::iter::from_fn(move || {
        let (kind, size) = (u16_at(rest, 0)?, u16_at(rest, 2)?);
        let data = rest.get(4..4 + usize::from(size))?;
        rest = &rest[4 + data.len()..];
        Some((kind, data))
    })
}

fn format_code(data: &[u8], wide: bool) -> Option<String> {
    // Antes de Excel 97 el largo era de un byte y no había UTF-16.
    if !wide {
        return Some(decode(data.get(3..)?));
    }
    let text = data.get(5..)?;
    if data[4] & 1 == 0 {
        return Some(text.iter().map(|b| char::from(*b)).collect());
    }
    let units = text
        .as_chunks()
        .0
        .iter()
        .map(|pair| u16::from_le_bytes(*pair));
    Some(
        char::decode_utf16(units)
            .map(|c| c.unwrap_or('\u{fffd}'))
            .collect(),
    )
}

/// Una tabla de texto. Se copia tal cual: "001" no es 1 ni "1/2" una fecha.
fn csv(text: &str, out: &mut Sheets) {
    out.title("Sheet1");
    let (separator, text) = match text.strip_prefix("sep=").and_then(|t| {
        let mut chars = t.chars();
        let separator = chars.next().filter(|c| c.is_ascii())?;
        let rest = chars.as_str();
        let rest = rest
            .strip_prefix("\r\n")
            .or_else(|| rest.strip_prefix(['\n', '\r']))?;
        Some((separator, rest))
    }) {
        Some(found) => found,
        None => (separator_of(text), text),
    };
    let mut rows: Vec<Vec<String>> = Vec::new();
    let mut row = Vec::new();
    let mut from = 0;
    let mut size = 0;
    let mut quoted = false;
    let mut chars = text.char_indices().peekable();
    while let Some((at, c)) = chars.next() {
        match c {
            '"' => quoted = !quoted,
            _ if quoted => {}
            _ if c == separator => {
                row.push(field(&text[from..at]));
                from = at + 1;
            }
            '\n' | '\r' => {
                row.push(field(&text[from..at]));
                from = at + 1;
                if c == '\r' && chars.next_if(|(_, next)| *next == '\n').is_some() {
                    from += 1;
                }
                rows.push(std::mem::take(&mut row));
                size = from;
            }
            _ => {}
        }
        if size > 4 * MAX_CHARS {
            break;
        }
    }
    if size <= 4 * MAX_CHARS && (from < text.len() || !row.is_empty()) {
        row.push(field(&text[from..]));
        rows.push(row);
    }
    let width = rows.iter().map(Vec::len).max().unwrap_or(0);
    for (i, row) in rows.iter().enumerate() {
        if i > 0 {
            out.text.push('\n');
        }
        for column in 0..width {
            if column > 0 {
                out.text.push(',');
            }
            if let Some(text) = row.get(column) {
                out.cell(text);
            }
        }
        if out.full() {
            return;
        }
    }
}

fn field(raw: &str) -> String {
    let inside = raw.strip_prefix('"').and_then(|t| t.strip_suffix('"'));
    match inside {
        Some(inside) => inside.replace("\"\"", "\""),
        None => raw.to_owned(),
    }
}

/// El que más aparece al principio, fuera de las comillas.
fn separator_of(text: &str) -> char {
    let mut counts = [('|', 0), (';', 0), ('\t', 0), (',', 0)];
    let mut quoted = false;
    for c in text.chars().take(1024) {
        if c == '"' {
            quoted = !quoted;
        } else if let Some(found) = counts.iter_mut().find(|(s, _)| *s == c && !quoted) {
            found.1 += 1;
        }
    }
    // Si empatan, `max_by_key` se queda con el último.
    let most = counts.into_iter().max_by_key(|(_, count)| *count);
    most.map_or(',', |(separator, _)| separator)
}

const XML: Shape = Shape {
    elements: &[
        "ss:Workbook",
        "ss:Styles",
        "ss:Style",
        "ss:NumberFormat",
        "ss:Worksheet",
        "ss:Table",
        "ss:Row",
        "ss:Cell",
        "ss:Data",
    ],
    text: &["ss:Data"],
};

/// El `.xls` en XML de Excel 2003, que todavía escriben algunos sistemas.
fn xml(text: &str, out: &mut Sheets) -> Result<()> {
    let book = parse(text, &XML)?;
    let mut formats = HashMap::new();
    for style in book.all("ss:Styles").flat_map(|s| s.all("ss:Style")) {
        let format = style
            .first("ss:NumberFormat")
            .and_then(|f| f.get("ss:Format"));
        if let (Some(id), Some(format)) = (style.get("ss:ID"), format) {
            formats.insert(id, named_format(format));
        }
    }
    for sheet in book.all("ss:Worksheet") {
        let mut found = Collected::default();
        let mut row = 0;
        'sheet: for line in sheet.all("ss:Table").flat_map(|t| t.all("ss:Row")) {
            row = position(line, row);
            let mut column = 0;
            for cell in line.all("ss:Cell") {
                column = position(cell, column);
                let format = cell.get("ss:StyleID").or(line.get("ss:StyleID"));
                let format = format.and_then(|id| formats.get(id)).copied();
                if let Some(data) = cell.first("ss:Data") {
                    if !found.add(row, column, xml_value(data, format)) {
                        break 'sheet;
                    }
                }
                let more = cell
                    .get("ss:MergeAcross")
                    .and_then(|n| n.parse::<u16>().ok());
                column += 1 + u32::from(more.unwrap_or(0));
            }
            row += 1;
        }
        out.add(sheet.get("ss:Name").unwrap_or("Sheet1"), found.cells);
        if out.full() {
            break;
        }
    }
    Ok(())
}

/// Cuentan desde 1, y solo lo dicen cuando se saltearon algo.
fn position(node: &Node, next: u32) -> u32 {
    let index = node.get("ss:Index").and_then(|n| n.parse::<u32>().ok());
    index.map_or(next, |n| n.clamp(1, 1 << 20) - 1)
}

fn xml_value(data: &Node, format: Option<&str>) -> String {
    let text = data.text.trim();
    let value = match data.get("ss:Type") {
        Some("Number") => text.parse::<f64>().ok(),
        Some("DateTime") => serial(text),
        Some("Boolean") if text == "1" => return "TRUE".into(),
        Some("Boolean") => return "FALSE".into(),
        _ => return data.text.clone(),
    };
    match value {
        Some(n) => number(n, format.unwrap_or(GENERAL), false),
        None => data.text.clone(),
    }
}

/// Una fecha como la guarda Excel: días desde el 30/12/1899.
fn serial(text: &str) -> Option<f64> {
    let format = format_description!(
        "[year]-[month]-[day]T[hour]:[minute]:[second][optional [.[subsecond]]]"
    );
    let at = PrimitiveDateTime::parse(text, format).ok()?;
    Some((at - datetime!(1899-12-30 00:00)).as_seconds_f64() / 86_400.0)
}

fn named_format(name: &str) -> &str {
    match name {
        "General Number" => GENERAL,
        "General Date" => "m/d/yy h:mm",
        "Long Date" => "dddd, mmmm dd, yyyy",
        "Medium Date" => "d-mmm-yy",
        "Short Date" => DATE,
        "Long Time" => "h:mm:ss AM/PM",
        "Medium Time" => "h:mm AM/PM",
        "Short Time" => "h:mm",
        "Currency" => "\"$\"#,##0.00_);[Red]\\(\"$\"#,##0.00\\)",
        "Fixed" => "0.00",
        "Standard" => "#,##0.00",
        "Percent" => "0.00%",
        "Scientific" => "0.00E+00",
        "Yes/No" | "On/Off" => "\"Yes\";\"Yes\";\"No\";@",
        "True/False" => "\"True\";\"True\";\"False\";@",
        code => code,
    }
}
