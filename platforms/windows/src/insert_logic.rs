//! How a suggestion is put into the field. Everything here is pure; `insert.rs` does the Win32
//! work.
//!
//! Three ways exist:
//!
//! 1. `Message`: a standard Windows edit control (`Edit`, `RichEdit*`) takes the text directly
//!    with `EM_REPLACESEL`, which also keeps undo working. It needs no focus tricks and cannot
//!    be confused by the keyboard state.
//! 2. `Paste`: any other field gets the text through the clipboard and Ctrl+V, and the previous
//!    clipboard is put back afterwards. This is the default because an IME that is on treats
//!    Unicode key events as typing: Japanese text came out as an unconfirmed composition.
//! 3. `Keys`: Unicode key events (`KEYEVENTF_UNICODE`), only when asked for with
//!    `TSUZUKI_INSERT_METHOD=keys`. They avoid the clipboard but go through the IME.
//!
//! No branch depends on an application: the choice follows the window class of the focused
//! control and what the system reports.

/// The longest text that is inserted, in UTF-16 code units. Candidates are far shorter.
pub const MAX_UNITS: usize = 1000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Method {
    Message,
    Keys,
    Paste,
}

/// A development override of the choice, from the environment variable `TSUZUKI_INSERT_METHOD`
/// (`auto`, `message`, `keys`, or `paste`). Anything else means `auto`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Preference {
    #[default]
    Auto,
    Force(Method),
}

impl Preference {
    pub fn parse(text: Option<&str>) -> Self {
        match text.map(|text| text.trim().to_ascii_lowercase()).as_deref() {
            Some("message") => Self::Force(Method::Message),
            Some("keys") => Self::Force(Method::Keys),
            Some("paste") => Self::Force(Method::Paste),
            _ => Self::Auto,
        }
    }
}

/// Standard edit controls and rich edit controls accept `EM_REPLACESEL`.
pub fn is_standard_edit(class_name: &str) -> bool {
    class_name.eq_ignore_ascii_case("Edit")
        || class_name
            .get(..8)
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case("RichEdit"))
}

/// The first method to try for the focused control. `unicode_window` is `IsWindowUnicode`: an
/// ANSI edit control would turn the text into code page bytes, so it gets the clipboard.
pub fn choose_method(class_name: &str, unicode_window: bool, preference: Preference) -> Method {
    match preference {
        Preference::Force(method) => method,
        Preference::Auto if unicode_window && is_standard_edit(class_name) => Method::Message,
        Preference::Auto => Method::Paste,
    }
}

/// Some Chromium rich-text editors discard leading ASCII spaces from pasted text.
/// Type those spaces before pasting the rest, which still uses the clipboard for IME safety.
pub fn paste_parts<'a>(
    class_name: &str,
    preference: Preference,
    text: &'a str,
) -> (&'a str, &'a str) {
    if preference == Preference::Auto
        && (class_name == "Chrome_RenderWidgetHostHWND"
            || class_name.starts_with("Chrome_WidgetWin_"))
    {
        let body = text.trim_start_matches(' ');
        if !body.is_empty() {
            return text.split_at(text.len() - body.len());
        }
    }
    ("", text)
}

/// Whether a failed attempt falls back to the next method. Only the key events fall back, and
/// only when the system took fewer events than were sent, so nothing is typed twice.
pub fn falls_back_to_paste(method: Method, sent: usize, expected: usize) -> bool {
    method == Method::Keys && sent < expected
}

/// Why a text is not inserted, or None when it is fine.
pub fn refuse(text: &str) -> Option<&'static str> {
    if text.is_empty() {
        Some("There is nothing to insert.")
    } else if text.encode_utf16().count() > MAX_UNITS {
        Some("The suggestion is too long to insert.")
    } else if text.chars().any(char::is_control) {
        // Candidates are single lines; a control character could act as a command.
        Some("The suggestion contains a control character.")
    } else {
        None
    }
}

/// One Unicode key event: the UTF-16 code unit and whether it is the release.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KeyEvent {
    pub unit: u16,
    pub release: bool,
}

/// The key events that type `text`: a press and a release for every UTF-16 code unit. A character
/// outside the Basic Multilingual Plane is sent as its two surrogate halves, which is how
/// applications receive it.
pub fn key_events(text: &str) -> Vec<KeyEvent> {
    text.encode_utf16()
        .flat_map(|unit| {
            [
                KeyEvent {
                    unit,
                    release: false,
                },
                KeyEvent {
                    unit,
                    release: true,
                },
            ]
        })
        .collect()
}

/// How long the clipboard stays replaced after Ctrl+V, in milliseconds. The target reads the
/// clipboard after the key arrives, so the old content is restored only after this wait.
pub const PASTE_HOLD_MS: u64 = 700;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn standard_edit_controls_are_recognized() {
        for name in [
            "Edit",
            "edit",
            "RichEdit20W",
            "RICHEDIT50W",
            "RichEditD2DPT",
        ] {
            assert!(is_standard_edit(name), "{name}");
        }
        for name in [
            "",
            "Ed",
            "EditX",
            "Chrome_RenderWidgetHostHWND",
            "Scintilla",
            "TextBox",
        ] {
            assert!(!is_standard_edit(name), "{name}");
        }
        // Multi-byte names never panic on the prefix check.
        assert!(!is_standard_edit("入力欄入力欄"));
    }

    #[test]
    fn chooses_the_method_from_the_control() {
        let auto = Preference::Auto;
        assert_eq!(choose_method("Edit", true, auto), Method::Message);
        assert_eq!(choose_method("RichEdit20W", true, auto), Method::Message);
        assert_eq!(choose_method("Edit", false, auto), Method::Paste);
        assert_eq!(
            choose_method("Chrome_WidgetWin_1", true, auto),
            Method::Paste
        );
        assert_eq!(choose_method("", true, auto), Method::Paste);
        assert_eq!(
            choose_method("Edit", true, Preference::Force(Method::Paste)),
            Method::Paste
        );
        assert_eq!(
            choose_method("Notepad", true, Preference::Force(Method::Keys)),
            Method::Keys
        );
    }

    #[test]
    fn parses_the_override() {
        assert_eq!(Preference::parse(None), Preference::Auto);
        assert_eq!(Preference::parse(Some("")), Preference::Auto);
        assert_eq!(Preference::parse(Some("auto")), Preference::Auto);
        assert_eq!(Preference::parse(Some("nonsense")), Preference::Auto);
        assert_eq!(
            Preference::parse(Some(" PASTE ")),
            Preference::Force(Method::Paste)
        );
        assert_eq!(
            Preference::parse(Some("keys")),
            Preference::Force(Method::Keys)
        );
        assert_eq!(
            Preference::parse(Some("Message")),
            Preference::Force(Method::Message)
        );
    }

    #[test]
    fn chromium_paste_types_leading_ascii_spaces_separately() {
        let chromium = "Chrome_RenderWidgetHostHWND";
        let auto = Preference::Auto;
        assert_eq!(paste_parts(chromium, auto, "  続き "), ("  ", "続き "));
        assert_eq!(paste_parts(chromium, auto, "続き"), ("", "続き"));
        assert_eq!(paste_parts(chromium, auto, "　続き"), ("", "　続き"));
        assert_eq!(paste_parts(chromium, auto, " "), ("", " "));
        assert_eq!(paste_parts("Edit", auto, " text"), ("", " text"));
        assert_eq!(
            paste_parts(chromium, Preference::Force(Method::Paste), " text"),
            ("", " text")
        );
    }

    #[test]
    fn only_a_short_key_send_falls_back() {
        assert!(falls_back_to_paste(Method::Keys, 3, 10));
        assert!(falls_back_to_paste(Method::Keys, 0, 10));
        assert!(!falls_back_to_paste(Method::Keys, 10, 10));
        assert!(!falls_back_to_paste(Method::Message, 0, 10));
        assert!(!falls_back_to_paste(Method::Paste, 0, 10));
    }

    #[test]
    fn refuses_text_that_should_not_be_typed() {
        assert!(refuse("続きを書きます").is_none());
        assert!(refuse(" and then").is_none());
        assert!(refuse("😀").is_none());
        assert!(refuse("").is_some());
        assert!(refuse("a\nb").is_some());
        assert!(refuse("tab\there").is_some());
        assert!(refuse("bell\u{7}").is_some());
        assert!(refuse(&"あ".repeat(MAX_UNITS)).is_none());
        assert!(refuse(&"あ".repeat(MAX_UNITS + 1)).is_some());
        // Counted in UTF-16 units, so a pair counts twice.
        assert!(refuse(&"😀".repeat(MAX_UNITS / 2 + 1)).is_some());
    }

    #[test]
    fn builds_press_and_release_for_each_code_unit() {
        let events = key_events("aあ");
        assert_eq!(events.len(), 4);
        assert_eq!(
            events[0],
            KeyEvent {
                unit: 'a' as u16,
                release: false
            }
        );
        assert_eq!(
            events[1],
            KeyEvent {
                unit: 'a' as u16,
                release: true
            }
        );
        assert_eq!(
            events[2],
            KeyEvent {
                unit: 'あ' as u16,
                release: false
            }
        );
        assert_eq!(
            events[3],
            KeyEvent {
                unit: 'あ' as u16,
                release: true
            }
        );
        // An emoji is two surrogate halves, each pressed and released in order.
        let emoji = key_events("😀");
        assert_eq!(emoji.len(), 4);
        assert_eq!(emoji[0].unit, 0xD83D);
        assert_eq!(emoji[2].unit, 0xDE00);
        assert!(key_events("").is_empty());
    }
}
