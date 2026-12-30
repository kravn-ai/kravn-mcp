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

impl Replay {
    /// Un host sin respuestas, a una hora dada.
    pub fn at(now: i64) -> Self {
        Self {
            now: OffsetDateTime::from_unix_timestamp(now).unwrap(),
            pending: Mutex::default(),
        }
    }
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
        if request.truncate {
            out.body.truncate(request.max_bytes);
        }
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

/// Un host que contesta con una función, para lo que no se puede grabar. Anota lo que le piden.
pub struct Canned<F> {
    reply: F,
    pub asked: Mutex<Vec<Request>>,
}

impl<F: Fn(&Request) -> (u16, String)> Canned<F> {
    pub fn new(reply: F) -> Arc<Self> {
        Arc::new(Self {
            reply,
            asked: Mutex::default(),
        })
    }

    pub fn urls(&self) -> Vec<String> {
        let asked = self.asked.lock().unwrap();
        asked.iter().map(|r| r.url.clone()).collect()
    }
}

#[async_trait]
impl<F: Fn(&Request) -> (u16, String) + Send + Sync> Host for Canned<F> {
    async fn send(&self, request: Request) -> Result<Reply> {
        let (status, body) = (self.reply)(&request);
        self.asked.lock().unwrap().push(request);
        Ok(Reply {
            status,
            body: body.into(),
            ..Reply::default()
        })
    }

    fn now(&self) -> OffsetDateTime {
        OffsetDateTime::UNIX_EPOCH
    }

    fn random(&self, bytes: usize) -> Vec<u8> {
        vec![7; bytes]
    }
}

/// Llama a una herramienta y da el texto de su respuesta.
pub async fn ask(plugin: &dyn Server, tool: &str, args: Value, config: &Value) -> String {
    let (args, config) = (args.as_object().unwrap(), config.as_object().unwrap());
    let done = plugin.call(tool, args, config, &Call::default()).await;
    done.unwrap().content[0]["text"].as_str().unwrap().into()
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
    let mut sent = json!({
        "method": request.method,
        "url": request.url,
        "headers": headers.collect::<Map<_, _>>(),
        "body": body,
    });
    let tls = &request.tls;
    let tls = [("ca", &tls.ca), ("cert", &tls.cert), ("key", &tls.key)];
    let tls = tls.into_iter().filter_map(|(k, v)| Some((k, v.as_ref()?)));
    let tls: Map<_, _> = tls.map(|(k, v)| (k.into(), json!(v))).collect();
    if !tls.is_empty() {
        sent["tls"] = tls.into();
    }
    sent
}

/// Corre todos los casos grabados. `make` crea el plugin de cero para cada uno.
pub async fn check(recorded: &str, make: impl Fn(Arc<dyn Host>) -> Box<dyn Server>) {
    check_with(recorded, |host, _| make(host)).await;
}

/// Lo mismo, para lo que además depende del entorno: `make` recibe el caso, con sus `env` y sus `files`.
pub async fn check_with(recorded: &str, make: impl Fn(Arc<dyn Host>, &Value) -> Box<dyn Server>) {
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
        let plugin = make(replay.clone(), case);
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
