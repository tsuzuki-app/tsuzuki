//! What the app's status icon (the Windows tray, the macOS menu bar) says: running, paused, or
//! in trouble, and whether the sensitive information filter has just masked something or kept a
//! request or image back.

use crate::{Language, Notice};
use std::time::{Duration, Instant};

/// The three dots' colors when the app is active (#548BDF, #51B6DB, #49C5A6), as `0xRRGGBB`.
pub const DOT_COLORS: [u32; 3] = [0x548BDF, 0x51B6DB, 0x49C5A6];

/// The longest tooltip, in UTF-16 code units, that the tray icon can show.
pub const TOOLTIP_LIMIT: usize = 127;

/// Cuts text to `limit` UTF-16 code units without splitting a character or a surrogate pair.
/// Line breaks stay; other control characters are dropped.
pub fn fit_units(text: &str, limit: usize) -> String {
    let mut units = 0;
    let mut fitted = String::new();
    for character in text
        .chars()
        .filter(|&character| character == '\n' || !character.is_control())
    {
        units += character.len_utf16();
        if units > limit {
            break;
        }
        fitted.push(character);
    }
    fitted
}

/// What the filter did, when the notice says that it masked something, stopped the request, or
/// kept the window image back. Such a notice shows the check on the tray icon instead of a popup, because it
/// needs nothing from the user and comes often, false positives included.
pub fn filter_action(notice: &Notice) -> Option<FilterAction> {
    match notice {
        Notice::SensitiveTextProtected | Notice::SensitiveImageRedacted => {
            Some(FilterAction::Masked)
        }
        Notice::SensitiveTextBlocked => Some(FilterAction::NotSent),
        Notice::SensitiveImageOmitted => Some(FilterAction::ImageNotSent),
        _ => None,
    }
}

/// The state the tray icon shows. A pause wins over an error.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrayStatus {
    Active,
    WaitingForKey,
    WaitingForField,
    WaitingForPrediction,
    PredictionSkipped,
    Paused,
    Error,
}

impl TrayStatus {
    /// The three dots' colors as pixels (`0xRRGGBB`). The active icon keeps the blue-green dots;
    /// the others use one color, so that the state does not hang on the color alone (the tooltip
    /// says it too).
    pub fn dot_colors(self) -> [u32; 3] {
        match self {
            Self::Active => DOT_COLORS,
            Self::WaitingForKey
            | Self::WaitingForField
            | Self::WaitingForPrediction
            | Self::PredictionSkipped => [0x8A8F98; 3],
            Self::Paused => [0xD4B000; 3],
            Self::Error => [0xE34B4B; 3],
        }
    }
}

/// What the sensitive information filter did, which the tray icon marks with a check and the
/// tooltip names, instead of a popup.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FilterAction {
    /// It masked something and the request went on.
    Masked,
    /// It could not mask the text safely, so the request was not sent.
    NotSent,
    /// It found sensitive information in the window image, so the image was not sent.
    ImageNotSent,
}

/// A failure that the tray icon shows.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Failure {
    SignIn,
    UsageLimit,
    Credits,
    ApiKey,
    RateLimited,
    RequestFailed(String),
}

/// How many failures in a row that a retry may fix before the icon turns to the error state.
const TRANSIENT_LIMIT: u32 = 2;

/// The texts of the tooltip, in the display language.
#[derive(Clone, Debug)]
pub struct TrayTexts {
    pub active: String,
    pub waiting_for_key: String,
    pub waiting_for_field: String,
    pub waiting_for_prediction: String,
    pub prediction_skipped: String,
    pub paused: String,
    pub sign_in: String,
    pub usage_limit: String,
    pub credits: String,
    pub api_key: String,
    pub rate_limited: String,
    pub request_failed: String,
    /// The line about the latest masking. It never claims that the text is safe.
    pub masked: String,
    /// The line about the latest request that the filter stopped.
    pub not_sent: String,
    /// The line about the latest window image that the filter kept back.
    pub image_not_sent: String,
    /// The state while completion is held back in a password manager.
    pub password_manager: String,
    /// The state while completion is held back in a private browser window.
    pub private_window: String,
    /// The state while completion is held back in a password field.
    pub password_field: String,
    /// The state while completion is held back on a finance, account or government site.
    pub sensitive_site: String,
}

/// Why completion is held back in the focused window for privacy. The icon then carries the check
/// and the tooltip names the reason, unlike other windows without a field (a terminal, say).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HeldBack {
    PasswordManager,
    PrivateWindow,
    PasswordField,
    /// A site in [`crate::sites`].
    SensitiveSite,
}

/// The first line of a popup text, which names the problem; the rest tells what to do.
pub fn first_line(text: &str) -> String {
    text.lines().next().unwrap_or_default().trim().to_owned()
}

/// Follows pauses, failures, and recoveries.
#[derive(Debug, Default)]
pub struct Tracker {
    paused: bool,
    field_focused: bool,
    keyboard_last: bool,
    prediction_status: Option<TrayStatus>,
    focus_revision: u64,
    /// Why the focused window is held back for privacy, if it is.
    held_back: Option<HeldBack>,
    /// Failures in a row that a retry may fix (a rate limit, a failed request).
    transient: u32,
    shown: Option<Failure>,
    /// When the filter last masked something or stopped a request, as a local time of day
    /// (`HH:MM`), and which of the two it did.
    last_filtered: Option<(String, FilterAction)>,
}

impl Tracker {
    pub fn new(paused: bool) -> Self {
        Self {
            paused,
            field_focused: true,
            keyboard_last: true,
            ..Self::default()
        }
    }

    pub fn set_paused(&mut self, paused: bool) {
        self.paused = paused;
    }

    pub fn focus_changed(&mut self) {
        self.focus_revision = self.focus_revision.wrapping_add(1);
        self.field_focused = false;
        self.held_back = None;
        self.set_keyboard_last(false);
        self.prediction_started();
    }

    pub fn focus_revision(&self) -> u64 {
        self.focus_revision
    }

    pub fn set_field_focused(&mut self, revision: u64, focused: bool) {
        // A negative probe can predate a successful capture in the same focus revision.
        if self.focus_revision == revision && focused {
            self.field_focused = true;
        }
    }

    /// Records why the focus of `revision` is held back for privacy (None when it is not).
    pub fn set_held_back(&mut self, revision: u64, held_back: Option<HeldBack>) {
        if self.focus_revision == revision {
            self.held_back = held_back;
        }
    }

    /// Why the focused window is held back for privacy, while no field there is focused.
    pub fn held_back(&self) -> Option<HeldBack> {
        self.held_back.filter(|_| !self.field_focused)
    }

    pub fn set_keyboard_last(&mut self, keyboard_last: bool) {
        self.keyboard_last = keyboard_last;
    }

    pub fn prediction_checking(&mut self) {
        if self.prediction_status != Some(TrayStatus::PredictionSkipped) {
            self.prediction_status = Some(TrayStatus::WaitingForPrediction);
        }
    }

    pub fn prediction_scheduled(&mut self) {
        // Scheduling requires a successful capture of an editable field.
        self.field_focused = true;
        self.prediction_status = Some(TrayStatus::Active);
    }

    pub fn prediction_started(&mut self) {
        self.prediction_status = None;
    }

    pub fn prediction_skipped(&mut self) {
        self.prediction_status = Some(TrayStatus::PredictionSkipped);
    }

    /// A suggestion came, or the service answered without a usable one: the service works.
    pub fn succeeded(&mut self) {
        self.transient = 0;
        self.shown = None;
    }

    pub fn needs_chatgpt_verification(&self) -> bool {
        self.shown == Some(Failure::SignIn)
    }

    pub fn chatgpt_verified(&mut self) {
        if self.needs_chatgpt_verification() {
            self.succeeded();
        }
    }

    /// The user's connection check, with the settings they had just entered, got an answer from
    /// the service. Whatever problem the icon showed came from the old settings, so it goes.
    pub fn connection_verified(&mut self) {
        self.succeeded();
    }

    /// A notice from the core. Notices about sensitive text say nothing about the service.
    pub fn notice(&mut self, notice: &Notice) {
        match notice {
            Notice::SignInRequired => self.shown = Some(Failure::SignIn),
            Notice::UsageLimitReached => self.shown = Some(Failure::UsageLimit),
            Notice::CreditsExhausted => self.shown = Some(Failure::Credits),
            Notice::ApiKeyMissing => self.shown = Some(Failure::ApiKey),
            Notice::RateLimited => self.transient_failure(Failure::RateLimited),
            Notice::RequestTimedOut => {
                self.transient_failure(Failure::RequestFailed("The API request timed out.".into()));
            }
            Notice::RequestFailed { message } => {
                self.transient_failure(Failure::RequestFailed(message.clone()));
            }
            Notice::NoCandidate
            | Notice::OutputLimitReached
            | Notice::ResponseFiltered
            | Notice::ResponseRefused
            | Notice::ResponseStopped => self.succeeded(),
            Notice::SensitiveTextProtected
            | Notice::SensitiveTextBlocked
            | Notice::SensitiveImageOmitted
            | Notice::SensitiveImageRedacted => {}
        }
    }

    /// The filter acted at `time` (a local `HH:MM`). The status does not change; the tooltip
    /// gains a line that stays until the filter's next action replaces it.
    pub fn filtered(&mut self, time: &str, action: FilterAction) {
        self.last_filtered = Some((time.to_owned(), action));
    }

    /// One bad moment (a dropped connection, a short rate limit) does not flip the icon; the
    /// second failure in a row does. A problem already shown is not replaced before then.
    fn transient_failure(&mut self, failure: Failure) {
        self.transient += 1;
        if self.transient >= TRANSIENT_LIMIT {
            self.shown = Some(failure);
        }
    }

    pub fn status(&self) -> TrayStatus {
        if self.paused {
            TrayStatus::Paused
        } else if self.shown.is_some() {
            TrayStatus::Error
        } else if !self.field_focused {
            TrayStatus::WaitingForField
        } else if !self.keyboard_last {
            TrayStatus::WaitingForKey
        } else {
            self.prediction_status.unwrap_or(TrayStatus::Active)
        }
    }

    /// The tooltip: `Tsuzuki — <state>`.
    pub fn tooltip(&self, texts: &TrayTexts) -> String {
        let state = match (self.paused, &self.shown) {
            (true, _) => texts.paused.clone(),
            (false, None) if self.held_back() == Some(HeldBack::PasswordManager) => {
                texts.password_manager.clone()
            }
            (false, None) if self.held_back() == Some(HeldBack::PrivateWindow) => {
                texts.private_window.clone()
            }
            (false, None) if self.held_back() == Some(HeldBack::PasswordField) => {
                texts.password_field.clone()
            }
            (false, None) if self.held_back() == Some(HeldBack::SensitiveSite) => {
                texts.sensitive_site.clone()
            }
            (false, None) if !self.field_focused => texts.waiting_for_field.clone(),
            (false, None) if !self.keyboard_last => texts.waiting_for_key.clone(),
            (false, None) if self.prediction_status == Some(TrayStatus::WaitingForPrediction) => {
                texts.waiting_for_prediction.clone()
            }
            (false, None) if self.prediction_status == Some(TrayStatus::PredictionSkipped) => {
                texts.prediction_skipped.clone()
            }
            (false, None) => texts.active.clone(),
            (false, Some(Failure::SignIn)) => texts.sign_in.clone(),
            (false, Some(Failure::UsageLimit)) => texts.usage_limit.clone(),
            (false, Some(Failure::Credits)) => texts.credits.clone(),
            (false, Some(Failure::ApiKey)) => texts.api_key.clone(),
            (false, Some(Failure::RateLimited)) => texts.rate_limited.clone(),
            (false, Some(Failure::RequestFailed(message))) if message.trim().is_empty() => {
                texts.request_failed.clone()
            }
            (false, Some(Failure::RequestFailed(message))) => {
                let message = message.split_whitespace().collect::<Vec<_>>().join(" ");
                format!("{}: {}", texts.request_failed, message)
            }
        };
        let state = format!("Tsuzuki — {state}");
        match &self.last_filtered {
            None => state,
            Some((time, action)) => {
                // The filter's line stays whole; a long state line gives way to it.
                let text = match action {
                    FilterAction::Masked => &texts.masked,
                    FilterAction::NotSent => &texts.not_sent,
                    FilterAction::ImageNotSent => &texts.image_not_sent,
                };
                let line = format!("{time} {text}");
                let room = TOOLTIP_LIMIT.saturating_sub(line.encode_utf16().count() + 1);
                format!("{}\n{line}", fit_units(&state, room))
            }
        }
    }
}

impl TrayTexts {
    /// The texts in `language`. A problem that also has a popup uses the popup's first line.
    pub fn for_language(language: Language) -> Self {
        let text = |key: &str| language.text(key).to_owned();
        let line = |key: &str| first_line(&text(key));
        Self {
            active: text("trayActive"),
            waiting_for_key: text("trayWaitingForKey"),
            waiting_for_field: text("trayWaitingForField"),
            waiting_for_prediction: text("trayWaitingForPrediction"),
            prediction_skipped: text("trayPredictionSkipped"),
            paused: text("trayPaused"),
            sign_in: line("signInRequired"),
            usage_limit: line("usageLimitReached"),
            credits: line("creditsExhausted"),
            api_key: text("trayApiKeyMissing"),
            rate_limited: line("rateLimited"),
            request_failed: text("trayRequestFailed"),
            masked: text("trayMasked"),
            not_sent: text("trayNotSent"),
            image_not_sent: text("trayImageNotSent"),
            password_manager: text("trayPasswordManager"),
            private_window: text("trayPrivateWindow"),
            password_field: text("trayPasswordField"),
            sensitive_site: text("traySensitiveSite"),
        }
    }
}

/// How long the mask badge (a check under the third dot) stays after the filter's latest action.
pub const MASK_BADGE: Duration = Duration::from_millis(5000);

/// The mask badge on the tray icon. It is independent of the status: a pause, a resume, the
/// mouse, or the keyboard leave it alone; only time takes it away.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MaskBadge {
    until: Option<Instant>,
}

impl MaskBadge {
    /// The filter masked something at `now`: show the badge for [`MASK_BADGE`] from now, even
    /// if it was already shown.
    pub fn show(&mut self, now: Instant) {
        self.until = Some(now + MASK_BADGE);
    }

    /// Whether the icon carries the badge.
    pub fn shown(&self) -> bool {
        self.until.is_some()
    }

    /// How long the badge has left at `now`, or None when it is not shown.
    pub fn remaining(&self, now: Instant) -> Option<Duration> {
        self.until.map(|until| until.saturating_duration_since(now))
    }

    /// Takes the badge away if its time is up at `now`. Returns whether it did.
    pub fn expire(&mut self, now: Instant) -> bool {
        if self.until.is_some_and(|until| now >= until) {
            self.until = None;
            true
        } else {
            false
        }
    }
}
