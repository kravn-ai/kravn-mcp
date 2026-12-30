//! El lector de archivos ajenos, con el programa de verdad: uno hostil o roto es un error, y nada más.

use base64::prelude::{Engine, BASE64_STANDARD};
use kravn_gateway::text::extract::Extracted;
use kravn_gateway::worker::{run_with, Job};
use serde_json::Value;
use std::io::{Cursor, Write};
use std::path::Path;
use zip::write::SimpleFileOptions;

async fn read(name: &str, file: &[u8]) -> Result<String, String> {
    let job = Job::Text {
        name: name.into(),
        mime: String::new(),
    };
    let out = run_with(Path::new(env!("CARGO_BIN_EXE_kravn-gateway")), &job, file).await;
    let out = out.map_err(|e| e.to_string())?;
    Ok(serde_json::from_slice::<Extracted>(&out).unwrap().text)
}

fn fixtures() -> Vec<(String, Vec<u8>, String)> {
    let cases = include_str!("fixtures/text/extract.json");
    let cases: Vec<Value> = serde_json::from_str(cases).unwrap();
    let text = |case: &Value, name: &str| case[name].as_str().unwrap_or_default().to_owned();
    let binary = |name: &str| {
        [".docx", ".xlsx", ".xls", ".pdf"]
            .iter()
            .any(|e| name.ends_with(e))
    };
    let cases = cases.iter().filter(|c| binary(&text(c, "name")));
    cases
        .map(|c| {
            let file = BASE64_STANDARD.decode(text(c, "file")).unwrap();
            (text(c, "name"), file, text(c, "text"))
        })
        .collect()
}

const MB: usize = 1 << 20;

/// `piece` repetido hasta llenar `size` bytes.
fn repeat(out: &mut impl Write, piece: &str, size: usize) {
    let block = piece.repeat(MB / piece.len());
    for _ in 0..size / block.len() {
        out.write_all(block.as_bytes()).unwrap();
    }
}

/// Un archivo de Office. La última parte sigue con `piece` hasta llenar `size` bytes.
fn office(parts: &[(&str, &str)], piece: &str, size: usize) -> Vec<u8> {
    let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let options = SimpleFileOptions::default().large_file(true);
    for (name, text) in parts {
        zip.start_file(*name, options).unwrap();
        zip.write_all(text.as_bytes()).unwrap();
    }
    repeat(&mut zip, piece, size);
    zip.finish().unwrap().into_inner()
}

fn pdf(content: &[u8], dictionary: &str, more: &str) -> Vec<u8> {
    let mut out = format!(
        "%PDF-1.7\n1 0 obj\n<</Type/Catalog/Pages 2 0 R>>\nendobj\n\
         2 0 obj\n<</Type/Pages/Kids[3 0 R]/Count 1/MediaBox[0 0 600 800]>>\nendobj\n\
         3 0 obj\n<</Type/Page/Parent 2 0 R/Contents 4 0 R/Resources<</XObject<</X 5 0 R>>>>>>\nendobj\n\
         {more}4 0 obj\n<</Length {}{dictionary}>>stream\n",
        content.len()
    )
    .into_bytes();
    out.extend(content);
    out.extend(b"\nendstream\nendobj\ntrailer\n<</Root 1 0 R>>\n%%EOF");
    out
}

const DOCUMENT: &str =
    "<w:document xmlns:w=\"http://schemas.openxmlformats.org/wordprocessingml/2006/main\"><w:body>";
const BOOK: [(&str, &str); 4] = [
    ("_rels/.rels", "<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\"><Relationship Id=\"b\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument\" Target=\"xl/workbook.xml\"/></Relationships>"),
    ("xl/workbook.xml", "<workbook xmlns=\"http://schemas.openxmlformats.org/spreadsheetml/2006/main\" xmlns:r=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships\"><sheets><sheet name=\"A\" sheetId=\"1\" r:id=\"a\"/></sheets></workbook>"),
    ("xl/_rels/workbook.xml.rels", "<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\"><Relationship Id=\"a\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet\" Target=\"worksheets/a.xml\"/><Relationship Id=\"s\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/sharedStrings\" Target=\"sharedStrings.xml\"/></Relationships>"),
    ("xl/worksheets/a.xml", "<worksheet xmlns=\"http://schemas.openxmlformats.org/spreadsheetml/2006/main\"><sheetData><row r=\"1\"><c r=\"A1\"><v>1</v></c></row><row r=\"1048576\"><c r=\"XFD1048576\"><v>2</v></c></row></sheetData></worksheet>"),
];

#[tokio::test]
async fn it_reads_in_another_process() {
    for (name, file, text) in fixtures() {
        if name == "planilla.xlsx" || name == "tabla.docx" {
            assert_eq!(read(&name, &file).await, Ok(text), "{name}");
        }
    }
}

#[tokio::test]
async fn a_bomb_is_an_error() {
    let zeros = office(&[("word/document.xml", "")], "\0", 300 * MB);
    let nodes = office(&[("word/document.xml", DOCUMENT)], "<w:p/>", 250 * MB);
    let head = "<sst xmlns=\"http://schemas.openxmlformats.org/spreadsheetml/2006/main\">";
    let mut book = BOOK.to_vec();
    book.push(("xl/sharedStrings.xml", head));
    let strings = office(&book, "<si><t>aaaaaaaaaaaaaaaaaaaaa</t></si>", 1024 * MB);
    let mut packed = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
    repeat(&mut packed, " ", 1024 * MB);
    let stream = pdf(&packed.finish().unwrap(), "/Filter/FlateDecode", "");
    let memory = "the file takes too much memory to read";
    for (name, file, error) in [
        (
            "ceros.docx",
            zeros,
            "the document is too large once decompressed",
        ),
        ("nodos.docx", nodes, memory),
        ("textos.xlsx", strings, memory),
        ("espacios.pdf", stream, memory),
    ] {
        assert!(file.len() < 12 * MB, "{name}");
        assert_eq!(read(name, &file).await, Err(error.into()), "{name}");
    }
}

#[tokio::test]
async fn far_cells_do_not_fill_the_memory() {
    let text = read("a.xlsx", &office(&BOOK, " ", 0)).await.unwrap();
    assert!(text.starts_with("# Sheet: A\n1,,,"));
    assert!(text.ends_with("[…truncated — file exceeded 200,000 characters]"));
}

fn form(id: usize, next: usize) -> String {
    let content = "/X Do /X Do /X Do /X Do";
    format!(
        "{id} 0 obj\n<</Type/XObject/Subtype/Form/BBox[0 0 9 9]/Resources<</XObject<</X {next} 0 R>>>>\
         /Length {}>>stream\n{content}\nendstream\nendobj\n",
        content.len()
    )
}

#[tokio::test]
async fn a_pdf_that_draws_itself_ends() {
    let file = pdf(b"/X Do", "", &form(5, 5));
    assert_eq!(read("a.pdf", &file).await, Ok(String::new()));
}

#[tokio::test]
#[ignore = "takes as long as the reader is allowed to"]
async fn a_file_that_never_ends_is_an_error() {
    let forms: String = (5..60).map(|id| form(id, id + 1)).collect();
    let error = "the file takes too long to read";
    assert_eq!(
        read("a.pdf", &pdf(b"/X Do", "", &forms)).await,
        Err(error.into())
    );
}

#[tokio::test]
async fn a_damaged_file_is_an_error() {
    for (name, file, _) in fixtures() {
        assert!(
            read(&name, &file[..file.len() / 2]).await.is_err(),
            "{name}"
        );
    }
    for name in ["a.pdf", "a.docx", "a.xls"] {
        for start in [
            &b"PK\x03\x04"[..],
            b"\xd0\xcf\x11\xe0\xa1\xb1\x1a\xe1",
            b"\0\x01\x02",
        ] {
            assert!(read(name, start).await.is_err(), "{name} {start:?}");
        }
    }
}

#[tokio::test]
async fn an_iphone_photo_becomes_a_jpeg() {
    let photo = include_bytes!("fixtures/text/photo.heic");
    let program = Path::new(env!("CARGO_BIN_EXE_kravn-gateway"));
    let jpeg = run_with(program, &Job::Jpeg, photo).await.unwrap();
    assert!(jpeg.starts_with(b"\xff\xd8\xff"));
    let damaged = run_with(program, &Job::Jpeg, &photo[..300]).await;
    assert!(damaged.is_err());
}
