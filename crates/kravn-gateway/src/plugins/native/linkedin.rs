//! LinkedIn: el perfil propio y publicar en su nombre. Espejo de `plugins/linkedin.ts`.

use super::oauth::Tokens;
use crate::plugins::api::{Host, Reply, Request};
use crate::plugins::js::{arg, clip, first, template, truthy};
use crate::plugins::sdk::{Args, Call, Config, Definition, Server, ToolResult};
use anyhow::{anyhow, bail, Result};
use async_trait::async_trait;
use serde_json::{json, Value};
use std::sync::{Arc, LazyLock};

const API: &str = "https://api.linkedin.com";
const DEFAULT_VERSION: &str = "202505";
const MAX_BYTES: usize = 2_000_000;

static DEFINITION: LazyLock<Definition> =
    LazyLock::new(|| Definition::parse(include_str!("linkedin.json")));

pub struct LinkedIn {
    host: Arc<dyn Host>,
    tokens: Tokens,
}

struct Account {
    client: String,
    secret: String,
    refresh: String,
    version: String,
}

#[async_trait]
impl Server for LinkedIn {
    fn definition(&self) -> &Definition {
        &DEFINITION
    }

    async fn call(&self, tool: &str, args: &Args, config: &Config, _: &Call) -> Result<ToolResult> {
        let done = self.run(tool, args, config).await;
        Ok(done.unwrap_or_else(|e| ToolResult::error(e.to_string())))
    }
}

impl LinkedIn {
    pub fn new(host: Arc<dyn Host>) -> Self {
        Self {
            host,
            tokens: Tokens::default(),
        }
    }

    async fn run(&self, tool: &str, args: &Args, config: &Config) -> Result<ToolResult> {
        let version = arg(config, "apiVersion");
        let account = Account {
            client: arg(config, "clientId"),
            secret: arg(config, "clientSecret"),
            refresh: arg(config, "refreshToken"),
            version: if version.is_empty() {
                DEFAULT_VERSION.into()
            } else {
                version
            },
        };
        if account.client.is_empty() || account.secret.is_empty() || account.refresh.is_empty() {
            bail!(
                "LinkedIn is not configured. Set the OAuth Client ID, Client Secret and a member Refresh Token \
                 (scopes openid profile email w_member_social)."
            );
        }
        match tool {
            "linkedin_me" => self.me(&account).await,
            "linkedin_create_post" => self.post(&account, args).await,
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
        let mut request = Request::new("POST", "https://www.linkedin.com/oauth/v2/accessToken")
            .header("accept", "application/json")
            .form(&[
                ("grant_type", "refresh_token"),
                ("refresh_token", &account.refresh),
                ("client_id", &account.client),
                ("client_secret", &account.secret),
            ]);
        request.max_bytes = MAX_BYTES;
        let reply = self.host.send(request).await;
        let reply = reply.map_err(|e| anyhow!("Could not reach LinkedIn's token endpoint: {e}"))?;
        let Ok(data) = serde_json::from_slice::<Value>(&reply.body) else {
            bail!(
                "LinkedIn token endpoint returned a non-JSON response (HTTP {}).",
                reply.status
            );
        };
        let token = first([&data["access_token"]]);
        if token.is_empty() {
            let status = json!(format!("HTTP {}", reply.status));
            let said = first([&data["error_description"], &data["error"], &status]);
            bail!("LinkedIn token refresh failed: {}", clip(&said, 400));
        }
        self.tokens
            .put(&*self.host, &credentials, &token, &data["expires_in"]);
        Ok(token)
    }

    /// Pide con un token, y si lo rechazan prueba una vez más con uno nuevo.
    async fn send(&self, account: &Account, request: Request) -> Result<Reply> {
        let mut fresh = false;
        loop {
            let token = self.token(account, fresh).await?;
            let mut request = request
                .clone()
                .header("authorization", format!("Bearer {token}"))
                .header("accept", "application/json")
                .timeout(30);
            request.max_bytes = MAX_BYTES;
            let reply = self.host.send(request).await;
            let reply = reply.map_err(|e| anyhow!("Could not reach LinkedIn: {e}"))?;
            if reply.status != 401 || fresh {
                return Ok(reply);
            }
            fresh = true;
        }
    }

    async fn profile(&self, account: &Account) -> Result<Value> {
        let request = Request::new("GET", format!("{API}/v2/userinfo"));
        let reply = self.send(account, request).await?;
        if reply.ok() {
            return Ok(reply.json());
        }
        if !reply.body.is_empty() && serde_json::from_slice::<Value>(&reply.body).is_err() {
            bail!("LinkedIn error (HTTP {}).", reply.status);
        }
        let data = reply.json();
        let status = json!(format!("HTTP {}", reply.status));
        let said = first([
            &data["message"],
            &data["error_description"],
            &data["error"],
            &status,
        ]);
        bail!("{}", clip(&format!("LinkedIn error: {said}"), 800))
    }

    async fn me(&self, account: &Account) -> Result<ToolResult> {
        let me = self.profile(account).await?;
        let locale = match &me["locale"] {
            place @ (Value::Object(_) | Value::Array(_)) => {
                let get = |name: &str| template(place.get(name));
                json!(format!("{}-{}", get("language"), get("country")))
            }
            locale => locale.clone(),
        };
        let fields = [
            ("Name", &me["name"]),
            ("Email", &me["email"]),
            ("Locale", &locale),
            ("Member id", &me["sub"]),
            ("Picture", &me["picture"]),
        ];
        let lines = fields.into_iter().filter(|(_, value)| truthy(value));
        let lines = lines.map(|(name, value)| format!("{name}: {}", template(Some(value))));
        let lines: Vec<_> = lines.collect();
        if lines.is_empty() {
            return Ok(ToolResult::text("No profile fields were returned."));
        }
        Ok(ToolResult::text(format!(
            "LinkedIn profile:\n{}",
            lines.join("\n")
        )))
    }

    async fn post(&self, account: &Account, args: &Args) -> Result<ToolResult> {
        let commentary = arg(args, "text");
        if commentary.is_empty() {
            return Ok(ToolResult::error("Error: `text` is required."));
        }
        // La publicación lleva a su autor, que es el dueño del token.
        let member = first([&self.profile(account).await?["sub"]]);
        if member.is_empty() {
            bail!("Could not resolve the member id (userinfo returned no `sub`).");
        }
        let (visibility, shown) = if args.get("visibility") == Some(&json!("CONNECTIONS")) {
            ("CONNECTIONS", "connections")
        } else {
            ("PUBLIC", "public")
        };
        let mut post = json!({
            "author": format!("urn:li:person:{member}"),
            "commentary": commentary,
            "visibility": visibility,
            "distribution": {
                "feedDistribution": "MAIN_FEED", "targetEntities": [], "thirdPartyDistributionChannels": [],
            },
            "lifecycleState": "PUBLISHED",
            "isReshareDisabledByAuthor": false,
        });
        let link = arg(args, "linkUrl");
        if !link.is_empty() {
            let mut article = json!({ "source": link });
            for (field, name) in [("title", "linkTitle"), ("description", "linkDescription")] {
                let value = arg(args, name);
                if !value.is_empty() {
                    article[field] = value.into();
                }
            }
            post["content"] = json!({ "article": article });
        }
        let request = Request::new("POST", format!("{API}/rest/posts"))
            .header("LinkedIn-Version", &account.version)
            .header("X-Restli-Protocol-Version", "2.0.0")
            .json(&post);
        let reply = self.send(account, request).await?;
        if !reply.ok() {
            let data = reply.json();
            let status = json!(format!("HTTP {}", reply.status));
            let said = first([&data["message"], &data["error_description"], &status]);
            let said = format!("Error publishing the post: {said}");
            return Ok(ToolResult::error(clip(&said, 800)));
        }
        let ids = [reply.header("x-restli-id"), reply.header("x-linkedin-id")];
        let id = ids.into_iter().find(|id| !id.is_empty());
        let id = id.map_or(String::new(), |id| format!(" ({id})"));
        Ok(ToolResult::text(format!("Post published as {shown}{id}.")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plugins::replay;

    #[tokio::test]
    async fn it_does_what_the_typescript_does() {
        let recorded = include_str!("../../../tests/fixtures/plugins/linkedin.json");
        replay::check(recorded, |host| Box::new(LinkedIn::new(host))).await;
    }
}
