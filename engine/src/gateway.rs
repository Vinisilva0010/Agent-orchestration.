//! Client for the Rust gateway.
//!
//! It holds only a short-lived task token, never provider keys. The token is
//! sent only to the configured gateway: HTTPS, or plain HTTP on loopback.
//! Redirects are not followed and proxy settings are ignored, so the token
//! cannot be forwarded to another host. Debug output never shows the token.

use std::{fmt, time::Duration};

use protocol::{CompletionRequest, CompletionResponse};
use reqwest::{
    Client, Response, StatusCode, Url,
    header::{AUTHORIZATION, CONTENT_TYPE, HeaderValue},
    redirect::Policy,
};
use secrecy::{ExposeSecret, SecretString};
use serde::Deserialize;
use thiserror::Error;

pub const TASK_TOKEN_PREFIX: &str = "tsk_";
/// The gateway allows up to 600 s per provider call.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(620);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_RESPONSE_BYTES: usize = 16 * 1024 * 1024;
const MAX_ERROR_CHARS: usize = 300;

/// Gateway answer: the neutral completion plus what it cost.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct GatewayResponse {
    #[serde(flatten)]
    pub completion: CompletionResponse,
    pub cost_micros: u64,
    pub task_budget_remaining_micros: Option<u64>,
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum GatewayError {
    #[error("invalid gateway configuration: {0}")]
    Config(String),
    #[error("budget exceeded: {0}")]
    BudgetExceeded(String),
    #[error("provider unavailable ({status} {code}): {message}")]
    ProviderUnavailable {
        status: u16,
        code: String,
        message: String,
    },
    #[error("gateway rejected the request ({status} {code}): {message}")]
    Rejected {
        status: u16,
        code: String,
        message: String,
    },
    #[error("gateway unreachable")]
    Unreachable,
    #[error("unexpected gateway response")]
    InvalidResponse,
}

fn config(message: &str) -> GatewayError {
    GatewayError::Config(message.to_string())
}

/// Accepts `https://host`, or `http://` only on 127.0.0.1, localhost or ::1.
pub fn validate_base_url(url: &str) -> Result<Url, GatewayError> {
    let parsed = Url::parse(url).map_err(|_| config("gateway URL is not valid"))?;
    let loopback = matches!(parsed.host_str(), Some("127.0.0.1" | "localhost" | "[::1]"));
    match parsed.scheme() {
        "https" if parsed.host_str().is_some() => Ok(parsed),
        "http" if loopback => Ok(parsed),
        _ => Err(config(
            "gateway URL must use https, or http on loopback only",
        )),
    }
}

pub struct GatewayClient {
    http: Client,
    messages_url: Url,
    token: SecretString,
}

impl fmt::Debug for GatewayClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("GatewayClient")
            .field("messages_url", &self.messages_url.as_str())
            .field("token", &"<redacted>")
            .finish()
    }
}

#[derive(Deserialize)]
struct ErrorEnvelope {
    error: ErrorBody,
}

#[derive(Deserialize)]
struct ErrorBody {
    #[serde(default)]
    code: String,
    #[serde(default)]
    message: String,
}

impl GatewayClient {
    pub fn new(base_url: &str, task_token: SecretString) -> Result<Self, GatewayError> {
        if !task_token.expose_secret().starts_with(TASK_TOKEN_PREFIX) {
            return Err(config("task token must start with tsk_"));
        }
        let base = validate_base_url(base_url)?;
        let messages_url = Url::parse(&format!(
            "{}/v1/messages",
            base.as_str().trim_end_matches('/')
        ))
        .map_err(|_| config("gateway URL is not valid"))?;

        Ok(Self {
            http: build_http(&base)?,
            messages_url,
            token: task_token,
        })
    }

    /// Sends one neutral completion request on behalf of the task.
    pub async fn complete(
        &self,
        request: &CompletionRequest,
    ) -> Result<GatewayResponse, GatewayError> {
        let mut auth = HeaderValue::from_str(&format!("Bearer {}", self.token.expose_secret()))
            .map_err(|_| config("task token contains invalid characters"))?;
        auth.set_sensitive(true);
        let body =
            serde_json::to_vec(request).map_err(|_| config("request could not be encoded"))?;

        let response = self
            .http
            .post(self.messages_url.clone())
            .header(AUTHORIZATION, auth)
            .header(CONTENT_TYPE, "application/json")
            .body(body)
            .send()
            .await
            .map_err(|_| GatewayError::Unreachable)?;

        let status = response.status();
        let bytes = read_limited(response).await?;
        if status == StatusCode::OK {
            return serde_json::from_slice(&bytes).map_err(|_| GatewayError::InvalidResponse);
        }

        Err(error_from(status.as_u16(), &bytes))
    }
}

/// Client without redirects or proxies, so a token is never sent elsewhere.
fn build_http(base: &Url) -> Result<Client, GatewayError> {
    // reqwest is built without a bundled crypto backend. Use aws-lc-rs with
    // the post-quantum hybrid key exchange (X25519MLKEM768) preferred, as
    // every service does. Ignored if one is already installed.
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    Client::builder()
        .timeout(REQUEST_TIMEOUT)
        .connect_timeout(CONNECT_TIMEOUT)
        .redirect(Policy::none())
        .no_proxy()
        .https_only(base.scheme() == "https")
        .build()
        .map_err(|_| config("could not build the HTTP client"))
}

fn error_from(status: u16, bytes: &[u8]) -> GatewayError {
    let (code, message) = serde_json::from_slice::<ErrorEnvelope>(bytes)
        .map(|envelope| (envelope.error.code, envelope.error.message))
        .unwrap_or_else(|_| ("unknown".to_string(), String::new()));
    let message: String = message.chars().take(MAX_ERROR_CHARS).collect();
    match status {
        402 => GatewayError::BudgetExceeded(message),
        429 | 502 | 503 => GatewayError::ProviderUnavailable {
            status,
            code,
            message,
        },
        _ => GatewayError::Rejected {
            status,
            code,
            message,
        },
    }
}

#[derive(Deserialize)]
struct Issued {
    token: String,
}

/// Asks the gateway for a task token. Only the server side holds the issuer
/// secret; the token it returns is the only credential the agent loop gets.
/// Issuing again for the same task keeps the amount already spent.
pub async fn issue_task_token(
    base_url: &str,
    issuer_secret: &SecretString,
    task_id: &str,
    agent_id: &str,
    budget_micros: u64,
) -> Result<SecretString, GatewayError> {
    let base = validate_base_url(base_url)?;
    let url = Url::parse(&format!(
        "{}/internal/tasks/tokens",
        base.as_str().trim_end_matches('/')
    ))
    .map_err(|_| config("gateway URL is not valid"))?;
    let mut auth = HeaderValue::from_str(&format!("Bearer {}", issuer_secret.expose_secret()))
        .map_err(|_| config("issuer secret contains invalid characters"))?;
    auth.set_sensitive(true);
    let body = serde_json::to_vec(&serde_json::json!({
        "task_id": task_id,
        "agent_id": agent_id,
        "budget_micros": budget_micros,
    }))
    .map_err(|_| config("request could not be encoded"))?;

    let response = build_http(&base)?
        .post(url)
        .header(AUTHORIZATION, auth)
        .header(CONTENT_TYPE, "application/json")
        .body(body)
        .send()
        .await
        .map_err(|_| GatewayError::Unreachable)?;
    let status = response.status();
    let bytes = read_limited(response).await?;
    if status != StatusCode::CREATED {
        return Err(error_from(status.as_u16(), &bytes));
    }
    let issued: Issued =
        serde_json::from_slice(&bytes).map_err(|_| GatewayError::InvalidResponse)?;
    Ok(SecretString::from(issued.token))
}

async fn read_limited(mut response: Response) -> Result<Vec<u8>, GatewayError> {
    if response
        .content_length()
        .is_some_and(|length| length > MAX_RESPONSE_BYTES as u64)
    {
        return Err(GatewayError::InvalidResponse);
    }
    let mut body = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| GatewayError::Unreachable)?
    {
        if body.len() + chunk.len() > MAX_RESPONSE_BYTES {
            return Err(GatewayError::InvalidResponse);
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}
