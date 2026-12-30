//! Gmail. Espejo de `plugins/gmail.ts`.

use super::mail::{attachments, sent_with, Attachment};
use super::oauth::Tokens;
use crate::plugins::api::{Host, Request};
use crate::plugins::js::{
    self, arg, clip, encode, first, limit, list, number_text, object, pretty, raw_arg, template,
    text, truthy,
};
use crate::plugins::sdk::{Args, Call, Config, Definition, Server, ToolResult};
use anyhow::{anyhow, bail, Result};
use async_trait::async_trait;
use base64::alphabet::URL_SAFE;
use base64::engine::general_purpose::{GeneralPurpose, GeneralPurposeConfig};
use base64::engine::DecodePaddingMode;
use base64::prelude::{Engine, BASE64_STANDARD, BASE64_URL_SAFE_NO_PAD};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::{Arc, LazyLock};

const API: &str = "https://gmail.googleapis.com/gmail/v1/users/me";
/// Gmail no acepta un mensaje de más de unos 25 MB.
const MAX_ATTACHMENTS: usize = 25_000_000;

static DEFINITION: LazyLock<Definition> =
    LazyLock::new(|| Definition::parse(include_str!("gmail.json")));

pub struct Gmail {
    host: Arc<dyn Host>,
    tokens: Tokens,
}

struct Account {
    client: String,
    secret: String,
    refresh: String,
}

#[async_trait]
impl Server for Gmail {
    fn definition(&self) -> &Definition {
        &DEFINITION
    }

    async fn call(
        &self,
        tool: &str,
        args: &Args,
        config: &Config,
        call: &Call,
    ) -> Result<ToolResult> {
        let done = self.run(tool, args, config, call).await;
        Ok(done.unwrap_or_else(|e| ToolResult::error(e.to_string())))
    }
}

impl Gmail {
    pub fn new(host: Arc<dyn Host>) -> Self {
        Self {
            host,
            tokens: Tokens::default(),
        }
    }

    async fn run(
        &self,
        tool: &str,
        args: &Args,
        config: &Config,
        call: &Call,
    ) -> Result<ToolResult> {
        let account = Account {
            client: arg(config, "clientId"),
            secret: arg(config, "clientSecret"),
            refresh: arg(config, "refreshToken"),
        };
        if account.client.is_empty() || account.secret.is_empty() || account.refresh.is_empty() {
            bail!(
                "Gmail is not configured. Set the OAuth Client ID, Client Secret and a Refresh Token (scopes \
                 gmail.readonly + gmail.send)."
            );
        }
        match tool {
            "gmail_search" => self.search(&account, args).await,
            "gmail_get_message" => self.message(&account, args).await,
            "gmail_send" => self.mail(&account, args, call).await,
            "gmail_list_labels" => self.labels(&account).await,
            _ => Ok(ToolResult::error(format!("Unknown tool: {tool}"))),
        }
    }

    async fn token(&self, account: &Account, fresh: bool) -> Result<String> {
        let credentials = [&*account.client, &*account.secret, &*account.refresh];
        if !fresh {
            if let Some(token) = self.tokens.get(&*self.host, &credentials) {
                return Ok(token);
            }
        }
        let request = Request::new("POST", "https://oauth2.googleapis.com/token")
            .header("accept", "application/json")
            .form(&[
                ("grant_type", "refresh_token"),
                ("client_id", &account.client),
                ("client_secret", &account.secret),
                ("refresh_token", &account.refresh),
            ]);
        let reply = self.host.send(request).await;
        let reply = reply.map_err(|e| anyhow!("Could not reach Google's token endpoint: {e}"))?;
        let Ok(data) = serde_json::from_slice::<Value>(&reply.body) else {
            bail!(
                "Google token endpoint returned a non-JSON response (HTTP {}).",
                reply.status
            );
        };
        let token = first([&data["access_token"]]);
        if token.is_empty() {
            let status = json!(format!("HTTP {}", reply.status));
            let said = first([&data["error_description"], &data["error"], &status]);
            bail!("Gmail token refresh failed: {}", clip(&said, 400));
        }
        self.tokens
            .put(&*self.host, &credentials, &token, &data["expires_in"]);
        Ok(token)
    }

    async fn api(
        &self,
        account: &Account,
        method: &'static str,
        path: &str,
        body: Option<&Value>,
    ) -> Result<Value> {
        let send = |token: String| {
            let mut request = Request::new(method, format!("{API}{path}"))
                .header("authorization", format!("Bearer {token}"))
                .header("accept", "application/json")
                .timeout(30);
            if let Some(body) = body {
                request = request.json(body);
            }
            self.host.send(request)
        };
        let lost = |e| anyhow!("Could not reach Gmail: {e}");
        let mut reply = send(self.token(account, false).await?)
            .await
            .map_err(lost)?;
        // El guardado puede haber sido revocado: se prueba una vez más con uno nuevo.
        if reply.status == 401 {
            reply = send(self.token(account, true).await?).await.map_err(lost)?;
        }
        if reply.ok() && reply.body.is_empty() {
            return Ok(json!({}));
        }
        let data = match serde_json::from_slice::<Value>(&reply.body) {
            Ok(data) => data,
            Err(_) if reply.body.is_empty() => Value::Null,
            Err(_) => bail!(
                "Gmail returned a non-JSON response (HTTP {}).",
                reply.status
            ),
        };
        if !reply.ok() || truthy(&data["error"]) {
            let status = json!(format!("HTTP {}", reply.status));
            let said = first([&data["error"]["message"], &status]);
            bail!("{}", clip(&format!("Gmail error: {said}"), 800));
        }
        Ok(data)
    }

    async fn search(&self, account: &Account, args: &Args) -> Result<ToolResult> {
        let max = number_text(limit(args, "max", 20.0, 1.0, 100.0));
        let mut query = vec![("maxResults", &*max)];
        let text = raw_arg(args, "query");
        if args.get("query").is_some_and(truthy) {
            query.push(("q", &text));
        }
        let path = format!("/messages?{}", js::query(&query));
        let found = self.api(account, "GET", &path, None).await?;
        let mut rows = Vec::new();
        for m in list(&found["messages"]) {
            let id = m.get("id");
            let path = format!(
                "/messages/{}?format=metadata&metadataHeaders=From&metadataHeaders=Subject&metadataHeaders=Date",
                encode(&template(id))
            );
            let m = self.api(account, "GET", &path, None).await?;
            let mut h = headers_of(&m);
            rows.push(object([
                ("id", id.cloned()),
                ("threadId", m.get("threadId").cloned()),
                ("from", h.remove("from")),
                ("subject", h.remove("subject")),
                ("date", h.remove("date")),
                ("snippet", m.get("snippet").cloned()),
            ]));
        }
        if rows.is_empty() {
            return Ok(ToolResult::text("No messages match."));
        }
        let count = rows.len();
        let rows = clip(&pretty(&Value::Array(rows)), 8000);
        Ok(ToolResult::text(format!("{count} message(s):\n\n{rows}")))
    }

    async fn message(&self, account: &Account, args: &Args) -> Result<ToolResult> {
        let id = arg(args, "id");
        if id.is_empty() {
            return Ok(ToolResult::error("Error: id is required."));
        }
        let path = format!("/messages/{}?format=full", encode(&id));
        let m = self.api(account, "GET", &path, None).await?;
        let mut h = headers_of(&m);
        let out = object([
            ("id", m.get("id").cloned()),
            ("threadId", m.get("threadId").cloned()),
            ("from", h.remove("from")),
            ("to", h.remove("to")),
            ("cc", h.remove("cc")),
            ("subject", h.remove("subject")),
            ("date", h.remove("date")),
            ("body", Some(clip(&body_of(&m["payload"]), 12_000).into())),
        ]);
        Ok(ToolResult::text(clip(&pretty(&out), 8000)))
    }

    async fn mail(&self, account: &Account, args: &Args, call: &Call) -> Result<ToolResult> {
        let (to, subject) = (arg(args, "to"), arg(args, "subject"));
        let body = raw_arg(args, "body");
        if to.is_empty() {
            return Ok(ToolResult::error("Error: to (recipient) is required."));
        }
        if subject.is_empty() && body.is_empty() {
            return Ok(ToolResult::error(
                "Error: provide at least a subject or a body.",
            ));
        }
        let attachments = attachments(
            args,
            call,
            MAX_ATTACHMENTS,
            "Attachments exceed Gmail's ~25 MB message limit.",
        )?;
        let boundary: String = self.host.random(12).iter().map(hex).collect();
        let people = |name| args.get(name).filter(|v| truthy(v)).map(text);
        let mime = mime(&Mail {
            to,
            cc: people("cc"),
            bcc: people("bcc"),
            subject,
            body,
            html: args.get("html") == Some(&json!(true)),
            attachments: &attachments,
            boundary: format!("kravn_{boundary}"),
        });
        let mut payload = json!({ "raw": BASE64_URL_SAFE_NO_PAD.encode(mime) });
        if let Some(thread) = args.get("threadId").filter(|v| truthy(v)) {
            payload["threadId"] = text(thread).into();
        }
        let sent = self
            .api(account, "POST", "/messages/send", Some(&payload))
            .await?;
        let thread = first([&sent["threadId"]]);
        let thread = if thread.is_empty() {
            thread
        } else {
            format!(", thread {thread}")
        };
        Ok(ToolResult::text(format!(
            "Sent{}. Message id {}{thread}.",
            sent_with(&attachments),
            template(sent.get("id"))
        )))
    }

    async fn labels(&self, account: &Account) -> Result<ToolResult> {
        let data = self.api(account, "GET", "/labels", None).await?;
        let labels = list(&data["labels"]).iter().map(|l| {
            let get = |name| template(l.get(name));
            format!("• {}  ({}, {})", get("name"), get("id"), get("type"))
        });
        let labels: Vec<_> = labels.collect();
        if labels.is_empty() {
            return Ok(ToolResult::text("No labels."));
        }
        Ok(ToolResult::text(clip(&labels.join("\n"), 8000)))
    }
}

fn hex(byte: &u8) -> String {
    format!("{byte:02x}")
}

fn headers_of(message: &Value) -> HashMap<String, Value> {
    let headers = list(&message["payload"]["headers"]).iter();
    let headers = headers.filter_map(|h| {
        let name = template(h.get("name")).to_lowercase();
        Some((name, h.get("value")?.clone()))
    });
    headers.collect()
}

/// El texto de un mensaje: la parte en texto común si hay, y si no la primera en HTML.
fn body_of(part: &Value) -> String {
    let kind = |part: &Value| js::text(&part["mimeType"]);
    if matches!(&*kind(part), "text/plain" | "text/html") {
        return decode(part);
    }
    let parts = list(&part["parts"]);
    let plain = parts.iter().filter(|p| kind(p) == "text/plain").map(decode);
    let nested = parts.iter().map(body_of);
    // Un adjunto `.txt` también es `text/plain`, pero su contenido no viene acá.
    let found = plain.chain(nested).find(|text| !text.is_empty());
    found.unwrap_or_default()
}

fn decode(part: &Value) -> String {
    // Hay quien manda el otro alfabeto, o el relleno de más.
    const LENIENT: GeneralPurpose = GeneralPurpose::new(
        &URL_SAFE,
        GeneralPurposeConfig::new()
            .with_decode_allow_trailing_bits(true)
            .with_decode_padding_mode(DecodePaddingMode::Indifferent),
    );
    let data = text(&part["body"]["data"])
        .replace('+', "-")
        .replace('/', "_");
    let data = LENIENT.decode(data.trim()).unwrap_or_default();
    String::from_utf8_lossy(&data).into_owned()
}

struct Mail<'a> {
    to: String,
    cc: Option<String>,
    bcc: Option<String>,
    subject: String,
    body: String,
    html: bool,
    attachments: &'a [Attachment],
    boundary: String,
}

/// El mensaje como lo pide el correo (RFC 2822).
fn mime(mail: &Mail) -> String {
    let one_line = |text: &str| text.replace(['\r', '\n'], " ");
    let mut head = vec![format!("To: {}", one_line(&mail.to))];
    let copies = [("Cc", &mail.cc), ("Bcc", &mail.bcc)];
    for (name, people) in copies {
        if let Some(people) = people {
            head.push(format!("{name}: {}", one_line(people)));
        }
    }
    head.push(format!("Subject: {}", header(&mail.subject)));
    head.push("MIME-Version: 1.0".into());
    let kind = if mail.html { "text/html" } else { "text/plain" };
    let body = wrap(&BASE64_STANDARD.encode(&mail.body));
    let body = format!(
        "Content-Type: {kind}; charset=\"UTF-8\"\r\nContent-Transfer-Encoding: base64\r\n\r\n{body}"
    );
    if mail.attachments.is_empty() {
        return format!("{}\r\n{body}", head.join("\r\n"));
    }
    let boundary = &mail.boundary;
    head.push(format!(
        "Content-Type: multipart/mixed; boundary=\"{boundary}\"\r\n\r\n--{boundary}"
    ));
    let mut parts = vec![body];
    for a in mail.attachments {
        let name = a.name.replace(['"', '\r', '\n'], "");
        let kind = a.mime.replace(['\r', '\n'], "");
        parts.push(format!(
            "Content-Type: {kind}; name=\"{name}\"\r\nContent-Disposition: attachment; filename=\"{name}\"\r\n\
             Content-Transfer-Encoding: base64\r\n\r\n{}",
            wrap(&a.data)
        ));
    }
    let parts = parts.join(&format!("\r\n--{boundary}\r\n"));
    format!("{}\r\n{parts}\r\n--{boundary}--", head.join("\r\n"))
}

/// Un encabezado que no es ASCII va codificado (RFC 2047).
fn header(value: &str) -> String {
    if value.chars().all(|c| (' '..='~').contains(&c)) {
        value.to_owned()
    } else {
        format!("=?UTF-8?B?{}?=", BASE64_STANDARD.encode(value))
    }
}

/// En renglones de 76, como pide el correo.
fn wrap(data: &str) -> String {
    let mut out = String::with_capacity(data.len() + data.len() / 38);
    for (i, c) in data.chars().enumerate() {
        out.push(c);
        if i % 76 == 75 {
            out.push_str("\r\n");
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plugins::replay;

    #[tokio::test]
    async fn it_does_what_the_typescript_does() {
        let recorded = include_str!("../../../tests/fixtures/plugins/gmail.json");
        replay::check(recorded, |host| Box::new(Gmail::new(host))).await;
    }

    #[test]
    fn a_recipient_cannot_add_a_header() {
        let mail = |to: &str| Mail {
            to: to.into(),
            cc: Some("b@a.com\r\nX-Otro: 1".into()),
            bcc: None,
            subject: "a\r\nBcc: c@a.com".into(),
            body: "x".into(),
            html: false,
            attachments: &[],
            boundary: "b".into(),
        };
        let text = mime(&mail("a@a.com\nBcc: c@a.com"));
        let head = text.split("\r\n\r\n").next().unwrap();
        assert_eq!(head.lines().count(), 6, "{head}");
        assert!(!head
            .lines()
            .any(|l| l.starts_with("Bcc") || l.starts_with("X-")));
    }

    #[test]
    fn a_text_attachment_does_not_hide_the_body() {
        let part = |kind: &str, data: &str| json!({ "mimeType": kind, "body": { "data": data } });
        let alternative = json!({ "mimeType": "multipart/alternative", "parts": [part("text/plain", "aG9sYQ==")] });
        let notes = json!({ "mimeType": "text/plain", "filename": "n.txt", "body": { "attachmentId": "1" } });
        let mail = json!({ "mimeType": "multipart/mixed", "parts": [alternative, notes] });
        assert_eq!(body_of(&mail), "hola");
        assert_eq!(body_of(&part("text/html", "w7E_")), "ñ?");
    }
}
