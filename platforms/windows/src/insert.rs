//! Puts an accepted suggestion into the focused field. See `insert_logic` for the three methods
//! and when each is used; this file does the Win32 work and the checks that make it safe.
//!
//! Before anything is sent the foreground window must still be the one the suggestion was made
//! in, no modifier key may be held, and the focused control must not have changed while the
//! text was being sent. Every key event carries `OWN_INPUT_TAG`, so the input hook ignores it.

use crate::input_logic::OWN_INPUT_TAG;
use crate::insert_logic::{
    choose_method, falls_back_to_paste, key_events, paste_parts, refuse, Method, Preference,
    PASTE_HOLD_MS,
};
use std::ffi::c_void;
use std::mem::ManuallyDrop;
use std::sync::mpsc;
use std::time::{Duration, Instant};
use windows::core::{implement, w, Interface, BOOL, HRESULT, HSTRING};
use windows::Win32::Foundation::{
    E_FAIL, E_NOTIMPL, HGLOBAL, HWND, LPARAM, OLE_E_ADVISENOTSUPPORTED, S_OK, WPARAM,
};
use windows::Win32::System::Com::{
    IAdviseSink, IDataObject, IDataObject_Impl, IEnumFORMATETC, IEnumSTATDATA, DVASPECT_CONTENT,
    FORMATETC, STGMEDIUM, STGMEDIUM_0, TYMED_HGLOBAL,
};
use windows::Win32::System::DataExchange::RegisterClipboardFormatW;
use windows::Win32::System::Memory::{
    GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock, GMEM_MOVEABLE,
};
use windows::Win32::System::Ole::{
    OleFlushClipboard, OleGetClipboard, OleInitialize, OleSetClipboard, OleUninitialize,
    ReleaseStgMedium, CF_UNICODETEXT,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYBD_EVENT_FLAGS,
    KEYEVENTF_KEYUP, KEYEVENTF_UNICODE, VIRTUAL_KEY, VK_CONTROL, VK_LWIN, VK_MENU, VK_RWIN,
    VK_SHIFT,
};
use windows::Win32::UI::Shell::SHCreateStdEnumFmtEtc;
use windows::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, GetClassNameW, GetForegroundWindow, GetGUIThreadInfo, IsWindowUnicode,
    MsgWaitForMultipleObjectsEx, PeekMessageW, SendMessageTimeoutW, TranslateMessage,
    GUITHREADINFO, MSG, MWMO_INPUTAVAILABLE, PM_REMOVE, QS_ALLINPUT, SMTO_ABORTIFHUNG,
};

/// `EM_REPLACESEL`: replaces the selection with the text. With `wParam` 1 the change can be
/// undone.
const EM_REPLACESEL: u32 = 0x00C2;
/// How long a standard edit control may take to accept the text.
const MESSAGE_TIMEOUT_MS: u32 = 500;
/// How long `insert` waits for the paste thread to send Ctrl+V.
const PASTE_START_TIMEOUT: Duration = Duration::from_secs(2);
/// How long copying the previous clipboard may take. Its owner may render the data only when
/// asked, and nothing must be pasted after `insert` has given up waiting.
const COPY_TIMEOUT: Duration = Duration::from_millis(1500);

/// Clipboard content: the bytes of each format.
type Formats = Vec<(u16, Vec<u8>)>;

pub struct Inserter {
    preference: Preference,
}

impl Inserter {
    /// Reads the development override `TSUZUKI_INSERT_METHOD`.
    pub fn from_env() -> Self {
        let value = std::env::var("TSUZUKI_INSERT_METHOD").ok();
        Self {
            preference: Preference::parse(value.as_deref()),
        }
    }

    /// Inserts `text` at the caret of the field in the top-level window `target`. Returns the
    /// method that worked.
    #[cfg(test)]
    pub fn insert(&self, target: isize, text: &str) -> Result<Method, String> {
        self.insert_with_paste_style(target, text, false)
    }

    pub(crate) fn insert_with_paste_style(
        &self,
        target: isize,
        text: &str,
        plain: bool,
    ) -> Result<Method, String> {
        if let Some(reason) = refuse(text) {
            return Err(reason.into());
        }
        let focus = checked_focus(target)?;
        let (class_name, unicode) = describe(focus);
        let method = choose_method(&class_name, unicode, self.preference);
        log::trace!(target: crate::diag::NATIVE_TARGET, "native insert begin ({method:?})");
        let result = match method {
            Method::Message => send_message(target, focus, text).map(|()| Method::Message),
            Method::Keys => match send_keys(target, focus, text) {
                Ok(()) => Ok(Method::Keys),
                Err(KeysError::Short) => {
                    paste(target, focus, "", text, false).map(|()| Method::Paste)
                }
                Err(KeysError::Changed(message)) => Err(message),
            },
            Method::Paste => {
                let (prefix, body) = paste_parts(&class_name, self.preference, text);
                if !prefix.is_empty() {
                    log::trace!(target: crate::diag::NATIVE_TARGET, "typing leading spaces before paste");
                }
                let plain = plain && self.preference == Preference::Auto;
                paste(target, focus, prefix, body, plain).map(|()| Method::Paste)
            }
        };
        log::trace!(target: crate::diag::NATIVE_TARGET, "native insert end");
        result
    }
}

/// The focused control of the foreground window, if the foreground window is still `target`.
fn checked_focus(target: isize) -> Result<HWND, String> {
    let changed = || "Input focus changed.".to_owned();
    if target == 0 || unsafe { GetForegroundWindow() }.0 as isize != target {
        return Err(changed());
    }
    if modifier_held() {
        return Err("A modifier key is held down.".into());
    }
    focused_window().ok_or_else(changed)
}

fn focused_window() -> Option<HWND> {
    let mut info = GUITHREADINFO {
        cbSize: std::mem::size_of::<GUITHREADINFO>() as u32,
        ..Default::default()
    };
    unsafe { GetGUIThreadInfo(0, &mut info) }.ok()?;
    (!info.hwndFocus.0.is_null()).then_some(info.hwndFocus)
}

fn describe(window: HWND) -> (String, bool) {
    let mut name = [0u16; 256];
    let length = unsafe { GetClassNameW(window, &mut name) }.max(0) as usize;
    (
        String::from_utf16_lossy(&name[..length]),
        unsafe { IsWindowUnicode(window) }.as_bool(),
    )
}

fn modifier_held() -> bool {
    [VK_SHIFT, VK_CONTROL, VK_MENU, VK_LWIN, VK_RWIN]
        .iter()
        .any(|key| unsafe { GetAsyncKeyState(i32::from(key.0)) } < 0)
}

/// Whether the window in front and its focused control are still the ones that were checked.
fn unchanged(target: isize, focus: HWND) -> bool {
    unsafe { GetForegroundWindow() }.0 as isize == target && focused_window() == Some(focus)
}

fn send_message(target: isize, focus: HWND, text: &str) -> Result<(), String> {
    if !unchanged(target, focus) {
        return Err("Input focus changed.".into());
    }
    replace_selection(focus, text)
}

/// Replaces the selection of a standard edit control (the caret, when nothing is selected).
pub(crate) fn replace_selection(focus: HWND, text: &str) -> Result<(), String> {
    let wide = HSTRING::from(text);
    let mut result = 0usize;
    let answered = unsafe {
        SendMessageTimeoutW(
            focus,
            EM_REPLACESEL,
            WPARAM(1),
            LPARAM(wide.as_ptr() as isize),
            SMTO_ABORTIFHUNG,
            MESSAGE_TIMEOUT_MS,
            Some(&mut result),
        )
    };
    if answered.0 == 0 {
        Err("The field did not accept the text.".into())
    } else {
        Ok(())
    }
}

enum KeysError {
    /// The system took fewer key events than were sent.
    Short,
    /// The focus moved before anything was sent.
    Changed(String),
}

fn unicode_input(unit: u16, release: bool) -> INPUT {
    let flags = KEYEVENTF_UNICODE
        | if release {
            KEYEVENTF_KEYUP
        } else {
            KEYBD_EVENT_FLAGS(0)
        };
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: VIRTUAL_KEY(0),
                wScan: unit,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: OWN_INPUT_TAG,
            },
        },
    }
}

fn key_input(key: VIRTUAL_KEY, release: bool) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: key,
                wScan: 0,
                dwFlags: if release {
                    KEYEVENTF_KEYUP
                } else {
                    KEYBD_EVENT_FLAGS(0)
                },
                time: 0,
                dwExtraInfo: OWN_INPUT_TAG,
            },
        },
    }
}

/// Sends all events in one call, so that other input cannot be interleaved with the text.
fn send_all(inputs: &[INPUT]) -> usize {
    unsafe { SendInput(inputs, std::mem::size_of::<INPUT>() as i32) as usize }
}

fn send_keys(target: isize, focus: HWND, text: &str) -> Result<(), KeysError> {
    if !unchanged(target, focus) {
        return Err(KeysError::Changed("Input focus changed.".into()));
    }
    let inputs = key_events(text)
        .iter()
        .map(|event| unicode_input(event.unit, event.release))
        .collect::<Vec<_>>();
    let sent = send_all(&inputs);
    if falls_back_to_paste(Method::Keys, sent, inputs.len()) {
        // Some events may already have been typed. Release anything half-sent is not possible
        // for Unicode packets (each press has its release), so only report the shortfall.
        log::trace!(
            target: crate::diag::NATIVE_TARGET,
            "native insert sent {sent} of {} key events",
            inputs.len()
        );
        return Err(KeysError::Short);
    }
    Ok(())
}

/// Replaces the clipboard with the text, presses Ctrl+V, and puts a copy of the old content
/// back after a short wait. The clipboard is owned by a thread that stays alive and keeps
/// pumping messages until then, because the target asks the owner for the data through COM.
/// `insert` returns as soon as Ctrl+V has been sent; the thread finishes the restoring on its
/// own.
fn paste(target: isize, focus: HWND, prefix: &str, text: &str, plain: bool) -> Result<(), String> {
    let focus_value = focus.0 as isize;
    let text = text.to_owned();
    let mut inputs = key_events(prefix)
        .into_iter()
        .map(|event| unicode_input(event.unit, event.release))
        .collect::<Vec<_>>();
    inputs.push(key_input(VK_CONTROL, false));
    if plain {
        inputs.push(key_input(VK_SHIFT, false));
    }
    inputs.extend([
        key_input(VIRTUAL_KEY(0x56), false),
        key_input(VIRTUAL_KEY(0x56), true),
    ]);
    if plain {
        inputs.push(key_input(VK_SHIFT, true));
    }
    inputs.push(key_input(VK_CONTROL, true));
    let (reported, report) = mpsc::channel();
    std::thread::Builder::new()
        .name("tsuzuki-paste".into())
        .spawn(move || {
            let focus = HWND(focus_value as *mut c_void);
            hold_clipboard(
                &text,
                Duration::from_millis(PASTE_HOLD_MS),
                || {
                    if !unchanged(target, focus) || modifier_held() {
                        return Err("Input focus changed.".to_owned());
                    }
                    if send_all(&inputs) == inputs.len() {
                        Ok(())
                    } else {
                        Err("Could not send the paste shortcut.".to_owned())
                    }
                },
                |outcome| {
                    let _ = reported.send(outcome);
                },
            );
        })
        .map_err(|error| format!("Could not start the paste thread: {error}"))?;
    report
        .recv_timeout(PASTE_START_TIMEOUT)
        .map_err(|_| "The paste did not start in time.".to_owned())?
}

/// Runs on a thread of its own. Sets the clipboard to `text`, calls `trigger`, and reports its
/// result at once through `report` (exactly one report is made, also when something fails before
/// the trigger). Then it keeps pumping messages for `hold` and puts a copy of the previous
/// content back, unless something else has replaced ours in the meantime.
pub(crate) fn hold_clipboard(
    text: &str,
    hold: Duration,
    trigger: impl FnOnce() -> Result<(), String>,
    report: impl FnOnce(Result<(), String>),
) {
    if let Err(error) = unsafe { OleInitialize(None) } {
        report(Err(format!("OLE could not start: {error}")));
        return;
    }
    hold_clipboard_initialized(text, hold, trigger, report);
    unsafe { OleUninitialize() };
}

fn hold_clipboard_initialized(
    text: &str,
    hold: Duration,
    trigger: impl FnOnce() -> Result<(), String>,
    report: impl FnOnce(Result<(), String>),
) {
    // The content is copied before it is replaced: the object `OleGetClipboard` returns only
    // refers to it, so putting that object back does not bring the content back.
    let started = Instant::now();
    let previous = match copy_clipboard() {
        Ok(previous) if started.elapsed() < COPY_TIMEOUT => previous,
        Ok(_) => {
            report(Err("The clipboard took too long to copy.".into()));
            return;
        }
        Err(error) => {
            report(Err(format!("The clipboard is busy: {error}")));
            return;
        }
    };
    let ours: IDataObject = ClipboardData::text(text).into();
    if let Err(error) = retry(|| unsafe { OleSetClipboard(&ours) }) {
        report(Err(format!("Could not set the clipboard: {error}")));
        return;
    }
    report(trigger());
    pump_messages(hold);
    // `S_OK` means our data object is still the clipboard. If the user or another program has
    // copied something since, that newer content is kept.
    if unsafe { is_current_clipboard(&ours) } {
        if let Err(error) = restore_clipboard(previous) {
            log::info!("the clipboard was not restored: {error}");
        }
    }
}

/// Calls `job` up to five times until it succeeds. The clipboard can be busy for a moment when
/// another program has it open.
fn retry<T>(mut job: impl FnMut() -> windows::core::Result<T>) -> windows::core::Result<T> {
    let mut result = job();
    for _ in 1..5 {
        if result.is_ok() {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
        result = job();
    }
    result
}

fn global_format(id: u16) -> FORMATETC {
    FORMATETC {
        cfFormat: id,
        ptd: std::ptr::null_mut(),
        dwAspect: DVASPECT_CONTENT.0,
        lindex: -1,
        tymed: TYMED_HGLOBAL.0 as u32,
    }
}

/// Copies every clipboard format that is held in global memory, such as text, HTML, RTF,
/// device-independent bitmaps, and file lists. Other kinds, such as enhanced metafiles and
/// streamed files, are left out, as is a format that its owner fails to render.
fn copy_clipboard() -> windows::core::Result<Formats> {
    let data = retry(|| unsafe { OleGetClipboard() })?;
    // 1 is DATADIR_GET.
    let list = retry(|| unsafe { data.EnumFormatEtc(1) })?;
    // OLE describes the current owner in these two and adds new ones when the copy is put back.
    let ole = [w!("DataObject"), w!("Ole Private Data")]
        .map(|name| unsafe { RegisterClipboardFormatW(name) } as u16);
    let mut formats = Formats::new();
    loop {
        let mut next = [FORMATETC::default()];
        let mut fetched = 0u32;
        let _ = unsafe { list.Next(&mut next, Some(&mut fetched)) };
        if fetched == 0 {
            return Ok(formats);
        }
        let id = next[0].cfFormat;
        // 0x200 to 0x3FF are private and GDI object handles, not memory that can be copied.
        let skipped = next[0].tymed & TYMED_HGLOBAL.0 as u32 == 0
            || ole.contains(&id)
            || (0x0200..=0x03FF).contains(&id)
            || formats.iter().any(|(copied, _)| *copied == id);
        if skipped {
            continue;
        }
        if let Some(bytes) = copy_format(&data, id) {
            formats.push((id, bytes));
        }
    }
}

fn copy_format(data: &IDataObject, id: u16) -> Option<Vec<u8>> {
    let format = global_format(id);
    let mut medium = retry(|| unsafe { data.GetData(&format) }).ok()?;
    unsafe {
        let bytes = if medium.tymed == TYMED_HGLOBAL.0 as u32 {
            global_bytes(medium.u.hGlobal)
        } else {
            None
        };
        ReleaseStgMedium(&mut medium);
        bytes
    }
}

unsafe fn global_bytes(memory: HGLOBAL) -> Option<Vec<u8>> {
    unsafe {
        let size = GlobalSize(memory);
        let pointer = GlobalLock(memory) as *const u8;
        if pointer.is_null() {
            return None;
        }
        let bytes = std::slice::from_raw_parts(pointer, size).to_vec();
        let _ = GlobalUnlock(memory);
        Some(bytes)
    }
}

/// Puts copied content back and renders it into the clipboard itself, so that it stays after
/// this thread has ended. An empty copy empties the clipboard.
fn restore_clipboard(formats: Formats) -> windows::core::Result<()> {
    if formats.is_empty() {
        return retry(|| unsafe { OleSetClipboard(None) });
    }
    let data: IDataObject = ClipboardData::new(formats).into();
    retry(|| unsafe { OleSetClipboard(&data) })?;
    retry(|| unsafe { OleFlushClipboard() })
}

/// Whether `data` is still what the clipboard holds. The `windows` crate turns `S_FALSE` (it is
/// not) into `Ok`, like `S_OK`, so the raw function is called to tell the two apart.
unsafe fn is_current_clipboard(data: &IDataObject) -> bool {
    #[link(name = "ole32")]
    extern "system" {
        fn OleIsCurrentClipboard(data: *mut c_void) -> i32;
    }
    OleIsCurrentClipboard(data.as_raw()) == 0
}

/// Keeps COM and the window system serviced for `duration` on this thread.
fn pump_messages(duration: Duration) {
    let end = Instant::now() + duration;
    loop {
        let mut message = MSG::default();
        while unsafe { PeekMessageW(&mut message, None, 0, 0, PM_REMOVE) }.as_bool() {
            unsafe {
                let _ = TranslateMessage(&message);
                DispatchMessageW(&message);
            }
        }
        let remaining = end.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return;
        }
        unsafe {
            MsgWaitForMultipleObjectsEx(
                None,
                remaining.as_millis().min(u128::from(u32::MAX)) as u32,
                QS_ALLINPUT,
                MWMO_INPUTAVAILABLE,
            );
        }
    }
}

/// Clipboard content to offer, flagged so that clipboard history and cloud clipboard do not
/// record it.
#[implement(IDataObject)]
struct ClipboardData {
    formats: Formats,
}

impl ClipboardData {
    /// One Unicode text.
    fn text(text: &str) -> Self {
        let bytes = text
            .encode_utf16()
            .chain(Some(0))
            .flat_map(u16::to_le_bytes)
            .collect();
        Self::new(vec![(CF_UNICODETEXT.0, bytes)])
    }

    /// The given formats and the flag.
    fn new(mut formats: Formats) -> Self {
        let exclude =
            unsafe { RegisterClipboardFormatW(w!("ExcludeClipboardContentFromMonitorProcessing")) }
                as u16;
        if !formats.iter().any(|(id, _)| *id == exclude) {
            formats.push((exclude, vec![0]));
        }
        Self { formats }
    }

    fn format_list(&self) -> Vec<FORMATETC> {
        self.formats
            .iter()
            .map(|(id, _)| global_format(*id))
            .collect()
    }

    fn bytes_for(&self, format: u16) -> Option<&[u8]> {
        self.formats
            .iter()
            .find(|(id, _)| *id == format)
            .map(|(_, bytes)| bytes.as_slice())
    }
}

#[allow(non_snake_case)]
impl IDataObject_Impl for ClipboardData_Impl {
    fn GetData(&self, pformatetcin: *const FORMATETC) -> windows::core::Result<STGMEDIUM> {
        let wanted = unsafe { pformatetcin.as_ref() }.ok_or(E_FAIL)?;
        if wanted.tymed & TYMED_HGLOBAL.0 as u32 == 0 {
            return Err(windows::core::Error::from(
                windows::Win32::Foundation::DV_E_TYMED,
            ));
        }
        let bytes = self
            .bytes_for(wanted.cfFormat)
            .ok_or(windows::core::Error::from(
                windows::Win32::Foundation::DV_E_FORMATETC,
            ))?;
        unsafe {
            let memory: HGLOBAL = GlobalAlloc(GMEM_MOVEABLE, bytes.len())?;
            let target = GlobalLock(memory) as *mut u8;
            if target.is_null() {
                return Err(E_FAIL.into());
            }
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), target, bytes.len());
            let _ = GlobalUnlock(memory);
            Ok(STGMEDIUM {
                tymed: TYMED_HGLOBAL.0 as u32,
                u: STGMEDIUM_0 { hGlobal: memory },
                pUnkForRelease: ManuallyDrop::new(None),
            })
        }
    }

    fn GetDataHere(&self, _: *const FORMATETC, _: *mut STGMEDIUM) -> windows::core::Result<()> {
        Err(E_NOTIMPL.into())
    }

    fn QueryGetData(&self, pformatetc: *const FORMATETC) -> HRESULT {
        match unsafe { pformatetc.as_ref() } {
            Some(wanted)
                if wanted.tymed & TYMED_HGLOBAL.0 as u32 != 0
                    && self.bytes_for(wanted.cfFormat).is_some() =>
            {
                S_OK
            }
            Some(_) => windows::Win32::Foundation::DV_E_FORMATETC,
            None => E_FAIL,
        }
    }

    fn GetCanonicalFormatEtc(&self, _: *const FORMATETC, _: *mut FORMATETC) -> HRESULT {
        windows::Win32::Foundation::DATA_S_SAMEFORMATETC
    }

    fn SetData(
        &self,
        _: *const FORMATETC,
        _: *const STGMEDIUM,
        _: BOOL,
    ) -> windows::core::Result<()> {
        Err(E_NOTIMPL.into())
    }

    fn EnumFormatEtc(&self, direction: u32) -> windows::core::Result<IEnumFORMATETC> {
        // DATADIR_GET is 1; nothing can be set.
        if direction != 1 {
            return Err(E_NOTIMPL.into());
        }
        unsafe { SHCreateStdEnumFmtEtc(&self.format_list()) }
    }

    fn DAdvise(
        &self,
        _: *const FORMATETC,
        _: u32,
        _: windows::core::Ref<'_, IAdviseSink>,
    ) -> windows::core::Result<u32> {
        Err(OLE_E_ADVISENOTSUPPORTED.into())
    }

    fn DUnadvise(&self, _: u32) -> windows::core::Result<()> {
        Err(OLE_E_ADVISENOTSUPPORTED.into())
    }

    fn EnumDAdvise(&self) -> windows::core::Result<IEnumSTATDATA> {
        Err(OLE_E_ADVISENOTSUPPORTED.into())
    }
}

#[cfg(test)]
mod windows_tests;
