//! The UniFFI boundary between the Rust core and the Swift shell.
//!
//! Swift implements [`HostCallbacks`]; this crate adapts it to the core's `PlatformHost` and
//! exposes the engine's entry points. The shell may attach a window image to a capture; the
//! core sends it only with OCR results, which it uses to keep sensitive text out.

use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Instant;

use tsuzuki_core as core;
use tsuzuki_core::settings_page::assets::{asset, CONTENT_SECURITY_POLICY};
use tsuzuki_core::settings_page::backend::{PageBackend, Shell};
use tsuzuki_core::settings_page::ipc;
use tsuzuki_core::status::{filter_action, HeldBack, MaskBadge, Tracker, TrayStatus, TrayTexts};

uniffi::setup_scaffolding!();

#[derive(Clone, Copy, Debug, Default, uniffi::Record)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

/// Why completion is held back in the frontmost window for privacy.
#[derive(Clone, Copy, Debug, uniffi::Enum)]
pub enum FocusHold {
    PasswordManager,
    PrivateWindow,
    PasswordField,
    SensitiveSite,
}

impl From<FocusHold> for HeldBack {
    fn from(hold: FocusHold) -> Self {
        match hold {
            FocusHold::PasswordManager => HeldBack::PasswordManager,
            FocusHold::PrivateWindow => HeldBack::PrivateWindow,
            FocusHold::PasswordField => HeldBack::PasswordField,
            FocusHold::SensitiveSite => HeldBack::SensitiveSite,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, uniffi::Enum)]
pub enum TextDirection {
    #[default]
    LeftToRight,
    RightToLeft,
    TopToBottom,
}

#[derive(Clone, Debug, Default, uniffi::Record)]
pub struct InputSnapshot {
    pub before: String,
    pub after: String,
    pub has_selection: bool,
    pub caret: Rect,
    pub direction: TextDirection,
    pub suggested_max_chars: Option<u32>,
    pub image: Option<WindowImage>,
}

/// A capture of the window that holds the input field.
#[derive(Clone, Debug, uniffi::Record)]
pub struct WindowImage {
    /// JPEG bytes, already scaled down by the shell.
    pub jpeg: Vec<u8>,
    /// The text that local OCR found, or None when there was no OCR. Without OCR the core does
    /// not send the image.
    pub ocr: Option<Vec<OcrLine>>,
    /// The angle of the recognized text in degrees, when OCR reports one.
    pub text_angle: Option<f32>,
}

#[derive(Clone, Debug, uniffi::Record)]
pub struct OcrLine {
    pub text: String,
    pub words: Vec<OcrWord>,
}

#[derive(Clone, Debug, uniffi::Record)]
pub struct OcrWord {
    pub text: String,
    /// In the image's pixels, from its top-left corner.
    pub bounds: Rect,
}

#[derive(Clone, Copy, Debug, uniffi::Enum)]
pub enum ActivityKind {
    Input,
    CaretMoved,
    FocusChanged,
}

#[derive(Clone, Debug, uniffi::Enum)]
pub enum InsertResult {
    Inserted,
    Failed { message: String },
}

#[derive(Clone, Debug, uniffi::Enum)]
pub enum Notice {
    SensitiveTextProtected,
    SensitiveTextBlocked,
    SensitiveImageOmitted,
    SensitiveImageRedacted,
    NoCandidate,
    OutputLimitReached,
    ResponseFiltered,
    ResponseRefused,
    ResponseStopped,
    ApiKeyMissing,
    SignInRequired,
    UsageLimitReached,
    RateLimited,
    CreditsExhausted,
    RequestTimedOut,
    RequestFailed { message: String },
}

/// What the menu bar icon shows.
#[derive(Clone, Debug, uniffi::Record)]
pub struct StatusView {
    /// The three dots' colors, as `0xRRGGBB`.
    pub colors: Vec<u32>,
    pub tooltip: String,
    /// How long the check for the sensitive information filter stays, in milliseconds; 0 when
    /// there is none.
    pub badge_ms: u32,
    /// Whether a password manager, a private window or a password field holds completion back,
    /// which keeps the check shown for as long as it lasts.
    pub held: bool,
    pub paused: bool,
}

/// The texts of the menu items that have translations.
#[derive(Clone, Debug, uniffi::Record)]
pub struct MenuTexts {
    pub pause: String,
    pub resume: String,
    pub quit: String,
    pub welcome: String,
    /// The menu line that shows the app's version; `{version}` stands for the number.
    pub version: String,
    pub report_problem: String,
}

/// Whether a page address is on a finance, account or government site, where completion stays off.
#[uniffi::export]
pub fn is_sensitive_site(address: String) -> bool {
    core::sites::is_sensitive_site(&address)
}

/// The address of the feedback form for a language, with the app's version filled in.
#[uniffi::export]
pub fn feedback_url(language: String, version: String) -> String {
    core::Language::from_tag(&language).feedback_url(&version)
}

#[uniffi::export]
pub fn menu_texts(language: String) -> MenuTexts {
    let language = core::Language::from_tag(&language);
    MenuTexts {
        pause: language.text("pause").to_owned(),
        resume: language.text("resume").to_owned(),
        quit: language.text("quit").to_owned(),
        welcome: language.text("welcome").to_owned(),
        version: language.text("version").to_owned(),
        report_problem: language.text("reportProblem").to_owned(),
    }
}

/// A text of the core's locale data (the notification cards use it), in the given language. As in
/// the pages, `<key>Mac` is used where the text differs on a Mac.
#[uniffi::export]
pub fn locale_text(language: String, key: String) -> String {
    let language = core::Language::from_tag(&language);
    let mac_key = format!("{key}Mac");
    let mac = language.text(&mac_key);
    // A missing text comes back as its key.
    if mac == mac_key {
        language.text(&key)
    } else {
        mac
    }
}

/// The status rules shared with Windows, and the mask badge.
struct Status {
    tracker: Tracker,
    badge: MaskBadge,
}

type SharedStatus = Arc<Mutex<Status>>;

fn lock(status: &SharedStatus) -> MutexGuard<'_, Status> {
    status.lock().unwrap_or_else(|poison| poison.into_inner())
}

#[derive(Debug, uniffi::Error)]
pub enum TsuzukiError {
    Failed { message: String },
}

impl std::fmt::Display for TsuzukiError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Failed { message } => formatter.write_str(message),
        }
    }
}

impl std::error::Error for TsuzukiError {}

/// What the Swift shell provides. The core calls these from its own worker threads, so the
/// implementation must hop to the main thread for any AppKit work and must not call back into
/// [`Engine`] synchronously from `show_*` or `hide`.
#[uniffi::export(with_foreign)]
pub trait HostCallbacks: Send + Sync {
    /// Reads the focused input field. `want_image` asks for a capture of its window too.
    fn capture(&self, want_image: bool) -> Option<InputSnapshot>;
    fn insert(&self, text: String) -> InsertResult;
    fn show_pending(&self, caret: Rect);
    fn show_suggestion(&self, caret: Rect, text: String, direction: TextDirection);
    fn hide(&self);
    fn notify(&self, notice: Notice);
    /// The status may have changed: read [`Engine::status`] again, later and on another call.
    fn status_changed(&self);
    fn secret_get(&self, key: String) -> Option<String>;
    /// Returns an error message, or None on success.
    fn secret_set(&self, key: String, value: String) -> Option<String>;
    fn secret_delete(&self, key: String) -> Option<String>;
}

struct HostAdapter {
    shell: Arc<dyn HostCallbacks>,
    status: SharedStatus,
}

impl HostAdapter {
    fn report(&self, change: impl FnOnce(&mut Status)) {
        change(&mut lock(&self.status));
        self.shell.status_changed();
    }
}

impl From<core::Rect> for Rect {
    fn from(r: core::Rect) -> Self {
        Self {
            x: r.x,
            y: r.y,
            width: r.width,
            height: r.height,
        }
    }
}

impl From<Rect> for core::Rect {
    fn from(r: Rect) -> Self {
        Self {
            x: r.x,
            y: r.y,
            width: r.width,
            height: r.height,
        }
    }
}

impl From<core::TextDirection> for TextDirection {
    fn from(d: core::TextDirection) -> Self {
        match d {
            core::TextDirection::LeftToRight => Self::LeftToRight,
            core::TextDirection::RightToLeft => Self::RightToLeft,
            core::TextDirection::TopToBottom => Self::TopToBottom,
        }
    }
}

impl From<TextDirection> for core::TextDirection {
    fn from(d: TextDirection) -> Self {
        match d {
            TextDirection::LeftToRight => Self::LeftToRight,
            TextDirection::RightToLeft => Self::RightToLeft,
            TextDirection::TopToBottom => Self::TopToBottom,
        }
    }
}

impl From<ActivityKind> for core::ActivityKind {
    fn from(k: ActivityKind) -> Self {
        match k {
            ActivityKind::Input => Self::Input,
            ActivityKind::CaretMoved => Self::CaretMoved,
            ActivityKind::FocusChanged => Self::FocusChanged,
        }
    }
}

impl From<core::Notice> for Notice {
    fn from(n: core::Notice) -> Self {
        match n {
            core::Notice::SensitiveTextProtected => Self::SensitiveTextProtected,
            core::Notice::SensitiveTextBlocked => Self::SensitiveTextBlocked,
            core::Notice::SensitiveImageOmitted => Self::SensitiveImageOmitted,
            core::Notice::SensitiveImageRedacted => Self::SensitiveImageRedacted,
            core::Notice::NoCandidate => Self::NoCandidate,
            core::Notice::OutputLimitReached => Self::OutputLimitReached,
            core::Notice::ResponseFiltered => Self::ResponseFiltered,
            core::Notice::ResponseRefused => Self::ResponseRefused,
            core::Notice::ResponseStopped => Self::ResponseStopped,
            core::Notice::ApiKeyMissing => Self::ApiKeyMissing,
            core::Notice::SignInRequired => Self::SignInRequired,
            core::Notice::UsageLimitReached => Self::UsageLimitReached,
            core::Notice::RateLimited => Self::RateLimited,
            core::Notice::CreditsExhausted => Self::CreditsExhausted,
            core::Notice::RequestTimedOut => Self::RequestTimedOut,
            core::Notice::RequestFailed { message } => Self::RequestFailed { message },
        }
    }
}

fn host_error(message: Option<String>) -> Result<(), core::HostError> {
    match message {
        None => Ok(()),
        Some(message) => Err(core::HostError::Failed { message }),
    }
}

impl core::PlatformHost for HostAdapter {
    fn capture(&self, want_image: bool) -> Option<core::InputSnapshot> {
        let s = self.shell.capture(want_image)?;
        Some(core::InputSnapshot {
            before: s.before,
            after: s.after,
            has_selection: s.has_selection,
            caret: s.caret.into(),
            direction: s.direction.into(),
            suggested_max_chars: s.suggested_max_chars,
            image: s.image.map(|image| core::WindowImage {
                jpeg: image.jpeg,
                ocr: image.ocr.map(|lines| {
                    lines
                        .into_iter()
                        .map(|line| core::OcrLine {
                            text: line.text,
                            words: line
                                .words
                                .into_iter()
                                .map(|word| core::OcrWord {
                                    text: word.text,
                                    bounds: word.bounds.into(),
                                })
                                .collect(),
                        })
                        .collect()
                }),
                text_angle: image.text_angle,
            }),
        })
    }

    fn insert(&self, insertion: core::Insertion) -> core::InsertResult {
        match self.shell.insert(insertion.text) {
            InsertResult::Inserted => core::InsertResult::Inserted,
            InsertResult::Failed { message } => core::InsertResult::Failed { message },
        }
    }

    fn prediction_checking(&self) {
        self.report(|status| status.tracker.prediction_checking());
    }

    fn prediction_scheduled(&self) {
        self.report(|status| status.tracker.prediction_scheduled());
    }

    fn prediction_skipped(&self) {
        self.report(|status| status.tracker.prediction_skipped());
    }

    fn show_pending(&self, anchor: core::Anchor) {
        self.report(|status| status.tracker.prediction_started());
        self.shell.show_pending(anchor.caret.into());
    }

    fn show_suggestion(&self, anchor: core::Anchor, text: String, direction: core::TextDirection) {
        self.report(|status| status.tracker.succeeded());
        self.shell
            .show_suggestion(anchor.caret.into(), text, direction.into());
    }

    fn hide(&self) {
        self.shell.hide();
    }

    fn notify(&self, notice: core::Notice) {
        self.report(|status| {
            status.tracker.notice(&notice);
            if let Some(action) = filter_action(&notice) {
                let time = chrono::Local::now().format("%H:%M").to_string();
                status.tracker.filtered(&time, action);
                status.badge.show(Instant::now());
            }
        });
        self.shell.notify(notice.into());
    }

    fn secret_get(&self, key: String) -> Option<String> {
        self.shell.secret_get(key)
    }

    fn secret_set(&self, key: String, value: String) -> Result<(), core::HostError> {
        host_error(self.shell.secret_set(key, value))
    }

    fn secret_delete(&self, key: String) -> Result<(), core::HostError> {
        host_error(self.shell.secret_delete(key))
    }
}

#[derive(uniffi::Object)]
pub struct Engine {
    inner: Arc<core::Engine>,
    status: SharedStatus,
    host: Arc<dyn HostCallbacks>,
}

#[uniffi::export]
impl Engine {
    /// Starts the engine with the standard macOS folders. `config.toml` sits in
    /// `~/Library/Application Support/Tsuzuki`, and the environment overrides still apply.
    #[uniffi::constructor]
    pub fn new(host: Arc<dyn HostCallbacks>) -> Result<Arc<Self>, TsuzukiError> {
        let paths = core::AppPaths::for_current_user().ok_or_else(|| TsuzukiError::Failed {
            message: "The user folders could not be found.".to_owned(),
        })?;
        let status = Arc::new(Mutex::new(Status {
            tracker: Tracker::new(false),
            badge: MaskBadge::default(),
        }));
        let adapter = HostAdapter {
            shell: host.clone(),
            status: status.clone(),
        };
        let inner =
            core::Engine::new(paths, Arc::new(adapter)).map_err(|error| TsuzukiError::Failed {
                message: error.to_string(),
            })?;
        lock(&status).tracker.set_paused(inner.settings().paused);
        Ok(Arc::new(Self {
            inner,
            status,
            host,
        }))
    }

    /// The page of the first-run guide: `callbacks` does what only the
    /// shell can, `language` is a BCP 47 tag.
    pub fn open_page(&self, callbacks: Arc<dyn PageCallbacks>, language: String) -> Arc<Page> {
        let shell = Arc::new(PageShell {
            host: self.host.clone(),
            page: callbacks,
            status: self.status.clone(),
        });
        let backend = PageBackend {
            engine: self.inner.clone(),
            paths: core::AppPaths::for_current_user().unwrap_or_else(|| core::AppPaths {
                config_dir: Default::default(),
                data_dir: Default::default(),
            }),
            shell,
            language: core::Language::from_tag(&language),
            login: Default::default(),
        };
        Arc::new(Page {
            backend: Arc::new(backend),
        })
    }

    /// What the menu bar icon shows now, with the tooltip in `language` (a BCP 47 tag).
    pub fn status(&self, language: String) -> StatusView {
        let texts = TrayTexts::for_language(core::Language::from_tag(&language));
        let paused = self.inner.settings().paused;
        let mut status = lock(&self.status);
        let now = Instant::now();
        status.badge.expire(now);
        // The eligibility check runs on every keystroke. Keep the active dots during this
        // transition so they don't flash gray even though the editor still has focus.
        let icon_status = match status.tracker.status() {
            TrayStatus::WaitingForPrediction => TrayStatus::Active,
            status => status,
        };
        StatusView {
            colors: icon_status.dot_colors().to_vec(),
            tooltip: status.tracker.tooltip(&texts),
            badge_ms: status
                .badge
                .remaining(now)
                .map_or(0, |rest| rest.as_millis().max(1) as u32),
            held: status.tracker.held_back().is_some(),
            paused,
        }
    }

    /// Whether the first-run guide was finished.
    pub fn welcomed(&self) -> bool {
        self.inner.settings().welcomed
    }

    /// Pauses or resumes completion; the choice is saved.
    pub fn set_paused(&self, paused: bool) -> Result<(), TsuzukiError> {
        self.inner
            .update_settings(core::SettingsPatch {
                paused: Some(paused),
                ..core::SettingsPatch::default()
            })
            .map_err(|error| TsuzukiError::Failed {
                message: error.to_string(),
            })?;
        lock(&self.status).tracker.set_paused(paused);
        Ok(())
    }

    /// Focus moved: `has_field` says whether it is now in a field that can be completed, and
    /// `held` why completion is held back there for privacy, if it is.
    pub fn focus_status(&self, has_field: bool, held: Option<FocusHold>) {
        let mut status = lock(&self.status);
        status.tracker.focus_changed();
        let revision = status.tracker.focus_revision();
        status.tracker.set_field_focused(revision, has_field);
        status
            .tracker
            .set_held_back(revision, held.map(HeldBack::from));
    }

    /// Whether the keyboard was used after the mouse.
    pub fn keyboard_status(&self, keyboard_last: bool) {
        lock(&self.status).tracker.set_keyboard_last(keyboard_last);
    }

    pub fn activity(&self, kind: ActivityKind) {
        self.inner.activity(kind.into());
    }

    /// Returns the suggestion text only when the shell reports successful insertion.
    pub fn accept(&self) -> Option<String> {
        self.inner.accept().map(|insertion| insertion.text)
    }

    pub fn dismiss(&self) {
        self.inner.dismiss();
    }

    /// The path of `MEMORY.md`, the user's notes sent as fixed context with every prediction.
    pub fn memory_path(&self) -> String {
        self.inner.memory_file().to_string_lossy().into_owned()
    }

    /// Reads `MEMORY.md` again after the user edited it.
    pub fn reload_memory(&self) {
        self.inner.reload_memory();
    }

    /// Whether a ChatGPT sign-in is saved in the host's secret store.
    pub fn chatgpt_connected(&self) -> bool {
        self.inner.chatgpt_connected()
    }

    /// Starts "Sign in with ChatGPT". `callbacks.open_url` must open the address in the browser
    /// and return None, or an error message (nothing is started then). `callbacks.finished` is
    /// called exactly once, on an engine thread, with None on success or an error message. The
    /// returned handle cancels the login.
    pub fn chatgpt_login(
        &self,
        callbacks: Arc<dyn LoginCallbacks>,
    ) -> Result<Arc<LoginHandle>, TsuzukiError> {
        let opener = callbacks.clone();
        let status = self.status.clone();
        let handle = self
            .inner
            .browser_login(
                "chatgpt",
                move |url| match opener.open_url(url.to_owned()) {
                    None => Ok(()),
                    Some(message) => Err(message),
                },
                move |outcome| {
                    if outcome.is_ok() {
                        lock(&status).tracker.chatgpt_verified();
                    }
                    callbacks.finished(outcome.err())
                },
            )
            .map_err(|message| TsuzukiError::Failed { message })?;
        Ok(Arc::new(LoginHandle { inner: handle }))
    }

    /// Signs out of ChatGPT and clears the consent. `done` gets None on success or an error
    /// message, on an engine thread.
    pub fn chatgpt_disconnect(&self, done: Arc<dyn DoneCallback>) {
        self.inner
            .chatgpt_disconnect(move |outcome| done.finished(outcome.err()));
    }

    /// Selects ChatGPT as the provider. `consent` records that the user agreed to background
    /// predictions with their ChatGPT plan; the shell must ask first and pass true only after
    /// an explicit yes.
    pub fn use_chatgpt(&self, consent: bool) -> Result<(), TsuzukiError> {
        self.inner
            .update_settings(core::SettingsPatch {
                provider: Some(core::Provider::ChatGpt),
                chatgpt_consent: Some(consent),
                ..core::SettingsPatch::default()
            })
            .map_err(|error| TsuzukiError::Failed {
                message: error.to_string(),
            })
    }
}

/// Opens the sign-in page and hears the end of a browser login.
#[uniffi::export(with_foreign)]
pub trait LoginCallbacks: Send + Sync {
    /// Opens the address in the user's browser. Returns an error message, or None on success.
    fn open_url(&self, url: String) -> Option<String>;
    /// The login ended: None on success, otherwise the reason.
    fn finished(&self, error: Option<String>);
}

#[uniffi::export(with_foreign)]
pub trait DoneCallback: Send + Sync {
    fn finished(&self, error: Option<String>);
}

#[derive(uniffi::Object)]
pub struct LoginHandle {
    inner: core::LoginHandle,
}

#[uniffi::export]
impl LoginHandle {
    pub fn cancel(&self) {
        self.inner.cancel();
    }
}

/// What the page's backend asks of the shell besides secrets (which go through
/// [`HostCallbacks`]). Called from any thread.
#[uniffi::export(with_foreign)]
pub trait PageCallbacks: Send + Sync {
    fn autostart_enabled(&self) -> bool;
    /// Returns an error message, or None on success.
    fn set_autostart(&self, enabled: bool) -> Option<String>;
    fn open_url(&self, url: String) -> Option<String>;
    /// Closes the page's window, later, on the main thread.
    fn close_window(&self);
    /// Closes the page's window and opens the first-run guide.
    fn open_welcome(&self);
    /// What only this Mac has, as JSON for the page's state (`"platform"`).
    fn platform_state(&self) -> String;
    /// A command from the page that only this Mac has. Returns a JSON value, or an error
    /// message.
    fn platform_action(&self, name: String, args_json: String) -> Result<String, TsuzukiError>;
}

struct PageShell {
    host: Arc<dyn HostCallbacks>,
    page: Arc<dyn PageCallbacks>,
    status: SharedStatus,
}

fn error_text(message: Option<String>) -> Result<(), String> {
    message.map_or(Ok(()), Err)
}

impl Shell for PageShell {
    fn secret_exists(&self, endpoint: &str) -> bool {
        self.host
            .secret_get(endpoint.to_owned())
            .is_some_and(|key| !key.is_empty())
    }

    fn secret_set(&self, endpoint: &str, key: &str) -> Result<(), String> {
        let key = key.trim();
        if key.is_empty() {
            return Err("Enter a non-empty API key.".to_owned());
        }
        error_text(self.host.secret_set(endpoint.to_owned(), key.to_owned()))
    }

    fn secret_delete(&self, endpoint: &str) -> Result<(), String> {
        error_text(self.host.secret_delete(endpoint.to_owned()))
    }

    fn autostart_enabled(&self) -> bool {
        self.page.autostart_enabled()
    }

    fn set_autostart(&self, enabled: bool) -> Result<(), String> {
        error_text(self.page.set_autostart(enabled))
    }

    fn open_url(&self, url: &str) -> Result<(), String> {
        error_text(self.page.open_url(url.to_owned()))
    }

    fn close_window(&self) -> Result<(), String> {
        self.page.close_window();
        Ok(())
    }

    fn settings_changed(&self) {
        self.host.status_changed();
    }

    fn chatgpt_verified(&self) {
        lock(&self.status).tracker.chatgpt_verified();
        self.host.status_changed();
    }

    fn connection_verified(&self) {
        lock(&self.status).tracker.connection_verified();
        self.host.status_changed();
    }

    fn needs_chatgpt_verification(&self) -> bool {
        lock(&self.status).tracker.needs_chatgpt_verification()
    }

    fn platform_state(&self) -> serde_json::Value {
        serde_json::from_str(&self.page.platform_state()).unwrap_or(serde_json::Value::Null)
    }

    fn platform_action(
        &self,
        name: &str,
        args: &serde_json::Value,
    ) -> Result<serde_json::Value, String> {
        self.page
            .platform_action(name.to_owned(), args.to_string())
            .map_err(|error| error.to_string())
            .and_then(|json| serde_json::from_str(&json).map_err(|error| error.to_string()))
    }
}

/// Receives the answers to the page's messages, from any thread.
#[uniffi::export(with_foreign)]
pub trait PageReply: Send + Sync {
    /// The JSON text for `window.tsuzukiReply`.
    fn reply(&self, json: String);
}

#[derive(uniffi::Object)]
pub struct Page {
    backend: Arc<PageBackend>,
}

#[uniffi::export]
impl Page {
    /// Handles one message from the page (`window.ipc.postMessage`). The answer comes through
    /// `reply`, at once or later.
    pub fn handle(&self, message: String, reply: Arc<dyn PageReply>) {
        let later = reply.clone();
        let later: ipc::Later = Arc::new(move |json| later.reply(json));
        if let Some(json) = ipc::handle_with(self.backend.as_ref(), &message, later) {
            reply.reply(json);
        }
    }

    /// Cancels a browser login that is waiting; call when the window closes.
    pub fn close(&self) {
        use tsuzuki_core::settings_page::ipc::Backend;
        self.backend.cancel_browser_login();
    }
}

#[derive(Clone, Debug, uniffi::Record)]
pub struct PageAsset {
    pub content_type: String,
    pub body: Vec<u8>,
}

/// A file of the page for a request path, or None.
#[uniffi::export]
pub fn page_asset(path: String) -> Option<PageAsset> {
    asset(&path).map(|(content_type, body)| PageAsset {
        content_type: content_type.to_owned(),
        body: body.as_bytes().to_vec(),
    })
}

/// The content security policy to serve with the page's files.
#[uniffi::export]
pub fn page_content_security_policy() -> String {
    CONTENT_SECURITY_POLICY.to_owned()
}

#[cfg(test)]
mod locale_tests {
    use super::locale_text;

    #[test]
    fn a_text_that_differs_on_a_mac_is_preferred() {
        let text = |key: &str| locale_text("ja".to_owned(), key.to_owned());
        assert!(text("apiKeyMissing").contains("メニューバー"));
        assert!(text("signInRequired").contains("メニューバー"));
        assert_eq!(text("pause"), "補完を一時停止");
    }
}

#[uniffi::export]
pub fn suggestion_budget_sample(before: String) -> String {
    core::suggestion_budget_sample(&before).into()
}

#[uniffi::export]
pub fn estimate_suggestion_budget(width: f64, sample_width: f64, sample_chars: u32) -> Option<u32> {
    core::estimate_suggestion_budget(width, sample_width, sample_chars)
}
