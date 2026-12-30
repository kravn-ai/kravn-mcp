//! Las conexiones salientes. Espejo de `http/ssrf.ts` y `http/client.ts`.
//!
//! Todo pedido hacia afuera sale de `Outbound::request`: no hay otro cliente HTTP en el gateway. Así ninguno
//! puede apuntar a la red interna o a los metadatos de la nube si la configuración no lo permite:
//!  - El nombre se resuelve acá y la conexión va a la dirección revisada, no a otra que el DNS dé después.
//!  - Una dirección escrita directamente en la URL no pasa por el DNS, así que se revisa aparte.
//!  - Cada redirección se revisa igual que el primer pedido.
//!  - Las reglas se leen en cada conexión: un cambio en el panel vale enseguida.

use crate::settings::Settings;
use crate::tls::with_ca;
use anyhow::{anyhow, bail, Context, Result};
use reqwest::dns::{Addrs, Name, Resolve, Resolving};
use reqwest::redirect::{Attempt, Policy};
use reqwest::{Certificate, Client, Identity, Method, RequestBuilder, Response, Url};
use std::error::Error;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use url::Host;

/// Certificados propios de un servidor, en PEM. `ca` reemplaza a las autoridades conocidas; `cert` y `key`
/// nos identifican ante él.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Tls {
    pub ca: Option<String>,
    pub cert: Option<String>,
    pub key: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Route {
    /// Para direcciones que elige un agente o un usuario: la red interna queda prohibida aunque la
    /// configuración la permita para los servidores que cargó el operador.
    pub strict: bool,
    /// Para la infraestructura que el operador define por variables de entorno, como un KMS o un colector de
    /// trazas. Es de confianza igual que la base de datos y suele ser interna, así que no la limita la
    /// configuración del panel. Los metadatos de la nube siguen prohibidos.
    pub operator: bool,
    /// Sigue las redirecciones. Sin esto, la redirección es la respuesta.
    pub follow: bool,
    /// De seguirlas, solo dentro del mismo servidor. Para lo que lleva credenciales, o repite adentro lo que
    /// contestó un servidor ajeno.
    pub same_origin: bool,
    pub tls: Tls,
}

impl Route {
    pub fn follow() -> Self {
        Self {
            follow: true,
            ..Self::default()
        }
    }

    pub fn operator() -> Self {
        Self {
            operator: true,
            ..Self::default()
        }
    }
}

/// Lo que decide si se puede conectar.
#[derive(Clone)]
struct Rules {
    settings: Arc<Settings>,
    strict: bool,
    operator: bool,
}

impl Rules {
    fn host_blocked(&self, host: &str) -> bool {
        if self.operator {
            return false;
        }
        let blocked = &self.settings.get().security.ssrf_blocked_hosts;
        // `metadata.internal.` es el mismo nombre que `metadata.internal`.
        let host = host.trim_end_matches('.');
        blocked.iter().any(|b| b.eq_ignore_ascii_case(host))
    }

    fn allows(&self, ip: IpAddr) -> bool {
        if self.host_blocked(&ip.to_string()) || is_metadata(ip) {
            return false;
        }
        let private_allowed = self.operator
            || !self.strict && self.settings.get().security.ssrf_allow_private_networks;
        private_allowed || !is_private(ip)
    }

    /// Lo que se puede saber de una URL sin resolver el nombre.
    fn check(&self, url: &Url) -> Result<()> {
        if !matches!(url.scheme(), "http" | "https") {
            bail!("Only http(s) URLs are allowed.");
        }
        let ip = match url.host() {
            None => bail!("Invalid URL."),
            Some(Host::Domain(name)) if self.host_blocked(name) => {
                bail!("Host '{name}' is blocked.")
            }
            Some(Host::Domain(_)) => return Ok(()),
            Some(Host::Ipv4(ip)) => IpAddr::V4(ip),
            Some(Host::Ipv6(ip)) => IpAddr::V6(ip),
        };
        if !self.allows(ip) {
            bail!("Address '{ip}' is a private, reserved or metadata address.");
        }
        Ok(())
    }

    /// Todas las direcciones permitidas: si una no contesta, se prueba la siguiente.
    async fn resolve(&self, host: &str) -> Result<Vec<SocketAddr>> {
        if self.host_blocked(host) {
            bail!("SSRF: host '{host}' is blocked");
        }
        let found = tokio::net::lookup_host((host, 0)).await;
        let found: Vec<_> = found
            .with_context(|| format!("SSRF: cannot resolve '{host}'"))?
            .collect();
        if found.is_empty() {
            bail!("SSRF: cannot resolve '{host}'");
        }
        let allowed: Vec<_> = found.into_iter().filter(|a| self.allows(a.ip())).collect();
        if allowed.is_empty() {
            bail!("SSRF: all addresses for '{host}' are blocked");
        }
        Ok(allowed)
    }
}

impl Resolve for Rules {
    fn resolve(&self, name: Name) -> Resolving {
        let rules = self.clone();
        Box::pin(async move {
            let addresses = Rules::resolve(&rules, name.as_str()).await?;
            Ok(Box::new(addresses.into_iter()) as Addrs)
        })
    }
}

pub struct Outbound {
    settings: Arc<Settings>,
    /// Autoridades propias de la empresa, en PEM. Se suman a las conocidas.
    extra_ca: Option<String>,
    /// Un cliente por ruta, para reusar sus conexiones. El más usado al final.
    clients: Mutex<Vec<(Route, Client)>>,
}

const MAX_CLIENTS: usize = 64;
const MAX_REDIRECTS: usize = 20;

impl Outbound {
    pub fn new(settings: Arc<Settings>) -> Self {
        Self {
            settings,
            extra_ca: None,
            clients: Mutex::default(),
        }
    }

    pub fn trusting(self, extra_ca: Option<String>) -> Self {
        Self { extra_ca, ..self }
    }

    fn rules(&self, strict: bool, operator: bool) -> Rules {
        Rules {
            settings: self.settings.clone(),
            strict,
            operator,
        }
    }

    /// Revisa una dirección antes de guardarla o usarla, para avisar con un mensaje claro.
    pub fn check(&self, url: &str, strict: bool) -> Result<Url> {
        let url = Url::parse(url).map_err(|_| anyhow!("Invalid URL."))?;
        self.rules(strict, false).check(&url)?;
        Ok(url)
    }

    /// ¿Está afuera de la red interna? Lo que un servidor de afuera pide visitar no puede ser algo de adentro.
    pub async fn is_public(&self, url: &Url) -> bool {
        let rules = self.rules(true, false);
        rules.check(url).is_ok()
            && match url.domain() {
                Some(name) => Rules::resolve(&rules, name).await.is_ok(),
                None => true,
            }
    }

    /// Empieza un pedido. Quien lo manda le pone el tiempo límite.
    pub fn request(&self, method: Method, url: &str, route: &Route) -> Result<RequestBuilder> {
        let url = Url::parse(url).map_err(|_| anyhow!("Invalid URL."))?;
        self.rules(route.strict, route.operator).check(&url)?;
        Ok(self.client(route)?.request(method, url))
    }

    pub fn get(&self, url: &str, route: &Route) -> Result<RequestBuilder> {
        self.request(Method::GET, url, route)
    }

    pub fn post(&self, url: &str, route: &Route) -> Result<RequestBuilder> {
        self.request(Method::POST, url, route)
    }

    fn client(&self, route: &Route) -> Result<Client> {
        let mut clients = self.clients.lock().unwrap_or_else(|e| e.into_inner());
        let entry = match clients.iter().position(|(r, _)| r == route) {
            Some(i) => clients.remove(i),
            None => (route.clone(), self.build(route)?),
        };
        if clients.len() == MAX_CLIENTS {
            clients.remove(0);
        }
        let client = entry.1.clone();
        clients.push(entry);
        Ok(client)
    }

    fn build(&self, route: &Route) -> Result<Client> {
        let rules = self.rules(route.strict, route.operator);
        let redirects = if route.follow {
            let (rules, same_origin) = (rules.clone(), route.same_origin);
            let leaves = move |hop: &Attempt| {
                let start = hop.previous().first();
                same_origin && start.is_some_and(|start| start.origin() != hop.url().origin())
            };
            Policy::custom(move |hop: Attempt| match rules.check(hop.url()) {
                Err(refused) => hop.error(refused.to_string()),
                Ok(()) if leaves(&hop) => {
                    let to = hop.url().origin().ascii_serialization();
                    hop.error(format!("the server redirects to another one, {to}: if that is the right address, configure it"))
                }
                Ok(()) if hop.previous().len() > MAX_REDIRECTS => hop.error("too many redirects"),
                Ok(()) => hop.follow(),
            })
        } else {
            Policy::none()
        };
        let mut client = Client::builder()
            .user_agent("kravn")
            // Un proxy del entorno resolvería los nombres por su cuenta, y se saltearía la revisión.
            .no_proxy()
            .redirect(redirects)
            .dns_resolver(Arc::new(rules))
            .connect_timeout(Duration::from_secs(10));
        if let Some(ca) = &route.tls.ca {
            return Ok(client
                .use_preconfigured_tls(with_ca(ca, &route.tls)?)
                .build()?);
        }
        if let Some(ca) = &self.extra_ca {
            for ca in Certificate::from_pem_bundle(ca.as_bytes()).context("invalid CA")? {
                client = client.add_root_certificate(ca);
            }
        }
        if let (Some(cert), Some(key)) = (&route.tls.cert, &route.tls.key) {
            let identity = Identity::from_pem(format!("{key}\n{cert}").as_bytes());
            client = client.identity(identity.context("invalid client certificate or key")?);
        }
        Ok(client.build()?)
    }
}

/// El servidor de una dirección: esquema, nombre y puerto. Se entiende también sin esquema, como la aceptan las
/// integraciones. Lo que no es una dirección queda como está.
pub fn origin_of(address: &str) -> String {
    let parse = |text: &str| Url::parse(text).ok().map(|url| url.origin());
    let address = address.trim();
    let origin = if address.contains("://") {
        parse(address)
    } else {
        parse(&format!("https://{address}"))
    };
    match origin {
        Some(origin) if origin.is_tuple() => origin.ascii_serialization(),
        _ => address.to_owned(),
    }
}

/// Lee una respuesta con un tope: un servidor ajeno no puede llenar la memoria.
pub async fn read(mut res: Response, max: usize) -> Result<Vec<u8>> {
    let mut body = Vec::new();
    while let Some(chunk) = res.chunk().await? {
        if body.len() + chunk.len() > max {
            bail!("the response is larger than {max} bytes");
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}

/// Lo mismo, pero lo que pasa del tope no se lee y no es una falla.
pub async fn read_part(mut res: Response, max: usize) -> Result<Vec<u8>> {
    let mut body = Vec::new();
    while let Some(chunk) = res.chunk().await? {
        let left = max - body.len();
        if chunk.len() >= left {
            body.extend_from_slice(&chunk[..left]);
            break;
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}

/// La causa de fondo de un pedido fallido: "error sending request" no le sirve a nadie. Nunca incluye la
/// dirección, que puede llevar credenciales.
pub fn reason(error: &reqwest::Error) -> String {
    if error.is_timeout() {
        return "the request timed out".into();
    }
    let mut cause: &dyn Error = error;
    while let Some(next) = cause.source() {
        cause = next;
    }
    match cause.downcast_ref::<reqwest::Error>() {
        Some(own) => match own.status() {
            Some(status) => format!("HTTP {status}"),
            None => "the request failed".into(),
        },
        None => cause.to_string(),
    }
}

fn is_private(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => is_private_v4(ip),
        IpAddr::V6(ip) => match embedded_v4(ip) {
            Some(v4) => is_private_v4(v4),
            None => {
                let s = ip.segments();
                ip.is_unspecified()
                    || ip.is_loopback()
                    || ip.is_multicast()
                    || (s[0] & 0xfe00) == 0xfc00 // única local
                    || (s[0] & 0xff80) == 0xfe80 // de enlace y de sitio
                    || (s[0] == 0x2001 && s[1] == 0xdb8) // documentación
                    || (s[0] == 0x2001 && s[1] == 0) // Teredo
                    || (s[0] == 0x64 && s[1] == 0xff9b && s[2] == 1) // NAT64 local
            }
        },
    }
}

fn is_private_v4(ip: Ipv4Addr) -> bool {
    let [a, b, c, _] = ip.octets();
    ip.is_private()
        || ip.is_loopback()
        || ip.is_link_local()
        || ip.is_documentation()
        || a == 0
        || a >= 224 // multicast y reservadas
        || (a == 100 && (64..128).contains(&b)) // CGNAT
        || (a == 192 && b == 0 && c == 0)
        || (a == 198 && (b == 18 || b == 19))
}

/// La IPv4 que lleva adentro una IPv6: mapeada, compatible, NAT64 o 6to4.
fn embedded_v4(ip: Ipv6Addr) -> Option<Ipv4Addr> {
    let s = ip.segments();
    let v4 = |high: u16, low: u16| {
        let ([a, b], [c, d]) = (high.to_be_bytes(), low.to_be_bytes());
        Ipv4Addr::new(a, b, c, d)
    };
    let compatible = s[..6] == [0; 6] && !ip.is_unspecified() && !ip.is_loopback();
    let mapped = s[..6] == [0, 0, 0, 0, 0, 0xffff];
    let nat64 = s[..6] == [0x64, 0xff9b, 0, 0, 0, 0];
    if compatible || mapped || nat64 {
        return Some(v4(s[6], s[7]));
    }
    (s[0] == 0x2002).then(|| v4(s[1], s[2]))
}

/// Los metadatos de la nube: dan credenciales de la máquina. Prohibidos siempre.
fn is_metadata(ip: IpAddr) -> bool {
    let v4 = match ip {
        IpAddr::V4(ip) => Some(ip),
        IpAddr::V6(ip) => embedded_v4(ip),
    };
    let known = [
        Ipv4Addr::new(169, 254, 169, 254),
        Ipv4Addr::new(169, 254, 170, 2),
        Ipv4Addr::new(100, 100, 100, 200),
    ];
    let aws = Ipv6Addr::new(0xfd00, 0xec2, 0, 0, 0, 0, 0, 0x254);
    v4.is_some_and(|ip| known.contains(&ip)) || ip == IpAddr::V6(aws)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::testing::stores;
    use axum::{http::header, response::Redirect, routing::get, Router};
    use rcgen::{BasicConstraints, CertificateParams, IsCa, Issuer, KeyPair};
    use rustls::{pki_types::PrivatePkcs8KeyDer, ServerConfig};
    use serde_json::json;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio_rustls::TlsAcceptor;

    async fn outbound(security: serde_json::Value) -> Outbound {
        let db = stores().await.remove(0);
        let settings = Settings::load(db).await.unwrap();
        settings
            .update(&json!({ "security": security }))
            .await
            .unwrap()
            .unwrap();
        Outbound::new(Arc::new(settings))
    }

    /// Un servidor local que redirige adonde le digan.
    async fn server(to: &'static str) -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let routes = Router::new()
            .route("/", get(|| async { "hola" }))
            .route("/ir", get(move || async move { Redirect::temporary(to) }));
        tokio::spawn(async { axum::serve(listener, routes).await });
        format!("http://localhost:{port}")
    }

    #[tokio::test]
    async fn a_long_response_can_be_cut() {
        let url = server("/").await;
        for (max, expected) in [(2, "ho"), (4, "hola"), (9, "hola")] {
            let res = reqwest::get(&url).await.unwrap();
            assert_eq!(read_part(res, max).await.unwrap(), expected.as_bytes());
        }
    }

    #[tokio::test]
    async fn public_is_decided_by_where_it_leads() {
        let out = outbound(json!({ "ssrfAllowPrivateNetworks": true })).await;
        for (url, public) in [
            ("https://8.8.8.8/", true),
            ("http://10.0.0.1/", false),
            ("http://[::1]/", false),
            ("http://localhost:1/", false),
            ("http://no-existe.invalid/", false),
        ] {
            assert_eq!(out.is_public(&url.parse().unwrap()).await, public, "{url}");
        }
    }

    #[test]
    fn every_way_to_write_an_internal_address_is_seen() {
        for ip in [
            "10.0.0.1",
            "127.0.0.1",
            "0.0.0.0",
            "172.31.0.1",
            "192.168.1.1",
            "169.254.1.1",
            "100.64.0.1",
            "198.18.0.1",
            "224.0.0.1",
            "255.255.255.255",
            "::",
            "::1",
            "fe80::1",
            "fec0::1",
            "fd12::1",
            "ff02::1",
            "2001:db8::1",
            "::ffff:7f00:1",
            "::ffff:10.0.0.1",
            "::7f00:1",
            "64:ff9b::a00:1",
            "2002:7f00:1::",
            "2001::1",
        ] {
            assert!(is_private(ip.parse().unwrap()), "{ip}");
        }
        for ip in [
            "8.8.8.8",
            "172.32.0.1",
            "100.128.0.1",
            "2606:4700::1",
            "::ffff:808:808",
        ] {
            assert!(!is_private(ip.parse().unwrap()), "{ip}");
        }
        for ip in [
            "169.254.169.254",
            "::ffff:a9fe:a9fe",
            "64:ff9b::a9fe:a9fe",
            "fd00:ec2::254",
        ] {
            assert!(is_metadata(ip.parse().unwrap()), "{ip}");
        }
    }

    #[tokio::test]
    async fn addresses_are_refused_by_the_current_rules() {
        let out = outbound(json!({ "ssrfBlockedHosts": ["Interno.example", "8.8.4.4"] })).await;
        for url in [
            "http://10.0.0.1/",
            "https://ejemplo.com",
            "http://localhost:1",
        ] {
            assert!(out.check(url, false).is_ok(), "{url}");
        }
        // Las formas raras de escribir una IP las normaliza el analizador de URLs.
        for url in [
            "http://169.254.169.254/latest",
            "http://0xa9fea9fe/",
            "http://[::ffff:169.254.169.254]/",
            "http://interno.example/",
            "http://INTERNO.example./",
            "http://8.8.4.4/",
            "ftp://a.com",
            "file:///etc/passwd",
            "nada",
        ] {
            assert!(out.check(url, false).is_err(), "{url}");
        }
        for url in ["http://10.0.0.1/", "http://2130706433/", "http://[::1]/"] {
            assert!(out.check(url, true).is_err(), "{url}");
        }
    }

    #[tokio::test]
    async fn a_name_that_points_inside_is_refused_when_connecting() {
        let base = server("/").await;
        let open = outbound(json!({ "ssrfAllowPrivateNetworks": true })).await;
        let res = open.get(&base, &Route::default()).unwrap().send().await;
        assert_eq!(res.unwrap().text().await.unwrap(), "hola");

        let strict = Route {
            strict: true,
            ..Route::default()
        };
        let error = open.get(&base, &strict).unwrap().send().await.unwrap_err();
        assert!(reason(&error).contains("are blocked"), "{}", reason(&error));

        open.settings
            .update(&json!({ "security": { "ssrfAllowPrivateNetworks": false } }))
            .await
            .unwrap()
            .unwrap();
        // El cliente ya creado se entera: la conexión guardada vence, una nueva se rechaza.
        let other = server("/").await;
        let res = open.get(&other, &Route::default()).unwrap().send().await;
        assert!(res.is_err());
    }

    #[tokio::test]
    async fn the_infrastructure_of_the_operator_can_be_internal_but_never_the_metadata() {
        let out = outbound(json!({
            "ssrfAllowPrivateNetworks": false, "ssrfBlockedHosts": ["localhost"],
        }))
        .await;
        let base = server("/").await;
        assert!(out.get(&base, &Route::default()).is_err());
        let res = out.get(&base, &Route::operator()).unwrap().send().await;
        assert_eq!(res.unwrap().status(), 200);
        for url in ["http://169.254.169.254/", "http://[fd00:ec2::254]/"] {
            assert!(out.get(url, &Route::operator()).is_err(), "{url}");
        }
    }

    /// Un servidor TLS local con ese certificado, que contesta "hola".
    async fn tls_server(cert: &rcgen::Certificate, key: &rcgen::KeyPair) -> u16 {
        let key = PrivatePkcs8KeyDer::from(key.serialize_der());
        let config = ServerConfig::builder_with_provider(crate::tls::provider())
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(vec![cert.der().clone()], key.into())
            .unwrap();
        let acceptor = TlsAcceptor::from(Arc::new(config));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            while let Ok((socket, _)) = listener.accept().await {
                let Ok(mut socket) = acceptor.accept(socket).await else {
                    continue;
                };
                let mut request = [0; 1024];
                let _ = socket.read(&mut request).await;
                let reply =
                    b"HTTP/1.1 200 OK\r\ncontent-length: 4\r\nconnection: close\r\n\r\nhola";
                let _ = socket.write_all(reply).await;
                let _ = socket.shutdown().await;
            }
        });
        port
    }

    #[tokio::test]
    async fn a_server_with_its_own_certificate_needs_its_ca() {
        let out = outbound(json!({})).await;
        let get = |port: u16, name: &str, ca: Option<&str>| {
            let mut route = Route::default();
            route.tls.ca = ca.map(str::to_owned);
            let request = out.get(&format!("https://{name}:{port}/"), &route);
            async move { request?.send().await.map_err(|e| anyhow!(reason(&e))) }
        };
        let names = vec!["localhost".to_owned(), "127.0.0.1".to_owned()];

        // Una CA que firma el certificado del servidor, como en un cluster de Kubernetes.
        let mut params = CertificateParams::new(vec![]).unwrap();
        params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        let ca_key = KeyPair::generate().unwrap();
        let ca = params.self_signed(&ca_key).unwrap();
        let issuer = Issuer::from_params(&params, &ca_key);
        let key = KeyPair::generate().unwrap();
        let params = CertificateParams::new(names.clone()).unwrap();
        let signed = params.signed_by(&key, &issuer).unwrap();
        let port = tls_server(&signed, &key).await;
        for name in ["localhost", "127.0.0.1"] {
            assert!(get(port, name, Some(&ca.pem())).await.is_ok(), "{name}");
        }
        assert!(get(port, "localhost", None).await.is_err());

        // Un certificado que se firma a sí mismo, con y sin la marca de CA que le pone `openssl req -x509`.
        for is_ca in [IsCa::NoCa, IsCa::Ca(BasicConstraints::Unconstrained)] {
            let mut params = CertificateParams::new(names.clone()).unwrap();
            params.is_ca = is_ca;
            let own = params.self_signed(&key).unwrap();
            let port = tls_server(&own, &key).await;
            let done = get(port, "localhost", Some(&own.pem())).await;
            assert!(done.is_ok(), "{:?}: {:?}", params.is_ca, done.err());
            assert!(get(port, "localhost", Some(&ca.pem())).await.is_err());
            assert!(get(port, "localhost", None).await.is_err());

            // Que sea el que cargó el operador no perdona ni el nombre ni la fecha.
            for (names, year) in [(vec!["otro.example".into()], 2099), (names.clone(), 2001)] {
                params.subject_alt_names = CertificateParams::new(names).unwrap().subject_alt_names;
                params.not_before = rcgen::date_time_ymd(2000, 1, 1);
                params.not_after = rcgen::date_time_ymd(year, 1, 1);
                let bad = params.self_signed(&key).unwrap();
                let port = tls_server(&bad, &key).await;
                let done = get(port, "localhost", Some(&bad.pem())).await;
                assert!(done.is_err(), "{:?} {year}", params.is_ca);
            }
            // Otro certificado con el mismo nombre tampoco sirve.
            let other = KeyPair::generate().unwrap();
            let fake = CertificateParams::new(vec!["localhost".into()]).unwrap();
            let port = tls_server(&fake.self_signed(&other).unwrap(), &other).await;
            assert!(get(port, "localhost", Some(&own.pem())).await.is_err());
        }
        let done = get(1, "localhost", Some("no es un certificado")).await;
        assert!(done.unwrap_err().to_string().starts_with("invalid CA"));
    }

    #[tokio::test]
    async fn redirects_are_checked_at_every_hop() {
        let out = outbound(json!({})).await;
        let inside = server("http://169.254.169.254/latest/meta-data").await + "/ir";
        let error = out.get(&inside, &Route::follow()).unwrap().send().await;
        let error = reason(&error.unwrap_err());
        assert!(error.contains("metadata"), "{error}");

        let res = out.get(&inside, &Route::default()).unwrap().send().await;
        assert!(res.unwrap().headers().contains_key(header::LOCATION));

        let home = server("/").await + "/ir";
        let res = out.get(&home, &Route::follow()).unwrap().send().await;
        assert_eq!(read(res.unwrap(), 4).await.unwrap(), b"hola");
        let res = out.get(&home, &Route::follow()).unwrap().send().await;
        assert!(read(res.unwrap(), 3).await.is_err());
    }
}
