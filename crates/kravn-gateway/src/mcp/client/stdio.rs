//! El transporte «stdio»: el servidor es un programa que corre en esta máquina, y cada mensaje es una línea.

use super::pending::{Closed, Pending};
use super::{request, Channel, MAX_MESSAGE};
use crate::db::servers::Server;
use anyhow::{Context, Result};
use async_trait::async_trait;
use futures_util::StreamExt;
use serde_json::{json, Value};
use std::process::Stdio as Pipe;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::AsyncWriteExt;
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::sync::{mpsc, Mutex};
use tokio_util::codec::{FramedRead, LinesCodec};

/// Lo que se le pasa del entorno del gateway. Nada más: ahí están el secreto y la dirección de la base.
const INHERITED: &[&str] = &["PATH", "HOME", "LANG", "LOGNAME", "SHELL", "TERM", "USER"];
/// Variables con las que se podría cargar otro código en el programa, o cambiar cuál se ejecuta.
const DANGEROUS: &[&str] = &[
    "PATH",
    "NODE_OPTIONS",
    "LD_PRELOAD",
    "LD_LIBRARY_PATH",
    "LD_AUDIT",
    "DYLD_INSERT_LIBRARIES",
    "DYLD_LIBRARY_PATH",
    "BASH_ENV",
    "ENV",
    "IFS",
    "PYTHONSTARTUP",
    "PERL5OPT",
];
/// Cuánto se espera a que el programa termine solo.
const FAREWELL: Duration = Duration::from_secs(2);

pub struct Stdio {
    link: Arc<Link>,
    child: Mutex<Child>,
}

struct Link {
    /// Las líneas las escribe una tarea aparte: así, dejar de esperar un pedido no puede cortar una por la
    /// mitad. `None` cuando se le cerró la entrada al programa, que es cómo se le pide que termine.
    input: Mutex<Option<mpsc::Sender<String>>>,
    pending: Pending,
}

impl Link {
    async fn send(&self, message: &Value) -> Result<()> {
        let input = self.input.lock().await.clone().ok_or(Closed)?;
        let sent = input.send(format!("{message}\n")).await;
        Ok(sent.map_err(|_| Closed)?)
    }

    async fn listen(self: Arc<Self>, output: ChildStdout) {
        let codec = LinesCodec::new_with_max_length(MAX_MESSAGE);
        let mut lines = FramedRead::new(output, codec);
        while let Some(line) = lines.next().await {
            // Muchos programas escriben avisos en la salida: lo que no es un mensaje se ignora.
            let Ok(message) = line.map(|l| serde_json::from_str(&l)) else {
                break;
            };
            let Ok(message) = message else { continue };
            if let Some(reply) = self.pending.receive(message) {
                if self.send(&reply).await.is_err() {
                    break;
                }
            }
        }
        self.pending.close();
    }
}

async fn write(mut input: ChildStdin, mut lines: mpsc::Receiver<String>) {
    while let Some(line) = lines.recv().await {
        if input.write_all(line.as_bytes()).await.is_err() {
            return;
        }
    }
}

fn environment(server: &Server) -> Vec<(String, String)> {
    let own = server
        .env
        .iter()
        .filter(|(name, _)| !DANGEROUS.contains(&name.as_str()))
        .map(|(name, value)| (name.clone(), value.as_str().unwrap_or_default().to_owned()));
    let mut out: Vec<(String, String)> = INHERITED
        .iter()
        .filter_map(|name| Some((name.to_string(), std::env::var(name).ok()?)))
        .collect();
    for (name, default) in [
        ("PATH", "/usr/local/bin:/usr/bin:/bin"),
        ("HOME", "/tmp"),
        ("LANG", "C.UTF-8"),
    ] {
        if !out.iter().any(|(n, _)| n == name) {
            out.push((name.into(), default.into()));
        }
    }
    out.extend(own);
    out
}

impl Stdio {
    pub fn start(server: &Server) -> Result<Self> {
        let mut child = Command::new(&server.command)
            .args(&server.args)
            .env_clear()
            .envs(environment(server))
            .stdin(Pipe::piped())
            .stdout(Pipe::piped())
            // Sus avisos quedan en el log del gateway.
            .stderr(Pipe::inherit())
            .kill_on_drop(true)
            .spawn()
            .with_context(|| format!("cannot start '{}'", server.command))?;
        let input = child.stdin.take().context("the program has no input")?;
        let output = child.stdout.take().context("the program has no output")?;
        let (send, lines) = mpsc::channel(64);
        tokio::spawn(write(input, lines));
        let link = Arc::new(Link {
            input: Mutex::new(Some(send)),
            pending: Pending::default(),
        });
        tokio::spawn(link.clone().listen(output));
        Ok(Self {
            link,
            child: Mutex::new(child),
        })
    }
}

#[async_trait]
impl Channel for Stdio {
    async fn request(&self, method: &str, params: Value) -> Result<Value> {
        let ticket = self.link.pending.open()?;
        self.link.send(&request(ticket.id, method, &params)).await?;
        ticket.wait().await
    }

    async fn notify(&self, method: &str) -> Result<()> {
        let message = json!({ "jsonrpc": "2.0", "method": method });
        self.link.send(&message).await
    }

    fn closed(&self) -> bool {
        self.link.pending.closed()
    }

    async fn close(&self) {
        self.link.pending.close();
        *self.link.input.lock().await = None;
        let mut child = self.child.lock().await;
        if tokio::time::timeout(FAREWELL, child.wait()).await.is_err() {
            let _ = child.kill().await;
        }
    }
}
