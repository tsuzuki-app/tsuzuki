//! Well-known AI services, so that a user picks one instead of typing an address and a model.
//!
//! This is a fixed list in the program. Model names change quickly, so it will go stale; the
//! settings still take any model name, and `models.toml` decides the request options. The first
//! model of each service is its default recommendation.

use crate::provider::Provider;

/// The paid tier's recommendation comes first: on the free tier it fails the connection test, so
/// the user notices, while the free tier's model on a paid key would quietly give weaker results.
pub(crate) const GEMINI_DEFAULT_MODEL: &str = "gemini-helium";
pub(crate) const OPENROUTER_BASE_URL: &str = "https://openrouter.ai/api/v1";
/// Like Gemini, the paid tier's recommendation comes first and the free router follows it.
pub(crate) const OPENROUTER_DEFAULT_MODEL: &str = "openai/gpt-6.2-sol";
pub(crate) const OPENROUTER_FREE_MODEL: &str = "openrouter/free";

/// An AI service: the API family it speaks, where it is, and models to suggest.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ServicePreset {
    /// A short name for the program, such as `openai`. It never changes.
    pub id: &'static str,
    /// The name shown to the user. The same in every language.
    pub name: &'static str,
    pub provider: Provider,
    pub base_url: &'static str,
    /// Models to suggest. The first one is used when the service is chosen.
    pub models: &'static [&'static str],
    /// Whether the service lists its models at `GET <base URL>/models`. When it does not, the
    /// list is not asked for.
    pub lists_models: bool,
}

const PRESETS: &[ServicePreset] = &[
    // The default: OpenAI with the user's ChatGPT plan instead of an API key (Sign in with
    // ChatGPT). The address is fixed, and these models are fallback choices.
    ServicePreset {
        id: "chatgpt",
        name: "ChatGPT",
        provider: Provider::ChatGpt,
        base_url: "https://api.openai.com/v1",
        lists_models: true,
        models: &[
            "gpt-6.2-sol",
            "gpt-6.2-astra",
            "gpt-6.1-terra",
            "gpt-6.1-sol",
            "gpt-6-astra",
            "gpt-6-sol",
            "gpt-6-luna",
            "gpt-5.6-sol",
            "gpt-5.6-terra",
            "gpt-5.6-luna",
        ],
    },
    // Gemini's OpenAI-compatible endpoint.
    ServicePreset {
        id: "gemini",
        name: "Google Gemini",
        provider: Provider::OpenAi,
        base_url: "https://generativelanguage.googleapis.com/v1beta/openai",
        lists_models: true,
        models: &[
            GEMINI_DEFAULT_MODEL,
            "gemini-flash-lite-latest",
            "gemini-4-neon",
            "gemini-4-hydrogen",
            "gemini-4-carbon",
        ],
    },
    ServicePreset {
        id: "anthropic",
        name: "Claude",
        provider: Provider::Anthropic,
        base_url: "https://api.anthropic.com/v1",
        lists_models: true,
        models: &["claude-sonnet-5-5"],
    },
    ServicePreset {
        id: "openai",
        name: "OpenAI",
        provider: Provider::OpenAi,
        base_url: "https://api.openai.com/v1",
        lists_models: true,
        models: &[
            "gpt-6.2-sol",
            "gpt-6.2-astra",
            "gpt-6.1-terra",
            "gpt-6-luna",
        ],
    },
    ServicePreset {
        id: "openrouter",
        name: "OpenRouter",
        provider: Provider::OpenAi,
        base_url: OPENROUTER_BASE_URL,
        lists_models: true,
        models: &[OPENROUTER_DEFAULT_MODEL, OPENROUTER_FREE_MODEL],
    },
    // A model on this computer: no API key, and the address is only reachable from here.
    ServicePreset {
        id: "ollama",
        name: "Local LLM (Ollama)",
        provider: Provider::OpenAi,
        base_url: "http://localhost:11434/v1",
        lists_models: true,
        models: &["gemma3:12b", "gemma3:4b", "llama3.1:8b", "qwen2.5:7b"],
    },
];

/// The known services, in the order to show them.
pub fn service_presets() -> &'static [ServicePreset] {
    PRESETS
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::http::check_transport;
    use crate::provider::api_endpoint;
    use std::collections::HashSet;
    use url::Url;

    /// Selected Gemini models lower their thinking; other models keep the service default.
    #[test]
    fn only_selected_gemini_models_lower_thinking() {
        for preset in service_presets() {
            let endpoint = api_endpoint(preset.provider, Some(preset.base_url)).unwrap();
            let endpoint = Url::parse(&endpoint).unwrap();
            for model in preset.models {
                let options = crate::provider::model_options(preset.provider, &endpoint, model);
                if preset.id == "gemini" && *model == "gemini-helium" {
                    assert_eq!(options["reasoning_effort"], "minimal", "{model}");
                    continue;
                }
                if preset.id == "gemini"
                    && ["gemini-4-neon", "gemini-4-hydrogen", "gemini-4-carbon"].contains(model)
                {
                    assert_eq!(options["reasoning_effort"], "low", "{model}");
                    continue;
                }
                for field in ["reasoning", "reasoning_effort", "thinking", "output_config"] {
                    assert!(
                        options.get(field).is_none(),
                        "{}: {model}: {options}",
                        preset.id
                    );
                }
            }
        }
    }

    #[test]
    fn every_preset_is_a_valid_place_to_send_requests() {
        let mut ids = HashSet::new();
        for preset in service_presets() {
            assert!(ids.insert(preset.id), "{} is listed twice", preset.id);
            assert!(!preset.name.is_empty() && !preset.models.is_empty());
            let endpoint = api_endpoint(preset.provider, Some(preset.base_url))
                .unwrap_or_else(|error| panic!("{}: {error}", preset.id));
            // Remote services need HTTPS and a key; plain HTTP is only for this computer.
            let url = Url::parse(&endpoint).unwrap();
            let key = (url.scheme() == "https").then_some("key");
            check_transport(&url, key).unwrap_or_else(|error| panic!("{}: {error:?}", preset.id));
            let mut models = HashSet::new();
            for model in preset.models {
                assert!(
                    !model.is_empty() && model.trim() == *model && models.insert(model),
                    "{}: {model:?}",
                    preset.id
                );
            }
        }
    }

    #[test]
    fn the_default_service_is_listed_first() {
        let first = &service_presets()[0];
        assert_eq!(first.provider, Provider::DEFAULT);
        assert_eq!(first.id, "chatgpt");
    }

    #[test]
    fn gemini_uses_openai_compatible_chat_and_the_native_model_list() {
        let google = service_presets()
            .iter()
            .find(|preset| preset.id == "gemini")
            .unwrap();
        assert_eq!(
            google.models,
            [
                "gemini-helium",
                "gemini-flash-lite-latest",
                "gemini-4-neon",
                "gemini-4-hydrogen",
                "gemini-4-carbon",
            ]
        );
        assert_eq!(
            api_endpoint(google.provider, Some(google.base_url)).unwrap(),
            "https://generativelanguage.googleapis.com/v1beta/openai/chat/completions"
        );
        assert_eq!(
            crate::models_endpoint(google.provider, Some(google.base_url)).unwrap(),
            "https://generativelanguage.googleapis.com/v1beta/models"
        );
    }

    #[test]
    fn the_listed_services_are_the_expected_ones() {
        let ids: Vec<_> = service_presets().iter().map(|preset| preset.id).collect();
        assert_eq!(
            ids,
            [
                "chatgpt",
                "gemini",
                "anthropic",
                "openai",
                "openrouter",
                "ollama"
            ]
        );
    }

    #[test]
    fn openrouter_uses_its_own_endpoints_and_recommends_the_paid_model_then_the_free_router() {
        let preset = service_presets()
            .iter()
            .find(|preset| preset.id == "openrouter")
            .unwrap();
        assert_eq!(preset.models, ["openai/gpt-6.2-sol", "openrouter/free"]);
        assert_eq!(
            api_endpoint(preset.provider, Some(preset.base_url)).unwrap(),
            "https://openrouter.ai/api/v1/chat/completions"
        );
        assert_eq!(
            crate::models_endpoint(preset.provider, Some(preset.base_url)).unwrap(),
            "https://openrouter.ai/api/v1/models"
        );
        assert!(preset.lists_models);
    }

    #[test]
    fn claude_uses_anthropics_messages_endpoint() {
        let claude = service_presets()
            .iter()
            .find(|preset| preset.id == "anthropic")
            .unwrap();
        assert_eq!(claude.provider, Provider::Anthropic);
        assert_eq!(
            api_endpoint(claude.provider, Some(claude.base_url)).unwrap(),
            "https://api.anthropic.com/v1/messages"
        );
        assert_eq!(
            crate::models_endpoint(claude.provider, Some(claude.base_url)).unwrap(),
            "https://api.anthropic.com/v1/models?limit=1000"
        );
        assert!(claude.lists_models);
    }

    #[test]
    fn the_openai_preset_matches_the_provider_defaults() {
        let provider = Provider::OpenAi;
        let preset = service_presets()
            .iter()
            .find(|preset| preset.id == provider.name())
            .expect("the OpenAI preset");
        assert_eq!(preset.provider, provider);
        assert_eq!(preset.base_url, provider.default_base_url());
        assert_eq!(preset.models[0], provider.default_model());
    }
}
