//! Tests against a real edit control and the real clipboard. None of them sends input or needs
//! the foreground.

use super::*;
use std::sync::mpsc;
use std::thread::{self, JoinHandle};
use windows::Win32::Foundation::HWND;
use windows::Win32::System::Com::FORMATETC;
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DestroyWindow, DispatchMessageW, GetMessageW, GetWindowTextW,
    PostThreadMessageW, SendMessageW, TranslateMessage, ES_MULTILINE, MSG, WINDOW_EX_STYLE,
    WINDOW_STYLE, WM_QUIT, WS_OVERLAPPEDWINDOW,
};

const EM_SETSEL: u32 = 0x00B1;

/// A real EDIT control on a thread that pumps messages.
struct Edit {
    window: isize,
    thread_id: u32,
    thread: Option<JoinHandle<()>>,
}

impl Edit {
    fn new(text: &str) -> Self {
        let text = text.to_owned();
        let (sender, receiver) = mpsc::channel();
        let thread = thread::spawn(move || unsafe {
            let window = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                w!("EDIT"),
                &HSTRING::from(text),
                WINDOW_STYLE(WS_OVERLAPPEDWINDOW.0 | ES_MULTILINE as u32),
                0,
                0,
                400,
                200,
                None,
                None,
                None,
                None,
            )
            .expect("an edit control");
            sender
                .send((window.0 as isize, GetCurrentThreadId()))
                .expect("the test is waiting");
            let mut message = MSG::default();
            while GetMessageW(&mut message, None, 0, 0).as_bool() {
                let _ = TranslateMessage(&message);
                DispatchMessageW(&message);
            }
            let _ = DestroyWindow(window);
        });
        let (window, thread_id) = receiver.recv().expect("the control started");
        Self {
            window,
            thread_id,
            thread: Some(thread),
        }
    }

    fn handle(&self) -> HWND {
        HWND(self.window as *mut c_void)
    }

    fn text(&self) -> String {
        let mut buffer = [0u16; 512];
        let length = unsafe { GetWindowTextW(self.handle(), &mut buffer) }.max(0) as usize;
        String::from_utf16_lossy(&buffer[..length])
    }

    fn select(&self, start: usize, end: usize) {
        unsafe {
            SendMessageW(
                self.handle(),
                EM_SETSEL,
                Some(WPARAM(start)),
                Some(LPARAM(end as isize)),
            );
        }
    }
}

impl Drop for Edit {
    fn drop(&mut self) {
        unsafe {
            let _ = PostThreadMessageW(self.thread_id, WM_QUIT, WPARAM(0), LPARAM(0));
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

#[test]
fn a_standard_edit_control_takes_the_text_at_the_caret() {
    let edit = Edit::new("Hello");
    edit.select(5, 5);
    replace_selection(edit.handle(), " world、こんにちは😀").expect("the control accepts it");
    assert_eq!(edit.text(), "Hello world、こんにちは😀");
    // The caret moved to the end of the new text, so a second insertion follows it.
    replace_selection(edit.handle(), "!").expect("the control accepts it");
    assert_eq!(edit.text(), "Hello world、こんにちは😀!");
    // In the middle of the text it is inserted there, not appended.
    let middle = Edit::new("ab");
    middle.select(1, 1);
    replace_selection(middle.handle(), "X").expect("the control accepts it");
    assert_eq!(middle.text(), "aXb");
}

#[test]
fn an_edit_control_is_chosen_for_message_insertion() {
    let edit = Edit::new("");
    let (class_name, unicode) = describe(edit.handle());
    assert_eq!(class_name, "Edit");
    assert!(unicode);
    assert_eq!(
        choose_method(&class_name, unicode, Preference::Auto),
        Method::Message
    );
}

#[test]
fn refuses_when_the_window_is_not_the_one_in_front() {
    let inserter = Inserter {
        preference: Preference::Auto,
    };
    assert!(inserter.insert(0, "text").is_err());
    assert!(inserter.insert(0x7fff_ffff, "text").is_err());
    // A text that must not be typed is refused before anything else is looked at.
    let refused = inserter.insert(0x7fff_ffff, "a\nb").unwrap_err();
    assert!(refused.contains("control character"), "{refused}");
}

fn clipboard_text() -> Option<String> {
    unsafe {
        let data = retry(|| OleGetClipboard()).ok()?;
        let format = global_format(CF_UNICODETEXT.0);
        let mut medium = retry(|| data.GetData(&format)).ok()?;
        let memory = medium.u.hGlobal;
        let pointer = GlobalLock(memory) as *const u16;
        let text = (!pointer.is_null()).then(|| {
            let mut length = 0;
            while *pointer.add(length) != 0 {
                length += 1;
            }
            String::from_utf16_lossy(std::slice::from_raw_parts(pointer, length))
        });
        let _ = GlobalUnlock(memory);
        ReleaseStgMedium(&mut medium);
        text
    }
}

fn has_format(name: windows::core::PCWSTR) -> bool {
    unsafe {
        let Ok(data) = OleGetClipboard() else {
            return false;
        };
        let format = global_format(RegisterClipboardFormatW(name) as u16);
        data.QueryGetData(&format) == S_OK
    }
}

/// Runs on its own thread, like the real paste, with OLE started.
fn on_ole_thread<R: Send + 'static>(job: impl FnOnce() -> R + Send + 'static) -> R {
    thread::spawn(move || unsafe {
        OleInitialize(None).expect("OLE starts");
        let result = job();
        OleUninitialize();
        result
    })
    .join()
    .expect("the test thread finished")
}

/// Tests that share the one system clipboard run one at a time. They are skipped when the clipboard
/// cannot be opened at all, for example in a locked session.
static CLIPBOARD: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn clipboard_usable() -> bool {
    on_ole_thread(|| unsafe { OleGetClipboard() }.is_ok())
}

/// A format of this test, besides text, so that restoring more than text is checked.
fn extra_format() -> u16 {
    unsafe { RegisterClipboardFormatW(w!("Tsuzuki.Test.Format")) as u16 }
}

/// Puts known content on the clipboard for one test, so that losing it is noticed even when the
/// clipboard was empty before, and puts the user's own content back when dropped.
struct Known(Formats);

impl Known {
    fn set(formats: Formats) -> Self {
        on_ole_thread(move || {
            let users = copy_clipboard().expect("the clipboard can be copied");
            restore_clipboard(formats).expect("the clipboard can be set");
            Known(users)
        })
    }
}

impl Drop for Known {
    fn drop(&mut self) {
        let users = std::mem::take(&mut self.0);
        on_ole_thread(move || {
            let _ = restore_clipboard(users);
        });
    }
}

/// The text and the extra format that the tests expect to find again.
fn previous_content() -> Formats {
    let mut formats = ClipboardData::text("前のクリップボード").formats;
    formats.push((extra_format(), vec![1, 2, 3]));
    formats
}

/// Reads the clipboard on a new thread, after the thread that restored it has ended.
fn assert_previous_content_is_back() {
    assert_eq!(
        on_ole_thread(clipboard_text).as_deref(),
        Some("前のクリップボード")
    );
    let formats = on_ole_thread(|| copy_clipboard().expect("the clipboard can be copied"));
    let extra = extra_format();
    // Global memory may be larger than what was put into it.
    assert!(formats
        .iter()
        .any(|(id, bytes)| *id == extra && bytes.starts_with(&[1, 2, 3])));
}

#[test]
fn the_clipboard_holds_the_text_during_the_paste_and_the_old_content_comes_back() {
    let _guard = CLIPBOARD
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    if !clipboard_usable() {
        eprintln!("skipped: the clipboard cannot be opened in this session");
        return;
    }
    let _known = Known::set(previous_content());
    let seen = on_ole_thread(|| {
        let (answer, receive) = mpsc::channel();
        let during = std::cell::RefCell::new(None);
        // `hold_clipboard` calls the trigger on this thread while our text is on the clipboard.
        hold_clipboard(
            "続きの文章 😀",
            Duration::from_millis(150),
            || {
                *during.borrow_mut() = Some((
                    clipboard_text(),
                    has_format(w!("ExcludeClipboardContentFromMonitorProcessing")),
                ));
                Ok(())
            },
            |outcome| {
                let _ = answer.send(outcome);
            },
        );
        (receive.recv().expect("one report"), during.into_inner())
    });
    let (report, during) = seen;
    report.expect("the paste started");
    let (text, excluded) = during.expect("the trigger ran");
    assert_eq!(text.as_deref(), Some("続きの文章 😀"));
    assert!(excluded, "the clipboard history must be told to skip it");
    assert_previous_content_is_back();
}

#[test]
fn a_failing_trigger_is_reported_and_the_clipboard_still_comes_back() {
    let _guard = CLIPBOARD
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    if !clipboard_usable() {
        eprintln!("skipped: the clipboard cannot be opened in this session");
        return;
    }
    let _known = Known::set(previous_content());
    let report = on_ole_thread(|| {
        let (answer, receive) = mpsc::channel();
        hold_clipboard(
            "unused",
            Duration::from_millis(50),
            || Err("Input focus changed.".to_owned()),
            |outcome| {
                let _ = answer.send(outcome);
            },
        );
        receive.recv().expect("one report")
    });
    assert_eq!(report, Err("Input focus changed.".to_owned()));
    assert_previous_content_is_back();
}

#[test]
fn an_empty_clipboard_is_left_empty() {
    let _guard = CLIPBOARD
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    if !clipboard_usable() {
        eprintln!("skipped: the clipboard cannot be opened in this session");
        return;
    }
    let _known = Known::set(Vec::new());
    let report = on_ole_thread(|| {
        let (answer, receive) = mpsc::channel();
        hold_clipboard(
            "unused",
            Duration::from_millis(50),
            || Ok(()),
            |outcome| {
                let _ = answer.send(outcome);
            },
        );
        receive.recv().expect("one report")
    });
    assert_eq!(report, Ok(()));
    assert_eq!(on_ole_thread(clipboard_text), None);
}

#[test]
fn the_data_object_serves_unicode_text_and_the_exclusion_flag() {
    let data: IDataObject = ClipboardData::text("続き 😀").into();
    unsafe {
        let mut medium = data
            .GetData(&global_format(CF_UNICODETEXT.0))
            .expect("Unicode text is offered");
        let memory = medium.u.hGlobal;
        let pointer = GlobalLock(memory) as *const u16;
        assert!(!pointer.is_null());
        let units = "続き 😀".encode_utf16().count();
        let served = std::slice::from_raw_parts(pointer, units + 1);
        assert_eq!(String::from_utf16_lossy(&served[..units]), "続き 😀");
        assert_eq!(served[units], 0, "the text is terminated");
        let _ = GlobalUnlock(memory);
        ReleaseStgMedium(&mut medium);

        let exclude =
            RegisterClipboardFormatW(w!("ExcludeClipboardContentFromMonitorProcessing")) as u16;
        assert!(data.GetData(&global_format(exclude)).is_ok());
        assert_eq!(data.QueryGetData(&global_format(CF_UNICODETEXT.0)), S_OK);
        assert_eq!(data.QueryGetData(&global_format(exclude)), S_OK);
        // Plain ANSI text (CF_TEXT) is not offered; Windows converts from Unicode text itself.
        assert_ne!(data.QueryGetData(&global_format(1)), S_OK);
        assert!(data.GetData(&global_format(1)).is_err());
        // Only global memory is served.
        let mut stream = global_format(CF_UNICODETEXT.0);
        stream.tymed = 4; // TYMED_ISTREAM
        assert_ne!(data.QueryGetData(&stream), S_OK);
        assert!(data.GetData(&stream).is_err());
        // Two formats are listed, and nothing can be set on it.
        let list = data.EnumFormatEtc(1).expect("a format list");
        let mut formats = [FORMATETC::default(); 4];
        let mut fetched = 0u32;
        let _ = list.Next(&mut formats, Some(&mut fetched));
        assert_eq!(fetched, 2);
        assert!(data.EnumFormatEtc(2).is_err());
    }
}
