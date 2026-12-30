//! Prueba un plugin contra lo que hizo el TS: mismos pedidos hacia afuera y mismo resultado, con las
//! respuestas de cada sistema grabadas. Se graban con `parity/vectors/plugins.mjs`.

use super::api::{Host, Redirect, Reply, Request};
use super::sdk::{Call, Server};
use anyhow::{bail, Result};
use async_trait::async_trait;
use base64::prelude::{Engine, BASE64_STANDARD};
use reqwest::header::{HeaderName, HeaderValue};
use serde_json::{json, Map, Value};
use std::sync::{Arc, Mutex};
use time::OffsetDateTime;

pub struct Replay {
    now: OffsetDateTime,
    pending: Mutex<Vec<Value>>,
}

#[async_trait]
impl Host for Replay {
    async fn send(&self, request: Request) -> Result<Reply> {
        let sent = describe(&request);
        let mut pending = self.pending.lock().unwrap();
        // Por contenido y no por orden: los que salen a la vez pueden llegar en cualquiera.
        let Some(i) = pending.iter().position(|e| e["request"] == sent) else {
            panic!("pedido que el TS no hizo:\n{sent:#}\n\nfaltaban:\n{pending:#?}");
        };
        let reply = pending.remove(i)["reply"].take();
        if let Some(error) = reply["error"].as_str() {
            bail!("{error}");
        }
        let status = reply["status"].as_u64().unwrap() as u16;
        if request.redirect == Redirect::Error && (300..400).contains(&status) {
            bail!("the server answered with a redirect");
        }
        let mut out = Reply {
            status,
            body: BASE64_STANDARD.decode(reply["body"].as_str().unwrap())?,
            ..Reply::default()
        };
        if out.body.len() > request.max_bytes {
            bail!("the response is larger than {} bytes", request.max_bytes);
        }
        for (name, value) in reply["headers"].as_object().unwrap() {
            let value = HeaderValue::from_str(value.as_str().unwrap())?;
            out.headers.append(name.parse::<HeaderName>()?, value);
        }
        Ok(out)
    }

    fn now(&self) -> OffsetDateTime {
        self.now
    }

    fn random(&self, bytes: usize) -> Vec<u8> {
        vec![7; bytes]
    }
}

/// Un sistema de mentira para lo que no está grabado: contesta lo que diga la función.
pub struct Fake<F>(pub F);

#[async_trait]
impl<F: Fn(Request) -> Reply + Send + Sync> Host for Fake<F> {
    async fn send(&self, request: Request) -> Result<Reply> {
        Ok((self.0)(request))
    }

    fn now(&self) -> OffsetDateTime {
        OffsetDateTime::UNIX_EPOCH
    }

    fn random(&self, bytes: usize) -> Vec<u8> {
        vec![7; bytes]
    }
}

/// El pedido en la misma forma en que lo guarda el grabador.
fn describe(request: &Request) -> Value {
    let mut headers: Vec<_> = request.headers.iter().collect();
    headers.sort_by_key(|(name, _)| name.to_ascii_lowercase());
    let headers = headers
        .into_iter()
        .map(|(k, v)| (k.to_ascii_lowercase(), json!(v)));
    let body = request.body.as_ref().map(|body| {
        serde_json::from_slice(body)
            .ok()
            .filter(|v: &Value| v.is_object() || v.is_array())
            .unwrap_or_else(|| match std::str::from_utf8(body) {
                Ok(text) => text.into(),
                Err(_) => json!({ "b64": BASE64_STANDARD.encode(body) }),
            })
    });
    json!({
        "method": request.method,
        "url": request.url,
        "headers": headers.collect::<Map<_, _>>(),
        "body": body,
    })
}

/// Corre todos los casos grabados. `make` crea el plugin de cero para cada uno.
pub async fn check(recorded: &str, make: impl Fn(Arc<dyn Host>) -> Box<dyn Server>) {
    let recorded: Value = serde_json::from_str(recorded).unwrap();
    let object = |value: &Value| value.as_object().cloned().unwrap_or_default();
    let cases = recorded["cases"].as_array().unwrap();
    assert!(!cases.is_empty());
    for case in cases {
        let name = case["name"].as_str().unwrap();
        eprintln!("· {name}");
        let replay = Arc::new(Replay {
            now: OffsetDateTime::from_unix_timestamp(recorded["now"].as_i64().unwrap()).unwrap(),
            pending: Mutex::new(case["exchanges"].as_array().unwrap().clone()),
        });
        let plugin = make(replay.clone());
        let config = object(&case["config"]);
        // Varias llamadas seguidas comparten el plugin: así se ve lo que guarda entre una y otra.
        for step in case["steps"].as_array().unwrap() {
            let call: Call = serde_json::from_value(step["call"].clone()).unwrap();
            let tool = step["tool"].as_str().unwrap();
            let got = plugin
                .call(tool, &object(&step["args"]), &config, &call)
                .await;
            let got = match got {
                Ok(result) => json!({ "result": result }),
                Err(error) => json!({ "error": error.to_string() }),
            };
            assert_eq!(
                got, step["outcome"],
                "{name} · {tool}\n{got:#}\nTS:\n{:#}",
                step["outcome"]
            );
        }
        let left = replay.pending.lock().unwrap();
        assert!(left.is_empty(), "{name}: el TS además pidió {left:#?}");
    }
}
