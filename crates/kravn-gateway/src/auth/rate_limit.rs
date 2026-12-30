//! Freno a los intentos de adivinar contraseñas. Espejo de `auth/rate-limit.ts`.
//!
//! Cuenta solo los fallos, en una ventana fija. Al llegar al tope la clave queda bloqueada hasta que la
//! ventana termina.

use crate::cluster::SharedStore;
use std::sync::Arc;
use std::time::Duration;

pub struct RateLimiter {
    store: Arc<SharedStore>,
    /// Separa los contadores de cada uso: el registro no gasta los intentos del ingreso.
    namespace: &'static str,
}

impl RateLimiter {
    pub fn new(store: Arc<SharedStore>, namespace: &'static str) -> Self {
        Self { store, namespace }
    }

    fn key(&self, key: &str) -> String {
        format!("rl:{}:{key}", self.namespace)
    }

    /// Segundos que faltan para poder intentar de nuevo, o `None` si no está bloqueada.
    pub async fn blocked_for(&self, key: &str, max: u64) -> Option<u64> {
        let counter = self.store.peek(&self.key(key)).await;
        let seconds = counter.remaining.as_millis().div_ceil(1000) as u64;
        (counter.count >= max && seconds > 0).then_some(seconds)
    }

    pub async fn record_failure(&self, key: &str, window_seconds: u64) {
        let window = Duration::from_secs(window_seconds);
        self.store.increment(&self.key(key), window).await;
    }

    pub async fn clear(&self, key: &str) {
        self.store.remove(&self.key(key)).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn it_blocks_at_the_limit_and_a_success_clears_it() {
        let limiter = RateLimiter::new(Arc::default(), "login");
        for _ in 0..2 {
            limiter.record_failure("ip:1", 60).await;
        }
        assert_eq!(limiter.blocked_for("ip:1", 3).await, None);
        limiter.record_failure("ip:1", 60).await;
        assert_eq!(limiter.blocked_for("ip:1", 3).await, Some(60));
        assert_eq!(limiter.blocked_for("ip:2", 3).await, None);
        limiter.clear("ip:1").await;
        assert_eq!(limiter.blocked_for("ip:1", 3).await, None);
    }

    #[tokio::test]
    async fn each_namespace_counts_apart() {
        let store = Arc::<SharedStore>::default();
        let login = RateLimiter::new(store.clone(), "login");
        let oauth = RateLimiter::new(store, "oauth");
        login.record_failure("ip:1", 60).await;
        assert!(login.blocked_for("ip:1", 1).await.is_some());
        assert!(oauth.blocked_for("ip:1", 1).await.is_none());
    }
}
