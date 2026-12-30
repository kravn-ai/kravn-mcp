//! Cómo los plugins hablan con otros sistemas. Nunca abren una conexión por su cuenta: piden a un `Host`, que
//! en el gateway pasa por las conexiones protegidas y en las pruebas repite respuestas grabadas del TS.

use super::js;
use crate::outbound::{read, read_part, reason, Outbound, Route, Tls};
use anyhow::{anyhow, bail, Result};
use async_trait::async_trait;
use percent_encoding::percent_decode_str;
use reqwest::header::HeaderMap;
use serde::Serialize;
use serde_json::{json, Value};
use std::borrow::Cow;
use std::sync::Arc;
use std::time::Duration;
use time::OffsetDateTime;

/// Qué hacer si la respuesta es una redirección.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Redirect {
    /// Es una falla. Es lo que corresponde si el pedido lleva una credencial.
    Error,
    /// Se la sigue, revisando cada salto.
    Follow,
    /// Es la respuesta.
    Manual,
}

#[derive(Debug, Clone)]
pub struct Request {
    pub method: &'static str,
    pub url: String,
    pub headers: Vec<(Cow<'static, str>, String)>,
    pub body: Option<Vec<u8>>,
    pub redirect: Redirect,
    pub timeout: Duration,
    /// Una respuesta más grande es una falla.
    pub max_bytes: usize,
    /// En vez de fallar, una respuesta más grande se corta.
    pub truncate: bool,
    /// La dirección la eligió un agente o un usuario: la red interna queda prohibida siempre.
    pub strict: bool,
    pub tls: Tls,
}

impl Request {
    /// Un pedido con los límites de siempre: 20 segundos, 10 MB y sin seguir redirecciones.
    pub fn new(method: &'static str, url: impl Into<String>) -> Self {
        Self {
            method,
            url: url.into(),
            headers: Vec::new(),
            body: None,
            redirect: Redirect::Error,
            timeout: Duration::from_secs(20),
            max_bytes: 10_000_000,
            truncate: false,
            strict: false,
            tls: Tls::default(),
        }
    }

    pub fn header(mut self, name: impl Into<Cow<'static, str>>, value: impl Into<String>) -> Self {
        self.headers.push((name.into(), value.into()));
        self
    }

    pub fn json(self, body: &impl Serialize) -> Self {
        let body = serde_json::to_vec(body).expect("un JSON propio se puede escribir");
        self.header("content-type", "application/json").body(body)
    }

    /// Un formulario, como el que piden los servidores de tokens.
    pub fn form(self, fields: &[(&str, &str)]) -> Self {
        self.header("content-type", "application/x-www-form-urlencoded")
            .body(js::query(fields))
    }

    pub fn body(mut self, body: impl Into<Vec<u8>>) -> Self {
        self.body = Some(body.into());
        self
    }

    pub fn timeout(mut self, seconds: u64) -> Self {
        self.timeout = Duration::from_secs(seconds);
        self
    }
}

/// Un nombre que da el modelo, como una parte de la ruta. `encodeURIComponent` deja pasar `..`, y con eso
/// "borrar el pod `..`" borra lo que está más arriba.
pub fn segment(name: &str) -> Result<String> {
    if matches!(name, "." | "..") {
        bail!("Invalid name \"{name}\".");
    }
    Ok(js::encode(name))
}

/// Si una ruta sube de carpeta una vez decodificada, las veces que haga falta: hay servidores que decodifican
/// `..%2f` antes de resolverla. Una barra escrita `%2F` en un nombre está bien.
pub fn climbs(path: &str) -> bool {
    let mut path = path.to_owned();
    loop {
        // Tomcat y otros no cuentan lo que va después del punto y coma.
        let name = |part: &str| part.split(';').next() == Some("..");
        if path.split(['/', '\\']).any(name) {
            return true;
        }
        let decoded = percent_decode_str(&path).decode_utf8_lossy().into_owned();
        if decoded == path {
            return false;
        }
        path = decoded;
    }
}

/// Parámetros de una dirección, o un formulario, como los escribe `URLSearchParams`.
pub fn form(pairs: &[(&str, String)]) -> String {
    let mut form = form_urlencoded::Serializer::new(String::new());
    form.extend_pairs(pairs).finish()
}

#[derive(Debug, Clone, Default)]
pub struct Reply {
    pub status: u16,
    pub headers: HeaderMap,
    pub body: Vec<u8>,
}

impl Reply {
    pub fn ok(&self) -> bool {
        (200..300).contains(&self.status)
    }

    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }

    /// El cuerpo como JSON. `Null` si no lo es.
    pub fn json(&self) -> Value {
        serde_json::from_slice(&self.body).unwrap_or_default()
    }

    /// El cuerpo como JSON. Sin cuerpo es un objeto vacío, y `None` si no es JSON.
    pub fn json_or_empty(&self) -> Option<Value> {
        if self.body.is_empty() {
            return Some(json!({}));
        }
        serde_json::from_str(&self.text()).ok()
    }

    /// El cuerpo como JSON. Si no lo es, su texto queda como mensaje, que es donde lo buscan las fallas.
    pub fn json_or_message(&self) -> Value {
        let data = self.json_or_empty();
        data.unwrap_or_else(|| json!({ "message": self.text() }))
    }

    pub fn header(&self, name: &str) -> &str {
        let value = self.headers.get(name).and_then(|v| v.to_str().ok());
        value.unwrap_or_default()
    }
}

/// Lo de afuera que un plugin puede usar. El error de `send` es para mostrar: no lleva la dirección ni las
/// credenciales.
#[async_trait]
pub trait Host: Send + Sync {
    async fn send(&self, request: Request) -> Result<Reply>;
    fn now(&self) -> OffsetDateTime;
    fn random(&self, bytes: usize) -> Vec<u8>;
}

/// El host de verdad.
pub struct Live(pub Arc<Outbound>);

#[async_trait]
impl Host for Live {
    async fn send(&self, request: Request) -> Result<Reply> {
        // Antes de que se resuelva: con `..` como id, "borrar el plan" borraría lo que está más arriba.
        let path = request.url.split(['?', '#']).next().unwrap_or_default();
        if climbs(path) {
            bail!("a name in this request is not valid: \"..\"");
        }
        let route = Route {
            strict: request.strict,
            follow: request.redirect == Redirect::Follow,
            tls: request.tls,
            ..Route::default()
        };
        let method = reqwest::Method::from_bytes(request.method.as_bytes())?;
        let mut call = self.0.request(method, &request.url, &route)?;
        for (name, value) in request.headers {
            call = call.header(name.as_ref(), value);
        }
        if let Some(body) = request.body {
            call = call.body(body);
        }
        // El tiempo corre hasta el último byte, no hasta que llegan los encabezados.
        let call = call.timeout(request.timeout).send().await;
        let res = call.map_err(|e| anyhow!("{}", reason(&e)))?;
        if request.redirect == Redirect::Error && res.status().is_redirection() {
            bail!("the server answered with a redirect");
        }
        Ok(Reply {
            status: res.status().as_u16(),
            headers: res.headers().clone(),
            body: if request.truncate {
                read_part(res, request.max_bytes).await?
            } else {
                read(res, request.max_bytes).await?
            },
        })
    }

    fn now(&self) -> OffsetDateTime {
        OffsetDateTime::now_utc()
    }

    fn random(&self, bytes: usize) -> Vec<u8> {
        (0..bytes).map(|_| rand::random()).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::testing::stores;
    use crate::settings::Settings;

    #[tokio::test]
    async fn an_id_cannot_move_a_request_to_another_place() {
        let settings = Settings::load(stores().await.remove(0)).await.unwrap();
        let live = Live(Arc::new(Outbound::new(Arc::new(settings))));
        for (id, valid) in [("..", false), ("a/../../b", false), ("a..b", true)] {
            // En este puerto no hay nadie: un pedido válido falla después, por otra cosa.
            let url = format!("http://127.0.0.1:1/plans/{}?from=/../", js::encode(id));
            let failed = live.send(Request::new("DELETE", url)).await.unwrap_err();
            let refused = failed.to_string().contains("is not valid");
            assert_eq!(refused, !valid, "{id}: {failed}");
        }
    }
}
