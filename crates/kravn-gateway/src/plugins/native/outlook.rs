//! Outlook y Exchange Online, por Microsoft Graph. Espejo de `plugins/outlook.ts`.

use super::mail::{attachments, sent_with};
use super::microsoft::{error_of, url, Application};
use super::oauth::Tokens;
use crate::plugins::api::{Host, Request};
use crate::plugins::js::{
    self, arg, clip, encode, limit, list, number_text, object, pretty, raw_arg, template, text,
    truthy,
};
use crate::plugins::sdk::{Args, Call, Config, Definition, Server, ToolResult};
use anyhow::{anyhow, bail, Context, Result};
use async_trait::async_trait;
use serde_json::{json, Value};
use std::sync::{Arc, LazyLock};

/// Graph no acepta un pedido de más de unos 4 MB.
const MAX_ATTACHMENTS: usize = 3_000_000;

static DEFINITION: LazyLock<Definition> =
    LazyLock::new(|| Definition::parse(include_str!("outlook.json")));

pub struct Outlook {
    host: Arc<dyn Host>,
    tokens: Tokens,
}

struct Account {
    app: Application,
    mailbox: String,
}

impl Account {
    /// El buzón pedido, o el de la configuración, listo para ir en una ruta.
    fn mailbox(&self, args: &Args) -> Result<String> {
        let asked = args.get("mailbox").filter(|v| truthy(v)).map(text);
        let mailbox = asked.unwrap_or_else(|| self.mailbox.clone());
        let mailbox = mailbox.trim();
        let valid = |c: char| c.is_ascii_alphanumeric() || "._%+-@".contains(c);
        if mailbox.is_empty() || mailbox.len() > 320 || !mailbox.chars().all(valid) {
            bail!("A valid mailbox (email/UPN) is required — configure a default or pass one.");
        }
        Ok(encode(mailbox))
    }
}

#[async_trait]
impl Server for Outlook {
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

impl Outlook {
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
            app: Application::read(config).context(
                "Outlook is not configured. Set the Entra Tenant ID, Client ID and Client Secret of an app with \
                 Mail.Read + Mail.Send application permissions.",
            )?,
            mailbox: arg(config, "mailbox"),
        };
        match tool {
            "outlook_list_messages" => self.messages(&account, args).await,
            "outlook_get_message" => self.message(&account, args).await,
            "outlook_send_mail" => self.mail(&account, args, call).await,
            "outlook_reply" => self.reply(&account, args).await,
            "outlook_list_folders" => self.folders(&account, args).await,
            _ => Ok(ToolResult::error(format!("Unknown tool: {tool}"))),
        }
    }

    async fn graph(&self, account: &Account, path: &str, body: Option<&Value>) -> Result<Value> {
        let lost = "Could not reach Microsoft Entra: ";
        let token = account.app.token(&*self.host, &self.tokens, lost).await?;
        let method = if body.is_some() { "POST" } else { "GET" };
        let mut request = Request::new(method, url(path)?)
            .header("authorization", format!("Bearer {token}"))
            .timeout(30);
        if let Some(body) = body {
            request = request.json(body);
        }
        let reply = self.host.send(request).await;
        let reply = reply.map_err(|e| anyhow!("Could not reach Microsoft Graph: {e}"))?;
        if reply.status == 404 {
            bail!("Not found (check the mailbox / message id).");
        }
        // Mandar un correo contesta 202 sin cuerpo.
        let data = reply.json();
        if !reply.ok() {
            bail!("{}", clip(&error_of(&data, reply.status), 800));
        }
        Ok(data)
    }

    async fn messages(&self, account: &Account, args: &Args) -> Result<ToolResult> {
        let mailbox = account.mailbox(args)?;
        let top = number_text(limit(args, "top", 20.0, 1.0, 100.0));
        let folder = arg(args, "folder");
        let folder = if folder.is_empty() {
            folder
        } else {
            format!("/mailFolders/{}", encode(&folder))
        };
        let asked = args.get("query").is_some_and(truthy);
        let search = format!("\"{}\"", raw_arg(args, "query").replace('"', ""));
        let query = js::query(&[
            (
                "$select",
                "id,subject,from,receivedDateTime,bodyPreview,conversationId,isRead",
            ),
            ("$top", &top),
            if asked {
                ("$search", &search)
            } else {
                ("$orderby", "receivedDateTime desc")
            },
        ]);
        let path = format!("/users/{mailbox}{folder}/messages?{query}");
        let data = self.graph(account, &path, None).await?;
        let rows = list(&data["value"]).iter().map(|m| {
            object([
                ("id", m.get("id").cloned()),
                ("from", m.pointer("/from/emailAddress/address").cloned()),
                ("subject", m.get("subject").cloned()),
                ("received", m.get("receivedDateTime").cloned()),
                ("isRead", m.get("isRead").cloned()),
                ("preview", m.get("bodyPreview").cloned()),
            ])
        });
        let rows: Vec<_> = rows.collect();
        if rows.is_empty() {
            return Ok(ToolResult::text("No messages match."));
        }
        let count = rows.len();
        let rows = clip(&pretty(&Value::Array(rows)), 8000);
        Ok(ToolResult::text(format!("{count} message(s):\n\n{rows}")))
    }

    async fn message(&self, account: &Account, args: &Args) -> Result<ToolResult> {
        let mailbox = account.mailbox(args)?;
        let id = arg(args, "id");
        if id.is_empty() {
            return Ok(ToolResult::error("Error: id is required."));
        }
        let path = format!(
            "/users/{mailbox}/messages/{}?$select=id,conversationId,from,toRecipients,ccRecipients,subject,\
             receivedDateTime,body",
            encode(&id)
        );
        let m = self.graph(account, &path, None).await?;
        let people = |name: &str| -> Value {
            let people = list(&m[name]).iter();
            people
                .map(|r| r["emailAddress"]["address"].clone())
                .collect()
        };
        let out = object([
            ("id", m.get("id").cloned()),
            ("conversationId", m.get("conversationId").cloned()),
            ("from", m.pointer("/from/emailAddress/address").cloned()),
            ("to", Some(people("toRecipients"))),
            ("cc", Some(people("ccRecipients"))),
            ("subject", m.get("subject").cloned()),
            ("received", m.get("receivedDateTime").cloned()),
            (
                "body",
                Some(clip(&text(&m["body"]["content"]), 12_000).into()),
            ),
        ]);
        Ok(ToolResult::text(clip(&pretty(&out), 8000)))
    }

    async fn mail(&self, account: &Account, args: &Args, call: &Call) -> Result<ToolResult> {
        let mailbox = account.mailbox(args)?;
        let to = addresses(args, "to");
        if to.is_empty() {
            return Ok(ToolResult::error(
                "Error: to (at least one recipient) is required.",
            ));
        }
        let html = args.get("html") == Some(&json!(true));
        let mut message = json!({
            "subject": raw_arg(args, "subject"),
            "body": { "contentType": if html { "HTML" } else { "Text" }, "content": raw_arg(args, "body") },
            "toRecipients": recipients(&to),
        });
        for (field, name) in [("ccRecipients", "cc"), ("bccRecipients", "bcc")] {
            let people = addresses(args, name);
            if !people.is_empty() {
                message[field] = recipients(&people);
            }
        }
        let attachments = attachments(
            args,
            call,
            MAX_ATTACHMENTS,
            "Attachments exceed ~3 MB — Graph sendMail can’t carry them (a larger-attachment flow via a draft is not \
             yet supported).",
        )?;
        if !attachments.is_empty() {
            let files = attachments.iter().map(|a| {
                json!({
                    "@odata.type": "#microsoft.graph.fileAttachment",
                    "name": a.name, "contentType": a.mime, "contentBytes": a.data,
                })
            });
            message["attachments"] = files.collect();
        }
        let body = json!({ "message": message, "saveToSentItems": true });
        let path = format!("/users/{mailbox}/sendMail");
        self.graph(account, &path, Some(&body)).await?;
        Ok(ToolResult::text(format!(
            "Sent{} to {}.",
            sent_with(&attachments),
            to.join(", ")
        )))
    }

    async fn reply(&self, account: &Account, args: &Args) -> Result<ToolResult> {
        let mailbox = account.mailbox(args)?;
        let id = arg(args, "id");
        if id.is_empty() {
            return Ok(ToolResult::error("Error: id is required."));
        }
        let (action, done) = if args.get("replyAll") == Some(&json!(true)) {
            ("replyAll", "Replied to all.")
        } else {
            ("reply", "Replied.")
        };
        let path = format!("/users/{mailbox}/messages/{}/{action}", encode(&id));
        let body = json!({ "comment": raw_arg(args, "comment") });
        self.graph(account, &path, Some(&body)).await?;
        Ok(ToolResult::text(done))
    }

    async fn folders(&self, account: &Account, args: &Args) -> Result<ToolResult> {
        let path = format!(
            "/users/{}/mailFolders?$top=100&$select=id,displayName,unreadItemCount,totalItemCount",
            account.mailbox(args)?
        );
        let data = self.graph(account, &path, None).await?;
        let rows = list(&data["value"]).iter().map(|f| {
            let get = |name| template(f.get(name));
            format!(
                "• {}  ({}/{} unread)  —  id: {}",
                get("displayName"),
                get("unreadItemCount"),
                get("totalItemCount"),
                get("id")
            )
        });
        let rows: Vec<_> = rows.collect();
        if rows.is_empty() {
            return Ok(ToolResult::text("No folders."));
        }
        Ok(ToolResult::text(clip(&rows.join("\n"), 8000)))
    }
}

fn addresses(args: &Args, name: &str) -> Vec<String> {
    let text = raw_arg(args, name);
    let found = text.split([',', ';']).map(str::trim);
    found.filter(|a| !a.is_empty()).map(str::to_owned).collect()
}

fn recipients(addresses: &[String]) -> Value {
    let people = addresses.iter();
    people
        .map(|a| json!({ "emailAddress": { "address": a } }))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plugins::replay;

    #[tokio::test]
    async fn it_does_what_the_typescript_does() {
        let recorded = include_str!("../../../tests/fixtures/plugins/outlook.json");
        replay::check(recorded, |host| Box::new(Outlook::new(host))).await;
    }
}
