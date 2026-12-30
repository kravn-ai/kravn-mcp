//! Un documento de Word como Markdown. Arma el mismo HTML que `mammoth`, que es lo que usa el TS, y lo reduce con
//! `html.rs`. Ahí se pierden los colores y las fuentes, y quedan títulos, listas, tablas y enlaces.

use super::html;
use super::xml::{parse, part, Node, Package, Shape};
use anyhow::{anyhow, Context, Result};
use regex::Regex;
use std::collections::HashMap;
use std::io::Cursor;
use std::sync::LazyLock;
use zip::ZipArchive;

const DOCUMENT: Shape = Shape {
    elements: &[
        "w:document",
        "w:body",
        "w:p",
        "w:pPr",
        "w:pStyle",
        "w:numPr",
        "w:ilvl",
        "w:numId",
        "w:r",
        "w:rPr",
        "w:rStyle",
        "w:b",
        "w:i",
        "w:del",
        "w:t",
        "w:tab",
        "w:br",
        "w:noBreakHyphen",
        "w:softHyphen",
        "w:fldChar",
        "w:instrText",
        "w:hyperlink",
        "w:tbl",
        "w:tr",
        "w:trPr",
        "w:tc",
        "w:tcPr",
        "w:gridSpan",
        "w:vMerge",
        "w:footnoteReference",
        "w:endnoteReference",
        "w:bookmarkStart",
        "w:sdt",
        "w:sdtContent",
        "w:ins",
        "w:object",
        "w:smartTag",
        "w:drawing",
        "w:pict",
        "w:txbxContent",
        "w:footnotes",
        "w:footnote",
        "w:endnotes",
        "w:endnote",
        "wp:inline",
        "wp:anchor",
        "wp:docPr",
        "a:hlinkClick",
        "a:graphic",
        "a:graphicData",
        "a:blip",
        "pic:pic",
        "pic:blipFill",
        "v:roundrect",
        "v:shape",
        "v:textbox",
        "v:imagedata",
        "v:group",
        "v:rect",
        "mc:AlternateContent",
        "mc:Fallback",
    ],
    text: &["w:t", "w:instrText"],
};

const STYLES: Shape = Shape {
    elements: &[
        "w:styles", "w:style", "w:name", "w:pPr", "w:numPr", "w:numId",
    ],
    text: &[],
};

const NUMBERING: Shape = Shape {
    elements: &[
        "w:numbering",
        "w:abstractNum",
        "w:lvl",
        "w:numFmt",
        "w:pStyle",
        "w:numStyleLink",
        "w:num",
        "w:abstractNumId",
    ],
    text: &[],
};

const RELATIONSHIPS: Shape = Shape {
    elements: &["Relationships", "Relationship"],
    text: &[],
};

pub fn to_text(file: &[u8]) -> Result<String> {
    let zip = ZipArchive::new(Cursor::new(file));
    let mut zip = zip.map_err(|_| anyhow!("the file is not a Word document"))?;
    let main = relationships(&mut zip, "_rels/.rels")?.path("officeDocument", "");
    let main = main.unwrap_or_else(|| "word/document.xml".into());
    let (folder, name) = main.rsplit_once('/').unwrap_or(("", &main));
    let links = relationships(&mut zip, &format!("{folder}/_rels/{name}.rels"))?;
    let mut read = |kind: &str, shape: &Shape| -> Result<Option<Node>> {
        let path = links.path(kind, folder);
        let path = path.unwrap_or_else(|| format!("word/{kind}.xml"));
        let xml = part(&mut zip, &path)?;
        xml.map(|xml| parse(&xml, shape)).transpose()
    };
    let styles = Styles::read(read("styles", &STYLES)?, read("numbering", &NUMBERING)?);
    let notes = [("footnotes", "footnote"), ("endnotes", "endnote")];
    let notes = notes.map(|(part, kind)| anyhow::Ok((part, kind, read(part, &DOCUMENT)?)));
    let mut found = HashMap::new();
    for note in notes {
        let (part_name, kind, root) = note?;
        let links = links.path(part_name, folder);
        let links = links.unwrap_or_else(|| format!("word/{part_name}.xml"));
        let (folder, name) = links.rsplit_once('/').unwrap_or(("", &links));
        let links = relationships(&mut zip, &format!("{folder}/_rels/{name}.rels"))?;
        let mut reader = Reader::new(&styles, &links);
        for note in root.iter().flat_map(|r| &r.children) {
            // Las que tienen tipo son la raya que separa las notas del texto.
            if note.get("w:type").is_none_or(|t| t == "normal") {
                let id = (kind, note.get("w:id").unwrap_or_default().to_owned());
                found.insert(id, reader.all(&note.children));
            }
        }
    }
    let xml = part(&mut zip, &main)?;
    let xml = xml.context("the file is not a Word document")?;
    let root = parse(&xml, &DOCUMENT)?;
    drop(xml);
    let body = root.first("w:body").unwrap_or(&root);
    let body = Reader::new(&styles, &links).all(&body.children);
    let html = write(simplify(&body), &found);
    if html::too_large(&html) {
        return Ok(raw(&body));
    }
    Ok(html::to_markdown(&html))
}

/// A qué apunta cada referencia de una parte: su tipo y su destino.
struct Links(HashMap<String, (String, String)>);

fn relationships(zip: &mut Package, path: &str) -> Result<Links> {
    let root = part(zip, path.trim_start_matches('/'))?;
    let root = root.map(|xml| parse(&xml, &RELATIONSHIPS)).transpose()?;
    let all = root.iter().flat_map(|r| &r.children).filter_map(|r| {
        let kind = r.get("Type")?.rsplit('/').next()?;
        let target = (kind.to_owned(), r.get("Target")?.to_owned());
        Some((r.get("Id")?.to_owned(), target))
    });
    Ok(Links(all.collect()))
}

impl Links {
    /// Dónde está la parte de un tipo, desde la raíz del archivo.
    fn path(&self, kind: &str, folder: &str) -> Option<String> {
        let (_, target) = self.0.values().find(|(k, _)| k == kind)?;
        Some(match target.strip_prefix('/') {
            Some(target) => target.to_owned(),
            None if folder.is_empty() => target.to_owned(),
            None => format!("{folder}/{target}"),
        })
    }

    fn target(&self, id: &str) -> Option<&str> {
        self.0.get(id).map(|(_, target)| target.as_str())
    }
}

#[derive(Clone, Copy)]
struct Level {
    depth: usize,
    ordered: bool,
}

#[derive(Default)]
struct Styles {
    /// El nombre de cada estilo de párrafo y de letra.
    paragraphs: HashMap<String, String>,
    runs: HashMap<String, String>,
    /// La numeración de cada estilo de lista.
    lists: HashMap<String, String>,
    /// Los niveles de cada numeración, o el estilo de lista que los tiene.
    abstracts: HashMap<String, (HashMap<String, Level>, Option<String>)>,
    numbers: HashMap<String, String>,
    by_style: HashMap<String, Level>,
}

impl Styles {
    fn read(styles: Option<Node>, numbering: Option<Node>) -> Self {
        let mut out = Self::default();
        for style in styles.iter().flat_map(|s| &s.children) {
            let id = style.get("w:styleId").unwrap_or_default().to_owned();
            let name = style.value("w:name").unwrap_or_default().to_owned();
            // Si un estilo está dos veces, vale el primero.
            match style.get("w:type") {
                Some("paragraph") => drop(out.paragraphs.entry(id).or_insert(name)),
                Some("character") => drop(out.runs.entry(id).or_insert(name)),
                Some("numbering") => {
                    let number = style.first("w:pPr").and_then(|p| p.first("w:numPr"));
                    if let Some(number) = number.and_then(|n| n.value("w:numId")) {
                        out.lists.entry(id).or_insert(number.to_owned());
                    }
                }
                _ => {}
            }
        }
        for node in numbering.iter().flat_map(|n| &n.children) {
            if node.name == "w:num" {
                let id = node.get("w:numId").unwrap_or_default();
                let target = node.value("w:abstractNumId").unwrap_or_default();
                out.numbers.insert(id.to_owned(), target.to_owned());
                continue;
            }
            let mut levels = HashMap::new();
            for level in node.all("w:lvl") {
                let index = level.get("w:ilvl").unwrap_or("0");
                let read = Level {
                    depth: index.parse().unwrap_or(usize::MAX),
                    ordered: level.value("w:numFmt") != Some("bullet"),
                };
                levels.insert(index.to_owned(), read);
                if let Some(style) = level.value("w:pStyle") {
                    out.by_style.insert(style.to_owned(), read);
                }
            }
            let id = node.get("w:abstractNumId").unwrap_or_default().to_owned();
            let link = node.value("w:numStyleLink").map(str::to_owned);
            out.abstracts.insert(id, (levels, link));
        }
        out
    }

    fn level(&self, properties: Option<&Node>) -> Option<Level> {
        let number = properties.and_then(|p| p.first("w:numPr"));
        let level = number.and_then(|n| n.value("w:ilvl"));
        let id = number.and_then(|n| n.value("w:numId"));
        if let (Some(level), Some(id)) = (level, id) {
            return self.find(id, level);
        }
        let style = properties.and_then(|p| p.value("w:pStyle"));
        let by_style = style.and_then(|s| self.by_style.get(s)).copied();
        by_style.or_else(|| self.find(id?, "0"))
    }

    fn find(&self, id: &str, level: &str) -> Option<Level> {
        let mut id = id;
        // Una lista puede remitir a otra. Más de unas pocas veces es un círculo.
        for _ in 0..8 {
            let (levels, link) = self.abstracts.get(self.numbers.get(id)?)?;
            match link {
                None => return levels.get(level).copied(),
                Some(style) => id = self.lists.get(style)?,
            }
        }
        None
    }
}

#[derive(Debug, Clone, PartialEq)]
enum Html {
    Text(String),
    Element(Element),
    /// Una referencia a una nota. El número se sabe al escribir.
    Note(&'static str, String),
    Image(String),
    Break,
    /// No escribe nada, pero hace que lo que lo contiene no esté vacío.
    Mark,
}

#[derive(Debug, Clone, Default, PartialEq)]
struct Element {
    tag: &'static str,
    /// Una lista de cualquier tipo puede seguir a la anterior.
    any_list: bool,
    /// Empieza siempre uno nuevo. Si no, sigue al anterior igual.
    fresh: bool,
    href: Option<String>,
    paragraph: bool,
    children: Vec<Html>,
}

fn element(tag: &'static str, fresh: bool, children: Vec<Html>) -> Html {
    Html::Element(Element {
        tag,
        fresh,
        children,
        ..Element::default()
    })
}

fn link(href: String, children: Vec<Html>) -> Vec<Html> {
    vec![Html::Element(Element {
        tag: "a",
        href: Some(href),
        children,
        ..Element::default()
    })]
}

/// Un campo de Word: `HYPERLINK "https://…"` y otros, que empiezan y terminan en letras distintas.
enum Field {
    Open,
    Link(String),
    Other,
}

struct Reader<'a> {
    styles: &'a Styles,
    links: &'a Links,
    fields: Vec<Field>,
    instruction: String,
    /// Lo de un párrafo borrado con el control de cambios, que se junta con el siguiente.
    joined: Vec<&'a Node>,
    /// Los cuadros de texto van después del párrafo que los tiene.
    after: Vec<Html>,
}

impl<'a> Reader<'a> {
    fn new(styles: &'a Styles, links: &'a Links) -> Self {
        Self {
            styles,
            links,
            fields: Vec::new(),
            instruction: String::new(),
            joined: Vec::new(),
            after: Vec::new(),
        }
    }
}

fn on(node: Option<&Node>) -> bool {
    node.is_some_and(|n| !matches!(n.get("w:val"), Some("false" | "0")))
}

impl<'a> Reader<'a> {
    fn all<'n>(&mut self, nodes: &'n [Node]) -> Vec<Html>
    where
        'n: 'a,
    {
        nodes.iter().flat_map(|n| self.one(n)).collect()
    }

    fn one(&mut self, node: &'a Node) -> Vec<Html> {
        match node.name {
            "w:p" => self.paragraph(node),
            "w:r" => self.run(node),
            "w:t" => vec![Html::Text(node.text.clone())],
            "w:tab" => vec![Html::Text("\t".into())],
            "w:noBreakHyphen" => vec![Html::Text("\u{2011}".into())],
            "w:softHyphen" => vec![Html::Text("\u{ad}".into())],
            "w:br" => match node.get("w:type") {
                None | Some("textWrapping") => vec![Html::Break],
                _ => Vec::new(),
            },
            "w:fldChar" => {
                self.field(node.get("w:fldCharType"));
                Vec::new()
            }
            "w:instrText" => {
                self.instruction.push_str(&node.text);
                Vec::new()
            }
            "w:hyperlink" => {
                let children = self.all(&node.children);
                let anchor = node.get("w:anchor");
                let target = node.get("r:id").and_then(|id| self.links.target(id));
                match (target, anchor) {
                    (Some(target), Some(anchor)) => {
                        let target = target.split('#').next().unwrap_or_default();
                        link(format!("{target}#{anchor}"), children)
                    }
                    (Some(target), None) => link(target.to_owned(), children),
                    (None, Some(anchor)) => link(format!("#{anchor}"), children),
                    (None, None) => children,
                }
            }
            "w:tbl" => {
                let rows = self.rows(node);
                vec![element("table", true, rows)]
            }
            "w:footnoteReference" | "w:endnoteReference" => {
                let kind = if node.name == "w:footnoteReference" {
                    "footnote"
                } else {
                    "endnote"
                };
                let id = node.get("w:id").unwrap_or_default();
                vec![Html::Note(kind, id.to_owned())]
            }
            "w:bookmarkStart" if node.get("w:name") == Some("_GoBack") => Vec::new(),
            "w:bookmarkStart" => vec![Html::Mark],
            "w:sdt" => match node.first("w:sdtContent") {
                Some(content) => self.all(&content.children),
                None => Vec::new(),
            },
            "w:pict" => {
                let found = self.all(&node.children);
                self.after.extend(found);
                Vec::new()
            }
            "w:ins" | "w:object" | "w:smartTag" | "w:drawing" | "w:txbxContent" | "v:roundrect"
            | "v:shape" | "v:textbox" | "v:group" | "v:rect" => self.all(&node.children),
            "wp:inline" | "wp:anchor" => self.picture(node),
            "v:imagedata" if node.get("r:id").is_some() => {
                vec![Html::Image(node.get("o:title").unwrap_or_default().into())]
            }
            _ => Vec::new(),
        }
    }

    fn paragraph(&mut self, node: &'a Node) -> Vec<Html> {
        let properties = node.first("w:pPr");
        let marks = properties.and_then(|p| p.first("w:rPr"));
        if marks.is_some_and(|m| m.first("w:del").is_some()) {
            self.joined.extend(&node.children);
            return Vec::new();
        }
        let before = std::mem::take(&mut self.after);
        let joined = std::mem::take(&mut self.joined);
        let mut children: Vec<_> = joined.into_iter().flat_map(|n| self.one(n)).collect();
        children.extend(self.all(&node.children));
        let after = std::mem::replace(&mut self.after, before);
        let mut out = vec![self.placed(properties, children)];
        out.extend(after);
        out
    }

    /// El párrafo como lo que es: un título, un punto de una lista o un párrafo común.
    fn placed(&self, properties: Option<&Node>, children: Vec<Html>) -> Html {
        let id = properties.and_then(|p| p.value("w:pStyle"));
        let name = id.and_then(|id| self.styles.paragraphs.get(id));
        let name = name.map(|n| n.to_lowercase()).unwrap_or_default();
        let paragraph = |tag, children| {
            Html::Element(Element {
                tag,
                fresh: true,
                paragraph: true,
                children,
                ..Element::default()
            })
        };
        const TITLES: [&str; 6] = ["h1", "h2", "h3", "h4", "h5", "h6"];
        let number = |text: &str| Some(text.parse::<usize>().ok()?.wrapping_sub(1));
        let title = |i: Option<usize>| TITLES.get(i?).copied();
        let by_id = id.and_then(|id| title(number(id.strip_prefix("Heading")?)));
        let by_name = || title(number(name.strip_prefix("heading ")?));
        if let Some(tag) = by_id.or_else(by_name) {
            return paragraph(tag, children);
        }
        if id == Some("Heading") || name == "heading" {
            return paragraph("h1", children);
        }
        let of_a_note = [
            "footnote text",
            "endnote text",
            "annotation text",
            "footnote",
            "endnote",
        ];
        let level = self.styles.level(properties);
        let level = level.filter(|l| l.depth < 5 && !of_a_note.contains(&&*name));
        let Some(level) = level else {
            return paragraph("p", children);
        };
        let kind = if level.ordered { "ol" } else { "ul" };
        let mut out = element(kind, false, vec![paragraph("li", children)]);
        for _ in 0..level.depth {
            out = Html::Element(Element {
                tag: "ul",
                any_list: true,
                children: vec![element("li", false, vec![out])],
                ..Element::default()
            });
        }
        out
    }

    fn run(&mut self, node: &'a Node) -> Vec<Html> {
        let mut out = self.all(&node.children);
        let open = self.fields.iter().rev().find_map(|f| match f {
            Field::Link(href) => Some(href.clone()),
            _ => None,
        });
        if let Some(href) = open {
            out = link(href, out);
        }
        let Some(properties) = node.first("w:rPr") else {
            return out;
        };
        let style = properties.value("w:rStyle");
        let style = style.and_then(|id| self.styles.runs.get(id));
        let strong = style.is_some_and(|name| name.eq_ignore_ascii_case("strong"));
        for (tag, wanted) in [
            ("em", on(properties.first("w:i"))),
            ("strong", on(properties.first("w:b"))),
            ("strong", strong),
        ] {
            if wanted {
                out = vec![element(tag, false, out)];
            }
        }
        out
    }

    fn field(&mut self, step: Option<&str>) {
        static LINK: LazyLock<Regex> = LazyLock::new(|| {
            let pattern = r#"^\s*HYPERLINK\s+(\\l\s+)?(?:"(.*)"|([^\\]\S*))"#;
            Regex::new(pattern).expect("patrón propio")
        });
        match step {
            Some("begin") => {
                self.fields.push(Field::Open);
                self.instruction.clear();
            }
            Some("separate") if self.fields.pop().is_some() => {
                let found = LINK.captures(&self.instruction).map(|m| {
                    let to = m.get(2).or(m.get(3)).map_or("", |m| m.as_str());
                    let local = if m.get(1).is_some() { "#" } else { "" };
                    Field::Link(format!("{local}{to}"))
                });
                self.fields.push(found.unwrap_or(Field::Other));
            }
            Some("end") => drop(self.fields.pop()),
            _ => {}
        }
    }

    fn rows(&mut self, table: &'a Node) -> Vec<Html> {
        let mut out = vec![Html::Mark];
        let mut columns = std::collections::HashSet::new();
        for row in table.all("w:tr") {
            let deleted = row.first("w:trPr").and_then(|p| p.first("w:del"));
            if deleted.is_some() {
                continue;
            }
            let mut cells = vec![Html::Mark];
            let mut column = 0;
            for node in &row.children {
                if node.name != "w:tc" {
                    continue;
                }
                let mut children = vec![Html::Mark];
                children.extend(self.all(&node.children));
                let properties = node.first("w:tcPr");
                let merged = properties.and_then(|p| p.first("w:vMerge"));
                let merged =
                    merged.is_some_and(|m| matches!(m.get("w:val"), None | Some("" | "continue")));
                // Una celda que sigue a la de arriba no está.
                if !merged || columns.insert(column) {
                    columns.insert(column);
                    cells.push(element("td", true, children));
                }
                let span = properties.and_then(|p| p.value("w:gridSpan"));
                column += span
                    .and_then(|s| s.parse::<usize>().ok())
                    .unwrap_or(1)
                    .min(1000);
            }
            out.push(element("tr", true, cells));
        }
        out
    }

    fn picture(&mut self, node: &Node) -> Vec<Html> {
        let about = node.first("wp:docPr");
        let get = |name| {
            about
                .and_then(|a| a.get(name))
                .filter(|v| !v.trim().is_empty())
        };
        let title = get("descr").or(get("title")).unwrap_or_default();
        let steps = ["a:graphicData", "pic:pic", "pic:blipFill", "a:blip"];
        let graphics: Vec<_> = node.all("a:graphic").collect();
        let blips = steps.iter().fold(graphics, |found, step| {
            found.into_iter().flat_map(|n| n.all(step)).collect()
        });
        let blips = blips.into_iter();
        let blips = blips.filter(|b| b.get("r:embed").or(b.get("r:link")).is_some());
        let images: Vec<_> = blips.map(|_| Html::Image(title.to_owned())).collect();
        let to = about
            .and_then(|a| a.first("a:hlinkClick"))
            .and_then(|l| l.get("r:id"));
        match to.and_then(|id| self.links.target(id)) {
            Some(to) => link(to.to_owned(), images),
            None => images,
        }
    }
}

/// Saca lo vacío y junta lo que sigue a lo anterior: dos tramos en negrita son uno.
fn simplify(nodes: &[Html]) -> Vec<Html> {
    let mut out = Vec::new();
    for node in nodes {
        match node {
            Html::Text(text) if text.is_empty() => {}
            Html::Element(e) => {
                let children = simplify(&e.children);
                if !children.is_empty() {
                    append(
                        &mut out,
                        Html::Element(Element {
                            children,
                            ..e.clone_empty()
                        }),
                    );
                }
            }
            other => out.push(other.clone()),
        }
    }
    out
}

impl Element {
    fn clone_empty(&self) -> Self {
        Self {
            href: self.href.clone(),
            children: Vec::new(),
            ..*self
        }
    }

    fn follows(&self, last: &Self) -> bool {
        let list = self.any_list && matches!(last.tag, "ul" | "ol");
        !self.fresh && (self.tag == last.tag || list) && self.href == last.href
    }
}

fn append(out: &mut Vec<Html>, node: Html) {
    match (out.last_mut(), node) {
        (Some(Html::Element(last)), Html::Element(node)) if node.follows(last) => {
            for child in node.children {
                append(&mut last.children, child);
            }
        }
        (_, node) => out.push(node),
    }
}

type Notes = HashMap<(&'static str, String), Vec<Html>>;

fn write(nodes: Vec<Html>, notes: &Notes) -> String {
    let mut out = Writer::default();
    out.nodes(&nodes);
    let used = std::mem::take(&mut out.notes);
    if !used.is_empty() {
        out.html.push_str("<ol>");
        for (kind, id) in used {
            let mut body = notes.get(&(kind, id.clone())).cloned().unwrap_or_default();
            let back = link(format!("#{kind}-ref-{id}"), vec![Html::Text("↑".into())]);
            let back = [vec![Html::Text(" ".into())], back].concat();
            body.push(element("p", false, back));
            out.html.push_str("<li>");
            out.nodes(&simplify(&body));
            out.html.push_str("</li>");
        }
        out.html.push_str("</ol>");
    }
    out.html
}

#[derive(Default)]
struct Writer {
    html: String,
    notes: Vec<(&'static str, String)>,
}

impl Writer {
    fn nodes(&mut self, nodes: &[Html]) {
        for node in nodes {
            match node {
                Html::Text(text) => escape(text, &mut self.html),
                Html::Mark => {}
                Html::Break => self.html.push_str("<br />"),
                Html::Image(title) => {
                    self.html.push_str("<img");
                    if !title.is_empty() {
                        self.html.push_str(" alt=\"");
                        escape(title, &mut self.html);
                        self.html.push('"');
                    }
                    self.html.push_str(" src=\"\" />");
                }
                Html::Note(kind, id) => {
                    self.notes.push((kind, id.clone()));
                    let number = self.notes.len();
                    self.html.push_str(&format!("<a href=\"#{kind}-"));
                    escape(id, &mut self.html);
                    self.html.push_str(&format!("\">[{number}]</a>"));
                }
                Html::Element(e) => {
                    self.html.push_str(&format!("<{}", e.tag));
                    if let Some(href) = &e.href {
                        self.html.push_str(" href=\"");
                        escape(href, &mut self.html);
                        self.html.push('"');
                    }
                    self.html.push('>');
                    self.nodes(&e.children);
                    self.html.push_str(&format!("</{}>", e.tag));
                }
            }
        }
    }
}

fn escape(text: &str, out: &mut String) {
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            other => out.push(other),
        }
    }
}

/// El texto solo, para un documento demasiado largo como para darle formato.
fn raw(nodes: &[Html]) -> String {
    fn add(nodes: &[Html], out: &mut String) {
        for node in nodes {
            match node {
                Html::Text(text) => out.push_str(text),
                Html::Break => out.push('\n'),
                Html::Element(e) => {
                    add(&e.children, out);
                    if e.paragraph {
                        out.push_str("\n\n");
                    }
                }
                _ => {}
            }
        }
    }
    let mut out = String::new();
    add(nodes, &mut out);
    out
}
