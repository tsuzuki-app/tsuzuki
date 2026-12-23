//! Runs one case through the real engine (filter, prompt, request, response) against a service.

use crate::dataset::Case;
use crate::saved_auth;
use crate::score::{score, Score};
use serde::Serialize;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};
use tsuzuki_core::{
    ActivityKind, Anchor, ConfigFile, Engine, HostError, HttpClient, InputSnapshot, InsertResult,
    Insertion, Language, Notice, PlatformHost, Provider, Rect, SignInSession, TextDirection,
};

/// Which service and model to evaluate.
#[derive(Clone)]
pub struct RunConfig {
    /// `openai`, `anthropic` or `chatgpt`.
    pub provider: String,
    /// None uses the provider's default model.
    pub model: Option<String>,
    /// None uses the provider's default address.
    pub base_url: Option<String>,
    /// Replaces the default system prompt in the independent evaluation config only.
    pub system_prompt: Option<String>,
    /// Needed for HTTPS addresses.
    pub api_key: Option<String>,
    /// Explicitly opt in to the app's OS credential store.
    pub saved_auth: bool,
    /// How long to wait for one case.
    pub timeout: Duration,
}

#[derive(Clone, Debug, Serialize)]
pub struct CaseResult {
    pub id: String,
    pub language: String,
    pub category: String,
    pub candidate: Option<String>,
    /// What the engine told the user: `NoCandidate`, `RateLimited`, `SensitiveTextProtected`, ...
    pub notices: Vec<String>,
    pub millis: u64,
    pub score: Score,
}

#[derive(Default)]
struct Shared {
    suggestion: Option<String>,
    notices: Vec<String>,
    done: bool,
}

use tsuzuki_core::CHATGPT_CREDENTIALS_KEY as CHATGPT_KEY;

struct Credentials {
    key: String,
    value: Mutex<Option<String>>,
    refresh_saved: bool,
    saved: bool,
}

impl Credentials {
    fn get(&self, key: &str) -> Option<String> {
        if key != self.key {
            return None;
        }
        self.value.lock().unwrap_or_else(|p| p.into_inner()).clone()
    }

    fn set(&self, key: &str, value: String) -> Result<(), HostError> {
        if key != self.key || !self.refresh_saved {
            return Err(HostError::Failed {
                message: "Evaluation cannot change API keys.".into(),
            });
        }
        // Rotation must persist to the same store before the new token is usable.
        saved_auth::set_chatgpt(key, &value).map_err(|message| HostError::Failed { message })?;
        *self.value.lock().unwrap_or_else(|p| p.into_inner()) = Some(value);
        Ok(())
    }
}

struct EvalHost {
    snapshot: InputSnapshot,
    credentials: Arc<Credentials>,
    shared: Mutex<Shared>,
    changed: Condvar,
}

impl EvalHost {
    fn lock(&self) -> std::sync::MutexGuard<'_, Shared> {
        self.shared
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
    }
}

impl PlatformHost for EvalHost {
    fn capture(&self, _want_image: bool) -> Option<InputSnapshot> {
        Some(self.snapshot.clone())
    }

    fn insert(&self, _insertion: Insertion) -> InsertResult {
        InsertResult::Inserted
    }

    fn show_pending(&self, _anchor: Anchor) {}

    fn show_suggestion(&self, _anchor: Anchor, text: String, _direction: TextDirection) {
        let mut shared = self.lock();
        shared.suggestion = Some(text);
        shared.done = true;
        self.changed.notify_all();
    }

    // The engine can hide the pending mark before delivering the terminal notice.
    fn hide(&self) {}

    fn notify(&self, notice: Notice) {
        let mut shared = self.lock();
        let finished = !matches!(
            notice,
            Notice::SensitiveTextProtected
                | Notice::SensitiveImageOmitted
                | Notice::SensitiveImageRedacted
        );
        shared
            .notices
            .push(notice_name(&notice, self.credentials.saved));
        if finished {
            shared.done = true;
            self.changed.notify_all();
        }
    }

    fn secret_get(&self, key: String) -> Option<String> {
        self.credentials.get(&key)
    }

    fn secret_set(&self, key: String, value: String) -> Result<(), HostError> {
        self.credentials.set(&key, value)
    }

    fn secret_delete(&self, key: String) -> Result<(), HostError> {
        // A rejected refresh should end the evaluation, not remove the app's saved sign-in.
        if key == self.credentials.key {
            *self
                .credentials
                .value
                .lock()
                .unwrap_or_else(|p| p.into_inner()) = None;
        }
        Ok(())
    }
}

/// The notice's name; a failure keeps the engine's message, which can carry the server's reply.
fn notice_name(notice: &Notice, saved: bool) -> String {
    match notice {
        Notice::RequestFailed { .. } if saved => "RequestFailed".into(),
        Notice::RequestFailed { message } => format!("RequestFailed: {message}"),
        other => format!("{other:?}"),
    }
}

/// Holds one credential store and (for ChatGPT) one cached access token for a whole run.
pub struct EvaluationSession {
    credentials: Arc<Credentials>,
    sign_in: Option<SignInSession>,
    config: RunConfig,
    _lock: Option<saved_auth::Lock>,
}

impl EvaluationSession {
    pub fn new(config: &RunConfig) -> Result<Self, String> {
        let provider = Provider::parse(Some(&config.provider))?;
        let chatgpt = provider == Provider::ChatGpt;
        if chatgpt && !config.saved_auth {
            return Err("ChatGPT requires --saved-auth; sign in through Tsuzuki first.".into());
        }
        if chatgpt && config.base_url.is_some() {
            return Err("ChatGPT uses a fixed endpoint; do not set --base-url.".into());
        }
        let endpoint = tsuzuki_core::api_endpoint(provider, config.base_url.as_deref())?;
        let key = if chatgpt {
            CHATGPT_KEY.into()
        } else {
            endpoint
        };
        let lock = if chatgpt {
            Some(saved_auth::lock_chatgpt()?)
        } else {
            None
        };
        let value = if config.saved_auth {
            if !key.starts_with("https://") {
                return Err("Saved authentication requires an HTTPS service.".into());
            }
            Some(saved_auth::get(&key).ok_or_else(|| -> String {
                if chatgpt {
                    "No accessible saved ChatGPT sign-in. Sign in using Tsuzuki and then quit it."
                        .into()
                } else {
                    "No accessible saved API key for this service. Configure it in Tsuzuki first."
                        .into()
                }
            })?)
        } else {
            config.api_key.clone()
        };
        Ok(Self {
            credentials: Arc::new(Credentials {
                key,
                value: Mutex::new(value),
                refresh_saved: chatgpt,
                saved: config.saved_auth,
            }),
            sign_in: None,
            config: config.clone(),
            _lock: lock,
        })
    }

    pub fn run_case(
        &mut self,
        runtime: &tokio::runtime::Runtime,
        language: Language,
        case: &Case,
    ) -> Result<CaseResult, String> {
        run_case_inner(
            runtime,
            &self.config,
            language,
            case,
            self.credentials.clone(),
            &mut self.sign_in,
        )
    }
}

/// Runs an independent case (used by the unit and mock-API tests).
pub fn run_case(
    runtime: &tokio::runtime::Runtime,
    config: &RunConfig,
    language: Language,
    case: &Case,
) -> Result<CaseResult, String> {
    EvaluationSession::new(config)?.run_case(runtime, language, case)
}

fn run_case_inner(
    runtime: &tokio::runtime::Runtime,
    config: &RunConfig,
    language: Language,
    case: &Case,
    credentials: Arc<Credentials>,
    sign_in: &mut Option<SignInSession>,
) -> Result<CaseResult, String> {
    let directory = tempfile::tempdir().map_err(|error| error.to_string())?;
    let paths = tsuzuki_core::AppPaths {
        config_dir: directory.path().join("config"),
        data_dir: directory.path().join("data"),
    };
    let mut file = ConfigFile {
        provider: Some(config.provider.clone()),
        system_prompt: config.system_prompt.clone(),
        ..ConfigFile::default()
    };
    let endpoint = match config.provider.as_str() {
        "anthropic" => &mut file.anthropic,
        "chatgpt" => &mut file.chatgpt,
        _ => &mut file.openai,
    };
    endpoint.base_url = config.base_url.clone();
    endpoint.model = config.model.clone();
    // The evaluation is run on purpose, so it stands for a user who has agreed to share.
    if config.provider == "chatgpt" {
        file.options.chatgpt_consent = Some(true);
    }
    file.save(&paths.config_file())?;
    if let Some(memory) = &case.memory {
        std::fs::write(paths.memory_file(), memory).map_err(|error| error.to_string())?;
    }

    let host = Arc::new(EvalHost {
        snapshot: InputSnapshot {
            before: case.before.clone(),
            after: case.after.clone(),
            caret: Rect {
                x: 0,
                y: 0,
                width: 1,
                height: 20,
            },
            ..InputSnapshot::default()
        },
        credentials,
        shared: Mutex::new(Shared::default()),
        changed: Condvar::new(),
    });
    let transport = Arc::new(HttpClient::new()?);
    let engine = if config.provider == "chatgpt" {
        if sign_in.is_none() {
            *sign_in =
                Some(SignInSession::new(host.clone()).map_err(|error| format!("{error:?}"))?);
        }
        Engine::with_transport_and_sign_in(
            paths,
            host.clone(),
            transport,
            runtime.handle().clone(),
            sign_in.as_ref().expect("session initialized"),
        )
    } else {
        Engine::with_transport(paths, host.clone(), transport, runtime.handle().clone())
    }
    .map_err(|error| format!("{error:?}"))?;

    let started = Instant::now();
    engine.activity(ActivityKind::Input);
    let mut shared = host.lock();
    while !shared.done {
        let left = config.timeout.saturating_sub(started.elapsed());
        if left.is_zero() {
            shared.notices.push("Timeout".into());
            break;
        }
        shared = host
            .changed
            .wait_timeout(shared, left)
            .unwrap_or_else(|poison| poison.into_inner())
            .0;
    }
    let candidate = shared.suggestion.clone();
    let notices = shared.notices.clone();
    drop(shared);
    drop(engine);

    Ok(CaseResult {
        id: case.id.clone(),
        language: language.key().to_owned(),
        category: case.category.clone(),
        score: score(case, language, candidate.as_deref()),
        candidate,
        notices,
        millis: started.elapsed().as_millis() as u64,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn credentials_are_bound_to_the_selected_endpoint() {
        let credentials = Credentials {
            key: "https://api.example.com/v1/messages".into(),
            value: Mutex::new(Some("fixture-secret".into())),
            refresh_saved: false,
            saved: true,
        };
        assert_eq!(
            credentials
                .get("https://api.example.com/v1/messages")
                .as_deref(),
            Some("fixture-secret")
        );
        assert!(credentials.get(CHATGPT_KEY).is_none());
        assert!(credentials.get("https://other.example.com/").is_none());
        assert!(credentials
            .set("https://api.example.com/v1/messages", "replacement".into())
            .is_err());
        assert_eq!(
            notice_name(
                &Notice::RequestFailed {
                    message: "fixture-secret".into()
                },
                true
            ),
            "RequestFailed"
        );
    }

    #[test]
    fn chatgpt_requires_saved_auth_before_touching_the_store() {
        let config = RunConfig {
            provider: "chatgpt".into(),
            model: None,
            base_url: None,
            system_prompt: None,
            api_key: None,
            saved_auth: false,
            timeout: Duration::from_secs(60),
        };
        assert!(EvaluationSession::new(&config)
            .err()
            .unwrap()
            .contains("--saved-auth"));
        let config = RunConfig {
            saved_auth: true,
            base_url: Some("https://other.example.com".into()),
            ..config
        };
        assert!(EvaluationSession::new(&config)
            .err()
            .unwrap()
            .contains("fixed endpoint"));
    }

    #[test]
    fn hiding_the_pending_mark_does_not_finish_the_case_before_the_notice() {
        let host = EvalHost {
            snapshot: InputSnapshot::default(),
            credentials: Arc::new(Credentials {
                key: String::new(),
                value: Mutex::new(None),
                refresh_saved: false,
                saved: false,
            }),
            shared: Mutex::new(Shared::default()),
            changed: Condvar::new(),
        };

        host.show_pending(Anchor::default());
        host.hide();
        assert!(!host.lock().done);

        host.notify(Notice::NoCandidate);
        let shared = host.lock();
        assert!(shared.done);
        assert_eq!(shared.notices, ["NoCandidate"]);
    }
}
