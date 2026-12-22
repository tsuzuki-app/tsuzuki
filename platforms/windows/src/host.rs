//! The `PlatformHost` implementation. Each capability lives in its own module; this type wires
//! them together and keeps every callback from blocking the core.

use crate::capture_info::CaptureExtras;
use crate::field::{Captured, FieldCapture};
use crate::field_logic::Reason;
use crate::input::SuggestionGate;
use crate::insert::Inserter;
use crate::presentation::{filter_action, popup_for, Popup};
use crate::secrets::Secrets;
use crate::ui::Ui;
use crate::window_image::capture_window_image;
use crate::{notification, overlay, tray};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tsuzuki_core::{
    Anchor, HostError, InputSnapshot, InsertResult, Insertion, Notice, PlatformHost,
    PreflightCapture, TextDirection,
};
use windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow;

const NATIVE: &str = crate::diag::NATIVE_TARGET;

/// The notification texts, in the Windows display language.
#[derive(Clone, Debug)]
pub struct NoticeTexts {
    pub rate_limited: String,
    pub credits_exhausted: String,
    pub sign_in_required: String,
    pub usage_limit_reached: String,
    pub api_key_missing: String,
    pub response_filtered: String,
    pub response_refused: String,
    pub response_stopped: String,
    pub no_candidate: String,
    pub request_timed_out: String,
}

impl NoticeTexts {
    fn for_popup(&self, popup: Popup) -> &str {
        match popup {
            Popup::RateLimited => &self.rate_limited,
            Popup::CreditsExhausted => &self.credits_exhausted,
            Popup::SignInRequired => &self.sign_in_required,
            Popup::UsageLimitReached => &self.usage_limit_reached,
            Popup::ApiKeyMissing => &self.api_key_missing,
            Popup::ResponseFiltered => &self.response_filtered,
            Popup::ResponseRefused => &self.response_refused,
            Popup::ResponseStopped => &self.response_stopped,
            Popup::NoCandidate => &self.no_candidate,
            Popup::RequestTimedOut => &self.request_timed_out,
        }
    }
}

pub struct WindowsHost {
    ui: Arc<Ui>,
    gate: Arc<SuggestionGate>,
    field: Arc<FieldCapture>,
    texts: NoticeTexts,
    /// The context and overlay data of the latest successful capture.
    extras: Mutex<Option<(u64, CaptureExtras)>>,
    /// Invalidates queued overlay updates when the engine hides them.
    display: Arc<AtomicU64>,
    inserter: Inserter,
    secrets: Arc<Secrets>,
}

impl WindowsHost {
    pub fn new(
        ui: Arc<Ui>,
        gate: Arc<SuggestionGate>,
        field: Arc<FieldCapture>,
        texts: NoticeTexts,
        secrets: Arc<Secrets>,
    ) -> Arc<Self> {
        Arc::new(Self {
            ui,
            gate,
            field,
            texts,
            extras: Mutex::new(None),
            display: Arc::new(AtomicU64::new(0)),
            inserter: Inserter::from_env(),
            secrets,
        })
    }

    fn current_capture(&self) -> Option<(u64, CaptureExtras)> {
        self.lock_extras()
            .as_ref()
            .filter(|(context, extras)| capture_is_current(&self.gate, *context, extras.window))
            .cloned()
    }

    fn lock_extras(&self) -> std::sync::MutexGuard<'_, Option<(u64, CaptureExtras)>> {
        self.extras
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
    }

    /// Starts a new display call and returns its number.
    fn next_display(&self) -> u64 {
        self.display.fetch_add(1, Ordering::SeqCst) + 1
    }

    fn read_input(
        &self,
        want_image: bool,
        initial: Option<&InputSnapshot>,
    ) -> Result<InputSnapshot, Reason> {
        let focus_revision = self.gate.focus();
        if !want_image {
            // The keyboard hook runs before Windows delivers the key to the editor.
            std::thread::sleep(std::time::Duration::from_millis(35));
        }
        let mut context = self.gate.context();
        let Captured {
            mut snapshot,
            mut extras,
        } = self.field.capture_with_reason()?;
        if self.gate.focus() != focus_revision {
            return Err(Reason::ForegroundChanged);
        }
        extras.focus_revision = focus_revision;
        if let Some(initial) = initial {
            let previous = self.lock_extras();
            let (previous_context, previous) =
                previous.as_ref().ok_or(Reason::ForegroundChanged)?;
            if !same_input_context(
                *previous_context,
                previous,
                context,
                &extras,
                initial,
                &snapshot,
            ) {
                log::trace!(target: NATIVE, "input context changed during prediction wait");
                return Err(Reason::ForegroundChanged);
            }
        }
        // Read the image only after confirming that the input still belongs to this prediction.
        if want_image {
            let image = capture_window_image(extras.window);
            if self.gate.context() == context {
                snapshot.image = image;
            } else if initial.is_some() && self.gate.focus() == focus_revision {
                // A title change during capture may mean the image belongs to a different
                // document. Revalidate the text and omit that image.
                let updated_context = self.gate.context();
                let mut updated = self.field.capture_with_reason()?;
                updated.extras.focus_revision = self.gate.focus();
                if !same_input_context(
                    context,
                    &extras,
                    updated_context,
                    &updated.extras,
                    &snapshot,
                    &updated.snapshot,
                ) {
                    log::trace!(target: NATIVE, "input context changed during image capture");
                    return Err(Reason::ForegroundChanged);
                }
                context = updated_context;
                extras = updated.extras;
                snapshot = updated.snapshot;
            }
        }
        if want_image && snapshot.direction == tsuzuki_core::TextDirection::LeftToRight {
            snapshot.suggested_max_chars =
                overlay::suggestion_budget(snapshot.caret, &snapshot.before, &extras);
        }
        let mut capture = self.lock_extras();
        if !capture_is_current(&self.gate, context, extras.window) {
            log::trace!(target: NATIVE, "input context invalidated before capture completed");
            return Err(Reason::ForegroundChanged);
        }
        *capture = Some((context, extras));
        Ok(snapshot)
    }
}

fn same_input_context(
    previous_context: u64,
    previous: &CaptureExtras,
    context: u64,
    current: &CaptureExtras,
    initial: &InputSnapshot,
    snapshot: &InputSnapshot,
) -> bool {
    previous.window == current.window
        && previous.focus_revision == current.focus_revision
        && (previous_context == context
            || (!previous.field_id.is_empty()
                && previous.field_id == current.field_id
                && initial == snapshot))
}

fn capture_is_current(gate: &SuggestionGate, context: u64, window: isize) -> bool {
    gate.context() == context && unsafe { GetForegroundWindow() }.0 as isize == window
}

#[cfg(test)]
#[test]
fn a_title_change_requires_a_matching_field_and_snapshot() {
    let field = CaptureExtras {
        window: 1,
        field_id: vec![42],
        ..CaptureExtras::default()
    };
    let snapshot = InputSnapshot {
        before: "Hello".into(),
        ..InputSnapshot::default()
    };
    assert!(same_input_context(
        1, &field, 2, &field, &snapshot, &snapshot
    ));

    let other_field = CaptureExtras {
        field_id: vec![43],
        ..field.clone()
    };
    let changed_text = InputSnapshot {
        before: "Goodbye".into(),
        ..snapshot.clone()
    };
    assert!(!same_input_context(
        1,
        &field,
        2,
        &other_field,
        &snapshot,
        &snapshot
    ));
    assert!(!same_input_context(
        1,
        &field,
        2,
        &field,
        &snapshot,
        &changed_text
    ));
}

impl PlatformHost for WindowsHost {
    fn capture(&self, want_image: bool) -> Option<InputSnapshot> {
        self.read_input(want_image, None).ok()
    }

    fn capture_preflight(self: Arc<Self>) -> PreflightCapture {
        let context = self.gate.context();
        let window = unsafe { GetForegroundWindow() }.0 as isize;
        match self.read_input(false, None) {
            Ok(snapshot) => PreflightCapture::Ready(snapshot),
            Err(
                Reason::Busy
                | Reason::TimedOut
                | Reason::NoFocusedElement
                | Reason::NoEditorGeometry,
            ) if window != 0 && capture_is_current(&self.gate, context, window) => {
                log::trace!(target: NATIVE, "retrying input capture after the idle delay");
                PreflightCapture::Retry(Box::new(move || {
                    if !capture_is_current(&self.gate, context, window) {
                        return None;
                    }
                    let snapshot = self.capture(true)?;
                    capture_is_current(&self.gate, context, window).then_some(snapshot)
                }))
            }
            Err(_) => PreflightCapture::Unavailable,
        }
    }

    fn capture_after_idle(&self, initial: &InputSnapshot) -> Option<InputSnapshot> {
        self.read_input(true, Some(initial)).ok()
    }

    fn capture_is_current(&self) -> bool {
        self.current_capture().is_some()
    }

    fn insert(&self, insertion: Insertion) -> InsertResult {
        let Some((_, extras)) = self.current_capture() else {
            return InsertResult::Failed {
                message: "The focused input changed before insertion.".into(),
            };
        };
        match self.inserter.insert_with_paste_style(
            extras.window,
            &insertion.text,
            extras.paste_as_plain_text,
        ) {
            Ok(method) => {
                log::trace!(target: crate::diag::NATIVE_TARGET, "inserted with {method:?}");
                InsertResult::Inserted
            }
            Err(message) => InsertResult::Failed { message },
        }
    }

    fn prediction_checking(&self) {
        tray::report_prediction_checking();
    }

    fn prediction_scheduled(&self) {
        tray::report_prediction_scheduled();
    }

    fn prediction_skipped(&self) {
        tray::report_prediction_skipped();
    }

    fn show_pending(&self, anchor: Anchor) {
        tray::report_prediction_started();
        let Some((context, extras)) = self.current_capture() else {
            return;
        };
        let call = self.next_display();
        let gate = self.gate.clone();
        let display = self.display.clone();
        self.ui.post(move || {
            if display.load(Ordering::SeqCst) != call
                || !capture_is_current(&gate, context, extras.window)
            {
                return;
            }
            tray::set_animating(true);
            if !overlay::show_pending(anchor, Some(&extras)) {
                log::trace!(target: NATIVE, "overlay pending not shown: no room at the caret");
            }
        });
    }

    fn show_suggestion(&self, anchor: Anchor, text: String, _direction: TextDirection) {
        tray::report_success();
        let Some((context, extras)) = self.current_capture() else {
            return;
        };
        let call = self.next_display();
        let gate = self.gate.clone();
        let display = self.display.clone();
        let window = extras.window;
        let watch_hint = extras.watch_gmail_hint;
        let render = move || {
            if display.load(Ordering::SeqCst) != call || !capture_is_current(&gate, context, window)
            {
                return;
            }
            tray::set_animating(false);
            if overlay::show_suggestion(anchor, &text, Some(&extras)) {
                gate.show(window, extras.typed_mark, context);
                if display.load(Ordering::SeqCst) != call
                    || !capture_is_current(&gate, context, window)
                {
                    gate.clear();
                    overlay::hide();
                }
            } else {
                log::trace!(target: NATIVE, "overlay suggestion not shown: no room at the caret");
            }
        };
        if !watch_hint {
            self.ui.post(render);
            return;
        }

        // Gmail can reveal its own inline prompt after a quick prediction becomes visible.
        // Check before display and for three seconds afterward, off the UI thread.
        let field = self.field.clone();
        let gate = self.gate.clone();
        let display = self.display.clone();
        let ui = self.ui.clone();
        std::thread::spawn(move || {
            let mut render = Some(render);
            for attempt in 0..=12 {
                if attempt != 0 {
                    std::thread::sleep(Duration::from_millis(250));
                }
                if display.load(Ordering::SeqCst) != call
                    || !capture_is_current(&gate, context, window)
                {
                    return;
                }
                if field.gmail_hint_visible(window) {
                    ui.post(move || {
                        if display.load(Ordering::SeqCst) == call
                            && capture_is_current(&gate, context, window)
                        {
                            gate.clear();
                            tray::set_animating(false);
                            overlay::hide();
                            log::trace!(target: NATIVE, "overlay suppressed for Gmail's inline hint");
                        }
                    });
                    return;
                }
                if let Some(render) = render.take() {
                    ui.post(render);
                }
            }
        });
    }

    fn hide(&self) {
        self.next_display();
        self.gate.clear();
        self.ui.post(|| {
            tray::set_animating(false);
            overlay::hide();
        });
    }

    fn notify(&self, notice: Notice) {
        tray::report_notice(&notice);
        if let Some(action) = filter_action(&notice) {
            // The filter's masking or stopped request only marks the tray icon, so that it does
            // not interrupt writing.
            tray::report_filtered(action);
            return;
        }
        if let Some(popup) = popup_for(&notice) {
            let text = self.texts.for_popup(popup).to_owned();
            self.ui.post(move || {
                notification::show(popup, &text);
            });
        }
    }

    fn secret_get(&self, key: String) -> Option<String> {
        self.secrets.get(&key)
    }

    fn secret_set(&self, key: String, value: String) -> Result<(), HostError> {
        self.secrets
            .set(&key, &value)
            .map_err(|message| HostError::Failed { message })
    }

    fn secret_delete(&self, key: String) -> Result<(), HostError> {
        self.secrets
            .delete(&key)
            .map_err(|message| HostError::Failed { message })
    }
}
