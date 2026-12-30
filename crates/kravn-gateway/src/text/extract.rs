//! El texto de un archivo, para dárselo a un modelo. Espejo de `chat/extract.ts`.

use super::{docx, pdf, sheet};
use crate::worker::{self, Job};
use anyhow::Result;
use serde::{Deserialize, Serialize};

/// Un archivo enorme no puede llenar el pedido al modelo ni la fila de la base.
pub const MAX_CHARS: usize = 200_000;

const TEXT: [&str; 31] = [
    "txt", "md", "markdown", "csv", "tsv", "json", "log", "yaml", "yml", "xml", "html", "htm",
    "js", "ts", "jsx", "tsx", "py", "java", "go", "rs", "rb", "c", "h", "cpp", "cs", "php", "sh",
    "sql", "ini", "toml", "env",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Pdf,
    Document,
    Spreadsheet,
    Text,
    Other,
}

impl Kind {
    /// Como se guarda.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pdf => "pdf",
            Self::Document => "document",
            Self::Spreadsheet => "spreadsheet",
            Self::Text => "text",
            Self::Other => "other",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Extracted {
    pub kind: Kind,
    pub text: String,
}

/// Saca el texto de un archivo. Uno dañado, con contraseña o hostil es un error.
pub async fn extract(name: &str, mime: &str, file: Vec<u8>) -> Result<Extracted> {
    if matches!(kind_of(name, mime), Kind::Text | Kind::Other) {
        return read(name, mime, &file);
    }
    let job = Job::Text {
        name: name.to_owned(),
        mime: mime.to_owned(),
    };
    Ok(serde_json::from_slice(&worker::run(job, file).await?)?)
}

/// Lo mismo, en el lugar. De afuera se llama a [`extract`], que lo hace en un proceso aparte.
pub fn read(name: &str, mime: &str, file: &[u8]) -> Result<Extracted> {
    let kind = kind_of(name, mime);
    let text = match kind {
        Kind::Pdf => pdf::to_text(file)?,
        Kind::Document => docx::to_text(file)?,
        Kind::Spreadsheet => sheet::to_text(file)?,
        Kind::Text => decode(file),
        // Con un cero adentro no es texto.
        Kind::Other if file.contains(&0) => String::new(),
        Kind::Other => decode(file),
    };
    Ok(Extracted {
        kind,
        text: cap(text),
    })
}

/// Qué es un archivo, por su nombre y su tipo.
pub fn kind_of(name: &str, mime: &str) -> Kind {
    let mime = mime.to_lowercase();
    let extension = name.rsplit_once('.').map(|(_, e)| e.to_lowercase());
    let extension = extension.unwrap_or_default();
    if mime == "application/pdf" || extension == "pdf" {
        Kind::Pdf
    } else if extension == "docx" || mime.contains("officedocument.wordprocessingml") {
        Kind::Document
    } else if matches!(&*extension, "xlsx" | "xls" | "csv" | "tsv")
        || mime.contains("spreadsheetml")
        || matches!(&*mime, "application/vnd.ms-excel" | "text/csv")
    {
        Kind::Spreadsheet
    } else if mime.starts_with("text/") || mime == "application/json" || TEXT.contains(&&*extension)
    {
        Kind::Text
    } else {
        Kind::Other
    }
}

/// UTF-8, o UTF-16 si lo dice al principio. Lo que no es ninguno de los dos suele ser de un Windows viejo.
pub fn decode(file: &[u8]) -> String {
    match encoding_rs::Encoding::for_bom(file) {
        Some((encoding, _)) => encoding.decode(file).0.into_owned(),
        None => match std::str::from_utf8(file) {
            Ok(text) => text.to_owned(),
            Err(_) => encoding_rs::WINDOWS_1252.decode(file).0.into_owned(),
        },
    }
}

/// PostgreSQL no guarda ceros en un texto.
fn cap(text: String) -> String {
    let mut text = if text.contains('\0') {
        text.replace('\0', "")
    } else {
        text
    };
    if let Some((end, _)) = text.char_indices().nth(MAX_CHARS) {
        text.truncate(end);
        text.push_str("\n\n[…truncated — file exceeded 200,000 characters]");
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::prelude::{Engine, BASE64_STANDARD};

    #[derive(Deserialize)]
    struct Case {
        name: String,
        mime: String,
        /// Falta si es demasiado largo para grabarlo: son tantas `a` como dice `long`.
        file: Option<String>,
        long: Option<usize>,
        #[serde(flatten)]
        expected: Extracted,
    }

    fn cases() -> Vec<Case> {
        serde_json::from_str(include_str!("../../tests/fixtures/text/extract.json")).unwrap()
    }

    #[tokio::test]
    async fn reads_what_the_typescript_reads() {
        for case in cases() {
            if case.name.starts_with("valores") {
                continue;
            }
            let (file, mut expected) = match &case.file {
                Some(file) => (BASE64_STANDARD.decode(file).unwrap(), case.expected.text),
                None => {
                    let file = "a".repeat(MAX_CHARS + 1).into_bytes();
                    assert!(case.long > Some(file.len()));
                    (file, "a".repeat(MAX_CHARS) + &case.expected.text)
                }
            };
            let mut got = extract(&case.name, &case.mime, file).await.unwrap();
            assert_eq!(got.kind, case.expected.kind, "{}", case.name);
            // Dónde termina una línea de un PDF lo deduce cada biblioteca: se comparan las palabras.
            if got.kind == Kind::Pdf {
                for text in [&mut got.text, &mut expected] {
                    *text = text.split_whitespace().collect::<Vec<_>>().join(" ");
                }
            }
            assert_eq!(got.text, expected, "{}", case.name);
        }
    }

    #[tokio::test]
    async fn formats_without_styles_show_their_values() {
        let cases = cases()
            .into_iter()
            .filter(|c| c.name.starts_with("valores"));
        for case in cases {
            let file = BASE64_STANDARD.decode(case.file.unwrap()).unwrap();
            let got = extract(&case.name, &case.mime, file).await.unwrap();
            assert_eq!(
                got.text, "# Sheet: Hoja\nñ,,\n,1234.5,TRUE",
                "{}",
                case.name
            );
        }
    }

    #[test]
    fn old_encodings_are_read() {
        assert_eq!(decode(b"a\xf1o"), "año");
        assert_eq!(decode(b"\xff\xfea\0\xf1\0"), "añ");
        assert_eq!(decode("\u{feff}año".as_bytes()), "año");
    }

    #[tokio::test]
    async fn a_link_to_nothing_does_not_lose_the_document() {
        use std::io::{Cursor, Write};
        let main = "http://schemas.openxmlformats.org/wordprocessingml/2006/main";
        let links = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
        let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
        let options = zip::write::SimpleFileOptions::default();
        zip.start_file("word/document.xml", options).unwrap();
        write!(
            zip,
            "<w:document xmlns:w='{main}' xmlns:r='{links}'><w:body><w:p><w:hyperlink r:id='x'>\
             <w:r><w:t>hola</w:t></w:r></w:hyperlink></w:p></w:body></w:document>"
        )
        .unwrap();
        let file = zip.finish().unwrap().into_inner();
        assert_eq!(extract("a.docx", "", file).await.unwrap().text, "hola");
    }
}
