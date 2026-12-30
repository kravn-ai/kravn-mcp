//! Microsoft Teams, por Microsoft Graph y solo para leer. Espejo de `plugins/teams.ts`.

use super::microsoft::{error_of, url, Application};
use super::oauth::Tokens;
use crate::db::timestamp;
use crate::plugins::api::{Host, Redirect, Reply, Request};
use crate::plugins::js::{arg, clip, encode, first, list, number, text, text_or, truthy};
use crate::plugins::sdk::{Args, Call, Config, Definition, Server, ToolResult};
use crate::text::html::to_markdown;
use crate::worker::{self, Job};
use anyhow::{bail, Context, Result};
use async_trait::async_trait;
use base64::prelude::{Engine, BASE64_STANDARD, BASE64_URL_SAFE_NO_PAD};
use futures_util::future::join_all;
use regex::Regex;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::{Arc, LazyLock};
use time::macros::format_description;
use time::{Date, Duration, OffsetDateTime, PrimitiveDateTime, Time, UtcOffset};

const MAX_OUTPUT: usize = 60_000;
/// Una imagen más grande no se le puede mostrar a un modelo.
const MAX_IMAGE: usize = 5_000_000;
const MAX_PAGES: usize = 25;
/// Cuántos mensajes citados se buscan por transcripción, y cuánto se copia de cada uno.
const MAX_QUOTES: usize = 25;
const MAX_QUOTE: usize = 600;

static DEFINITION: LazyLock<Definition> =
    LazyLock::new(|| Definition::parse(include_str!("teams.json")));
static HOSTED: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"hostedContents/([^/'"\\)>\s]+)/\$value"#).expect("la expresión es fija")
});
static IMAGE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\.(png|jpe?g|gif|webp|bmp|heic|tiff?)$").expect("la expresión es fija")
});

pub struct Teams {
    host: Arc<dyn Host>,
    tokens: Tokens,
}

#[async_trait]
impl Server for Teams {
    fn definition(&self) -> &Definition {
        &DEFINITION
    }

    async fn call(&self, tool: &str, args: &Args, config: &Config, _: &Call) -> Result<ToolResult> {
        let done = self.run(tool, args, config).await;
        Ok(done.unwrap_or_else(|e| ToolResult::error(e.to_string())))
    }
}

/// El período pedido. Cada punta puede faltar.
struct Window {
    since: Option<OffsetDateTime>,
    until: Option<OffsetDateTime>,
}

impl Window {
    fn read(args: &Args) -> Result<Self> {
        let bound = |name| {
            match &*arg(args, name) {
            "" => Ok(None),
            text => match instant(text) {
                Some(at) => Ok(Some(at)),
                None => bail!(
                    "Invalid \"{name}\" date \"{text}\" — use ISO 8601, e.g. 2026-07-02 or 2026-07-02T00:00:00Z."
                ),
            },
        }
        };
        Ok(Self {
            since: bound("since")?,
            until: bound("until")?,
        })
    }

    fn label(&self) -> String {
        let since = self.since.map(|at| format!("since {}", timestamp(at)));
        let until = self.until.map(|at| format!("until {}", timestamp(at)));
        let parts: Vec<_> = since.into_iter().chain(until).collect();
        if parts.is_empty() {
            String::new()
        } else {
            format!(" ({})", parts.join(", "))
        }
    }
}

/// Un mensaje citado: quién lo escribió y qué decía.
struct Quote {
    author: String,
    text: String,
}

/// Lo que la respuesta dice del mensaje que cita.
struct Reference {
    id: String,
    preview: String,
    sender: String,
}

impl Teams {
    pub fn new(host: Arc<dyn Host>) -> Self {
        Self {
            host,
            tokens: Tokens::default(),
        }
    }

    async fn run(&self, tool: &str, args: &Args, config: &Config) -> Result<ToolResult> {
        let app = Application::read(config).context(
            "Teams is not configured. Set Tenant ID, Client ID and Client Secret in the plugin config (an Entra app \
             registration with Application permissions Team.ReadBasic.All, Channel.ReadBasic.All, \
             ChannelMessage.Read.All, Chat.Read.All, User.Read.All — admin-consented).",
        )?;
        match tool {
            "teams_find_user" => self.find_user(&app, args).await,
            "teams_find_chat" => self.find_chat(&app, args).await,
            "teams_list_chats" => self.chats(&app, args).await,
            "teams_read_chat" => self.chat(&app, args).await,
            "teams_list_teams" => self.teams(&app, args).await,
            "teams_list_channels" => self.channels(&app, args).await,
            "teams_read_channel_messages" => self.channel(&app, args).await,
            "teams_get_message_images" => self.images(&app, args).await,
            _ => Ok(ToolResult::error(format!("Unknown tool: {tool}"))),
        }
    }

    /// Pide algo a Graph, con la credencial.
    async fn send(&self, app: &Application, request: Request) -> Result<Reply> {
        let token = app.token(&*self.host, &self.tokens, "").await?;
        let request = request.header("authorization", format!("Bearer {token}"));
        self.host.send(request).await
    }

    async fn graph(&self, app: &Application, path: &str) -> Result<Value> {
        read(self.send(app, Request::new("GET", url(path)?)).await?)
    }

    /// La página de una lista, y la dirección de la que sigue. Solo se sigue si es de Graph: la credencial no va a
    /// ningún otro lado.
    async fn page(&self, app: &Application, url: String) -> Result<(Vec<Value>, Option<String>)> {
        let mut request = Request::new("GET", url);
        // Buscar personas lo exige.
        if request.url.contains("$search=") {
            request = request.header("consistencylevel", "eventual");
        }
        let mut page = read(self.send(app, request).await?)?;
        let next = page["@odata.nextLink"].as_str();
        let next = next.filter(|url| url.starts_with("https://graph.microsoft.com/"));
        let next = next.map(str::to_owned);
        let items = match page["value"].take() {
            Value::Array(items) => items,
            _ => Vec::new(),
        };
        Ok((items, next))
    }

    async fn pages(&self, app: &Application, path: &str, max: usize) -> Result<Vec<Value>> {
        let mut items = Vec::new();
        let mut next = Some(url(path)?);
        for _ in 0..MAX_PAGES {
            let Some(url) = next.take().filter(|_| items.len() < max) else {
                break;
            };
            let (page, following) = self.page(app, url).await?;
            items.extend(page);
            next = following;
        }
        items.truncate(max);
        Ok(items)
    }

    /// Los mensajes de un período. Graph los da del más nuevo al más viejo: al pasar el principio, no hay más.
    async fn messages(
        &self,
        app: &Application,
        base: &str,
        max: usize,
        window: &Window,
    ) -> Result<Vec<Value>> {
        let mut out = Vec::new();
        let mut next = Some(url(&format!("{base}?$top=50"))?);
        for _ in 0..MAX_PAGES {
            let Some(url) = next.take() else {
                break;
            };
            let (page, following) = self.page(app, url).await?;
            let mut past = false;
            for message in page {
                let at = sent_at(&message);
                if at.zip(window.since).is_some_and(|(at, since)| at < since) {
                    past = true;
                } else if at.zip(window.until).is_none_or(|(at, until)| at <= until) {
                    out.push(message);
                    if out.len() == max {
                        return Ok(out);
                    }
                }
            }
            if past {
                break;
            }
            next = following;
        }
        Ok(out)
    }

    async fn find_user(&self, app: &Application, args: &Args) -> Result<ToolResult> {
        let query = text(args.get("query").unwrap_or_default()).replace(['"', '\\'], " ");
        let query = query.trim();
        if query.is_empty() {
            return Ok(ToolResult::error(
                "Error: query (a name, email or UPN) is required.",
            ));
        }
        let max = limit(args, 10, 25);
        let search = encode(&format!(
            "\"displayName:{query}\" OR \"mail:{query}\" OR \"userPrincipalName:{query}\""
        ));
        let path = format!(
            "/users?$search={search}&$select=id,displayName,mail,userPrincipalName,jobTitle&$top={max}&$count=true"
        );
        let users = self.pages(app, &path, max).await?;
        if users.is_empty() {
            return Ok(ToolResult::text(format!("No users matched \"{query}\".")));
        }
        let rows = users.iter().map(|user| {
            format!(
                "• {}{}\n  {}  id={}",
                or(&user["displayName"], "(user)"),
                after(" — ", &user["jobTitle"]),
                first([&user["mail"], &user["userPrincipalName"]]),
                text(&user["id"]),
            )
        });
        Ok(shown(format!(
            "Users matching \"{query}\":\n\n{}",
            lines(rows)
        )))
    }

    async fn find_chat(&self, app: &Application, args: &Args) -> Result<ToolResult> {
        let (one, other) = (arg(args, "userA"), arg(args, "userB"));
        if one.is_empty() || other.is_empty() {
            return Ok(ToolResult::error(
                "Error: userA and userB (UPN/email or object id) are required.",
            ));
        }
        let path = format!("/users/{}/chats?$expand=members&$top=50", encode(&one));
        let chats = self.pages(app, &path, 200).await?;
        let wanted = other.to_lowercase();
        let is_wanted = |member: &Value| {
            let get = |name| text(&member[name]).to_lowercase();
            get("email") == wanted
                || get("userId") == wanted
                // Dos letras están en el nombre de casi cualquiera.
                || (wanted.chars().count() >= 3 && get("displayName").contains(&wanted))
        };
        let found = chats
            .iter()
            .filter(|c| list(&c["members"]).iter().any(is_wanted));
        let rows: Vec<_> = found
            .take(limit(args, 20, 50))
            .map(|chat| format!("• {}\n  chatId={}", chat_name(chat), text(&chat["id"])))
            .collect();
        if rows.is_empty() {
            return Ok(ToolResult::text(format!(
                "No chat found between \"{one}\" and \"{other}\"."
            )));
        }
        Ok(shown(format!(
            "Chats shared by \"{one}\" and \"{other}\":\n\n{}\n\nRead one with teams_read_chat (add since/until to \
             scope by date).",
            rows.join("\n")
        )))
    }

    async fn chats(&self, app: &Application, args: &Args) -> Result<ToolResult> {
        let user = arg(args, "user");
        if user.is_empty() {
            return Ok(ToolResult::error(
                "Error: user (UPN/email or object id) is required.",
            ));
        }
        let path = format!("/users/{}/chats?$expand=members&$top=50", encode(&user));
        let chats = self.pages(app, &path, limit(args, 30, 100)).await?;
        if chats.is_empty() {
            return Ok(ToolResult::text("No chats found for this user."));
        }
        let rows = chats.iter().map(|chat| {
            let updated = after(" — updated ", &chat["lastUpdatedDateTime"]);
            let id = text(&chat["id"]);
            format!("• {}{updated}\n  chatId={id}", chat_name(chat))
        });
        Ok(shown(format!("Chats for {user}:\n\n{}", lines(rows))))
    }

    async fn chat(&self, app: &Application, args: &Args) -> Result<ToolResult> {
        let chat = arg(args, "chatId");
        if chat.is_empty() {
            return Ok(ToolResult::error("Error: chatId is required."));
        }
        let window = Window::read(args)?;
        let base = format!("/chats/{}/messages", encode(&chat));
        let max = limit(args, 40, 100);
        let messages = self.messages(app, &base, max, &window).await?;
        let (count, label) = (messages.len(), window.label());
        if count == 0 {
            return Ok(ToolResult::text(format!(
                "No messages in this chat{label}."
            )));
        }
        let quotes = self.quotes(app, &base, &messages).await;
        Ok(shown(format!(
            "# Chat transcript ({count} messages{label})\n\n{}",
            transcript(messages, &quotes)
        )))
    }

    async fn teams(&self, app: &Application, args: &Args) -> Result<ToolResult> {
        let user = arg(args, "user");
        let path = match &*user {
            "" => "/teams?$top=50".to_owned(),
            user => format!("/users/{}/joinedTeams?$top=50", encode(user)),
        };
        let mut teams = self.pages(app, &path, 300).await?;
        let search = arg(args, "search").to_lowercase();
        teams.retain(|t| text(&t["displayName"]).to_lowercase().contains(&search));
        if teams.is_empty() {
            return Ok(ToolResult::text(if search.is_empty() {
                "No teams found.".to_owned()
            } else {
                format!("No teams matched \"{}\".", text(&args["search"]))
            }));
        }
        let max = limit(args, 30, 100);
        let rows = teams.iter().take(max).map(|team| {
            format!(
                "• {}{}\n  teamId={}",
                or(&team["displayName"], "(team)"),
                after(" — ", &team["description"]),
                text(&team["id"]),
            )
        });
        let more = match teams.len().saturating_sub(max) {
            0 => String::new(),
            more => format!("\n\n({more} more not shown — refine with search or raise limit.)"),
        };
        Ok(shown(format!("Teams:\n\n{}{more}", lines(rows))))
    }

    async fn channels(&self, app: &Application, args: &Args) -> Result<ToolResult> {
        let team = arg(args, "teamId");
        if team.is_empty() {
            return Ok(ToolResult::error("Error: teamId is required."));
        }
        let path = format!("/teams/{}/channels", encode(&team));
        let mut channels = self.pages(app, &path, 200).await?;
        let search = arg(args, "search").to_lowercase();
        channels.retain(|c| text(&c["displayName"]).to_lowercase().contains(&search));
        if channels.is_empty() {
            return Ok(ToolResult::text("No channels found."));
        }
        let rows = channels.iter().take(limit(args, 50, 100)).map(|channel| {
            format!(
                "• {}{}\n  channelId={}",
                or(&channel["displayName"], "(channel)"),
                after(" — ", &channel["description"]),
                text(&channel["id"]),
            )
        });
        Ok(shown(format!("Channels:\n\n{}", lines(rows))))
    }

    async fn channel(&self, app: &Application, args: &Args) -> Result<ToolResult> {
        let (team, channel) = (arg(args, "teamId"), arg(args, "channelId"));
        if team.is_empty() || channel.is_empty() {
            return Ok(ToolResult::error(
                "Error: teamId and channelId are required.",
            ));
        }
        let window = Window::read(args)?;
        let base = channel_messages(&team, &channel);
        let max = limit(args, 30, 100);
        let messages = self.messages(app, &base, max, &window).await?;
        let (count, label) = (messages.len(), window.label());
        if count == 0 {
            return Ok(ToolResult::text(format!(
                "No messages in this channel{label}."
            )));
        }
        let quotes = self.quotes(app, &base, &messages).await;
        Ok(shown(format!(
            "# Channel messages ({count}{label})\n\n{}",
            transcript(messages, &quotes)
        )))
    }

    /// El texto entero de lo que se cita. El que no se puede leer —lo borraron, es de un hilo— queda afuera: la
    /// respuesta trae un resumen.
    async fn quotes(
        &self,
        app: &Application,
        base: &str,
        messages: &[Value],
    ) -> HashMap<String, Quote> {
        let mut ids: Vec<String> = Vec::new();
        for reference in messages.iter().flat_map(references) {
            if !reference.id.is_empty() && !ids.contains(&reference.id) {
                ids.push(reference.id);
            }
        }
        ids.truncate(MAX_QUOTES);
        let all = ids.into_iter().map(|id| async move {
            let path = format!("{base}/{}", encode(&id));
            let message = self.graph(app, &path).await.ok()?;
            let from = &message["from"];
            let author = name_of(from).trim().to_owned();
            let text = body_of(&message);
            Some((id, Quote { author, text }))
        });
        join_all(all).await.into_iter().flatten().collect()
    }

    async fn images(&self, app: &Application, args: &Args) -> Result<ToolResult> {
        let get = |name| arg(args, name);
        let (message, chat) = (get("messageId"), get("chatId"));
        let (team, channel) = (get("teamId"), get("channelId"));
        if message.is_empty() {
            return Ok(ToolResult::error("Error: messageId is required."));
        }
        let messages = if !chat.is_empty() {
            format!("/chats/{}/messages", encode(&chat))
        } else if !team.is_empty() && !channel.is_empty() {
            channel_messages(&team, &channel)
        } else {
            return Ok(ToolResult::error(
                "Error: provide chatId (for a chat) OR teamId + channelId (for a channel).",
            ));
        };
        let base = format!("{messages}/{}", encode(&message));
        let max = limit(args, 5, 10);
        let message = self.graph(app, &base).await?;
        let mut images = Vec::new();
        let mut notes = Vec::new();

        for id in hosted_images(&message) {
            if images.len() == max {
                break;
            }
            match self.hosted(app, &base, &id).await {
                Ok(Some(image)) => images.push(image),
                Ok(None) => notes.push("skipped a large inline image (>5 MB)".to_owned()),
                Err(e) => notes.push(format!("inline image: {e}")),
            }
        }

        // Una captura compartida como archivo está en SharePoint, no en el mensaje.
        let files = list(&message["attachments"]).iter();
        let files: Vec<_> = files
            .filter(|file| IMAGE.is_match(&text(&file["name"])))
            .collect();
        for file in &files {
            let (name, link) = (text(&file["name"]), text(&file["contentUrl"]));
            if images.len() == max {
                break;
            }
            if link.is_empty() {
                continue;
            }
            match self.shared(app, &link).await {
                Ok(Shared::Image(image)) => images.push(image),
                Ok(Shared::Missing) => notes.push(format!("no download URL for \"{name}\"")),
                Ok(Shared::Large) => notes.push(format!("skipped large attachment \"{name}\"")),
                Err(e) => notes.push(format!("attachment \"{name}\": {e}")),
            }
        }

        if images.is_empty() {
            let why = if notes.is_empty() {
                ".".to_owned()
            } else {
                format!(" — {}.", notes.join("; "))
            };
            let hint = if files.is_empty() {
                ""
            } else {
                " Image file-attachments need the Files.Read.All (or Sites.Read.All) permission on the Teams app."
            };
            return Ok(ToolResult::error(format!(
                "No images could be returned{why}{hint}"
            )));
        }
        let mut head = format!("{} image(s) from the message", images.len());
        if !notes.is_empty() {
            head.push_str(&format!("\n({})", notes.join("; ")));
        }
        let mut out = ToolResult::text(head);
        out.content.extend(images);
        Ok(out)
    }

    /// Una imagen pegada en el mensaje. `None` si es demasiado grande.
    async fn hosted(&self, app: &Application, base: &str, id: &str) -> Result<Option<Value>> {
        let url = url(&format!("{base}/hostedContents/{}/$value", encode(id)))?;
        let reply = self.send(app, image_request(url)).await?;
        if reply.status == 404 {
            bail!("Hosted content not found.");
        }
        if !reply.ok() {
            bail!("Graph HTTP {}", reply.status);
        }
        if reply.body.len() > MAX_IMAGE {
            return Ok(None);
        }
        image(reply.body).await.map(Some)
    }

    async fn shared(&self, app: &Application, link: &str) -> Result<Shared> {
        let id = BASE64_URL_SAFE_NO_PAD.encode(link);
        let item = self
            .graph(app, &format!("/shares/u!{id}/driveItem"))
            .await?;
        let link = first([&item["@microsoft.graph.downloadUrl"]]);
        if link.is_empty() {
            return Ok(Shared::Missing);
        }
        if number(item.get("size")) > MAX_IMAGE as f64 {
            return Ok(Shared::Large);
        }
        // La dirección ya viene firmada: no lleva la credencial, y puede ser de cualquier lado.
        let mut request = image_request(link);
        request.redirect = Redirect::Follow;
        request.strict = true;
        let reply = self.host.send(request).await?;
        if !reply.ok() {
            bail!("Download failed: HTTP {}", reply.status);
        }
        if reply.body.len() > MAX_IMAGE {
            return Ok(Shared::Large);
        }
        image(reply.body).await.map(Shared::Image)
    }
}

enum Shared {
    Image(Value),
    /// Graph no dijo de dónde bajarla.
    Missing,
    Large,
}

/// Un byte más que el tope alcanza para saber que se pasó.
fn image_request(url: String) -> Request {
    let mut request = Request::new("GET", url);
    request.max_bytes = MAX_IMAGE + 1;
    request.truncate = true;
    request
}

fn read(reply: Reply) -> Result<Value> {
    if reply.status == 404 {
        bail!("Not found (check the team / channel / chat / user id).");
    }
    let data = reply.json();
    if !reply.ok() {
        bail!("{}", error_of(&data, reply.status));
    }
    Ok(data)
}

/// La imagen lista para un modelo, o por qué no se puede. Se mira qué trae el archivo y no lo que dice ser: una
/// página de error con nombre de foto llegaba en blanco.
async fn image(file: Vec<u8>) -> Result<Value> {
    let (file, mime) = match &file[..] {
        [0x89, b'P', b'N', b'G', _, _, _, _, ..] => (file, "image/png"),
        [0xff, 0xd8, 0xff, ..] => (file, "image/jpeg"),
        [b'G', b'I', b'F', b'8', b'7' | b'9', b'a', ..] => (file, "image/gif"),
        [b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'E', b'B', b'P', ..] => (file, "image/webp"),
        // Las fotos de un iPhone: ningún modelo las abre.
        [_, _, _, _, b'f', b't', b'y', b'p', brand @ ..] if is_heic(brand) => {
            let jpeg = match worker::run(Job::Jpeg, file).await {
                Ok(jpeg) => jpeg,
                Err(e) => bail!("HEIC could not be converted: {e}"),
            };
            if jpeg.len() > MAX_IMAGE {
                bail!("converted from HEIC but the JPEG exceeds 5 MB");
            }
            (jpeg, "image/jpeg")
        }
        _ => bail!("{}", not_an_image(&file)),
    };
    Ok(json!({ "type": "image", "data": BASE64_STANDARD.encode(file), "mimeType": mime }))
}

fn is_heic(brand: &[u8]) -> bool {
    let known: [&[u8]; 9] = [
        b"heic", b"heix", b"heim", b"heis", b"hevc", b"hevx", b"mif1", b"msf1", b"heif",
    ];
    known.iter().any(|known| brand.starts_with(known))
}

fn not_an_image(file: &[u8]) -> String {
    match file {
        [] => return "empty response".into(),
        [_, _, _, _, b'f', b't', b'y', b'p', a, b, c, d, ..] => {
            let brand = String::from_utf8_lossy(&[*a, *b, *c, *d]).into_owned();
            let brand = brand.trim();
            return format!("unsupported format ({brand}), not displayable");
        }
        [b'I', b'I', ..] => return "TIFF, not a displayable format".into(),
        [b'B', b'M', ..] => return "BMP, not a displayable format".into(),
        _ => {}
    }
    let head = String::from_utf8_lossy(&file[..file.len().min(64)]).to_lowercase();
    let head = head.trim_start();
    if head.starts_with("<!doctype") || head.starts_with("<html") {
        return "got a web page, not an image (likely an auth/permission redirect)".into();
    }
    format!("not a recognisable image ({} bytes)", file.len())
}

fn channel_messages(team: &str, channel: &str) -> String {
    let (team, channel) = (encode(team), encode(channel));
    format!("/teams/{team}/channels/{channel}/messages")
}

fn limit(args: &Args, default: usize, max: usize) -> usize {
    let n = number(args.get("limit"));
    if n.is_finite() {
        n.clamp(1.0, max as f64) as usize
    } else {
        default
    }
}

fn shown(mut text: String) -> ToolResult {
    if let Some((end, _)) = text.char_indices().nth(MAX_OUTPUT) {
        text.truncate(end);
        text.push_str("\n\n[…truncated — output exceeded 60,000 characters]");
    }
    ToolResult::text(text)
}

fn lines(rows: impl Iterator<Item = String>) -> String {
    rows.collect::<Vec<_>>().join("\n")
}

fn or(value: &Value, default: &str) -> String {
    if truthy(value) {
        text(value)
    } else {
        default.to_owned()
    }
}

/// Un dato que puede faltar, con lo que va delante.
fn after(before: &str, value: &Value) -> String {
    if truthy(value) {
        format!("{before}{}", text(value))
    } else {
        String::new()
    }
}

fn chat_name(chat: &Value) -> String {
    let kind = text_or(&chat["chatType"], "chat");
    let members = list(&chat["members"]).iter().map(|m| &m["displayName"]);
    let members: Vec<_> = members.filter(|name| truthy(name)).map(text).collect();
    let name = if truthy(&chat["topic"]) {
        text(&chat["topic"])
    } else if members.is_empty() {
        kind.clone()
    } else {
        members.join(", ")
    };
    format!("{name} [{kind}]")
}

/// Una fecha ISO 8601. Sin zona es UTC, como las que da Graph.
fn instant(text: &str) -> Option<OffsetDateTime> {
    let (date, time) = match text.split_once(['T', 't', ' ']) {
        Some((date, time)) => (date, Some(time)),
        None => (text, None),
    };
    let date = Date::parse(date, format_description!("[year]-[month]-[day]")).ok()?;
    let Some(time) = time else {
        return Some(PrimitiveDateTime::new(date, Time::MIDNIGHT).assume_utc());
    };
    let (time, offset) = if let Some(time) = time.strip_suffix(['Z', 'z']) {
        (time, UtcOffset::UTC)
    } else if let Some(at) = time.rfind(['+', '-']) {
        let format = format_description!("[offset_hour sign:mandatory]:[offset_minute]");
        (&time[..at], UtcOffset::parse(&time[at..], format).ok()?)
    } else {
        (time, UtcOffset::UTC)
    };
    let format =
        format_description!("[hour]:[minute][optional [:[second][optional [.[subsecond]]]]]");
    let time = Time::parse(time, format).ok()?;
    let at = PrimitiveDateTime::new(date, time).assume_offset(offset);
    // En JavaScript una fecha no guarda más que milésimas.
    let below = i64::from(at.nanosecond() % 1_000_000);
    at.checked_sub(Duration::nanoseconds(below))
}

/// Cuándo se mandó un mensaje. Si no lo dice es del principio de los tiempos, y si no se entiende, `None`.
fn sent_at(message: &Value) -> Option<OffsetDateTime> {
    match &message["createdDateTime"] {
        Value::Null => Some(OffsetDateTime::UNIX_EPOCH),
        at => instant(&text(at)),
    }
}

fn body_of(message: &Value) -> String {
    let content = text(&message["body"]["content"]);
    if message["body"]["contentType"] == "html" {
        to_markdown(&content)
    } else {
        content.trim().to_owned()
    }
}

fn name_of(from: &Value) -> String {
    let names = ["user", "application"].map(|kind| &from[kind]["displayName"]);
    text(
        names
            .into_iter()
            .find(|n| !n.is_null())
            .unwrap_or(&Value::Null),
    )
}

/// Las imágenes pegadas en un mensaje, sin repetir.
fn hosted_images(message: &Value) -> Vec<String> {
    let content = text(&message["body"]["content"]);
    let mut out: Vec<String> = Vec::new();
    for found in HOSTED.captures_iter(&content) {
        if !out.iter().any(|id| *id == found[1]) {
            out.push(found[1].to_owned());
        }
    }
    out
}

/// Los mensajes que cita uno. Teams no copia el texto: manda un adjunto con un JSON que dice cuál es.
fn references(message: &Value) -> Vec<Reference> {
    let attachments = list(&message["attachments"]).iter();
    let quoted = attachments.filter(|a| a["contentType"] == "messageReference");
    let read = quoted.map(|a| {
        let parsed;
        let content = match &a["content"] {
            Value::String(text) => {
                parsed = serde_json::from_str(text).unwrap_or_default();
                &parsed
            }
            other => other,
        };
        let id = Some(&content["messageId"]).filter(|id| !id.is_null());
        let preview = text(&content["messagePreview"]);
        let preview = if preview.contains('<') {
            to_markdown(&preview)
        } else {
            preview
        };
        Reference {
            id: text(id.unwrap_or(&a["id"])).trim().to_owned(),
            preview: preview.trim().to_owned(),
            sender: name_of(&content["messageSender"]).trim().to_owned(),
        }
    });
    read.filter(|r| !r.id.is_empty() || !r.preview.is_empty())
        .collect()
}

/// Los mensajes del más viejo al más nuevo, para leer de corrido.
fn transcript(mut messages: Vec<Value>, quotes: &HashMap<String, Quote>) -> String {
    messages.sort_by_key(|m| sent_at(m).unwrap_or(OffsetDateTime::UNIX_EPOCH));
    let mut out = Vec::new();
    for message in &messages {
        let at = text(&message["createdDateTime"]);
        let kind = &message["messageType"];
        if truthy(kind) && *kind != "message" {
            out.push(format!("— [{at}] (system: {})", text(kind)));
            continue;
        }
        let from = &message["from"];
        let author = first([
            &from["user"]["displayName"],
            &from["application"]["displayName"],
        ]);
        let author = if author.is_empty() {
            "(unknown)"
        } else {
            &author
        };
        out.push(format!("[{at}] {author}:"));
        // Primero lo que se cita: es a lo que contesta.
        out.extend(
            references(message)
                .iter()
                .map(|r| quote(r, quotes.get(&r.id))),
        );
        let body = body_of(message);
        if !body.is_empty() {
            out.push(body);
        }
        // El id va siempre que haya algo para buscar, así el modelo no lo inventa.
        let id = text(&message["id"]);
        let files = list(&message["attachments"]).iter();
        let files = files.filter(|a| a["contentType"] != "messageReference");
        let files = files.map(|a| first([&a["name"], &a["contentType"]]));
        let files: Vec<_> = files.filter(|name| !name.is_empty()).collect();
        if !files.is_empty() {
            out.push(format!(
                "  📎 {} — messageId=\"{id}\" (get images with teams_get_message_images)",
                files.join(", ")
            ));
        }
        let images = hosted_images(message).len();
        if images > 0 {
            out.push(format!(
                "  🖼️ {images} inline image(s) — messageId=\"{id}\" (view with teams_get_message_images)"
            ));
        }
        if truthy(&message["deletedDateTime"]) {
            out.push("  (deleted)".into());
        }
        out.push(String::new());
    }
    out.join("\n")
}

fn quote(reference: &Reference, found: Option<&Quote>) -> String {
    let pick = |full: Option<&String>, short: &String| {
        full.filter(|t| !t.is_empty()).unwrap_or(short).clone()
    };
    let who = pick(found.map(|q| &q.author), &reference.sender);
    let who = if who.is_empty() { "someone" } else { &who };
    let said = pick(found.map(|q| &q.text), &reference.preview);
    let said = said.split_whitespace().collect::<Vec<_>>().join(" ");
    if said.is_empty() {
        return format!(
            "  ↩️ In reply to {who} — the quoted message could not be retrieved (messageId=\"{}\")",
            reference.id
        );
    }
    format!("  ↩️ In reply to {who}: \"{}\"", clip(&said, MAX_QUOTE))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plugins::replay::{self, Replay};

    #[tokio::test]
    async fn it_does_what_the_typescript_does() {
        let recorded = include_str!("../../../tests/fixtures/plugins/teams.json");
        replay::check(recorded, |host| Box::new(Teams::new(host))).await;
    }

    #[test]
    fn dates_are_read_like_javascript_reads_them() {
        let read = |text| instant(text).map(timestamp);
        for (text, expected) in [
            ("2026-07-02", "2026-07-02T00:00:00.000Z"),
            ("2026-07-02T10:20Z", "2026-07-02T10:20:00.000Z"),
            ("2026-07-02 10:20:30", "2026-07-02T10:20:30.000Z"),
            ("2026-07-02T10:20:30.1239-03:00", "2026-07-02T13:20:30.123Z"),
        ] {
            assert_eq!(read(text).as_deref(), Some(expected), "{text}");
        }
        for text in [
            "ayer",
            "2026-13-01",
            "2026-07-02T",
            "07/02/2026",
            "2026-07-02T10:20+3",
        ] {
            assert_eq!(read(text), None, "{text}");
        }
    }

    /// Lo hace otra biblioteca, así que el JPEG no es idéntico al del TS.
    #[tokio::test]
    async fn an_iphone_photo_becomes_a_jpeg() {
        let photo = include_bytes!("../../../tests/fixtures/text/photo.heic");
        let shown = image(photo.to_vec()).await.unwrap();
        assert_eq!(shown["mimeType"], "image/jpeg");
        let jpeg = BASE64_STANDARD
            .decode(shown["data"].as_str().unwrap())
            .unwrap();
        assert!(jpeg.starts_with(b"\xff\xd8\xff") && jpeg.ends_with(b"\xff\xd9"));
        let broken = image(photo[..photo.len() / 2].to_vec()).await.unwrap_err();
        assert!(broken
            .to_string()
            .starts_with("HEIC could not be converted: "));
    }

    #[tokio::test]
    async fn an_id_cannot_leave_its_path() {
        let teams = Teams::new(Arc::new(Replay::at(0)));
        let config = json!({ "tenantId": "t", "clientId": "c", "clientSecret": "s" });
        let args = json!({ "chatId": ".." });
        let (args, config) = (args.as_object().unwrap(), config.as_object().unwrap());
        let got = teams.run("teams_read_chat", args, config).await;
        assert_eq!(got.unwrap_err().to_string(), "Not a valid id or path.");
    }
}
