//! Estado efímero que varias réplicas tienen que compartir: contadores de intentos, ingresos a medio hacer,
//! códigos y tickets. Espejo de `cluster/shared-store.ts`.
//!
//! Sin `KRAVN_REDIS_URL` vive en el proceso, que alcanza para una réplica. Con Redis, si deja de contestar:
//!  - los contadores y lo que se guarda con `set` siguen en la memoria de cada réplica. El freno a los
//!    intentos se afloja (cada réplica cuenta lo suyo) pero no desaparece, y nadie queda sin poder entrar;
//!  - `put_if_absent` falla. Lo que no puede pasar dos veces no se decide sin preguntarles a las demás.

mod redis;

use crate::config;
use anyhow::{Context, Result};
use redis::Redis;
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
    values: HashMap<String, Entry<Saved>>,
    swept: Instant,
}

/// Un valor. Los que valen una sola vez son los últimos en irse si falta lugar.
struct Saved {
    text: String,
    once: bool,
}

/// Por defecto, en la memoria del proceso.
#[derive(Default)]
pub struct SharedStore {
    memory: Memory,
    redis: Option<Redis>,
}

impl SharedStore {
    /// No espera a que Redis conteste: si está caído, Kravn arranca igual y se conecta cuando vuelva.
    pub async fn open(redis: Option<config::Redis>, extra_ca: Option<&str>) -> Result<Self> {
        let redis = match redis {
            Some(server) => Some(Redis::connect(server, extra_ca).await?),
            None => None,
        };
        let kind = match redis {
            Some(_) => "Redis-protocol backend (multi-replica)",
            None => "in-process memory (single-replica)",
        };
        tracing::info!("shared store: {kind}");
        Ok(Self {
            redis,
            memory: Memory::default(),
        })
    }

    /// Suma uno. El primer golpe abre la ventana de tiempo; los siguientes no la estiran.
    pub async fn increment(&self, key: &str, window: Duration) -> Counter {
        if let Some(redis) = &self.redis {
            if let Some(counter) = redis.increment(key, window).await {
                return counter;
            }
        }
        self.memory.increment(key, window, Instant::now())
    }

    /// Lee un contador sin sumarle.
    pub async fn peek(&self, key: &str) -> Counter {
        if let Some(redis) = &self.redis {
            if let Some(counter) = redis.peek(key).await {
                return counter;
            }
        }
        self.memory.peek(key, Instant::now())
    }

    /// Guarda un valor, y pisa el que haya.
    pub async fn set(&self, key: &str, value: &str, ttl: Duration) {
        if let Some(redis) = &self.redis {
            if redis.set(key, value, ttl).await.is_some() {
                return;
            }
        }
        self.memory.set(key, value, ttl, Instant::now());
    }

    /// Guarda un valor solo si no hay otro con esa clave, y dice si lo guardó. Entre todas las réplicas, uno
    /// solo recibe `true`. Un error quiere decir que no se sabe: hay que rechazar el pedido.
    pub async fn put_if_absent(&self, key: &str, value: &str, ttl: Duration) -> Result<bool> {
        match &self.redis {
            Some(redis) => {
                let stored = redis.put_if_absent(key, value, ttl).await;
                stored.context("the shared store is not available")
            }
            None => Ok(self.memory.put_if_absent(key, value, ttl, Instant::now())),
        }
    }

    /// Lee y borra en un solo paso: de dos lectores a la vez, gana uno.
    pub async fn take(&self, key: &str) -> Option<String> {
        // Pudo guardarse acá mientras Redis no contestaba. Se saca de los dos lados: si aquel pedido llegó
        // igual, quedaría otra copia.
        let local = self.memory.take(key, Instant::now());
        match &self.redis {
            Some(redis) => redis.take(key).await.or(local),
            None => local,
        }
    }

    pub async fn remove(&self, key: &str) {
        self.memory.remove(key);
        if let Some(redis) = &self.redis {
            redis.remove(key).await;
        }
    }
}

struct Memory {
    state: Mutex<State>,
}

impl Default for Memory {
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

impl Memory {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn increment(&self, key: &str, window: Duration, now: Instant) -> Counter {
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

    fn peek(&self, key: &str, now: Instant) -> Counter {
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

    fn set(&self, key: &str, value: &str, ttl: Duration, now: Instant) {
        let mut state = self.lock();
        state.sweep(now, MAX_ENTRIES);
        let value = Saved {
            text: value.to_owned(),
            once: false,
        };
        let expires = now + ttl;
        state
            .values
            .insert(key.to_owned(), Entry { value, expires });
    }

    fn put_if_absent(&self, key: &str, value: &str, ttl: Duration, now: Instant) -> bool {
        let mut state = self.lock();
        state.sweep(now, MAX_ENTRIES);
        if state.values.get(key).is_some_and(|e| e.expires > now) {
            return false;
        }
        let value = Saved {
            text: value.to_owned(),
            once: true,
        };
        let expires = now + ttl;
        state
            .values
            .insert(key.to_owned(), Entry { value, expires });
        true
    }

    fn take(&self, key: &str, now: Instant) -> Option<String> {
        let entry = self.lock().values.remove(key)?;
        (entry.expires > now).then_some(entry.value.text)
    }

    fn remove(&self, key: &str) {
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
        evict(&mut self.values, max, |e| (e.value.once, e.expires));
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
        let store = Memory::default();
        let start = Instant::now();
        assert_eq!(store.increment("a", WINDOW, start).count, 1);
        let later = start + Duration::from_secs(50);
        let second = store.increment("a", WINDOW, later);
        assert_eq!(
            (second.count, second.remaining),
            (2, Duration::from_secs(10))
        );
        assert_eq!(store.peek("a", start + WINDOW).count, 0);
        assert_eq!(store.increment("a", WINDOW, start + WINDOW).count, 1);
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
        let store = Memory::default();
        let now = Instant::now();
        for _ in 0..5 {
            store.increment("bloqueado", WINDOW, now);
        }
        for i in 0..10 {
            store.increment(&format!("basura{i}"), WINDOW, now);
        }
        store.lock().sweep(now + SWEEP_EVERY, 3);
        assert_eq!(store.lock().counters.len(), 3);
        assert_eq!(store.peek("bloqueado", now).count, 5);
    }

    #[tokio::test]
    async fn only_one_can_put_a_value_that_is_not_there() {
        let store = SharedStore::default();
        assert!(store.put_if_absent("k", "uno", WINDOW).await.unwrap());
        assert!(!store.put_if_absent("k", "dos", WINDOW).await.unwrap());
        assert_eq!(store.take("k").await.as_deref(), Some("uno"));
        assert!(store
            .put_if_absent("k", "tres", Duration::ZERO)
            .await
            .unwrap());
        assert!(store.put_if_absent("k", "cuatro", WINDOW).await.unwrap());
    }

    #[test]
    fn junk_values_do_not_push_out_what_is_good_only_once() {
        let store = Memory::default();
        let now = Instant::now();
        store.put_if_absent("usado", "", WINDOW, now);
        for i in 0..10 {
            store.set(&format!("basura{i}"), "", WINDOW * 2, now);
        }
        store.lock().sweep(now + SWEEP_EVERY, 3);
        assert!(!store.put_if_absent("usado", "", WINDOW, now));
    }
}
