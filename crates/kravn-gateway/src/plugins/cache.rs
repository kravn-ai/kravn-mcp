//! Lo que un plugin recuerda entre llamadas: la ficha que le dio un proveedor, los tipos que tiene un cluster.
//! Un mismo plugin atiende a varias instancias, así que cada dato va con la huella de la configuración y las
//! credenciales con las que se pidió: nadie recibe lo que se obtuvo con las de otro.

use super::api::Reply;
use super::js;
use anyhow::{anyhow, bail, Result};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::sync::Mutex;
use time::{Duration, OffsetDateTime};

const MAX_ENTRIES: usize = 1000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Key([u8; 32]);

impl Key {
    /// Cada parte lleva su largo: `["a|b", "c"]` y `["a", "b|c"]` no dan lo mismo.
    pub fn new(parts: &[&str]) -> Self {
        let mut hash = Sha256::new();
        for part in parts {
            hash.update((part.len() as u64).to_be_bytes());
            hash.update(part);
        }
        Self(hash.finalize().into())
    }
}

pub struct Cache<T>(Mutex<HashMap<Key, (T, OffsetDateTime)>>);

impl<T> Default for Cache<T> {
    fn default() -> Self {
        Self(Mutex::default())
    }
}

impl<T: Clone> Cache<T> {
    pub fn get(&self, key: Key, now: OffsetDateTime) -> Option<T> {
        let entries = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let (value, until) = entries.get(&key)?;
        (*until > now).then(|| value.clone())
    }

    pub fn put(&self, key: Key, value: T, until: OffsetDateTime) {
        let mut entries = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if entries.len() >= MAX_ENTRIES && !entries.contains_key(&key) {
            // La que vence primero, que incluye a las vencidas.
            let oldest = entries.iter().min_by_key(|(_, (_, until))| *until);
            if let Some(oldest) = oldest.map(|(key, _)| *key) {
                entries.remove(&oldest);
            }
        }
        entries.insert(key, (value, until));
    }
}

/// La ficha que devuelve un servidor OAuth y cuánto se la puede usar: hasta un minuto antes de que venza.
pub fn access_token(reply: &Reply, server: &str, service: &str) -> Result<(String, Duration)> {
    let data: Value = serde_json::from_str(&reply.text()).map_err(|_| {
        anyhow!(
            "{server} token endpoint returned a non-JSON response (HTTP {}).",
            reply.status
        )
    })?;
    let token = js::first([&data["access_token"]]);
    if token.is_empty() {
        let why = js::first([&data["error_description"], &data["error"]]);
        let why = if why.is_empty() {
            format!("HTTP {}", reply.status)
        } else {
            js::clip(&why, 400)
        };
        bail!("{service} sign-in failed: {why}");
    }
    let seconds = js::number(data.get("expires_in"));
    let seconds = if seconds.is_nan() || seconds == 0.0 {
        3600.0
    } else {
        // El servidor puede mandar cualquier cosa: más de un día no se la guarda.
        seconds.clamp(0.0, 86_400.0)
    };
    Ok((token, Duration::seconds(seconds as i64 - 60)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_expire_and_never_cross_between_keys() {
        let now = OffsetDateTime::UNIX_EPOCH;
        let cache = Cache::default();
        let key = Key::new(&["a|b", "c"]);
        cache.put(key, 1, now + Duration::seconds(5));
        assert_eq!(cache.get(key, now), Some(1));
        assert_eq!(cache.get(key, now + Duration::seconds(5)), None);
        for other in [
            Key::new(&["a", "b|c"]),
            Key::new(&["a|bc"]),
            Key::new(&["a|bc", ""]),
        ] {
            assert_eq!(cache.get(other, now), None);
        }
    }

    #[test]
    fn it_does_not_grow_forever() {
        let now = OffsetDateTime::UNIX_EPOCH;
        let cache = Cache::default();
        let key = |i: usize| Key::new(&[&i.to_string()]);
        for i in 0..MAX_ENTRIES + 10 {
            cache.put(key(i), i, now + Duration::seconds(i as i64 + 1));
        }
        assert_eq!(cache.0.lock().unwrap().len(), MAX_ENTRIES);
        assert_eq!(cache.get(key(9), now), None);
        assert_eq!(cache.get(key(10), now), Some(10));
        // Renovar una no saca a otra.
        cache.put(key(20), 0, now + Duration::days(1));
        assert_eq!(cache.get(key(10), now), Some(10));
    }

    #[test]
    fn an_absurd_expiry_is_bounded() {
        let left = |expires: &str| {
            let body = format!("{{\"access_token\":\"x\",\"expires_in\":{expires}}}");
            let reply = Reply {
                status: 200,
                body: body.into(),
                ..Reply::default()
            };
            access_token(&reply, "A", "B").unwrap().1.whole_seconds()
        };
        assert_eq!(
            ["1e300", "-5", "null", "\"120\""].map(left),
            [86_340, -60, 3540, 60]
        );
    }
}
