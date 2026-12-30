//! Atiende las conexiones. Reemplaza a `axum::serve`, que no pone límite al tiempo que un cliente puede
//! tener una conexión abierta sin terminar de mandar los encabezados.

use axum::extract::ConnectInfo;
use axum::{Extension, Router};
use hyper::server::conn::http1;
use hyper_util::rt::{TokioIo, TokioTimer};
use hyper_util::server::graceful::GracefulShutdown;
use hyper_util::service::TowerToHyperService;
use std::future::Future;
use std::time::Duration;
use tokio::net::TcpListener;

pub struct Limits {
    /// Para mandar los encabezados. Corre también entre pedidos de una misma conexión, así que tiene que
    /// superar los 60 segundos con los que los balanceadores reusan las suyas.
    pub headers: Duration,
    /// Para que terminen los pedidos en curso al apagar.
    pub shutdown: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            headers: Duration::from_secs(75),
            shutdown: Duration::from_secs(10),
        }
    }
}

pub async fn serve(
    listener: TcpListener,
    routes: Router,
    limits: Limits,
    stop: impl Future<Output = ()>,
) {
    let mut http = http1::Builder::new();
    http.timer(TokioTimer::new())
        .header_read_timeout(limits.headers);
    let connections = GracefulShutdown::new();
    let mut stop = std::pin::pin!(stop);
    loop {
        let (stream, peer) = tokio::select! {
            accepted = listener.accept() => match accepted {
                Ok(accepted) => accepted,
                Err(error) => {
                    // Suele ser que no quedan descriptores: se espera a que se cierre alguna conexión.
                    tracing::warn!(%error, "cannot accept a connection");
                    tokio::time::sleep(Duration::from_millis(100)).await;
                    continue;
                }
            },
            () = &mut stop => break,
        };
        let _ = stream.set_nodelay(true);
        let service = routes.clone().layer(Extension(ConnectInfo(peer)));
        let connection =
            http.serve_connection(TokioIo::new(stream), TowerToHyperService::new(service));
        let connection = connections.watch(connection);
        tokio::spawn(async move {
            if let Err(error) = connection.await {
                tracing::debug!(%error, "connection closed with an error");
            }
        });
    }
    drop(listener);
    if tokio::time::timeout(limits.shutdown, connections.shutdown())
        .await
        .is_err()
    {
        tracing::warn!("some requests did not finish before the shutdown limit");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::routing::get;
    use std::net::SocketAddr;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpStream;
    use tokio::sync::oneshot;

    async fn start(
        headers: Duration,
    ) -> (SocketAddr, oneshot::Sender<()>, tokio::task::JoinHandle<()>) {
        let slow = || async {
            tokio::time::sleep(Duration::from_millis(200)).await;
            "listo"
        };
        let peer =
            |ConnectInfo(peer): ConnectInfo<SocketAddr>| async move { peer.ip().to_string() };
        let routes = Router::new()
            .route("/", get(peer))
            .route("/lento", get(slow));
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let (stop, stopped) = oneshot::channel::<()>();
        let limits = Limits {
            headers,
            shutdown: Duration::from_secs(5),
        };
        let server = tokio::spawn(serve(listener, routes, limits, async {
            let _ = stopped.await;
        }));
        (address, stop, server)
    }

    /// Manda el texto y lee hasta que el servidor cierre.
    async fn talk(address: SocketAddr, text: &str) -> String {
        let mut stream = TcpStream::connect(address).await.unwrap();
        stream.write_all(text.as_bytes()).await.unwrap();
        let mut out = String::new();
        let read = stream.read_to_string(&mut out);
        tokio::time::timeout(Duration::from_secs(5), read)
            .await
            .expect("el servidor cierra la conexión")
            .unwrap();
        out
    }

    #[tokio::test]
    async fn unfinished_headers_are_cut_off() {
        let (address, _stop, _) = start(Duration::from_millis(100)).await;
        let answer = talk(address, "GET / HTTP/1.1\r\nHost: x\r\n").await;
        assert!(!answer.contains("200 OK"), "{answer}");
    }

    #[tokio::test]
    async fn each_request_knows_its_peer() {
        let (address, _stop, _) = start(Duration::from_secs(5)).await;
        let answer = talk(
            address,
            "GET / HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n",
        )
        .await;
        assert!(answer.ends_with("127.0.0.1"), "{answer}");
    }

    #[tokio::test]
    async fn stopping_lets_the_current_request_finish() {
        let (address, stop, server) = start(Duration::from_secs(5)).await;
        let request =
            tokio::spawn(
                async move { talk(address, "GET /lento HTTP/1.1\r\nHost: x\r\n\r\n").await },
            );
        tokio::time::sleep(Duration::from_millis(50)).await;
        stop.send(()).unwrap();
        assert!(request.await.unwrap().ends_with("listo"));
        server.await.unwrap();
    }
}
