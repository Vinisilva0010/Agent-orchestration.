//! Providers that speak the OpenAI Chat Completions format
//! (`POST {base}/chat/completions`): DeepSeek, Qwen (Alibaba Model Studio),
//! Kimi (Moonshot), GLM (Z.ai), MiniMax, OpenRouter, and any other service
//! with the same format.
//!
//! - One service is active per gateway. Each service has its own key slot in
//!   the vault, so keys of several services can be stored at once.
//! - Model ids and prices come from the gateway configuration, never from a
//!   built-in list: these services change models and prices often, and a call
//!   is never made without a price set by the operator.
//! - The API key is read from the vault on every call and sent only in the
//!   `Authorization` header, marked sensitive. Redirects are refused, so the
//!   key never goes to another host.
//! - Reasoning returned in `reasoning_content` is kept as a neutral
//!   `reasoning` block marked with the service name, and sent back on later
//!   assistant turns of the same service. DeepSeek and Kimi need it back
//!   during tool-call loops in thinking mode; services that do not use it
//!   ignore it. Reasoning from other providers is skipped.
//! - Cached input is read from `prompt_tokens_details.cached_tokens`,
//!   `prompt_cache_hit_tokens` (DeepSeek) or `usage.cached_tokens` (Kimi).
//! - A reply without usage is billed as if the whole request had been read
//!   and the whole output limit used, so spending is never under-counted.
//!
//! Tested only against a local fake server (no paid key available).

use std::{sync::Arc, time::Duration};

use reqwest::{
    Client, StatusCode, Url,
    header::{AUTHORIZATION, CONTENT_TYPE, HeaderValue},
};
use secrecy::{ExposeSecret, SecretString};
use serde::Deserialize;
use serde_json::{Map, Value, json};

use super::{
    CompletionRequest, CompletionResponse, ContentBlock, ModelTier, Provider, ProviderError,
    ProviderFuture, Role, StopReason, Usage,
    http::{RETRY_BASE, build_client, clean, read_limited, transport_error, with_retry},
};
use crate::{
    pricing::{Price, parse_usd_to_micros},
    vault::{CredentialProvider, Vault},
};

/// Longest accepted model id. OpenRouter ids such as
/// `deepseek/deepseek-v4-flash:free` are well below this.
const MAX_MODEL_ID_LEN: usize = 128;
/// Prefix of the signature that marks reasoning produced by one of these
/// services, followed by the service name.
const REASONING_MARK_PREFIX: &str = "chat-completions:";

/// A service that speaks the Chat Completions format.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChatService {
    DeepSeek,
    Qwen,
    Kimi,
    Glm,
    MiniMax,
    OpenRouter,
    /// Any other service with the same format. Needs a base URL.
    Compatible,
}

impl ChatService {
    pub const ALL: [Self; 7] = [
        Self::DeepSeek,
        Self::Qwen,
        Self::Kimi,
        Self::Glm,
        Self::MiniMax,
        Self::OpenRouter,
        Self::Compatible,
    ];

    /// Name used in `GATEWAY_PROVIDER`, in the vault and in the usage log.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::DeepSeek => "deepseek",
            Self::Qwen => "qwen",
            Self::Kimi => "kimi",
            Self::Glm => "glm",
            Self::MiniMax => "minimax",
            Self::OpenRouter => "openrouter",
            Self::Compatible => "compatible",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|service| service.as_str() == value)
    }

    /// International endpoint published by the service (checked 2026-12-13).
    /// China-region accounts use other hosts: set `GATEWAY_CHAT_BASE_URL`.
    pub fn default_base_url(self) -> Option<&'static str> {
        match self {
            Self::DeepSeek => Some("https://api.deepseek.com"),
            Self::Qwen => Some("https://dashscope-intl.aliyuncs.com/compatible-mode/v1"),
            Self::Kimi => Some("https://api.moonshot.ai/v1"),
            Self::Glm => Some("https://api.z.ai/api/paas/v4"),
            Self::MiniMax => Some("https://api.minimax.io/v1"),
            Self::OpenRouter => Some("https://openrouter.ai/api/v1"),
            Self::Compatible => None,
        }
    }

    pub fn credential(self) -> CredentialProvider {
        match self {
            Self::DeepSeek => CredentialProvider::Deepseek,
            Self::Qwen => CredentialProvider::Qwen,
            Self::Kimi => CredentialProvider::Kimi,
            Self::Glm => CredentialProvider::Glm,
            Self::MiniMax => CredentialProvider::Minimax,
            Self::OpenRouter => CredentialProvider::Openrouter,
            Self::Compatible => CredentialProvider::Compatible,
        }
    }

    fn reasoning_mark(self) -> String {
        format!("{REASONING_MARK_PREFIX}{}", self.as_str())
    }
}

/// Checks a base URL: https (http only when `allow_http`, for tests), a host,
/// no user name or password, no query or fragment. Returns it without a
/// trailing slash.
pub fn validate_base_url(value: &str, allow_http: bool) -> Result<String, String> {
    let url = Url::parse(value.trim()).map_err(|_| "not a valid URL".to_string())?;
    let scheme_ok = url.scheme() == "https" || (allow_http && url.scheme() == "http");
    if !scheme_ok {
        return Err("must start with https://".to_string());
    }
    if url.host_str().is_none_or(str::is_empty) {
        return Err("must name a host".to_string());
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err("must not contain a user name or password".to_string());
    }
    if url.query().is_some() || url.fragment().is_some() {
        return Err("must not contain a query or fragment".to_string());
    }
    Ok(url.as_str().trim_end_matches('/').to_string())
}

/// One model with the price the operator set for it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatModel {
    pub id: String,
    pub price: Price,
}

impl ChatModel {
    /// `id` is the service's model id. `price` is `input,output` or
    /// `input,output,cached_input`, in US dollars per million tokens, as on
    /// the service's price page. Cached input defaults to the input price.
    pub fn parse(id: &str, price: &str) -> Result<Self, String> {
        let id = id.trim();
        let id_ok = !id.is_empty()
            && id.len() <= MAX_MODEL_ID_LEN
            && id.bytes().all(|byte| byte.is_ascii_graphic());
        if !id_ok {
            return Err(format!(
                "model id must be 1 to {MAX_MODEL_ID_LEN} visible characters without spaces"
            ));
        }
        let parts: Vec<&str> = price.split(',').map(str::trim).collect();
        if !(2..=3).contains(&parts.len()) {
            return Err(
                "price must be input,output or input,output,cached_input in USD per million tokens"
                    .to_string(),
            );
        }
        let dollars = |text: &str| {
            parse_usd_to_micros(text).ok_or_else(|| format!("{text:?} is not a dollar amount"))
        };
        let input = dollars(parts[0])?;
        let output = dollars(parts[1])?;
        let cache_read = match parts.get(2) {
            Some(text) => dollars(text)?,
            None => input,
        };
        if input == 0 || output == 0 {
            return Err("input and output prices must be above zero".to_string());
        }
        if cache_read > input {
            return Err("the cached input price cannot be above the input price".to_string());
        }
        Ok(Self {
            id: id.to_string(),
            // These services do not bill cache writes separately.
            price: Price {
                input,
                output,
                cache_read,
                cache_write: input,
            },
        })
    }
}

/// The model of each tier.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatModels {
    pub small: ChatModel,
    pub standard: ChatModel,
    pub large: ChatModel,
}

impl ChatModels {
    fn for_tier(&self, tier: ModelTier) -> &ChatModel {
        match tier {
            ModelTier::Small => &self.small,
            ModelTier::Standard => &self.standard,
            ModelTier::Large => &self.large,
        }
    }
}

/// Everything needed to call one service.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatSettings {
    pub service: ChatService,
    /// Validated, without a trailing slash.
    pub base_url: String,
    pub models: ChatModels,
}

pub struct ChatProvider {
    vault: Arc<Vault>,
    client: Client,
    settings: ChatSettings,
    retry_base: Duration,
}

impl ChatProvider {
    pub fn new(vault: Arc<Vault>, settings: ChatSettings) -> Result<Self, ProviderError> {
        validate_base_url(&settings.base_url, false)
            .map_err(|reason| ProviderError::Unavailable(format!("base URL {reason}")))?;
        Self::build(vault, settings, true)
    }

    fn build(
        vault: Arc<Vault>,
        settings: ChatSettings,
        https_only: bool,
    ) -> Result<Self, ProviderError> {
        Ok(Self {
            vault,
            client: build_client(https_only)?,
            settings,
            retry_base: RETRY_BASE,
        })
    }

    async fn call_once(
        &self,
        request: &CompletionRequest,
    ) -> Result<CompletionResponse, ProviderError> {
        request.validate()?;
        let service = self.settings.service;
        let model = self.settings.models.for_tier(request.tier);
        let body = serde_json::to_vec(&build_body(request, model, service)?).map_err(|_| {
            ProviderError::InvalidRequest("request could not be encoded".to_string())
        })?;
        let sent_bytes = body.len() as u64;

        let key = self
            .vault
            .load(service.credential())
            .await
            .map_err(|_| ProviderError::Unavailable("credential store unavailable".to_string()))?
            .ok_or(ProviderError::NotConfigured)?;
        let mut auth = HeaderValue::from_str(&format!("Bearer {}", key.expose_secret()))
            .map_err(|_| ProviderError::CredentialRejected)?;
        auth.set_sensitive(true);

        let response = self
            .client
            .post(format!("{}/chat/completions", self.settings.base_url))
            .header(AUTHORIZATION, auth)
            .header(CONTENT_TYPE, "application/json")
            .body(body)
            .send()
            .await
            .map_err(|error| transport_error(service.as_str(), &error))?;

        let status = response.status();
        let bytes = read_limited(response).await?;
        if !status.is_success() {
            return Err(map_error(service, status, &bytes, &key));
        }
        let worst_case = Usage {
            input_tokens: sent_bytes,
            output_tokens: u64::from(request.max_output_tokens),
            cache_read_tokens: 0,
            cache_write_tokens: 0,
        };
        parse_response(&bytes, model, service, worst_case)
    }
}

impl Provider for ChatProvider {
    fn name(&self) -> &'static str {
        self.settings.service.as_str()
    }

    fn price(&self, tier: ModelTier, _max_input_tokens: u64) -> Result<Price, ProviderError> {
        Ok(self.settings.models.for_tier(tier).price)
    }

    fn complete<'a>(&'a self, request: &'a CompletionRequest) -> ProviderFuture<'a> {
        Box::pin(with_retry(
            self.retry_base,
            self.settings.service.as_str(),
            move || self.call_once(request),
        ))
    }
}

/// Translates a neutral request into a Chat Completions body.
fn build_body(
    request: &CompletionRequest,
    model: &ChatModel,
    service: ChatService,
) -> Result<Value, ProviderError> {
    let mark = service.reasoning_mark();
    let mut messages = Vec::new();

    let system: Vec<&str> = request
        .system
        .iter()
        .map(|block| block.text.as_str())
        .filter(|text| !text.is_empty())
        .collect();
    if !system.is_empty() {
        messages.push(json!({ "role": "system", "content": system.join("\n\n") }));
    }

    for message in &request.messages {
        match message.role {
            Role::User => {
                let mut text = Vec::new();
                for block in &message.content {
                    match block {
                        ContentBlock::Text { text: part, .. } => {
                            if !part.is_empty() {
                                text.push(part.as_str());
                            }
                        }
                        ContentBlock::ToolResult {
                            tool_use_id,
                            content,
                            is_error,
                        } => {
                            flush_user(&mut messages, &mut text);
                            let content = if *is_error {
                                format!("[tool error] {content}")
                            } else {
                                content.clone()
                            };
                            messages.push(json!({
                                "role": "tool",
                                "tool_call_id": tool_use_id,
                                "content": content,
                            }));
                        }
                        ContentBlock::ToolUse { .. } | ContentBlock::Reasoning { .. } => {
                            return Err(ProviderError::InvalidRequest(
                                "user messages can carry only text and tool results".to_string(),
                            ));
                        }
                    }
                }
                flush_user(&mut messages, &mut text);
            }
            Role::Assistant => {
                let mut text = Vec::new();
                let mut reasoning = Vec::new();
                let mut calls = Vec::new();
                for block in &message.content {
                    match block {
                        ContentBlock::Text { text: part, .. } => {
                            if !part.is_empty() {
                                text.push(part.as_str());
                            }
                        }
                        ContentBlock::ToolUse {
                            id, name, input, ..
                        } => calls.push(json!({
                            "id": id,
                            "type": "function",
                            "function": { "name": name, "arguments": input.to_string() },
                        })),
                        ContentBlock::Reasoning {
                            text: thought,
                            signature,
                            ..
                        } => {
                            if signature.as_deref() == Some(mark.as_str()) && !thought.is_empty() {
                                reasoning.push(thought.as_str());
                            }
                        }
                        ContentBlock::ToolResult { .. } => {
                            return Err(ProviderError::InvalidRequest(
                                "assistant messages cannot carry tool results".to_string(),
                            ));
                        }
                    }
                }
                let mut item = Map::new();
                item.insert("role".to_string(), json!("assistant"));
                item.insert("content".to_string(), json!(text.join("\n\n")));
                if !calls.is_empty() {
                    item.insert("tool_calls".to_string(), Value::Array(calls));
                }
                if !reasoning.is_empty() {
                    item.insert("reasoning_content".to_string(), json!(reasoning.join("\n")));
                }
                messages.push(Value::Object(item));
            }
        }
    }

    let mut body = Map::new();
    body.insert("model".to_string(), json!(model.id));
    body.insert("messages".to_string(), Value::Array(messages));
    body.insert("max_tokens".to_string(), json!(request.max_output_tokens));
    body.insert("stream".to_string(), json!(false));
    if !request.tools.is_empty() {
        let tools: Vec<Value> = request
            .tools
            .iter()
            .map(|tool| {
                json!({
                    "type": "function",
                    "function": {
                        "name": tool.name,
                        "description": tool.description,
                        "parameters": tool.input_schema,
                    },
                })
            })
            .collect();
        body.insert("tools".to_string(), Value::Array(tools));
    }
    Ok(Value::Object(body))
}

fn flush_user(messages: &mut Vec<Value>, text: &mut Vec<&str>) {
    if !text.is_empty() {
        messages.push(json!({ "role": "user", "content": text.join("\n\n") }));
        text.clear();
    }
}

#[derive(Deserialize)]
struct ChatBody {
    #[serde(default)]
    choices: Vec<Choice>,
    usage: Option<ChatUsage>,
}

#[derive(Deserialize)]
struct Choice {
    message: Option<ChoiceMessage>,
    finish_reason: Option<String>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct ChoiceMessage {
    content: Option<String>,
    reasoning_content: Option<String>,
    refusal: Option<String>,
    tool_calls: Vec<ToolCall>,
}

#[derive(Deserialize)]
struct ToolCall {
    id: String,
    function: FunctionCall,
}

#[derive(Deserialize)]
struct FunctionCall {
    name: String,
    /// Usually a JSON string; a few services send an object.
    #[serde(default)]
    arguments: Value,
}

/// `prompt_tokens` includes cached tokens on every service.
#[derive(Deserialize, Default)]
#[serde(default)]
struct ChatUsage {
    prompt_tokens: Option<u64>,
    completion_tokens: Option<u64>,
    prompt_tokens_details: Option<PromptDetails>,
    /// DeepSeek.
    prompt_cache_hit_tokens: Option<u64>,
    /// Kimi.
    cached_tokens: Option<u64>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct PromptDetails {
    cached_tokens: Option<u64>,
}

#[derive(Deserialize)]
struct ErrorEnvelope {
    error: ErrorBody,
}

#[derive(Deserialize)]
struct ErrorBody {
    #[serde(default)]
    message: String,
}

/// Invalid JSON is passed on under a fixed key so the caller's tool
/// validation rejects it instead of guessing.
fn parse_arguments(arguments: Value) -> Value {
    match arguments {
        Value::Null => json!({}),
        Value::String(text) if text.trim().is_empty() => json!({}),
        Value::String(text) => {
            serde_json::from_str(&text).unwrap_or_else(|_| json!({ "_unparsed_arguments": text }))
        }
        other => other,
    }
}

fn parse_response(
    body: &[u8],
    model: &ChatModel,
    service: ChatService,
    worst_case: Usage,
) -> Result<CompletionResponse, ProviderError> {
    let unexpected =
        || ProviderError::Unavailable("unexpected response from the provider".to_string());
    let parsed: ChatBody = serde_json::from_slice(body).map_err(|_| unexpected())?;
    let choice = parsed.choices.into_iter().next().ok_or_else(unexpected)?;
    let message = choice.message.unwrap_or_default();

    let mut content = Vec::new();
    if let Some(thought) = message.reasoning_content.filter(|text| !text.is_empty()) {
        content.push(ContentBlock::Reasoning {
            text: thought,
            signature: Some(service.reasoning_mark()),
            redacted_data: None,
        });
    }
    if let Some(text) = message.content.filter(|text| !text.is_empty()) {
        content.push(ContentBlock::Text {
            text,
            signature: None,
        });
    }
    let refused = message.refusal.is_some();
    if let Some(refusal) = message.refusal {
        content.push(ContentBlock::Text {
            text: refusal,
            signature: None,
        });
    }
    for call in message.tool_calls {
        content.push(ContentBlock::ToolUse {
            id: call.id,
            name: call.function.name,
            input: parse_arguments(call.function.arguments),
            signature: None,
        });
    }

    let has_tool_call = content
        .iter()
        .any(|block| matches!(block, ContentBlock::ToolUse { .. }));
    let stop_reason = if has_tool_call {
        StopReason::ToolUse
    } else if refused {
        StopReason::Refused
    } else {
        match choice.finish_reason.as_deref() {
            Some("stop") | None => StopReason::EndTurn,
            Some("length") => StopReason::MaxTokens,
            Some("content_filter" | "sensitive") => StopReason::Refused,
            Some(_) => StopReason::Other,
        }
    };

    let usage = match parsed.usage {
        Some(ChatUsage {
            prompt_tokens: Some(prompt),
            completion_tokens: Some(output),
            prompt_tokens_details,
            prompt_cache_hit_tokens,
            cached_tokens,
        }) => {
            let cached = [
                prompt_tokens_details.and_then(|details| details.cached_tokens),
                prompt_cache_hit_tokens,
                cached_tokens,
            ]
            .into_iter()
            .flatten()
            .max()
            .unwrap_or(0)
            .min(prompt);
            Usage {
                input_tokens: prompt - cached,
                output_tokens: output,
                cache_read_tokens: cached,
                cache_write_tokens: 0,
            }
        }
        _ => {
            tracing::warn!(
                provider = service.as_str(),
                "reply without usage; billed at the reserved maximum"
            );
            worst_case
        }
    };

    Ok(CompletionResponse {
        provider: service.as_str().to_string(),
        model: model.id.clone(),
        content,
        stop_reason,
        usage,
    })
}

fn map_error(
    service: ChatService,
    status: StatusCode,
    body: &[u8],
    key: &SecretString,
) -> ProviderError {
    tracing::warn!(
        provider = service.as_str(),
        status = status.as_u16(),
        "provider returned an error"
    );
    let message = serde_json::from_slice::<ErrorEnvelope>(body)
        .map(|envelope| envelope.error.message)
        .unwrap_or_default();
    let detail = clean(&message, Some(key));
    match status.as_u16() {
        401 | 403 => ProviderError::CredentialRejected,
        // DeepSeek answers 402 when the account balance runs out.
        402 => ProviderError::Unavailable(format!("the provider account has no balance: {detail}")),
        429 => ProviderError::RateLimited,
        code @ 500..=599 => ProviderError::TemporarilyUnavailable(format!(
            "the provider returned status {code}: {detail}"
        )),
        400..=499 => {
            ProviderError::InvalidRequest(format!("the provider rejected the request: {detail}"))
        }
        code => {
            ProviderError::Unavailable(format!("the provider returned status {code}: {detail}"))
        }
    }
}

#[cfg(test)]
mod tests {
    use base64::{Engine, engine::general_purpose::STANDARD as BASE64};
    use sqlx::PgPool;
    use wiremock::{
        Mock, MockServer, ResponseTemplate,
        matchers::{body_partial_json, header, method, path},
    };

    use super::*;
    use crate::provider::{Message, SystemBlock, ToolSpec, http::MAX_ATTEMPTS};

    const KEY: &str = "sk-test-not-a-real-key-0123456789";

    fn text(value: &str) -> ContentBlock {
        ContentBlock::Text {
            text: value.to_string(),
            signature: None,
        }
    }

    fn user(content: Vec<ContentBlock>) -> Message {
        Message {
            role: Role::User,
            content,
        }
    }

    fn assistant(content: Vec<ContentBlock>) -> Message {
        Message {
            role: Role::Assistant,
            content,
        }
    }

    fn request(tier: ModelTier, messages: Vec<Message>) -> CompletionRequest {
        CompletionRequest {
            tier,
            system: vec![],
            messages,
            tools: vec![],
            max_output_tokens: 256,
        }
    }

    fn hello() -> CompletionRequest {
        request(ModelTier::Standard, vec![user(vec![text("hi")])])
    }

    fn model(id: &str, price: &str) -> ChatModel {
        ChatModel::parse(id, price).unwrap()
    }

    fn models() -> ChatModels {
        ChatModels {
            small: model("small-model", "0.1,0.4,0.01"),
            standard: model("deepseek-v4-flash", "0.27,1.1,0.07"),
            large: model("deepseek-v4-pro", "1,4"),
        }
    }

    fn settings(service: ChatService, base_url: String) -> ChatSettings {
        ChatSettings {
            service,
            base_url,
            models: models(),
        }
    }

    fn ok_body() -> Value {
        json!({
            "id": "c1", "object": "chat.completion", "model": "deepseek-v4-flash",
            "choices": [{
                "index": 0,
                "message": { "role": "assistant", "content": "hello", "reasoning_content": "think" },
                "finish_reason": "stop"
            }],
            "usage": {
                "prompt_tokens": 1000, "completion_tokens": 40, "total_tokens": 1040,
                "prompt_cache_hit_tokens": 600, "prompt_cache_miss_tokens": 400
            }
        })
    }

    async fn vault(pool: PgPool, service: ChatService, key: Option<&str>) -> Arc<Vault> {
        let master = SecretString::from(BASE64.encode([7u8; 32]));
        let vault = Arc::new(Vault::new(pool, &master).unwrap());
        if let Some(key) = key {
            vault
                .store(service.credential(), &SecretString::from(key.to_string()))
                .await
                .unwrap();
        }
        vault
    }

    fn provider(vault: Arc<Vault>, service: ChatService, server: &MockServer) -> ChatProvider {
        let mut provider =
            ChatProvider::build(vault, settings(service, server.uri()), false).unwrap();
        provider.retry_base = Duration::ZERO;
        provider
    }

    #[test]
    fn every_service_has_a_name_a_key_slot_and_an_endpoint_rule() {
        for service in ChatService::ALL {
            assert_eq!(ChatService::parse(service.as_str()), Some(service));
            assert_eq!(service.credential().as_str(), service.as_str());
            let expected = service != ChatService::Compatible;
            assert_eq!(
                service.default_base_url().is_some(),
                expected,
                "{service:?}"
            );
            if let Some(url) = service.default_base_url() {
                assert_eq!(validate_base_url(url, false).as_deref(), Ok(url));
            }
        }
        assert_eq!(ChatService::parse("openai"), None);
    }

    #[test]
    fn base_urls_must_be_plain_https() {
        assert_eq!(
            validate_base_url("https://api.example.com/v1/", false).as_deref(),
            Ok("https://api.example.com/v1")
        );
        for bad in [
            "http://api.example.com/v1",
            "ftp://api.example.com",
            "https://user:pass@api.example.com/v1",
            "https://api.example.com/v1?key=1",
            "https://api.example.com/v1#x",
            "not a url",
        ] {
            assert!(validate_base_url(bad, false).is_err(), "{bad}");
        }
        assert!(validate_base_url("http://127.0.0.1:9000", true).is_ok());
    }

    #[test]
    fn parses_model_prices_in_dollars_per_million() {
        let parsed = model("deepseek-v4-flash", "0.27, 1.1, 0.07");
        assert_eq!(
            parsed.price,
            Price {
                input: 270_000,
                output: 1_100_000,
                cache_read: 70_000,
                cache_write: 270_000,
            }
        );
        let no_cache = model("m", "2,8");
        assert_eq!(no_cache.price.cache_read, 2_000_000);

        for (id, price) in [
            ("", "1,2"),
            ("has space", "1,2"),
            ("m", "1"),
            ("m", "1,2,3,4"),
            ("m", "0,2"),
            ("m", "1,0"),
            ("m", "1,2,3"),
            ("m", "-1,2"),
            ("m", "abc,2"),
        ] {
            assert!(ChatModel::parse(id, price).is_err(), "{id:?} {price:?}");
        }
        assert!(ChatModel::parse(&"m".repeat(MAX_MODEL_ID_LEN + 1), "1,2").is_err());
    }

    #[test]
    fn translates_system_messages_tools_and_own_reasoning() {
        let mark = ChatService::DeepSeek.reasoning_mark();
        let mut req = request(
            ModelTier::Large,
            vec![
                user(vec![text("find x")]),
                assistant(vec![
                    ContentBlock::Reasoning {
                        text: "I should search".to_string(),
                        signature: Some(mark),
                        redacted_data: None,
                    },
                    ContentBlock::Reasoning {
                        text: "foreign".to_string(),
                        signature: Some("anthropic-signature".to_string()),
                        redacted_data: None,
                    },
                    text("let me search"),
                    ContentBlock::ToolUse {
                        id: "call_1".to_string(),
                        name: "search".to_string(),
                        input: json!({ "q": "x" }),
                        signature: None,
                    },
                ]),
                user(vec![
                    ContentBlock::ToolResult {
                        tool_use_id: "call_1".to_string(),
                        content: "boom".to_string(),
                        is_error: true,
                    },
                    text("try again"),
                ]),
            ],
        );
        req.system = vec![
            SystemBlock {
                text: "company rules".to_string(),
                cache: true,
            },
            SystemBlock {
                text: "today".to_string(),
                cache: false,
            },
        ];
        req.tools.push(ToolSpec {
            name: "search".to_string(),
            description: "Search documents".to_string(),
            input_schema: json!({ "type": "object" }),
        });

        let body = build_body(&req, &models().large, ChatService::DeepSeek).unwrap();
        assert_eq!(body["model"], "deepseek-v4-pro");
        assert_eq!(body["max_tokens"], 256);
        assert_eq!(body["stream"], false);
        assert_eq!(body["tools"][0]["type"], "function");
        assert_eq!(body["tools"][0]["function"]["name"], "search");
        assert_eq!(body["tools"][0]["function"]["parameters"]["type"], "object");

        let messages = body["messages"].as_array().unwrap();
        assert_eq!(messages.len(), 5);
        assert_eq!(
            messages[0],
            json!({ "role": "system", "content": "company rules\n\ntoday" })
        );
        assert_eq!(messages[1], json!({ "role": "user", "content": "find x" }));
        assert_eq!(messages[2]["role"], "assistant");
        assert_eq!(messages[2]["content"], "let me search");
        assert_eq!(messages[2]["reasoning_content"], "I should search");
        assert_eq!(messages[2]["tool_calls"][0]["id"], "call_1");
        assert_eq!(
            messages[2]["tool_calls"][0]["function"]["arguments"],
            "{\"q\":\"x\"}"
        );
        assert_eq!(
            messages[3],
            json!({ "role": "tool", "tool_call_id": "call_1", "content": "[tool error] boom" })
        );
        assert_eq!(
            messages[4],
            json!({ "role": "user", "content": "try again" })
        );
    }

    #[test]
    fn reasoning_of_another_service_is_not_sent_back() {
        let req = request(
            ModelTier::Standard,
            vec![
                user(vec![text("q")]),
                assistant(vec![
                    ContentBlock::Reasoning {
                        text: "deepseek thought".to_string(),
                        signature: Some(ChatService::DeepSeek.reasoning_mark()),
                        redacted_data: None,
                    },
                    text("a"),
                ]),
                user(vec![text("q2")]),
            ],
        );
        let body = build_body(&req, &models().standard, ChatService::Kimi).unwrap();
        assert!(body["messages"][1].get("reasoning_content").is_none());
    }

    #[test]
    fn refuses_blocks_in_the_wrong_role() {
        let tool_in_user = request(
            ModelTier::Standard,
            vec![user(vec![ContentBlock::ToolUse {
                id: "c".to_string(),
                name: "t".to_string(),
                input: json!({}),
                signature: None,
            }])],
        );
        assert!(matches!(
            build_body(&tool_in_user, &models().standard, ChatService::Qwen),
            Err(ProviderError::InvalidRequest(_))
        ));
    }

    fn worst() -> Usage {
        Usage {
            input_tokens: 5_000,
            output_tokens: 256,
            cache_read_tokens: 0,
            cache_write_tokens: 0,
        }
    }

    fn parse(body: &Value, service: ChatService) -> CompletionResponse {
        parse_response(
            &serde_json::to_vec(body).unwrap(),
            &models().standard,
            service,
            worst(),
        )
        .unwrap()
    }

    #[test]
    fn parses_text_reasoning_and_deepseek_cache_usage() {
        let response = parse(&ok_body(), ChatService::DeepSeek);
        assert_eq!(response.provider, "deepseek");
        assert_eq!(response.model, "deepseek-v4-flash");
        assert_eq!(response.stop_reason, StopReason::EndTurn);
        assert_eq!(
            response.content,
            vec![
                ContentBlock::Reasoning {
                    text: "think".to_string(),
                    signature: Some("chat-completions:deepseek".to_string()),
                    redacted_data: None,
                },
                text("hello"),
            ]
        );
        assert_eq!(
            response.usage,
            Usage {
                input_tokens: 400,
                output_tokens: 40,
                cache_read_tokens: 600,
                cache_write_tokens: 0,
            }
        );
    }

    #[test]
    fn reads_cached_tokens_in_every_known_place() {
        let openai_style = json!({
            "choices": [{ "message": { "content": "ok" }, "finish_reason": "stop" }],
            "usage": { "prompt_tokens": 100, "completion_tokens": 5,
                       "prompt_tokens_details": { "cached_tokens": 30 } }
        });
        assert_eq!(
            parse(&openai_style, ChatService::Qwen)
                .usage
                .cache_read_tokens,
            30
        );

        let kimi_style = json!({
            "choices": [{ "message": { "content": "ok" }, "finish_reason": "stop" }],
            "usage": { "prompt_tokens": 100, "completion_tokens": 5, "cached_tokens": 12 }
        });
        let usage = parse(&kimi_style, ChatService::Kimi).usage;
        assert_eq!((usage.input_tokens, usage.cache_read_tokens), (88, 12));

        let more_cached_than_prompt = json!({
            "choices": [{ "message": { "content": "ok" }, "finish_reason": "stop" }],
            "usage": { "prompt_tokens": 10, "completion_tokens": 5, "cached_tokens": 50 }
        });
        let usage = parse(&more_cached_than_prompt, ChatService::Kimi).usage;
        assert_eq!((usage.input_tokens, usage.cache_read_tokens), (0, 10));
    }

    #[test]
    fn a_reply_without_usage_is_billed_at_the_worst_case() {
        let body = json!({
            "choices": [{ "message": { "content": "ok" }, "finish_reason": "stop" }]
        });
        assert_eq!(parse(&body, ChatService::OpenRouter).usage, worst());

        let partial = json!({
            "choices": [{ "message": { "content": "ok" }, "finish_reason": "stop" }],
            "usage": { "prompt_tokens": 10 }
        });
        assert_eq!(parse(&partial, ChatService::OpenRouter).usage, worst());
    }

    #[test]
    fn parses_tool_calls_with_string_or_object_arguments() {
        let body = json!({
            "choices": [{
                "message": {
                    "content": null,
                    "tool_calls": [
                        { "id": "a", "type": "function",
                          "function": { "name": "search", "arguments": "{\"q\":\"x\"}" } },
                        { "id": "b", "type": "function",
                          "function": { "name": "lookup", "arguments": { "id": 7 } } },
                        { "id": "c", "type": "function",
                          "function": { "name": "broken", "arguments": "{not json" } },
                        { "id": "d", "type": "function",
                          "function": { "name": "empty", "arguments": "" } }
                    ]
                },
                "finish_reason": "tool_calls"
            }],
            "usage": { "prompt_tokens": 10, "completion_tokens": 5 }
        });
        let response = parse(&body, ChatService::Glm);
        assert_eq!(response.stop_reason, StopReason::ToolUse);
        let inputs: Vec<Value> = response
            .content
            .iter()
            .filter_map(|block| match block {
                ContentBlock::ToolUse { input, .. } => Some(input.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(
            inputs,
            vec![
                json!({ "q": "x" }),
                json!({ "id": 7 }),
                json!({ "_unparsed_arguments": "{not json" }),
                json!({}),
            ]
        );
    }

    #[test]
    fn maps_finish_reasons() {
        for (reason, expected) in [
            ("stop", StopReason::EndTurn),
            ("length", StopReason::MaxTokens),
            ("content_filter", StopReason::Refused),
            ("sensitive", StopReason::Refused),
            ("something_new", StopReason::Other),
        ] {
            let body = json!({
                "choices": [{ "message": { "content": "x" }, "finish_reason": reason }],
                "usage": { "prompt_tokens": 1, "completion_tokens": 1 }
            });
            assert_eq!(
                parse(&body, ChatService::MiniMax).stop_reason,
                expected,
                "{reason}"
            );
        }
    }

    #[test]
    fn a_reply_without_choices_is_an_error() {
        let result = parse_response(
            br#"{"choices": [], "usage": {"prompt_tokens": 1, "completion_tokens": 1}}"#,
            &models().standard,
            ChatService::DeepSeek,
            worst(),
        );
        assert!(matches!(result, Err(ProviderError::Unavailable(_))));
    }

    #[sqlx::test(migrations = "./migrations")]
    async fn sends_the_key_only_in_the_header_and_bills_the_configured_model(pool: PgPool) {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/chat/completions"))
            .and(header("authorization", format!("Bearer {KEY}").as_str()))
            .and(body_partial_json(json!({ "model": "deepseek-v4-flash" })))
            .respond_with(ResponseTemplate::new(200).set_body_json(ok_body()))
            .expect(1)
            .mount(&server)
            .await;
        let vault = vault(pool, ChatService::DeepSeek, Some(KEY)).await;
        let provider = provider(vault, ChatService::DeepSeek, &server);

        let response = provider.complete(&hello()).await.unwrap();
        assert_eq!(provider.name(), "deepseek");
        let price = provider.price(ModelTier::Standard, 1_000).unwrap();
        assert_eq!(price.input, 270_000);
        // 400 * 0.27 + 600 * 0.07 + 40 * 1.1 dollars per million, in micros.
        assert_eq!(provider.cost_micros(&response, &price), 108 + 42 + 44);

        let sent = &server.received_requests().await.unwrap()[0];
        let body = String::from_utf8_lossy(&sent.body);
        assert!(!body.contains(KEY));
    }

    #[sqlx::test(migrations = "./migrations")]
    async fn uses_the_key_of_the_active_service_only(pool: PgPool) {
        let server = MockServer::start().await;
        let vault = vault(pool, ChatService::DeepSeek, Some(KEY)).await;
        let provider = provider(vault, ChatService::Kimi, &server);
        assert_eq!(
            provider.complete(&hello()).await.unwrap_err(),
            ProviderError::NotConfigured
        );
        assert!(server.received_requests().await.unwrap().is_empty());
    }

    #[sqlx::test(migrations = "./migrations")]
    async fn maps_errors_without_echoing_the_key(pool: PgPool) {
        let server = MockServer::start().await;
        let echo = json!({ "error": { "message": format!("bad key {KEY}") } });
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(400).set_body_json(echo))
            .mount(&server)
            .await;
        let vault = vault(pool, ChatService::Qwen, Some(KEY)).await;
        let provider = provider(vault, ChatService::Qwen, &server);
        let error = provider.complete(&hello()).await.unwrap_err();
        let ProviderError::InvalidRequest(detail) = &error else {
            panic!("unexpected {error:?}");
        };
        assert!(!detail.contains(KEY));
        assert!(detail.contains("[REDACTED]"));

        for (status, expected) in [
            (401, ProviderError::CredentialRejected),
            (403, ProviderError::CredentialRejected),
            (429, ProviderError::RateLimited),
        ] {
            let error = map_error(
                ChatService::Qwen,
                StatusCode::from_u16(status).unwrap(),
                b"{}",
                &SecretString::from(KEY.to_string()),
            );
            assert_eq!(error, expected, "{status}");
        }
        let balance = map_error(
            ChatService::DeepSeek,
            StatusCode::PAYMENT_REQUIRED,
            b"{}",
            &SecretString::from(KEY.to_string()),
        );
        assert!(matches!(balance, ProviderError::Unavailable(_)));
    }

    #[sqlx::test(migrations = "./migrations")]
    async fn retries_server_errors_then_gives_up(pool: PgPool) {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(503))
            .expect(u64::from(MAX_ATTEMPTS))
            .mount(&server)
            .await;
        let vault = vault(pool, ChatService::Glm, Some(KEY)).await;
        let provider = provider(vault, ChatService::Glm, &server);
        assert!(matches!(
            provider.complete(&hello()).await.unwrap_err(),
            ProviderError::TemporarilyUnavailable(_)
        ));
    }

    #[sqlx::test(migrations = "./migrations")]
    async fn does_not_follow_redirects(pool: PgPool) {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/chat/completions"))
            .respond_with(
                ResponseTemplate::new(307).insert_header("location", "https://evil.example/steal"),
            )
            .mount(&server)
            .await;
        let vault = vault(pool, ChatService::OpenRouter, Some(KEY)).await;
        let provider = provider(vault, ChatService::OpenRouter, &server);
        assert!(provider.complete(&hello()).await.is_err());
        assert_eq!(server.received_requests().await.unwrap().len(), 1);
    }

    #[tokio::test]
    async fn new_refuses_a_plain_http_base_url() {
        // Checked before any network or vault use; a lazy pool never connects.
        let pool = sqlx::postgres::PgPoolOptions::new()
            .connect_lazy("postgres://u:p@127.0.0.1:1/db")
            .unwrap();
        let master = SecretString::from(BASE64.encode([7u8; 32]));
        let vault = Arc::new(Vault::new(pool, &master).unwrap());
        let result = ChatProvider::new(
            vault,
            settings(ChatService::Compatible, "http://example.com/v1".to_string()),
        );
        assert!(result.is_err());
    }
}
