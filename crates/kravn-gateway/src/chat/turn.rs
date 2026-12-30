//! Un turno del chat: la persona escribe, el modelo contesta y, si hace falta, usa herramientas en el medio. Espejo
//! de `ChatService.send`.
//!
//! El chat, las automatizaciones y A2A pasan todos por acá, así que los controles son los mismos para los tres.

use super::tools::{gather, Toolbox};
use super::{context, tools::Entry};
use crate::auth::AuthUser;
use crate::contracts::chat::UpdateConversation;
use crate::contracts::llm::ProviderType;
use crate::db::a2a;
use crate::db::attachments::{self, NewAttachment};
use crate::db::conversations::{self, Conversation, Message as Stored};
use crate::db::llm::{self as providers, Provider};
use crate::llm::{Message, Prompt, Said, Tool};
use crate::mcp::registry::describe;
use crate::otel;
use crate::plugins::js;
use crate::plugins::manager::Denied;
use crate::plugins::sdk::{Call, File};
use crate::services::App;
use crate::text::extract::kind_of;
use anyhow::{bail, Context, Result};
use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use serde::Serialize;
use serde_json::{json, Map, Value};

const GONE: &str = "Conversation not found.";
const NO_ANSWER: &str = "(no response)";
/// Cuántas veces se acorta una conversación que no entra en el modelo.
const TRIMS: usize = 6;
const MAX_FILES: usize = 10;
const MAX_FILE_BYTES: usize = 15 * 1024 * 1024;

/// Lo que se ve mientras corre.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Progress {
    #[serde(rename_all = "camelCase")]
    Round {
        round: u64,
        max_rounds: u64,
    },
    Thinking {
        text: String,
    },
    Tool {
        name: String,
    },
    ToolResult {
        name: String,
        ok: bool,
    },
}

/// Para mirar, no para decidir: el turno no depende de que alguien lo esté viendo.
pub type Report<'a> = &'a (dyn Fn(Progress) + Send + Sync);

pub struct Turn<'a> {
    pub conversation_id: &'a str,
    pub content: &'a str,
    /// Los archivos que se mandan con el mensaje, ya subidos.
    pub attachments: &'a [String],
    /// Lo manda una automatización, no una persona.
    pub automated: bool,
    /// La tarea de A2A que lo pidió. Si se cancela, el turno se corta.
    pub task: Option<&'a str>,
}

/// Manda un mensaje y devuelve la respuesta, ya guardada. El error es para mostrar.
pub async fn send(
    app: &App,
    user: &AuthUser,
    turn: Turn<'_>,
    report: Report<'_>,
) -> Result<Stored> {
    let db = &app.db;
    let chat = conversations::by_id(db, &user.id, turn.conversation_id).await?;
    let chat = chat.context(GONE)?;
    // Contestarle a una automatización es quedarse con la conversación, aunque después el modelo falle.
    if !turn.automated && chat.automation_id.is_some() {
        conversations::adopt(db, &user.id, &chat.id).await?;
    }
    let provider = providers::by_id(db, &chat.provider_id).await?;
    let provider = provider.context("The conversation has no valid LLM provider.")?;
    if !provider.enabled {
        bail!("The LLM provider of this conversation is disabled.");
    }
    model_allowed(&app.settings.get().security.allowed_models, &chat.model)?;
    app.usage.check_tokens().await?;

    let tools = gather(app, user, &chat).await?;
    let endpoint = tools.endpoint.as_deref();
    let screened = context::screen(app, user, endpoint, turn.content).await;
    let screened = screened.map_err(|error| match error.downcast_ref::<Denied>() {
        Some(denied) => anyhow::anyhow!("Message blocked by policy: {denied}"),
        None => error,
    })?;
    keep_question(app, user, &chat, &turn, &screened).await?;

    // A Gemini todavía no se le ofrecen herramientas.
    let can_call = provider.kind != ProviderType::Gemini;
    let can_run_code = can_call && tools.interpreter;
    let files = attachments::files(db, &user.id, &chat.id).await?;
    let mut messages = vec![Message::System(
        context::system(app, user, &chat, endpoint, can_run_code).await?,
    )];
    messages.extend(context::history(app, user, &chat, endpoint, &files).await?);
    let mut talk = Talk {
        app,
        user,
        chat: &chat,
        provider: &provider,
        messages,
        trimmed: false,
        files: context::workspace(files),
        made: Vec::new(),
        task: turn.task,
        report,
    };
    let mut answer = if can_call && !tools.offered.is_empty() {
        talk.with_tools(&tools).await?
    } else {
        talk.ask(&[]).await?.text
    };
    if answer.is_empty() {
        answer = NO_ANSWER.into();
    }
    if talk.trimmed {
        answer += "\n\n---\n\n_ℹ️ This conversation got long, so the oldest messages were left out to fit the model’s context window. For full context, start a new chat._";
    }
    let made = talk.made;
    let reply = conversations::add_message(db, &user.id, &chat.id, "assistant", &answer, None);
    let reply = reply.await?.context(GONE)?;
    if !made.is_empty() {
        attachments::link(db, &user.id, &chat.id, &reply.id, &made).await?;
    }
    Ok(reply)
}

/// `*` vale por cualquier texto. Sin lista, se permite cualquiera.
fn model_allowed(allowed: &[String], model: &str) -> Result<()> {
    if allowed.is_empty() || allowed.iter().any(|pattern| like(pattern, model)) {
        return Ok(());
    }
    bail!(
        "Model \"{model}\" is not allowed by policy. Allowed: {}.",
        allowed.join(", ")
    )
}

fn like(pattern: &str, text: &str) -> bool {
    let Some((start, rest)) = pattern.split_once('*') else {
        return pattern == text;
    };
    let Some(mut text) = text.strip_prefix(start) else {
        return false;
    };
    let (middle, end) = rest.rsplit_once('*').unwrap_or(("", rest));
    for part in middle.split('*') {
        match text.find(part) {
            Some(at) => text = &text[at + part.len()..],
            None => return false,
        }
    }
    text.ends_with(end)
}

/// Guarda lo que escribió la persona y, aparte, lo que recibe el modelo si los controles lo cambiaron.
async fn keep_question(
    app: &App,
    user: &AuthUser,
    chat: &Conversation,
    turn: &Turn<'_>,
    screened: &str,
) -> Result<()> {
    let db = &app.db;
    let first = conversations::messages(db, &user.id, &chat.id)
        .await?
        .is_empty();
    let kept =
        conversations::add_message(db, &user.id, &chat.id, "user", turn.content, Some(screened));
    let kept = kept.await?.context(GONE)?;
    if !turn.attachments.is_empty() {
        attachments::link(db, &user.id, &chat.id, &kept.id, turn.attachments).await?;
    }
    // La primera pregunta le da nombre al chat. Las automatizaciones ya le pusieron el suyo.
    if first && !turn.automated {
        let changes = UpdateConversation {
            title: Some(turn.content.chars().take(60).collect()),
            ..UpdateConversation::default()
        };
        return conversations::update(db, &user.id, &chat.id, changes).await;
    }
    conversations::touch(db, &user.id, &chat.id).await
}

struct Talk<'a> {
    app: &'a App,
    user: &'a AuthUser,
    chat: &'a Conversation,
    provider: &'a Provider,
    messages: Vec<Message>,
    /// Se sacaron mensajes viejos para que entre.
    trimmed: bool,
    /// Los archivos del chat, más los que van haciendo las herramientas.
    files: Vec<File>,
    /// Los adjuntos que salieron de este turno.
    made: Vec<String>,
    task: Option<&'a str>,
    report: Report<'a>,
}

impl Talk<'_> {
    /// Se mira en la base porque la cancelación puede entrar por otra réplica.
    async fn still_wanted(&self) -> Result<()> {
        match self.task {
            Some(id) if !a2a::is_open(&self.app.db, id).await? => bail!("The task was canceled."),
            _ => Ok(()),
        }
    }

    async fn with_tools(&mut self, tools: &Toolbox) -> Result<String> {
        let max_rounds = match self.app.settings.get().governance.chat_max_tool_rounds {
            0 => 12,
            rounds => rounds,
        };
        for round in 1..=max_rounds {
            (self.report)(Progress::Round { round, max_rounds });
            let said = self.ask(&tools.offered).await?;
            if said.tool_calls.is_empty() {
                return Ok(said.text);
            }
            // Nadie leería lo que devuelvan las de la última vuelta. El texto que vino con ellas es un anuncio de lo
            // que iba a hacer, no la respuesta: hay que decir que quedó sin terminar.
            if round == max_rounds {
                return Ok(unfinished(said.text.trim(), max_rounds));
            }
            let calls = said.tool_calls.clone();
            self.messages.push(Message::Assistant(said));
            for call in &calls {
                self.still_wanted().await?;
                let result = self.call(tools, call).await;
                self.messages.push(result);
            }
        }
        unreachable!("la última vuelta siempre devuelve algo")
    }

    /// Le pide al modelo lo que sigue. Si la conversación no entra, saca lo más viejo y prueba de nuevo.
    async fn ask(&mut self, tools: &[Tool]) -> Result<Said> {
        self.still_wanted().await?;
        let app = self.app;
        let mut left = TRIMS;
        let reply = loop {
            let prompt = Prompt {
                model: &self.chat.model,
                messages: &self.messages,
                tools,
                web_search: self.chat.web_search,
            };
            let kind = json!(self.provider.kind);
            let kind = kind.as_str().unwrap_or_default();
            let asked = otel::span(
                || format!("llm.chat {kind}"),
                || {
                    vec![
                        ("llm.provider", kind.into()),
                        ("llm.model", self.chat.model.as_str().into()),
                    ]
                },
                app.models.complete(self.provider, &prompt),
            );
            match asked.await {
                Ok(reply) => break reply,
                Err(failure)
                    if failure.context_overflow && left > 0 && trim(&mut self.messages) =>
                {
                    left -= 1;
                    self.trimmed = true;
                    tracing::info!(
                        messages = self.messages.len(),
                        "chat: trimmed oldest context after overflow, retrying"
                    );
                }
                Err(failure) => return Err(failure.into()),
            }
        };
        let (user, model) = (Some(self.user.id.as_str()), &self.chat.model);
        let used = reply.tokens;
        app.usage
            .count_tokens(user, model, used.input, used.output)
            .await;
        let text = reply.said.thinking();
        if !text.is_empty() {
            (self.report)(Progress::Thinking { text });
        }
        Ok(reply.said)
    }

    /// Un error de la herramienta se lo cuenta al modelo, que puede probar otra cosa.
    async fn call(&mut self, tools: &Toolbox, call: &Value) -> Message {
        let function = &call["function"];
        let name = function["name"].as_str().unwrap_or_default().to_owned();
        (self.report)(Progress::Tool { name: name.clone() });
        let done = match tools.get(&name) {
            Some(entry) => self.use_tool(entry, &function["arguments"]).await,
            None => Err(anyhow::anyhow!("unknown tool {name}")),
        };
        let ok = done.is_ok();
        let content = done.unwrap_or_else(|error| format!("Error: {}", describe(&error)));
        (self.report)(Progress::ToolResult {
            name: name.clone(),
            ok,
        });
        Message::Tool {
            call_id: call["id"].as_str().unwrap_or_default().into(),
            name,
            content,
        }
    }

    async fn use_tool(&mut self, entry: &Entry, arguments: &Value) -> Result<String> {
        let call = Call {
            // A un servidor de afuera no le llegan los archivos de la persona.
            files: if entry.plugin {
                self.files.clone()
            } else {
                Vec::new()
            },
            mcp_endpoint_id: entry.endpoint.clone(),
            model: Some(self.chat.model.clone()),
            client_label: Some("chat".into()),
            ..Call::default()
        };
        let registry = &self.app.registry;
        let result = registry
            .invoke(
                &entry.tool_id,
                read_arguments(arguments),
                Some(self.user),
                call,
            )
            .await?;
        let files = js::list(&result["files"]);
        if files.is_empty() {
            return Ok(js::stringify(&result));
        }
        // Los archivos solo valen si vienen de un plugin de Kravn.
        if !entry.plugin {
            return Ok(js::stringify(&json!({ "content": result["content"] })));
        }
        let names = self.keep_files(files).await?;
        Ok(js::stringify(
            &json!({ "content": result["content"], "files": names }),
        ))
    }

    /// Los guarda para que la persona los baje, y los deja a mano de las herramientas que siguen. Al modelo le llegan
    /// solo los nombres.
    async fn keep_files(&mut self, files: &[Value]) -> Result<Vec<Value>> {
        let mut names = Vec::new();
        let mut total = 0;
        for file in files {
            let Ok(file) = serde_json::from_value::<File>(file.clone()) else {
                continue;
            };
            let Ok(bytes) = STANDARD.decode(&file.b64) else {
                continue;
            };
            if self.made.len() >= MAX_FILES {
                break;
            }
            if total + bytes.len() > MAX_FILE_BYTES {
                continue;
            }
            total += bytes.len();
            let mime = file.mime.as_deref().filter(|m| !m.is_empty());
            let new = NewAttachment {
                conversation_id: &self.chat.id,
                name: &file.name,
                mime: mime.unwrap_or("application/octet-stream"),
                size: bytes.len() as i64,
                kind: kind_of(&file.name, "").as_str(),
                text: "",
                b64: &file.b64,
            };
            let kept = attachments::create(&self.app.db, &self.user.id, new).await?;
            self.made.push(kept.context(GONE)?.id);
            names.push(json!({ "name": file.name }));
            // Con el mismo nombre queda la última: es la que acaba de hacer.
            self.files.retain(|f| f.name != file.name);
            self.files.push(file);
        }
        Ok(names)
    }
}

fn read_arguments(arguments: &Value) -> Map<String, Value> {
    let arguments = arguments.as_str().unwrap_or_default();
    serde_json::from_str(arguments).unwrap_or_default()
}

fn unfinished(partial: &str, max_rounds: u64) -> String {
    let notice = format!(
        "⚠️ **Incomplete** — stopped after {max_rounds} tool rounds for this message (the safety limit), \
         so the analysis above is unfinished. Ask me to continue, or an operator can raise \
         \"Chat: max tool rounds per message\" in Settings → Governance."
    );
    if partial.is_empty() {
        return notice;
    }
    format!("{partial}\n\n---\n\n{notice}")
}

/// Saca el mensaje más viejo de la conversación. La pregunta actual y lo que vino después no se tocan. `false` si no
/// queda nada para sacar.
fn trim(messages: &mut Vec<Message>) -> bool {
    let is_user = |m: &Message| matches!(m, Message::User { .. });
    let Some(question) = messages.iter().rposition(is_user).filter(|at| *at > 1) else {
        return false;
    };
    // Lo primero que queda tiene que ser de la persona: Anthropic no acepta otra cosa.
    let next = messages[2..=question].iter().position(is_user);
    let next = next.map_or(question, |at| at + 2);
    messages.drain(1..next);
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_allowed_models_accept_wildcards() {
        for (pattern, model, expected) in [
            ("claude-opus", "claude-opus", true),
            ("claude-opus", "claude-opus-5", false),
            ("claude-*", "claude-opus", true),
            ("claude-*", "otro-claude-opus", false),
            ("*-mini", "gpt-mini", true),
            ("*-mini", "gpt-mini-2", false),
            ("a*b*c", "a-b-b-c", true),
            ("a*b*c", "a-c", false),
            ("ab*ba", "aba", false),
            ("*", "", true),
            ("gpt.4", "gpt-4", false),
        ] {
            assert_eq!(like(pattern, model), expected, "{pattern} {model}");
        }
        assert!(model_allowed(&[], "x").is_ok());
        let error = model_allowed(&["a".into(), "b*".into()], "x").unwrap_err();
        assert_eq!(
            error.to_string(),
            "Model \"x\" is not allowed by policy. Allowed: a, b*."
        );
    }

    fn user(text: &str) -> Message {
        Message::User {
            text: text.into(),
            images: Vec::new(),
        }
    }
    fn assistant(text: &str) -> Message {
        Message::Assistant(Said {
            text: text.into(),
            ..Said::default()
        })
    }
    fn shown(messages: &[Message]) -> String {
        let texts = messages.iter().map(|m| match m {
            Message::System(text) | Message::User { text, .. } => text.as_str(),
            Message::Assistant(said) => said.text.as_str(),
            Message::Tool { content, .. } => content.as_str(),
        });
        texts.collect::<Vec<_>>().join(" ")
    }

    #[test]
    fn trimming_never_touches_the_current_question() {
        let mut messages = vec![
            Message::System("s".into()),
            user("p1"),
            assistant("r1"),
            user("p2"),
            user("p3"),
            assistant("r3"),
            user("p4"),
            assistant("a4"),
            Message::Tool {
                call_id: String::new(),
                name: String::new(),
                content: "t4".into(),
            },
        ];
        let mut steps = Vec::new();
        while trim(&mut messages) {
            steps.push(shown(&messages));
        }
        assert_eq!(
            steps,
            ["s p2 p3 r3 p4 a4 t4", "s p3 r3 p4 a4 t4", "s p4 a4 t4"]
        );
    }

    #[test]
    fn a_turn_cut_short_says_so() {
        assert!(unfinished("", 3).starts_with("⚠️ **Incomplete** — stopped after 3 tool rounds"));
        assert!(unfinished("Voy a mirar.", 3).starts_with("Voy a mirar.\n\n---\n\n⚠️"));
    }

    #[test]
    fn broken_arguments_are_no_arguments() {
        for text in ["", "{", "[1]", "null"] {
            assert!(read_arguments(&json!(text)).is_empty(), "{text}");
        }
        assert_eq!(read_arguments(&json!("{\"a\":1}")).len(), 1);
    }

    #[test]
    fn the_progress_is_what_the_client_reads() {
        for (step, expected) in [
            (
                Progress::Round {
                    round: 1,
                    max_rounds: 12,
                },
                json!({ "type": "round", "round": 1, "maxRounds": 12 }),
            ),
            (
                Progress::ToolResult {
                    name: "t".into(),
                    ok: false,
                },
                json!({ "type": "tool_result", "name": "t", "ok": false }),
            ),
        ] {
            assert_eq!(serde_json::to_value(step).unwrap(), expected);
        }
    }
}
