//! Reads real Win32 EDIT controls that the test creates in its own process. Most tests pass the
//! window and the element directly ([`Fixed`]), so they do not need the foreground; the one
//! that goes through the real focus skips when Windows does not let the test take the
//! foreground. No keys are injected and the mouse is not moved.
//!
//! One test reads a Windows Forms TextBox in a separate PowerShell process. UI Automation offers
//! that one without `TextPattern`, so it covers the edit-message path across processes.

use super::*;
use std::sync::mpsc;
use std::thread::{self, JoinHandle};
use windows::core::{w, HSTRING, PCWSTR};
use windows::Win32::Foundation::{LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{
    SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{EnableWindow, SetFocus};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DispatchMessageW, GetMessageW, GetWindowRect, PostMessageW,
    PostQuitMessage, RegisterClassW, SendMessageW, SetForegroundWindow, SetWindowTextW, ShowWindow,
    TranslateMessage, ES_AUTOVSCROLL, ES_MULTILINE, ES_PASSWORD, ES_READONLY, MSG,
    SW_SHOWNOACTIVATE, WINDOW_EX_STYLE, WINDOW_STYLE, WM_APP, WM_CLOSE, WM_DESTROY, WNDCLASSW,
    WS_BORDER, WS_CHILD, WS_OVERLAPPEDWINDOW, WS_VISIBLE,
};

const EM_SETSEL: u32 = 0x00B1;
const EM_SETPASSWORDCHAR: u32 = 0x00CC;
const EM_SCROLLCARET: u32 = 0x00B7;
const EM_POSFROMCHAR: u32 = 0x00D6;
/// Asks the fixture thread to bring its window to the front and focus the edit control.
const WM_FOCUS_EDIT: u32 = WM_APP + 7;

struct Fixture {
    top: HWND,
    edit: HWND,
    thread: Option<JoinHandle<()>>,
}

unsafe extern "system" fn fixture_proc(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    unsafe {
        match message {
            WM_FOCUS_EDIT => {
                let _ = SetForegroundWindow(window);
                let _ = SetFocus(Some(HWND(lparam.0 as *mut _)));
                LRESULT(0)
            }
            WM_DESTROY => {
                PostQuitMessage(0);
                LRESULT(0)
            }
            _ => DefWindowProcW(window, message, wparam, lparam),
        }
    }
}

impl Fixture {
    /// A top-level window with one EDIT control holding `text`, shown without activating it.
    /// Its own thread pumps messages, which the UI Automation proxy for EDIT needs.
    fn new(style: i32, text: &str) -> Fixture {
        // Like tsuzuki.exe, whose manifest asks for Per-Monitor V2. Fails harmlessly when the
        // awareness of this test process is already set.
        unsafe {
            let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        }
        let text = text.to_string();
        let (sender, receiver) = mpsc::channel();
        let thread = thread::spawn(move || unsafe {
            let module = GetModuleHandleW(None).expect("module handle");
            let class = WNDCLASSW {
                lpfnWndProc: Some(fixture_proc),
                hInstance: module.into(),
                lpszClassName: w!("Tsuzuki.Test.Field"),
                ..Default::default()
            };
            RegisterClassW(&class);
            let top = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                w!("Tsuzuki.Test.Field"),
                w!("Tsuzuki field test"),
                WS_OVERLAPPEDWINDOW,
                120,
                120,
                520,
                320,
                None,
                None,
                Some(module.into()),
                None,
            )
            .expect("top-level window");
            let edit = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                w!("EDIT"),
                PCWSTR::null(),
                WS_CHILD | WS_VISIBLE | WS_BORDER | WINDOW_STYLE(style as u32),
                10,
                10,
                460,
                220,
                Some(top),
                None,
                Some(module.into()),
                None,
            )
            .expect("edit control");
            SetWindowTextW(edit, &HSTRING::from(text.as_str())).expect("edit text");
            let _ = ShowWindow(top, SW_SHOWNOACTIVATE);
            sender
                .send((top.0 as isize, edit.0 as isize))
                .expect("handles");
            let mut message = MSG::default();
            while GetMessageW(&mut message, None, 0, 0).0 > 0 {
                let _ = TranslateMessage(&message);
                DispatchMessageW(&message);
            }
        });
        let (top, edit) = receiver.recv().expect("the fixture starts");
        Fixture {
            top: HWND(top as *mut _),
            edit: HWND(edit as *mut _),
            thread: Some(thread),
        }
    }

    fn multiline(text: &str) -> Fixture {
        Fixture::new(ES_MULTILINE | ES_AUTOVSCROLL, text)
    }

    fn select(&self, start: usize, end: usize) {
        unsafe {
            SendMessageW(
                self.edit,
                EM_SETSEL,
                Some(WPARAM(start)),
                Some(LPARAM(end as isize)),
            );
            // Without focus the control does not scroll to the caret by itself, and text out of
            // view has no rectangles.
            SendMessageW(self.edit, EM_SCROLLCARET, None, None);
        }
    }

    /// The screen position of the top-left corner of the character at `index`.
    fn char_position(&self, index: usize) -> POINT {
        let packed = unsafe { SendMessageW(self.edit, EM_POSFROMCHAR, Some(WPARAM(index)), None) };
        let mut point = POINT {
            x: (packed.0 & 0xFFFF) as u16 as i16 as i32,
            y: ((packed.0 >> 16) & 0xFFFF) as u16 as i16 as i32,
        };
        unsafe {
            let _ = ClientToScreen(self.edit, &mut point);
        }
        point
    }

    fn edit_rect(&self) -> RECT {
        let mut rect = RECT::default();
        unsafe { GetWindowRect(self.edit, &mut rect) }.expect("edit rectangle");
        rect
    }

    fn fixed(&self, reader: &FieldReader) -> Fixed {
        Fixed {
            window: self.top,
            element: unsafe { reader.automation.ElementFromHandle(self.edit) }
                .expect("the edit control's element"),
        }
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        unsafe {
            let _ = PostMessageW(Some(self.top), WM_CLOSE, WPARAM(0), LPARAM(0));
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn utf16_len(text: &str) -> usize {
    text.encode_utf16().count()
}

/// Held by the tests that take the foreground, so that they do not take it from each other.
static FOREGROUND: Mutex<()> = Mutex::new(());

fn hold_foreground() -> std::sync::MutexGuard<'static, ()> {
    FOREGROUND
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
}

/// Reads the fixture with a reader on this thread.
fn read(fixture: &Fixture) -> Outcome {
    let reader = FieldReader::new().expect("UI Automation starts");
    let fixed = fixture.fixed(&reader);
    reader.capture(Some(&fixed), None, None)
}

#[test]
fn reads_text_caret_and_extras_of_an_edit_control() {
    let text = "first line\r\nsecond  \r\nthird";
    let fixture = Fixture::multiline(text);
    let caret = utf16_len("first line\r\nsecond");
    fixture.select(caret, caret);
    let outcome = read(&fixture);
    // The UI Automation proxy reports a multi-line EDIT control as a document.
    assert_eq!(outcome.status.control, "ControlType.Document");
    assert_eq!(outcome.status.reason, Reason::Ready, "{}", outcome.status);
    let captured = outcome.captured.expect("a capture");
    let snapshot = &captured.snapshot;
    assert_eq!(snapshot.before, "first line\r\nsecond");
    assert_eq!(snapshot.after, "  \r\nthird");
    assert!(!snapshot.has_selection);
    assert_eq!(snapshot.direction, TextDirection::LeftToRight);
    assert_eq!(snapshot.image, None);

    // The suggestion starts where the next character (the first space) starts.
    let expected = fixture.char_position(caret);
    let anchor_x = snapshot.caret.x + snapshot.caret.width;
    assert!(
        (anchor_x - expected.x).abs() <= 3,
        "anchor x {anchor_x}, character at {}; {:?}",
        expected.x,
        outcome.geometry
    );
    assert!(
        (snapshot.caret.y - expected.y).abs() <= 3,
        "anchor y {}, character at {}",
        snapshot.caret.y,
        expected.y
    );
    assert!(
        (8..=80).contains(&snapshot.caret.height),
        "{:?}",
        snapshot.caret
    );

    let extras = &captured.extras;
    assert_eq!(extras.window, fixture.top.0 as isize);
    assert!((extras.field_right - fixture.edit_rect().right).abs() <= 1);
    let geometry = outcome.geometry.expect("geometry for --trace-native");
    assert!(geometry.starts_with("UIA="), "{geometry}");
}

#[test]
fn surrogate_pairs_and_long_text_are_cut_safely() {
    let text = format!("{}😀a", "x".repeat(4100));
    let fixture = Fixture::multiline(&text);
    let caret = utf16_len(&text);
    fixture.select(caret, caret);
    let outcome = read(&fixture);
    assert_eq!(outcome.status.reason, Reason::Ready, "{}", outcome.status);
    let snapshot = outcome.captured.expect("a capture").snapshot;
    assert_eq!(utf16_len(&snapshot.before), BEFORE_LIMIT);
    assert!(snapshot.before.ends_with("😀a"));
    assert_eq!(snapshot.after, "");

    // A cut that would start inside the pair drops its low half.
    let text = format!("😀{}", "y".repeat(BEFORE_LIMIT - 1));
    let fixture = Fixture::multiline(&text);
    let caret = utf16_len(&text);
    fixture.select(caret, caret);
    let snapshot = read(&fixture).captured.expect("a capture").snapshot;
    assert_eq!(snapshot.before, "y".repeat(BEFORE_LIMIT - 1));
}

#[test]
fn right_to_left_text_sets_the_direction() {
    let text = "שלום";
    let fixture = Fixture::multiline(text);
    fixture.select(utf16_len(text), utf16_len(text));
    let outcome = read(&fixture);
    assert_eq!(outcome.status.reason, Reason::Ready, "{}", outcome.status);
    let snapshot = outcome.captured.expect("a capture").snapshot;
    assert_eq!(snapshot.before, text);
    assert_eq!(snapshot.direction, TextDirection::RightToLeft);
}

#[test]
fn refuses_fields_that_cannot_take_a_suggestion() {
    let cases = [
        (
            "selection",
            ES_MULTILINE,
            "some text",
            (0, 4),
            Reason::NoSingleCaret,
        ),
        (
            "text after the caret",
            ES_MULTILINE,
            "some text",
            (4, 4),
            Reason::NoInlineSpace,
        ),
        (
            "password",
            ES_PASSWORD,
            "secret",
            (6, 6),
            Reason::PasswordOrDisabled,
        ),
        (
            "read-only",
            ES_MULTILINE | ES_READONLY,
            "fixed",
            (5, 5),
            Reason::ReadOnlyValue,
        ),
    ];
    for (name, style, text, (start, end), reason) in cases {
        let fixture = Fixture::new(style, text);
        fixture.select(start, end);
        let outcome = read(&fixture);
        assert_eq!(outcome.status.reason, reason, "{name}: {}", outcome.status);
        assert_eq!(outcome.status.error, None, "{name}");
        assert!(outcome.captured.is_none(), "{name}");
    }
}

#[test]
fn refuses_disabled_fields_and_the_excluded_process() {
    let fixture = Fixture::multiline("text");
    fixture.select(4, 4);
    let reader = FieldReader::new().expect("UI Automation starts");
    let fixed = fixture.fixed(&reader);
    let own = unsafe { GetCurrentProcessId() };
    let outcome = reader.capture(Some(&fixed), Some(own), None);
    assert_eq!(outcome.status.reason, Reason::OwnOrUnknownWindow);
    assert_eq!(outcome.status.control, "-");
    assert!(outcome.captured.is_none());
    assert_eq!(
        reader
            .capture(Some(&fixed), Some(own + 1), None)
            .status
            .reason,
        Reason::Ready
    );

    unsafe {
        let _ = EnableWindow(fixture.edit, false);
    }
    let outcome = reader.capture(Some(&fixed), None, None);
    assert_eq!(outcome.status.reason, Reason::PasswordOrDisabled);
    assert!(outcome.captured.is_none());
}

#[test]
fn the_capture_thread_reads_fields_repeatedly() {
    let text = "on the capture thread";
    let fixture = Fixture::multiline(text);
    fixture.select(utf16_len(text), utf16_len(text));
    let capture = FieldCapture::with_exclusion(None, false, false);
    assert!(
        capture.worker.is_some(),
        "UI Automation starts on its thread"
    );
    for _ in 0..3 {
        let outcome = capture.capture_fixed(fixture.top.0 as isize, fixture.edit.0 as isize);
        assert_eq!(outcome.status.reason, Reason::Ready, "{}", outcome.status);
        assert_eq!(outcome.captured.expect("a capture").snapshot.before, text);
    }
    let own = FieldCapture::start(false, false);
    let outcome = own.capture_fixed(fixture.top.0 as isize, fixture.edit.0 as isize);
    assert_eq!(outcome.status.reason, Reason::OwnOrUnknownWindow);
}

#[test]
fn the_capture_thread_reads_the_real_focus() {
    let _foreground = hold_foreground();
    let text = "focused text";
    let fixture = Fixture::multiline(text);
    fixture.select(utf16_len(text), utf16_len(text));
    unsafe {
        SendMessageW(
            fixture.top,
            WM_FOCUS_EDIT,
            None,
            Some(LPARAM(fixture.edit.0 as isize)),
        );
    }
    if unsafe { GetForegroundWindow() } != fixture.top {
        eprintln!("skipped: this session does not let the test take the foreground");
        return;
    }
    let capture = FieldCapture::with_exclusion(None, false, false);
    let Some(captured) = capture.capture() else {
        // Focus can move away between the check and the capture (another window popped up).
        if unsafe { GetForegroundWindow() } != fixture.top {
            eprintln!("skipped: the foreground changed during the test");
            return;
        }
        panic!("the focused edit control was not captured");
    };
    assert_eq!(captured.snapshot.before, text);
    assert_eq!(captured.snapshot.after, "");
    assert_eq!(captured.extras.window, fixture.top.0 as isize);
    let expected = fixture.char_position(utf16_len(text) - 1);
    // The anchor is right of the last character.
    assert!(captured.snapshot.caret.x + captured.snapshot.caret.width > expected.x);

    // Clearing the focused control leaves a real Win32 caret on the empty first line.
    unsafe { SetWindowTextW(fixture.edit, w!("")) }.expect("clear edit");
    fixture.select(0, 0);
    let blank = capture.capture().expect("capture the empty focused edit");
    assert!(!blank.snapshot.has_text());
    assert!(blank.snapshot.caret.height > 0);
    assert_eq!(blank.extras.field_id, captured.extras.field_id);

    // Tsuzuki's own windows are never read.
    let own = FieldCapture::start(false, false);
    assert_eq!(own.capture(), None);
}

fn style_refusal(edit: &EditWindow) -> Option<Reason> {
    edit_style_refusal(
        edit.style(),
        edit.password_char().expect("the password character"),
    )
}

#[test]
fn edit_messages_read_the_text_around_the_caret() {
    let text = "first line\r\nsecond  \r\nthird";
    let fixture = Fixture::multiline(text);
    let caret = utf16_len("first line\r\nsecond");
    fixture.select(caret, caret);
    let edit = EditWindow::probe(fixture.edit).expect("an EDIT control says it is one");
    assert_eq!(style_refusal(&edit), None);
    let read = edit::read_text(&edit).expect("the text around the caret");
    assert_eq!(read.before, "first line\r\nsecond");
    assert_eq!(read.after, "  \r\nthird");
    assert!(!read.right_to_left);

    let long = format!("{}😀a", "x".repeat(4100));
    let fixture = Fixture::multiline(&long);
    fixture.select(utf16_len(&long), utf16_len(&long));
    let read = edit::read_text(&EditWindow::probe(fixture.edit).unwrap()).unwrap();
    assert_eq!(utf16_len(&read.before), BEFORE_LIMIT);
    assert!(read.before.ends_with("😀a"));

    let fixture = Fixture::multiline("שלום");
    fixture.select(4, 4);
    let read = edit::read_text(&EditWindow::probe(fixture.edit).unwrap()).unwrap();
    assert!(read.right_to_left);
}

#[test]
fn edit_messages_keep_the_refusals() {
    let fixture = Fixture::multiline("some text");
    let edit = EditWindow::probe(fixture.edit).unwrap();
    fixture.select(0, 4);
    assert_eq!(edit::read_text(&edit), Err(Reason::NoSingleCaret));
    fixture.select(4, 4);
    assert_eq!(edit::read_text(&edit), Err(Reason::NoInlineSpace));

    let fixture = Fixture::new(ES_PASSWORD, "secret");
    let edit = EditWindow::probe(fixture.edit).unwrap();
    assert_eq!(style_refusal(&edit), Some(Reason::PasswordOrDisabled));
    // A password character set later, as Windows Forms' PasswordChar does.
    let fixture = Fixture::multiline("secret");
    unsafe {
        SendMessageW(
            fixture.edit,
            EM_SETPASSWORDCHAR,
            Some(WPARAM(usize::from(b'*'))),
            None,
        );
    }
    let edit = EditWindow::probe(fixture.edit).unwrap();
    assert_eq!(style_refusal(&edit), Some(Reason::PasswordOrDisabled));
    let fixture = Fixture::new(ES_MULTILINE | ES_READONLY, "fixed");
    let edit = EditWindow::probe(fixture.edit).unwrap();
    assert_eq!(style_refusal(&edit), Some(Reason::ReadOnlyValue));
    // A window that is no edit control is not read with edit messages.
    assert!(EditWindow::probe(fixture.top).is_none());
    assert!(EditWindow::probe(HWND::default()).is_none());
}

/// A Windows Forms TextBox in a separate PowerShell process. It prints `Ready <form> <box>` once
/// it is shown, and closes when its input closes or after 60 seconds.
const WINDOWS_FORMS_FIXTURE: &str = r#"
Add-Type -AssemblyName System.Windows.Forms, System.Drawing
$form = [Windows.Forms.Form]::new()
$form.Text = 'Tsuzuki field test (Windows Forms)'
$form.StartPosition = 'Manual'
$form.Location = [Drawing.Point]::new(140, 140)
$form.Size = [Drawing.Size]::new(600, 200)
$box = [Windows.Forms.TextBox]::new()
$box.Multiline = $true
$box.Dock = 'Fill'
$box.Font = [Drawing.Font]::new('Segoe UI', 16)
$box.Text = "first line`r`nWindows Forms fixture"
$form.Controls.Add($box)
Add-Type -Namespace TsuzukiFieldTest -Name Focus -MemberDefinition @'
[DllImport("user32.dll")] static extern IntPtr GetForegroundWindow();
[DllImport("user32.dll")] static extern uint GetWindowThreadProcessId(IntPtr window, IntPtr process);
[DllImport("user32.dll")] static extern bool AttachThreadInput(uint from, uint to, bool attach);
[DllImport("user32.dll")] static extern bool SetForegroundWindow(IntPtr window);
[DllImport("kernel32.dll")] static extern uint GetCurrentThreadId();
public static System.Threading.Tasks.Task<string> InputClosed() {
    return System.Threading.Tasks.Task.Run(() => Console.In.ReadToEnd());
}
public static void Take(IntPtr window) {
    if (GetForegroundWindow() == window) return;
    uint front = GetWindowThreadProcessId(GetForegroundWindow(), IntPtr.Zero);
    uint own = GetCurrentThreadId();
    bool attached = front != own && AttachThreadInput(own, front, true);
    try { SetForegroundWindow(window); } finally { if (attached) AttachThreadInput(own, front, false); }
}
'@
$form.Show()
$form.Activate()
[TsuzukiFieldTest.Focus]::Take($form.Handle)
[void] $box.Focus()
$box.SelectionStart = $box.Text.Length
$box.SelectionLength = 0
[Windows.Forms.Application]::DoEvents()
[Console]::Out.WriteLine("Ready $($form.Handle.ToInt64()) $($box.Handle.ToInt64())")
[Console]::Out.Flush()
$closed = [TsuzukiFieldTest.Focus]::InputClosed()
$focusUntil = [DateTime]::UtcNow.AddSeconds(5)
$end = [DateTime]::UtcNow.AddSeconds(60)
while (-not $closed.IsCompleted -and [DateTime]::UtcNow -lt $end) {
    # Like the desktop E2E test: the fixture takes the foreground itself, for a few seconds.
    if ([DateTime]::UtcNow -lt $focusUntil) { [TsuzukiFieldTest.Focus]::Take($form.Handle) }
    [Windows.Forms.Application]::DoEvents()
    Start-Sleep -Milliseconds 20
}
$form.Close()
"#;

/// The PowerShell process of [`WINDOWS_FORMS_FIXTURE`] or [`IME_FIXTURE`], ended when dropped.
struct FormsProcess {
    child: std::process::Child,
    output: std::io::BufReader<std::process::ChildStdout>,
    form: HWND,
    edit: HWND,
    _script: tempfile::TempDir,
}

impl FormsProcess {
    fn start() -> Option<FormsProcess> {
        Self::start_script(WINDOWS_FORMS_FIXTURE)
    }

    fn start_script(script: &str) -> Option<FormsProcess> {
        use std::io::{BufRead, BufReader};
        use std::process::{Command, Stdio};
        let directory = tempfile::tempdir().ok()?;
        let path = directory.path().join("fixture.ps1");
        std::fs::write(&path, script).ok()?;
        let mut child = Command::new("powershell.exe")
            .args(["-NoProfile", "-STA", "-ExecutionPolicy", "Bypass", "-File"])
            .arg(&path)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .ok()?;
        let output = BufReader::new(child.stdout.take()?);
        let mut process = FormsProcess {
            child,
            output,
            form: HWND::default(),
            edit: HWND::default(),
            _script: directory,
        };
        let mut line = String::new();
        while process.output.read_line(&mut line).ok()? > 0 {
            if let Some(handles) = line.trim().strip_prefix("Ready ") {
                let mut handles = handles
                    .split_whitespace()
                    .map(|value| value.parse::<isize>().ok());
                process.form = HWND(handles.next()?? as *mut _);
                process.edit = HWND(handles.next()?? as *mut _);
                return Some(process);
            }
            line.clear();
        }
        None
    }

    /// Sends one line to [`IME_FIXTURE`] and returns its answer.
    fn command(&mut self, command: &str) -> Option<String> {
        use std::io::{BufRead, Write};
        let input = self.child.stdin.as_mut()?;
        writeln!(input, "{command}").ok()?;
        input.flush().ok()?;
        let mut line = String::new();
        (self.output.read_line(&mut line).ok()? > 0).then(|| line.trim().to_string())
    }
}

impl Drop for FormsProcess {
    fn drop(&mut self) {
        drop(self.child.stdin.take());
        for _ in 0..50 {
            if let Ok(Some(_)) = self.child.try_wait() {
                return;
            }
            thread::sleep(Duration::from_millis(100));
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[test]
fn reads_a_windows_forms_text_box_in_another_process() {
    let _foreground = hold_foreground();
    let Some(fixture) = FormsProcess::start() else {
        eprintln!("skipped: the Windows Forms fixture did not start");
        return;
    };
    let capture = FieldCapture::with_exclusion(None, false, false);
    let mut captured = None;
    for _ in 0..50 {
        // The fixture takes the foreground itself; this process may not be allowed to.
        if unsafe { GetForegroundWindow() } == fixture.form {
            if let Some(found) = capture.capture() {
                captured = Some(found);
                break;
            }
        }
        thread::sleep(Duration::from_millis(100));
    }
    let Some(captured) = captured else {
        if unsafe { GetForegroundWindow() } != fixture.form {
            eprintln!("skipped: this session does not let the test take the foreground");
            return;
        }
        panic!("the focused Windows Forms TextBox was not captured");
    };
    // Keys that someone types while the fixture has the focus land after the text.
    let before = &captured.snapshot.before;
    assert!(
        before.starts_with("first line\r\nWindows Forms fixture"),
        "{before:?}"
    );
    assert_eq!(captured.snapshot.after, "");
    assert!(!captured.snapshot.has_selection);
    assert_eq!(captured.extras.window, fixture.form.0 as isize);

    // The caret is the TextBox's Win32 caret: on the second line, inside the box.
    let mut field = RECT::default();
    unsafe { GetWindowRect(fixture.edit, &mut field) }.expect("the text box rectangle");
    let caret = captured.snapshot.caret;
    assert!(
        caret.x >= field.left && caret.x + caret.width <= field.right,
        "{caret:?} in {field:?}"
    );
    assert!(
        caret.y > field.top + caret.height / 2 && caret.y + caret.height <= field.bottom,
        "{caret:?} in {field:?}"
    );
    assert!((8..=80).contains(&caret.height), "{caret:?}");
    assert!(captured.extras.field_right >= caret.x + caret.width);
}

/// A Windows Forms TextBox with the IME turned on (`ImeMode = Hiragana`), in a separate
/// PowerShell process. It prints `Ready <form> <box>` once it is shown. Each input line
/// `keys <SendKeys text>` brings it to the front, types the keys with `SendKeys`, and prints
/// `done <open>`, where `<open>` says whether the box's IME is on. It closes when its input closes
/// or after 60 seconds.
const IME_FIXTURE: &str = r#"
Add-Type -AssemblyName System.Windows.Forms, System.Drawing
$form = [Windows.Forms.Form]::new()
$form.Text = 'Tsuzuki IME composition test'
$form.StartPosition = 'Manual'
$form.Location = [Drawing.Point]::new(160, 160)
$form.Size = [Drawing.Size]::new(600, 120)
$box = [Windows.Forms.TextBox]::new()
$box.Dock = 'Fill'
$box.Font = [Drawing.Font]::new('Segoe UI', 16)
$box.Text = 'abc '
$box.ImeMode = 'Hiragana'
$form.Controls.Add($box)
Add-Type -Namespace TsuzukiImeTest -Name Fixture -MemberDefinition @'
[DllImport("user32.dll")] static extern IntPtr GetForegroundWindow();
[DllImport("user32.dll")] static extern uint GetWindowThreadProcessId(IntPtr window, IntPtr process);
[DllImport("user32.dll")] static extern bool AttachThreadInput(uint from, uint to, bool attach);
[DllImport("user32.dll")] static extern bool SetForegroundWindow(IntPtr window);
[DllImport("kernel32.dll")] static extern uint GetCurrentThreadId();
[DllImport("imm32.dll")] static extern IntPtr ImmGetContext(IntPtr window);
[DllImport("imm32.dll")] static extern bool ImmGetOpenStatus(IntPtr context);
[DllImport("imm32.dll")] static extern bool ImmReleaseContext(IntPtr window, IntPtr context);
public static System.Collections.Concurrent.BlockingCollection<string> Lines() {
    var lines = new System.Collections.Concurrent.BlockingCollection<string>();
    System.Threading.Tasks.Task.Run(() => {
        string line;
        while ((line = Console.In.ReadLine()) != null) lines.Add(line);
        lines.CompleteAdding();
    });
    return lines;
}
public static void Take(IntPtr window) {
    if (GetForegroundWindow() == window) return;
    uint front = GetWindowThreadProcessId(GetForegroundWindow(), IntPtr.Zero);
    uint own = GetCurrentThreadId();
    bool attached = front != own && AttachThreadInput(own, front, true);
    try { SetForegroundWindow(window); } finally { if (attached) AttachThreadInput(own, front, false); }
}
public static bool Open(IntPtr window) {
    IntPtr context = ImmGetContext(window);
    if (context == IntPtr.Zero) return false;
    try { return ImmGetOpenStatus(context); } finally { ImmReleaseContext(window, context); }
}
'@
function Pump($ms) {
    $until = [DateTime]::UtcNow.AddMilliseconds($ms)
    while ([DateTime]::UtcNow -lt $until) { [Windows.Forms.Application]::DoEvents(); Start-Sleep -Milliseconds 20 }
}
$form.Show()
$form.Activate()
[TsuzukiImeTest.Fixture]::Take($form.Handle)
[void] $box.Focus()
$box.SelectionStart = $box.Text.Length
Pump 300
[Console]::Out.WriteLine("Ready $($form.Handle.ToInt64()) $($box.Handle.ToInt64())")
[Console]::Out.Flush()
$lines = [TsuzukiImeTest.Fixture]::Lines()
$end = [DateTime]::UtcNow.AddSeconds(60)
while (-not $lines.IsCompleted -and [DateTime]::UtcNow -lt $end) {
    $line = $null
    if ($lines.TryTake([ref] $line, 20)) {
        if ($line.StartsWith('keys ')) {
            [TsuzukiImeTest.Fixture]::Take($form.Handle)
            [void] $box.Focus()
            Pump 100
            [Windows.Forms.SendKeys]::SendWait($line.Substring(5))
            Pump 400
        }
        [Console]::Out.WriteLine("done $([TsuzukiImeTest.Fixture]::Open($box.Handle))")
        [Console]::Out.Flush()
    }
    [Windows.Forms.Application]::DoEvents()
}
$form.Close()
"#;

/// Types romaji into a TextBox whose Japanese (or other) IME is on, with the real keyboard hook
/// recording the keys: the capture refuses the field while the composition is open and reads it
/// again once Enter committed it. Skips when no IME that composes is on in the fixture or the
/// test cannot take the foreground. Fields with `TextEditPattern` (Chromium) take the other path,
/// which needs a browser and is checked by hand with `--diagnose-input`.
#[test]
fn an_open_ime_composition_is_refused_until_committed() {
    use crate::ime_logic::ImeKeys;
    use crate::input::{InputMonitor, SuggestionGate};
    use tsuzuki_core::{AppPaths, Engine};

    let _foreground = hold_foreground();
    let Some(mut fixture) = FormsProcess::start_script(IME_FIXTURE) else {
        eprintln!("skipped: the Windows Forms fixture did not start");
        return;
    };
    let form = fixture.form;
    let in_front = || unsafe { GetForegroundWindow() } == form;
    for _ in 0..30 {
        if in_front() {
            break;
        }
        thread::sleep(Duration::from_millis(100));
    }
    if !in_front() {
        eprintln!("skipped: this session does not let the test take the foreground");
        return;
    }
    let Some(status) = ime_status(fixture.form) else {
        eprintln!("skipped: the IME state could not be read");
        return;
    };
    if !status.composes_keys() {
        eprintln!("skipped: no IME that composes is on in the fixture ({status:?})");
        return;
    }

    let directory = tempfile::tempdir().expect("a temporary folder");
    let paths = AppPaths {
        config_dir: directory.path().join("config"),
        data_dir: directory.path().join("data"),
    };
    let engine =
        Engine::new(paths, Arc::new(crate::testing::NoHost::default())).expect("the engine starts");
    let keys = ImeKeys::new();
    let monitor =
        match InputMonitor::start(engine, SuggestionGate::new(), keys.clone(), false, |_| {}) {
            Ok(monitor) => monitor,
            Err(error) => {
                eprintln!("skipped: no keyboard hook ({error})");
                return;
            }
        };
    let capture = FieldCapture::with_exclusion(None, false, false).with_ime_keys(keys.clone());
    let edit = fixture.edit;
    let outcome = capture.capture_fixed(form.0 as isize, edit.0 as isize);
    assert_eq!(outcome.status.reason, Reason::Ready, "{}", outcome.status);
    assert!(!keys.pending());

    // "ka" opens a composition (か in Japanese), which the TextBox does not hold yet.
    let answer = fixture.command("keys ka").expect("the fixture typed");
    if !in_front() {
        eprintln!("skipped: the foreground changed during the test");
        return;
    }
    assert_eq!(answer, "done True", "the IME stayed on");
    assert!(keys.pending(), "the hook saw the keys");
    let outcome = capture.capture_fixed(form.0 as isize, edit.0 as isize);
    assert_eq!(
        outcome.status.reason,
        Reason::ImeComposition,
        "{}",
        outcome.status
    );
    assert_eq!(outcome.status.detail, Some("ime-open-and-typed"));
    assert!(outcome.captured.is_none());

    // Enter commits it, and the field is read again with the committed text.
    fixture.command("keys {ENTER}").expect("the fixture typed");
    if !in_front() {
        eprintln!("skipped: the foreground changed during the test");
        return;
    }
    assert!(!keys.pending(), "Enter ends the composition");
    let outcome = capture.capture_fixed(form.0 as isize, edit.0 as isize);
    assert_eq!(outcome.status.reason, Reason::Ready, "{}", outcome.status);
    let captured = outcome.captured.expect("a capture");
    let before = &captured.snapshot.before;
    assert!(
        before.starts_with("abc ") && before.chars().count() > 4,
        "the committed text is in the field: {before:?}"
    );
    assert_eq!(captured.extras.typed_mark, keys.mark());
    drop(monitor);
}
