//! Reads the focused input field with UI Automation: the text around the caret, the caret
//! rectangle, and the text style, for `PlatformHost::capture` and `--diagnose-input`.
//!
//! This is a port of `Get-InputSnapshot` in `windows/Tsuzuki.Windows.ps1`; the decisions that
//! need no Windows types live in `field_logic` and are tested on every platform.
//!
//! Every UI Automation call runs on one long-lived thread ("tsuzuki-uia") in the multithreaded
//! COM apartment, never on the UI thread or in a hook: UI Automation calls cross into the target
//! process and can block for as long as its provider takes. The caller waits for at most
//! [`CAPTURE_TIMEOUT`]; see `capture_worker` for how a late or stuck capture is handled.

use crate::capture_info::{CaptureExtras, FontInfo, WrapArea};
use crate::capture_worker::{RunError, Worker};
use crate::field_logic::{
    assumed_line_height, caret_rect, caret_writable, choose_anchor, control_type_name, cut_after,
    cut_before, edit_style_refusal, empty_line_caret, empty_paragraph_caret, ends_ancestor_walk,
    ends_with_line_break, geometry_line, held_back, inline_anchor_bounds, inline_space,
    is_browser_exe, is_excluded_app_exe, is_excluded_process, is_exclusive_full_screen,
    is_firefox_exe, is_password_manager_exe, is_placeholder, is_private_browsing_title,
    is_private_chromium_name, is_right_to_left, is_slide_editor, loop_placeholder_tail,
    native_caret_inside, rects_from_doubles, restore_line_break, split_slide_text, text_end_caret,
    trailing_blank_line_caret, Diagnostics, EditText, IntRect, Reason, RectF, Report, Status,
    AFTER_LIMIT, AFTER_READ_LIMIT, ANCESTOR_DEPTH, BEFORE_LIMIT, BEFORE_READ_LIMIT,
    CHROMIUM_FRAMEWORK, CONTROL_TYPE_DOCUMENT, CONTROL_TYPE_EDIT,
};
use crate::ime_logic::{composition, Evidence, ImeKeys, ImeStatus, TextEditComposition};
use crate::overlay::editor_dpi;
use crate::tray_status::HeldBack;
use edit::EditWindow;
use powerpoint::PowerPoint;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tsuzuki_core::sites::is_sensitive_site;
use tsuzuki_core::{has_editor_text, InputSnapshot, TextDirection};
use windows::core::{Interface, Result, HRESULT};
use windows::Win32::Foundation::{HWND, LPARAM, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{ClientToScreen, MonitorFromWindow, MONITOR_DEFAULTTONEAREST};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED,
    SAFEARRAY,
};
use windows::Win32::System::Ole::{
    SafeArrayAccessData, SafeArrayDestroy, SafeArrayGetLBound, SafeArrayGetUBound,
    SafeArrayUnaccessData,
};
use windows::Win32::System::Threading::{
    GetCurrentProcessId, OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32,
    PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::System::Variant::{VariantClear, VARIANT, VT_BOOL, VT_BSTR, VT_I4, VT_R8};
use windows::Win32::UI::Accessibility::{
    CUIAutomation, CUIAutomation8, IUIAutomation, IUIAutomation2, IUIAutomationElement,
    IUIAutomationTextEditPattern, IUIAutomationTextPattern, IUIAutomationTextRange,
    IUIAutomationTreeWalker, IUIAutomationValuePattern, PropertyConditionFlags_MatchSubstring,
    TextPatternRangeEndpoint_End, TextPatternRangeEndpoint_Start, TextUnit_Character,
    TreeScope_Descendants, UIA_AutomationIdPropertyId, UIA_ClassNamePropertyId,
    UIA_ComboBoxControlTypeId, UIA_ControlTypePropertyId, UIA_FontNameAttributeId,
    UIA_FontSizeAttributeId, UIA_FontWeightAttributeId, UIA_ForegroundColorAttributeId,
    UIA_GroupControlTypeId, UIA_IsItalicAttributeId, UIA_IsReadOnlyAttributeId, UIA_NamePropertyId,
    UIA_TextControlTypeId, UIA_TextEditPatternId, UIA_TextPatternId, UIA_ValuePatternId,
};
use windows::Win32::UI::Input::Ime::ImmGetDefaultIMEWnd;
use windows::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};
use windows::Win32::UI::Shell::SHQueryUserNotificationState;
use windows::Win32::UI::WindowsAndMessaging::{
    GetAncestor, GetClassNameW, GetClientRect, GetForegroundWindow, GetGUIThreadInfo,
    GetWindowTextW, GetWindowThreadProcessId, SendMessageTimeoutW, GA_PARENT, GA_ROOT,
    GUITHREADINFO, SMTO_ABORTIFHUNG, SMTO_ERRORONEXIT,
};

/// How long `capture` waits for the UI Automation thread. A capture usually takes 10-300 ms;
/// the first access to a large Chromium, Electron, or Office document can take close to a
/// second while the provider builds its tree. The engine has already waited for the idle delay
/// (1 s by default), so a capture slower than this would show the suggestion too late to be
/// useful, and the next key press cancels it anyway.
pub const CAPTURE_TIMEOUT: Duration = Duration::from_millis(1500);
/// UI Automation's own limit for one cross-process call (the default is 20 s), so that a hung
/// provider frees the thread soon after the caller gave up instead of keeping it for 20 s.
const TRANSACTION_TIMEOUT_MS: u32 = 1500;
/// UI Automation's limit for connecting to a provider (the default is 2 s).
const CONNECTION_TIMEOUT_MS: u32 = 1500;
/// How many UTF-16 code units of the previous character are read to tell its direction.
const PREVIOUS_CHARACTER_READ: i32 = 8;
/// `WM_IME_CONTROL` and its `IMC_GETCONVERSIONMODE` and `IMC_GETOPENSTATUS` commands, sent to
/// the default IME window of the field's thread. Unlike `ImmGetContext`, this works across
/// processes, for IMM32 and TSF IMEs alike.
const WM_IME_CONTROL: u32 = 0x0283;
const IMC_GETCONVERSIONMODE: usize = 0x0001;
const IMC_GETOPENSTATUS: usize = 0x0005;
/// How long one IME state query may take. The IME window belongs to the field's thread, which
/// UI Automation has just reached.
const IME_QUERY_TIMEOUT_MS: u32 = 200;
/// How much of an active composition is read; only whether it is empty matters.
const COMPOSITION_READ: i32 = 8;

const NATIVE: &str = crate::diag::NATIVE_TARGET;

/// A successful capture.
#[derive(Clone, Debug, PartialEq)]
pub struct Captured {
    pub snapshot: InputSnapshot,
    pub extras: CaptureExtras,
}

/// The result of one capture on the UI Automation thread.
#[derive(Clone, Debug)]
pub struct Outcome {
    pub captured: Option<Captured>,
    pub status: Status,
    pub geometry: Option<String>,
}

/// The Windows Forms fixtures of the tests are PowerShell windows, which are otherwise excluded.
#[cfg(test)]
fn is_test_fixture(window: HWND) -> bool {
    let title = title_of(window);
    title.starts_with("Tsuzuki field test") || title.starts_with("Tsuzuki IME composition test")
}

#[cfg(not(test))]
fn is_test_fixture(_window: HWND) -> bool {
    false
}

/// Captures the focused field through the UI Automation thread and logs what it found.
pub struct FieldCapture {
    /// None when UI Automation could not be started; every capture then returns None.
    worker: Option<Worker<FieldReader>>,
    diagnostics: Mutex<Diagnostics>,
    /// Print status changes (`--diagnose-input`, `--log-to-console`).
    status_lines: bool,
    /// Print `--trace-native` lines.
    trace: bool,
    /// The process whose windows are never read: Tsuzuki itself.
    excluded_process: Option<u32>,
    /// The keys the keyboard hook saw, for telling an IME composition in fields without
    /// `TextEditPattern`. None without a hook (`--diagnose-input`), where only `TextEditPattern`
    /// detects a composition.
    ime_keys: Option<Arc<ImeKeys>>,
}

impl FieldCapture {
    /// Starts the UI Automation thread. Never fails: without UI Automation every capture
    /// returns None and the status says `uia-unavailable`.
    pub fn start(status_lines: bool, trace: bool) -> Self {
        Self::with_exclusion(Some(unsafe { GetCurrentProcessId() }), status_lines, trace)
    }

    /// Like [`FieldCapture::start`] with another excluded process; tests pass None to read
    /// their own windows.
    pub fn with_exclusion(excluded_process: Option<u32>, status_lines: bool, trace: bool) -> Self {
        let worker = match Worker::start("tsuzuki-uia", FieldReader::new) {
            Ok(worker) => Some(worker),
            Err(message) => {
                log::info!("input fields cannot be read: {message}");
                None
            }
        };
        Self {
            worker,
            diagnostics: Mutex::new(Diagnostics::default()),
            status_lines,
            trace,
            excluded_process,
            ime_keys: None,
        }
    }

    /// Uses the keys that the keyboard hook records to tell IME compositions (`ime_logic`).
    pub fn with_ime_keys(mut self, keys: Arc<ImeKeys>) -> Self {
        self.ime_keys = Some(keys);
        self
    }

    /// Reads the focused field. Returns None when there is no usable field or UI Automation did
    /// not answer within [`CAPTURE_TIMEOUT`].
    pub fn capture(&self) -> Option<Captured> {
        self.capture_with_reason().ok()
    }

    pub(crate) fn gmail_hint_visible(&self, window: isize) -> bool {
        self.worker.as_ref().is_some_and(|worker| {
            worker
                .run(Duration::from_millis(200), move |reader| {
                    let foreground = foreground(None);
                    foreground.0 as isize == window
                        && reader.gmail_refine_hint(foreground).unwrap_or(false)
                })
                .unwrap_or(false)
        })
    }

    pub(crate) fn capture_with_reason(&self) -> std::result::Result<Captured, Reason> {
        let window = unsafe { GetForegroundWindow() }.0 as isize;
        let input_tick = last_input_tick();
        let outcome = self.capture_outcome();
        let reason = outcome.status.reason;
        if self.status_lines || self.trace {
            let report = Report {
                window,
                input_tick,
                status: outcome.status,
                geometry: outcome.geometry,
            };
            let lines = self
                .diagnostics
                .lock()
                .unwrap_or_else(|poison| poison.into_inner())
                .observe(&report, self.status_lines, self.trace);
            // Logged on the caller's thread: a console write can block, and the UI Automation
            // thread must stay free.
            if let Some(line) = lines.status {
                log::info!("{line}");
            }
            for line in lines.trace {
                log::trace!(target: NATIVE, "{line}");
            }
        }
        outcome.captured.ok_or(reason)
    }

    /// Reports the same capture decisions as completion. Only share the executable's filename,
    /// the UI Automation status, and geometry. The snapshot itself never enters the report.
    pub(crate) fn diagnose_focus(&self) -> String {
        let window = foreground(None);
        let process = process_of(window);
        let outcome = self.capture_outcome();
        if foreground(None) != window || process_of(window) != process {
            return Status::new(Reason::ForegroundChanged).to_string();
        }
        let mut report = format!("UI Automation: {}", outcome.status);
        if let Some(exe) = process_exe(process) {
            if let Some(filename) = std::path::Path::new(&exe).file_name() {
                report = format!("App: {}\n{report}", filename.to_string_lossy());
            }
        }
        if let Some(geometry) = outcome.geometry {
            report.push_str(&format!("\nCaret geometry: {geometry}"));
        }
        report
    }

    fn capture_outcome(&self) -> Outcome {
        let Some(worker) = &self.worker else {
            return failed(Reason::Unavailable);
        };
        let excluded = self.excluded_process;
        let keys = self.ime_keys.clone();
        match worker.run(CAPTURE_TIMEOUT, move |reader: &mut FieldReader| {
            reader.capture(None, excluded, keys.as_deref())
        }) {
            Ok(outcome) => outcome,
            Err(RunError::Busy) => failed(Reason::Busy),
            Err(RunError::TimedOut) => failed(Reason::TimedOut),
            Err(RunError::Stopped) => failed(Reason::Unavailable),
        }
    }
}

#[cfg(test)]
impl FieldCapture {
    /// Reads the control `field` in the top-level `window` on the UI Automation thread, as if
    /// it had the focus.
    pub(crate) fn capture_fixed(&self, window: isize, field: isize) -> Outcome {
        let Some(worker) = &self.worker else {
            return failed(Reason::Unavailable);
        };
        let excluded = self.excluded_process;
        let keys = self.ime_keys.clone();
        let job = move |reader: &mut FieldReader| {
            let window = HWND(window as *mut _);
            match unsafe { reader.automation.ElementFromHandle(HWND(field as *mut _)) } {
                Ok(element) => {
                    reader.capture(Some(&Fixed { window, element }), excluded, keys.as_deref())
                }
                Err(_) => failed(Reason::NoFocusedElement),
            }
        };
        match worker.run(CAPTURE_TIMEOUT, job) {
            Ok(outcome) => outcome,
            Err(RunError::Busy) => failed(Reason::Busy),
            Err(RunError::TimedOut) => failed(Reason::TimedOut),
            Err(RunError::Stopped) => failed(Reason::Unavailable),
        }
    }
}

fn failed(reason: Reason) -> Outcome {
    Outcome {
        captured: None,
        status: Status::new(reason),
        geometry: None,
    }
}

fn last_input_tick() -> u32 {
    let mut info = LASTINPUTINFO {
        cbSize: size_of::<LASTINPUTINFO>() as u32,
        dwTime: 0,
    };
    if unsafe { GetLastInputInfo(&mut info) }.as_bool() {
        info.dwTime
    } else {
        0
    }
}

/// Leaves the COM apartment when dropped, on the thread that entered it.
struct Apartment;

impl Apartment {
    fn enter() -> std::result::Result<Self, String> {
        unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }
            .ok()
            .map(|()| Apartment)
            .map_err(|error| format!("COM did not start: {}", error.message()))
    }
}

impl Drop for Apartment {
    fn drop(&mut self) {
        unsafe { CoUninitialize() };
    }
}

/// A fixed window and element to read instead of the foreground window and the focused
/// element, for tests in which the test process cannot take the foreground.
#[cfg(test)]
pub(crate) struct Fixed {
    pub window: HWND,
    pub element: IUIAutomationElement,
}

#[cfg(not(test))]
pub(crate) enum Fixed {}

/// The UI Automation objects, owned by the UI Automation thread.
pub struct FieldReader {
    automation: IUIAutomation,
    walker: IUIAutomationTreeWalker,
    powerpoint: PowerPoint,
    /// Chromium windows already found to be private, by window handle. Only a window whose
    /// `BrowserRootView` was read is remembered, so a window that was not ready is asked again.
    private_windows: Mutex<std::collections::HashMap<isize, bool>>,
    /// Whether a browser window showed a sensitive site, by window handle and title. Only a window
    /// whose address bar was read is remembered; the title changes with the page.
    sensitive_sites: Mutex<std::collections::HashMap<(isize, String), bool>>,
    // Declared last so that it is dropped after the COM objects.
    _apartment: Apartment,
}

/// How far a capture got, for its status.
struct Progress {
    control: String,
    reason: Reason,
    detail: Option<&'static str>,
    geometry: Option<String>,
    /// `ImeKeys::mark` when the capture started.
    typed_mark: u64,
    /// A detected composition that stopped the capture.
    composing: Option<Evidence>,
}

impl FieldReader {
    /// Enters the multithreaded apartment and creates the `IUIAutomation` object. Call on the
    /// thread that will use it.
    pub fn new() -> std::result::Result<Self, String> {
        let apartment = Apartment::enter()?;
        // Creating the UI Automation object on two threads at the same time can fail with
        // E_FAIL, so creation is serialized within the process.
        static CREATION: Mutex<()> = Mutex::new(());
        let _creating = CREATION.lock().unwrap_or_else(|poison| poison.into_inner());
        let automation: IUIAutomation = unsafe {
            CoCreateInstance(&CUIAutomation8, None, CLSCTX_INPROC_SERVER)
                .or_else(|_| CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER))
        }
        .map_err(|error| {
            format!(
                "UI Automation did not start: {} ({:08X})",
                error.message(),
                error.code().0 as u32
            )
        })?;
        if let Ok(automation) = automation.cast::<IUIAutomation2>() {
            // Windows 8 and later. Failing to shorten the timeouts is not an error.
            unsafe {
                let _ = automation.SetTransactionTimeout(TRANSACTION_TIMEOUT_MS);
                let _ = automation.SetConnectionTimeout(CONNECTION_TIMEOUT_MS);
            }
        }
        let walker = unsafe { automation.RawViewWalker() }
            .map_err(|error| format!("UI Automation did not start: {}", error.message()))?;
        Ok(Self {
            automation,
            walker,
            powerpoint: PowerPoint::default(),
            private_windows: Mutex::default(),
            sensitive_sites: Mutex::default(),
            _apartment: apartment,
        })
    }

    /// Reads the focused field of the foreground window (or `fixed`). Windows of the
    /// `excluded` process are never read. `keys` are the keys the keyboard hook saw, for
    /// telling an IME composition.
    pub(crate) fn capture(
        &self,
        fixed: Option<&Fixed>,
        excluded: Option<u32>,
        keys: Option<&ImeKeys>,
    ) -> Outcome {
        let mut progress = Progress {
            control: "-".into(),
            reason: Reason::NoForegroundWindow,
            detail: None,
            geometry: None,
            // Taken first, so that any character key typed during or after the capture
            // disarms Tab and Esc for its suggestion.
            typed_mark: keys.map_or(0, ImeKeys::mark),
            composing: None,
        };
        let result = self.read(fixed, excluded, keys, &mut progress);
        if let Some(evidence) = progress.composing {
            progress.reason = Reason::ImeComposition;
            progress.detail = Some(evidence.name());
        }
        let error = match &result {
            Ok(_) => None,
            // A provider can disappear while focus changes.
            Err(error) => Some(error.code().0),
        };
        Outcome {
            captured: result.ok().flatten(),
            status: Status {
                control: progress.control,
                reason: progress.reason,
                error,
                detail: progress.detail,
            },
            geometry: progress.geometry,
        }
    }

    /// Whether the element that encloses `range` is `editor` itself, not one inside it.
    fn encloses_directly(
        &self,
        editor: &IUIAutomationElement,
        range: &IUIAutomationTextRange,
    ) -> Result<bool> {
        let enclosing = unsafe { range.GetEnclosingElement() }?;
        Ok(unsafe { self.automation.CompareElements(&enclosing, editor) }?.as_bool())
    }

    /// The right edge of the text element that holds the caret, as a caret rectangle,
    /// when the caret is at the end of that element's text.
    fn text_element_end(
        &self,
        editor: &IUIAutomationElement,
        pattern: &IUIAutomationTextPattern,
        caret: &IUIAutomationTextRange,
        field: IntRect,
    ) -> Result<Option<RectF>> {
        let enclosing = unsafe { caret.GetEnclosingElement() }?;
        if unsafe { enclosing.CurrentControlType() }?.0 != UIA_TextControlTypeId.0
            || unsafe { self.automation.CompareElements(editor, &enclosing) }?.as_bool()
        {
            return Ok(None);
        }
        let tail = unsafe { pattern.RangeFromChild(&enclosing) }?;
        unsafe {
            tail.MoveEndpointByRange(
                TextPatternRangeEndpoint_Start,
                caret,
                TextPatternRangeEndpoint_End,
            )
        }?;
        if !unsafe { tail.GetText(1) }?.is_empty() {
            return Ok(None);
        }
        let bounds = RectF::from_int(int_rect(unsafe { enclosing.CurrentBoundingRectangle() }?));
        Ok(text_end_caret(bounds, field))
    }

    /// Reads PowerPoint's editing window: the text from its object model, and the caret
    /// rectangle from the Win32 caret, which PowerPoint keeps while text is being edited.
    fn read_slide(
        &self,
        element: &IUIAutomationElement,
        window: HWND,
        fixed: Option<&Fixed>,
        progress: &mut Progress,
    ) -> Result<Option<Captured>> {
        progress.reason = Reason::NoObjectModel;
        let slide = match self.powerpoint.read() {
            Ok(slide) => slide,
            Err(powerpoint::Failure::NoCaret) => {
                progress.reason = Reason::NoSingleCaret;
                return Ok(None);
            }
            // The status shows the HRESULT.
            Err(powerpoint::Failure::Call(error)) => return Err(error),
            Err(powerpoint::Failure::Unanswered(why)) => {
                progress.detail = Some(why);
                return Ok(None);
            }
        };
        let text = match split_slide_text(&slide.text, slide.start, slide.length) {
            Ok(text) => text,
            Err(reason) => {
                progress.reason = reason;
                return Ok(None);
            }
        };
        let font = FontInfo {
            name: slide.font_name,
            ..FontInfo::default()
        };
        at_native_caret(element, window, fixed, progress, text, font)
    }

    /// Whether the window is a Chrome-style window in private mode. Chrome's title has no mark,
    /// but the name of its `BrowserRootView` in UI Automation ends with the mode in parentheses.
    fn is_private_chromium(&self, window: HWND, title: &str) -> bool {
        if !window_class(window).eq_ignore_ascii_case("Chrome_WidgetWin_1") {
            return false;
        }
        let key = window.0 as isize;
        let mut known = self
            .private_windows
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        if let Some(private) = known.get(&key) {
            return *private;
        }
        let root = (|| -> Result<Option<String>> {
            let element = unsafe { self.automation.ElementFromHandle(window) }?;
            let condition = unsafe {
                self.automation.CreatePropertyCondition(
                    UIA_ClassNamePropertyId,
                    &VARIANT::from(windows::core::BSTR::from("BrowserRootView")),
                )
            }?;
            let root = optional(unsafe { element.FindFirst(TreeScope_Descendants, &condition) })?;
            root.map(|root| unsafe { root.CurrentName() }.map(|name| name.to_string()))
                .transpose()
        })();
        let Ok(Some(name)) = root else {
            return false;
        };
        let private = is_private_chromium_name(title, &name);
        if known.len() >= 256 {
            known.clear();
        }
        known.insert(key, private);
        private
    }

    fn can_read_window(
        &self,
        window: HWND,
        excluded: Option<u32>,
        progress: &mut Progress,
    ) -> bool {
        progress.reason = Reason::OwnOrUnknownWindow;
        if is_excluded_process(process_of(window), excluded) {
            return false;
        }
        let exe = process_exe(process_of(window));
        progress.reason = Reason::PasswordManager;
        if exe.as_deref().is_some_and(is_password_manager_exe) {
            return false;
        }
        progress.reason = Reason::ExcludedApp;
        if exe.as_deref().is_some_and(is_excluded_app_exe) && !is_test_fixture(window) {
            return false;
        }
        progress.reason = Reason::FullScreen;
        if unsafe { SHQueryUserNotificationState() }
            .is_ok_and(|state| is_exclusive_full_screen(state.0))
        {
            return false;
        }
        progress.reason = Reason::PrivateBrowsing;
        let title = title_of(window);
        if is_private_browsing_title(&title) || self.is_private_chromium(window, &title) {
            return false;
        }
        progress.reason = Reason::SensitiveSite;
        !exe.as_deref().is_some_and(|exe| {
            is_browser_exe(exe) && self.on_sensitive_site(window, is_firefox_exe(exe), &title)
        })
    }

    /// Whether a browser window's address bar shows a site in [`tsuzuki_core::sites`]. Chrome's and
    /// Edge's address bar is the omnibox (Edge names it by its view ID), Firefox's is `urlbar-input`.
    /// Either shows the host even when it leaves out the scheme.
    fn on_sensitive_site(&self, window: HWND, firefox: bool, title: &str) -> bool {
        let key = (window.0 as isize, title.to_owned());
        let mut known = self
            .sensitive_sites
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        if let Some(sensitive) = known.get(&key) {
            return *sensitive;
        }
        let address = (|| -> Result<Option<String>> {
            let element = unsafe { self.automation.ElementFromHandle(window) }?;
            let property = |id, value: &str| unsafe {
                self.automation
                    .CreatePropertyCondition(id, &VARIANT::from(windows::core::BSTR::from(value)))
            };
            let condition = if firefox {
                property(UIA_AutomationIdPropertyId, "urlbar-input")?
            } else {
                let omnibox = property(UIA_ClassNamePropertyId, "OmniboxViewViews")?;
                let edge = property(UIA_AutomationIdPropertyId, "view_1017")?;
                unsafe { self.automation.CreateOrCondition(&omnibox, &edge) }?
            };
            let Some(bar) =
                optional(unsafe { element.FindFirst(TreeScope_Descendants, &condition) })?
            else {
                return Ok(None);
            };
            let Some(value) = optional(unsafe {
                bar.GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId)
            })?
            else {
                return Ok(None);
            };
            Ok(Some(unsafe { value.CurrentValue() }?.to_string()))
        })();
        let Ok(Some(address)) = address else {
            return false;
        };
        if address.trim().is_empty() {
            return false;
        }
        let sensitive = is_sensitive_site(&address);
        if known.len() >= 256 {
            known.clear();
        }
        known.insert(key, sensitive);
        sensitive
    }

    /// Checks whether the foreground field takes text without reading its contents or geometry,
    /// and whether a password manager, a private window or a password field holds completion back
    /// there.
    /// This runs on the tray's COM thread, independently of full input capture.
    pub(crate) fn has_writable_focus(&self) -> (bool, Option<HeldBack>) {
        let window = foreground(None);
        let mut progress = Progress {
            control: "-".into(),
            reason: Reason::NoForegroundWindow,
            detail: None,
            geometry: None,
            typed_mark: 0,
            composing: None,
        };
        if window.is_invalid() {
            return (false, None);
        }
        if !self.can_read_window(
            window,
            Some(unsafe { GetCurrentProcessId() }),
            &mut progress,
        ) {
            return (false, held_back(progress.reason));
        }
        let focused = self.writable_editor(window, &mut progress).unwrap_or(false)
            && foreground(None) == window;
        let held =
            (!focused && progress.reason == Reason::PasswordOrDisabled && self.focus_is_password())
                .then_some(HeldBack::PasswordField);
        (focused, held)
    }

    /// Whether the focused element is a password field (and not only a disabled one).
    fn focus_is_password(&self) -> bool {
        unsafe { self.automation.GetFocusedElement() }
            .and_then(|element| unsafe { element.CurrentIsPassword() })
            .is_ok_and(|password| password.as_bool())
    }

    fn writable_editor(&self, window: HWND, progress: &mut Progress) -> Result<bool> {
        let Some((element, control_type)) = self.focused_editor(window, None, progress)? else {
            return Ok(false);
        };
        let value = optional(unsafe {
            element.GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId)
        })?;
        if let Some(value) = &value {
            if unsafe { value.CurrentIsReadOnly() }?.as_bool() {
                return Ok(false);
            }
            if control_type == CONTROL_TYPE_EDIT {
                return Ok(true);
            }
        }
        if let Some(pattern) = optional(unsafe {
            element.GetCurrentPatternAs::<IUIAutomationTextPattern>(UIA_TextPatternId)
        })? {
            let selection = unsafe { pattern.GetSelection() }?;
            if unsafe { selection.Length() }? < 1 {
                return Ok(false);
            }
            let range = unsafe { selection.GetElement(0) }?;
            let read_only = unsafe { range.GetAttributeValue(UIA_IsReadOnlyAttributeId) }
                .map(|attribute| Variant(attribute).as_bool())
                .map_err(|_| ());
            return Ok(caret_writable(read_only, value.is_some()));
        }
        let handle = unsafe { element.CurrentNativeWindowHandle() }?;
        if is_slide_editor(
            &powerpoint::class_name(handle),
            &powerpoint::class_name(window),
        ) {
            return Ok(native_caret(window).is_some());
        }
        Ok(EditWindow::probe(handle).is_some_and(|edit| {
            edit.password_char()
                .is_some_and(|password| edit_style_refusal(edit.style(), password).is_none())
        }))
    }

    fn focused_editor(
        &self,
        window: HWND,
        fixed: Option<&Fixed>,
        progress: &mut Progress,
    ) -> Result<Option<(IUIAutomationElement, i32)>> {
        progress.reason = Reason::NoFocusedElement;
        let element = match focused(fixed) {
            Some(element) => Some(element),
            None => optional(unsafe { self.automation.GetFocusedElement() })?,
        };
        let Some(mut element) = element else {
            return Ok(None);
        };
        let mut control_type = unsafe { element.CurrentControlType() }?.0;
        progress.control = control_type_name(control_type);
        if control_type == CONTROL_TYPE_EDIT {
            let class = window_class(window);
            let address_bar = if class.starts_with("Chrome_WidgetWin_") {
                // Edge exposes the native omnibox view ID in UI Automation.
                unsafe { element.CurrentClassName() }? == "OmniboxViewViews"
                    || unsafe { element.CurrentAutomationId() }? == "view_1017"
            } else if class == "MozillaWindowClass" {
                unsafe { element.CurrentAutomationId() }? == "urlbar-input"
            } else {
                false
            };
            if address_bar && self.outside_browser_document(window, &element)? {
                progress.reason = Reason::BrowserAddressBar;
                return Ok(None);
            }
        }
        progress.reason = Reason::PasswordOrDisabled;
        if unsafe { element.CurrentIsPassword() }?.as_bool()
            || !unsafe { element.CurrentIsEnabled() }?.as_bool()
        {
            return Ok(None);
        }
        // Rich editors often focus a child (a paragraph or a text run); the Edit control that
        // holds it has the patterns.
        if control_type != CONTROL_TYPE_EDIT {
            let mut ancestor = element.clone();
            for _ in 0..ANCESTOR_DEPTH {
                let Some(parent) = optional(unsafe { self.walker.GetParentElement(&ancestor) })?
                else {
                    break;
                };
                ancestor = parent;
                if unsafe { ancestor.CurrentIsPassword() }?.as_bool() {
                    return Ok(None);
                }
                let ancestor_type = unsafe { ancestor.CurrentControlType() }?.0;
                if ends_ancestor_walk(ancestor_type) {
                    break;
                }
                if ancestor_type == CONTROL_TYPE_EDIT {
                    element = ancestor;
                    control_type = ancestor_type;
                    progress.control = control_type_name(control_type);
                    break;
                }
            }
        }
        if !unsafe { element.CurrentIsEnabled() }?.as_bool() {
            return Ok(None);
        }

        Ok(Some((element, control_type)))
    }

    fn outside_browser_document(
        &self,
        window: HWND,
        element: &IUIAutomationElement,
    ) -> Result<bool> {
        // A web page can use the same class or ID as a browser control.
        let root = unsafe { self.automation.ElementFromHandle(window) }?;
        let mut ancestor = element.clone();
        for _ in 0..128 {
            if unsafe { self.automation.CompareElements(&root, &ancestor) }?.as_bool() {
                return Ok(true);
            }
            if unsafe { ancestor.CurrentControlType() }?.0 == CONTROL_TYPE_DOCUMENT {
                break;
            }
            let Some(parent) = optional(unsafe { self.walker.GetParentElement(&ancestor) })? else {
                break;
            };
            ancestor = parent;
        }
        Ok(false)
    }

    fn gmail_refine_hint(&self, window: HWND) -> Result<bool> {
        // Gmail's live region is outside the editor, near the browser document root.
        let root = unsafe { self.automation.ElementFromHandle(window) }?;
        let name_contains = |text: &str| unsafe {
            self.automation.CreatePropertyConditionEx(
                UIA_NamePropertyId,
                &VARIANT::from(windows::core::BSTR::from(text)),
                PropertyConditionFlags_MatchSubstring,
            )
        };
        let english = name_contains("Tab to refine")?;
        let japanese = unsafe {
            self.automation.CreatePropertyCondition(
                UIA_NamePropertyId,
                &VARIANT::from(windows::core::BSTR::from(
                    "改良するには Tab キーを押してください、Esc キーで閉じる",
                )),
            )
        }?;
        let name = unsafe { self.automation.CreateOrCondition(&english, &japanese) }?;
        let text = unsafe {
            self.automation.CreatePropertyCondition(
                UIA_ControlTypePropertyId,
                &VARIANT::from(UIA_TextControlTypeId.0),
            )
        }?;
        let hint = unsafe { self.automation.CreateAndCondition(&text, &name) }?;
        Ok(optional(unsafe { root.FindFirst(TreeScope_Descendants, &hint) })?.is_some())
    }

    fn is_loop_canvas(&self, element: &IUIAutomationElement) -> Result<bool> {
        if !matches!(
            unsafe { element.CurrentName() }?.to_string().as_str(),
            "Canvas" | "キャンバス"
        ) {
            return Ok(false);
        }
        let mut ancestor = element.clone();
        for _ in 0..32 {
            if unsafe { ancestor.CurrentControlType() }?.0 == CONTROL_TYPE_DOCUMENT {
                let value = optional(unsafe {
                    ancestor.GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId)
                })?;
                if value.is_some_and(|value| {
                    unsafe { value.CurrentValue() }.is_ok_and(|url| {
                        url.to_string().starts_with("https://loop.cloud.microsoft/")
                    })
                }) {
                    return Ok(true);
                }
            }
            let Some(parent) = optional(unsafe { self.walker.GetParentElement(&ancestor) })? else {
                break;
            };
            ancestor = parent;
        }
        Ok(false)
    }

    fn read(
        &self,
        fixed: Option<&Fixed>,
        excluded: Option<u32>,
        keys: Option<&ImeKeys>,
        progress: &mut Progress,
    ) -> Result<Option<Captured>> {
        let window = foreground(fixed);
        if window.is_invalid() {
            return Ok(None);
        }
        if !self.can_read_window(window, excluded, progress) {
            return Ok(None);
        }

        let Some((element, control_type)) = self.focused_editor(window, fixed, progress)? else {
            return Ok(None);
        };

        progress.reason = Reason::ReadOnlyValue;
        let value = optional(unsafe {
            element.GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId)
        })?;
        let has_value = value.is_some();
        if let Some(value) = &value {
            if unsafe { value.CurrentIsReadOnly() }?.as_bool() {
                return Ok(None);
            }
        }

        // Text that the IME is still composing is not final, and the IME owns Tab and Esc
        // until it is committed or cancelled.
        progress.reason = Reason::ImeComposition;
        let chromium =
            unsafe { element.CurrentFrameworkId() }.is_ok_and(|id| id == CHROMIUM_FRAMEWORK);
        // Loop's accessibility ranges can lag behind an Enter that commits IME text.
        let loop_ime_commit = || {
            chromium
                && keys.is_some_and(ImeKeys::just_committed)
                && self.is_loop_canvas(&element).unwrap_or(false)
        };
        let text_edit = text_edit_composition(&element);
        let pending = keys.map(ImeKeys::pending);
        if let Some(evidence) = composition(&text_edit, chromium, pending, || ime_status(window)) {
            progress.composing = Some(evidence);
            if loop_ime_commit() {
                progress.reason = Reason::NoEditorGeometry;
            }
            return Ok(None);
        }

        progress.reason = Reason::NoTextPattern;
        let Some(pattern) = optional(unsafe {
            element.GetCurrentPatternAs::<IUIAutomationTextPattern>(UIA_TextPatternId)
        })?
        else {
            let handle = unsafe { element.CurrentNativeWindowHandle() }?;
            if is_slide_editor(
                &powerpoint::class_name(handle),
                &powerpoint::class_name(window),
            ) {
                return self.read_slide(&element, window, fixed, progress);
            }
            return read_edit_messages(&element, window, fixed, progress);
        };

        let start = TextPatternRangeEndpoint_Start;
        let end = TextPatternRangeEndpoint_End;
        progress.reason = Reason::NoSingleCaret;
        let selection = unsafe { pattern.GetSelection() }?;
        let selection_count = unsafe { selection.Length() }?;
        if selection_count != 1 {
            if selection_count == 0 && loop_ime_commit() {
                progress.reason = Reason::NoEditorGeometry;
            }
            return Ok(None);
        }
        let caret = unsafe { selection.GetElement(0) }?;
        if unsafe { caret.CompareEndpoints(start, &caret, end) }? != 0 {
            return Ok(None);
        }

        progress.reason = Reason::NoWritableCaret;
        let read_only = match unsafe { caret.GetAttributeValue(UIA_IsReadOnlyAttributeId) } {
            Ok(value) => Ok(Variant(value).as_bool()),
            Err(_) => Err(()),
        };
        if !caret_writable(read_only, has_value) {
            return Ok(None);
        }

        let mut following: Vec<u16> = Vec::new();
        progress.reason = Reason::NoBoundedPrefix;
        let document = unsafe { pattern.DocumentRange() }?;
        progress.reason = Reason::CaretBeforeEditor;
        if unsafe { caret.CompareEndpoints(start, &document, start) }? < 0 {
            return Ok(None);
        }
        let caret_to_end = unsafe { caret.CompareEndpoints(end, &document, end) }?;
        let text_caret = if caret_to_end > 0 {
            // Some writable providers report a caret after DocumentRange. Use the
            // document end for text and styling and retain the live caret for placement.
            progress.reason = Reason::CaretAfterEditor;
            if control_type != CONTROL_TYPE_EDIT
                && !(chromium
                    && (control_type == UIA_GroupControlTypeId.0
                        || (control_type == UIA_ComboBoxControlTypeId.0 && has_value)))
            {
                return Ok(None);
            }
            if control_type == UIA_ComboBoxControlTypeId.0
                && self.outside_browser_document(window, &element)?
            {
                return Ok(None);
            }
            let document_end = unsafe { document.Clone() }?;
            unsafe { document_end.MoveEndpointByRange(start, &document, end) }?;
            document_end
        } else {
            unsafe { caret.Clone() }?
        };
        let prefix = unsafe { text_caret.Clone() }?;
        let mut loop_placeholder = false;
        if caret_to_end < 0 {
            let tail = unsafe { caret.Clone() }?;
            unsafe { tail.MoveEndpointByRange(end, &document, end) }?;
            progress.reason = Reason::NoInlineSpace;
            following = unsafe { tail.GetText(AFTER_READ_LIMIT as i32) }?.to_vec();
            // A suggestion can only be drawn where the rest of the line is blank.
            let text = String::from_utf16_lossy(&following);
            if !inline_space(&text, AFTER_READ_LIMIT) {
                loop_placeholder = chromium
                    && loop_placeholder_tail(&text).is_some()
                    && self.is_loop_canvas(&element).unwrap_or(false);
                if !loop_placeholder {
                    return Ok(None);
                }
            }
        }
        unsafe {
            prefix.MoveEndpointByUnit(start, TextUnit_Character, -(BEFORE_LIMIT as i32))?;
            if prefix.CompareEndpoints(start, &document, start)? < 0 {
                prefix.MoveEndpointByRange(start, &document, start)?;
            }
        }
        progress.reason = Reason::PrefixTooLong;
        // A UI Automation character can be longer than one code unit, so up to twice the
        // limit is accepted before the cut.
        let context = unsafe { prefix.GetText(BEFORE_READ_LIMIT as i32 + 1) }?.to_vec();
        if context.len() > BEFORE_READ_LIMIT {
            return Ok(None);
        }
        let mut after = String::from_utf16_lossy(cut_after(&following, AFTER_LIMIT));
        let mut before = String::from_utf16_lossy(cut_before(&context, BEFORE_LIMIT));

        let mut caret_bounds = bounding_rects(&caret)
            .ok()
            .and_then(|rects| rects.first().copied());
        let mut inline_placeholder = None;
        if loop_placeholder {
            progress.reason = Reason::NoInlineSpace;
            // Loop puts its empty-line prompt inside Chromium's text range. Require its
            // zero-width paragraph marker so identical text typed by the user stays text.
            let marker = ['\u{200b}', '\u{feff}'];
            if !before.ends_with(marker) && !after.starts_with(marker) {
                return Ok(None);
            }
            let Some(anchor) = caret_bounds else {
                return Ok(None);
            };
            let prompt_units = after
                .split(['\r', '\n'])
                .next()
                .unwrap_or_default()
                .chars()
                .count();
            let prompt = unsafe { caret.Clone() }?;
            unsafe { prompt.MoveEndpointByUnit(end, TextUnit_Character, prompt_units as i32) }?;
            inline_placeholder = bounding_rects(&prompt)?
                .into_iter()
                .filter(|rect| {
                    rect.width > 1.0 && rect.top < anchor.bottom() && rect.bottom() > anchor.top
                })
                .max_by(|a, b| a.right().total_cmp(&b.right()))
                .and_then(caret_rect)
                .zip(caret_rect(anchor))
                .map(|(prompt, caret)| tsuzuki_core::Rect {
                    x: caret.x,
                    width: prompt
                        .x
                        .saturating_add(prompt.width)
                        .saturating_sub(caret.x),
                    ..prompt
                });
            if inline_placeholder.is_none() {
                return Ok(None);
            }
            after = loop_placeholder_tail(&after).unwrap_or_default().to_owned();
            before.truncate(before.trim_end_matches(marker).len());
            if !before.is_empty() && !ends_with_line_break(&before) {
                before.push('\n');
            }
        }
        let reported_caret = caret_bounds;
        // Only asked where a placeholder has to be told from typed text.
        let caret_unseen = chromium && !caret_bounds.is_some_and(|rect| rect.height > 0.0);
        let mut previous = None;
        let mut previous_apart = false;
        let mut use_right_edge = false;
        let mut right_to_left = false;
        if !before.is_empty() && (!ends_with_line_break(&before) || caret_unseen) {
            // Failures leave what was read so far, as in the old shell.
            let _ = (|| -> Result<()> {
                let last = unsafe { prefix.Clone() }?;
                unsafe {
                    last.MoveEndpointByRange(start, &prefix, end)?;
                    last.MoveEndpointByUnit(start, TextUnit_Character, -1)?;
                }
                previous = bounding_rects(&last)?.last().copied();
                if caret_unseen {
                    previous_apart = self.encloses_directly(&element, &last)?
                        && !self.encloses_directly(&element, &caret)?;
                    log::trace!(
                        target: NATIVE,
                        "previous character apart from the caret: {previous_apart}"
                    );
                }
                let text = unsafe { last.GetText(PREVIOUS_CHARACTER_READ) }?;
                right_to_left = is_right_to_left(&String::from_utf16_lossy(&text));
                use_right_edge = !right_to_left;
                Ok(())
            })();
        }

        progress.reason = Reason::NoEditorGeometry;
        let field = int_rect(unsafe { element.CurrentBoundingRectangle() }?);
        if caret_unseen && (previous_apart || ends_with_line_break(&before)) {
            // Chromium may omit the caret rectangle inside a separate empty paragraph.
            // Its enclosing element can still report the position of the line break.
            caret_bounds = (|| -> Result<Option<RectF>> {
                let enclosing = unsafe { caret.GetEnclosingElement() }?;
                if unsafe { self.automation.CompareElements(&element, &enclosing) }?.as_bool() {
                    return Ok(None);
                }
                let line = unsafe { pattern.RangeFromChild(&enclosing) }?;
                let text = unsafe { line.GetText(AFTER_READ_LIMIT as i32) }?;
                if text.len() >= AFTER_READ_LIMIT {
                    return Ok(None);
                }
                let text = String::from_utf16_lossy(&text);
                if !text.chars().all(char::is_whitespace) {
                    return Ok(None);
                }
                let bounds =
                    RectF::from_int(int_rect(unsafe { enclosing.CurrentBoundingRectangle() }?));
                let narrow = bounding_rects(&line)
                    .unwrap_or_default()
                    .into_iter()
                    .chain([bounds])
                    .find_map(|bounds| empty_line_caret(bounds, previous, field));
                if narrow.is_some() || !previous_apart || !single_line_break(&text) {
                    return Ok(narrow);
                }
                let preceding_text = before
                    .trim_end_matches(['\r', '\n'])
                    .rsplit(['\r', '\n'])
                    .next()
                    .unwrap_or_default();
                if is_right_to_left(preceding_text) {
                    return Ok(None);
                }
                let previous = previous.or_else(|| {
                    bounding_rects(&prefix)
                        .ok()?
                        .into_iter()
                        .rfind(|rect| rect.width > 1.0 && rect.height > 0.0)
                });
                Ok(previous.and_then(|previous| empty_paragraph_caret(bounds, previous, field)))
            })()
            .unwrap_or_default();
        }
        if caret_unseen
            && !caret_bounds.is_some_and(|rect| rect.height > 0.0)
            && after.starts_with(['\r', '\n'])
        {
            if let Some(previous) = previous.filter(|rect| rect.height > 0.0) {
                // A collapsed range can have no rectangle even when the break at
                // the caret has one. Require it to be below the preceding character.
                caret_bounds = (|| -> Result<Option<RectF>> {
                    let line_break = unsafe { caret.Clone() }?;
                    unsafe { line_break.MoveEndpointByUnit(end, TextUnit_Character, 1) }?;
                    Ok(bounding_rects(&line_break)?
                        .into_iter()
                        .find_map(|bounds| empty_line_caret(bounds, Some(previous), field)))
                })()
                .unwrap_or_default();
            }
        }
        if chromium && after.starts_with(['\r', '\n']) {
            let lines = bounding_rects(&document).unwrap_or_default();
            if caret_unseen
                && !previous_apart
                && caret_bounds.is_none()
                && single_line_break(&after)
            {
                let preceding = before.trim_end_matches(['\r', '\n']);
                let breaks = &before[preceding.len()..];
                let preceding_line = preceding.rsplit(['\r', '\n']).next().unwrap_or_default();
                if !breaks.is_empty()
                    && has_editor_text(preceding_line)
                    && !is_right_to_left(preceding_line)
                {
                    let count = breaks.replace("\r\n", "\n").len();
                    caret_bounds = trailing_blank_line_caret(&lines, count, field);
                    if caret_bounds.is_some() {
                        // The final separator on the right is Chromium's trailing line marker.
                        after.clear();
                    }
                }
            }
            restore_line_break(&mut before, &mut after, caret_bounds, &lines);
        }
        if caret_unseen
            && caret_bounds.is_some_and(|rect| rect.height > 0.0)
            && !ends_with_line_break(&before)
        {
            before.push('\n');
        }
        let title = if chromium {
            title_of(window)
        } else {
            String::new()
        };
        let watch_gmail_hint =
            (ends_with_line_break(&before) || previous_apart) && title.contains(" - Gmail");
        if watch_gmail_hint {
            let hint = self.gmail_refine_hint(window);
            log::trace!(target: NATIVE, "Gmail refine hint present: {hint:?}");
            if hint.unwrap_or(false) {
                progress.reason = Reason::EditorSuggestion;
                return Ok(None);
            }
        }
        if caret_unseen
            && !caret_bounds.is_some_and(|rect| rect.height > 0.0)
            && !previous.is_some_and(|rect| rect.height > 0.0)
            && !before.is_empty()
            && !ends_with_line_break(&before)
            && !is_right_to_left(&before)
        {
            // Google Docs can give no range rectangles at all, while each visual line
            // is a text element with its own bounds.
            caret_bounds = self
                .text_element_end(&element, &pattern, &caret, field)
                .unwrap_or_default()
                .or(caret_bounds);
        }
        let native_position = native_caret_position(window);
        let native = native_position.map(|(rect, _)| rect);
        let blank = !has_editor_text(&before) && !has_editor_text(&after);
        let native_inside = native.is_some_and(|rect| native_caret_inside(rect, field));
        let previous_on_line =
            previous.filter(|_| !previous_apart && !ends_with_line_break(&before));
        let anchor = if blank {
            // On a blank field, a document or line rectangle is not a caret position.
            choose_anchor(
                reported_caret.and_then(|rect| empty_line_caret(rect, None, field)),
                None,
                false,
                native,
                field,
                line_height_in(window),
            )
        } else {
            choose_anchor(
                caret_bounds,
                previous_on_line,
                use_right_edge,
                native,
                field,
                line_height_in(window),
            )
        };
        progress.geometry = Some(geometry_line(caret_bounds, previous, native, anchor));
        if (blank && has_placeholder_metadata(&element, chromium))
            || (chromium
                && (value.as_ref().is_some_and(|value| {
                    !blank && unsafe { value.CurrentValue() }.is_ok_and(|text| text.is_empty())
                }) || (!native_inside
                    && is_placeholder(
                        &before,
                        &after,
                        caret_bounds,
                        previous,
                        previous_apart,
                        &bounding_rects(&document).unwrap_or_default(),
                        field,
                    ))))
        {
            // Loop can report an empty selection just after Enter commits Japanese text.
            // Retry after the normal idle pause so its real text and caret can settle.
            progress.reason = if blank && loop_ime_commit() {
                Reason::NoEditorGeometry
            } else {
                Reason::EmptyField
            };
            return Ok(None);
        }
        let Some(caret_rect) = anchor.and_then(caret_rect) else {
            return Ok(None);
        };
        if field.is_empty() {
            return Ok(None);
        }
        progress.reason = Reason::ForegroundChanged;
        if foreground(fixed) != window {
            return Ok(None);
        }
        progress.reason = Reason::Ready;
        let right_to_left = right_to_left && !ends_with_line_break(&before);
        let class = window_class(window);
        let mut font = read_font(&text_caret);
        let previous_line = previous_on_line
            .and_then(crate::field_logic::caret_rect)
            .filter(|line| {
                line.y < caret_rect.y.saturating_add(caret_rect.height)
                    && caret_rect.y < line.y.saturating_add(line.height)
            });
        let padded_line = if class == "PPTFrameClass" {
            None
        } else {
            native.zip(previous_line).and_then(|(native, previous)| {
                crate::field_logic::padded_text_line(
                    native,
                    previous,
                    caret_rect,
                    field,
                    use_right_edge,
                )
            })
        };
        // Keep the original Notepad fallback when UIA does not supply enough geometry
        // to recognise the same case using the generic rule.
        let notepad_fallback = class == "Notepad";
        font.align_reference_bottom = padded_line.is_some() || notepad_fallback;
        font.reference_line = padded_line
            .or_else(|| {
                if notepad_fallback && native_inside {
                    native.map(|line| (line.top, line.bottom.saturating_sub(line.top)))
                } else {
                    None
                }
            })
            .or_else(|| previous_line.map(|line| (line.y, line.height)));
        if class == "PPTFrameClass" {
            // The slide's native caret spans the rendered line including descent.
            // Use its vertical metrics only when it matches the UIA insertion point.
            if let Some(line) = native.filter(|line| {
                line.left.abs_diff(caret_rect.x) <= caret_rect.width.max(2) as u32
                    && line.top < caret_rect.y.saturating_add(caret_rect.height)
                    && caret_rect.y < line.bottom
            }) {
                font.reference_line = Some((line.top, line.bottom.saturating_sub(line.top)));
            }
            // The document's point size omits the current slide zoom.
            font.screen_text_height = font.reference_line.map(|(_, height)| height);
        } else if chromium {
            // Blink reports the specified font size without page zoom. The UIA range
            // bounds are in screen pixels and already include zoom and monitor scaling.
            font.screen_text_height =
                inline_anchor_bounds(caret_bounds, previous_on_line, use_right_edge)
                    .and_then(crate::field_logic::caret_rect)
                    .map(|rect| rect.height);
        }
        // Only paint on further lines at the document end, not over existing text. Chromium
        // may expose a single terminal line separator after the visual end.
        let at_text_end = caret_to_end >= 0 || chromium && single_line_break(&after);
        let wrap_area = if at_text_end && !right_to_left && inline_placeholder.is_none() {
            wrap_area(&document, field, caret_rect, previous_line)
                .ok()
                .flatten()
        } else {
            None
        };
        let mut capture = captured(
            EditText {
                before,
                after,
                right_to_left,
            },
            caret_rect,
            window,
            powerpoint_display_field(window, field, caret_rect),
            font,
            progress.typed_mark,
            &element,
        );
        capture.extras.watch_gmail_hint = watch_gmail_hint;
        capture.extras.paste_as_plain_text = title.contains(" - Outlook");
        capture.extras.inline_placeholder = inline_placeholder;
        capture.extras.wrap_area = wrap_area;
        Ok(Some(capture))
    }
}

/// Use the first character's left margin rather than the element border, which may include
/// padding. If the provider cannot give trustworthy geometry, keep a one-line candidate.
fn wrap_area(
    document: &IUIAutomationTextRange,
    field: IntRect,
    caret: tsuzuki_core::Rect,
    previous_line: Option<tsuzuki_core::Rect>,
) -> Result<Option<WrapArea>> {
    let line_height = previous_line.map_or(caret.height, |line| line.height.max(caret.height));
    if line_height <= 0 || field.bottom.saturating_sub(caret.y) < line_height.saturating_mul(2) {
        return Ok(None);
    }
    let first = unsafe { document.Clone() }?;
    let start = TextPatternRangeEndpoint_Start;
    let end = TextPatternRangeEndpoint_End;
    unsafe { first.MoveEndpointByRange(end, document, start) }?;
    if unsafe { first.MoveEndpointByUnit(end, TextUnit_Character, 1) }? != 1 {
        return Ok(None);
    }
    Ok(bounding_rects(&first)?.into_iter().find_map(|bounds| {
        let first = caret_rect(bounds)?;
        (first.width > 0
            && first.x >= field.left
            && first.x <= caret.x
            && first.x < field.right
            && first.y >= field.top
            && first.y <= caret.y)
            .then_some(WrapArea {
                left: first.x,
                bottom: field.bottom,
                line_height,
            })
    }))
}

fn single_line_break(text: &str) -> bool {
    matches!(text, "\r" | "\n" | "\r\n")
}

fn has_placeholder_metadata(element: &IUIAutomationElement, chromium: bool) -> bool {
    // Chromium can expose the placeholder as the accessible name or description instead
    // of including it in TextPattern. A label alone can also provide the accessible name.
    unsafe { element.CurrentHelpText() }.is_ok_and(|text| !text.is_empty())
        || (chromium
            && (unsafe { element.CurrentName() }.is_ok_and(|text| !text.is_empty())
                || unsafe { element.CurrentAriaProperties() }.is_ok_and(|properties| {
                    properties
                        .to_string()
                        .split(';')
                        .any(|property| property.starts_with("placeholder="))
                })))
}

/// Reads an Edit element without `TextPattern` through its window's edit control messages, when
/// the window is an edit control (`field_logic::reads_as_edit_control`). Otherwise the capture
/// stops with `no-text-pattern`, as before. The same rules as for `TextPattern` apply; the
/// caret rectangle comes from the Win32 caret, and the font stays unknown.
fn read_edit_messages(
    element: &IUIAutomationElement,
    window: HWND,
    fixed: Option<&Fixed>,
    progress: &mut Progress,
) -> Result<Option<Captured>> {
    let handle = unsafe { element.CurrentNativeWindowHandle() }?;
    let Some(edit) = EditWindow::probe(handle) else {
        return Ok(None);
    };
    progress.reason = Reason::PasswordOrDisabled;
    let Some(password_char) = edit.password_char() else {
        return Ok(None);
    };
    if let Some(reason) = edit_style_refusal(edit.style(), password_char) {
        progress.reason = reason;
        return Ok(None);
    }
    let text = match edit::read_text(&edit) {
        Ok(text) => text,
        Err(reason) => {
            progress.reason = reason;
            return Ok(None);
        }
    };

    at_native_caret(element, window, fixed, progress, text, FontInfo::default())
}

/// Finishes a capture whose text was not read with `TextPattern`: the suggestion goes after the
/// Win32 caret, which must lie inside the element.
fn at_native_caret(
    element: &IUIAutomationElement,
    window: HWND,
    fixed: Option<&Fixed>,
    progress: &mut Progress,
    text: EditText,
    font: FontInfo,
) -> Result<Option<Captured>> {
    progress.reason = Reason::NoEditorGeometry;
    let field = int_rect(unsafe { element.CurrentBoundingRectangle() }?);
    let native = native_caret(window);
    let anchor = choose_anchor(None, None, false, native, field, line_height_in(window));
    progress.geometry = Some(geometry_line(None, None, native, anchor));
    let Some(caret_rect) = anchor.and_then(caret_rect) else {
        return Ok(None);
    };
    if field.is_empty() {
        return Ok(None);
    }
    if !has_editor_text(&text.before)
        && !has_editor_text(&text.after)
        && has_placeholder_metadata(element, false)
    {
        progress.reason = Reason::EmptyField;
        return Ok(None);
    }

    progress.reason = Reason::ForegroundChanged;
    if foreground(fixed) != window {
        return Ok(None);
    }
    progress.reason = Reason::Ready;
    Ok(Some(captured(
        text,
        caret_rect,
        window,
        powerpoint_display_field(window, field, caret_rect),
        font,
        progress.typed_mark,
        element,
    )))
}

fn captured(
    text: EditText,
    caret: tsuzuki_core::Rect,
    window: HWND,
    field: IntRect,
    font: FontInfo,
    typed_mark: u64,
    element: &IUIAutomationElement,
) -> Captured {
    Captured {
        snapshot: InputSnapshot {
            before: text.before,
            after: text.after,
            has_selection: false,
            caret,
            direction: if text.right_to_left {
                TextDirection::RightToLeft
            } else {
                TextDirection::LeftToRight
            },
            suggested_max_chars: None,
            image: None,
        },
        extras: CaptureExtras {
            window: window.0 as isize,
            field_id: unsafe { element.GetRuntimeId() }
                .map(|array| unsafe { take_array(array) })
                .unwrap_or_default(),
            focus_revision: 0,
            field_right: field.right,
            font,
            typed_mark,
            ..CaptureExtras::default()
        },
    }
}

/// What the element's `TextEditPattern` says about an active composition.
fn text_edit_composition(element: &IUIAutomationElement) -> TextEditComposition {
    let pattern = optional(unsafe {
        element.GetCurrentPatternAs::<IUIAutomationTextEditPattern>(UIA_TextEditPatternId)
    });
    let Ok(Some(pattern)) = pattern else {
        return TextEditComposition::Unsupported;
    };
    match optional(unsafe { pattern.GetActiveComposition() }) {
        Ok(None) => TextEditComposition::Active(None),
        // The text itself is never kept or logged; only whether it is empty matters.
        Ok(Some(range)) => match unsafe { range.GetText(COMPOSITION_READ) } {
            Ok(text) => TextEditComposition::Active(Some(text.to_string())),
            Err(_) => TextEditComposition::Unsupported,
        },
        Err(_) => TextEditComposition::Unsupported,
    }
}

/// The IME state of the thread that owns `window`'s keyboard focus, or None when it could not be
/// asked. `ImmGetDefaultIMEWnd` and `WM_IME_CONTROL` are the documented way to read another
/// process's IME state; `ImmGetContext` only works within the process.
fn ime_status(window: HWND) -> Option<ImeStatus> {
    let target = focus_of(window).unwrap_or(window);
    let ime = unsafe { ImmGetDefaultIMEWnd(target) };
    if ime.is_invalid() {
        return None;
    }
    let ask = |command: usize| {
        let mut answer = 0usize;
        let sent = unsafe {
            SendMessageTimeoutW(
                ime,
                WM_IME_CONTROL,
                WPARAM(command),
                LPARAM(0),
                SMTO_ABORTIFHUNG | SMTO_ERRORONEXIT,
                IME_QUERY_TIMEOUT_MS,
                Some(&mut answer),
            )
        };
        (sent.0 != 0).then_some(answer)
    };
    Some(ImeStatus {
        open: ask(IMC_GETOPENSTATUS)? != 0,
        conversion: ask(IMC_GETCONVERSIONMODE)? as u32,
    })
}

/// The window with the keyboard focus in the thread that owns `window`.
fn focus_of(window: HWND) -> Option<HWND> {
    let thread = unsafe { GetWindowThreadProcessId(window, None) };
    if thread == 0 {
        return None;
    }
    let mut info = GUITHREADINFO {
        cbSize: size_of::<GUITHREADINFO>() as u32,
        ..Default::default()
    };
    unsafe { GetGUIThreadInfo(thread, &mut info) }.ok()?;
    (!info.hwndFocus.is_invalid()).then_some(info.hwndFocus)
}

#[cfg(test)]
fn foreground(fixed: Option<&Fixed>) -> HWND {
    match fixed {
        Some(fixed) => fixed.window,
        None => unsafe { GetForegroundWindow() },
    }
}

#[cfg(not(test))]
fn foreground(_fixed: Option<&Fixed>) -> HWND {
    unsafe { GetForegroundWindow() }
}

#[cfg(test)]
fn focused(fixed: Option<&Fixed>) -> Option<IUIAutomationElement> {
    fixed.map(|fixed| fixed.element.clone())
}

#[cfg(not(test))]
fn focused(_fixed: Option<&Fixed>) -> Option<IUIAutomationElement> {
    None
}

pub(crate) fn window_class(window: HWND) -> String {
    let mut buffer = [0u16; 256];
    let length = unsafe { GetClassNameW(window, &mut buffer) }.max(0) as usize;
    String::from_utf16_lossy(&buffer[..length.min(buffer.len())])
}

/// The full path of the process's executable, or None when it cannot be opened or read.
fn process_exe(process: u32) -> Option<String> {
    let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, process) }.ok()?;
    let mut buffer = [0u16; 1024];
    let mut length = buffer.len() as u32;
    let result = unsafe {
        QueryFullProcessImageNameW(
            handle,
            PROCESS_NAME_WIN32,
            windows::core::PWSTR(buffer.as_mut_ptr()),
            &mut length,
        )
    };
    let _ = unsafe { windows::Win32::Foundation::CloseHandle(handle) };
    result.ok()?;
    Some(String::from_utf16_lossy(&buffer[..length as usize]))
}

/// The window's title, or empty when it has none or cannot be read.
fn title_of(window: HWND) -> String {
    let mut buffer = [0u16; 512];
    let length = unsafe { GetWindowTextW(window, &mut buffer) }.max(0) as usize;
    String::from_utf16_lossy(&buffer[..length.min(buffer.len())])
}

fn process_of(window: HWND) -> u32 {
    let mut process = 0;
    unsafe { GetWindowThreadProcessId(window, Some(&mut process)) };
    process
}

/// Turns the empty result of a COM call that returned no object (UI Automation's "not
/// supported" or "no parent") into None, and keeps real failures.
fn optional<T>(result: Result<T>) -> Result<Option<T>> {
    match result {
        Ok(value) => Ok(Some(value)),
        Err(error) if error.code() == HRESULT(0) => Ok(None),
        Err(error) => Err(error),
    }
}

fn int_rect(rect: RECT) -> IntRect {
    IntRect {
        left: rect.left,
        top: rect.top,
        right: rect.right,
        bottom: rect.bottom,
    }
}

/// The caret that the foreground thread's Win32 caret reports, in screen pixels, when its window
/// belongs to the same process as `window`. Port of `TsuzukiKeyboard.GetCaretBounds`.
fn native_caret(window: HWND) -> Option<IntRect> {
    native_caret_position(window).map(|(rect, _)| rect)
}

fn native_caret_position(window: HWND) -> Option<(IntRect, HWND)> {
    let mut info = GUITHREADINFO {
        cbSize: size_of::<GUITHREADINFO>() as u32,
        ..Default::default()
    };
    unsafe { GetGUIThreadInfo(0, &mut info) }.ok()?;
    let caret_window = info.hwndCaret;
    if caret_window.is_invalid() {
        return None;
    }
    let expected = process_of(window);
    let rect = info.rcCaret;
    if expected == 0 || process_of(caret_window) != expected || rect.bottom <= rect.top {
        return None;
    }
    let mut top_left = POINT {
        x: rect.left,
        y: rect.top,
    };
    let mut bottom_right = POINT {
        x: rect.right,
        y: rect.bottom,
    };
    unsafe {
        if !ClientToScreen(caret_window, &mut top_left).as_bool()
            || !ClientToScreen(caret_window, &mut bottom_right).as_bool()
        {
            return None;
        }
    }
    Some((
        IntRect {
            left: top_left.x,
            top: top_left.y,
            right: bottom_right.x,
            bottom: bottom_right.y,
        },
        caret_window,
    ))
}

fn powerpoint_display_field(
    window: HWND,
    mut field: IntRect,
    caret: tsuzuki_core::Rect,
) -> IntRect {
    let x = caret.x.saturating_add(caret.width);
    if x >= field.right && window_class(window) == "PPTFrameClass" {
        // The shape's reported bounds can end before the caret. The focused slide
        // editing surface provides an independent viewport bound in that case.
        let bounds = powerpoint_client_bounds(window).or_else(|| {
            let (native, caret_window) = native_caret_position(window)?;
            if !native_caret_inside(native, field)
                || caret_window == window
                || unsafe { GetAncestor(caret_window, GA_ROOT) } != window
            {
                return None;
            }
            client_screen_bounds(caret_window).filter(|bounds| native_caret_inside(native, *bounds))
        });
        if let Some(bounds) = bounds {
            if bounds.left <= x
                && x < bounds.right
                && bounds.top <= caret.y
                && caret.y < bounds.bottom
            {
                field.right = bounds.right;
            }
        }
    }
    field
}

fn powerpoint_client_bounds(window: HWND) -> Option<IntRect> {
    let mut info = GUITHREADINFO {
        cbSize: size_of::<GUITHREADINFO>() as u32,
        ..Default::default()
    };
    unsafe { GetGUIThreadInfo(0, &mut info) }.ok()?;
    let mut caret_window = info.hwndFocus;
    if unsafe { GetAncestor(caret_window, GA_ROOT) } != window {
        return None;
    }
    while !is_slide_editor(&window_class(caret_window), "PPTFrameClass") {
        if caret_window.is_invalid() || caret_window == window {
            return None;
        }
        caret_window = unsafe { GetAncestor(caret_window, GA_PARENT) };
    }
    client_screen_bounds(caret_window)
}

fn client_screen_bounds(window: HWND) -> Option<IntRect> {
    let mut client = RECT::default();
    unsafe { GetClientRect(window, &mut client) }.ok()?;
    let mut top_left = POINT {
        x: client.left,
        y: client.top,
    };
    let mut bottom_right = POINT {
        x: client.right,
        y: client.bottom,
    };
    if !unsafe { ClientToScreen(window, &mut top_left) }.as_bool()
        || !unsafe { ClientToScreen(window, &mut bottom_right) }.as_bool()
    {
        return None;
    }
    let bounds = int_rect(RECT {
        left: top_left.x,
        top: top_left.y,
        right: bottom_right.x,
        bottom: bottom_right.y,
    });
    (!bounds.is_empty()).then_some(bounds)
}

/// The line height assumed for `window` where its caret does not tell it.
fn line_height_in(window: HWND) -> i32 {
    let monitor = unsafe { MonitorFromWindow(window, MONITOR_DEFAULTTONEAREST) };
    assumed_line_height(editor_dpi(window.0 as isize, monitor))
}

/// Reads the style of the character before the caret. At format boundaries the insertion
/// point can have a different weight, so prefer its weight when the provider supplies it.
fn read_font(caret: &IUIAutomationTextRange) -> FontInfo {
    let mut font = FontInfo::default();
    let _ = (|| -> Result<()> {
        let range = unsafe { caret.Clone() }?;
        unsafe {
            range.MoveEndpointByUnit(TextPatternRangeEndpoint_Start, TextUnit_Character, -1)
        }?;
        let attribute = |id| unsafe { range.GetAttributeValue(id) }.ok().map(Variant);
        font.name = attribute(UIA_FontNameAttributeId)
            .and_then(|value| value.as_string())
            .filter(|name| !name.is_empty());
        font.points = attribute(UIA_FontSizeAttributeId).and_then(|value| value.as_f64());
        let weight = |range: &IUIAutomationTextRange| {
            unsafe { range.GetAttributeValue(UIA_FontWeightAttributeId) }
                .ok()
                .and_then(|value| Variant(value).as_i32())
                .filter(|weight| (1..=1000).contains(weight))
        };
        font.weight = weight(caret).or_else(|| weight(&range));
        font.italic = attribute(UIA_IsItalicAttributeId)
            .and_then(|value| value.as_bool())
            .unwrap_or(false);
        font.color = attribute(UIA_ForegroundColorAttributeId)
            .and_then(|value| value.as_i32())
            .map(|color| color as u32);
        Ok(())
    })();
    font
}

/// The rectangles of a text range, one per line.
fn bounding_rects(range: &IUIAutomationTextRange) -> Result<Vec<RectF>> {
    let array = unsafe { range.GetBoundingRectangles() }?;
    Ok(rects_from_doubles(&unsafe { take_array(array) }))
}

/// Copies a one-dimensional SAFEARRAY and destroys it.
///
/// # Safety
/// `array` is null or an owned SAFEARRAY whose elements have type `T`.
unsafe fn take_array<T: Copy>(array: *mut SAFEARRAY) -> Vec<T> {
    let mut values = Vec::new();
    if array.is_null() {
        return values;
    }
    unsafe {
        let shape = &*array;
        if shape.cDims == 1 && shape.cbElements as usize == size_of::<T>() {
            if let (Ok(lower), Ok(upper)) =
                (SafeArrayGetLBound(array, 1), SafeArrayGetUBound(array, 1))
            {
                let mut data = std::ptr::null_mut();
                if upper >= lower && SafeArrayAccessData(array, &mut data).is_ok() {
                    let count = (i64::from(upper) - i64::from(lower) + 1) as usize;
                    values.extend_from_slice(std::slice::from_raw_parts(data.cast::<T>(), count));
                    let _ = SafeArrayUnaccessData(array);
                }
            }
        }
        let _ = SafeArrayDestroy(array);
    }
    values
}

/// A VARIANT that is cleared when dropped. UI Automation returns a special `IUnknown` for "not
/// supported" and "mixed", which none of the accessors accept.
struct Variant(VARIANT);

impl Variant {
    fn kind(&self) -> u16 {
        unsafe { self.0.Anonymous.Anonymous.vt.0 }
    }

    fn as_bool(&self) -> Option<bool> {
        (self.kind() == VT_BOOL.0)
            .then(|| unsafe { self.0.Anonymous.Anonymous.Anonymous.boolVal.0 } != 0)
    }

    fn as_i32(&self) -> Option<i32> {
        (self.kind() == VT_I4.0).then(|| unsafe { self.0.Anonymous.Anonymous.Anonymous.lVal })
    }

    fn as_f64(&self) -> Option<f64> {
        (self.kind() == VT_R8.0).then(|| unsafe { self.0.Anonymous.Anonymous.Anonymous.dblVal })
    }

    fn as_string(&self) -> Option<String> {
        (self.kind() == VT_BSTR.0)
            .then(|| unsafe { (*self.0.Anonymous.Anonymous.Anonymous.bstrVal).to_string() })
    }
}

impl Drop for Variant {
    fn drop(&mut self) {
        unsafe {
            let _ = VariantClear(&mut self.0);
        }
    }
}

mod edit;
mod powerpoint;
#[cfg(test)]
mod tests;
