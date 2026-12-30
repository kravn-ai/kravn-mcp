//! Cambia cada dato personal por una marca que siempre es la misma para el mismo dato: el modelo puede seguir
//! el hilo sin verlo.

use super::{each_text, text, Filter};
use crate::plugins::hooks::{Point, Verdict};
use crate::plugins::patterns::own;
use crate::plugins::sdk::Config;
use anyhow::Result;
use regex::{Captures, Regex};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::ops::Range;
use std::sync::LazyLock;

fn digits(text: &str) -> Vec<u32> {
    text.chars().filter_map(|c| c.to_digit(10)).collect()
}

/// El control de las tarjetas.
fn luhn(digits: &[u32]) -> bool {
    let double = |d: u32| if d > 4 { d * 2 - 9 } else { d * 2 };
    let digits = digits.iter().rev().enumerate();
    let sum: u32 = digits
        .map(|(i, d)| if i % 2 == 1 { double(*d) } else { *d })
        .sum();
    sum.is_multiple_of(10)
}

/// El control de las cuentas bancarias internacionales (ISO 13616).
fn iban(text: &str) -> bool {
    let turned = text[4..].chars().chain(text[..4].chars());
    let values = turned.filter_map(|c| c.to_digit(36));
    values.fold(0, |rest, v| (rest * if v > 9 { 100 } else { 10 } + v) % 97) == 1
}

/// El dígito que controla a los demás, con un peso para cada uno.
fn weighted(digits: &[u32], weights: &[u32]) -> u32 {
    digits.iter().zip(weights).map(|(d, w)| d * w).sum()
}

/// CUIT y CUIL, de Argentina.
fn cuit(text: &str) -> bool {
    let digits = digits(text);
    let sum = weighted(&digits, &[5, 4, 3, 2, 7, 6, 5, 4, 3, 2]);
    (11 - sum % 11) % 11 == digits[10]
}

/// CBU, de Argentina: la sucursal y la cuenta tienen cada una su control.
fn cbu(text: &str) -> bool {
    let digits = digits(text);
    let check = |part: &[u32], weights: &[u32]| {
        (10 - weighted(part, weights) % 10) % 10 == part[weights.len()]
    };
    check(&digits[..8], &[7, 1, 3, 9, 7, 1, 3])
        && check(&digits[8..], &[3, 9, 7, 1, 3, 9, 7, 1, 3, 9, 7, 1, 3])
}

macro_rules! patterns {
    ($($name:ident: $source:expr;)*) => {
        $(static $name: LazyLock<Regex> = LazyLock::new(|| own($source, "g"));)*
    };
}

patterns! {
    EMAIL: r"\b[A-Za-z0-9._%+-]+@[A-Za-z0-9.-]+\.[A-Za-z]{2,}\b";
    IP: r"\b(?:(?:25[0-5]|2[0-4]\d|1?\d?\d)\.){3}(?:25[0-5]|2[0-4]\d|1?\d?\d)\b";
    IBAN: r"\b[A-Z]{2}\d{2}[A-Z0-9]{11,30}\b";
    // Grupos de números seguidos: cuáles forman una tarjeta lo ve `card`.
    NUMBERS: r"\b\d+(?:[ -]\d+)*\b";
    CBU: r"\b\d{22}\b";
    CUIT: r"\b(?:20|23|24|27|30|33|34)-?\d{8}-?\d\b";
}

/// Dónde hay una tarjeta en una fila de números. El TS tomaba los primeros 19 y, si no daban, dejaba pasar todo:
/// con el código de seguridad o el vencimiento al lado, la tarjeta salía entera.
fn cards(run: &str) -> Vec<Range<usize>> {
    let mut groups = Vec::new();
    let mut start = 0;
    for part in run.split([' ', '-']) {
        groups.push(start..start + part.len());
        start += part.len() + 1;
    }
    let mut found = Vec::new();
    let mut first = 0;
    while first < groups.len() {
        // Cada grupo tiene al menos un número, y una tarjeta no más de 19.
        let last = (first..groups.len().min(first + 19)).rev().find(|last| {
            let digits = digits(&run[groups[first].start..groups[*last].end]);
            (13..=19).contains(&digits.len()) && luhn(&digits)
        });
        if let Some(last) = last {
            found.push(groups[first].start..groups[last].end);
        }
        first = last.unwrap_or(first) + 1;
    }
    found
}

/// Un teléfono: de 9 a 18 caracteres con al menos 8 números, que no sea parte de otra cosa.
/// En el TS: `/(?<![\w.])\+?\d(?:[\d ().-]{7,16})\d(?![\w.])/g`.
fn phones(text: &str) -> Vec<Range<usize>> {
    let bytes = text.as_bytes();
    let at = |i: usize| bytes.get(i).copied().unwrap_or(b' ');
    let part = |b: u8| b.is_ascii_alphanumeric() || b == b'_' || b == b'.';
    let mut found = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        let start = i;
        i += 1;
        let first = start + usize::from(at(start) == b'+');
        if (start > 0 && part(at(start - 1))) || !at(first).is_ascii_digit() {
            continue;
        }
        let middle = bytes[first + 1..].iter().take(17);
        let middle = middle.take_while(|b| b.is_ascii_digit() || b" ().-".contains(b));
        let longest = first + middle.count();
        let mut ends = (first + 8..=longest).rev();
        if let Some(last) = ends.find(|e| at(*e).is_ascii_digit() && !part(at(e + 1))) {
            i = last + 1;
            if digits(&text[start..i]).len() >= 8 {
                found.push(start..i);
            }
        }
    }
    found
}

pub struct Tokenizer {
    /// La clave de la instalación: las marcas no cambian al reiniciar y son iguales en todas las réplicas.
    secret: String,
}

impl Tokenizer {
    pub fn new(secret: &str) -> Self {
        Self {
            secret: secret.to_owned(),
        }
    }
}

struct Marks<'a> {
    /// Sin esto se podría adivinar un dato corto probando todos.
    salt: &'a str,
    config: &'a Config,
}

impl Marks<'_> {
    fn on(&self, name: &str) -> bool {
        self.config.get(name) != Some(&Value::Bool(false))
    }

    fn mark(&self, kind: &str, value: &str) -> String {
        let hash = Sha256::digest(format!("{}|{kind}|{value}", self.salt));
        let hash: String = hash[..5].iter().map(|b| format!("{b:02x}")).collect();
        format!("⟦{kind}_{hash}⟧")
    }

    fn all(&self, text: &str, regex: &Regex, kind: &str, valid: fn(&str) -> bool) -> String {
        let change = |m: &Captures| match &m[0] {
            found if valid(found) => self.mark(kind, found),
            found => found.to_owned(),
        };
        regex.replace_all(text, change).into_owned()
    }

    fn at(&self, text: &str, places: Vec<Range<usize>>, kind: &str) -> String {
        let (mut out, mut from) = (String::new(), 0);
        for place in places {
            out.push_str(&text[from..place.start]);
            out.push_str(&self.mark(kind, &text[place.clone()]));
            from = place.end;
        }
        out.push_str(&text[from..]);
        out
    }

    fn apply(&self, text: &mut String) {
        if self.on("email") {
            *text = self.all(text, &EMAIL, "EMAIL", |_| true);
        }
        if self.on("ip") {
            *text = self.all(text, &IP, "IP", |_| true);
        }
        if self.on("iban") {
            *text = self.all(text, &IBAN, "IBAN", iban);
        }
        if self.on("card") {
            let change = |m: &Captures| self.at(&m[0], cards(&m[0]), "CARD");
            *text = NUMBERS.replace_all(text, change).into_owned();
        }
        if self.on("cbu") {
            *text = self.all(text, &CBU, "BANK_ACCT", cbu);
        }
        if self.on("cuit") {
            *text = self.all(text, &CUIT, "TAX_ID", cuit);
        }
        if self.on("phone") {
            *text = self.at(text, phones(text), "PHONE");
        }
    }
}

impl Filter for Tokenizer {
    fn apply(&self, _: Point, mut content: Value, config: &Config) -> Result<Verdict> {
        let marks = Marks {
            salt: text(config, "salt", &self.secret),
            config,
        };
        each_text(&mut content, &mut |text| {
            marks.apply(text);
            Ok(())
        })?;
        Ok(Verdict::Go(content))
    }
}
