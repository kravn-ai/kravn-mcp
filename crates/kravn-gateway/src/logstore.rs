//! Los últimos sucesos, para la pantalla de registros del panel. Espejo de `logstore.ts`: viven en memoria y
//! se pierden al reiniciar.

use crate::db::now;
use serde::Serialize;
use serde_json::Value;
use std::collections::VecDeque;
use std::sync::Mutex;
use tokio::sync::broadcast;

const CAPACITY: usize = 500;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Level {
    Debug,
    Info,
    Warn,
    Error,
}

#[derive(Debug, Clone, Serialize)]
pub struct Entry {
    pub ts: String,
    pub level: Level,
    pub msg: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub context: Option<Value>,
}

pub struct LogStore {
    recent: Mutex<VecDeque<Entry>>,
    live: broadcast::Sender<Entry>,
}

impl Default for LogStore {
    fn default() -> Self {
        Self {
            recent: Mutex::default(),
            live: broadcast::Sender::new(CAPACITY),
        }
    }
}

impl LogStore {
    pub fn add(&self, level: Level, msg: impl Into<String>, context: Option<Value>) {
        let entry = Entry {
            ts: now(),
            level,
            msg: msg.into(),
            context,
        };
        let mut recent = self.recent.lock().unwrap_or_else(|e| e.into_inner());
        if recent.len() == CAPACITY {
            recent.pop_front();
        }
        recent.push_back(entry.clone());
        // Con el candado puesto: quien se suscribe no puede perder ni repetir un suceso. Falla si no hay
        // nadie mirando.
        let _ = self.live.send(entry);
    }

    pub fn recent(&self, limit: usize) -> Vec<Entry> {
        let recent = self.recent.lock().unwrap_or_else(|e| e.into_inner());
        last(&recent, limit)
    }

    /// Los últimos y, de ahí en adelante, los que vayan llegando.
    pub fn follow(&self, limit: usize) -> (Vec<Entry>, broadcast::Receiver<Entry>) {
        let recent = self.recent.lock().unwrap_or_else(|e| e.into_inner());
        (last(&recent, limit), self.live.subscribe())
    }
}

fn last(entries: &VecDeque<Entry>, limit: usize) -> Vec<Entry> {
    let skip = entries.len().saturating_sub(limit);
    entries.iter().skip(skip).cloned().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_keeps_only_the_latest() {
        let store = LogStore::default();
        for i in 0..CAPACITY + 5 {
            store.add(Level::Info, i.to_string(), None);
        }
        let all = store.recent(usize::MAX);
        assert_eq!((all.len(), all[0].msg.as_str()), (CAPACITY, "5"));
        assert_eq!(store.recent(2)[1].msg, "504");
        assert!(store.recent(0).is_empty());
    }

    #[tokio::test]
    async fn a_follower_gets_the_past_once_and_then_the_new() {
        let store = LogStore::default();
        store.add(Level::Warn, "antes", None);
        let (past, mut live) = store.follow(10);
        store.add(
            Level::Error,
            "después",
            Some(serde_json::json!({ "id": 1 })),
        );
        assert_eq!(past.len(), 1);
        let entry = serde_json::to_value(live.recv().await.unwrap()).unwrap();
        assert_eq!(
            (&entry["level"], &entry["msg"]),
            (&"error".into(), &"después".into())
        );
        assert_eq!(entry["context"]["id"], 1);
        assert!(live.try_recv().is_err());
    }
}
