//! El estado compartido en un servidor que habla el protocolo de Redis.
//!
//! Un vigilante mantiene la conexión: la abre, se entera si se corta y la vuelve a abrir. Los pedidos usan la
//! que haya. Si no hay, o si un comando falla, siguen sin Redis en vez de esperarlo: una caída no puede
//! demorar cada ingreso.

use super::Counter;
use crate::config::{self, Hidden};
use crate::tls;
use ::redis::aio::MultiplexedConnection;
use ::redis::{
    cmd, pipe, AsyncConnectionConfig, FromRedisValue, Pipeline, RedisConnectionInfo, RedisResult,
};
use anyhow::{Context, Result};
use rustls::pki_types::ServerName;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpStream;
use tokio::sync::{watch, Notify};
use tokio::task::AbortHandle;
use tokio::time::{sleep, timeout};
use tokio_rustls::TlsConnector;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
/// Lo más que un pedido espera a Redis.
const COMMAND_TIMEOUT: Duration = Duration::from_secs(1);
/// Cuánto se deja de usar un servidor que contestó mal o tarde.
const COOLDOWN: Duration = Duration::from_secs(3);

/// Lo primero que se espera para volver a conectar. Crece con cada intento fallido.
const RETRY: Duration = Duration::from_millis(200);

/// Los mismos nombres que el TS: durante una actualización conviven réplicas de los dos.
const PREFIX: &str = "kravn:";

/// Suma y pone el vencimiento en un solo paso. Separados, un corte en el medio dejaría un contador eterno.
const INCREMENT: &str = "local c = redis.call('INCR', KEYS[1])
if c == 1 then redis.call('PEXPIRE', KEYS[1], ARGV[1]) end
return {c, redis.call('PTTL', KEYS[1])}";

pub struct Redis {
    link: watch::Receiver<Option<MultiplexedConnection>>,
    trouble: Arc<Notify>,
    watcher: AbortHandle,
}

impl Drop for Redis {
    fn drop(&mut self) {
        self.watcher.abort();
    }
}

impl Redis {
    /// Espera un momento a la primera conexión, para que los primeros pedidos ya la tengan.
    pub async fn connect(server: config::Redis, extra_ca: Option<&str>) -> Result<Self> {
        let tls = server.tls.then(|| tls::public_and(extra_ca)).transpose()?;
        let (publish, mut link) = watch::channel(None);
        let trouble = Arc::new(Notify::new());
        let watcher = Watcher {
            server,
            tls: tls.map(|config| TlsConnector::from(Arc::new(config))),
            publish,
            trouble: trouble.clone(),
        };
        let watcher = tokio::spawn(watcher.run()).abort_handle();
        let _ = timeout(COMMAND_TIMEOUT, link.wait_for(Option::is_some)).await;
        Ok(Self {
            link,
            trouble,
            watcher,
        })
    }

    /// El resultado, o vacío si Redis no está o falló.
    async fn run<T: FromRedisValue>(&self, commands: &Pipeline) -> Option<T> {
        let mut connection = self.link.borrow().clone()?;
        match commands.query_async(&mut connection).await {
            Ok(done) => Some(done),
            Err(error) => {
                tracing::debug!(%error, "shared store: command failed");
                // Solo le importa al vigilante si está cuidando una conexión, no si ya la está cambiando.
                self.trouble.notify_waiters();
                None
            }
        }
    }

    pub async fn increment(&self, key: &str, window: Duration) -> Option<Counter> {
        let mut commands = pipe();
        commands
            .cmd("EVAL")
            .arg(INCREMENT)
            .arg(1)
            .arg(name(key))
            .arg(millis(window));
        let ((count, left),): ((u64, i64),) = self.run(&commands).await?;
        Some(Counter {
            count,
            remaining: remaining(left).unwrap_or(window),
        })
    }

    pub async fn peek(&self, key: &str) -> Option<Counter> {
        // Sin `MULTI`: si la clave vence entre los dos, la ventana terminó y da lo mismo. Además redis-rs falla
        // al contar las respuestas cuando el servidor rechaza el propio `MULTI`.
        let mut commands = pipe();
        commands.cmd("GET").arg(name(key));
        commands.cmd("PTTL").arg(name(key));
        let (count, left): (Option<u64>, i64) = self.run(&commands).await?;
        Some(Counter {
            count: count.unwrap_or(0),
            remaining: remaining(left).unwrap_or_default(),
        })
    }

    pub async fn set(&self, key: &str, value: &str, ttl: Duration) -> Option<()> {
        let mut commands = pipe();
        let set = commands.cmd("SET").arg(name(key)).arg(value);
        set.arg("PX").arg(millis(ttl)).ignore();
        self.run(&commands).await
    }

    pub async fn put_if_absent(&self, key: &str, value: &str, ttl: Duration) -> Option<bool> {
        let mut commands = pipe();
        let set = commands.cmd("SET").arg(name(key)).arg(value);
        set.arg("PX").arg(millis(ttl)).arg("NX");
        // Contesta `OK`, o nulo si ya había un valor.
        let (stored,): (Option<String>,) = self.run(&commands).await?;
        Some(stored.is_some())
    }

    pub async fn take(&self, key: &str) -> Option<String> {
        let mut commands = pipe();
        commands.cmd("GETDEL").arg(name(key));
        let (value,): (Option<String>,) = self.run(&commands).await?;
        value
    }

    pub async fn remove(&self, key: &str) -> Option<()> {
        let mut commands = pipe();
        commands.cmd("DEL").arg(name(key)).ignore();
        self.run(&commands).await
    }
}

fn name(key: &str) -> String {
    format!("{PREFIX}{key}")
}

/// Redis no acepta un vencimiento de cero.
fn millis(time: Duration) -> u64 {
    (time.as_millis() as u64).max(1)
}

/// `PTTL` da un número negativo si la clave no está o no vence.
fn remaining(left: i64) -> Option<Duration> {
    let left = u64::try_from(left).ok().filter(|ms| *ms > 0)?;
    Some(Duration::from_millis(left))
}

struct Watcher {
    server: config::Redis,
    tls: Option<TlsConnector>,
    publish: watch::Sender<Option<MultiplexedConnection>>,
    trouble: Arc<Notify>,
}

/// Mueve los datos de una conexión. Termina cuando se corta.
type Driver = Pin<Box<dyn Future<Output = ()> + Send>>;

trait Stream: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> Stream for T {}

impl Watcher {
    async fn run(self) {
        let (mut failures, mut down) = (0, false);
        loop {
            let opened = timeout(CONNECT_TIMEOUT, self.open()).await;
            let (wait, error) = match opened.context("it took too long").flatten() {
                Ok((connection, driver)) => {
                    if down {
                        tracing::info!("shared store: connected again");
                    }
                    (failures, down) = (0, false);
                    self.publish.send_replace(Some(connection));
                    let end = tokio::select! {
                        () = driver => (RETRY, "the connection was closed".to_owned()),
                        () = self.trouble.notified() => (COOLDOWN, "a command failed or took too long".to_owned()),
                    };
                    self.publish.send_replace(None);
                    end
                }
                Err(error) => {
                    failures += 1;
                    let wait = RETRY * failures;
                    (wait.min(COOLDOWN), format!("{error:#}"))
                }
            };
            // Una línea al caerse y otra al volver: los intentos del medio no agregan nada.
            if !down {
                tracing::warn!(
                    error,
                    "shared store degraded to per-process memory (Redis/Dragonfly unreachable)"
                );
            }
            down = true;
            sleep(wait).await;
        }
    }

    /// Una conexión que ya contestó.
    async fn open(&self) -> Result<(MultiplexedConnection, Driver)> {
        let config::Redis { host, port, .. } = &self.server;
        let tcp = TcpStream::connect((host.as_str(), *port)).await?;
        tcp.set_nodelay(true)?;
        let stream: Box<dyn Stream> = match &self.tls {
            Some(tls) => Box::new(
                tls.connect(ServerName::try_from(host.clone())?, tcp)
                    .await?,
            ),
            None => Box::new(tcp),
        };
        let mut login = RedisConnectionInfo::default().set_db(self.server.db);
        if let Some(username) = &self.server.username {
            login = login.set_username(username);
        }
        if let Some(Hidden(password)) = &self.server.password {
            login = login.set_password(password);
        }
        let config = AsyncConnectionConfig::new().set_response_timeout(Some(COMMAND_TIMEOUT));
        let opening = MultiplexedConnection::new_with_config(&login, stream, config);
        let (mut connection, driver) = opening.await?;
        let mut driver: Driver = Box::pin(driver);
        let ping = async { cmd("PING").query_async::<()>(&mut connection).await };
        let answered: RedisResult<()> = tokio::select! {
            answered = ping => answered,
            () = &mut driver => anyhow::bail!("the connection was closed"),
        };
        answered?;
        Ok((connection, driver))
    }
}

#[cfg(test)]
mod tests;
