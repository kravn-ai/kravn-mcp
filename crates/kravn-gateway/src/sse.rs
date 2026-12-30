//! Lee los sucesos que transmite otro servidor (Server-Sent Events). Los que transmite el gateway los arma axum.

use crate::outbound::reason;
use anyhow::{anyhow, bail, Result};
use reqwest::Response;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Event {
    /// Vacío es un suceso común, `message`.
    pub name: String,
    pub data: String,
    pub id: Option<String>,
}

pub struct Reader {
    res: Response,
    parser: Parser,
}

impl Reader {
    /// `limit` es lo más grande que puede ser un suceso.
    pub fn new(res: Response, limit: usize) -> Self {
        Self {
            res,
            parser: Parser {
                limit,
                ..Parser::default()
            },
        }
    }

    /// El siguiente, o `None` si el servidor terminó.
    pub async fn next(&mut self) -> Result<Option<Event>> {
        loop {
            if let Some(event) = self.parser.next()? {
                return Ok(Some(event));
            }
            let chunk = self.res.chunk().await;
            match chunk.map_err(|e| anyhow!("{}", reason(&e)))? {
                Some(chunk) => self.parser.buffer.extend_from_slice(&chunk),
                None => return Ok(None),
            }
        }
    }
}

#[derive(Default)]
struct Parser {
    buffer: Vec<u8>,
    /// Hasta dónde ya se buscó un fin de línea.
    searched: usize,
    event: Event,
    has_data: bool,
    limit: usize,
}

impl Parser {
    fn next(&mut self) -> Result<Option<Event>> {
        while let Some(line) = self.line() {
            if line.is_empty() {
                let event = std::mem::take(&mut self.event);
                if std::mem::take(&mut self.has_data) {
                    return Ok(Some(event));
                }
                continue;
            }
            let (field, value) = line.split_once(':').unwrap_or((&line, ""));
            let value = value.strip_prefix(' ').unwrap_or(value);
            match field {
                "event" => self.event.name = value.into(),
                "id" => self.event.id = Some(value.into()),
                "data" => {
                    if self.has_data {
                        self.event.data.push('\n');
                    }
                    self.has_data = true;
                    self.event.data.push_str(value);
                }
                _ => {}
            }
            self.check()?;
        }
        self.check()?;
        Ok(None)
    }

    fn check(&self) -> Result<()> {
        if self.buffer.len() + self.event.data.len() > self.limit {
            bail!("the response is larger than {} bytes", self.limit);
        }
        Ok(())
    }

    /// Saca una línea entera. Termina en `\n`, `\r\n` o `\r`.
    fn line(&mut self) -> Option<String> {
        let found = self.buffer[self.searched..]
            .iter()
            .position(|b| matches!(b, b'\n' | b'\r'));
        let Some(end) = found.map(|at| at + self.searched) else {
            self.searched = self.buffer.len();
            return None;
        };
        let next = match (self.buffer[end], self.buffer.get(end + 1)) {
            (b'\r', Some(b'\n')) => end + 2,
            // Puede faltar el `\n` que viene detrás.
            (b'\r', None) => {
                self.searched = end;
                return None;
            }
            _ => end + 1,
        };
        let line = String::from_utf8_lossy(&self.buffer[..end]).into_owned();
        self.buffer.drain(..next);
        self.searched = 0;
        Some(line)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(chunks: &[&str]) -> Vec<(String, String)> {
        let mut parser = Parser {
            limit: 100,
            ..Parser::default()
        };
        let mut out = Vec::new();
        for chunk in chunks {
            parser.buffer.extend_from_slice(chunk.as_bytes());
            while let Some(event) = parser.next().unwrap() {
                out.push((event.name, event.data));
            }
        }
        out
    }

    #[test]
    fn events_survive_any_split_and_line_ending() {
        let expected = [
            ("".into(), "a\nb".into()),
            ("endpoint".to_owned(), "/x".to_owned()),
        ];
        let text = "data: a\ndata:b\n\n: comentario\n\nevent: endpoint\ndata: /x\n\n";
        for text in [text.to_owned(), text.replace('\n', "\r\n")] {
            assert_eq!(read(&[&text]), expected);
            let bytes: Vec<String> = text.chars().map(String::from).collect();
            let bytes: Vec<&str> = bytes.iter().map(String::as_str).collect();
            assert_eq!(read(&bytes), expected);
        }
    }

    #[test]
    fn an_endless_event_is_refused() {
        for text in ["x".repeat(101), "data: 12345678901234\n".repeat(9)] {
            let mut parser = Parser {
                limit: 100,
                buffer: text.into_bytes(),
                ..Parser::default()
            };
            assert!(parser.next().is_err());
        }
    }
}
