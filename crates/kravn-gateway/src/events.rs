//! Avisos para las pantallas abiertas: algo cambió, volvé a pedirlo. Espejo de `events/bus.ts`.
//!
//! Cada réplica avisa solo a quienes están conectados a ella.

use tokio::sync::broadcast::{self, Receiver, Sender};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Change {
    /// Servidores, herramientas o plugins.
    Registry,
    /// Se pidió o se resolvió una aprobación.
    Approvals,
}

impl Change {
    pub fn name(self) -> &'static str {
        match self {
            Self::Registry => "registry",
            Self::Approvals => "approvals",
        }
    }
}

pub struct Events(Sender<Change>);

impl Default for Events {
    fn default() -> Self {
        Self(broadcast::channel(64).0)
    }
}

impl Events {
    pub fn fire(&self, change: Change) {
        // Sin nadie mirando, no hay a quién avisar.
        let _ = self.0.send(change);
    }

    pub fn follow(&self) -> Receiver<Change> {
        self.0.subscribe()
    }
}
