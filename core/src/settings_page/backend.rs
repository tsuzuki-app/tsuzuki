//! What the settings page does on the shell's side: reads and saves the settings through the
//! engine, keeps the API key in the secret store, and reads and writes `MEMORY.md`. The window,
//! the secret store, and the start at sign-in belong to the platform ([`Shell`]).
//!
//! The page never receives a saved key: `api_key_status` only says whether one exists.

use super::ipc::{Backend, Done};
use super::memory_text;
use crate::{
    api_endpoint, check_transport, default_system_prompt, is_unencrypted_network,
    login_service_ids, memory_limit_utf16, service_presets, AppPaths, ConfigFile, Endpoint, Engine,
    Language, LoginHandle, Provider, ServicePreset, SettingsPatch,
};
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};
use url::Url;

/// What the page's backend needs from the operating system and the window.
pub trait Shell: Send + Sync {
    fn secret_exists(&self, endpoint: &str) -> bool;
    fn secret_set(&self, endpoint: &str, key: &str) -> Result<(), String>;
    fn secret_delete(&self, endpoint: &str) -> Result<(), String>;
    /// Whether the program starts when the user signs in.
    fn autostart_enabled(&self) -> bool;
    fn set_autostart(&self, enabled: bool) -> Result<(), String>;
    fn open_url(&self, url: &str) -> Result<(), String>;
    /// Closes the window the page is in, after the answer to the message that asked.
    fn close_window(&self) -> Result<(), String>;
    /// A setting that the shell shows (completion paused or resumed) was saved.
    fn settings_changed(&self) {}
    /// The ChatGPT sign-in was checked with a request.
    fn chatgpt_verified(&self) {}
    /// The connection check with the settings from the first-run guide succeeded: the status
    /// forgets problems found with the earlier settings.
    fn connection_verified(&self) {}
    /// Whether the status still has to check the ChatGPT sign-in after a login.
    fn needs_chatgpt_verification(&self) -> bool {
        false
    }
    /// The version of the program shown on the About screen. A shell overrides this with
    /// its own package version, which is the one that is released.
    fn app_version(&self) -> &str {
        env!("CARGO_PKG_VERSION")
    }
    /// What only this platform has, for the page's state (`"platform"`); null for none.
    fn platform_state(&self) -> Value {
        Value::Null
    }
    /// A command only this platform has (`platform_action` from the page).
    fn platform_action(&self, _name: &str, _args: &Value) -> Result<Value, String> {
        Err("This action is not supported here.".to_owned())
    }
}

pub struct PageBackend {
    pub engine: Arc<Engine>,
    pub paths: AppPaths,
    pub shell: Arc<dyn Shell>,
    pub language: Language,
    /// The browser login that is waiting for the user, if any.
    pub login: Mutex<Option<LoginHandle>>,
}

impl Drop for PageBackend {
    /// A login that is still waiting has no page to report to once the window is gone.
    fn drop(&mut self) {
        self.cancel_browser_login();
    }
}

impl PageBackend {
    /// The request address a key belongs to, or why the provider and base URL are not valid.
    fn set_chatgpt_consent(&self, consent: bool) -> Result<(), String> {
        self.engine
            .update_settings(SettingsPatch {
                chatgpt_consent: Some(consent),
                ..SettingsPatch::default()
            })
            .map_err(|error| error.to_string())
    }

    fn report_verified_chatgpt(
        shell: &dyn Shell,
        engine: &Engine,
        result: &Result<Provider, String>,
    ) {
        if matches!(result, Ok(Provider::ChatGpt)) && engine.chatgpt_connected() {
            shell.chatgpt_verified();
        }
    }

    fn endpoint(provider: Provider, base_url: &str) -> Result<String, String> {
        let base_url = base_url.trim();
        api_endpoint(provider, (!base_url.is_empty()).then_some(base_url))
    }
}

fn endpoint_json(endpoint: &Endpoint) -> Value {
    json!({
        "base_url": endpoint.base_url.clone().unwrap_or_default(),
        "model": endpoint.model.clone().unwrap_or_default(),
    })
}

fn preset_json(preset: &ServicePreset) -> Value {
    json!({
        "id": preset.id,
        "name": preset.name,
        "provider": preset.provider.name(),
        "base_url": preset.base_url,
        "models": preset.models,
        "lists_models": preset.lists_models,
        "browser_login": login_service_ids().contains(&preset.id),
        // A plan instead of an API key: no key to type, and a consent to give.
        "sign_in": preset.provider == Provider::ChatGpt,
    })
}

fn defaults_json(provider: Provider) -> Value {
    json!({
        "base_url": provider.default_base_url(),
        "model": provider.default_model(),
    })
}

impl Backend for PageBackend {
    fn state(&self) -> Result<Value, String> {
        let settings = self.engine.settings();
        // The endpoint of each provider comes from the file.
        let config = ConfigFile::load(&self.paths.config_file()).unwrap_or_default();
        Ok(json!({
            "version": self.shell.app_version(),
            "language": self.language.key(),
            "provider": settings.provider.name(),
            "endpoints": {
                "openai": endpoint_json(&config.openai),
                "anthropic": endpoint_json(&config.anthropic),
                "chatgpt": endpoint_json(&config.chatgpt),
            },
            "defaults": {
                "openai": defaults_json(Provider::OpenAi),
                "anthropic": defaults_json(Provider::Anthropic),
                "chatgpt": defaults_json(Provider::ChatGpt),
            },
            "presets": service_presets().iter().map(preset_json).collect::<Vec<_>>(),
            "system_prompt": settings
                .system_prompt
                .clone()
                .unwrap_or_else(default_system_prompt),
            "default_system_prompt": default_system_prompt(),
            "custom_system_prompt": settings.system_prompt.is_some(),
            // The registry is the truth, as for the tray menu.
            "autostart": self.shell.autostart_enabled(),
            "platform": self.shell.platform_state(),
            "welcomed": settings.welcomed,
            "paused": settings.paused,
        }))
    }

    fn save(&self, patch: SettingsPatch) -> Result<(), String> {
        let pause_changed = patch.paused.is_some();
        self.engine
            .update_settings(patch)
            .map_err(|error| error.to_string())?;
        if pause_changed {
            self.shell.settings_changed();
        }
        Ok(())
    }

    fn set_autostart(&self, enabled: bool) -> Result<(), String> {
        self.shell.set_autostart(enabled)
    }

    fn api_key_status(&self, provider: Provider, base_url: &str) -> Result<Value, String> {
        let endpoint = Self::endpoint(provider, base_url)?;
        if provider == Provider::ChatGpt {
            // No key: the sign-in counts, and it is used only after the user has agreed.
            let signed_in =
                self.engine.chatgpt_connected() && self.engine.settings().chatgpt_consent;
            return Ok(json!({
                "state": if signed_in { "saved" } else { "missing" },
                "endpoint": endpoint,
                "unencrypted": false,
                "sign_in": true,
            }));
        }
        let url = Url::parse(&endpoint).map_err(|_| "The address is not valid.".to_owned())?;
        let state = if url.scheme() == "https" {
            if self.shell.secret_exists(&endpoint) {
                "saved"
            } else {
                "missing"
            }
        } else {
            // Plain http is only for this computer or a private network, and then no key is used.
            check_transport(&url, None).map_err(|error| error.to_string())?;
            "not_needed"
        };
        Ok(json!({
            "state": state,
            "endpoint": endpoint,
            // Plain http to another computer: the text is not encrypted on the way.
            "unencrypted": is_unencrypted_network(&url),
        }))
    }

    fn set_api_key(&self, provider: Provider, base_url: &str, key: &str) -> Result<(), String> {
        if provider == Provider::ChatGpt {
            return Err("ChatGPT signs in with the browser and has no API key.".to_owned());
        }
        let endpoint = Self::endpoint(provider, base_url)?;
        if !endpoint.starts_with("https://") {
            return Err(
                "API keys can only be saved or sent over HTTPS. Local http addresses need no key."
                    .to_owned(),
            );
        }
        let key = key.trim();
        if key.is_empty() {
            return Err("Enter a non-empty API key.".to_owned());
        }
        self.shell.secret_set(&endpoint, key)
    }

    fn delete_api_key(&self, provider: Provider, base_url: &str) -> Result<(), String> {
        if provider == Provider::ChatGpt {
            return Err("ChatGPT signs in with the browser and has no API key.".to_owned());
        }
        self.shell
            .secret_delete(&Self::endpoint(provider, base_url)?)
    }

    fn read_memory(&self) -> Result<Value, String> {
        let text = match std::fs::read_to_string(self.paths.memory_file()) {
            Ok(text) => memory_text::for_display(&text).to_owned(),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(error) => return Err(format!("Could not read MEMORY.md: {error}")),
        };
        let limit = memory_limit_utf16(&text);
        // The page judges the language of what is typed, so it needs the limit of each kind.
        let limits = json!({
            "en": Language::English.memory_limit_utf16(),
            "ja": Language::Japanese.memory_limit_utf16(),
            "zh": Language::SimplifiedChinese.memory_limit_utf16(),
            "ko": Language::Korean.memory_limit_utf16(),
        });
        Ok(json!({ "text": text, "limit": limit, "limits": limits }))
    }

    fn save_memory(&self, text: &str) -> Result<Value, String> {
        let prepared = memory_text::prepare(text)?;
        let path = self.paths.memory_file();
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
        }
        std::fs::write(&path, &prepared.text)
            .map_err(|error| format!("Could not write MEMORY.md: {error}"))?;
        // The engine reads MEMORY.md again whenever the settings change.
        self.engine
            .update_settings(SettingsPatch::default())
            .map_err(|error| error.to_string())?;
        Ok(json!({
            "text": prepared.text,
            "over_limit": prepared.over_limit,
            "limit": prepared.limit,
        }))
    }

    fn list_models(&self, provider: Provider, base_url: &str, done: Done) {
        let base_url = base_url.trim();
        self.engine.list_models(
            provider,
            (!base_url.is_empty()).then_some(base_url),
            move |outcome| {
                done(outcome.map(|models| {
                    if provider == Provider::ChatGpt {
                        json!({ "models": models })
                    } else {
                        let ids: Vec<_> = models.into_iter().map(|model| model.id).collect();
                        json!({ "models": ids })
                    }
                }))
            },
        );
    }

    fn verify_connection(&self, patch: SettingsPatch, key: Option<String>, done: Done) {
        let shell = self.shell.clone();
        self.engine.verify_connection(patch, key, move |result| {
            if result.is_ok() {
                shell.connection_verified();
            }
            done(result.map(|_| Value::Null));
        });
    }

    fn browser_login(&self, service: &str, done: Done) {
        // Only one login waits at a time; starting again replaces the old one.
        self.cancel_browser_login();
        // `done` is needed twice: by the engine, and to report a login that could not start.
        let done = Arc::new(Mutex::new(Some(done)));
        let reply = done.clone();
        // Signing in with ChatGPT is the user's agreement to background predictions through
        // their plan, which the page's button says. It is recorded now, and taken back when the
        // sign-in does not happen.
        let chatgpt = service == "chatgpt";
        if chatgpt {
            if let Err(error) = self.set_chatgpt_consent(true) {
                if let Some(done) = done.lock().ok().and_then(|mut done| done.take()) {
                    done(Err(error));
                }
                return;
            }
        }
        let engine = self.engine.clone();
        let shell = self.shell.clone();
        let opener = self.shell.clone();
        let started = self.engine.browser_login(
            service,
            move |url| opener.open_url(url),
            move |outcome| {
                if chatgpt && outcome.is_ok() && shell.needs_chatgpt_verification() {
                    let checked_engine = engine.clone();
                    let checked_shell = shell.clone();
                    engine.verify_connection(
                        SettingsPatch {
                            provider: Some(Provider::ChatGpt),
                            ..SettingsPatch::default()
                        },
                        None,
                        move |result| {
                            Self::report_verified_chatgpt(
                                checked_shell.as_ref(),
                                &checked_engine,
                                &result,
                            )
                        },
                    );
                }
                if chatgpt && outcome.is_err() && !engine.chatgpt_connected() {
                    let _ = engine.update_settings(SettingsPatch {
                        chatgpt_consent: Some(false),
                        ..SettingsPatch::default()
                    });
                }
                if let Some(done) = reply.lock().ok().and_then(|mut done| done.take()) {
                    done(outcome.map(|()| Value::Null));
                }
            },
        );
        match started {
            Ok(handle) => {
                *self
                    .login
                    .lock()
                    .unwrap_or_else(|poison| poison.into_inner()) = Some(handle);
            }
            Err(error) => {
                if chatgpt && !self.engine.chatgpt_connected() {
                    let _ = self.set_chatgpt_consent(false);
                }
                if let Some(done) = done.lock().ok().and_then(|mut done| done.take()) {
                    done(Err(error));
                }
            }
        }
    }

    fn chatgpt_disconnect(&self, done: Done) {
        self.cancel_browser_login();
        self.engine.chatgpt_disconnect(move |outcome| {
            done(outcome.map(|revoked| json!({ "revoked": revoked })));
        });
    }

    fn cancel_browser_login(&self) {
        let handle = self
            .login
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .take();
        if let Some(handle) = handle {
            handle.cancel();
        }
    }

    fn close_window(&self) -> Result<(), String> {
        self.shell.close_window()
    }

    fn platform_action(&self, name: &str, args: &Value) -> Result<Value, String> {
        self.shell.platform_action(name, args)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        Anchor, HostError, InputSnapshot, InsertResult, Insertion, Notice, PlatformHost,
        TextDirection,
    };
    use std::collections::HashMap;

    /// A host that never sees anything, so that a real engine can be created.
    struct NoHost;

    impl PlatformHost for NoHost {
        fn capture(&self, _: bool) -> Option<InputSnapshot> {
            None
        }
        fn insert(&self, _: Insertion) -> InsertResult {
            InsertResult::Inserted
        }
        fn show_pending(&self, _: Anchor) {}
        fn show_suggestion(&self, _: Anchor, _: String, _: TextDirection) {}
        fn hide(&self) {}
        fn notify(&self, _: Notice) {}
        fn secret_get(&self, _: String) -> Option<String> {
            None
        }
        fn secret_set(&self, _: String, _: String) -> Result<(), HostError> {
            Ok(())
        }
    }

    /// A shell with its secrets in memory and nothing else.
    #[derive(Default)]
    struct FakeShell {
        secrets: Mutex<HashMap<String, String>>,
        verified: std::sync::atomic::AtomicUsize,
    }

    impl Shell for FakeShell {
        fn secret_exists(&self, endpoint: &str) -> bool {
            self.secrets.lock().unwrap().contains_key(endpoint)
        }
        fn secret_set(&self, endpoint: &str, key: &str) -> Result<(), String> {
            self.secrets
                .lock()
                .unwrap()
                .insert(endpoint.to_owned(), key.to_owned());
            Ok(())
        }
        fn secret_delete(&self, endpoint: &str) -> Result<(), String> {
            self.secrets.lock().unwrap().remove(endpoint);
            Ok(())
        }
        fn autostart_enabled(&self) -> bool {
            false
        }
        fn set_autostart(&self, _: bool) -> Result<(), String> {
            Ok(())
        }
        fn open_url(&self, _: &str) -> Result<(), String> {
            Ok(())
        }
        fn close_window(&self) -> Result<(), String> {
            Ok(())
        }
        fn connection_verified(&self) {
            self.verified
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        }
    }

    fn new_backend(language: Language) -> (PageBackend, tempfile::TempDir) {
        let (backend, directory, _) = new_backend_with_shell(language);
        (backend, directory)
    }

    fn new_backend_with_shell(
        language: Language,
    ) -> (PageBackend, tempfile::TempDir, Arc<FakeShell>) {
        let directory = tempfile::tempdir().unwrap();
        let paths = AppPaths {
            config_dir: directory.path().join("config"),
            data_dir: directory.path().join("data"),
        };
        let engine = Engine::new(paths.clone(), Arc::new(NoHost)).expect("an engine");
        let shell = Arc::new(FakeShell::default());
        (
            PageBackend {
                engine,
                paths,
                shell: shell.clone(),
                language,
                login: Default::default(),
            },
            directory,
            shell,
        )
    }

    /// The first-run guide checks the connection; only a check that gets an answer tells the
    /// shell, which then clears the red icon left by the earlier settings.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn only_a_successful_connection_check_is_reported_to_the_shell() {
        use mock_api::{MockApi, Reply, Scenario};
        let good = MockApi::start(Scenario::text(" blue")).await.unwrap();
        let bad = MockApi::start(Scenario {
            reply: Reply::Error {
                status: 401,
                message: "bad key".into(),
            },
            ..Scenario::text("")
        })
        .await
        .unwrap();
        let (backend, _directory, shell) = new_backend_with_shell(Language::English);
        let check = |base_url: String| {
            let (sender, receiver) = tokio::sync::oneshot::channel();
            backend.verify_connection(
                SettingsPatch {
                    provider: Some(Provider::OpenAi),
                    base_url: Some(base_url),
                    model: Some("probe-model".into()),
                    ..SettingsPatch::default()
                },
                None,
                Box::new(move |result| {
                    let _ = sender.send(result);
                }),
            );
            receiver
        };
        assert!(check(bad.base_url.clone()).await.unwrap().is_err());
        assert_eq!(shell.verified.load(std::sync::atomic::Ordering::SeqCst), 0);
        assert!(check(good.base_url.clone()).await.unwrap().is_ok());
        assert_eq!(shell.verified.load(std::sync::atomic::Ordering::SeqCst), 1);
    }

    #[test]
    fn the_state_has_what_the_page_needs() {
        let (backend, _directory) = new_backend(Language::Japanese);
        let state = backend.state().unwrap();
        assert_eq!(state["language"], "ja");
        assert_eq!(state["version"], env!("CARGO_PKG_VERSION"));
        assert_eq!(state["provider"], "chatgpt");
        assert!(state["autostart"].is_boolean());
        // Without a custom prompt the page is shown the built-in one.
        assert_eq!(state["custom_system_prompt"], false);
        assert_eq!(state["system_prompt"], state["default_system_prompt"]);
        assert!(!state["system_prompt"].as_str().unwrap().is_empty());
        assert_eq!(
            state["defaults"]["openai"]["base_url"],
            "https://api.openai.com/v1"
        );
        assert_eq!(state["defaults"]["anthropic"]["model"], "claude-sonnet-5-5");
        assert_eq!(state["endpoints"]["openai"]["base_url"], "");
        // The known services, each with the API family, the address, and models to suggest.
        let presets = state["presets"].as_array().unwrap();
        assert_eq!(presets.len(), 6);
        let gemini = presets
            .iter()
            .find(|preset| preset["id"] == "gemini")
            .unwrap();
        assert_eq!(gemini["provider"], "openai");
        assert!(gemini["base_url"].as_str().unwrap().starts_with("https://"));
        assert!(!gemini["models"].as_array().unwrap().is_empty());
        assert_eq!(presets[0]["id"], "chatgpt");
        assert_eq!(presets[0]["sign_in"], true);
        assert_eq!(gemini["lists_models"], true);
        let ollama = presets
            .iter()
            .find(|preset| preset["id"] == "ollama")
            .unwrap();
        assert_eq!(ollama["base_url"], "http://localhost:11434/v1");
        // Only the ChatGPT sign-in works through the browser (it has no API key).
        for preset in presets {
            let id = preset["id"].as_str().unwrap();
            assert_eq!(preset["browser_login"], id == "chatgpt");
            assert_eq!(preset["sign_in"], id == "chatgpt");
        }
        let chatgpt = presets
            .iter()
            .find(|preset| preset["id"] == "chatgpt")
            .unwrap();
        assert_eq!(chatgpt["provider"], "chatgpt");
        assert_eq!(chatgpt["lists_models"], true);
        assert_eq!(state["defaults"]["chatgpt"]["model"], "gpt-6.2-sol");
        assert_eq!(state["endpoints"]["chatgpt"]["model"], "");
        let (english, _directory) = new_backend(Language::English);
        assert_eq!(english.state().unwrap()["language"], "en");
        let (chinese, _directory) = new_backend(Language::TraditionalChinese);
        assert_eq!(chinese.state().unwrap()["language"], "zh-Hant");
    }

    #[test]
    fn saving_changes_the_engine_and_the_file_and_keeps_each_providers_endpoint() {
        let (backend, directory) = new_backend(Language::English);
        backend
            .save(SettingsPatch {
                provider: Some(Provider::Anthropic),
                base_url: Some("http://localhost:9000/v1".into()),
                model: Some("claude-haiku-5-5".into()),
                ..SettingsPatch::default()
            })
            .unwrap();
        backend
            .save(SettingsPatch {
                provider: Some(Provider::OpenAi),
                model: Some("gpt-6-luna".into()),
                ..SettingsPatch::default()
            })
            .unwrap();
        let state = backend.state().unwrap();
        assert_eq!(state["provider"], "openai");
        assert_eq!(state["endpoints"]["openai"]["model"], "gpt-6-luna");
        assert_eq!(state["endpoints"]["anthropic"]["model"], "claude-haiku-5-5");
        assert_eq!(
            state["endpoints"]["anthropic"]["base_url"],
            "http://localhost:9000/v1"
        );
        let saved = ConfigFile::load(&directory.path().join("config").join("config.toml")).unwrap();

        assert_eq!(saved.openai.model.as_deref(), Some("gpt-6-luna"));

        // A value that cannot load is refused and nothing changes.
        assert!(backend
            .save(SettingsPatch {
                provider: Some(Provider::OpenAi),
                base_url: Some("https://user:pass@example.com/v1".into()),
                ..SettingsPatch::default()
            })
            .is_err());
    }

    #[test]
    fn the_system_prompt_is_saved_and_can_be_reset() {
        let (backend, directory) = new_backend(Language::English);
        backend
            .save(SettingsPatch {
                system_prompt: Some("Continue the text.".into()),
                ..SettingsPatch::default()
            })
            .unwrap();
        let state = backend.state().unwrap();
        assert_eq!(state["system_prompt"], "Continue the text.");
        assert_eq!(state["custom_system_prompt"], true);
        let saved = ConfigFile::load(&directory.path().join("config").join("config.toml")).unwrap();
        assert_eq!(saved.system_prompt.as_deref(), Some("Continue the text."));

        // An empty prompt goes back to the built-in one.
        backend
            .save(SettingsPatch {
                system_prompt: Some(String::new()),
                ..SettingsPatch::default()
            })
            .unwrap();
        let state = backend.state().unwrap();
        assert_eq!(state["custom_system_prompt"], false);
        assert_eq!(state["system_prompt"], state["default_system_prompt"]);
    }

    #[test]
    fn keys_are_stored_per_address_and_never_returned() {
        let (backend, _directory) = new_backend(Language::English);
        let status = |provider, base_url: &str| backend.api_key_status(provider, base_url);

        let missing = status(Provider::OpenAi, "").unwrap();
        assert_eq!(missing["state"], "missing");
        assert_eq!(
            missing["endpoint"],
            "https://api.openai.com/v1/chat/completions"
        );

        backend
            .set_api_key(Provider::OpenAi, "", "  sk-secret-key  ")
            .unwrap();
        let saved = status(Provider::OpenAi, "").unwrap();
        assert_eq!(saved["state"], "saved");
        // The answer, and the whole state, never hold the key.
        assert!(!saved.to_string().contains("sk-secret-key"));
        assert!(!backend
            .state()
            .unwrap()
            .to_string()
            .contains("sk-secret-key"));
        // Another provider or another address has its own key.
        assert_eq!(status(Provider::Anthropic, "").unwrap()["state"], "missing");
        assert_eq!(
            status(Provider::OpenAi, "https://gateway.example/v1").unwrap()["state"],
            "missing"
        );

        // Local http needs no key and never takes one; remote http is not allowed.
        assert_eq!(
            status(Provider::OpenAi, "http://localhost:8000/v1").unwrap()["state"],
            "not_needed"
        );
        assert!(backend
            .set_api_key(Provider::OpenAi, "http://localhost:8000/v1", "sk-x")
            .is_err());
        assert_eq!(
            status(Provider::OpenAi, "http://localhost:8000/v1").unwrap()["unencrypted"],
            false
        );
        // Another computer on a private network is allowed over http, with a warning and no key.
        let intranet = status(Provider::OpenAi, "http://192.168.1.20:8000/v1").unwrap();
        assert_eq!(intranet["state"], "not_needed");
        assert_eq!(intranet["unencrypted"], true);
        assert!(backend
            .set_api_key(Provider::OpenAi, "http://192.168.1.20:8000/v1", "sk-x")
            .is_err());
        assert_eq!(status(Provider::OpenAi, "").unwrap()["unencrypted"], false);
        // An address on the internet needs https.
        assert!(status(Provider::OpenAi, "http://example.com/v1").is_err());
        assert!(status(Provider::OpenAi, "not a url").is_err());
        assert!(backend.set_api_key(Provider::OpenAi, "", "   ").is_err());
    }

    #[test]
    fn deleting_a_key_only_affects_the_selected_endpoint() {
        let (backend, _directory) = new_backend(Language::English);
        let provider = Provider::OpenAi;
        let custom = "https://gateway.example/v1";
        backend.set_api_key(provider, "", "sk-default").unwrap();
        backend.set_api_key(provider, custom, "sk-custom").unwrap();

        backend.delete_api_key(provider, custom).unwrap();
        backend.delete_api_key(provider, custom).unwrap();

        assert_eq!(
            backend.api_key_status(provider, custom).unwrap()["state"],
            "missing"
        );
        assert_eq!(
            backend.api_key_status(provider, "").unwrap()["state"],
            "saved"
        );
        assert!(backend.delete_api_key(Provider::ChatGpt, "").is_err());
    }

    #[test]
    fn the_page_reads_the_memory_file_or_an_empty_text_when_there_is_none() {
        let (backend, _directory) = new_backend(Language::English);
        let empty = backend.read_memory().unwrap();
        assert_eq!(empty["text"], "");
        assert_eq!(empty["limit"], 4000);
        assert_eq!(
            empty["limits"],
            serde_json::json!({ "en": 4000, "ja": 2000, "zh": 2000, "ko": 2500 })
        );

        let path = backend.paths.memory_file();
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        // The byte order mark that some editors write is not shown.
        std::fs::write(&path, "\u{feff}Prefer short sentences.\nTerms: Tsuzuki\n").unwrap();
        assert_eq!(
            backend.read_memory().unwrap()["text"],
            "Prefer short sentences.\nTerms: Tsuzuki\n"
        );
        // A file that is not text is reported, not shown as an empty one.
        std::fs::write(&path, [0x83, 0x81, 0x83, 0x82]).unwrap();
        assert!(backend.read_memory().is_err());
    }

    #[test]
    fn saving_replaces_the_memory_file_without_the_code_block_around_the_text() {
        let (backend, _directory) = new_backend(Language::English);
        let memory = backend.paths.memory_file();
        let read = || std::fs::read_to_string(&memory).unwrap();

        let saved = backend
            .save_memory("```markdown\n# Style\nShort, polite sentences.\n```\n")
            .unwrap();
        assert_eq!(saved["text"], "# Style\nShort, polite sentences.\n");
        assert_eq!(saved["over_limit"], false);
        assert_eq!(saved["limit"], 4000);
        assert_eq!(read(), "# Style\nShort, polite sentences.\n");

        // A second save replaces what is there; it is not added to the end.
        backend.save_memory("Terms: Tsuzuki").unwrap();
        assert_eq!(read(), "Terms: Tsuzuki\n");

        // The limit follows the language of the text: 2,000 for Japanese.
        let japanese = backend.save_memory(&"あ".repeat(2000)).unwrap();
        assert_eq!(japanese["limit"], 2000);
        assert_eq!(japanese["over_limit"], true);
        assert_eq!(
            backend.save_memory(&"あ".repeat(1999)).unwrap()["over_limit"],
            false
        );

        // A long text is saved, and the page is told that its end is not used.
        assert_eq!(
            backend.save_memory(&"x".repeat(5000)).unwrap()["over_limit"],
            true
        );

        // A text that is too large is refused and changes nothing; an empty one clears the file.
        backend.save_memory("Keep").unwrap();
        assert!(backend
            .save_memory(&"x".repeat(memory_text::TEXT_LIMIT_BYTES + 1))
            .is_err());
        assert_eq!(read(), "Keep\n");
        assert_eq!(backend.save_memory("  \n").unwrap()["text"], "");
        assert_eq!(read(), "");
    }

    #[test]
    fn finishing_the_guide_is_remembered() {
        let (backend, directory) = new_backend(Language::English);
        assert_eq!(backend.state().unwrap()["welcomed"], false);
        backend
            .save(SettingsPatch {
                welcomed: Some(true),
                ..SettingsPatch::default()
            })
            .unwrap();
        assert_eq!(backend.state().unwrap()["welcomed"], true);
        let saved = ConfigFile::load(&directory.path().join("config").join("config.toml")).unwrap();
        assert_eq!(saved.welcomed, Some(true));
        // Without a window, closing does nothing and does not fail.
        backend.close_window().unwrap();
    }

    #[test]
    fn a_login_for_a_service_without_browser_login_is_refused_and_nothing_waits() {
        let (backend, _directory) = new_backend(Language::English);
        let outcome = std::sync::Arc::new(std::sync::Mutex::new(None));
        let sink = outcome.clone();
        backend.browser_login(
            "openai",
            Box::new(move |result| *sink.lock().unwrap() = Some(result)),
        );
        let result = outcome.lock().unwrap().take().expect("answered at once");
        assert!(result.unwrap_err().contains("no browser login"));
        assert!(backend.login.lock().unwrap().is_none());
        // Cancelling when nothing waits is harmless.
        backend.cancel_browser_login();
    }
}
