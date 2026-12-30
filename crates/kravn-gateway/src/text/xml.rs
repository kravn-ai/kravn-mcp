//! El XML de los archivos de Office como un árbol, con solo los elementos que se van a usar.

use anyhow::{anyhow, bail, Result};
use quick_xml::events::{BytesStart, Event};
use quick_xml::name::ResolveResult;
use quick_xml::reader::NsReader;
use std::io::{Cursor, Read};
use zip::ZipArchive;

/// Una parte más grande que esto no es de un documento de verdad.
const MAX_PART: u64 = 256 * 1024 * 1024;
const MAX_DEPTH: usize = 256;

#[derive(Debug, Default)]
pub struct Node {
    /// Con el prefijo de siempre (`w:p`), lo haya escrito así el archivo o no.
    pub name: &'static str,
    pub attributes: Vec<(String, String)>,
    pub children: Vec<Node>,
    /// Solo el de adentro de los elementos que llevan texto.
    pub text: String,
}

impl Node {
    pub fn get(&self, name: &str) -> Option<&str> {
        let found = self.attributes.iter().find(|(n, _)| n == name);
        found.map(|(_, value)| value.as_str())
    }

    pub fn all<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a Node> {
        self.children.iter().filter(move |c| c.name == name)
    }

    pub fn first(&self, name: &str) -> Option<&Node> {
        self.children.iter().find(|c| c.name == name)
    }

    /// El `w:val` de un hijo.
    pub fn value(&self, name: &str) -> Option<&str> {
        self.first(name)?.get("w:val")
    }
}

/// Qué elementos interesan. `text` son los que llevan texto.
pub struct Shape {
    pub elements: &'static [&'static str],
    pub text: &'static [&'static str],
}

fn prefix(namespace: &str) -> Option<&'static str> {
    // Los estrictos (`purl.oclc.org`) dicen lo mismo con otra dirección.
    let known = [
        ("/wordprocessingml/2006/main", "w:"),
        ("/wordprocessingml/main", "w:"),
        ("/officeDocument/2006/relationships", "r:"),
        ("/officeDocument/relationships", "r:"),
        ("/drawingml/2006/wordprocessingDrawing", "wp:"),
        ("/drawingml/wordprocessingDrawing", "wp:"),
        ("/drawingml/2006/main", "a:"),
        ("/drawingml/main", "a:"),
        ("/drawingml/2006/picture", "pic:"),
        ("/drawingml/picture", "pic:"),
        ("/package/2006/relationships", ""),
        ("/markup-compatibility/2006", "mc:"),
        ("urn:schemas-microsoft-com:vml", "v:"),
        ("urn:schemas-microsoft-com:office:office", "o:"),
        ("urn:schemas-microsoft-com:office:spreadsheet", "ss:"),
    ];
    let found = known.iter().find(|(end, _)| namespace.ends_with(end));
    found.map(|(_, prefix)| *prefix)
}

pub fn parse(xml: &str, shape: &Shape) -> Result<Node> {
    let mut reader = NsReader::from_str(xml);
    let mut open = vec![Node::default()];
    // Cuántos elementos que no interesan están abiertos: lo de adentro tampoco interesa.
    let mut skipped = 0;
    loop {
        let event = reader.read_event().map_err(|_| broken())?;
        let empty = matches!(event, Event::Empty(_));
        match event {
            Event::Start(e) | Event::Empty(e) => {
                if skipped > 0 || open.len() > MAX_DEPTH {
                    if open.len() > MAX_DEPTH {
                        bail!("the document is nested too deeply");
                    }
                    skipped += usize::from(!empty);
                    continue;
                }
                match element(&reader, &e, shape)? {
                    Some(node) if empty => push(&mut open, node),
                    Some(node) => open.push(node),
                    None => skipped += usize::from(!empty),
                }
            }
            Event::End(_) if skipped > 0 => skipped -= 1,
            Event::End(_) => {
                let node = open.pop().ok_or_else(broken)?;
                if open.is_empty() {
                    return Err(broken());
                }
                push(&mut open, node);
            }
            Event::Text(text) if skipped == 0 => add(&mut open, shape, &text.xml10_content()),
            Event::CData(text) if skipped == 0 => add(&mut open, shape, &text.xml10_content()),
            Event::GeneralRef(entity) if skipped == 0 => {
                let c = match entity.resolve_char_ref() {
                    Ok(Some(c)) => c,
                    // Las que define el archivo no se expanden: anidadas, crecen sin fin.
                    _ => match &*entity {
                        "amp" => '&',
                        "lt" => '<',
                        "gt" => '>',
                        "quot" => '"',
                        "apos" => '\'',
                        _ => continue,
                    },
                };
                add(&mut open, shape, c.encode_utf8(&mut [0; 4]));
            }
            Event::Eof => break,
            _ => {}
        }
    }
    let root = open.pop().filter(|_| open.is_empty());
    let mut root = root.ok_or_else(broken)?;
    root.children.pop().ok_or_else(broken)
}

fn broken() -> anyhow::Error {
    anyhow!("the document is damaged")
}

fn add(open: &mut [Node], shape: &Shape, text: &str) {
    if let Some(node) = open.last_mut() {
        if shape.text.contains(&node.name) {
            node.text.push_str(text);
        }
    }
}

fn push(open: &mut [Node], mut node: Node) {
    let Some(parent) = open.last_mut() else {
        return;
    };
    // De dos versiones de lo mismo vale la que entiende cualquiera.
    if node.name == "mc:AlternateContent" {
        let kept = node.children.iter_mut().find(|c| c.name == "mc:Fallback");
        let kept = kept.map(|c| std::mem::take(&mut c.children));
        parent.children.extend(kept.unwrap_or_default());
    } else {
        parent.children.push(node);
    }
}

fn element(reader: &NsReader<&[u8]>, e: &BytesStart, shape: &Shape) -> Result<Option<Node>> {
    let (namespace, local) = reader.resolver().resolve_element(e.name());
    let ResolveResult::Bound(namespace) = namespace else {
        return Ok(None);
    };
    let Some(prefix_) = prefix(namespace.as_ref()) else {
        return Ok(None);
    };
    let local = local.as_ref();
    let same = |name: &&&str| name.strip_prefix(prefix_) == Some(local);
    let Some(name) = shape.elements.iter().find(same) else {
        return Ok(None);
    };
    let mut attributes = Vec::new();
    for a in e.attributes().with_checks(false) {
        let a = a.map_err(|_| broken())?;
        let (namespace, local) = reader.resolver().resolve_attribute(a.key);
        let prefix = match namespace {
            ResolveResult::Bound(n) => match prefix(n.as_ref()) {
                Some(prefix) => prefix,
                None => continue,
            },
            _ => "",
        };
        let value = quick_xml::escape::unescape(&a.value).map_err(|_| broken())?;
        attributes.push((format!("{prefix}{}", local.as_ref()), value.into_owned()));
    }
    Ok(Some(Node {
        name,
        attributes,
        ..Node::default()
    }))
}

pub type Package<'a> = ZipArchive<Cursor<&'a [u8]>>;

/// Una parte de un archivo de Office. `None` si no está.
pub fn part(package: &mut Package, path: &str) -> Result<Option<String>> {
    let Ok(file) = package.by_name(path.trim_start_matches('/')) else {
        return Ok(None);
    };
    let mut out = Vec::new();
    let read = file.take(MAX_PART + 1).read_to_end(&mut out);
    read.map_err(|_| broken())?;
    if out.len() as u64 > MAX_PART {
        bail!("the document is too large once decompressed");
    }
    Ok(Some(super::extract::decode(&out)))
}
