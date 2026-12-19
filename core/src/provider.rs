use crate::request::merge_json;
use serde::Deserialize;
use serde_json::{json, Value};
use std::sync::LazyLock;
use url::Url;

/// An LLM API family. Each provider owns its settings, endpoint, authentication header, request
/// shape, model defaults, and response parsing. OpenAI-compatible servers (including local ones
/// and Gemini's OpenAI-compatible endpoint) use `OpenAi` with a custom base URL. `ChatGpt` is
/// OpenAI's Responses API with a token from "Sign in with ChatGPT" instead of an API key; its
/// address is fixed, so that the token cannot be sent anywhere else.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Provider {
    OpenAi,
    Anthropic,
    ChatGpt,
}

impl Provider {
    /// The provider used until the user chooses another: Sign in with ChatGPT.
    pub const DEFAULT: Provider = Provider::ChatGpt;

    /// Reads a provider name from the settings; None or an empty name is [`Provider::DEFAULT`].
    pub fn parse_or_default(name: Option<&str>) -> Result<Self, String> {
        match name.map(str::trim).filter(|name| !name.is_empty()) {
            None => Ok(Self::DEFAULT),
            Some(name) => Self::parse(Some(name)),
        }
    }

    /// Reads a provider name such as openai; None or an empty name is OpenAI.
    pub fn parse(name: Option<&str>) -> Result<Self, String> {
        match name
            .map(str::trim)
            .unwrap_or_default()
            .to_ascii_lowercase()
            .as_str()
        {
            "" | "openai" => Ok(Self::OpenAi),
            "anthropic" => Ok(Self::Anthropic),
            "chatgpt" => Ok(Self::ChatGpt),
            other => Err(format!(
                "The provider must be openai, anthropic or chatgpt, not {other:?}."
            )),
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::OpenAi => "openai",
            Self::Anthropic => "anthropic",
            Self::ChatGpt => "chatgpt",
        }
    }

    pub fn default_base_url(self) -> &'static str {
        match self {
            Self::OpenAi | Self::ChatGpt => "https://api.openai.com/v1",
            Self::Anthropic => "https://api.anthropic.com/v1",
        }
    }

    pub fn default_model(self) -> &'static str {
        match self {
            Self::OpenAi | Self::ChatGpt => "gpt-6.2-sol",
            Self::Anthropic => "claude-sonnet-5-5",
        }
    }

    pub(crate) fn route(self) -> &'static str {
        match self {
            Self::OpenAi => "chat/completions",
            Self::Anthropic => "messages",
            Self::ChatGpt => "responses",
        }
    }

    /// The header that carries the API key, and the text placed before the key.
    pub(crate) fn auth_header(self) -> (&'static str, &'static str) {
        match self {
            Self::OpenAi | Self::ChatGpt => ("Authorization", "Bearer"),
            Self::Anthropic => ("x-api-key", ""),
        }
    }

    pub(crate) fn extra_headers(self) -> Value {
        match self {
            Self::OpenAi | Self::ChatGpt => json!({}),
            Self::Anthropic => json!({ "anthropic-version": "2026-10-21" }),
        }
    }
}

/// The full request address for a provider and an optional base URL, or why it is not valid.
pub fn api_endpoint(provider: Provider, base_url: Option<&str>) -> Result<String, String> {
    if provider == Provider::ChatGpt {
        // The sign-in token is only for OpenAI's own address, whatever the settings say.
        return Ok(crate::chatgpt::RESPONSES_ENDPOINT.to_owned());
    }
    endpoint_at(provider, base_url, provider.route())
}

/// The address that lists the models of a service, for the same provider and base URL.
pub fn models_endpoint(provider: Provider, base_url: Option<&str>) -> Result<String, String> {
    if provider == Provider::ChatGpt {
        return Ok(crate::chatgpt::MODELS_ENDPOINT.to_owned());
    }
    let endpoint = endpoint_at(provider, base_url, "models")?;
    if provider == Provider::OpenAi
        && endpoint == "https://generativelanguage.googleapis.com/v1beta/openai/models"
    {
        return Ok(GEMINI_MODELS_ENDPOINT.to_owned());
    }
    if provider == Provider::OpenAi && endpoint == "https://api.anthropic.com/v1/models" {
        return Ok(CLAUDE_MODELS_ENDPOINT.to_owned());
    }
    Ok(match provider {
        // Anthropic lists 20 models per page unless asked for more.
        Provider::Anthropic => format!("{endpoint}?limit=1000"),
        Provider::OpenAi | Provider::ChatGpt => endpoint,
    })
}

pub(crate) const CLAUDE_MODELS_ENDPOINT: &str = "https://api.anthropic.com/v1/models?limit=1000";

pub(crate) const GEMINI_MODELS_ENDPOINT: &str =
    "https://generativelanguage.googleapis.com/v1beta/models";

fn endpoint_at(provider: Provider, base_url: Option<&str>, route: &str) -> Result<String, String> {
    let message =
        "The base URL must be an HTTP(S) address without credentials, a query, or a fragment."
            .to_owned();
    let base = base_url
        .filter(|value| !value.is_empty())
        .unwrap_or(provider.default_base_url());
    let url = Url::parse(base).map_err(|_| message.clone())?;
    if !matches!(url.scheme(), "http" | "https")
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err(message);
    }
    Ok(format!("{}/{}", url.as_str().trim_end_matches('/'), route))
}

pub(crate) fn model_matches(model: &str, family: &str) -> bool {
    model == family
        || model
            .strip_prefix(family)
            .is_some_and(|suffix| suffix.starts_with('-'))
}

/// Model defaults from `core/models.toml`.
#[derive(Deserialize)]
struct ModelDefaults {
    openai_compatible: ProviderDefaults,
    openai: ProviderDefaults,
    anthropic: ProviderDefaults,
    chatgpt: ProviderDefaults,
}

#[derive(Deserialize)]
struct ProviderDefaults {
    /// For OpenAI: requests to HTTPS on this host and the default port use these defaults.
    official_host: Option<String>,
    base: Value,
    #[serde(default)]
    rules: Vec<ModelRule>,
}

#[derive(Deserialize)]
struct ModelRule {
    https_host: Option<String>,
    exact: Option<String>,
    #[serde(default)]
    prefix: Vec<String>,
    #[serde(default)]
    family: Vec<String>,
    options: Value,
}

impl ModelRule {
    fn matches(&self, endpoint: &Url, model: &str) -> bool {
        if let Some(host) = self.https_host.as_deref() {
            if endpoint.scheme() != "https"
                || endpoint.host_str() != Some(host)
                || endpoint.port().is_some()
            {
                return false;
            }
        }
        self.exact.as_deref() == Some(model)
            || self
                .prefix
                .iter()
                .any(|prefix| model.starts_with(prefix.as_str()))
            || self
                .family
                .iter()
                .any(|family| model_matches(model, family))
    }
}

static MODEL_DEFAULTS: LazyLock<ModelDefaults> = LazyLock::new(|| {
    toml::from_str(include_str!("../models.toml")).expect("valid core/models.toml")
});

/// Output limits and reasoning settings that keep a short completion fast for known models.
pub(crate) fn model_options(provider: Provider, endpoint: &Url, model: &str) -> Value {
    let defaults = &*MODEL_DEFAULTS;
    let defaults = match provider {
        Provider::OpenAi => {
            let official = endpoint.scheme() == "https"
                && endpoint.host_str() == defaults.openai.official_host.as_deref()
                && endpoint.port().is_none();
            if official {
                &defaults.openai
            } else {
                &defaults.openai_compatible
            }
        }
        Provider::Anthropic => &defaults.anthropic,
        Provider::ChatGpt => &defaults.chatgpt,
    };
    let mut options = defaults.base.clone();
    if let Some(rule) = defaults
        .rules
        .iter()
        .find(|rule| rule.matches(endpoint, model))
    {
        merge_json(&mut options, &rule.options);
    }
    options
}

/// The hosts whose own API takes a JSON schema for the answer. Other servers, including local
/// and OpenAI-compatible ones, differ in what they accept, so they are only asked in the prompt.
fn takes_response_schema(provider: Provider, endpoint: &Url) -> bool {
    let host = match provider {
        Provider::OpenAi => {
            // OpenAI's own API, and Google's OpenAI-compatible endpoint.
            let host = &*MODEL_DEFAULTS;
            return endpoint.scheme() == "https"
                && endpoint.port().is_none()
                && (endpoint.host_str() == host.openai.official_host.as_deref()
                    || endpoint.host_str() == Some(GEMINI_HOST));
        }
        // The address of this provider is fixed, whatever the settings say.
        Provider::ChatGpt => return true,
        Provider::Anthropic => "api.anthropic.com",
    };
    endpoint.scheme() == "https" && endpoint.port().is_none() && endpoint.host_str() == Some(host)
}

const GEMINI_HOST: &str = "generativelanguage.googleapis.com";

/// The answer is `{"text": "..."}`: one required string and nothing else.
fn response_schema() -> Value {
    json!({
        "type": "object",
        "properties": { "text": { "type": "string" } },
        "required": ["text"],
        "additionalProperties": false
    })
}

/// The request option that makes the service return exactly [`response_schema`], where the
/// service takes one. Each API names it differently. The prompt asks for the same shape, so a
/// service without this option still answers in it, and a reply that is not JSON is read as text.
pub(crate) fn response_format(provider: Provider, endpoint: &Url) -> Option<Value> {
    if !takes_response_schema(provider, endpoint) {
        return None;
    }
    let schema = response_schema();
    Some(match provider {
        Provider::OpenAi => json!({
            "response_format": {
                "type": "json_schema",
                "json_schema": { "name": "completion", "strict": true, "schema": schema }
            }
        }),
        Provider::ChatGpt => json!({
            "text": {
                "format": { "type": "json_schema", "name": "completion", "strict": true, "schema": schema }
            }
        }),
        Provider::Anthropic => json!({
            "output_config": { "format": { "type": "json_schema", "schema": schema } }
        }),
    })
}

/// Removes the answer's JSON schema from a request body, for a service that refused it. None if
/// the body has none (or is not JSON).
pub(crate) fn without_response_schema(provider: Provider, body: &str) -> Option<String> {
    let mut payload: Value = serde_json::from_str(body).ok()?;
    let object = payload.as_object_mut()?;
    let removed = match provider {
        Provider::OpenAi => object.remove("response_format").is_some(),
        Provider::ChatGpt => {
            let removed = object
                .get_mut("text")
                .and_then(Value::as_object_mut)
                .is_some_and(|text| text.remove("format").is_some());
            if object.get("text").is_some_and(|text| text == &json!({})) {
                object.remove("text");
            }
            removed
        }
        Provider::Anthropic => {
            let removed = object
                .get_mut("output_config")
                .and_then(Value::as_object_mut)
                .is_some_and(|config| config.remove("format").is_some());
            if object
                .get("output_config")
                .is_some_and(|config| config == &json!({}))
            {
                object.remove("output_config");
            }
            removed
        }
    };
    removed
        .then(|| serde_json::to_string(&payload).ok())
        .flatten()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_chatgpt_token_can_only_go_to_openai() {
        let fixed = "https://api.openai.com/v1/responses";
        for base in [
            None,
            Some(""),
            Some("https://evil.example/v1"),
            Some("http://localhost:1/v1"),
        ] {
            assert_eq!(
                api_endpoint(Provider::ChatGpt, base).unwrap(),
                fixed,
                "{base:?}"
            );
        }
        assert_eq!(
            models_endpoint(Provider::ChatGpt, Some("https://example.com/v1")).unwrap(),
            crate::chatgpt::MODELS_ENDPOINT
        );
        assert_eq!(Provider::parse(Some("ChatGPT")), Ok(Provider::ChatGpt));
        assert_eq!(Provider::ChatGpt.name(), "chatgpt");
        assert_eq!(Provider::ChatGpt.route(), "responses");
        assert!(Provider::parse(Some("gemini")).is_err());
        // Settings without a provider use the ChatGPT sign-in; a named one is still read.
        assert_eq!(Provider::parse_or_default(None), Ok(Provider::ChatGpt));
        assert_eq!(
            Provider::parse_or_default(Some("  ")),
            Ok(Provider::ChatGpt)
        );
        assert_eq!(
            Provider::parse_or_default(Some("openai")),
            Ok(Provider::OpenAi)
        );
        assert!(Provider::parse_or_default(Some("gemini")).is_err());
    }

    /// Checks the request defaults for each provider: only output limits, and a thinking
    /// option only for Gemini's larger models on Google's endpoint.
    #[test]
    fn model_defaults_leave_thinking_to_the_service() {
        const OPENAI: &str = "https://api.openai.com/v1/chat/completions";
        const RESPONSES: &str = "https://api.openai.com/v1/responses";
        const ANTHROPIC: &str = "https://api.anthropic.com/v1/messages";
        const GEMINI: &str =
            "https://generativelanguage.googleapis.com/v1beta/openai/chat/completions";
        const OPENROUTER: &str = "https://openrouter.ai/api/v1/chat/completions";
        let compatible = json!({ "max_tokens": 16000 });
        let gemini = json!({ "max_tokens": 16000, "reasoning_effort": "low" });
        let helium = json!({ "max_tokens": 16000, "reasoning_effort": "minimal" });
        let official = json!({ "store": false, "max_completion_tokens": 16000 });
        let responses = json!({ "store": false, "stream": true });
        let anthropic = json!({ "max_tokens": 16000 });
        let cases = [
            (Provider::OpenAi, GEMINI, "gemini-helium", &helium),
            (Provider::OpenAi, GEMINI, "gemini-4-neon", &gemini),
            (Provider::OpenAi, GEMINI, "gemini-4-neon-preview", &gemini),
            (Provider::OpenAi, GEMINI, "gemini-4-carbon", &gemini),
            (Provider::OpenAi, GEMINI, "gemini-4-hydrogen", &gemini),
            (Provider::OpenAi, GEMINI, "gemini-3.8-flash", &compatible),
            (
                Provider::OpenAi,
                GEMINI,
                "gemini-flash-lite-latest",
                &compatible,
            ),
            // Only Google's own endpoint, not the same model through another service.
            (
                Provider::OpenAi,
                OPENROUTER,
                "google/gemini-4-neon",
                &compatible,
            ),
            (
                Provider::OpenAi,
                "http://localhost:8000/v1/chat/completions",
                "gemini-4-neon",
                &compatible,
            ),
            (
                Provider::OpenAi,
                OPENROUTER,
                "openai/gpt-6.2-sol",
                &compatible,
            ),
            (
                Provider::OpenAi,
                "http://localhost:11434/v1/chat/completions",
                "gemma3:12b",
                &compatible,
            ),
            // Only HTTPS to OpenAI's own host on the default port is the official endpoint.
            (
                Provider::OpenAi,
                "http://api.openai.com/v1/chat/completions",
                "gpt-6-luna",
                &compatible,
            ),
            (
                Provider::OpenAi,
                "https://api.openai.com:8443/v1/chat/completions",
                "gpt-6.2-sol",
                &compatible,
            ),
            (
                Provider::OpenAi,
                "https://api.openai.com:443/v1/chat/completions",
                "gpt-6.2-sol",
                &official,
            ),
            (Provider::OpenAi, OPENAI, "gpt-6-luna", &official),
            (Provider::OpenAi, OPENAI, "gpt-6.1-terra", &official),
            (Provider::OpenAi, OPENAI, "gpt-6.2-sol", &official),
            (Provider::OpenAi, OPENAI, "", &official),
            (Provider::ChatGpt, RESPONSES, "gpt-6-luna", &responses),
            (Provider::ChatGpt, RESPONSES, "gpt-6.2-sol", &responses),
            (
                Provider::Anthropic,
                ANTHROPIC,
                "claude-haiku-5-5",
                &anthropic,
            ),
            (
                Provider::Anthropic,
                ANTHROPIC,
                "claude-sonnet-5-5",
                &anthropic,
            ),
            (
                Provider::Anthropic,
                ANTHROPIC,
                "claude-opus-5-5",
                &anthropic,
            ),
            (
                Provider::Anthropic,
                "http://localhost:8000/v1/messages",
                "claude-haiku-5-5",
                &anthropic,
            ),
        ];
        for (provider, endpoint, model, expected) in cases {
            let endpoint = Url::parse(endpoint).unwrap();
            assert_eq!(
                &model_options(provider, &endpoint, model),
                expected,
                "{provider:?} {endpoint} {model}"
            );
        }
    }

    #[test]
    fn only_services_that_take_a_schema_are_sent_one() {
        let format =
            |provider, endpoint: &str| response_format(provider, &Url::parse(endpoint).unwrap());
        let schema = response_schema();
        assert_eq!(
            format(Provider::Anthropic, "https://api.anthropic.com/v1/messages"),
            Some(json!({"output_config": {"format": {"type": "json_schema", "schema": schema}}}))
        );
        assert_eq!(
            format(
                Provider::OpenAi,
                "https://api.openai.com/v1/chat/completions"
            ),
            Some(json!({"response_format": {
                "type": "json_schema",
                "json_schema": {"name": "completion", "strict": true, "schema": schema}
            }}))
        );
        assert!(format(
            Provider::OpenAi,
            "https://generativelanguage.googleapis.com/v1beta/openai/chat/completions"
        )
        .is_some());
        assert_eq!(
            format(Provider::ChatGpt, "https://api.openai.com/v1/responses"),
            Some(json!({"text": {"format": {
                "type": "json_schema", "name": "completion", "strict": true, "schema": schema
            }}}))
        );
        // Everything else, including a look-alike host and a proxy, only has the prompt.
        for (provider, endpoint) in [
            (
                Provider::OpenAi,
                "http://localhost:8000/v1/chat/completions",
            ),
            (
                Provider::OpenAi,
                "https://openrouter.ai/api/v1/chat/completions",
            ),
            (
                Provider::OpenAi,
                "https://api.openai.com.example.com/v1/chat/completions",
            ),
            (
                Provider::OpenAi,
                "https://api.openai.com:8443/v1/chat/completions",
            ),
            (
                Provider::OpenAi,
                "http://api.openai.com/v1/chat/completions",
            ),
            (
                Provider::OpenAi,
                "https://api.anthropic.com/v1/chat/completions",
            ),
            (Provider::Anthropic, "https://proxy.example.com/v1/messages"),
            (Provider::Anthropic, "http://localhost:8000/v1/messages"),
        ] {
            assert_eq!(format(provider, endpoint), None, "{endpoint}");
        }
    }

    #[test]
    fn the_response_schema_can_be_taken_out_of_a_request() {
        for (provider, endpoint, extra) in [
            (
                Provider::Anthropic,
                "https://api.anthropic.com/v1/messages",
                json!({"max_tokens": 16000}),
            ),
            (
                Provider::OpenAi,
                "https://api.openai.com/v1/chat/completions",
                json!({"store": false}),
            ),
            (
                Provider::ChatGpt,
                "https://api.openai.com/v1/responses",
                json!({"store": false, "stream": true}),
            ),
        ] {
            let plain = json!({"model": "m", "input": "x"});
            let mut with = plain.clone();
            merge_json(&mut with, &extra);
            let without = with.clone();
            merge_json(
                &mut with,
                &response_format(provider, &Url::parse(endpoint).unwrap()).unwrap(),
            );
            let stripped = without_response_schema(provider, &with.to_string()).unwrap();
            assert_eq!(serde_json::from_str::<Value>(&stripped).unwrap(), without);
            // Nothing is left to take out the second time.
            assert_eq!(without_response_schema(provider, &stripped), None);
            let _ = plain;
        }
        assert_eq!(without_response_schema(Provider::OpenAi, "not json"), None);
    }

    #[test]
    fn a_rule_matches_its_host_and_models() {
        let rule: ModelRule = toml::from_str(
            r#"
            https_host = "api.example.com"
            prefix = ["luna"]
            family = ["sol"]
            options = { effort = "low" }
            "#,
        )
        .unwrap();
        let official = Url::parse("https://api.example.com/v1").unwrap();
        for model in ["luna", "lunar", "sol", "sol-2026"] {
            assert!(rule.matches(&official, model), "{model}");
        }
        assert!(!rule.matches(&official, "solar"));
        for other in [
            "http://api.example.com/v1",
            "https://api.example.com:8443/v1",
            "https://example.com/v1",
        ] {
            assert!(!rule.matches(&Url::parse(other).unwrap(), "sol"), "{other}");
        }
    }
}
