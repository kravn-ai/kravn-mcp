//! Con un Redis de verdad, en `KRAVN_TEST_REDIS`. Sin esa variable solo corren las que no lo necesitan.

use crate::auth::rate_limit::RateLimiter;
use crate::cluster::SharedStore;
use crate::config;
use crate::crypto::new_id;
use rcgen::{BasicConstraints, CertificateParams, IsCa, Issuer, KeyPair};
use rustls::pki_types::PrivatePkcs8KeyDer;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::io::{copy_bidirectional, AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::watch;
use tokio::time::sleep;
use tokio_rustls::TlsAcceptor;

const WINDOW: Duration = Duration::from_secs(60);

fn server() -> Option<config::Redis> {
    let url = std::env::var("KRAVN_TEST_REDIS").ok()?;
    Some(config::Redis::parse(&url).unwrap().unwrap())
}

async fn replica(server: &config::Redis) -> SharedStore {
    let store = SharedStore::open(Some(server.clone()), None).await.unwrap();
    assert!(store.redis.as_ref().unwrap().link.borrow().is_some());
    store
}

fn connected(store: &SharedStore) -> bool {
    store.redis.as_ref().unwrap().link.borrow().is_some()
}

async fn until(what: impl Fn() -> bool) {
    for _ in 0..200 {
        if what() {
            return;
        }
        sleep(Duration::from_millis(50)).await;
    }
    panic!("no pasó en diez segundos");
}

#[tokio::test]
async fn two_replicas_count_the_same_attempts() {
    let Some(server) = server() else { return };
    let (a, b) = (replica(&server).await, replica(&server).await);
    let key = new_id();
    let (a, b) = (
        RateLimiter::new(Arc::new(a), "login"),
        RateLimiter::new(Arc::new(b), "login"),
    );
    for limiter in [&a, &b, &a] {
        assert_eq!(b.blocked_for(&key, 3).await, None);
        limiter.record_failure(&key, 60).await;
    }
    let wait = b.blocked_for(&key, 3).await.unwrap();
    assert!((58..=60).contains(&wait), "{wait}");
    assert_eq!(b.blocked_for("otra", 3).await, None);
    b.clear(&key).await;
    assert_eq!(a.blocked_for(&key, 3).await, None);
}

#[tokio::test]
async fn the_window_does_not_stretch_and_ends() {
    let Some(server) = server() else { return };
    let store = replica(&server).await;
    let (key, window) = (new_id(), Duration::from_millis(600));
    assert_eq!(store.increment(&key, window).await.count, 1);
    sleep(Duration::from_millis(300)).await;
    let second = store.increment(&key, window).await;
    assert_eq!(second.count, 2);
    assert!(second.remaining <= Duration::from_millis(300));
    sleep(Duration::from_millis(400)).await;
    assert_eq!(store.peek(&key).await.count, 0);
    assert_eq!(store.increment(&key, window).await.count, 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn among_many_at_once_only_one_wins() {
    let Some(server) = server() else { return };
    let stores = [
        Arc::new(replica(&server).await),
        Arc::new(replica(&server).await),
    ];
    let key = new_id();
    let race = |put: bool| {
        let tasks: Vec<_> = (0..40)
            .map(|i| {
                let (store, key) = (stores[i % 2].clone(), key.clone());
                tokio::spawn(async move {
                    match put {
                        true => store.put_if_absent(&key, "v", WINDOW).await.unwrap(),
                        false => store.take(&key).await.is_some(),
                    }
                })
            })
            .collect();
        async move {
            let mut won = 0;
            for task in tasks {
                won += usize::from(task.await.unwrap());
            }
            won
        }
    };
    assert_eq!(race(true).await, 1);
    assert_eq!(race(false).await, 1);

    let hits = (0..40).map(|i| {
        let (store, key) = (stores[i % 2].clone(), format!("{key}:n"));
        async move { store.increment(&key, WINDOW).await.count }
    });
    let mut counts = futures_util::future::join_all(hits).await;
    counts.sort_unstable();
    assert_eq!(counts, (1..=40).collect::<Vec<u64>>());
}

#[tokio::test]
async fn a_value_crosses_replicas_and_expires() {
    let Some(server) = server() else { return };
    let (a, b) = (replica(&server).await, replica(&server).await);
    let key = new_id();
    a.set(&key, "ñandú", WINDOW).await;
    assert_eq!(b.take(&key).await.as_deref(), Some("ñandú"));
    assert_eq!(a.take(&key).await, None);
    a.set(&key, "v", Duration::from_millis(100)).await;
    sleep(Duration::from_millis(200)).await;
    assert_eq!(b.take(&key).await, None);
}

/// Un intermediario delante de Redis, para cortarlo o colgarlo.
#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Open,
    /// Corta lo que hay y no deja entrar a nadie.
    Down,
    /// Deja la conexión abierta, pero no pasa nada.
    Hung,
}

async fn proxy(to: &config::Redis) -> (config::Redis, watch::Sender<Mode>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let (control, mode) = watch::channel(Mode::Open);
    let target = (to.host.clone(), to.port);
    tokio::spawn(async move {
        while let Ok((mut client, _)) = listener.accept().await {
            let (mut mode, target) = (mode.clone(), target.clone());
            tokio::spawn(async move {
                if *mode.borrow() == Mode::Down {
                    return;
                }
                let mut server = TcpStream::connect(target).await.unwrap();
                loop {
                    let now = *mode.borrow_and_update();
                    match now {
                        Mode::Down => return,
                        Mode::Hung => mode.changed().await.unwrap(),
                        Mode::Open => tokio::select! {
                            _ = copy_bidirectional(&mut client, &mut server) => return,
                            changed = mode.changed() => changed.unwrap(),
                        },
                    }
                }
            });
        }
    });
    let mut server = to.clone();
    (server.host, server.port) = ("127.0.0.1".into(), port);
    (server, control)
}

#[tokio::test]
async fn an_outage_keeps_the_limits_and_refuses_what_must_happen_once() {
    let Some(server) = server() else { return };
    let (server, control) = proxy(&server).await;
    let store = replica(&server).await;
    let key = new_id();
    control.send_replace(Mode::Down);
    until(|| !connected(&store)).await;
    let start = Instant::now();
    for count in 1..=3 {
        assert_eq!(store.increment(&key, WINDOW).await.count, count);
    }
    assert_eq!(store.peek(&key).await.count, 3);
    assert!(store.put_if_absent(&key, "v", WINDOW).await.is_err());
    let pending = new_id();
    store.set(&pending, "ingreso", WINDOW).await;
    assert!(start.elapsed() < Duration::from_millis(500));

    control.send_replace(Mode::Open);
    until(|| connected(&store)).await;
    // Lo que se guardó durante la caída sigue sirviendo, una vez.
    assert_eq!(store.take(&pending).await.as_deref(), Some("ingreso"));
    assert_eq!(store.take(&pending).await, None);
    assert!(store.put_if_absent(&key, "v", WINDOW).await.unwrap());
}

#[tokio::test]
async fn a_server_that_hangs_delays_only_one_request() {
    let Some(server) = server() else { return };
    let (server, control) = proxy(&server).await;
    let store = replica(&server).await;
    control.send_replace(Mode::Hung);
    let (key, start) = (new_id(), Instant::now());
    // El pedido pudo llegar a Redis: la copia de la memoria no tiene que valer una segunda vez.
    store.set(&key, "v", WINDOW).await;
    assert!(start.elapsed() < Duration::from_millis(1500));
    until(|| !connected(&store)).await;
    let start = Instant::now();
    for _ in 0..20 {
        store.increment(&key, WINDOW).await;
    }
    assert!(start.elapsed() < Duration::from_millis(200));
    control.send_replace(Mode::Open);
    until(|| connected(&store)).await;
    assert_eq!(store.take(&key).await.as_deref(), Some("v"));
    assert_eq!(store.take(&key).await, None);
}

#[tokio::test]
async fn it_starts_without_redis_and_connects_later() {
    let free = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = free.local_addr().unwrap().port();
    drop(free);
    let gone = config::Redis::parse(&format!("redis://127.0.0.1:{port}")).unwrap();
    let store = SharedStore::open(gone, None).await.unwrap();
    assert_eq!(store.increment("a", WINDOW).await.count, 1);
    assert!(store.put_if_absent("a", "v", WINDOW).await.is_err());
    // Aparece uno que contesta a todo que sí.
    let listener = TcpListener::bind(("127.0.0.1", port)).await.unwrap();
    tokio::spawn(async move {
        loop {
            let (mut client, _) = listener.accept().await.unwrap();
            tokio::spawn(async move {
                let mut asked = [0; 4096];
                while let Ok(read @ 1..) = client.read(&mut asked).await {
                    let commands = asked[..read].iter().filter(|b| **b == b'*').count();
                    let _ = client
                        .write_all("+OK\r\n".repeat(commands).as_bytes())
                        .await;
                }
            });
        }
    });
    until(|| connected(&store)).await;
}

async fn acl(server: &config::Redis, args: &[&str]) {
    let client = redis::Client::open((server.host.as_str(), server.port)).unwrap();
    let mut admin = client.get_multiplexed_async_connection().await.unwrap();
    let mut acl = redis::cmd("ACL");
    acl.arg(args).query_async::<()>(&mut admin).await.unwrap();
}

/// Un comando rechazado (sin permiso, sin memoria, de solo lectura) es lo mismo que una caída.
#[tokio::test]
async fn a_refused_command_is_not_taken_as_done() {
    let Some(mut server) = server() else { return };
    let user = format!("kravn-{}", new_id());
    let rules = ["on", "nopass", "~*", "+ping", "+select", "+client"];
    acl(&server, &[&["SETUSER", user.as_str()][..], &rules].concat()).await;
    server.username = Some(user.clone());
    server.password = Some(config::Hidden("cualquiera".into()));
    for refused in 0..5 {
        let (store, key) = (replica(&server).await, new_id());
        match refused {
            0 => store.set(&key, "v", WINDOW).await,
            1 => assert!(store.put_if_absent(&key, "v", WINDOW).await.is_err()),
            2 => assert_eq!(store.increment(&key, WINDOW).await.count, 1),
            3 => assert_eq!(store.peek(&key).await.count, 0),
            _ => assert_eq!(store.take(&key).await, None),
        }
        until(|| !connected(&store)).await;
        if refused == 0 {
            assert_eq!(store.take(&key).await.as_deref(), Some("v"));
        }
    }
    acl(&server, &["DELUSER", &user]).await;
}

/// Un usuario con clave, sobre TLS y con una autoridad propia.
#[tokio::test]
async fn it_logs_in_over_tls() {
    let Some(plain) = server() else { return };
    let user = format!("kravn-{}", new_id());
    let password = "clave con/símbolos@:";
    let secret = format!(">{password}");
    let rules = ["on", &secret, "~kravn:*", "+@all", "-@admin"];
    acl(&plain, &[&["SETUSER", user.as_str()][..], &rules].concat()).await;

    let ca_key = KeyPair::generate().unwrap();
    let mut ca = CertificateParams::default();
    ca.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    let ca_pem = ca.self_signed(&ca_key).unwrap().pem();
    let key = KeyPair::generate().unwrap();
    let leaf = CertificateParams::new(vec!["localhost".into()]).unwrap();
    let leaf = leaf.signed_by(&key, &Issuer::new(ca, &ca_key)).unwrap();
    let tls = rustls::ServerConfig::builder_with_provider(crate::tls::provider())
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(
            vec![leaf.der().clone()],
            PrivatePkcs8KeyDer::from(key.serialize_der()).into(),
        )
        .unwrap();
    let acceptor = TlsAcceptor::from(Arc::new(tls));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let target = (plain.host.clone(), plain.port);
    tokio::spawn(async move {
        loop {
            let (client, _) = listener.accept().await.unwrap();
            let Ok(mut client) = acceptor.accept(client).await else {
                continue;
            };
            let mut server = TcpStream::connect(target.clone()).await.unwrap();
            tokio::spawn(async move { copy_bidirectional(&mut client, &mut server).await });
        }
    });

    let open = |password: &str, ca: Option<String>| {
        let password: String = url::form_urlencoded::byte_serialize(password.as_bytes()).collect();
        let password = password.replace('+', "%20");
        let url = format!("rediss://{user}:{password}@localhost:{port}/0");
        let server = config::Redis::parse(&url).unwrap();
        async move { SharedStore::open(server, ca.as_deref()).await.unwrap() }
    };
    let store = open(password, Some(ca_pem.clone())).await;
    assert!(connected(&store));
    assert!(store.put_if_absent(&new_id(), "v", WINDOW).await.unwrap());
    assert!(!connected(&open("otra", Some(ca_pem)).await));
    // Sin la autoridad propia, el certificado no se acepta.
    assert!(!connected(&open(password, None).await));
    acl(&plain, &["DELUSER", &user]).await;
}
