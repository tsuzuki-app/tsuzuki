//! Per-user settings in `config.toml`. A non-empty environment variable overrides the file (kept
//! for development), and the file overrides the defaults.

use crate::provider::Provider;
use serde::{Deserialize, Serialize};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

/// Where Tsuzuki keeps its per-user files.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AppPaths {
    /// Holds `config.toml`: `%APPDATA%\Tsuzuki` on Windows and
    /// `~/Library/Application Support/Tsuzuki` on macOS.
    pub config_dir: PathBuf,
    /// Holds local data such as saved requests: `%LOCALAPPDATA%\Tsuzuki` on Windows.
    pub data_dir: PathBuf,
}

impl AppPaths {
    /// The standard folders for the current user, or None when the OS does not report them.
    pub fn for_current_user() -> Option<Self> {
        Some(Self {
            config_dir: dirs::config_dir()?.join("Tsuzuki"),
            data_dir: dirs::data_local_dir()?.join("Tsuzuki"),
        })
    }

    pub fn config_file(&self) -> PathBuf {
        self.config_dir.join("config.toml")
    }

    /// The user's notes on style and terms, sent as fixed context.
    pub fn memory_file(&self) -> PathBuf {
        self.config_dir.join("MEMORY.md")
    }

    /// Where the debug logs of AI requests are saved when saving is on: one folder per request.
    pub fn logs_dir(&self) -> PathBuf {
        self.data_dir.join("logs")
    }
}

/// The contents of `config.toml`. Missing entries fall back to the defaults.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConfigFile {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    /// Replaces the built-in system prompt when set.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub system_prompt: Option<String>,
    #[serde(default, skip_serializing_if = "Endpoint::is_empty")]
    pub openai: Endpoint,
    #[serde(default, skip_serializing_if = "Endpoint::is_empty")]
    pub anthropic: Endpoint,
    /// Sign in with ChatGPT. Only `model` is used: the address is fixed.
    #[serde(default, skip_serializing_if = "Endpoint::is_empty")]
    pub chatgpt: Endpoint,
    #[serde(default, skip_serializing_if = "Options::is_empty")]
    pub options: Options,
    /// Set when the user has finished the first-run guide.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub welcomed: Option<bool>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Endpoint {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub base_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
}

impl Endpoint {
    fn is_empty(&self) -> bool {
        self.base_url.is_none() && self.model.is_none()
    }
}

/// The switches in the tray menu.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Options {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub paused: Option<bool>,
    /// The user agreed that Tsuzuki makes background predictions with their ChatGPT plan.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub chatgpt_consent: Option<bool>,
}

impl Options {
    fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

impl ConfigFile {
    /// Parses the configuration, ignoring retired options.
    pub fn parse(contents: &str) -> Result<Self, String> {
        toml::from_str(contents).or_else(|error| {
            let mut table: toml::Table = toml::from_str(contents).map_err(|_| error.to_string())?;
            table.remove("idle_ms");
            if let Some(options) = table.get_mut("options").and_then(toml::Value::as_table_mut) {
                // Keep accepting files written before these options were retired.
                for key in [
                    "share_consent",
                    "save_requests",
                    "send_window_image",
                    "predict_at_start",
                    "log_retention_days",
                ] {
                    options.remove(key);
                }
            }
            table
                .try_into()
                .map_err(|error: toml::de::Error| error.to_string())
        })
    }

    /// Reads `config.toml`. A missing file is an empty configuration.
    pub fn load(path: &Path) -> Result<Self, String> {
        match fs::read_to_string(path) {
            Ok(contents) => Self::parse(&contents).map_err(|error| {
                format!("{} is not a valid configuration: {error}", path.display())
            }),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(error) => Err(format!("could not read {}: {error}", path.display())),
        }
    }

    /// Writes `config.toml` through a temporary file in the same folder, then replaces it.
    pub fn save(&self, path: &Path) -> Result<(), String> {
        let text = toml::to_string(self).map_err(|error| error.to_string())?;
        let parent = path
            .parent()
            .ok_or("settings path has no parent directory")?;
        fs::create_dir_all(parent).map_err(|error| error.to_string())?;
        let mut temporary =
            tempfile::NamedTempFile::new_in(parent).map_err(|error| error.to_string())?;
        temporary
            .write_all(text.as_bytes())
            .map_err(|error| error.to_string())?;
        temporary
            .persist(path)
            .map_err(|error| error.error.to_string())?;
        Ok(())
    }
}

/// The effective settings after environment variables, `config.toml`, and defaults.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Settings {
    pub provider: Provider,
    /// None uses the provider's default base URL.
    pub base_url: Option<String>,
    pub model: String,
    pub paused: bool,
    /// The user's system prompt, or None for the built-in one.
    pub system_prompt: Option<String>,
    /// The first-run guide was finished.
    pub welcomed: bool,
    /// The user agreed to background predictions with their ChatGPT plan.
    pub chatgpt_consent: bool,
}

/// Looks up a non-empty, trimmed environment variable.
pub fn process_env(name: &str) -> Option<String> {
    std::env::var(name)
        .ok()
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
}

impl Settings {
    /// Resolves the settings from the file and the defaults. Environment variables are not read:
    /// ones meant for other tools, such as `ANTHROPIC_BASE_URL`, must not change the connection.
    pub fn resolve(config: &ConfigFile) -> Result<Self, String> {
        let pick = |value: &Option<String>| value.clone().filter(|value| !value.trim().is_empty());
        let provider = Provider::parse_or_default(pick(&config.provider).as_deref())?;
        let endpoint = match provider {
            Provider::OpenAi => &config.openai,
            Provider::Anthropic => &config.anthropic,
            Provider::ChatGpt => &config.chatgpt,
        };
        // The ChatGPT token goes only to OpenAI's own address, so a base URL is not read for it.
        let base_url = match provider {
            Provider::ChatGpt => None,
            _ => pick(&endpoint.base_url),
        };
        // Reject a malformed base URL now rather than on the first prediction.
        crate::provider::api_endpoint(provider, base_url.as_deref())?;
        let default_model = match (
            provider,
            base_url.as_deref().map(|url| url.trim_end_matches('/')),
        ) {
            (Provider::OpenAi, Some(crate::presets::OPENROUTER_BASE_URL)) => {
                crate::presets::OPENROUTER_DEFAULT_MODEL
            }
            _ => provider.default_model(),
        };
        let model = pick(&endpoint.model).unwrap_or_else(|| default_model.to_owned());
        let options = &config.options;
        Ok(Self {
            provider,
            base_url,
            model,
            paused: options.paused.unwrap_or(false),
            system_prompt: config
                .system_prompt
                .clone()
                .filter(|prompt| !prompt.trim().is_empty()),
            welcomed: config.welcomed.unwrap_or(false),
            chatgpt_consent: options.chatgpt_consent.unwrap_or(false),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_apply_without_a_file() {
        let directory = tempfile::tempdir().unwrap();
        let config = ConfigFile::load(&directory.path().join("config.toml")).unwrap();
        let settings = Settings::resolve(&config).unwrap();
        assert_eq!(
            settings,
            Settings {
                provider: Provider::ChatGpt,
                base_url: None,
                model: "gpt-6.2-sol".into(),
                paused: false,
                system_prompt: None,
                welcomed: false,
                chatgpt_consent: false,
            }
        );
    }

    #[test]
    fn the_file_overrides_defaults() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("Tsuzuki").join("config.toml");
        let config = ConfigFile {
            provider: Some("anthropic".into()),
            anthropic: Endpoint {
                base_url: Some("http://localhost:9000/v1".into()),
                model: Some("claude-haiku-5-5".into()),
            },
            options: Options {
                ..Options::default()
            },
            ..ConfigFile::default()
        };
        config.save(&path).unwrap();
        let loaded = ConfigFile::load(&path).unwrap();
        assert_eq!(loaded, config);

        let settings = Settings::resolve(&loaded).unwrap();
        assert_eq!(settings.provider, Provider::Anthropic);
        assert_eq!(
            settings.base_url.as_deref(),
            Some("http://localhost:9000/v1")
        );
        assert_eq!(settings.model, "claude-haiku-5-5");
    }

    #[test]
    fn retired_completion_settings_are_ignored_and_not_saved() {
        let config = ConfigFile::parse(
            "idle_ms = '5000'\n[options]\npredict_at_start = false\npaused = true",
        )
        .unwrap();
        assert_eq!(config.options.paused, Some(true));
        let saved = toml::to_string(&config).unwrap();
        assert!(!saved.contains("idle_ms"));
        assert!(!saved.contains("predict_at_start"));
    }

    #[test]
    fn the_retired_consent_key_is_ignored_and_not_saved() {
        let config = ConfigFile::parse("[options]\nshare_consent = true\npaused = true").unwrap();
        assert_eq!(config.options.paused, Some(true));
        assert!(!toml::to_string(&config).unwrap().contains("share_consent"));
        assert!(ConfigFile::parse("[options]\nshare_consent = true\nunknown = true").is_err());
    }

    #[test]
    fn the_chatgpt_settings_have_no_base_url_and_need_a_consent() {
        let config = ConfigFile {
            provider: Some("chatgpt".into()),
            chatgpt: Endpoint {
                base_url: Some("https://evil.example/v1".into()),
                model: Some("gpt-6-luna".into()),
            },
            ..ConfigFile::default()
        };
        let settings = Settings::resolve(&config).unwrap();
        assert_eq!(settings.provider, Provider::ChatGpt);
        assert_eq!(settings.model, "gpt-6-luna");
        // The file cannot point the token somewhere else.
        assert_eq!(settings.base_url, None);
        assert!(!settings.chatgpt_consent);
        let agreed = ConfigFile {
            options: Options {
                chatgpt_consent: Some(true),
                ..Options::default()
            },
            ..config
        };
        assert!(Settings::resolve(&agreed).unwrap().chatgpt_consent);
        // The default model of the provider applies when none is chosen.
        let plain = ConfigFile {
            provider: Some("chatgpt".into()),
            ..ConfigFile::default()
        };
        assert_eq!(Settings::resolve(&plain).unwrap().model, "gpt-6.2-sol");
    }

    #[test]
    fn invalid_values_follow_the_existing_rules() {
        let with = |config: ConfigFile| Settings::resolve(&config);
        assert!(with(ConfigFile {
            provider: Some("gemini".into()),
            ..ConfigFile::default()
        })
        .is_err());
        assert!(with(ConfigFile {
            provider: Some("openai".into()),
            openai: Endpoint {
                base_url: Some("https://user:pass@example.com/v1".into()),
                model: None,
            },
            ..ConfigFile::default()
        })
        .is_err());

        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("config.toml");
        fs::write(&path, "unknown = 1\n").unwrap();
        assert!(ConfigFile::load(&path).is_err());
    }

    #[test]
    fn log_and_prompt_settings_round_trip_and_old_files_still_load() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("config.toml");
        // A file that enabled request logging in an older version.
        fs::write(
            &path,
            "[options]
save_requests = true
",
        )
        .unwrap();
        let settings = Settings::resolve(&ConfigFile::load(&path).unwrap()).unwrap();
        assert!(ConfigFile::load(&path).unwrap().options.is_empty());
        assert_eq!(settings.system_prompt, None);

        let config = ConfigFile {
            system_prompt: Some(
                "Line one
Line \"two\""
                    .into(),
            ),
            ..ConfigFile::default()
        };
        config.save(&path).unwrap();
        let loaded = ConfigFile::load(&path).unwrap();
        assert_eq!(loaded, config);
        let settings = Settings::resolve(&loaded).unwrap();
        assert_eq!(
            settings.system_prompt.as_deref(),
            Some(
                "Line one
Line \"two\""
            )
        );
        let blank = ConfigFile {
            system_prompt: Some(
                "  
"
                .into(),
            ),
            ..ConfigFile::default()
        };
        assert_eq!(Settings::resolve(&blank).unwrap().system_prompt, None);
    }

    #[test]
    fn user_folders_end_in_tsuzuki() {
        if let Some(paths) = AppPaths::for_current_user() {
            assert!(paths.config_dir.ends_with("Tsuzuki"));
            assert!(paths.config_file().ends_with("Tsuzuki/config.toml"));
            assert!(paths.logs_dir().ends_with("Tsuzuki/logs"));
        }
    }
}
