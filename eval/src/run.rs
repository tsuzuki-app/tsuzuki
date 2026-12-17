//! Runs one case through the real engine (filter, prompt, request, response) against a service.

use crate::dataset::Case;
use crate::score::{score, Score};
use serde::Serialize;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};
use tsuzuki_core::{
    ActivityKind, Anchor, ConfigFile, Engine, HostError, HttpClient, InputSnapshot, InsertResult,
    Insertion, Language, Notice, PlatformHost, Rect, TextDirection,
};

/// Which service and model to evaluate.
#[derive(Clone, Debug)]
pub struct RunConfig {
    /// `openai` or `anthropic`.
    pub provider: String,
    /// None uses the provider's default model.
    pub model: Option<String>,
    /// None uses the provider's default address.
    pub base_url: Option<String>,
    /// Needed for HTTPS addresses.
    pub api_key: Option<String>,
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

struct EvalHost {
    snapshot: InputSnapshot,
    api_key: Option<String>,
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
        shared.notices.push(notice_name(&notice));
        if finished {
            shared.done = true;
            self.changed.notify_all();
        }
    }

    fn secret_get(&self, _key: String) -> Option<String> {
        self.api_key.clone()
    }

    fn secret_set(&self, _key: String, _value: String) -> Result<(), HostError> {
        Ok(())
    }
}

/// The notice's name; a failure keeps the engine's message, which can carry the server's reply.
fn notice_name(notice: &Notice) -> String {
    match notice {
        Notice::RequestFailed { message } => format!("RequestFailed: {message}"),
        other => format!("{other:?}"),
    }
}

/// Runs one case and scores the candidate. Blocks until the engine answers or the time is up.
pub fn run_case(
    runtime: &tokio::runtime::Runtime,
    config: &RunConfig,
    language: Language,
    case: &Case,
) -> Result<CaseResult, String> {
    let directory = tempfile::tempdir().map_err(|error| error.to_string())?;
    let paths = tsuzuki_core::AppPaths {
        config_dir: directory.path().join("config"),
        data_dir: directory.path().join("data"),
    };
    let mut file = ConfigFile {
        provider: Some(config.provider.clone()),
        ..ConfigFile::default()
    };
    let endpoint = match config.provider.as_str() {
        "anthropic" => &mut file.anthropic,
        _ => &mut file.openai,
    };
    endpoint.base_url = config.base_url.clone();
    endpoint.model = config.model.clone();
    // The evaluation is run on purpose, so it stands for a user who has agreed to share.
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
        api_key: config.api_key.clone(),
        shared: Mutex::new(Shared::default()),
        changed: Condvar::new(),
    });
    let transport = Arc::new(HttpClient::new()?);
    let engine = Engine::with_transport(paths, host.clone(), transport, runtime.handle().clone())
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
    fn hiding_the_pending_mark_does_not_finish_the_case_before_the_notice() {
        let host = EvalHost {
            snapshot: InputSnapshot::default(),
            api_key: None,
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
