//! Lo que un plugin recuerda entre llamadas: un token, una sesión.

use serde_json::json;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::sync::{Mutex, PoisonError};
use time::OffsetDateTime;

/// Más que esto no se guarda: lo que está más cerca de vencer deja su lugar.
const MAX: usize = 1000;

/// De qué configuración es algo guardado. Es un resumen, para no tener credenciales sueltas en memoria.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Key([u8; 32]);

impl Key {
    /// Van todos los datos de la configuración, credenciales incluidas: dos instancias distintas nunca
    /// comparten. Se separan como JSON para que `a|b` + `c` no sea lo mismo que `a` + `b|c`.
    pub fn new(parts: &[&str]) -> Self {
        Self(Sha256::digest(json!(parts).to_string()).into())
    }
}

pub struct Cache<T>(Mutex<HashMap<Key, (OffsetDateTime, T)>>);

impl<T> Default for Cache<T> {
    fn default() -> Self {
        Self(Mutex::default())
    }
}

impl<T: Clone> Cache<T> {
    pub fn get(&self, key: Key, now: OffsetDateTime) -> Option<T> {
        let entries = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let found = entries.get(&key).filter(|(until, _)| *until > now);
        found.map(|(_, value)| value.clone())
    }

    pub fn put(&self, key: Key, value: T, now: OffsetDateTime, until: OffsetDateTime) {
        let mut entries = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if entries.len() >= MAX && !entries.contains_key(&key) {
            entries.retain(|_, (until, _)| *until > now);
            let next = entries.iter().min_by_key(|(_, (until, _))| *until);
            if let Some(next) = next.map(|(key, _)| *key).filter(|_| entries.len() >= MAX) {
                entries.remove(&next);
            }
        }
        entries.insert(key, (until, value));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use time::Duration;

    const NOW: OffsetDateTime = OffsetDateTime::UNIX_EPOCH;

    #[test]
    fn each_configuration_has_its_own() {
        let cache = Cache::default();
        let until = NOW + Duration::seconds(10);
        cache.put(Key::new(&["a|b", "c"]), 1, NOW, until);
        assert_eq!(cache.get(Key::new(&["a|b", "c"]), NOW), Some(1));
        assert_eq!(cache.get(Key::new(&["a", "b|c"]), NOW), None);
        assert_eq!(cache.get(Key::new(&["a|b", "c"]), until), None);
    }

    #[test]
    fn it_never_grows_past_the_limit() {
        let cache = Cache::default();
        let key = |i: usize| Key::new(&[&i.to_string()]);
        let until = |i: usize| NOW + Duration::seconds(1 + i as i64);
        for i in 0..=MAX {
            cache.put(key(i), i, NOW, until(i));
        }
        assert_eq!(cache.0.lock().unwrap().len(), MAX);
        assert_eq!(cache.get(key(0), NOW), None);
        assert_eq!(cache.get(key(MAX), NOW), Some(MAX));
        // Lo vencido se va entero.
        cache.put(key(0), 0, until(MAX), until(2 * MAX));
        assert_eq!(cache.0.lock().unwrap().len(), 1);
    }
}
