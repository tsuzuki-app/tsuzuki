//! Whether an input method (IME) composition is in progress in the focused field, kept free of
//! Win32 types so that it builds and is tested on every platform. `field.rs` and `input.rs` feed
//! it on Windows.
//!
//! While the user composes text with an IME (Japanese, Chinese, Korean, and others), the text
//! before the caret is not final, and the IME owns Tab, Esc, Enter, Space, and the arrows: the
//! Microsoft and Google Japanese IMEs, for example, select their own prediction candidate with
//! Tab. Tsuzuki therefore neither predicts nor keeps a suggestion during a composition; the
//! capture stops with `ime-composition`.
//!
//! Windows offers no way to read another process's composition that works for every
//! application: IMM32 (`ImmGetContext`, `ImmGetCompositionString`) only works within the
//! process that owns the window, and TSF (`ITfThreadMgr`, `ITfContext`) only within the thread.
//! `EVENT_OBJECT_IME_SHOW` and friends are not raised by common IMEs, and the candidate windows
//! are private classes of each IME. So two standard signals are combined:
//!
//! 1. UI Automation's `TextEditPattern` (`IUIAutomationTextEditPattern::GetActiveComposition`,
//!    Windows 8 and later). Where the field supports it (Chromium, Edge, and Electron apps, among
//!    others), it decides. Chromium is the exception, because it can keep reporting text as being
//!    composed after it was committed (Gemini does this). Its report of
//!    a composition therefore only counts while the second signal does not rule it out
//!    ([`composition`]).
//! 2. Otherwise, the IME state of the focused window, which works for IMM32 and TSF IMEs alike
//!    across processes (`WM_IME_CONTROL` with `IMC_GETOPENSTATUS` and `IMC_GETCONVERSIONMODE`
//!    sent to `ImmGetDefaultIMEWnd`), together with the keys the keyboard hook saw: an IME that
//!    is open and converts keys composes every character key typed since the last key that
//!    commits (Enter), the last IME on/off key, mouse click, or window switch. This errs on the
//!    side of "composing": a composition that was emptied with Backspace or cancelled with Esc
//!    only counts as ended at the next Enter, click, or window switch, which delays a
//!    suggestion but never shows one over a composition.
//!
//! The keyboard hook decides Tab and Esc synchronously, without calls into other processes. It
//! needs no IME query of its own: a suggestion is only shown after a capture that found no
//! composition, and the first key of a new composition is a key-down that hides the
//! suggestion. As a second line of defense, the gate also remembers how many character keys had
//! been typed when the field was read ([`ImeKeys::mark`]), and Tab and Esc never act after a
//! later one ([`ImeKeys::typed_since`]).

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

/// `IME_CMODE_NATIVE`: the IME converts keys to the native script (kana, hanzi, hangul).
pub const IME_CMODE_NATIVE: u32 = 0x0001;
/// `IME_CMODE_FULLSHAPE`: the IME converts keys to full-width characters.
pub const IME_CMODE_FULLSHAPE: u32 = 0x0008;

/// What a key does to a composition that the IME may be building.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyRole {
    /// A character key without Ctrl, Alt, or Windows: with an open IME, it starts or extends a
    /// composition.
    Compose,
    /// A key that commits or ends any composition: Enter, and the keys that turn the IME on or
    /// off.
    Ends,
    /// Anything else: Space, Backspace, the arrows, Tab, and Esc edit or convert a composition
    /// in most IMEs without ending it for sure, and shortcuts are left to the application.
    Neutral,
}

const VK_RETURN: u32 = 0x0D;
/// `VK_IME_ON` and `VK_IME_OFF`.
const VK_IME_ON: u32 = 0x16;
const VK_IME_OFF: u32 = 0x1A;
/// `VK_OEM_AUTO` and `VK_OEM_ENLW`: the Japanese keyboard's half-width/full-width key, which
/// turns the IME on and off and reports these two codes alternately.
const VK_OEM_AUTO: u32 = 0xF3;
const VK_OEM_ENLW: u32 = 0xF4;

/// Whether a virtual key types a character: digits, letters, the numeric keypad, and the OEM
/// punctuation keys of every layout.
pub fn is_character_key(vk: u32) -> bool {
    matches!(vk, 0x30..=0x39 | 0x41..=0x5A | 0x60..=0x6F | 0xBA..=0xC0 | 0xDB..=0xDF | 0xE2)
}

/// The role of a key-down. `shortcut` says whether Ctrl, Alt, or Windows is held; it is only
/// called for character keys.
pub fn key_role(vk: u32, shortcut: impl FnOnce() -> bool) -> KeyRole {
    match vk {
        VK_RETURN | VK_IME_ON | VK_IME_OFF | VK_OEM_AUTO | VK_OEM_ENLW => KeyRole::Ends,
        _ if is_character_key(vk) && !shortcut() => KeyRole::Compose,
        _ => KeyRole::Neutral,
    }
}

/// What the keyboard hook saw that matters for a composition, shared with the capture. The hook
/// thread writes it and the UI Automation thread reads it; every access is one atomic.
#[derive(Debug, Default)]
pub struct ImeKeys {
    /// How many character keys were typed since start.
    typed: AtomicU64,
    /// A character key was typed since the last key, click, or window switch that ends a
    /// composition.
    pending: AtomicBool,
    /// The last key committed a possible composition with Enter.
    committed: AtomicBool,
}

impl ImeKeys {
    pub fn new() -> std::sync::Arc<Self> {
        std::sync::Arc::new(Self::default())
    }

    /// Records a key-down typed by the user or another program (never Tsuzuki's own input).
    pub fn key_down(&self, vk: u32, shortcut: impl FnOnce() -> bool) {
        let committed = vk == VK_RETURN && self.pending();
        match key_role(vk, shortcut) {
            KeyRole::Compose => {
                self.typed.fetch_add(1, Ordering::SeqCst);
                self.pending.store(true, Ordering::SeqCst);
            }
            KeyRole::Ends => self.end(),
            KeyRole::Neutral => {}
        }
        self.committed.store(committed, Ordering::SeqCst);
    }

    /// Records a mouse click or a window switch, which commits a composition in every common
    /// IME.
    pub fn end(&self) {
        self.pending.store(false, Ordering::SeqCst);
        self.committed.store(false, Ordering::SeqCst);
    }

    /// Whether a character key was typed since the last end.
    pub fn pending(&self) -> bool {
        self.pending.load(Ordering::SeqCst)
    }

    // Only the Windows field reader asks; Linux builds this module for its tests.
    #[cfg_attr(not(windows), allow(dead_code))]
    pub(crate) fn just_committed(&self) -> bool {
        self.committed.load(Ordering::SeqCst)
    }

    /// The number of character keys typed so far, recorded when a field is read.
    pub fn mark(&self) -> u64 {
        self.typed.load(Ordering::SeqCst)
    }

    /// Whether a character key was typed after `mark` was taken.
    pub fn typed_since(&self, mark: u64) -> bool {
        self.mark() != mark
    }
}

/// The IME state of a window, from `WM_IME_CONTROL`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ImeStatus {
    /// `IMC_GETOPENSTATUS`: the IME is on.
    pub open: bool,
    /// `IMC_GETCONVERSIONMODE`: the `IME_CMODE_*` flags.
    pub conversion: u32,
}

impl ImeStatus {
    /// Whether character keys go into a composition: the IME is on and converts them to the
    /// native script or to full width. An IME that is on in its alphanumeric mode (as Chinese
    /// IMEs are after Shift) types characters directly.
    pub fn composes_keys(self) -> bool {
        self.open && self.conversion & (IME_CMODE_NATIVE | IME_CMODE_FULLSHAPE) != 0
    }
}

/// What the field's UI Automation `TextEditPattern` says.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TextEditComposition {
    /// The field does not support `TextEditPattern`, or reading it failed.
    Unsupported,
    /// The text of the active composition; empty or None when there is none. (Chromium returns
    /// no range before the first composition and an empty one after it.)
    Active(Option<String>),
}

/// How a composition was detected, for `--trace-native`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Evidence {
    /// `TextEditPattern` reported an active composition.
    TextEditPattern,
    /// The IME is on and converts keys, and character keys were typed since the last end.
    ImeOpenAndTyped,
}

impl Evidence {
    pub fn name(self) -> &'static str {
        match self {
            Self::TextEditPattern => "text-edit-pattern",
            Self::ImeOpenAndTyped => "ime-open-and-typed",
        }
    }
}

/// Whether a composition is in progress, and how that was found. `keys_pending` is
/// [`ImeKeys::pending`], or None without a keyboard hook; `status` is only read when keys are
/// pending.
///
/// `text_edit` decides when the field supports it, except that a composition reported by
/// `chromium` is taken to be left over from a committed one when no keys are pending, or when
/// the IME says that it does not compose them. Without a hook, or when the IME cannot be asked,
/// the report stands.
///
/// Without `TextEditPattern` the keys and the IME state decide, and an IME that cannot be asked
/// counts as no composition.
pub fn composition(
    text_edit: &TextEditComposition,
    chromium: bool,
    keys_pending: Option<bool>,
    status: impl FnOnce() -> Option<ImeStatus>,
) -> Option<Evidence> {
    match text_edit {
        TextEditComposition::Active(text) => {
            let reported = text.as_deref().is_some_and(|text| !text.is_empty());
            let left_over = || match keys_pending {
                None => false,
                Some(false) => true,
                Some(true) => status().is_some_and(|status| !status.composes_keys()),
            };
            (reported && !(chromium && left_over())).then_some(Evidence::TextEditPattern)
        }
        TextEditComposition::Unsupported => (keys_pending == Some(true)
            && status().is_some_and(ImeStatus::composes_keys))
        .then_some(Evidence::ImeOpenAndTyped),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HIRAGANA: ImeStatus = ImeStatus {
        open: true,
        conversion: IME_CMODE_NATIVE | IME_CMODE_FULLSHAPE,
    };

    #[test]
    fn character_keys_compose_unless_a_shortcut_modifier_is_held() {
        for vk in [
            0x30, 0x39, 0x41, 0x4B, 0x5A, 0x60, 0x6F, 0xBA, 0xC0, 0xDB, 0xDF, 0xE2,
        ] {
            assert_eq!(key_role(vk, || false), KeyRole::Compose, "{vk:#x}");
            assert_eq!(key_role(vk, || true), KeyRole::Neutral, "{vk:#x}");
        }
    }

    #[test]
    fn enter_and_ime_on_off_keys_end_a_composition() {
        for vk in [0x0D, 0x16, 0x1A, 0xF3, 0xF4] {
            assert_eq!(
                key_role(vk, || panic!("modifiers are not needed")),
                KeyRole::Ends,
                "{vk:#x}"
            );
        }
    }

    #[test]
    fn keys_that_edit_or_convert_a_composition_are_neutral() {
        // Tab, Esc, Space, Backspace, Delete, the arrows, Home, End, F6-F10, the convert and
        // nonconvert keys, the Hanja/Kanji key, modifiers, and VK_PACKET.
        for vk in [
            0x09, 0x1B, 0x20, 0x08, 0x2E, 0x25, 0x26, 0x27, 0x28, 0x24, 0x23, 0x75, 0x79, 0x1C,
            0x1D, 0x19, 0x15, 0x10, 0x11, 0x12, 0xA0, 0x5B, 0xE5, 0xE7,
        ] {
            assert_eq!(key_role(vk, || false), KeyRole::Neutral, "{vk:#x}");
        }
    }

    #[test]
    fn the_tracker_counts_character_keys_and_ends_on_enter_clicks_and_switches() {
        let keys = ImeKeys::default();
        assert!(!keys.pending());
        let start = keys.mark();
        keys.key_down(0x4B, || false);
        keys.key_down(0x41, || false);
        assert!(keys.pending());
        assert_eq!(keys.mark(), start + 2);
        assert!(keys.typed_since(start));
        let mark = keys.mark();
        assert!(!keys.typed_since(mark));

        // Space (convert), Backspace, Tab, and Esc keep the composition.
        for vk in [0x20, 0x08, 0x09, 0x1B] {
            keys.key_down(vk, || false);
            assert!(keys.pending(), "{vk:#x}");
        }
        assert!(!keys.typed_since(mark), "only character keys are counted");

        keys.key_down(0x0D, || false);
        assert!(!keys.pending(), "Enter commits");
        assert!(keys.just_committed());
        keys.key_down(0x41, || false);
        keys.end();
        assert!(!keys.pending(), "a click or a window switch commits");
        keys.key_down(0x53, || true);
        assert!(!keys.pending(), "a shortcut such as Ctrl+S types nothing");
        keys.key_down(0x41, || false);
        keys.key_down(0xF4, || false);
        assert!(!keys.pending(), "turning the IME off commits");
    }

    #[test]
    fn the_ime_composes_keys_when_on_in_a_converting_mode() {
        assert!(HIRAGANA.composes_keys());
        let full_width_alphanumeric = ImeStatus {
            open: true,
            conversion: IME_CMODE_FULLSHAPE,
        };
        assert!(full_width_alphanumeric.composes_keys());
        let chinese_english_mode = ImeStatus {
            open: true,
            conversion: 0,
        };
        assert!(!chinese_english_mode.composes_keys());
        let off = ImeStatus {
            open: false,
            ..HIRAGANA
        };
        assert!(!off.composes_keys());
    }

    #[test]
    fn text_edit_pattern_decides_when_supported() {
        let active = TextEditComposition::Active(Some("かんじ".into()));
        assert_eq!(
            composition(&active, false, Some(false), || panic!(
                "the IME is not asked"
            )),
            Some(Evidence::TextEditPattern)
        );
        for none in [
            TextEditComposition::Active(None),
            TextEditComposition::Active(Some(String::new())),
        ] {
            // Even with keys pending and the IME on: the field knows better.
            for chromium in [false, true] {
                assert_eq!(
                    composition(&none, chromium, Some(true), || panic!(
                        "the IME is not asked"
                    )),
                    None
                );
            }
        }
    }

    #[test]
    fn chromiums_report_is_left_over_unless_keys_may_be_composing() {
        // Gemini keeps reporting the committed text after Enter.
        let reported = TextEditComposition::Active(Some("つづき".into()));
        let check = |keys, status: Option<ImeStatus>| composition(&reported, true, keys, || status);
        assert_eq!(check(Some(false), Some(HIRAGANA)), None);
        assert_eq!(
            check(Some(true), Some(HIRAGANA)),
            Some(Evidence::TextEditPattern)
        );
        let off = ImeStatus {
            open: false,
            ..HIRAGANA
        };
        assert_eq!(check(Some(true), Some(off)), None);
        // Nothing rules the report out when the IME or the keys are unknown.
        assert_eq!(check(Some(true), None), Some(Evidence::TextEditPattern));
        assert_eq!(check(None, Some(off)), Some(Evidence::TextEditPattern));
    }

    #[test]
    fn without_text_edit_pattern_the_ime_state_and_the_keys_decide() {
        let unsupported = TextEditComposition::Unsupported;
        assert_eq!(
            composition(&unsupported, false, Some(true), || Some(HIRAGANA)),
            Some(Evidence::ImeOpenAndTyped)
        );
        assert_eq!(
            composition(&unsupported, false, Some(false), || panic!(
                "not asked without keys"
            )),
            None
        );
        assert_eq!(
            composition(&unsupported, false, None, || panic!(
                "not asked without a hook"
            )),
            None
        );
        let off = ImeStatus {
            open: false,
            ..HIRAGANA
        };
        assert_eq!(
            composition(&unsupported, true, Some(true), || Some(off)),
            None
        );
        assert_eq!(composition(&unsupported, false, Some(true), || None), None);
    }

    #[test]
    fn evidence_names() {
        assert_eq!(Evidence::TextEditPattern.name(), "text-edit-pattern");
        assert_eq!(Evidence::ImeOpenAndTyped.name(), "ime-open-and-typed");
    }
}
