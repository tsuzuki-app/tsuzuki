//! The boundary between the core and an OS shell. The types use only owned structs, enums,
//! `Result`, and `Arc<dyn PlatformHost>` so that UniFFI can expose them to Swift later.

/// A rectangle in physical screen pixels.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TextDirection {
    #[default]
    LeftToRight,
    RightToLeft,
    /// Vertical text whose lines run from right to left, as in vertical Japanese.
    TopToBottom,
}

/// Where the shell draws the pending indicator or the suggestion.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Anchor {
    /// The caret rectangle; its height is the line height.
    pub caret: Rect,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OcrWord {
    pub text: String,
    pub bounds: Rect,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OcrLine {
    pub text: String,
    pub words: Vec<OcrWord>,
}

/// A capture of the window that holds the input field.
#[derive(Clone, Debug, PartialEq)]
pub struct WindowImage {
    /// JPEG bytes, already scaled down by the shell.
    pub jpeg: Vec<u8>,
    /// The text that local OCR found, or None when OCR was unavailable or failed. Without OCR the
    /// image is never sent.
    pub ocr: Option<Vec<OcrLine>>,
    /// The angle of the recognized text in degrees, when OCR reports one. Rotated text has no safe
    /// rectangles to black out, so an image whose sensitive text is rotated is not sent.
    pub text_angle: Option<f32>,
}

/// The state of the focused input field when the core asks for it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct InputSnapshot {
    /// Up to 4000 UTF-16 code units before the caret.
    pub before: String,
    /// Up to 2000 UTF-16 code units after the caret.
    pub after: String,
    pub has_selection: bool,
    pub caret: Rect,
    pub direction: TextDirection,
    /// Approximate visible character capacity, when the platform can estimate it.
    pub suggested_max_chars: Option<u32>,
    pub image: Option<WindowImage>,
}

impl InputSnapshot {
    /// Whether the captured context contains anything beyond whitespace and empty editor markers.
    pub fn has_text(&self) -> bool {
        crate::text::has_editor_text(&self.before) || crate::text::has_editor_text(&self.after)
    }
}

/// Text to insert at the caret.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Insertion {
    pub text: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InsertResult {
    Inserted,
    Failed { message: String },
}

/// What the shell observed while monitoring the focused input.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ActivityKind {
    /// A key press or text change in the focused field.
    Input,
    /// The caret or selection moved without a text change.
    CaretMoved,
    /// Focus moved to another field or window.
    FocusChanged,
    /// The window title changed without a reported focus change.
    TitleChanged,
}

/// Something the shell should tell the user. Notices never include the sensitive text itself.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Notice {
    /// Sensitive text was replaced with `[redacted]` before sending.
    SensitiveTextProtected,
    /// Sensitive text could not be redacted safely, so nothing was sent.
    SensitiveTextBlocked,
    /// The window image showed sensitive text, so it was not sent.
    SensitiveImageOmitted,
    /// The window image showed sensitive text, which was blacked out before sending.
    SensitiveImageRedacted,
    /// The model answered, but no usable candidate was in the answer.
    NoCandidate,
    /// The model stopped at its output limit before giving a candidate.
    OutputLimitReached,
    /// The model's answer was stopped by the service's safety filter, so it gave no candidate.
    ResponseFiltered,
    /// The model declined to answer, so it gave no candidate.
    ResponseRefused,
    /// The model's answer ended in some other abnormal way (a tool call, an unknown reason), so
    /// it gave no candidate.
    ResponseStopped,
    /// The endpoint needs an API key that the secret store does not hold.
    ApiKeyMissing,
    /// The service is connected through a browser login (Sign in with ChatGPT), and the user is
    /// not signed in, or the service no longer accepts the saved sign-in.
    SignInRequired,
    /// The plan's usage allowance behind a browser login is used up, which waiting for a while
    /// (until the allowance resets) fixes.
    UsageLimitReached,
    /// The service refused the request because too many were made (HTTP 429, or a limit that
    /// resets after a while).
    RateLimited,
    /// The service refused the request because the credit, balance, or quota is used up, which
    /// waiting does not fix.
    CreditsExhausted,
    /// The service did not answer within the time limit.
    RequestTimedOut,
    /// The request could not be made or failed.
    RequestFailed { message: String },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HostError {
    Failed { message: String },
}

impl std::fmt::Display for HostError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Failed { message } => formatter.write_str(message),
        }
    }
}

impl std::error::Error for HostError {}

pub enum PreflightCapture {
    Ready(InputSnapshot),
    /// Reads input and optional image after the idle delay, only in the original context.
    Retry(Box<dyn FnOnce() -> Option<InputSnapshot> + Send>),
    Unavailable,
}

/// The capabilities an OS shell provides to the core.
///
/// The core calls these methods from its own worker threads, never from the shell's UI thread,
/// and may call them concurrently with the shell's own calls into [`crate::Engine`]. A shell that
/// must touch UI objects from a particular thread marshals the call there. The display methods
/// (`show_pending`, `show_suggestion`, `hide`) are called in order while the engine holds its
/// state lock, so an implementation must not call back into the `Engine` synchronously from
/// inside a callback; post the work to another thread instead.
pub trait PlatformHost: Send + Sync {
    /// Reads the focused input field. `want_image` asks for a window capture with OCR. Returns
    /// None when there is no usable field.
    fn capture(&self, want_image: bool) -> Option<InputSnapshot>;

    /// Reads the input before the idle delay. A shell can offer one guarded retry for a
    /// temporary failure.
    fn capture_preflight(self: std::sync::Arc<Self>) -> PreflightCapture {
        match self.capture(false) {
            Some(snapshot) => PreflightCapture::Ready(snapshot),
            None => PreflightCapture::Unavailable,
        }
    }

    /// Reads the input again before sending, with the preflight snapshot available for validation.
    fn capture_after_idle(&self, _initial: &InputSnapshot) -> Option<InputSnapshot> {
        self.capture(true)
    }

    /// Whether the final capture still belongs to the current input context.
    fn capture_is_current(&self) -> bool {
        true
    }
    /// Inserts text at the caret of the field that was captured.
    fn insert(&self, insertion: Insertion) -> InsertResult;
    /// Shows that a prediction is in progress.
    /// New input is being checked before the idle wait can start.
    fn prediction_checking(&self) {}

    /// Eligible input started the idle wait for a completion attempt.
    fn prediction_scheduled(&self) {}

    /// The current attempt ended before sending a completion request.
    fn prediction_skipped(&self) {}

    fn show_pending(&self, anchor: Anchor);
    /// Shows a suggestion next to the caret.
    fn show_suggestion(&self, anchor: Anchor, text: String, direction: TextDirection);
    /// Hides the pending indicator or the suggestion.
    fn hide(&self);
    fn notify(&self, notice: Notice);
    /// Reads a secret, such as an API key, from the OS secret store.
    fn secret_get(&self, key: String) -> Option<String>;
    fn secret_set(&self, key: String, value: String) -> Result<(), HostError>;
    /// Deletes a secret. Deleting one that does not exist succeeds. A shell that cannot delete
    /// leaves the default, which overwrites the secret with nothing (an empty secret reads as
    /// missing).
    fn secret_delete(&self, key: String) -> Result<(), HostError> {
        self.secret_set(key, String::new())
    }
}
