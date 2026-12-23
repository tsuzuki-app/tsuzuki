//! The prediction state machine. The shell reports activity; the engine waits for the idle
//! delay, captures the field, filters sensitive data, sends one request, and tells the shell what
//! to show.

use crate::chatgpt::{AuthError, ChatGptSession};
use crate::debug_log::clear;
use crate::host::{
    ActivityKind, Anchor, InputSnapshot, InsertResult, Insertion, Notice, PlatformHost,
    PreflightCapture,
};
use crate::http::{
    check_transport, HttpClient, Interruption, ModelChoice, ModelsRequest, PredictionOutcome,
    PredictionRequest, SendError,
};
use crate::image_support::ImageSupport;
use crate::imaging::{protect_window_image, ImageProtection};
use crate::provider::{
    api_endpoint, models_endpoint, without_response_schema, Provider, CLAUDE_MODELS_ENDPOINT,
};
use crate::request::{build_prediction, get_memory, without_window_image};
use crate::settings::{AppPaths, ConfigFile, Settings};
use crate::text::inline_space;
use base64::Engine as _;
use serde_json::json;
use std::collections::HashSet;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use std::time::{Duration, Instant};
use url::Url;

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Sends a prediction request. [`HttpClient`] is the real transport; tests substitute their own.
/// Dropping the returned future must cancel the request.
pub trait Transport: Send + Sync {
    fn send<'a>(
        &'a self,
        request: &'a PredictionRequest,
    ) -> BoxFuture<'a, Result<PredictionOutcome, SendError>>;

    /// Asks a service which models it offers. A transport that cannot says so.
    fn list_models<'a>(
        &'a self,
        _request: &'a ModelsRequest,
    ) -> BoxFuture<'a, Result<Vec<ModelChoice>, SendError>> {
        Box::pin(async {
            Err(SendError::Refused(
                "Listing models is not supported.".into(),
            ))
        })
    }
}

impl Transport for HttpClient {
    fn send<'a>(
        &'a self,
        request: &'a PredictionRequest,
    ) -> BoxFuture<'a, Result<PredictionOutcome, SendError>> {
        Box::pin(HttpClient::send(self, request))
    }

    fn list_models<'a>(
        &'a self,
        request: &'a ModelsRequest,
    ) -> BoxFuture<'a, Result<Vec<ModelChoice>, SendError>> {
        Box::pin(HttpClient::list_models(self, request))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TsuzukiError {
    /// The settings could not be read, validated, or saved.
    Settings { message: String },
    /// The engine could not start.
    Startup { message: String },
}

impl std::fmt::Display for TsuzukiError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Settings { message } | Self::Startup { message } => formatter.write_str(message),
        }
    }
}

impl std::error::Error for TsuzukiError {}

/// Changes to `config.toml`. None leaves a value as it is; an empty string clears a text value.
/// `base_url` and `model` apply to the provider in effect after the change.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SettingsPatch {
    pub provider: Option<Provider>,
    pub base_url: Option<String>,
    pub model: Option<String>,
    pub paused: Option<bool>,
    /// The user's system prompt; an empty string goes back to the built-in one.
    pub system_prompt: Option<String>,
    pub welcomed: Option<bool>,
    /// The user agreed that Tsuzuki uses their ChatGPT plan for background predictions while
    /// they type.
    pub chatgpt_consent: Option<bool>,
}

/// The longest text after the caret that the shell reads, plus one to detect a cut-off line.
const FOLLOWING_READ_LIMIT: usize = 2001;

/// The log target of events that carry private text: the input that is sent and the candidate.
/// They are logged only when the program turns this target on (the shell's --log-content).
pub const CONTENT_LOG_TARGET: &str = "tsuzuki::content";

struct State {
    settings: Settings,
    /// Which models take the window image: what the connection check found, and what a model
    /// that was never checked showed by rejecting one in this run.
    image_support: ImageSupport,
    /// Services and models that refused the answer's JSON schema in this run; they are not sent
    /// it again.
    schema_refused: HashSet<(Provider, String, String)>,
    memory: Option<String>,
    /// MEMORY.md held sensitive text; the first prediction tells the user, as the shell did.
    memory_notice: bool,
    /// Incremented by every cancellation; a task whose generation is stale stops.
    generation: u64,
    task: Option<tokio::task::JoinHandle<()>>,
    /// Whether the pending indicator or a suggestion is on screen.
    visible: bool,
    suggestion: Option<String>,
    /// Whether a request has been sent and not answered yet.
    in_flight: bool,
}

/// How long the same rate-limit, credit, usage-limit, or sign-in notice is not repeated.
const LIMIT_NOTICE_INTERVAL: Duration = Duration::from_secs(60);

type LoginDone = Box<dyn FnOnce(Result<(), String>) + Send>;

fn take_done(done: &Mutex<Option<LoginDone>>) -> Option<LoginDone> {
    done.lock()
        .unwrap_or_else(|poison| poison.into_inner())
        .take()
}

/// A browser login in progress. Cancelling closes the loopback port and reports the login as
/// cancelled; a login that has finished is not affected.
pub struct LoginHandle {
    done: Arc<Mutex<Option<LoginDone>>>,
    abort: tokio::task::AbortHandle,
}

impl LoginHandle {
    pub fn cancel(&self) {
        self.abort.abort();
        if let Some(done) = take_done(&self.done) {
            done(Err("The sign-in was cancelled.".to_owned()));
        }
    }
}

pub struct Engine {
    me: Weak<Engine>,
    host: Arc<dyn PlatformHost>,
    transport: Arc<dyn Transport>,
    /// The ChatGPT sign-in: its saved credentials and the access token in memory.
    chatgpt: Arc<ChatGptSession>,
    runtime: tokio::runtime::Handle,
    owned_runtime: Mutex<Option<tokio::runtime::Runtime>>,
    paths: AppPaths,
    state: Mutex<State>,
    capture_lock: Arc<tokio::sync::Mutex<()>>,
    /// The last notice that a pause in typing would repeat (a limit or a missing sign-in) and
    /// when it was given, so that the user is told once and not at every pause. Apart from
    /// `state`, so that it can be checked while `state` is held.
    last_limit_notice: Mutex<Option<(Notice, tokio::time::Instant)>>,
}

/// An opaque ChatGPT sign-in session. Tokens are obtained and rotated by the core, never
/// exposed to callers. Share it only between engines using the same secret store.
pub struct SignInSession {
    inner: Arc<ChatGptSession>,
}

impl SignInSession {
    pub fn new(host: Arc<dyn PlatformHost>) -> Result<Self, TsuzukiError> {
        let inner =
            ChatGptSession::new(host).map_err(|message| TsuzukiError::Startup { message })?;
        Ok(Self {
            inner: Arc::new(inner),
        })
    }
}

impl Engine {
    /// Starts an engine with its own runtime and the real HTTP transport.
    pub fn new(paths: AppPaths, host: Arc<dyn PlatformHost>) -> Result<Arc<Self>, TsuzukiError> {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("tsuzuki-core")
            .enable_all()
            .build()
            .map_err(|error| TsuzukiError::Startup {
                message: error.to_string(),
            })?;
        let transport =
            Arc::new(HttpClient::new().map_err(|message| TsuzukiError::Startup { message })?);
        let engine = Self::with_transport(paths, host, transport, runtime.handle().clone())?;
        *engine
            .owned_runtime
            .lock()
            .unwrap_or_else(|poison| poison.into_inner()) = Some(runtime);
        Ok(engine)
    }

    /// Starts an engine on an existing runtime with a given transport.
    /// Tests use this with a paused clock and a fake transport.
    pub fn with_transport(
        paths: AppPaths,
        host: Arc<dyn PlatformHost>,
        transport: Arc<dyn Transport>,
        runtime: tokio::runtime::Handle,
    ) -> Result<Arc<Self>, TsuzukiError> {
        let sign_in = SignInSession::new(host.clone())?;
        Self::with_transport_and_sign_in(paths, host, transport, runtime, &sign_in)
    }

    /// Starts an isolated engine while sharing a sign-in session with other engines that use
    /// the same secret store. This lets sequential evaluation cases reuse the access token.
    pub fn with_transport_and_sign_in(
        paths: AppPaths,
        host: Arc<dyn PlatformHost>,
        transport: Arc<dyn Transport>,
        runtime: tokio::runtime::Handle,
        sign_in: &SignInSession,
    ) -> Result<Arc<Self>, TsuzukiError> {
        let settings = load_settings(&paths)?;
        let (memory, memory_notice) = load_memory(&paths);
        let image_support = ImageSupport::load(&paths);
        log::info!(
            "provider {} model {}",
            settings.provider.name(),
            settings.model
        );
        let chatgpt = sign_in.inner.clone();
        let engine: Arc<Engine> = Arc::new_cyclic(|me| Self {
            me: me.clone(),
            host,
            transport,
            chatgpt,
            runtime,
            owned_runtime: Mutex::new(None),
            paths,
            capture_lock: Arc::new(tokio::sync::Mutex::new(())),
            state: Mutex::new(State {
                settings,
                image_support,
                schema_refused: HashSet::new(),
                memory,
                memory_notice,
                generation: 0,
                task: None,
                visible: false,
                suggestion: None,
                in_flight: false,
            }),
            last_limit_notice: Mutex::new(None),
        });
        // Older versions saved request logs; this one saves none, so they are removed.
        let _ = clear(&engine.paths.logs_dir());
        Ok(engine)
    }

    /// Reports user activity. Cancels any prediction in progress, hides what is shown, and
    /// checks whether a new idle wait can start.
    pub fn activity(&self, kind: ActivityKind) {
        let mut state = self.lock();
        if kind == ActivityKind::TitleChanged {
            if state.visible {
                self.cancel(&mut state);
            }
            return;
        }
        self.cancel(&mut state);
        if state.settings.paused {
            return;
        }
        let generation = state.generation;
        self.host.prediction_checking();
        let me = self.me.clone();
        state.task = Some(self.runtime.spawn(async move {
            if let Some(engine) = me.upgrade() {
                engine.predict(generation).await;
            }
        }));
    }

    /// Returns the suggestion only when the shell reports that it inserted it.
    pub fn accept(&self) -> Option<Insertion> {
        let mut state = self.lock();
        let text = state.suggestion.take()?;
        self.cancel(&mut state);
        drop(state);
        let insertion = Insertion { text };
        if let InsertResult::Failed { message } = self.host.insert(insertion.clone()) {
            self.host.notify(Notice::RequestFailed { message });
            return None;
        }
        Some(insertion)
    }

    /// Cancels the prediction in progress and hides what is shown.
    pub fn dismiss(&self) {
        let mut state = self.lock();
        self.cancel(&mut state);
    }

    pub fn settings(&self) -> Settings {
        self.lock().settings.clone()
    }

    /// Reads `MEMORY.md` again, for shells that let the user edit it outside the settings.
    pub fn reload_memory(&self) {
        let mut state = self.lock();
        (state.memory, state.memory_notice) = load_memory(&self.paths);
    }

    /// Where `MEMORY.md` is read from.
    pub fn memory_file(&self) -> std::path::PathBuf {
        self.paths.memory_file()
    }

    /// Fetches model choices for the provider and base URL (None uses the provider's address).
    /// ChatGPT uses its fixed endpoint and the sign-in token. Credentials stay in the core.
    pub fn list_models(
        &self,
        provider: Provider,
        base_url: Option<&str>,
        done: impl FnOnce(Result<Vec<ModelChoice>, String>) + Send + 'static,
    ) {
        if provider == Provider::ChatGpt {
            let session = self.chatgpt.clone();
            let transport = self.transport.clone();
            self.runtime.spawn(async move {
                let result = async {
                    let token = session
                        .access_token(None)
                        .await
                        .map_err(chatgpt_auth_error)?;
                    let mut request = ModelsRequest {
                        provider,
                        endpoint: crate::chatgpt::MODELS_ENDPOINT.into(),
                        api_key: Some(token.clone()),
                    };
                    match transport.list_models(&request).await {
                        Err(SendError::Status { code: 401, .. }) => {
                            let renewed = session
                                .access_token(Some(&token))
                                .await
                                .map_err(chatgpt_auth_error)?;
                            request.api_key = Some(renewed);
                            match transport.list_models(&request).await {
                                Err(SendError::Status { code: 401, .. }) => {
                                    Err(SendError::SignInRequired)
                                }
                                result => result,
                            }
                        }
                        result => result,
                    }
                }
                .await;
                done(result.map_err(|error| error.to_string()));
            });
            return;
        }
        let prepared = (|| {
            let chat_endpoint = api_endpoint(provider, base_url)?;
            let endpoint = models_endpoint(provider, base_url)?;
            let url = Url::parse(&endpoint).map_err(|_| "Invalid API endpoint.".to_owned())?;
            // The key is saved under the address that predictions use.
            let api_key = if url.scheme() == "https" {
                match self.host.secret_get(chat_endpoint) {
                    Some(key) if !key.is_empty() => Some(key),
                    _ => return Err("No API key is saved for this address.".to_owned()),
                }
            } else {
                None
            };
            check_transport(&url, api_key.as_deref()).map_err(|error| error.to_string())?;
            // Claude generation uses Chat Completions, while the official catalog uses
            // Anthropic's own headers. The key stays associated with the generation endpoint.
            let provider = if endpoint == CLAUDE_MODELS_ENDPOINT {
                Provider::Anthropic
            } else {
                provider
            };
            Ok(ModelsRequest {
                provider,
                endpoint,
                api_key,
            })
        })();
        match prepared {
            Err(message) => done(Err(message)),
            Ok(request) => {
                let transport = self.transport.clone();
                self.runtime.spawn(async move {
                    done(
                        transport
                            .list_models(&request)
                            .await
                            .map_err(|error| error.to_string()),
                    );
                });
            }
        }
    }

    /// Tries the proposed settings with synthetic text, without reading the active field or memory.
    /// A replacement key is stored only after it has worked.
    pub fn verify_connection(
        self: &Arc<Self>,
        patch: SettingsPatch,
        key: Option<String>,
        done: impl FnOnce(Result<Provider, String>) + Send + 'static,
    ) {
        let engine = self.clone();
        self.runtime.spawn(async move {
            let result = async {
                let mut config = ConfigFile::load(&engine.paths.config_file())?;
                apply_patch(&mut config, patch);
                let settings = Settings::resolve(&config)?;
                let provider = settings.provider;
                let endpoint = api_endpoint(provider, settings.base_url.as_deref())?;
                let url = Url::parse(&endpoint).map_err(|_| "Invalid API endpoint.")?;
                let replacement = key.filter(|key| {
                    provider != Provider::ChatGpt
                        && url.scheme() == "https"
                        && !key.trim().is_empty()
                });
                let api_key = if provider != Provider::ChatGpt && url.scheme() == "https" {
                    let key = replacement
                        .clone()
                        .or_else(|| engine.host.secret_get(endpoint.clone()));
                    // Name the address, so that a key saved under another one is easy to spot.
                    if key.as_deref().is_none_or(str::is_empty) {
                        return Err(format!("No API key is saved for {endpoint}."));
                    }
                    key
                } else {
                    None
                };
                let context = "The sky is";
                let body = build_prediction(&json!({
                    "context": context,
                    "model": settings.model,
                    "provider": provider.name(),
                    "endpoint": endpoint,
                    "system_prompt": "Continue the sentence before the cursor with one word: blue."
                }))?;
                let mut request = PredictionRequest {
                    provider,
                    endpoint: endpoint.clone(),
                    body: body["body"]
                        .as_str()
                        .ok_or("Could not build the test request.")?
                        .to_owned(),
                    api_key: api_key.clone(),
                    context: context.into(),
                };
                let outcome = engine.send(&mut request).await.map_err(|error| {
                    let message = error.to_string();
                    match api_key.as_deref().filter(|key| !key.is_empty()) {
                        Some(key) => message.replace(key, "[redacted]"),
                        None => message,
                    }
                })?;
                if outcome.candidate.is_none() {
                    return Err(if outcome.truncated {
                        "The model reached its output limit before returning usable text.".into()
                    } else {
                        "The model did not return usable text.".into()
                    });
                }
                // The one place that asks whether the model takes images: a request with a
                // small picture. Any other failure says nothing about images.
                let image_body = build_prediction(&json!({
                    "context": context,
                    "model": settings.model,
                    "provider": provider.name(),
                    "endpoint": endpoint,
                    "system_prompt": "Continue the sentence before the cursor with one word: blue.",
                    "window_image": test_image()
                }))?;
                let mut image_request = PredictionRequest {
                    body: image_body["body"]
                        .as_str()
                        .ok_or("Could not build the test request.")?
                        .to_owned(),
                    ..request.clone()
                };
                let takes_images = match engine.send(&mut image_request).await {
                    Ok(_) => Some(true),
                    Err(error) if error.rejects_image_input() => Some(false),
                    Err(_) => None,
                };
                if let Some(takes_images) = takes_images {
                    let key = (provider, settings.base_url.clone(), settings.model.clone());
                    engine
                        .lock()
                        .image_support
                        .record(&engine.paths, key, takes_images);
                }
                if let Some(key) = replacement {
                    engine
                        .host
                        .secret_set(endpoint, key)
                        .map_err(|error| error.to_string())?;
                }
                Ok(provider)
            }
            .await;
            done(result);
        });
    }

    /// Signs in with ChatGPT in the browser (the only service with a browser login). `open` shows the sign-in address to the user (the shell
    /// opens the browser); if it fails, nothing is started. `done` is called exactly once: with
    /// the result of the login, or with an error when the returned handle cancels it.
    pub fn browser_login(
        &self,
        service_id: &str,
        open: impl FnOnce(&str) -> Result<(), String>,
        done: impl FnOnce(Result<(), String>) + Send + 'static,
    ) -> Result<LoginHandle, String> {
        if service_id != "chatgpt" {
            return Err("This service has no browser login.".to_owned());
        }
        self.chatgpt_login(open, done)
    }

    /// Signs in with ChatGPT in the browser. The sign-in is saved in the secret
    /// store, not as an API key.
    fn chatgpt_login(
        &self,
        open: impl FnOnce(&str) -> Result<(), String>,
        done: impl FnOnce(Result<(), String>) + Send + 'static,
    ) -> Result<LoginHandle, String> {
        let login = self.chatgpt.begin_login()?;
        open(login.authorize_url())?;
        let done: Arc<Mutex<Option<LoginDone>>> = Arc::new(Mutex::new(Some(Box::new(done))));
        let finish = done.clone();
        let session = self.chatgpt.clone();
        let task = self.runtime.spawn(async move {
            let outcome = session.finish_login(login).await;
            if let Some(done) = take_done(&finish) {
                done(outcome);
            }
        });
        Ok(LoginHandle {
            done,
            abort: task.abort_handle(),
        })
    }

    /// Whether a ChatGPT sign-in is saved on this computer.
    pub fn chatgpt_connected(&self) -> bool {
        self.chatgpt.is_connected()
    }

    /// Signs out of ChatGPT: the service is asked to revoke the token, and the saved sign-in is
    /// removed in any case, as is the consent to background predictions. `done` is called once,
    /// on a thread of the engine, with whether the service confirmed the revocation.
    pub fn chatgpt_disconnect(&self, done: impl FnOnce(Result<bool, String>) + Send + 'static) {
        let session = self.chatgpt.clone();
        let engine = self.me.clone();
        self.runtime.spawn(async move {
            let outcome = session.disconnect().await;
            if outcome.is_ok() {
                if let Some(engine) = engine.upgrade() {
                    // Without the sign-in the consent has nothing to apply to; asking again at the
                    // next sign-in keeps it explicit.
                    let _ = engine.update_settings(SettingsPatch {
                        chatgpt_consent: Some(false),
                        ..SettingsPatch::default()
                    });
                }
            }
            done(outcome);
        });
    }

    /// Applies a change to `config.toml`. Nothing is saved when the result would not load.
    pub fn update_settings(&self, patch: SettingsPatch) -> Result<(), TsuzukiError> {
        let mut state = self.lock();
        let path = self.paths.config_file();
        let mut config = ConfigFile::load(&path).map_err(settings_error)?;
        apply_patch(&mut config, patch);
        let settings = Settings::resolve(&config).map_err(settings_error)?;
        config.save(&path).map_err(settings_error)?;
        state.settings = settings;
        (state.memory, state.memory_notice) = load_memory(&self.paths);
        if state.settings.paused {
            self.cancel(&mut state);
        }
        drop(state);
        Ok(())
    }

    /// Gives a notice that every pause in typing would repeat while its cause lasts (a limit or
    /// a missing sign-in), unless the same notice was given in the last minute.
    fn notify_once(&self, notice: Notice) {
        {
            let mut last = self
                .last_limit_notice
                .lock()
                .unwrap_or_else(|poison| poison.into_inner());
            let repeated = last.as_ref().is_some_and(|(previous, at)| {
                *previous == notice && at.elapsed() < LIMIT_NOTICE_INTERVAL
            });
            if repeated {
                return;
            }
            // Tokio's clock, so that tests can move past the interval.
            *last = Some((notice.clone(), tokio::time::Instant::now()));
        }
        self.host.notify(notice);
    }

    /// Publish after checking the generation, while its state guard is still held.
    fn publish_preparation_notices(&self, notices: Vec<PreparationNotice>) {
        for notice in notices {
            match notice {
                PreparationNotice::Immediate(notice) => self.host.notify(notice),
                PreparationNotice::Throttled(notice) => self.notify_once(notice),
            }
        }
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
    }

    /// Stops the current task and hides what is shown. At most one task exists at a time, so
    /// at most one request is ever in flight.
    fn cancel(&self, state: &mut State) {
        state.generation += 1;
        state.suggestion = None;
        if std::mem::take(&mut state.in_flight) {
            log::info!("prediction cancelled");
        }
        if let Some(task) = state.task.take() {
            task.abort();
        }
        if state.visible {
            state.visible = false;
            self.host.hide();
        }
    }

    /// Locks the state if `generation` is still current.
    fn current(&self, generation: u64) -> Option<MutexGuard<'_, State>> {
        let state = self.lock();
        (state.generation == generation).then_some(state)
    }

    fn report_skip(&self, generation: u64) {
        if let Some(_state) = self.current(generation) {
            self.host.prediction_skipped();
        }
    }

    async fn capture<T: Send + 'static>(
        &self,
        read: impl FnOnce(Arc<dyn PlatformHost>) -> T + Send + 'static,
    ) -> Option<T> {
        // Keep the capture worker available to the newest input even when an old task is cancelled.
        let permit = self.capture_lock.clone().lock_owned().await;
        let host = self.host.clone();
        tokio::task::spawn_blocking(move || {
            let _permit = permit;
            read(host)
        })
        .await
        .ok()
    }

    async fn predict(self: Arc<Self>, generation: u64) {
        let Some((settings, memory)) = self.current(generation).map(|mut state| {
            if std::mem::take(&mut state.memory_notice) {
                self.host.notify(Notice::SensitiveTextProtected);
            }
            (state.settings.clone(), state.memory.clone())
        }) else {
            return;
        };
        let idle_delay = Duration::from_secs(1);
        let retry_at = tokio::time::Instant::now() + idle_delay;
        let preflight = self.capture(|host| host.capture_preflight()).await;
        let (read, lookup_started) = match preflight {
            Some(PreflightCapture::Ready(snapshot)) => {
                {
                    // Preparing reads secrets through the host, which can block on the OS (a
                    // Keychain prompt on a Mac). The state lock is not held meanwhile, or the
                    // shell's own thread would wait on it as well.
                    if self.current(generation).is_none() {
                        return;
                    }
                    // Defer notices about requests that cannot be sent until after the pause.
                    let mut notices = Vec::new();
                    let prepared =
                        self.prepare(&settings, None, snapshot.clone(), true, &mut notices);
                    let Some(_state) = self.current(generation) else {
                        return;
                    };
                    self.publish_preparation_notices(notices);
                    if let Prepared::Skip = prepared {
                        self.host.prediction_skipped();
                        return;
                    }
                    self.host.prediction_scheduled();
                }
                tokio::time::sleep(idle_delay).await;
                let started = Instant::now();
                (
                    self.capture(move |host| host.capture_after_idle(&snapshot))
                        .await,
                    started,
                )
            }
            Some(PreflightCapture::Retry(retry)) => {
                tokio::time::sleep_until(retry_at).await;
                if self.current(generation).is_none() {
                    return;
                }
                let started = Instant::now();
                (self.capture(move |_| retry()).await, started)
            }
            Some(PreflightCapture::Unavailable) | None => {
                self.report_skip(generation);
                return;
            }
        };

        let Some(mut snapshot) = read.flatten() else {
            self.report_skip(generation);
            return;
        };
        let model = (
            settings.provider,
            settings.base_url.clone(),
            settings.model.clone(),
        );
        let Some(image_support) = self
            .current(generation)
            .map(|state| state.image_support.get(&model))
        else {
            return;
        };
        if image_support == Some(false) {
            snapshot.image = None;
        }
        let anchor = Anchor {
            caret: snapshot.caret,
        };
        let direction = snapshot.direction;
        let mut notices = Vec::new();
        let prepared = self.prepare(&settings, memory.as_deref(), snapshot, false, &mut notices);

        let lookup_ms = lookup_started.elapsed().as_millis();
        let mut request = {
            let Some(mut state) = self.current(generation) else {
                return;
            };
            self.publish_preparation_notices(notices);
            let Prepared::Ready(request) = prepared else {
                self.host.prediction_skipped();
                return;
            };
            if !self.host.capture_is_current() {
                self.host.prediction_skipped();
                return;
            }
            state.visible = true;
            state.in_flight = true;
            log::info!("prediction requested");
            self.host.show_pending(anchor);
            request
        };
        let sent_at = Instant::now();
        let result = self.send(&mut request).await;
        let result = match result {
            // A model that the connection check found to take images is not asked again.
            Err(error) if error.rejects_image_input() && image_support.is_none() => {
                if let Some(body) = without_window_image(request.provider, &request.body) {
                    {
                        let Some(mut state) = self.current(generation) else {
                            return;
                        };
                        state.image_support.remember(model, false);
                    }
                    log::info!("model rejected image input; retrying prediction with text");
                    request.body = body;
                    self.send(&mut request).await
                } else {
                    Err(error)
                }
            }
            result => result,
        };
        let Some(mut state) = self.current(generation) else {
            return;
        };
        state.in_flight = false;
        log::info!(
            "prediction timing context_lookup_ms={lookup_ms} api_elapsed_ms={}",
            sent_at.elapsed().as_millis()
        );
        match result {
            Ok(PredictionOutcome {
                candidate: Some(text),
                ..
            }) => {
                if let Ok(quoted) = serde_json::to_string(&text) {
                    log::info!(target: CONTENT_LOG_TARGET, "prediction {quoted}");
                }
                state.suggestion = Some(text.clone());
                self.host.show_suggestion(anchor, text, direction);
            }
            Ok(PredictionOutcome {
                truncated,
                interruption,
                ..
            }) => {
                log::info!(
                    "{}",
                    if truncated {
                        "API output token limit"
                    } else {
                        "no usable prediction"
                    }
                );
                state.visible = false;
                self.host.hide();
                drop(state);
                if truncated {
                    self.host.notify(Notice::OutputLimitReached);
                } else {
                    match interruption {
                        // The same cause repeats with every pause in typing, so say it once.
                        Some(Interruption::Filtered) => self.notify_once(Notice::ResponseFiltered),
                        Some(Interruption::Refused) => self.notify_once(Notice::ResponseRefused),
                        Some(Interruption::Stopped) => self.notify_once(Notice::ResponseStopped),
                        None => self.notify_once(Notice::NoCandidate),
                    }
                }
            }
            Err(error) => {
                log::info!("{error}");
                state.visible = false;
                self.host.hide();
                let limit = limit_notice(&error).map(|limit| match limit {
                    // A plan has no credit to run out of, only an allowance that resets.
                    Notice::CreditsExhausted if settings.provider == Provider::ChatGpt => {
                        Notice::UsageLimitReached
                    }
                    other => other,
                });
                drop(state);
                match limit {
                    Some(limit) => self.notify_once(limit),
                    None => self.host.notify(Notice::RequestFailed {
                        message: error.to_string(),
                    }),
                }
            }
        }
    }

    /// Sends the request. With a ChatGPT sign-in, the access token is fetched first (renewed
    /// when it is old), and a token that the API refuses is replaced once before giving up.
    ///
    /// The request asks the service for the JSON schema of the answer where the service takes
    /// one. A service that refuses it is asked once more without it, and not asked again with
    /// it during this run, so that the answer is read from the prompt's own JSON request.
    async fn send(&self, request: &mut PredictionRequest) -> Result<PredictionOutcome, SendError> {
        let key = schema_key(request);
        if self.lock().schema_refused.contains(&key) {
            if let Some(body) = without_response_schema(request.provider, &request.body) {
                request.body = body;
            }
        }
        match self.send_once(request).await {
            Err(error) if error.rejects_response_schema() => {
                let Some(body) = without_response_schema(request.provider, &request.body) else {
                    return Err(error);
                };
                log::info!("service refused the response schema; retrying without it");
                request.body = body;
                let result = self.send_once(request).await;
                // Only an answer shows that the schema was the cause.
                if result.is_ok() {
                    self.lock().schema_refused.insert(key);
                }
                result
            }
            result => result,
        }
    }

    async fn send_once(
        &self,
        request: &mut PredictionRequest,
    ) -> Result<PredictionOutcome, SendError> {
        if request.provider != Provider::ChatGpt {
            return self.transport.send(request).await;
        }
        let mut token = self
            .chatgpt
            .access_token(None)
            .await
            .map_err(chatgpt_auth_error)?;
        for attempt in 0..2 {
            request.api_key = Some(token.clone());
            let url = Url::parse(&request.endpoint)
                .map_err(|_| SendError::Refused("Invalid API endpoint.".into()))?;
            check_transport(&url, request.api_key.as_deref())?;
            match self.transport.send(request).await {
                Err(SendError::Status { code: 401, .. }) if attempt == 0 => {
                    token = self
                        .chatgpt
                        .access_token(Some(&token))
                        .await
                        .map_err(chatgpt_auth_error)?;
                }
                Err(SendError::Status { code: 401, .. }) => return Err(SendError::SignInRequired),
                result => return result,
            }
        }
        Err(SendError::SignInRequired)
    }

    /// Applies the trigger rules and the sensitive-data filter, and builds the request. When
    /// nothing should be sent it collects any notice for the current generation. In `preflight`,
    /// a missing sign-in or text that cannot be masked is [`Prepared::Later`] without a notice,
    /// because the check after the pause gives it.
    fn prepare(
        &self,
        settings: &Settings,
        memory: Option<&str>,
        snapshot: InputSnapshot,
        preflight: bool,
        notices: &mut Vec<PreparationNotice>,
    ) -> Prepared {
        let skip = if snapshot.has_selection {
            Some("a selection")
        } else if !inline_space(&snapshot.after, FOLLOWING_READ_LIMIT) {
            Some("text after the caret on the same line")
        } else if !snapshot.has_text() {
            Some("empty field")
        } else {
            None
        };
        if let Some(reason) = skip {
            log::info!("prediction skipped: {reason}");
            return Prepared::Skip;
        }
        let fail = |notices: &mut Vec<_>, message: String| {
            notices.push(PreparationNotice::Immediate(Notice::RequestFailed {
                message,
            }));
            Prepared::Skip
        };
        let endpoint = match api_endpoint(settings.provider, settings.base_url.as_deref()) {
            Ok(endpoint) => endpoint,
            Err(message) => return fail(notices, message),
        };
        let Ok(url) = Url::parse(&endpoint) else {
            return fail(notices, "Invalid API endpoint.".into());
        };
        let chatgpt = settings.provider == Provider::ChatGpt;
        let api_key = if chatgpt {
            // The token is fetched when the request is sent. Predicting in the background with
            // the user's plan needs their consent and a sign-in.
            if !settings.chatgpt_consent || !self.chatgpt.is_connected() {
                if preflight {
                    return Prepared::Later;
                }
                notices.push(PreparationNotice::Throttled(Notice::SignInRequired));
                return Prepared::Skip;
            }
            None
        } else if url.scheme() == "https" {
            match self.host.secret_get(endpoint.clone()) {
                Some(key) if !key.is_empty() => Some(key),
                _ => {
                    notices.push(PreparationNotice::Throttled(Notice::ApiKeyMissing));
                    return Prepared::Skip;
                }
            }
        } else {
            None
        };
        if !chatgpt {
            if let Err(error) = check_transport(&url, api_key.as_deref()) {
                return fail(notices, error.to_string());
            }
        }

        let image = snapshot.image.and_then(|image| {
            let encode = |jpeg: &[u8]| base64::engine::general_purpose::STANDARD.encode(jpeg);
            match protect_window_image(&image) {
                ImageProtection::Safe => Some(encode(&image.jpeg)),
                ImageProtection::Redacted(jpeg) => {
                    notices.push(PreparationNotice::Immediate(Notice::SensitiveImageRedacted));
                    Some(encode(&jpeg))
                }
                // Without OCR the image cannot be checked, so it is not sent.
                ImageProtection::Omitted => None,
                ImageProtection::SensitiveOmitted => {
                    notices.push(PreparationNotice::Immediate(Notice::SensitiveImageOmitted));
                    None
                }
            }
        });

        if !preflight {
            log::info!(
                "window image {}",
                if image.is_some() {
                    "attached"
                } else {
                    "unavailable"
                }
            );
        }
        let built = match build_prediction(&json!({
            "context": snapshot.before,
            "following": snapshot.after,
            "suggested_max_chars": snapshot.suggested_max_chars,
            "memory": memory,
            "window_image": image,
            "model": settings.model,
            "endpoint": endpoint,
            "provider": settings.provider.name(),
            "system_prompt": settings.system_prompt,
            "log_to_console": !preflight && log::log_enabled!(target: CONTENT_LOG_TARGET, log::Level::Info),
            "local_datetime": chrono::Local::now().format("%Y-%m-%dT%H:%M:%S%:z").to_string(),
        })) {
            Ok(built) => built,
            Err(message) => return fail(notices, message),
        };
        let blocked = built.get("error").is_some_and(|error| !error.is_null());
        if blocked && preflight {
            return Prepared::Later;
        }
        if built["sensitive"] == true && !preflight {
            notices.push(PreparationNotice::Immediate(if blocked {
                Notice::SensitiveTextBlocked
            } else {
                Notice::SensitiveTextProtected
            }));
        }
        if blocked {
            return Prepared::Skip;
        }
        if let Some(input) = built["logged_input"].as_str() {
            log::info!(target: CONTENT_LOG_TARGET, "input {input}");
        }
        let Some(body) = built["body"].as_str() else {
            return Prepared::Skip;
        };
        Prepared::Ready(PredictionRequest {
            provider: settings.provider,
            endpoint,
            body: body.to_owned(),
            api_key,
            context: snapshot.before,
        })
    }
}

/// What [`Engine::prepare`] decided.
enum Prepared {
    /// The request to send.
    Ready(PredictionRequest),
    /// Nothing is sent; a separate notice may explain why.
    Skip,
    /// Nothing will be sent, but only the check after the pause gives the notice.
    Later,
}

enum PreparationNotice {
    Immediate(Notice),
    Throttled(Notice),
}

fn chatgpt_auth_error(error: AuthError) -> SendError {
    match error {
        AuthError::SignedOut | AuthError::Expired => SendError::SignInRequired,
        AuthError::Failed(message) => SendError::Network(message),
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        if let Some(task) = self.lock().task.take() {
            task.abort();
        }
        let runtime = self
            .owned_runtime
            .get_mut()
            .unwrap_or_else(|poison| poison.into_inner())
            .take();
        if let Some(runtime) = runtime {
            // The last reference may be dropped on a runtime thread, where blocking is not allowed.
            runtime.shutdown_background();
        }
    }
}

/// Whether a failed request means a rate limit or used-up credit, from the status and the
/// service's own message. Credit and quota wording is looked for in English, which is what these
/// services answer in; a 429 without it is a rate limit.
fn limit_notice(error: &SendError) -> Option<Notice> {
    let (code, message) = match error {
        SendError::SignInRequired => return Some(Notice::SignInRequired),
        SendError::TimedOut => return Some(Notice::RequestTimedOut),
        // The Responses API reports a used-up allowance inside the stream, by a code.
        SendError::Failed { code, message } => {
            let text = format!(
                "{} {}",
                code.as_deref().unwrap_or_default(),
                message.as_deref().unwrap_or_default()
            )
            .to_lowercase();
            let says = |words: &[&str]| words.iter().any(|word| text.contains(word));
            return if says(&["usage_limit", "usage limit", "quota"]) {
                Some(Notice::UsageLimitReached)
            } else if says(&["rate_limit", "rate limit"]) {
                Some(Notice::RateLimited)
            } else if says(&[
                "unauthorized",
                "invalid_token",
                "token_expired",
                "not_signed_in",
            ]) {
                Some(Notice::SignInRequired)
            } else {
                None
            };
        }
        SendError::Status { code, message } => (code, message),
        _ => return None,
    };
    let message = message.as_deref().unwrap_or_default().to_lowercase();
    let says = |words: &[&str]| words.iter().any(|word| message.contains(word));
    match code {
        402 => Some(Notice::CreditsExhausted),
        // Services differ: OpenAI answers 429 when the quota is gone, Anthropic answers 400 when
        // the credit balance is too low, and others use 403.
        429 if says(&[
            "quota",
            "billing",
            "credit",
            "balance",
            "insufficient",
            "spending limit",
        ]) =>
        {
            Some(Notice::CreditsExhausted)
        }
        429 => Some(Notice::RateLimited),
        400 | 403
            if says(&[
                "credit balance",
                "credits",
                "insufficient",
                "billing",
                "spending limit",
                "out of credit",
            ]) =>
        {
            Some(Notice::CreditsExhausted)
        }
        _ => None,
    }
}

/// Which service and model a request goes to, for remembering what the service refused.
fn schema_key(request: &PredictionRequest) -> (Provider, String, String) {
    let model = serde_json::from_str::<serde_json::Value>(&request.body)
        .ok()
        .and_then(|body| body.get("model")?.as_str().map(str::to_owned))
        .unwrap_or_default();
    (request.provider, request.endpoint.clone(), model)
}

fn settings_error(message: String) -> TsuzukiError {
    TsuzukiError::Settings { message }
}

fn load_settings(paths: &AppPaths) -> Result<Settings, TsuzukiError> {
    let config = ConfigFile::load(&paths.config_file()).map_err(settings_error)?;
    Settings::resolve(&config).map_err(settings_error)
}

/// The usable, redacted part of `MEMORY.md` (None when it is missing, empty, unreadable, or not
/// safely redactable), and whether it held sensitive text.
/// A small JPEG, as base64, for asking a model whether it takes images.
fn test_image() -> String {
    let mut jpeg = Vec::new();
    // An 8 x 8 grey square. Encoding such a bitmap cannot fail.
    let _ = image::codecs::jpeg::JpegEncoder::new(&mut jpeg).encode(
        &[128; 8 * 8 * 3],
        8,
        8,
        image::ExtendedColorType::Rgb8,
    );
    base64::engine::general_purpose::STANDARD.encode(jpeg)
}

fn load_memory(paths: &AppPaths) -> (Option<String>, bool) {
    get_memory(&paths.memory_file()).unwrap_or((None, false))
}

fn apply_patch(config: &mut ConfigFile, patch: SettingsPatch) {
    let text = |value: String| (!value.trim().is_empty()).then_some(value);
    if let Some(provider) = patch.provider {
        config.provider = Some(provider.name().to_owned());
    }
    let provider =
        Provider::parse_or_default(config.provider.as_deref()).unwrap_or(Provider::DEFAULT);
    let endpoint = match provider {
        Provider::OpenAi => &mut config.openai,
        Provider::Anthropic => &mut config.anthropic,
        Provider::ChatGpt => &mut config.chatgpt,
    };
    if let Some(base_url) = patch.base_url {
        // The ChatGPT token goes only to OpenAI's own address.
        endpoint.base_url = text(base_url).filter(|_| provider != Provider::ChatGpt);
    }
    if let Some(model) = patch.model {
        endpoint.model = text(model);
    }
    let options = &mut config.options;
    options.paused = patch.paused.or(options.paused);
    if let Some(system_prompt) = patch.system_prompt {
        config.system_prompt = text(system_prompt);
    }
    config.welcomed = patch.welcomed.or(config.welcomed);
    options.chatgpt_consent = patch.chatgpt_consent.or(options.chatgpt_consent);
}

#[cfg(test)]
mod mock_api_tests;
#[cfg(test)]
pub(crate) mod tests;
