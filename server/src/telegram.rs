//! People talk to agents on Telegram.
//!
//! `server telegram` runs this as its own process, the only one that holds
//! the bot token. A person links their private chat with a one-time code made
//! in the interface; from then on the bot acts for that person with exactly
//! the rules of the web interface (`tasks::request_task`,
//! `runs::request_message`). It starts tasks, continues conversations when
//! the person replies to an answer, and tells the chat when a task finishes
//! or waits for someone. Approvals and budget raises are never decided here:
//! the bot sends a link to the workspace.
//!
//! Chats that are not linked get only the linking instructions. Group chats
//! are ignored. Everything the bot sends is plain text (no Markdown or HTML),
//! so text from a model cannot change how a message is shown.

use std::{
    collections::HashMap,
    sync::Mutex,
    time::{Duration, Instant},
};

use axum::{Json, Router, extract::State, http::StatusCode, routing::get};
use reqwest::{Client, Url, redirect::Policy};
use secrecy::{ExposeSecret, SecretString};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::PgPool;

use crate::{
    http::{ApiError, AppState, CurrentUser, set_actor},
    runs::request_message,
    tasks::request_task,
};

/// Characters of a link code: no 0/O or 1/I, so it is easy to type.
const CODE_ALPHABET: &[u8; 32] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";
const CODE_LEN: usize = 8;
const CODE_MINUTES: i32 = 10;
/// Wrong codes one chat may send per hour.
const MAX_LINK_ATTEMPTS: u32 = 5;
const ATTEMPT_WINDOW: Duration = Duration::from_secs(60 * 60);
/// Telegram allows 4096 characters per message; keep a margin.
const CHUNK_CHARS: usize = 3500;
/// Seconds Telegram holds a getUpdates call open when there is nothing new.
pub const POLL_SECONDS: u64 = 25;

// ---------------------------------------------------------------------------
// Link codes, from the web interface.

pub(crate) fn routes() -> Router<AppState> {
    Router::new().route(
        "/api/me/telegram",
        get(link_status).delete(unlink).post(new_code),
    )
}

#[derive(Serialize)]
struct LinkStatus {
    linked: bool,
    /// The bot's user name, once `server telegram` has started.
    bot_username: Option<String>,
}

async fn link_status(
    State(state): State<AppState>,
    user: CurrentUser,
) -> Result<Json<LinkStatus>, ApiError> {
    let (linked, bot_username): (bool, Option<String>) = sqlx::query_as(
        "SELECT EXISTS (SELECT 1 FROM telegram_links WHERE user_id = $1), \
                (SELECT bot_username FROM telegram_state)",
    )
    .bind(user.id)
    .fetch_one(&state.pool)
    .await?;
    Ok(Json(LinkStatus {
        linked,
        bot_username,
    }))
}

#[derive(Serialize)]
struct NewCode {
    code: String,
    minutes: i32,
}

/// A random code from the alphabet. 32 symbols divide 256, so taking each
/// byte modulo 32 keeps every symbol equally likely.
fn random_code() -> Result<String, ApiError> {
    let mut bytes = [0u8; CODE_LEN];
    getrandom::fill(&mut bytes).map_err(|_| ApiError::internal())?;
    Ok(bytes
        .iter()
        .map(|byte| CODE_ALPHABET[usize::from(*byte) % CODE_ALPHABET.len()] as char)
        .collect())
}

/// What people type may have spaces, dashes or small letters.
fn normalize_code(text: &str) -> String {
    text.chars()
        .filter(|c| !c.is_whitespace() && *c != '-')
        .collect::<String>()
        .to_ascii_uppercase()
}

fn code_hash(code: &str) -> Vec<u8> {
    Sha256::digest(code.as_bytes()).to_vec()
}

/// A new code for the signed-in person. Earlier unused codes stop working.
async fn new_code(
    State(state): State<AppState>,
    user: CurrentUser,
) -> Result<(StatusCode, Json<NewCode>), ApiError> {
    let code = random_code()?;
    let mut tx = state.pool.begin().await?;
    set_actor(&mut tx, &format!("user:{}", user.id)).await?;
    sqlx::query("DELETE FROM telegram_link_codes WHERE user_id = $1 AND used_at IS NULL")
        .bind(user.id)
        .execute(&mut *tx)
        .await?;
    sqlx::query(
        "INSERT INTO telegram_link_codes (code_sha256, user_id, expires_at) \
         VALUES ($1, $2, now() + make_interval(mins => $3))",
    )
    .bind(code_hash(&code))
    .bind(user.id)
    .bind(CODE_MINUTES)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok((
        StatusCode::CREATED,
        Json(NewCode {
            code,
            minutes: CODE_MINUTES,
        }),
    ))
}

async fn unlink(State(state): State<AppState>, user: CurrentUser) -> Result<StatusCode, ApiError> {
    let mut tx = state.pool.begin().await?;
    set_actor(&mut tx, &format!("user:{}", user.id)).await?;
    sqlx::query("DELETE FROM telegram_links WHERE user_id = $1")
        .bind(user.id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

// ---------------------------------------------------------------------------
// The Bot API.

#[derive(Debug, Clone, Deserialize)]
pub struct Update {
    pub update_id: i64,
    pub message: Option<IncomingMessage>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct IncomingMessage {
    pub message_id: i64,
    pub chat: Chat,
    pub text: Option<String>,
    pub reply_to_message: Option<Box<IncomingMessage>>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Chat {
    pub id: i64,
    #[serde(rename = "type")]
    pub kind: String,
}

#[derive(Deserialize)]
struct Envelope<T> {
    ok: bool,
    result: Option<T>,
}

#[derive(Deserialize)]
struct Me {
    username: String,
}

#[derive(Deserialize)]
struct Sent {
    message_id: i64,
}

/// Calls the Bot API. The token is part of every URL, so URLs are never
/// logged or put in errors, and Debug output hides the token.
pub struct BotApi {
    base: Url,
    token: SecretString,
    http: Client,
}

impl std::fmt::Debug for BotApi {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("BotApi")
            .field("base", &self.base.as_str())
            .field("token", &"[hidden]")
            .finish()
    }
}

/// "123456789:AA..." as BotFather gives it.
fn valid_token(token: &str) -> bool {
    let Some((id, secret)) = token.split_once(':') else {
        return false;
    };
    !id.is_empty()
        && id.len() <= 20
        && id.bytes().all(|b| b.is_ascii_digit())
        && (30..=100).contains(&secret.len())
        && secret
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

impl BotApi {
    /// `api_url` is `https://api.telegram.org` in production; plain http is
    /// accepted only on loopback, for tests.
    pub fn new(api_url: &str, token: SecretString) -> Result<Self, String> {
        let base = Url::parse(api_url).map_err(|_| "TELEGRAM_API_URL is not a valid URL")?;
        let loopback = matches!(base.host_str(), Some("127.0.0.1" | "localhost" | "[::1]"));
        let allowed = (base.scheme() == "https" && base.host_str().is_some())
            || (base.scheme() == "http" && loopback);
        if !allowed || !base.username().is_empty() || base.password().is_some() {
            return Err("TELEGRAM_API_URL must use https, or http on loopback only".to_string());
        }
        if !valid_token(token.expose_secret()) {
            return Err("TELEGRAM_BOT_TOKEN does not look like a bot token".to_string());
        }
        // reqwest is built without a bundled crypto backend. Use aws-lc-rs,
        // as every service does. Ignored if one is already installed.
        let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
        let http = Client::builder()
            .timeout(Duration::from_secs(POLL_SECONDS + 15))
            .connect_timeout(Duration::from_secs(10))
            .redirect(Policy::none())
            .https_only(base.scheme() == "https")
            .build()
            .map_err(|_| "could not build the HTTP client")?;
        Ok(Self { base, token, http })
    }

    async fn call<T: DeserializeOwned>(&self, method: &str, body: Value) -> Result<T, String> {
        let url = format!(
            "{}/bot{}/{method}",
            self.base.as_str().trim_end_matches('/'),
            self.token.expose_secret()
        );
        let response = self
            .http
            .post(url)
            .header(reqwest::header::CONTENT_TYPE, "application/json")
            .body(body.to_string())
            .send()
            .await
            .map_err(|error| format!("telegram {method}: {}", error.without_url()))?;
        let status = response.status();
        let bytes = response
            .bytes()
            .await
            .map_err(|_| format!("telegram {method}: unreadable answer ({status})"))?;
        let envelope: Envelope<T> = serde_json::from_slice(&bytes)
            .map_err(|_| format!("telegram {method}: unreadable answer ({status})"))?;
        match (envelope.ok, envelope.result) {
            (true, Some(result)) => Ok(result),
            // The description is not passed on: it is the service's text.
            _ => Err(format!("telegram {method}: refused ({status})")),
        }
    }

    pub async fn username(&self) -> Result<String, String> {
        Ok(self.call::<Me>("getMe", json!({})).await?.username)
    }

    pub async fn updates(&self, offset: i64) -> Result<Vec<Update>, String> {
        self.call(
            "getUpdates",
            json!({ "offset": offset, "timeout": POLL_SECONDS, "allowed_updates": ["message"] }),
        )
        .await
    }

    /// Sends plain text and returns the message id.
    pub async fn send(&self, chat_id: i64, text: &str) -> Result<i64, String> {
        let sent: Sent = self
            .call(
                "sendMessage",
                json!({ "chat_id": chat_id, "text": text, "link_preview_options": { "is_disabled": true } }),
            )
            .await?;
        Ok(sent.message_id)
    }
}

/// Splits long text into Telegram-sized pieces, at line ends when possible.
pub fn chunks(text: &str) -> Vec<String> {
    let mut pieces = Vec::new();
    let mut current = String::new();
    for line in text.split_inclusive('\n') {
        for c in line.chars() {
            current.push(c);
            if current.chars().count() >= CHUNK_CHARS {
                pieces.push(std::mem::take(&mut current));
            }
        }
        if current.chars().count() > CHUNK_CHARS * 3 / 4 {
            pieces.push(std::mem::take(&mut current));
        }
    }
    if !current.trim().is_empty() || pieces.is_empty() {
        pieces.push(current);
    }
    pieces
}

// ---------------------------------------------------------------------------
// Messages from people.

/// The linked person behind a chat.
struct Person {
    id: i64,
    role: String,
    agent_id: Option<String>,
}

/// An agent the person may give tasks to.
struct UsableAgent {
    id: String,
    name: String,
}

pub struct Bot {
    pool: PgPool,
    /// Where the workspace is, for links in messages.
    origin: String,
    attempts: Mutex<HashMap<i64, (u32, Instant)>>,
}

const HELP: &str = "Este bot conversa com os agentes do seu espaço de trabalho.\n\n\
Para começar, entre no espaço de trabalho, abra Minha conta e gere um código do Telegram. \
Depois mande aqui: /vincular CÓDIGO\n\n\
Comandos:\n\
/agentes - lista os agentes que você pode usar\n\
/agente NÚMERO - escolhe com qual agente falar\n\
/desvincular - desliga este chat da sua conta\n\n\
Depois de escolher um agente, mande o pedido como mensagem normal. \
Para continuar uma conversa, responda (com Responder) à mensagem em que o agente respondeu.";

fn api_error_text(error: &ApiError) -> String {
    match error.code {
        "too_many_pending_tasks" => {
            "Você já tem 5 pedidos esperando para começar. Espere algum começar.".to_string()
        }
        "agent_archived" => "Este agente foi arquivado e não recebe pedidos.".to_string(),
        "request_pending" => "Já há uma mensagem sua esperando este agente.".to_string(),
        "not_finished" => {
            "O agente ainda está trabalhando nesta conversa. Espere a resposta.".to_string()
        }
        "invalid_request" => "O texto precisa ter de 1 a 8000 caracteres.".to_string(),
        "forbidden" | "not_found" => "Você não tem permissão para isso.".to_string(),
        _ => "Não deu certo agora. Tente de novo em alguns minutos.".to_string(),
    }
}

impl Bot {
    pub fn new(pool: PgPool, origin: &str) -> Self {
        Self {
            pool,
            origin: origin.trim_end_matches('/').to_string(),
            attempts: Mutex::new(HashMap::new()),
        }
    }

    pub fn pool(&self) -> &PgPool {
        &self.pool
    }

    /// The answer to one message, if any. Only private chats are read.
    pub async fn handle(&self, message: &IncomingMessage) -> Option<String> {
        if message.chat.kind != "private" {
            return None;
        }
        let text = message.text.as_deref()?.trim();
        let chat_id = message.chat.id;
        let (command, rest) = split_command(text);
        let person = match self.person(chat_id).await {
            Ok(person) => person,
            Err(_) => return Some(api_error_text(&ApiError::internal())),
        };
        let Some(person) = person else {
            return match command.as_deref() {
                Some("start" | "ajuda" | "help") => Some(HELP.to_string()),
                Some("vincular") => Some(self.link(chat_id, rest).await),
                _ => {
                    tracing::info!("ignored a message from a chat that is not linked");
                    None
                }
            };
        };
        let answer = match command.as_deref() {
            Some("start" | "ajuda" | "help") => Ok(HELP.to_string()),
            Some("vincular") => Ok(self.link(chat_id, rest).await),
            Some("desvincular") => self.unlink_chat(&person).await,
            Some("agentes") => self.list_agents(&person).await,
            Some("agente") => self.choose_agent(&person, rest).await,
            Some(_) => {
                Ok("Não conheço esse comando. Mande /ajuda para ver os comandos.".to_string())
            }
            None => {
                let reply_to = message.reply_to_message.as_ref().map(|m| m.message_id);
                self.message(chat_id, &person, text, reply_to).await
            }
        };
        Some(answer.unwrap_or_else(|error| api_error_text(&error)))
    }

    async fn person(&self, chat_id: i64) -> Result<Option<Person>, ApiError> {
        let row: Option<(i64, String, Option<String>)> = sqlx::query_as(
            "SELECT l.user_id, u.role, l.agent_id FROM telegram_links l \
             JOIN users u ON u.id = l.user_id \
             WHERE l.chat_id = $1 AND u.disabled_at IS NULL",
        )
        .bind(chat_id)
        .fetch_optional(&self.pool)
        .await?;
        Ok(row.map(|(id, role, agent_id)| Person { id, role, agent_id }))
    }

    fn too_many_attempts(&self, chat_id: i64) -> bool {
        let mut attempts = self
            .attempts
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let now = Instant::now();
        attempts.retain(|_, (_, since)| now.duration_since(*since) < ATTEMPT_WINDOW);
        attempts
            .get(&chat_id)
            .is_some_and(|(count, _)| *count >= MAX_LINK_ATTEMPTS)
    }

    fn count_attempt(&self, chat_id: i64) {
        let mut attempts = self
            .attempts
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let entry = attempts.entry(chat_id).or_insert((0, Instant::now()));
        entry.0 += 1;
    }

    async fn link(&self, chat_id: i64, code: &str) -> String {
        if self.too_many_attempts(chat_id) {
            return "Muitos códigos errados. Tente de novo daqui a uma hora.".to_string();
        }
        let code = normalize_code(code);
        if code.len() != CODE_LEN {
            self.count_attempt(chat_id);
            return "Mande assim: /vincular CÓDIGO (o código tem 8 letras e números).".to_string();
        }
        match self.try_link(chat_id, &code).await {
            Ok(true) => "Pronto, este chat está ligado à sua conta. Mande /agentes para ver com quem você pode falar.".to_string(),
            Ok(false) => {
                self.count_attempt(chat_id);
                "Código inválido ou vencido. Gere um novo em Minha conta, no espaço de trabalho.".to_string()
            }
            Err(error) => api_error_text(&error),
        }
    }

    /// Uses a code once and links the chat, replacing any earlier link of the
    /// same person or the same chat.
    async fn try_link(&self, chat_id: i64, code: &str) -> Result<bool, ApiError> {
        let mut tx = self.pool.begin().await?;
        let user: Option<i64> = sqlx::query_scalar(
            "SELECT c.user_id FROM telegram_link_codes c JOIN users u ON u.id = c.user_id \
             WHERE c.code_sha256 = $1 AND c.used_at IS NULL AND c.expires_at > now() \
               AND u.disabled_at IS NULL \
             FOR UPDATE OF c",
        )
        .bind(code_hash(code))
        .fetch_optional(&mut *tx)
        .await?;
        let Some(user_id) = user else {
            return Ok(false);
        };
        set_actor(&mut tx, &format!("user:{user_id} via telegram")).await?;
        sqlx::query("UPDATE telegram_link_codes SET used_at = now() WHERE code_sha256 = $1")
            .bind(code_hash(code))
            .execute(&mut *tx)
            .await?;
        sqlx::query("DELETE FROM telegram_links WHERE user_id = $1 OR chat_id = $2")
            .bind(user_id)
            .bind(chat_id)
            .execute(&mut *tx)
            .await?;
        sqlx::query("INSERT INTO telegram_links (user_id, chat_id) VALUES ($1, $2)")
            .bind(user_id)
            .bind(chat_id)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(true)
    }

    async fn unlink_chat(&self, person: &Person) -> Result<String, ApiError> {
        let mut tx = self.pool.begin().await?;
        set_actor(&mut tx, &format!("user:{} via telegram", person.id)).await?;
        sqlx::query("DELETE FROM telegram_links WHERE user_id = $1")
            .bind(person.id)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok("Este chat foi desligado da sua conta. Nada mais é enviado aqui.".to_string())
    }

    /// The same agents the interface lets this person give tasks to.
    async fn usable_agents(&self, person: &Person) -> Result<Vec<UsableAgent>, ApiError> {
        if person.role == "viewer" {
            return Ok(Vec::new());
        }
        let rows: Vec<(String, String)> = sqlx::query_as(
            "SELECT a.id, a.display_name FROM agents a \
             LEFT JOIN agent_permissions p ON p.agent_id = a.id AND p.user_id = $1 \
             WHERE a.archived_at IS NULL \
               AND ($2 OR p.level IN ('use', 'manage')) \
             ORDER BY lower(a.display_name), a.id",
        )
        .bind(person.id)
        .bind(person.role == "admin")
        .fetch_all(&self.pool)
        .await?;
        Ok(rows
            .into_iter()
            .map(|(id, name)| UsableAgent { id, name })
            .collect())
    }

    async fn list_agents(&self, person: &Person) -> Result<String, ApiError> {
        let agents = self.usable_agents(person).await?;
        if agents.is_empty() {
            return Ok(
                "Você ainda não pode usar nenhum agente. Peça acesso a um administrador."
                    .to_string(),
            );
        }
        let mut text = String::from("Agentes que você pode usar:\n");
        for (index, agent) in agents.iter().enumerate() {
            let chosen = person.agent_id.as_deref() == Some(agent.id.as_str());
            text.push_str(&format!(
                "\n{}. {}{}",
                index + 1,
                agent.name,
                if chosen { " (escolhido)" } else { "" }
            ));
        }
        text.push_str("\n\nPara escolher, mande /agente e o número. Exemplo: /agente 1");
        Ok(text)
    }

    async fn choose_agent(&self, person: &Person, choice: &str) -> Result<String, ApiError> {
        let agents = self.usable_agents(person).await?;
        let choice = choice.trim();
        let found = choice
            .parse::<usize>()
            .ok()
            .and_then(|number| number.checked_sub(1))
            .and_then(|index| agents.get(index))
            .or_else(|| {
                agents.iter().find(|agent| {
                    agent.id == choice || agent.name.to_lowercase() == choice.to_lowercase()
                })
            });
        let Some(agent) = found else {
            return Ok("Não achei esse agente. Mande /agentes para ver a lista.".to_string());
        };
        sqlx::query("UPDATE telegram_links SET agent_id = $2 WHERE user_id = $1")
            .bind(person.id)
            .bind(&agent.id)
            .execute(&self.pool)
            .await?;
        Ok(format!(
            "Agora você está falando com {}. Mande o seu pedido.",
            agent.name
        ))
    }

    async fn message(
        &self,
        chat_id: i64,
        person: &Person,
        text: &str,
        reply_to: Option<i64>,
    ) -> Result<String, ApiError> {
        let actor = format!("user:{} via telegram", person.id);
        // A reply to an agent's answer continues that conversation.
        if let Some(message_id) = reply_to {
            let run: Option<(Option<String>, String)> = sqlx::query_as(
                "SELECT s.run_id, a.display_name FROM telegram_answers t \
                 JOIN task_starts s ON s.id = t.task_start_id \
                 JOIN agents a ON a.id = s.agent_id \
                 WHERE t.chat_id = $1 AND t.message_id = $2",
            )
            .bind(chat_id)
            .bind(message_id)
            .fetch_optional(&self.pool)
            .await?;
            if let Some((Some(run_id), name)) = run {
                request_message(&self.pool, &actor, person.id, &person.role, &run_id, text).await?;
                return Ok(format!(
                    "Mensagem enviada para {name}. Aviso aqui quando responder."
                ));
            }
        }
        let agents = self.usable_agents(person).await?;
        let chosen = person
            .agent_id
            .as_deref()
            .and_then(|id| agents.iter().find(|agent| agent.id == id))
            .or(if agents.len() == 1 {
                agents.first()
            } else {
                None
            });
        let Some(agent) = chosen else {
            return Ok(if agents.is_empty() {
                "Você ainda não pode usar nenhum agente. Peça acesso a um administrador."
                    .to_string()
            } else {
                "Escolha primeiro com qual agente falar: mande /agentes.".to_string()
            });
        };
        request_task(
            &self.pool,
            &actor,
            person.id,
            &person.role,
            &agent.id,
            text,
            None,
            Some(chat_id),
        )
        .await?;
        Ok(format!(
            "Pedido enviado para {}. Aviso aqui quando terminar.",
            agent.name
        ))
    }
}

/// "/vincular@SeuBot ABC" -> ("vincular", "ABC"); plain text -> (None, text).
fn split_command(text: &str) -> (Option<String>, &str) {
    let Some(rest) = text.strip_prefix('/') else {
        return (None, text);
    };
    let (word, args) = rest.split_once(char::is_whitespace).unwrap_or((rest, ""));
    let name = word.split('@').next().unwrap_or("").to_lowercase();
    (Some(name), args.trim())
}

// ---------------------------------------------------------------------------
// What happened to tasks started on Telegram.

/// One message to send, and whether it carries an agent's answer (a reply to
/// it continues the conversation).
#[derive(Debug, PartialEq, Eq)]
pub struct Notice {
    pub task_start_id: i64,
    pub chat_id: i64,
    pub text: String,
    pub answer: bool,
    status: String,
    messages: i32,
}

type NoticeRow = (
    i64,
    i64,
    Option<String>,
    i32,
    Option<String>,
    Option<String>,
    Option<String>,
    i32,
    String,
    Option<String>,
    String,
);

impl Bot {
    /// Tasks whose news the chat has not been told, while the chat is still
    /// linked to the person who asked.
    pub async fn pending_notices(&self) -> Result<Vec<Notice>, ApiError> {
        let rows: Vec<NoticeRow> = sqlx::query_as(
            "SELECT t.task_start_id, t.chat_id, t.notified_status, t.notified_messages, \
                    s.outcome, s.run_id, r.status, \
                    coalesce(jsonb_array_length(r.state->'messages'), 0), \
                    coalesce(r.state->>'final_text', ''), r.state->>'error', a.display_name \
             FROM telegram_tasks t \
             JOIN task_starts s ON s.id = t.task_start_id \
             JOIN agents a ON a.id = s.agent_id \
             JOIN telegram_links l ON l.chat_id = t.chat_id AND l.user_id = s.requested_by \
             LEFT JOIN engine_runs r ON r.id = s.run_id \
             WHERE t.notified_status IS DISTINCT FROM 'refused' AND s.processed_at IS NOT NULL \
             ORDER BY t.task_start_id LIMIT 100",
        )
        .fetch_all(&self.pool)
        .await?;
        Ok(rows
            .into_iter()
            .filter_map(|row| self.notice(row))
            .collect())
    }

    fn notice(&self, row: NoticeRow) -> Option<Notice> {
        let (
            task_start_id,
            chat_id,
            notified_status,
            notified_messages,
            outcome,
            run_id,
            status,
            messages,
            final_text,
            _error,
            agent,
        ) = row;
        let notice = |status: &str, text: String, answer: bool| Notice {
            task_start_id,
            chat_id,
            text,
            answer,
            status: status.to_string(),
            messages,
        };
        let Some(status) = status.filter(|_| run_id.is_some()) else {
            return Some(notice(
                "refused",
                format!(
                    "{agent} não começou o pedido ({}).",
                    outcome.unwrap_or_else(|| "sem motivo informado".to_string())
                ),
                false,
            ));
        };
        let unchanged =
            notified_status.as_deref() == Some(status.as_str()) && notified_messages == messages;
        if unchanged {
            return None;
        }
        let origin = &self.origin;
        let (text, answer) = match status.as_str() {
            "completed" if final_text.trim().is_empty() => (
                format!("{agent} terminou sem escrever uma resposta."),
                false,
            ),
            "completed" => (
                format!(
                    "{agent} respondeu:\n\n{final_text}\n\nPara continuar, responda a esta mensagem."
                ),
                true,
            ),
            "awaiting_approval" => (
                format!(
                    "{agent} quer fazer uma ação que precisa da aprovação de uma pessoa. \
                     Decida no espaço de trabalho: {origin}/aprovacoes"
                ),
                false,
            ),
            "awaiting_budget" => (
                format!(
                    "{agent} parou porque o limite de gasto do pedido acabou. \
                     Um administrador pode liberar mais em {origin}/gastos"
                ),
                false,
            ),
            "max_steps" => (
                format!(
                    "{agent} chegou ao limite de passos sem terminar. \
                     Responda a esta mensagem para pedir que continue."
                ),
                true,
            ),
            "budget_exceeded" => (
                format!("{agent} parou: o dinheiro reservado para o pedido acabou."),
                false,
            ),
            "failed" => (
                format!(
                    "{agent} não conseguiu concluir o pedido. Veja os detalhes no espaço de trabalho."
                ),
                false,
            ),
            // Still working: nothing to say yet.
            _ => return None,
        };
        Some(notice(&status, text, answer))
    }

    /// Records that a notice was sent, and which bot messages carry an answer.
    pub async fn notice_sent(&self, notice: &Notice, message_ids: &[i64]) -> Result<(), ApiError> {
        let mut tx = self.pool.begin().await?;
        sqlx::query(
            "UPDATE telegram_tasks SET notified_status = $2, notified_messages = $3 \
             WHERE task_start_id = $1",
        )
        .bind(notice.task_start_id)
        .bind(&notice.status)
        .bind(notice.messages)
        .execute(&mut *tx)
        .await?;
        if notice.answer {
            for message_id in message_ids {
                sqlx::query(
                    "INSERT INTO telegram_answers (chat_id, message_id, task_start_id) \
                     VALUES ($1, $2, $3) ON CONFLICT DO NOTHING",
                )
                .bind(notice.chat_id)
                .bind(message_id)
                .bind(notice.task_start_id)
                .execute(&mut *tx)
                .await?;
            }
        }
        tx.commit().await?;
        Ok(())
    }

    /// Sends every pending notice once. Returns how many were sent.
    pub async fn notify(&self, api: &BotApi) -> Result<usize, String> {
        let notices = self
            .pending_notices()
            .await
            .map_err(|_| "could not read tasks".to_string())?;
        let mut sent = 0;
        for notice in notices {
            let mut ids = Vec::new();
            for piece in chunks(&notice.text) {
                ids.push(api.send(notice.chat_id, &piece).await?);
            }
            self.notice_sent(&notice, &ids)
                .await
                .map_err(|_| "could not record a notice".to_string())?;
            sent += 1;
        }
        Ok(sent)
    }

    pub async fn offset(&self) -> Result<i64, ApiError> {
        Ok(
            sqlx::query_scalar("SELECT update_offset FROM telegram_state")
                .fetch_one(&self.pool)
                .await?,
        )
    }

    pub async fn save_offset(&self, offset: i64) -> Result<(), ApiError> {
        sqlx::query("UPDATE telegram_state SET update_offset = $1")
            .bind(offset)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    pub async fn save_username(&self, username: &str) -> Result<(), ApiError> {
        sqlx::query("UPDATE telegram_state SET bot_username = $1")
            .bind(username)
            .execute(&self.pool)
            .await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_use_the_alphabet_and_typing_variations_are_accepted() {
        let code = random_code().unwrap();
        assert_eq!(code.len(), CODE_LEN);
        assert!(code.bytes().all(|b| CODE_ALPHABET.contains(&b)));
        assert_eq!(normalize_code(" abcd-ef 23 "), "ABCDEF23");
        assert_ne!(random_code().unwrap(), code);
    }

    #[test]
    fn commands_are_read_with_or_without_the_bot_name() {
        assert_eq!(
            split_command("/vincular@MeuBot  ab12"),
            (Some("vincular".to_string()), "ab12")
        );
        assert_eq!(split_command("/AGENTES"), (Some("agentes".to_string()), ""));
        assert_eq!(split_command("faça o resumo"), (None, "faça o resumo"));
    }

    #[test]
    fn tokens_are_checked_and_never_shown() {
        let token = format!("123456:{}", "A".repeat(35));
        assert!(valid_token(&token));
        assert!(!valid_token("not a token"));
        assert!(!valid_token("123:short"));
        let api = BotApi::new(
            "https://api.telegram.org",
            SecretString::from(token.clone()),
        )
        .unwrap();
        assert!(!format!("{api:?}").contains(&token[7..]));
        assert!(BotApi::new("http://api.telegram.org", SecretString::from(token.clone())).is_err());
        assert!(
            BotApi::new(
                "https://user:pw@api.telegram.org",
                SecretString::from(token)
            )
            .is_err()
        );
    }

    #[test]
    fn long_text_is_split_into_pieces_telegram_accepts() {
        let text = "linha\n".repeat(2000);
        let pieces = chunks(&text);
        assert!(pieces.len() > 1);
        assert!(
            pieces
                .iter()
                .all(|piece| piece.chars().count() <= CHUNK_CHARS)
        );
        assert_eq!(pieces.concat(), text);
        assert_eq!(chunks("oi"), vec!["oi".to_string()]);
        let unbroken = "x".repeat(CHUNK_CHARS * 2 + 10);
        assert_eq!(chunks(&unbroken).concat(), unbroken);
    }
}
