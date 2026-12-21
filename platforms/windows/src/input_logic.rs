//! The decisions behind input detection, kept free of Win32 types so that they build and are
//! tested on every platform. `input.rs` feeds them from the hooks on Windows.
//!
//! The hook thread calls [`KeyFilter::decide`], [`mouse_activity`], and [`suggestion_here`]; they
//! only read atomics and plain values, so a hook callback stays O(1). Everything that takes the
//! engine's lock runs in [`run_worker`] on its own thread.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::Receiver;
use std::time::Instant;
use tsuzuki_core::{ActivityKind, Engine};

/// The `log` target of `--trace-native`. It equals `diag::NATIVE_TARGET`, which only builds on
/// Windows.
pub const TRACE_TARGET: &str = "tsuzuki::native";

pub const VK_TAB: u32 = 0x09;
pub const VK_ESCAPE: u32 = 0x1B;
/// PrintScreen. Screenshot tools must always see it, so it is never intercepted.
pub const VK_SNAPSHOT: u32 = 0x2C;

/// The `dwExtraInfo` value that marks input Tsuzuki sends itself with `SendInput`, so that the
/// hook can tell it from the user's keys and from other programs' injected input.
pub const OWN_INPUT_TAG: usize = 0x5453_5A4B;

/// A swallowed key whose key-up never came (for example because it went to the secure desktop)
/// stops being swallowed when its next key-down is this much later. Auto-repeat at the slowest
/// Windows setting sends a key-down at least every 1000 ms (delay) and then every 400 ms.
pub const STALE_SWALLOW_MS: u32 = 1500;

/// Shift, Ctrl, Alt, and the Windows keys, in their generic, left, and right forms.
pub fn is_modifier(vk: u32) -> bool {
    matches!(vk, 0x10..=0x12 | 0x5B | 0x5C | 0xA0..=0xA5)
}

/// Keys that never count as activity, never disarm a suggestion, and are never swallowed.
pub fn is_ignored_key(vk: u32) -> bool {
    is_modifier(vk) || vk == VK_SNAPSHOT
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Modifiers {
    pub shift: bool,
    pub control: bool,
    pub alt: bool,
    pub windows: bool,
}

impl Modifiers {
    pub fn is_empty(self) -> bool {
        !(self.shift || self.control || self.alt || self.windows)
    }
}

/// Where a key event came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeySource {
    /// A physical keyboard.
    Keyboard,
    /// `SendInput` from another program, such as an on-screen keyboard, voice typing, or a
    /// remapping tool. It changes the text like a key press, but it never accepts or dismisses.
    OtherProgram,
    /// Tsuzuki's own insertion. The worker reports the change itself after an accept.
    Tsuzuki,
}

impl KeySource {
    pub fn classify(injected: bool, extra_info: usize) -> Self {
        match (injected, extra_info == OWN_INPUT_TAG) {
            (false, _) => Self::Keyboard,
            (true, true) => Self::Tsuzuki,
            (true, false) => Self::OtherProgram,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KeyEvent {
    pub vk: u32,
    pub key_up: bool,
    pub source: KeySource,
    /// The event time in milliseconds (`KBDLLHOOKSTRUCT::time`); it wraps around.
    pub time: u32,
}

/// What the worker should tell the engine.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Activity(ActivityKind),
    Accept,
    Dismiss,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Decision {
    /// Whether the hook keeps the key from the application.
    pub swallow: bool,
    pub action: Option<Action>,
}

impl Decision {
    fn pass(action: Option<Action>) -> Self {
        Self {
            swallow: false,
            action,
        }
    }

    fn swallow(action: Option<Action>) -> Self {
        Self {
            swallow: true,
            action,
        }
    }
}

/// Decides each key event and remembers which keys were swallowed, so that their auto-repeat
/// and key-up are swallowed too. An application that saw a key-up without its key-down could
/// act on it.
pub struct KeyFilter {
    /// For each swallowed virtual key, the time of its last swallowed event.
    swallowed: [Option<u32>; 256],
}

impl Default for KeyFilter {
    fn default() -> Self {
        Self::new()
    }
}

impl KeyFilter {
    pub fn new() -> Self {
        Self {
            swallowed: [None; 256],
        }
    }

    /// Decides one key event. `suggestion_here` and `modifiers` are only called for a physical
    /// Tab or Esc key-down, so the hook reads the foreground window and the key state only when
    /// it matters.
    pub fn decide(
        &mut self,
        event: KeyEvent,
        suggestion_here: impl FnOnce() -> bool,
        modifiers: impl FnOnce() -> Modifiers,
    ) -> Decision {
        let typed = || {
            (!event.key_up && !is_ignored_key(event.vk))
                .then_some(Action::Activity(ActivityKind::Input))
        };
        match event.source {
            KeySource::Tsuzuki => return Decision::pass(None),
            KeySource::OtherProgram => return Decision::pass(typed()),
            KeySource::Keyboard => {}
        }
        let Some(slot) = self.swallowed.get_mut(event.vk as usize) else {
            return Decision::pass(None);
        };
        if let Some(since) = *slot {
            if event.key_up {
                *slot = None;
                return Decision::swallow(None);
            }
            if event.time.wrapping_sub(since) <= STALE_SWALLOW_MS {
                // Auto-repeat of a key that accepted or dismissed.
                *slot = Some(event.time);
                return Decision::swallow(None);
            }
            *slot = None;
        }
        if event.key_up || is_ignored_key(event.vk) {
            return Decision::pass(None);
        }
        let action = match event.vk {
            VK_TAB => Action::Accept,
            VK_ESCAPE => Action::Dismiss,
            _ => return Decision::pass(typed()),
        };
        let here = suggestion_here();
        let plain = (here || event.vk == VK_ESCAPE) && modifiers().is_empty();
        if here && plain {
            *slot = Some(event.time);
            return Decision::swallow(Some(action));
        }
        if event.vk == VK_ESCAPE && plain {
            // Esc with nothing shown (or a suggestion still pending) goes to the application, which
            // may close a dialog. It is not typing: cancel, and start nothing until the next key.
            return Decision::pass(Some(Action::Activity(ActivityKind::CaretMoved)));
        }
        Decision::pass(typed())
    }
}

/// Whether Tab and Esc act on a suggestion: one is shown (`gate_window` is not 0), it belongs to
/// the foreground window, the worker has handled every earlier report, so no activity that will
/// hide it is still on its way to the engine, and no character key was typed after its field was
/// read (`typed_since_read`, from `ime_logic::ImeKeys::typed_since`). The last condition keeps
/// Tab and Esc for an IME that may have started a composition, even if the hide that such a key
/// causes has not arrived yet.
pub fn suggestion_here(
    gate_window: isize,
    foreground: isize,
    settled: bool,
    typed_since_read: bool,
) -> bool {
    gate_window != 0 && gate_window == foreground && settled && !typed_since_read
}

/// Button presses and scrolling always report activity. Pointer movement does so after the
/// pointer moves far enough from where typing occurred.
pub fn mouse_activity(button_flags: u16, moved_past_threshold: bool) -> Option<ActivityKind> {
    // RI_MOUSE_WHEEL, RI_MOUSE_HWHEEL.
    const WHEELS: u16 = 0x0400 | 0x0800;
    (moved_past_threshold || is_button_press(button_flags) || button_flags & WHEELS != 0)
        .then_some(ActivityKind::CaretMoved)
}

/// The last title seen on a foreground window. Some applications report a name change without
/// changing the title, for example Notepad while its window is rendered for the window image.
#[derive(Debug, Default)]
pub struct TitleTracker {
    last: Option<(isize, Vec<u16>)>,
}

impl TitleTracker {
    /// Records the title and returns whether it differs from what was last seen.
    pub fn record(&mut self, window: isize, title: &[u16]) -> bool {
        let same = self
            .last
            .as_ref()
            .is_some_and(|(last_window, last)| *last_window == window && last == title);
        if !same {
            self.last = Some((window, title.to_vec()));
        }
        !same
    }
}

#[cfg(test)]
#[test]
fn a_name_change_counts_only_when_the_title_differs() {
    let mut titles = TitleTracker::default();
    assert!(titles.record(1, &[10]));
    assert!(!titles.record(1, &[10]));
    assert!(titles.record(1, &[11]));
    assert!(titles.record(2, &[11]));
    assert!(titles.record(1, &[11]));
}

/// Small pointer motion is ignored. Measure displacement from the last typing position
/// in screen pixels so repeated small movements count if the pointer actually moves away.
pub fn pointer_moved_far(origin: (i32, i32), position: (i32, i32)) -> bool {
    const DISTANCE: u32 = 16;
    let dx = origin.0.abs_diff(position.0).min(DISTANCE);
    let dy = origin.1.abs_diff(position.1).min(DISTANCE);
    dx * dx + dy * dy >= DISTANCE * DISTANCE
}

/// Whether a raw mouse event presses a button. A click commits an IME composition, a turn of
/// the wheel does not.
pub fn is_button_press(button_flags: u16) -> bool {
    // RI_MOUSE_{LEFT,RIGHT,MIDDLE}_BUTTON_DOWN, RI_MOUSE_BUTTON_{4,5}_DOWN.
    const BUTTON_DOWNS: u16 = 0x0001 | 0x0004 | 0x0010 | 0x0040 | 0x0100;
    button_flags & BUTTON_DOWNS != 0
}

#[cfg(test)]
#[test]
fn pointer_displacement_ignores_jitter_but_catches_motion_in_any_direction() {
    let origin = (-100, 100);
    assert!(!pointer_moved_far(origin, (-99, 101)));
    assert!(!pointer_moved_far(origin, (-85, 100)));
    assert!(pointer_moved_far(origin, (-116, 100)));
    assert!(pointer_moved_far(origin, (-112, 88)));
}

/// Counts the reports the hook posted and the worker handled. The hook treats a suggestion as
/// armed only while both are equal; see [`suggestion_here`].
#[derive(Debug, Default)]
pub struct Sequence {
    posted: AtomicU64,
    handled: AtomicU64,
}

impl Sequence {
    /// Numbers the next report. Called only on the hook thread.
    pub fn post(&self) -> u64 {
        self.posted.fetch_add(1, Ordering::SeqCst) + 1
    }

    /// Records that the worker finished the report `number`.
    pub fn handled(&self, number: u64) {
        self.handled.fetch_max(number, Ordering::SeqCst);
    }

    pub fn settled(&self) -> bool {
        self.handled.load(Ordering::SeqCst) == self.posted.load(Ordering::SeqCst)
    }
}

/// A report from the hook thread to the worker.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Queued {
    pub action: Action,
    pub number: u64,
}

/// What the worker drives. [`Engine`] is the real one; tests record the calls.
pub trait Target {
    fn activity(&self, kind: ActivityKind);
    /// Returns whether a suggestion was there to insert.
    fn accept(&self) -> bool;
    fn dismiss(&self);
}

impl Target for Engine {
    fn activity(&self, kind: ActivityKind) {
        Engine::activity(self, kind);
    }

    fn accept(&self) -> bool {
        Engine::accept(self).is_some()
    }

    fn dismiss(&self) {
        Engine::dismiss(self);
    }
}

/// Merges each run of consecutive activity reports into its last one. Each activity cancels
/// the previous prediction, and only input schedules a new one. Accept and dismiss keep their order.
pub fn coalesce(batch: Vec<Queued>) -> Vec<Queued> {
    let mut merged: Vec<Queued> = Vec::with_capacity(batch.len());
    for queued in batch {
        match (merged.last_mut(), queued.action) {
            (Some(last), Action::Activity(kind))
                if kind != ActivityKind::TitleChanged
                    && matches!(last.action, Action::Activity(previous) if previous != ActivityKind::TitleChanged) =>
            {
                *last = queued;
            }
            _ => merged.push(queued),
        }
    }
    merged
}

/// Activity calls slower than this are traced, because they delay Tab and Esc.
const SLOW_ACTIVITY_MS: u128 = 20;

/// Handles the hook's reports in order until every sender is gone.
pub fn run_worker(
    receiver: Receiver<Queued>,
    target: &dyn Target,
    sequence: &Sequence,
    trace: bool,
    observe: impl Fn(ActivityKind),
) {
    while let Ok(first) = receiver.recv() {
        let mut batch = vec![first];
        batch.extend(receiver.try_iter());
        // Focus changes matter to the tray even when the next key supersedes one for completion.
        for queued in &batch {
            match queued.action {
                Action::Activity(kind) => observe(kind),
                Action::Accept => observe(ActivityKind::Input),
                // Esc also turns the tray icon gray until the next key.
                Action::Dismiss => observe(ActivityKind::CaretMoved),
            }
        }
        let received = batch.len();
        let batch = coalesce(batch);
        if trace && received > batch.len() {
            log::trace!(
                target: TRACE_TARGET,
                "input worker was behind: merged {received} reports into {}",
                batch.len()
            );
        }
        for queued in batch {
            handle(target, queued.action, trace);
            sequence.handled(queued.number);
        }
    }
    if trace {
        log::trace!(target: TRACE_TARGET, "input worker stopped");
    }
}

fn handle(target: &dyn Target, action: Action, trace: bool) {
    let started = Instant::now();
    let elapsed = || started.elapsed().as_millis();
    match action {
        Action::Activity(kind) => {
            match kind {
                ActivityKind::Input | ActivityKind::TitleChanged => target.activity(kind),
                ActivityKind::CaretMoved | ActivityKind::FocusChanged => target.dismiss(),
            }
            if trace && elapsed() >= SLOW_ACTIVITY_MS {
                log::trace!(target: TRACE_TARGET, "activity took {} ms", elapsed());
            }
        }
        Action::Accept => {
            if trace {
                log::trace!(target: TRACE_TARGET, "accept requested");
            }
            if target.accept() {
                if trace {
                    log::trace!(target: TRACE_TARGET, "accept finished in {} ms", elapsed());
                }
                // The insertion changed the text, and Tsuzuki's own keys are not reported as
                // activity, so start the wait for the next prediction here.
                target.activity(ActivityKind::Input);
            } else if trace {
                log::trace!(target: TRACE_TARGET, "accept did not insert a suggestion");
            }
        }
        Action::Dismiss => {
            if trace {
                log::trace!(target: TRACE_TARGET, "dismiss requested");
            }
            target.dismiss();
            if trace {
                log::trace!(target: TRACE_TARGET, "dismiss finished in {} ms", elapsed());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;
    use std::sync::Mutex;

    const KEY_A: u32 = 0x41;
    const INPUT: Option<Action> = Some(Action::Activity(ActivityKind::Input));

    fn key(vk: u32, key_up: bool, time: u32) -> KeyEvent {
        KeyEvent {
            vk,
            key_up,
            source: KeySource::Keyboard,
            time,
        }
    }

    fn down(vk: u32, time: u32) -> KeyEvent {
        key(vk, false, time)
    }

    fn up(vk: u32, time: u32) -> KeyEvent {
        key(vk, true, time)
    }

    fn shown(filter: &mut KeyFilter, event: KeyEvent) -> Decision {
        filter.decide(event, || true, Modifiers::default)
    }

    fn hidden(filter: &mut KeyFilter, event: KeyEvent) -> Decision {
        filter.decide(event, || false, Modifiers::default)
    }

    #[test]
    fn classifies_modifiers_and_printscreen() {
        for vk in [
            0x10, 0x11, 0x12, 0x5B, 0x5C, 0xA0, 0xA1, 0xA2, 0xA3, 0xA4, 0xA5,
        ] {
            assert!(is_modifier(vk), "{vk:#x}");
            assert!(is_ignored_key(vk), "{vk:#x}");
        }
        assert!(is_ignored_key(VK_SNAPSHOT));
        for vk in [
            VK_TAB,
            VK_ESCAPE,
            KEY_A,
            0x14,
            0x5D,
            0xA6,
            0x0D,
            VK_SNAPSHOT,
        ] {
            assert!(!is_modifier(vk), "{vk:#x}");
        }
        assert!(Modifiers::default().is_empty());
        assert!(!Modifiers {
            windows: true,
            ..Modifiers::default()
        }
        .is_empty());
    }

    #[test]
    fn classifies_the_source() {
        assert_eq!(KeySource::classify(false, 0), KeySource::Keyboard);
        assert_eq!(
            KeySource::classify(false, OWN_INPUT_TAG),
            KeySource::Keyboard
        );
        assert_eq!(KeySource::classify(true, OWN_INPUT_TAG), KeySource::Tsuzuki);
        assert_eq!(KeySource::classify(true, 0), KeySource::OtherProgram);
    }

    #[test]
    fn tab_accepts_and_its_repeat_and_key_up_are_swallowed() {
        let mut filter = KeyFilter::new();
        assert_eq!(
            shown(&mut filter, down(VK_TAB, 1000)),
            Decision::swallow(Some(Action::Accept))
        );
        // Auto-repeat and the key-up are swallowed whatever the suggestion state is now.
        assert_eq!(
            hidden(&mut filter, down(VK_TAB, 1500)),
            Decision::swallow(None)
        );
        assert_eq!(
            hidden(&mut filter, down(VK_TAB, 1530)),
            Decision::swallow(None)
        );
        assert_eq!(
            hidden(&mut filter, up(VK_TAB, 1600)),
            Decision::swallow(None)
        );
        // The next press goes to the application.
        assert_eq!(
            hidden(&mut filter, down(VK_TAB, 1700)),
            Decision::pass(INPUT)
        );
        assert_eq!(hidden(&mut filter, up(VK_TAB, 1750)), Decision::pass(None));
    }

    #[test]
    fn esc_dismisses() {
        let mut filter = KeyFilter::new();
        assert_eq!(
            shown(&mut filter, down(VK_ESCAPE, 10)),
            Decision::swallow(Some(Action::Dismiss))
        );
        assert_eq!(
            shown(&mut filter, up(VK_ESCAPE, 20)),
            Decision::swallow(None)
        );
    }

    #[test]
    fn tab_and_esc_pass_without_a_suggestion_here() {
        let mut filter = KeyFilter::new();
        assert_eq!(hidden(&mut filter, down(VK_TAB, 0)), Decision::pass(INPUT));
        assert_eq!(hidden(&mut filter, up(VK_TAB, 5)), Decision::pass(None));
        assert_eq!(
            hidden(&mut filter, down(VK_ESCAPE, 10)),
            Decision::pass(Some(Action::Activity(ActivityKind::CaretMoved)))
        );
        assert_eq!(hidden(&mut filter, up(VK_ESCAPE, 15)), Decision::pass(None));
    }

    #[test]
    fn modified_tab_and_esc_pass_and_count_as_activity() {
        for modifiers in [
            Modifiers {
                shift: true,
                ..Modifiers::default()
            },
            Modifiers {
                control: true,
                ..Modifiers::default()
            },
            Modifiers {
                alt: true,
                ..Modifiers::default()
            },
            Modifiers {
                windows: true,
                ..Modifiers::default()
            },
        ] {
            let mut filter = KeyFilter::new();
            for vk in [VK_TAB, VK_ESCAPE] {
                let decision = filter.decide(down(vk, 0), || true, || modifiers);
                assert_eq!(decision, Decision::pass(INPUT), "{modifiers:?}");
                assert_eq!(hidden(&mut filter, up(vk, 1)), Decision::pass(None));
            }
        }
    }

    #[test]
    fn other_keys_pass_and_count_as_activity_without_reading_state() {
        let mut filter = KeyFilter::new();
        let decision = filter.decide(
            down(KEY_A, 0),
            || panic!("the foreground is not needed"),
            || panic!("the modifiers are not needed"),
        );
        assert_eq!(decision, Decision::pass(INPUT));
        assert_eq!(shown(&mut filter, up(KEY_A, 1)), Decision::pass(None));
    }

    #[test]
    fn modifiers_and_printscreen_are_never_swallowed_or_reported() {
        let mut filter = KeyFilter::new();
        for vk in [0x10, 0xA2, 0xA4, 0x5B, VK_SNAPSHOT] {
            assert_eq!(shown(&mut filter, down(vk, 0)), Decision::pass(None));
            assert_eq!(shown(&mut filter, up(vk, 1)), Decision::pass(None));
        }
    }

    #[test]
    fn injected_keys_are_never_swallowed() {
        let mut filter = KeyFilter::new();
        let other = |vk, key_up| KeyEvent {
            source: KeySource::OtherProgram,
            ..key(vk, key_up, 0)
        };
        let own = |vk, key_up| KeyEvent {
            source: KeySource::Tsuzuki,
            ..key(vk, key_up, 0)
        };
        assert_eq!(
            shown(&mut filter, other(VK_TAB, false)),
            Decision::pass(INPUT)
        );
        assert_eq!(
            shown(&mut filter, other(VK_TAB, true)),
            Decision::pass(None)
        );
        assert_eq!(shown(&mut filter, other(0x11, false)), Decision::pass(None));
        assert_eq!(shown(&mut filter, own(VK_TAB, false)), Decision::pass(None));
        assert_eq!(shown(&mut filter, own(0x56, false)), Decision::pass(None));
        assert_eq!(shown(&mut filter, own(0x56, true)), Decision::pass(None));
    }

    #[test]
    fn injected_key_up_does_not_end_a_swallowed_key() {
        let mut filter = KeyFilter::new();
        shown(&mut filter, down(VK_TAB, 0));
        let injected_up = KeyEvent {
            source: KeySource::OtherProgram,
            ..up(VK_TAB, 10)
        };
        assert_eq!(hidden(&mut filter, injected_up), Decision::pass(None));
        assert_eq!(hidden(&mut filter, up(VK_TAB, 20)), Decision::swallow(None));
    }

    #[test]
    fn a_lost_key_up_stops_swallowing_after_a_while() {
        let mut filter = KeyFilter::new();
        shown(&mut filter, down(VK_TAB, u32::MAX - 100));
        // The tick count wraps around; this is still auto-repeat.
        assert_eq!(
            hidden(&mut filter, down(VK_TAB, 200)),
            Decision::swallow(None)
        );
        // Much later, a key-down is a new press.
        let later = 200 + STALE_SWALLOW_MS + 1;
        assert_eq!(
            hidden(&mut filter, down(VK_TAB, later)),
            Decision::pass(INPUT)
        );
        assert_eq!(
            hidden(&mut filter, up(VK_TAB, later + 50)),
            Decision::pass(None)
        );
        // A new press with a suggestion accepts again.
        assert_eq!(
            shown(&mut filter, down(VK_TAB, later + 5000)),
            Decision::swallow(Some(Action::Accept))
        );
    }

    #[test]
    fn out_of_range_keys_pass() {
        let mut filter = KeyFilter::new();
        assert_eq!(shown(&mut filter, down(300, 0)), Decision::pass(None));
    }

    #[test]
    fn a_suggestion_is_here_only_in_its_window_and_when_settled() {
        assert!(suggestion_here(42, 42, true, false));
        assert!(!suggestion_here(42, 42, false, false));
        assert!(!suggestion_here(42, 7, true, false));
        assert!(!suggestion_here(0, 0, true, false));
        // A character key typed after the field was read may have started an IME composition.
        assert!(!suggestion_here(42, 42, true, true));
    }

    /// The user starts an IME composition while a suggestion is shown: the first key hides the
    /// suggestion, and the Tab that selects the IME's own candidate reaches the application.
    #[test]
    fn tab_belongs_to_an_ime_composition_started_over_a_suggestion() {
        use crate::ime_logic::ImeKeys;
        let keys = ImeKeys::default();
        let sequence = Sequence::default();
        let gate_window = 42;
        let read_mark = keys.mark();
        let mut filter = KeyFilter::new();
        let decide = |filter: &mut KeyFilter, event: KeyEvent| {
            if !event.key_up && event.source != KeySource::Tsuzuki {
                keys.key_down(event.vk, || false);
            }
            let decision = filter.decide(
                event,
                || {
                    suggestion_here(
                        gate_window,
                        42,
                        sequence.settled(),
                        keys.typed_since(read_mark),
                    )
                },
                Modifiers::default,
            );
            if decision.action.is_some() {
                sequence.post();
            }
            decision
        };
        // "k": the IME starts composing; the key reaches it and reports activity, which will
        // hide the suggestion.
        assert_eq!(decide(&mut filter, down(0x4B, 0)), Decision::pass(INPUT));
        // Even after the worker caught up and before the hide cleared the gate, Tab passes.
        sequence.handled(1);
        assert!(sequence.settled());
        assert_eq!(decide(&mut filter, down(VK_TAB, 10)), Decision::pass(INPUT));
        assert_eq!(decide(&mut filter, up(VK_TAB, 20)), Decision::pass(None));
        assert_eq!(
            decide(&mut filter, down(VK_ESCAPE, 30)),
            Decision::pass(Some(Action::Activity(ActivityKind::CaretMoved)))
        );
    }

    #[test]
    fn classifies_raw_mouse_events() {
        // Stationary packets and button releases.
        for flags in [0x0000, 0x0002, 0x0008, 0x0020, 0x0080, 0x0200] {
            assert_eq!(mouse_activity(flags, false), None, "{flags:#x}");
        }
        assert_eq!(mouse_activity(0, true), Some(ActivityKind::CaretMoved));
        // Presses and wheels.
        for flags in [
            0x0001, 0x0004, 0x0010, 0x0040, 0x0100, 0x0400, 0x0800, 0x0003,
        ] {
            assert_eq!(
                mouse_activity(flags, false),
                Some(ActivityKind::CaretMoved),
                "{flags:#x}"
            );
        }
        // Only presses end an IME composition.
        for flags in [0x0001, 0x0004, 0x0010, 0x0040, 0x0100, 0x0003] {
            assert!(is_button_press(flags), "{flags:#x}");
        }
        for flags in [0x0000, 0x0002, 0x0008, 0x0200, 0x0400, 0x0800] {
            assert!(!is_button_press(flags), "{flags:#x}");
        }
    }

    #[test]
    fn the_sequence_settles_when_the_worker_catches_up() {
        let sequence = Sequence::default();
        assert!(sequence.settled());
        let first = sequence.post();
        let second = sequence.post();
        assert_eq!((first, second), (1, 2));
        assert!(!sequence.settled());
        sequence.handled(first);
        assert!(!sequence.settled());
        sequence.handled(second);
        assert!(sequence.settled());
        sequence.handled(first);
        assert!(sequence.settled());
    }

    fn queued(action: Action, number: u64) -> Queued {
        Queued { action, number }
    }

    #[test]
    fn coalesces_only_runs_of_activity() {
        let input = Action::Activity(ActivityKind::Input);
        let caret = Action::Activity(ActivityKind::CaretMoved);
        let batch = vec![
            queued(input, 1),
            queued(caret, 2),
            queued(Action::Accept, 3),
            queued(input, 4),
            queued(Action::Dismiss, 5),
            queued(Action::Dismiss, 6),
            queued(input, 7),
            queued(input, 8),
        ];
        assert_eq!(
            coalesce(batch),
            vec![
                queued(caret, 2),
                queued(Action::Accept, 3),
                queued(input, 4),
                queued(Action::Dismiss, 5),
                queued(Action::Dismiss, 6),
                queued(input, 8),
            ]
        );
        assert!(coalesce(Vec::new()).is_empty());
    }

    #[derive(Debug, PartialEq, Eq)]
    enum Call {
        Activity(ActivityKind),
        Accept,
        Dismiss,
    }

    struct Recorder {
        accepts: bool,
        calls: Mutex<Vec<Call>>,
    }

    impl Target for Recorder {
        fn activity(&self, kind: ActivityKind) {
            self.calls.lock().unwrap().push(Call::Activity(kind));
        }
        fn accept(&self) -> bool {
            self.calls.lock().unwrap().push(Call::Accept);
            self.accepts
        }
        fn dismiss(&self) {
            self.calls.lock().unwrap().push(Call::Dismiss);
        }
    }

    fn run(accepts: bool, actions: &[Action]) -> (Vec<Call>, Sequence) {
        let recorder = Recorder {
            accepts,
            calls: Mutex::default(),
        };
        let sequence = Sequence::default();
        let (sender, receiver) = mpsc::channel();
        for &action in actions {
            let number = sequence.post();
            sender.send(Queued { action, number }).unwrap();
        }
        drop(sender);
        run_worker(receiver, &recorder, &sequence, true, |_| {});
        (recorder.calls.into_inner().unwrap(), sequence)
    }

    #[test]
    fn the_worker_drives_the_engine_in_order_and_restarts_after_an_accept() {
        let (calls, sequence) = run(
            true,
            &[
                Action::Activity(ActivityKind::Input),
                Action::Activity(ActivityKind::FocusChanged),
                Action::Accept,
                Action::Activity(ActivityKind::CaretMoved),
                Action::Dismiss,
            ],
        );
        assert_eq!(
            calls,
            vec![
                Call::Dismiss,
                Call::Accept,
                Call::Activity(ActivityKind::Input),
                Call::Dismiss,
                Call::Dismiss,
            ]
        );
        assert!(sequence.settled());
    }

    #[test]
    fn mouse_activity_cancels_pending_input_and_backspace_restarts_it() {
        const VK_BACK: u32 = 0x08;
        let mouse = Action::Activity(mouse_activity(0, true).unwrap());
        let backspace = KeyFilter::new()
            .decide(down(VK_BACK, 0), || false, Modifiers::default)
            .action
            .unwrap();

        let (calls, _) = run(false, &[backspace, mouse]);
        assert_eq!(calls, vec![Call::Dismiss]);

        let (calls, _) = run(false, &[mouse, backspace]);
        assert_eq!(calls, vec![Call::Activity(ActivityKind::Input)]);
    }

    #[test]
    fn the_worker_does_not_restart_when_nothing_was_accepted() {
        let (calls, sequence) = run(false, &[Action::Accept]);
        assert_eq!(calls, vec![Call::Accept]);
        assert!(sequence.settled());
    }
}
