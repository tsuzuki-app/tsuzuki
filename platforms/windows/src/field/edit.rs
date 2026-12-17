//! Reads an edit control through its window messages, for Edit elements that UI Automation
//! offers without `TextPattern`; see `field_logic::reads_as_edit_control` for when that happens.
//!
//! The messages used here are all below `WM_USER`, so Windows copies their buffers across
//! processes. Each one waits at most [`MESSAGE_TIMEOUT_MS`] and gives up on a hung window.

use crate::field_logic::{
    edit_read_length, reads_as_edit_control, split_edit_text, EditText, Reason,
};
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::{
    GetClassNameW, GetWindowLongW, IsWindowUnicode, SendMessageTimeoutW, GWL_STYLE,
    SMTO_ABORTIFHUNG, WM_GETDLGCODE, WM_GETTEXT, WM_GETTEXTLENGTH,
};

const EM_GETSEL: u32 = 0x00B0;
const EM_GETPASSWORDCHAR: u32 = 0x00D2;
/// How long one message may take. A capture sends six; the caller gives up after 1.5 s anyway.
const MESSAGE_TIMEOUT_MS: u32 = 250;

/// A window that says it is an edit control.
pub(super) struct EditWindow(HWND);

impl EditWindow {
    /// The window, when [`reads_as_edit_control`] accepts it.
    pub fn probe(window: HWND) -> Option<Self> {
        if window.is_invalid() {
            return None;
        }
        let mut name = [0u16; 256];
        let length = unsafe { GetClassNameW(window, &mut name) }.max(0) as usize;
        let class_name = String::from_utf16_lossy(&name[..length]);
        let unicode = unsafe { IsWindowUnicode(window) }.as_bool();
        let dialog_code = send(window, WM_GETDLGCODE, 0, 0)?;
        reads_as_edit_control(dialog_code as usize, &class_name, unicode).then_some(Self(window))
    }

    pub fn style(&self) -> u32 {
        (unsafe { GetWindowLongW(self.0, GWL_STYLE) }) as u32
    }

    pub fn password_char(&self) -> Option<usize> {
        send(self.0, EM_GETPASSWORDCHAR, 0, 0).map(|char| char as usize)
    }

    /// The selection as start and end in UTF-16 code units, through the pointer form of
    /// `EM_GETSEL`, which is not limited to 16 bits.
    pub fn selection(&self) -> Option<(usize, usize)> {
        let (mut start, mut end) = (0u32, 0u32);
        send(
            self.0,
            EM_GETSEL,
            &mut start as *mut u32 as usize,
            &mut end as *mut u32 as isize,
        )?;
        Some((start as usize, end as usize))
    }

    /// The start of the text through the caret and [`AFTER_READ_LIMIT`] units after it, or None
    /// when it could not be read or the caret is too far in.
    ///
    /// [`AFTER_READ_LIMIT`]: crate::field_logic::AFTER_READ_LIMIT
    pub fn text_for(&self, caret: usize) -> Option<Vec<u16>> {
        let length = send(self.0, WM_GETTEXTLENGTH, 0, 0)?.max(0) as usize;
        let count = edit_read_length(caret, length)?;
        let mut buffer = vec![0u16; count + 1];
        let copied = send(
            self.0,
            WM_GETTEXT,
            buffer.len(),
            buffer.as_mut_ptr() as isize,
        )?
        .clamp(0, count as isize) as usize;
        buffer.truncate(copied);
        Some(buffer)
    }
}

/// Reads the text around the caret: the selection, then the text, then the selection again so
/// that an edit between the two reads is not taken for the caret's text.
pub(super) fn read_text(edit: &EditWindow) -> Result<EditText, Reason> {
    let (start, end) = edit.selection().ok_or(Reason::NoSingleCaret)?;
    if start != end {
        return Err(Reason::NoSingleCaret);
    }
    let text = edit.text_for(end).ok_or(Reason::NoBoundedPrefix)?;
    if edit.selection() != Some((start, end)) {
        return Err(Reason::NoSingleCaret);
    }
    split_edit_text(&text, start, end)
}

fn send(window: HWND, message: u32, wparam: usize, lparam: isize) -> Option<isize> {
    let mut result = 0usize;
    let answered = unsafe {
        SendMessageTimeoutW(
            window,
            message,
            WPARAM(wparam),
            LPARAM(lparam),
            SMTO_ABORTIFHUNG,
            MESSAGE_TIMEOUT_MS,
            Some(&mut result),
        )
    };
    (answered.0 != 0).then_some(result as isize)
}
