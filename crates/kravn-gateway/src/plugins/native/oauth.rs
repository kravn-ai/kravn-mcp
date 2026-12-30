//! Los tokens de acceso que se piden con una credencial guardada y duran un rato.

use crate::plugins::api::Host;
use crate::plugins::js;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::sync::Mutex;

const MAX_TOKENS: usize = 500;

/// Los tokens de un plugin, separados por la credencial completa con la que se pidieron: dos configuraciones
/// que difieren en algo, aunque sea en el secreto, nunca comparten uno.
#[derive(Default)]
pub struct Tokens(Mutex<Vec<Token>>);

struct Token {
    key: [u8; 32],
    value: String,
    expires: i64,
}

fn key(credentials: &[&str]) -> [u8; 32] {
    // Como lista de JSON, dónde termina cada parte no es ambiguo.
    let text = serde_json::to_vec(credentials).expect("una lista de textos se puede escribir");
    Sha256::digest(text).into()
}

impl Tokens {
    /// El guardado, si le queda más de un minuto.
    pub fn get(&self, host: &dyn Host, credentials: &[&str]) -> Option<String> {
        let (key, now) = (key(credentials), host.now().unix_timestamp());
        let tokens = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let found = tokens.iter().find(|t| t.key == key && t.expires > now + 60);
        found.map(|t| t.value.clone())
    }

    /// Guarda uno. `lasts` es lo que dijo el servidor, en segundos; sin eso, una hora.
    pub fn put(&self, host: &dyn Host, credentials: &[&str], value: &str, lasts: &Value) {
        let (key, now) = (key(credentials), host.now().unix_timestamp());
        let lasts = match js::number(Some(lasts)) {
            n if n.is_nan() || lasts.is_null() => 3600,
            n => n as i64,
        };
        let mut tokens = self.0.lock().unwrap_or_else(|e| e.into_inner());
        tokens.retain(|t| t.key != key && t.expires > now);
        // Primero se va el más viejo.
        if tokens.len() == MAX_TOKENS {
            tokens.remove(0);
        }
        tokens.push(Token {
            key,
            value: value.to_owned(),
            expires: now.saturating_add(lasts),
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plugins::replay::Replay;
    use serde_json::json;

    #[test]
    fn a_token_belongs_to_one_credential_and_does_not_last_forever() {
        let mut host = Replay::at(1_000_000);
        let tokens = Tokens::default();
        tokens.put(&host, &["a", "b:c"], "uno", &json!("100"));
        assert_eq!(tokens.get(&host, &["a", "b:c"]).as_deref(), Some("uno"));
        for other in [&["a:b", "c"][..], &["a", "b", "c"], &["a", "b:C"], &["a"]] {
            assert_eq!(tokens.get(&host, other), None, "{other:?}");
        }
        host = Replay::at(1_000_041);
        assert_eq!(tokens.get(&host, &["a", "b:c"]), None);
        for i in 0..=MAX_TOKENS {
            tokens.put(&host, &[&i.to_string()], "x", &Value::Null);
        }
        assert_eq!(tokens.0.lock().unwrap().len(), MAX_TOKENS);
        assert_eq!(tokens.get(&host, &["0"]), None);
        assert!(tokens.get(&host, &["500"]).is_some());
    }
}
