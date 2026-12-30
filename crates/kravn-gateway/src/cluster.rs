//! Estado efímero que varias réplicas tendrían que compartir: contadores de intentos e ingresos con SSO a
//! medio hacer. Espejo de `cluster/shared-store.ts`.
//!
//! Hoy vive en el proceso, que alcanza para una réplica. La versión con Redis todavía no está portada, y
//! `config` no deja arrancar si se la pide.

use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

const SWEEP_EVERY: Duration = Duration::from_secs(30);
const MAX_ENTRIES: usize = 50_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Counter {
    pub count: u64,
    pub remaining: Duration,
}

struct Entry<T> {
    value: T,
    expires: Instant,
}

struct State {
    counters: HashMap<String, Entry<u64>>,
    values: HashMap<String, Entry<String>>,
    swept: Instant,
}

pub struct SharedStore {
    state: Mutex<State>,
}

impl Default for SharedStore {
    fn default() -> Self {
        Self {
            state: Mutex::new(State {
                counters: HashMap::new(),
                values: HashMap::new(),
                swept: Instant::now(),
            }),
        }
    }
}

impl SharedStore {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Suma uno. El primer golpe abre la ventana de tiempo; los siguientes no la estiran.
    pub async fn increment(&self, key: &str, window: Duration) -> Counter {
        self.increment_at(key, window, Instant::now())
    }

    fn increment_at(&self, key: &str, window: Duration, now: Instant) -> Counter {
        let mut state = self.lock();
        state.sweep(now, MAX_ENTRIES);
        let entry = state
            .counters
            .entry(key.to_owned())
            .and_modify(|e| {
                if e.expires <= now {
                    e.value = 0;
                    e.expires = now + window;
                }
            })
            .or_insert(Entry {
                value: 0,
                expires: now + window,
            });
        entry.value += 1;
        Counter {
            count: entry.value,
            remaining: entry.expires - now,
        }
    }

    /// Lee un contador sin sumarle.
    pub async fn peek(&self, key: &str) -> Counter {
        self.peek_at(key, Instant::now())
    }

    fn peek_at(&self, key: &str, now: Instant) -> Counter {
        match self.lock().counters.get(key) {
            Some(e) if e.expires > now => Counter {
                count: e.value,
                remaining: e.expires - now,
            },
            _ => Counter {
                count: 0,
                remaining: Duration::ZERO,
            },
        }
    }

    pub async fn set(&self, key: &str, value: &str, ttl: Duration) {
        let now = Instant::now();
        let mut state = self.lock();
        state.sweep(now, MAX_ENTRIES);
        let value = value.to_owned();
        state.values.insert(
            key.to_owned(),
            Entry {
                value,
                expires: now + ttl,
            },
        );
    }

    /// Lee y borra en un solo paso: de dos lectores a la vez, gana uno.
    pub async fn take(&self, key: &str) -> Option<String> {
        let entry = self.lock().values.remove(key)?;
        (entry.expires > Instant::now()).then_some(entry.value)
    }

    pub async fn remove(&self, key: &str) {
        let mut state = self.lock();
        state.counters.remove(key);
        state.values.remove(key);
    }
}

impl State {
    /// Descarta lo vencido y acota la memoria. Al pasarse del tope se van primero los contadores más bajos:
    /// vaciar todo dejaría que alguien borre los bloqueos reales mandando claves basura.
    fn sweep(&mut self, now: Instant, max: usize) {
        if now.duration_since(self.swept) < SWEEP_EVERY {
            return;
        }
        self.swept = now;
        self.counters.retain(|_, e| e.expires > now);
        self.values.retain(|_, e| e.expires > now);
        evict(&mut self.counters, max, |e| (e.value, e.expires));
        evict(&mut self.values, max, |e| e.expires);
    }
}

fn evict<T, K: Ord>(map: &mut HashMap<String, T>, max: usize, order: impl Fn(&T) -> K) {
    let extra = map.len().saturating_sub(max);
    if extra == 0 {
        return;
    }
    let mut keys: Vec<(K, String)> = map.iter().map(|(k, e)| (order(e), k.clone())).collect();
    keys.sort_unstable();
    for (_, key) in keys.into_iter().take(extra) {
        map.remove(&key);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const WINDOW: Duration = Duration::from_secs(60);

    #[test]
    fn the_window_opens_once_and_does_not_stretch() {
        let store = SharedStore::default();
        let start = Instant::now();
        assert_eq!(store.increment_at("a", WINDOW, start).count, 1);
        let later = start + Duration::from_secs(50);
        let second = store.increment_at("a", WINDOW, later);
        assert_eq!(
            (second.count, second.remaining),
            (2, Duration::from_secs(10))
        );
        assert_eq!(store.peek_at("a", start + WINDOW).count, 0);
        assert_eq!(store.increment_at("a", WINDOW, start + WINDOW).count, 1);
    }

    #[tokio::test]
    async fn a_value_is_taken_only_once() {
        let store = SharedStore::default();
        store.set("k", "v", WINDOW).await;
        assert_eq!(store.take("k").await.as_deref(), Some("v"));
        assert_eq!(store.take("k").await, None);
        store.set("k", "v", Duration::ZERO).await;
        assert_eq!(store.take("k").await, None);
    }

    #[tokio::test]
    async fn removing_clears_a_counter() {
        let store = SharedStore::default();
        store.increment("a", WINDOW).await;
        store.remove("a").await;
        assert_eq!(store.peek("a").await.count, 0);
    }

    #[test]
    fn junk_keys_do_not_push_out_a_real_block() {
        let store = SharedStore::default();
        let now = Instant::now();
        for _ in 0..5 {
            store.increment_at("bloqueado", WINDOW, now);
        }
        for i in 0..10 {
            store.increment_at(&format!("basura{i}"), WINDOW, now);
        }
        store.lock().sweep(now + SWEEP_EVERY, 3);
        assert_eq!(store.lock().counters.len(), 3);
        assert_eq!(store.peek_at("bloqueado", now).count, 5);
    }
}
