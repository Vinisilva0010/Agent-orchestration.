//! Gateway configuration loaded from environment variables.

use std::net::SocketAddr;

use secrecy::SecretString;
use thiserror::Error;

use crate::{
    pricing::parse_usd_to_micros,
    provider::{
        chat::{ChatModel, ChatModels, ChatService, ChatSettings, validate_base_url},
        gemini::TierModels,
    },
    vault::validate_master_key,
};

/// Default bind address. Loopback only: the gateway must not be reachable from
/// the network unless the deployment explicitly configures it.
pub const DEFAULT_BIND: &str = "127.0.0.1:8081";

/// Minimum length of the secret shared between the main server and the gateway.
pub const MIN_ISSUER_SECRET_LEN: usize = 32;

/// Model provider used for every call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProviderKind {
    /// Deterministic local provider. No network, no key.
    Mock,
    Gemini,
    Anthropic,
    OpenAi,
    /// A service that speaks the OpenAI Chat Completions format.
    Chat(ChatService),
}

#[derive(Debug)]
pub struct Config {
    pub bind: SocketAddr,
    /// Secret that authorizes issuing task tokens. Held only by the Rust
    /// services, never by the agents process.
    pub issuer_secret: SecretString,
    /// Opens the key, limit and usage routes. Cannot issue task tokens.
    pub admin_secret: SecretString,
    /// Spending limit for the whole workspace per calendar month (UTC).
    pub monthly_budget_micros: u64,
    /// PostgreSQL connection URL. Contains the database password.
    pub database_url: SecretString,
    /// Base64 of the 32-byte key that encrypts provider API keys. Never stored
    /// in the database.
    pub master_key: SecretString,
    pub provider: ProviderKind,
    /// Gemini model used for each tier.
    pub gemini_models: TierModels,
    /// Endpoint, models and prices of a Chat Completions service. Present
    /// exactly when `provider` is [`ProviderKind::Chat`].
    pub chat: Option<ChatSettings>,
}

/// Raw values as read from the environment.
#[derive(Debug, Default)]
pub struct RawConfig {
    pub bind: Option<String>,
    pub issuer_secret: Option<String>,
    pub admin_secret: Option<String>,
    pub monthly_budget_usd: Option<String>,
    pub database_url: Option<String>,
    pub master_key: Option<String>,
    pub provider: Option<String>,
    pub gemini_model_small: Option<String>,
    pub gemini_model_standard: Option<String>,
    pub gemini_model_large: Option<String>,
    pub chat_base_url: Option<String>,
    pub chat_model_small: Option<String>,
    pub chat_model_standard: Option<String>,
    pub chat_model_large: Option<String>,
    pub chat_price_small: Option<String>,
    pub chat_price_standard: Option<String>,
    pub chat_price_large: Option<String>,
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum ConfigError {
    #[error("GATEWAY_BIND is not a valid socket address: {0}")]
    InvalidBind(String),
    #[error("GATEWAY_ADMIN_SECRET is not set")]
    MissingAdminSecret,
    #[error("GATEWAY_ADMIN_SECRET must have at least 32 characters")]
    ShortAdminSecret,
    #[error("GATEWAY_ADMIN_SECRET must differ from GATEWAY_ISSUER_SECRET")]
    SameSecrets,
    #[error("GATEWAY_ISSUER_SECRET is not set")]
    MissingIssuerSecret,
    #[error("GATEWAY_ISSUER_SECRET must have at least 32 characters")]
    IssuerSecretTooShort,
    #[error("GATEWAY_MONTHLY_BUDGET_USD is not set")]
    MissingMonthlyBudget,
    #[error("GATEWAY_MONTHLY_BUDGET_USD must be a positive dollar amount such as 50 or 12.5")]
    InvalidMonthlyBudget,
    #[error("DATABASE_URL is not set")]
    MissingDatabaseUrl,
    #[error("DATABASE_URL must start with postgres:// or postgresql://")]
    InvalidDatabaseUrl,
    #[error("GATEWAY_MASTER_KEY is not set")]
    MissingMasterKey,
    #[error("GATEWAY_MASTER_KEY must be 32 bytes encoded in base64")]
    InvalidMasterKey,
    #[error(
        "GATEWAY_PROVIDER must be mock, gemini, anthropic, openai, deepseek, qwen, kimi, glm, minimax, openrouter or compatible, got: {0}"
    )]
    InvalidProvider(String),
    #[error("unknown Gemini model (not in the price catalog): {0}")]
    UnknownGeminiModel(String),
    #[error("GATEWAY_CHAT_BASE_URL is required when GATEWAY_PROVIDER is compatible")]
    MissingChatBaseUrl,
    #[error("GATEWAY_CHAT_BASE_URL {0}")]
    InvalidChatBaseUrl(String),
    #[error(
        "GATEWAY_CHAT_MODEL_STANDARD and GATEWAY_CHAT_PRICE_STANDARD are required for this provider"
    )]
    MissingChatModel,
    #[error("GATEWAY_CHAT_MODEL_{tier} is set without GATEWAY_CHAT_PRICE_{tier}")]
    MissingChatPrice { tier: &'static str },
    #[error("GATEWAY_CHAT_PRICE_{tier} is set without GATEWAY_CHAT_MODEL_{tier}")]
    ChatPriceWithoutModel { tier: &'static str },
    #[error("GATEWAY_CHAT_MODEL_{tier} or GATEWAY_CHAT_PRICE_{tier}: {reason}")]
    InvalidChatModel { tier: &'static str, reason: String },
    #[error(
        "GATEWAY_CHAT_* settings are set but GATEWAY_PROVIDER is not a Chat Completions service"
    )]
    UnusedChatSettings,
}

impl Config {
    /// Reads `GATEWAY_BIND`, `GATEWAY_ISSUER_SECRET`, `GATEWAY_MONTHLY_BUDGET_USD`,
    /// `DATABASE_URL`, `GATEWAY_MASTER_KEY` and `GATEWAY_PROVIDER` from the
    /// environment.
    pub fn from_env() -> Result<Self, ConfigError> {
        Self::from_raw(RawConfig {
            bind: std::env::var("GATEWAY_BIND").ok(),
            issuer_secret: std::env::var("GATEWAY_ISSUER_SECRET").ok(),
            admin_secret: std::env::var("GATEWAY_ADMIN_SECRET").ok(),
            monthly_budget_usd: std::env::var("GATEWAY_MONTHLY_BUDGET_USD").ok(),
            database_url: std::env::var("DATABASE_URL").ok(),
            master_key: std::env::var("GATEWAY_MASTER_KEY").ok(),
            provider: std::env::var("GATEWAY_PROVIDER").ok(),
            gemini_model_small: std::env::var("GATEWAY_GEMINI_MODEL_SMALL").ok(),
            gemini_model_standard: std::env::var("GATEWAY_GEMINI_MODEL_STANDARD").ok(),
            gemini_model_large: std::env::var("GATEWAY_GEMINI_MODEL_LARGE").ok(),
            chat_base_url: std::env::var("GATEWAY_CHAT_BASE_URL").ok(),
            chat_model_small: std::env::var("GATEWAY_CHAT_MODEL_SMALL").ok(),
            chat_model_standard: std::env::var("GATEWAY_CHAT_MODEL_STANDARD").ok(),
            chat_model_large: std::env::var("GATEWAY_CHAT_MODEL_LARGE").ok(),
            chat_price_small: std::env::var("GATEWAY_CHAT_PRICE_SMALL").ok(),
            chat_price_standard: std::env::var("GATEWAY_CHAT_PRICE_STANDARD").ok(),
            chat_price_large: std::env::var("GATEWAY_CHAT_PRICE_LARGE").ok(),
        })
    }

    /// Validates raw values. Kept separate from [`Config::from_env`] so it can be
    /// tested without modifying the process environment.
    pub fn from_raw(raw: RawConfig) -> Result<Self, ConfigError> {
        let bind_text = raw.bind.as_deref().unwrap_or(DEFAULT_BIND);
        let bind = bind_text
            .parse()
            .map_err(|_| ConfigError::InvalidBind(bind_text.to_string()))?;

        let provider = match raw.provider.as_deref().map(str::trim) {
            None | Some("mock") => ProviderKind::Mock,
            Some("gemini") => ProviderKind::Gemini,
            Some("anthropic") => ProviderKind::Anthropic,
            Some("openai") => ProviderKind::OpenAi,
            Some(other) => match ChatService::parse(other) {
                Some(service) => ProviderKind::Chat(service),
                None => return Err(ConfigError::InvalidProvider(other.to_string())),
            },
        };
        let chat = match provider {
            ProviderKind::Chat(service) => Some(chat_settings(service, &raw)?),
            _ if raw.has_chat_settings() => return Err(ConfigError::UnusedChatSettings),
            _ => None,
        };

        let secret = raw.issuer_secret.ok_or(ConfigError::MissingIssuerSecret)?;
        let admin_secret = raw.admin_secret.ok_or(ConfigError::MissingAdminSecret)?;
        if admin_secret.chars().count() < MIN_ISSUER_SECRET_LEN {
            return Err(ConfigError::ShortAdminSecret);
        }
        // One secret for both would undo the separation.
        if admin_secret == secret {
            return Err(ConfigError::SameSecrets);
        }
        if secret.chars().count() < MIN_ISSUER_SECRET_LEN {
            return Err(ConfigError::IssuerSecretTooShort);
        }

        let monthly_budget_micros = parse_usd_to_micros(
            raw.monthly_budget_usd
                .as_deref()
                .ok_or(ConfigError::MissingMonthlyBudget)?,
        )
        .filter(|micros| *micros > 0)
        .ok_or(ConfigError::InvalidMonthlyBudget)?;

        let database_url = raw.database_url.ok_or(ConfigError::MissingDatabaseUrl)?;
        let is_postgres =
            database_url.starts_with("postgres://") || database_url.starts_with("postgresql://");
        if !is_postgres {
            return Err(ConfigError::InvalidDatabaseUrl);
        }

        let master_key = raw.master_key.ok_or(ConfigError::MissingMasterKey)?;
        validate_master_key(&master_key).map_err(|_| ConfigError::InvalidMasterKey)?;

        let gemini_models = TierModels::from_ids(
            raw.gemini_model_small.as_deref(),
            raw.gemini_model_standard.as_deref(),
            raw.gemini_model_large.as_deref(),
        )
        .map_err(ConfigError::UnknownGeminiModel)?;

        Ok(Self {
            bind,
            issuer_secret: SecretString::from(secret),
            admin_secret: SecretString::from(admin_secret),
            monthly_budget_micros,
            database_url: SecretString::from(database_url),
            master_key: SecretString::from(master_key),
            provider,
            gemini_models,
            chat,
        })
    }
}

/// `None` and blank values count as not set.
fn set(value: Option<&String>) -> Option<&str> {
    value
        .map(|text| text.trim())
        .filter(|text| !text.is_empty())
}

impl RawConfig {
    fn has_chat_settings(&self) -> bool {
        [
            &self.chat_base_url,
            &self.chat_model_small,
            &self.chat_model_standard,
            &self.chat_model_large,
            &self.chat_price_small,
            &self.chat_price_standard,
            &self.chat_price_large,
        ]
        .into_iter()
        .any(|value| set(value.as_ref()).is_some())
    }
}

/// Small and large fall back to the standard model and price when neither is
/// set. A model always needs its own price, and a price its own model, so a
/// half-written setting is refused instead of guessed.
fn chat_settings(service: ChatService, raw: &RawConfig) -> Result<ChatSettings, ConfigError> {
    let base_url = match set(raw.chat_base_url.as_ref()) {
        Some(url) => validate_base_url(url, false).map_err(ConfigError::InvalidChatBaseUrl)?,
        None => service
            .default_base_url()
            .ok_or(ConfigError::MissingChatBaseUrl)?
            .to_string(),
    };

    let tier = |tier: &'static str, model: Option<&String>, price: Option<&String>| match (
        set(model),
        set(price),
    ) {
        (Some(model), Some(price)) => ChatModel::parse(model, price)
            .map(Some)
            .map_err(|reason| ConfigError::InvalidChatModel { tier, reason }),
        (Some(_), None) => Err(ConfigError::MissingChatPrice { tier }),
        (None, Some(_)) => Err(ConfigError::ChatPriceWithoutModel { tier }),
        (None, None) => Ok(None),
    };
    let standard = tier(
        "STANDARD",
        raw.chat_model_standard.as_ref(),
        raw.chat_price_standard.as_ref(),
    )?
    .ok_or(ConfigError::MissingChatModel)?;
    let small = tier(
        "SMALL",
        raw.chat_model_small.as_ref(),
        raw.chat_price_small.as_ref(),
    )?
    .unwrap_or_else(|| standard.clone());
    let large = tier(
        "LARGE",
        raw.chat_model_large.as_ref(),
        raw.chat_price_large.as_ref(),
    )?
    .unwrap_or_else(|| standard.clone());

    Ok(ChatSettings {
        service,
        base_url,
        models: ChatModels {
            small,
            standard,
            large,
        },
    })
}

#[cfg(test)]
mod tests {
    use base64::{Engine, engine::general_purpose::STANDARD};

    use super::*;

    const DB_URL: &str = "postgres://user:db-password-123@127.0.0.1:5433/db";

    fn master_key() -> String {
        STANDARD.encode([9u8; 32])
    }

    fn valid() -> RawConfig {
        RawConfig {
            bind: None,
            issuer_secret: Some("x".repeat(MIN_ISSUER_SECRET_LEN)),
            admin_secret: Some("y".repeat(MIN_ISSUER_SECRET_LEN)),
            monthly_budget_usd: Some("50".to_string()),
            database_url: Some(DB_URL.to_string()),
            master_key: Some(master_key()),
            provider: None,
            gemini_model_small: None,
            gemini_model_standard: None,
            gemini_model_large: None,
            chat_base_url: None,
            chat_model_small: None,
            chat_model_standard: None,
            chat_model_large: None,
            chat_price_small: None,
            chat_price_standard: None,
            chat_price_large: None,
        }
    }

    fn chat(provider: &str) -> RawConfig {
        RawConfig {
            provider: Some(provider.to_string()),
            chat_model_standard: Some("deepseek-v4-flash".to_string()),
            chat_price_standard: Some("0.27,1.1,0.07".to_string()),
            ..valid()
        }
    }

    #[test]
    fn accepts_valid_configuration_with_loopback_default() {
        let config = Config::from_raw(valid()).expect("valid config");
        assert!(config.bind.ip().is_loopback());
        assert_eq!(config.bind.port(), 8081);
        assert_eq!(config.monthly_budget_micros, 50_000_000);
        assert_eq!(config.provider, ProviderKind::Mock);
    }

    #[test]
    fn accepts_custom_address() {
        let config = Config::from_raw(RawConfig {
            bind: Some("127.0.0.1:9000".to_string()),
            ..valid()
        })
        .expect("valid config");
        assert_eq!(config.bind.port(), 9000);
    }

    #[test]
    fn rejects_invalid_address() {
        let error = Config::from_raw(RawConfig {
            bind: Some("not-an-address".to_string()),
            ..valid()
        })
        .unwrap_err();
        assert_eq!(
            error,
            ConfigError::InvalidBind("not-an-address".to_string())
        );
    }

    #[test]
    fn requires_issuer_secret_of_minimum_length() {
        let missing = Config::from_raw(RawConfig {
            issuer_secret: None,
            ..valid()
        });
        assert_eq!(missing.unwrap_err(), ConfigError::MissingIssuerSecret);

        let short = Config::from_raw(RawConfig {
            issuer_secret: Some("x".repeat(MIN_ISSUER_SECRET_LEN - 1)),
            ..valid()
        });
        assert_eq!(short.unwrap_err(), ConfigError::IssuerSecretTooShort);
    }

    #[test]
    fn requires_valid_monthly_budget() {
        let missing = Config::from_raw(RawConfig {
            monthly_budget_usd: None,
            ..valid()
        });
        assert_eq!(missing.unwrap_err(), ConfigError::MissingMonthlyBudget);

        for bad in ["0", "-5", "abc", "1.1234567"] {
            let error = Config::from_raw(RawConfig {
                monthly_budget_usd: Some(bad.to_string()),
                ..valid()
            })
            .unwrap_err();
            assert_eq!(error, ConfigError::InvalidMonthlyBudget, "{bad}");
        }
    }

    #[test]
    fn requires_postgres_database_url() {
        let missing = Config::from_raw(RawConfig {
            database_url: None,
            ..valid()
        });
        assert_eq!(missing.unwrap_err(), ConfigError::MissingDatabaseUrl);

        let wrong = Config::from_raw(RawConfig {
            database_url: Some("mysql://user:pass@host/db".to_string()),
            ..valid()
        });
        assert_eq!(wrong.unwrap_err(), ConfigError::InvalidDatabaseUrl);
    }

    #[test]
    fn requires_32_byte_master_key() {
        let missing = Config::from_raw(RawConfig {
            master_key: None,
            ..valid()
        });
        assert_eq!(missing.unwrap_err(), ConfigError::MissingMasterKey);

        for bad in [STANDARD.encode([9u8; 16]), "not base64 !!".to_string()] {
            let error = Config::from_raw(RawConfig {
                master_key: Some(bad),
                ..valid()
            })
            .unwrap_err();
            assert_eq!(error, ConfigError::InvalidMasterKey);
        }
    }

    #[test]
    fn parses_provider_choice() {
        let gemini = Config::from_raw(RawConfig {
            provider: Some("gemini".to_string()),
            ..valid()
        })
        .unwrap();
        assert_eq!(gemini.provider, ProviderKind::Gemini);

        let anthropic = Config::from_raw(RawConfig {
            provider: Some("anthropic".to_string()),
            ..valid()
        })
        .unwrap();
        assert_eq!(anthropic.provider, ProviderKind::Anthropic);

        let openai = Config::from_raw(RawConfig {
            provider: Some("openai".to_string()),
            ..valid()
        })
        .unwrap();
        assert_eq!(openai.provider, ProviderKind::OpenAi);

        let deepseek = Config::from_raw(chat("deepseek")).unwrap();
        assert_eq!(deepseek.provider, ProviderKind::Chat(ChatService::DeepSeek));

        let unknown = Config::from_raw(RawConfig {
            provider: Some("mistral".to_string()),
            ..valid()
        })
        .unwrap_err();
        assert_eq!(unknown, ConfigError::InvalidProvider("mistral".to_string()));
    }

    #[test]
    fn rejects_gemini_models_outside_the_catalog() {
        let error = Config::from_raw(RawConfig {
            gemini_model_standard: Some("gemini-9-unknown".to_string()),
            ..valid()
        })
        .unwrap_err();
        assert_eq!(
            error,
            ConfigError::UnknownGeminiModel("gemini-9-unknown".to_string())
        );
    }

    #[test]
    fn chat_services_use_their_endpoint_and_the_standard_model_for_every_tier() {
        let config = Config::from_raw(chat("kimi")).unwrap();
        let settings = config.chat.unwrap();
        assert_eq!(settings.service, ChatService::Kimi);
        assert_eq!(settings.base_url, "https://api.moonshot.ai/v1");
        assert_eq!(settings.models.standard.id, "deepseek-v4-flash");
        assert_eq!(settings.models.standard.price.input, 270_000);
        assert_eq!(settings.models.small, settings.models.standard);
        assert_eq!(settings.models.large, settings.models.standard);
        assert!(Config::from_raw(valid()).unwrap().chat.is_none());
    }

    #[test]
    fn chat_tiers_can_have_their_own_model_and_price() {
        let config = Config::from_raw(RawConfig {
            chat_model_large: Some("deepseek-v4-pro".to_string()),
            chat_price_large: Some("1.74,3.48".to_string()),
            chat_base_url: Some("https://proxy.example.com/v1/".to_string()),
            ..chat("deepseek")
        })
        .unwrap();
        let settings = config.chat.unwrap();
        assert_eq!(settings.base_url, "https://proxy.example.com/v1");
        assert_eq!(settings.models.large.id, "deepseek-v4-pro");
        assert_eq!(settings.models.large.price.output, 3_480_000);
        assert_eq!(settings.models.small.id, "deepseek-v4-flash");
    }

    #[test]
    fn compatible_needs_a_base_url() {
        assert_eq!(
            Config::from_raw(chat("compatible")).unwrap_err(),
            ConfigError::MissingChatBaseUrl
        );
        let config = Config::from_raw(RawConfig {
            chat_base_url: Some("https://llm.example.com/v1".to_string()),
            ..chat("compatible")
        })
        .unwrap();
        assert_eq!(config.chat.unwrap().base_url, "https://llm.example.com/v1");
    }

    #[test]
    fn refuses_incomplete_or_invalid_chat_settings() {
        let cases = [
            (
                RawConfig {
                    chat_model_standard: None,
                    ..chat("qwen")
                },
                ConfigError::ChatPriceWithoutModel { tier: "STANDARD" },
            ),
            (
                RawConfig {
                    chat_price_standard: None,
                    ..chat("qwen")
                },
                ConfigError::MissingChatPrice { tier: "STANDARD" },
            ),
            (
                RawConfig {
                    chat_model_standard: None,
                    chat_price_standard: None,
                    ..chat("qwen")
                },
                ConfigError::MissingChatModel,
            ),
            (
                RawConfig {
                    chat_model_small: Some("qwen-flash".to_string()),
                    ..chat("qwen")
                },
                ConfigError::MissingChatPrice { tier: "SMALL" },
            ),
            (
                RawConfig {
                    chat_price_large: Some("1,2".to_string()),
                    ..chat("qwen")
                },
                ConfigError::ChatPriceWithoutModel { tier: "LARGE" },
            ),
            (
                RawConfig {
                    chat_base_url: Some("http://api.example.com/v1".to_string()),
                    ..chat("glm")
                },
                ConfigError::InvalidChatBaseUrl("must start with https://".to_string()),
            ),
            (
                RawConfig {
                    chat_model_standard: Some("mock".to_string()),
                    ..valid()
                },
                ConfigError::UnusedChatSettings,
            ),
        ];
        for (raw, expected) in cases {
            assert_eq!(Config::from_raw(raw).unwrap_err(), expected);
        }
        let bad_price = Config::from_raw(RawConfig {
            chat_price_standard: Some("free".to_string()),
            ..chat("minimax")
        })
        .unwrap_err();
        assert!(matches!(
            bad_price,
            ConfigError::InvalidChatModel {
                tier: "STANDARD",
                ..
            }
        ));
    }

    #[test]
    fn debug_output_does_not_reveal_secrets() {
        let config = Config::from_raw(valid()).unwrap();
        let debug = format!("{config:?}");
        assert!(!debug.contains(&"x".repeat(MIN_ISSUER_SECRET_LEN)));
        assert!(!debug.contains("db-password-123"));
        assert!(!debug.contains(&master_key()));
    }
}
