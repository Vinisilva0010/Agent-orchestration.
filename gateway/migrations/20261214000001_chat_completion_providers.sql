-- Key slots for the services that speak the OpenAI Chat Completions format
-- (Phase 5). The list must match CredentialProvider in gateway/src/vault.rs.
ALTER TABLE provider_credentials DROP CONSTRAINT provider_credentials_provider_check;
ALTER TABLE provider_credentials ADD CONSTRAINT provider_credentials_provider_check CHECK (
    provider IN (
        'anthropic', 'openai', 'gemini',
        'deepseek', 'qwen', 'kimi', 'glm', 'minimax', 'openrouter', 'compatible'
    )
);
