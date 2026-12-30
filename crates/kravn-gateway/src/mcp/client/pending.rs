//! Los pedidos que esperan respuesta, para los transportes donde las respuestas llegan por otro lado.

use super::{answer, outcome};
use anyhow::Result;
use serde_json::Value;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use tokio::sync::oneshot;

/// La conexión se cortó con el pedido en curso.
#[derive(Debug)]
pub struct Closed;

impl std::fmt::Display for Closed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("MCP error -32000: Connection closed")
    }
}

impl std::error::Error for Closed {}

type Waiting = HashMap<u64, oneshot::Sender<Result<Value>>>;

pub struct Pending {
    next: AtomicU64,
    /// `None` cuando la conexión se cortó.
    waiting: Mutex<Option<Waiting>>,
}

impl Default for Pending {
    fn default() -> Self {
        Self {
            next: AtomicU64::new(0),
            waiting: Mutex::new(Some(HashMap::new())),
        }
    }
}

/// Un pedido en espera. Al soltarlo deja de esperarse.
pub struct Ticket<'a> {
    pub id: u64,
    owner: &'a Pending,
    answer: oneshot::Receiver<Result<Value>>,
}

impl Ticket<'_> {
    pub async fn wait(mut self) -> Result<Value> {
        (&mut self.answer)
            .await
            .unwrap_or_else(|_| Err(Closed.into()))
    }
}

impl Drop for Ticket<'_> {
    fn drop(&mut self) {
        if let Some(waiting) = self.owner.lock().as_mut() {
            waiting.remove(&self.id);
        }
    }
}

impl Pending {
    fn lock(&self) -> std::sync::MutexGuard<'_, Option<Waiting>> {
        self.waiting.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn open(&self) -> Result<Ticket<'_>> {
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let (send, answer) = oneshot::channel();
        self.lock().as_mut().ok_or(Closed)?.insert(id, send);
        Ok(Ticket {
            id,
            owner: self,
            answer,
        })
    }

    /// Reparte lo que llegó. Devuelve lo que hay que contestar, si era un pedido del servidor.
    pub fn receive(&self, mut message: Value) -> Option<Value> {
        if let Some(reply) = answer(&message) {
            return Some(reply);
        }
        let id = message.get("id").and_then(Value::as_u64)?;
        let waiting = self.lock().as_mut().and_then(|w| w.remove(&id))?;
        // Falla si ya nadie espera.
        let _ = waiting.send(outcome(&mut message, id)?);
        None
    }

    pub fn close(&self) {
        *self.lock() = None;
    }

    pub fn closed(&self) -> bool {
        self.lock().is_none()
    }
}
