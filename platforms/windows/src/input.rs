//! Input detection: reports user activity to the engine and turns Tab and Esc into accept and
//! dismiss while a suggestion is shown.
//!
//! One dedicated thread ("tsuzuki-input-hook") owns everything Windows calls back into, and its
//! only job is to pump messages:
//!
//! - Keyboard: a low-level keyboard hook (`WH_KEYBOARD_LL`). Only a hook can swallow Tab and Esc,
//!   and it sees each key with its `LLKHF_INJECTED` flag and `dwExtraInfo`. Windows waits for a
//!   low-level hook before it delivers every key press system-wide and silently removes a hook
//!   that misses `LowLevelHooksTimeout`, so the hook runs on its own thread (never the UI thread,
//!   which may be busy with UI Automation, capture, or OCR) at above-normal priority, and its
//!   callback does O(1) work on atomics.
//! - Mouse: raw input (`WM_INPUT` with `RIDEV_INPUTSINK`) to a message-only window, not a
//!   `WH_MOUSE_LL` hook. Raw input is delivered asynchronously, so Windows never waits for
//!   Tsuzuki on a mouse event and there is no second hook that a timeout could remove.
//!   Pointer movement, button presses and wheel turns cancel automatic completion.
//! - Foreground, object focus, and foreground window title changes: asynchronous WinEvents.
//! - `GetLastInputInfo` polling is not used: it adds latency, wakes the process periodically,
//!   and cannot tell movement from clicks or keys.
//!
//! The callbacks decide pass or swallow with `input_logic` and send a report through a channel
//! to a worker thread ("tsuzuki-input-worker"), the only place that calls into the [`Engine`]:
//! `activity`, `dismiss`, and `accept` take the engine's lock, and `accept` inserts text with
//! `SendInput`, which must never run inside a hook callback. The channel keeps the reports in
//! order. Tab and Esc only act while the [`SuggestionGate`] holds the foreground window and the
//! worker has caught up with every earlier report (see `input_logic::suggestion_here`), so a key
//! typed just before Tab can never leave a swallowed Tab with nothing to accept.
//!
//! The hook also records in [`ImeKeys`] the keys, clicks, and window switches that may start or
//! end an IME composition. The capture combines them with the IME state to refuse a field while
//! a composition is in progress, and Tab and Esc never act after a character key was typed
//! since the field was read; see `ime_logic`.
//!
//! Tsuzuki's own insertion is sent with `dwExtraInfo` set to `input_logic::OWN_INPUT_TAG` and is
//! ignored by the hook. Instead, the worker reports one activity after each accept, so the next
//! prediction starts from the inserted text whatever way the insertion took (keys, paste, or a
//! direct message). Input that other programs inject (on-screen keyboards, voice typing) counts
//! as activity but never accepts or dismisses.

use crate::ime_logic::ImeKeys;
use crate::input_logic::{
    is_button_press, mouse_activity, run_worker, suggestion_here, Action, Decision, KeyEvent,
    KeyFilter, KeySource, Modifiers, Queued, Sequence, TitleTracker,
};
use std::cell::RefCell;
use std::ffi::c_void;
use std::sync::atomic::{AtomicIsize, AtomicU64, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use tsuzuki_core::{ActivityKind, Engine};
use windows::core::w;
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::{
    GetCurrentThread, GetCurrentThreadId, SetThreadPriority, THREAD_PRIORITY_ABOVE_NORMAL,
};
use windows::Win32::UI::Accessibility::{SetWinEventHook, UnhookWinEvent, HWINEVENTHOOK};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, VIRTUAL_KEY, VK_CONTROL, VK_LWIN, VK_MENU, VK_RWIN, VK_SHIFT,
};
use windows::Win32::UI::Input::{
    GetRawInputData, RegisterRawInputDevices, HRAWINPUT, RAWINPUT, RAWINPUTDEVICE, RAWINPUTHEADER,
    RIDEV_INPUTSINK, RIDEV_REMOVE, RID_INPUT, RIM_TYPEMOUSE,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetAncestor,
    GetCursorPos, GetForegroundWindow, GetMessageW, GetWindowTextW, PeekMessageW,
    PostThreadMessageW, RegisterClassW, SetWindowsHookExW, TranslateMessage, UnhookWindowsHookEx,
    EVENT_OBJECT_FOCUS, EVENT_OBJECT_NAMECHANGE, EVENT_SYSTEM_FOREGROUND, GA_ROOT, HC_ACTION,
    HHOOK, HWND_MESSAGE, KBDLLHOOKSTRUCT, LLKHF_ALTDOWN, LLKHF_INJECTED, LLKHF_UP, MSG,
    OBJID_WINDOW, PM_NOREMOVE, WH_KEYBOARD_LL, WINDOW_EX_STYLE, WINDOW_STYLE,
    WINEVENT_OUTOFCONTEXT, WINEVENT_SKIPOWNPROCESS, WM_INPUT, WM_QUIT, WNDCLASSW,
};

const NATIVE: &str = crate::diag::NATIVE_TARGET;
/// How long stopping waits for each thread before it gives up and leaves it running.
const STOP_TIMEOUT: Duration = Duration::from_secs(2);

/// The window whose shown suggestion Tab and Esc act on, or 0 when no suggestion is shown, and
/// the `ImeKeys::mark` of the capture it came from. The host arms it in `show_suggestion` and
/// clears it in `hide`; the hook only reads it.
#[derive(Debug, Default)]
pub struct SuggestionGate {
    window: AtomicIsize,
    typed_mark: AtomicU64,
    context: AtomicU64,
    focus: AtomicU64,
    shown_context: AtomicU64,
}

impl SuggestionGate {
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    pub fn show(&self, window: isize, typed_mark: u64, context: u64) {
        self.shown_context.store(context, Ordering::SeqCst);
        // The mark first: the hook reads the window first, and a window without its mark must
        // never be seen.
        self.typed_mark.store(typed_mark, Ordering::SeqCst);
        self.window.store(window, Ordering::SeqCst);
    }

    pub fn clear(&self) {
        self.window.store(0, Ordering::SeqCst);
    }

    pub fn window(&self) -> isize {
        let window = self.window.load(Ordering::SeqCst);
        if self.shown_context.load(Ordering::SeqCst) == self.context() {
            window
        } else {
            0
        }
    }

    pub(crate) fn context(&self) -> u64 {
        self.context.load(Ordering::SeqCst)
    }

    fn context_changed(&self) {
        self.context.fetch_add(1, Ordering::SeqCst);
    }

    pub(crate) fn focus(&self) -> u64 {
        self.focus.load(Ordering::SeqCst)
    }

    pub fn typed_mark(&self) -> u64 {
        self.typed_mark.load(Ordering::SeqCst)
    }
}

/// Watches the keyboard, the mouse, and window switches until it is dropped.
pub struct InputMonitor {
    /// 0 until the hook thread reported that its hook is installed.
    hook_thread_id: u32,
    hook_thread: Option<JoinHandle<()>>,
    worker: Option<JoinHandle<()>>,
    trace: bool,
}

impl InputMonitor {
    /// Starts the hook thread and the worker. Fails when the keyboard hook cannot be installed;
    /// the mouse and window watches are optional and only logged when they fail.
    pub fn start(
        engine: Arc<Engine>,
        gate: Arc<SuggestionGate>,
        ime_keys: Arc<ImeKeys>,
        trace: bool,
        observe: impl Fn(ActivityKind) + Send + 'static,
    ) -> Result<InputMonitor, String> {
        let (sender, receiver) = mpsc::channel();
        let sequence = Arc::new(Sequence::default());
        let worker = thread::Builder::new()
            .name("tsuzuki-input-worker".into())
            .spawn({
                let sequence = sequence.clone();
                // The worker holds the only reference to the engine in this module.
                move || run_worker(receiver, engine.as_ref(), &sequence, trace, observe)
            })
            .map_err(|error| format!("could not start the input worker: {error}"))?;
        let mut monitor = InputMonitor {
            hook_thread_id: 0,
            hook_thread: None,
            worker: Some(worker),
            trace,
        };
        let context = HookContext {
            sender,
            sequence,
            gate,
            ime_keys,
            keys: KeyFilter::new(),
            foreground: 0,
            titles: TitleTracker::default(),
            pointer_origin: None,
        };
        let (ready_sender, ready) = mpsc::channel();
        // On failure the closure, and with it the worker's only sender, is dropped, so dropping
        // the monitor joins the worker.
        let hook_thread = thread::Builder::new()
            .name("tsuzuki-input-hook".into())
            .spawn(move || run_hook_thread(context, trace, ready_sender))
            .map_err(|error| format!("could not start the input hook thread: {error}"))?;
        monitor.hook_thread = Some(hook_thread);
        match ready.recv() {
            Ok(Ok(started)) => {
                monitor.hook_thread_id = started.thread_id;
                // Logged here rather than on the hook thread: a console write can block (for
                // example while text is selected in the console), and a blocked hook thread
                // would stall every key press in the system.
                if trace {
                    log::trace!(target: NATIVE, "keyboard hook installed");
                }
                match started.mouse {
                    Ok(()) if trace => log::trace!(target: NATIVE, "mouse raw input registered"),
                    Ok(()) => {}
                    Err(message) => log::info!("mouse clicks are not watched: {message}"),
                }
                match started.foreground {
                    true if trace => log::trace!(target: NATIVE, "foreground hook installed"),
                    true => {}
                    false => log::info!("window switches are not watched"),
                }
                Ok(monitor)
            }
            Ok(Err(message)) => Err(message),
            Err(_) => Err("the input hook thread stopped while starting".into()),
        }
    }

    /// Asks the hook thread to end its message loop. Returns false when it could not be asked
    /// and is still running after [`STOP_TIMEOUT`].
    fn stop_hook_thread(&self, hook_thread: &JoinHandle<()>) -> bool {
        let deadline = Instant::now() + STOP_TIMEOUT;
        loop {
            if hook_thread.is_finished() {
                return true;
            }
            if self.hook_thread_id != 0
                && unsafe { PostThreadMessageW(self.hook_thread_id, WM_QUIT, WPARAM(0), LPARAM(0)) }
                    .is_ok()
            {
                return true;
            }
            if Instant::now() >= deadline {
                return false;
            }
            thread::sleep(Duration::from_millis(10));
        }
    }
}

impl Drop for InputMonitor {
    fn drop(&mut self) {
        // The hook thread holds the worker's only sender, so the worker ends after it.
        if let Some(hook_thread) = self.hook_thread.take() {
            if self.stop_hook_thread(&hook_thread) {
                let _ = hook_thread.join();
            } else {
                log::info!("the input hook thread did not stop");
            }
        }
        if let Some(worker) = self.worker.take() {
            if finishes_within(&worker, STOP_TIMEOUT) {
                let _ = worker.join();
            } else {
                // Still inside the engine, for example in a slow insertion. Leave it running
                // rather than hang the exit.
                log::info!("the input worker did not stop");
            }
        }
        if self.trace {
            log::trace!(target: NATIVE, "input monitor stopped");
        }
    }
}

fn finishes_within(handle: &JoinHandle<()>, timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    while !handle.is_finished() {
        if Instant::now() >= deadline {
            return false;
        }
        thread::sleep(Duration::from_millis(5));
    }
    true
}

/// The hook thread's state, reached from the callbacks through [`HOOK`].
struct HookContext {
    sender: Sender<Queued>,
    sequence: Arc<Sequence>,
    gate: Arc<SuggestionGate>,
    /// What may have started or ended an IME composition, for the capture and for Tab and Esc.
    ime_keys: Arc<ImeKeys>,
    keys: KeyFilter,
    /// The last foreground window seen, to drop repeated foreground events.
    foreground: isize,
    /// The foreground window's title, to drop name changes that leave it as it was.
    titles: TitleTracker,
    /// Pointer position when a key last scheduled a completion.
    pointer_origin: Option<(i32, i32)>,
}

impl HookContext {
    fn post(&self, action: Action) {
        let number = self.sequence.post();
        // Fails only while stopping, when the report no longer matters.
        let _ = self.sender.send(Queued { action, number });
    }

    fn context_changed(&self, focus_changed: bool) {
        self.gate.context_changed();
        if focus_changed {
            self.gate.focus.fetch_add(1, Ordering::SeqCst);
            self.ime_keys.end();
        }
        self.post(Action::Activity(if focus_changed {
            ActivityKind::FocusChanged
        } else {
            ActivityKind::TitleChanged
        }));
    }

    fn on_key(&mut self, info: &KBDLLHOOKSTRUCT) -> bool {
        let flags = info.flags.0;
        let injected = flags & LLKHF_INJECTED.0 != 0;
        let source = KeySource::classify(injected, info.dwExtraInfo);
        // The demo harness tags both transitions of its synthetic Tab.
        #[cfg(feature = "demo-tab-input")]
        let source = if injected && info.vkCode == 0x09 && info.dwExtraInfo == 0x5453_5442 {
            KeySource::Keyboard
        } else {
            source
        };
        let event = KeyEvent {
            vk: info.vkCode,
            key_up: flags & LLKHF_UP.0 != 0,
            source,
            time: info.time,
        };
        let alt_flag = flags & LLKHF_ALTDOWN.0 != 0;
        if !event.key_up && event.source != KeySource::Tsuzuki {
            // Before deciding, so that a character key counts as typed after any capture.
            self.ime_keys.key_down(event.vk, || {
                let modifiers = read_modifiers(alt_flag);
                modifiers.control || modifiers.alt || modifiers.windows
            });
        }
        let gate = &self.gate;
        let sequence = &self.sequence;
        let ime_keys = &self.ime_keys;
        let Decision { swallow, action } = self.keys.decide(
            event,
            || {
                let foreground = unsafe { GetForegroundWindow() };
                suggestion_here(
                    gate.window(),
                    foreground.0 as isize,
                    sequence.settled(),
                    ime_keys.typed_since(gate.typed_mark()),
                )
            },
            || read_modifiers(alt_flag),
        );
        if let Some(action) = action {
            if matches!(
                action,
                Action::Activity(ActivityKind::Input) | Action::Accept
            ) {
                self.pointer_origin = pointer_position();
            }
            self.post(action);
        }
        swallow
    }
}

fn pointer_position() -> Option<(i32, i32)> {
    let mut point = POINT::default();
    unsafe { GetCursorPos(&mut point) }.ok()?;
    Some((point.x, point.y))
}

thread_local! {
    static HOOK: RefCell<Option<HookContext>> = const { RefCell::new(None) };
}

/// Runs `f` on the hook thread's state. Returns None outside the hook thread or if a callback
/// was re-entered, in which case the event passes through untouched.
fn with_hook<R>(f: impl FnOnce(&mut HookContext) -> R) -> Option<R> {
    HOOK.try_with(|hook| {
        let mut hook = hook.try_borrow_mut().ok()?;
        hook.as_mut().map(f)
    })
    .ok()
    .flatten()
}

fn read_modifiers(alt_flag: bool) -> Modifiers {
    let down = |key: VIRTUAL_KEY| unsafe { GetAsyncKeyState(i32::from(key.0)) } < 0;
    Modifiers {
        shift: down(VK_SHIFT),
        control: down(VK_CONTROL),
        alt: alt_flag || down(VK_MENU),
        windows: down(VK_LWIN) || down(VK_RWIN),
    }
}

/// What the hook thread reports once its hooks are in place.
struct Started {
    thread_id: u32,
    /// Whether raw mouse input was registered, or why not.
    mouse: Result<(), String>,
    /// Whether the foreground hook was installed.
    foreground: bool,
}

/// Installs the hooks and pumps messages until `WM_QUIT`. Nothing here logs while the keyboard
/// hook is installed; see [`InputMonitor::start`].
fn run_hook_thread(mut context: HookContext, trace: bool, ready: Sender<Result<Started, String>>) {
    unsafe {
        // Create this thread's message queue so that WM_QUIT can be posted to it.
        let mut message = MSG::default();
        let _ = PeekMessageW(&mut message, None, 0, 0, PM_NOREMOVE);
        // A hook thread that is not scheduled in time under load gets its hook removed.
        let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_ABOVE_NORMAL);
        context.foreground = GetForegroundWindow().0 as isize;
        HOOK.with(|hook| *hook.borrow_mut() = Some(context));

        let module: Option<HINSTANCE> = GetModuleHandleW(None).ok().map(Into::into);
        let keyboard = match SetWindowsHookExW(WH_KEYBOARD_LL, Some(keyboard_proc), module, 0) {
            Ok(keyboard) => keyboard,
            Err(error) => {
                HOOK.with(|hook| hook.borrow_mut().take());
                let _ = ready.send(Err(format!(
                    "could not install the keyboard hook: {}",
                    error.message()
                )));
                return;
            }
        };
        let mouse = create_mouse_sink(module);
        let context_hooks = [
            EVENT_SYSTEM_FOREGROUND,
            EVENT_OBJECT_FOCUS,
            EVENT_OBJECT_NAMECHANGE,
        ]
        .map(|event| {
            // Keep foreground events for our own settings window, but ignore object events
            // from our overlay and tray.
            let flags = if event == EVENT_SYSTEM_FOREGROUND {
                WINEVENT_OUTOFCONTEXT
            } else {
                WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS
            };
            SetWinEventHook(event, event, None, Some(context_proc), 0, 0, flags)
        });
        if context_hooks[1..].iter().any(HWINEVENTHOOK::is_invalid) {
            log::warn!("could not install all input context hooks");
        }
        let _ = ready.send(Ok(Started {
            thread_id: GetCurrentThreadId(),
            mouse: match &mouse {
                Ok(_) => Ok(()),
                Err(error) => Err(error.message()),
            },
            foreground: !context_hooks[0].is_invalid(),
        }));
        let mouse = mouse.ok();
        // The window in front when Tsuzuki starts counts as newly focused, so that its field
        // gets a suggestion once the user pauses, as with the old shell, without waiting for a
        // key press or a window switch first.
        with_hook(|hook| hook.post(Action::Activity(ActivityKind::FocusChanged)));

        // GetMessageW returns -1 on failure, which must also end the loop.
        while GetMessageW(&mut message, None, 0, 0).0 > 0 {
            let _ = TranslateMessage(&message);
            DispatchMessageW(&message);
        }

        remove_hooks(keyboard, context_hooks, mouse);
        // Dropping the context drops the worker's sender, which ends the worker.
        HOOK.with(|hook| hook.borrow_mut().take());
        if trace {
            log::trace!(target: NATIVE, "input hook thread stopped");
        }
    }
}

unsafe fn remove_hooks(keyboard: HHOOK, context_hooks: [HWINEVENTHOOK; 3], mouse: Option<HWND>) {
    unsafe {
        let _ = UnhookWindowsHookEx(keyboard);
        for hook in context_hooks.into_iter().filter(|hook| !hook.is_invalid()) {
            let _ = UnhookWinEvent(hook);
        }
        if let Some(window) = mouse {
            let device = RAWINPUTDEVICE {
                usUsagePage: 0x01,
                usUsage: 0x02,
                dwFlags: RIDEV_REMOVE,
                hwndTarget: HWND::default(),
            };
            let _ = RegisterRawInputDevices(&[device], size_of::<RAWINPUTDEVICE>() as u32);
            let _ = DestroyWindow(window);
        }
    }
}

/// Creates a message-only window that receives raw mouse input even in the background.
unsafe fn create_mouse_sink(module: Option<HINSTANCE>) -> windows::core::Result<HWND> {
    unsafe {
        let class = WNDCLASSW {
            lpfnWndProc: Some(mouse_sink_proc),
            hInstance: module.unwrap_or_default(),
            lpszClassName: w!("Tsuzuki.Input"),
            ..Default::default()
        };
        // Fails harmlessly when a previous monitor in this process registered the class.
        RegisterClassW(&class);
        let window = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("Tsuzuki.Input"),
            w!("Tsuzuki input"),
            WINDOW_STYLE(0),
            0,
            0,
            0,
            0,
            Some(HWND_MESSAGE),
            None,
            module,
            None,
        )?;
        // Generic desktop page, mouse usage.
        let device = RAWINPUTDEVICE {
            usUsagePage: 0x01,
            usUsage: 0x02,
            dwFlags: RIDEV_INPUTSINK,
            hwndTarget: window,
        };
        if let Err(error) = RegisterRawInputDevices(&[device], size_of::<RAWINPUTDEVICE>() as u32) {
            let _ = DestroyWindow(window);
            return Err(error);
        }
        Ok(window)
    }
}

unsafe extern "system" fn keyboard_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 && lparam.0 != 0 {
        // SAFETY: for HC_ACTION, lparam points to a KBDLLHOOKSTRUCT for the call's duration.
        let info = unsafe { &*(lparam.0 as *const KBDLLHOOKSTRUCT) };
        if with_hook(|hook| hook.on_key(info)).unwrap_or(false) {
            return LRESULT(1);
        }
    }
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}

unsafe extern "system" fn mouse_sink_proc(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if message == WM_INPUT {
        let mut input = RAWINPUT::default();
        let mut size = size_of::<RAWINPUT>() as u32;
        let read = unsafe {
            GetRawInputData(
                HRAWINPUT(lparam.0 as *mut c_void),
                RID_INPUT,
                Some(&mut input as *mut RAWINPUT as *mut c_void),
                &mut size,
                size_of::<RAWINPUTHEADER>() as u32,
            )
        };
        if read != u32::MAX
            && read as usize >= size_of::<RAWINPUTHEADER>()
            && input.header.dwType == RIM_TYPEMOUSE.0
        {
            // SAFETY: the header says the union holds mouse data.
            let mouse = unsafe { input.data.mouse };
            let flags = unsafe { mouse.Anonymous.Anonymous.usButtonFlags };
            with_hook(|hook| {
                let moved_past_threshold = hook.pointer_origin.is_some_and(|origin| {
                    pointer_position().is_some_and(|position| {
                        crate::input_logic::pointer_moved_far(origin, position)
                    })
                });
                if let Some(kind) = mouse_activity(flags, moved_past_threshold) {
                    if is_button_press(flags) {
                        hook.ime_keys.end();
                    }
                    hook.pointer_origin = pointer_position();
                    hook.gate.context_changed();
                    hook.post(Action::Activity(kind));
                }
            });
        }
    }
    // DefWindowProcW also frees the raw input buffer of WM_INPUT.
    unsafe { DefWindowProcW(window, message, wparam, lparam) }
}

unsafe extern "system" fn context_proc(
    _hook: HWINEVENTHOOK,
    event: u32,
    window: HWND,
    object: i32,
    child: i32,
    _thread: u32,
    _time: u32,
) {
    with_hook(|hook| {
        if event == EVENT_SYSTEM_FOREGROUND {
            let window = window.0 as isize;
            if hook.foreground != window {
                hook.foreground = window;
                hook.titles
                    .record(window, &window_title(HWND(window as *mut c_void)));
                hook.context_changed(true);
            }
            return;
        }

        let foreground = unsafe { GetForegroundWindow() };
        if foreground.0.is_null() || window.0.is_null() {
            return;
        }
        let changed = match event {
            EVENT_OBJECT_FOCUS => unsafe { GetAncestor(window, GA_ROOT) == foreground },
            // A same-tab navigation can change the browser title while the HWND stays put.
            EVENT_OBJECT_NAMECHANGE => {
                window == foreground
                    && object == OBJID_WINDOW.0
                    && child == 0
                    && hook.titles.record(window.0 as isize, &window_title(window))
            }
            _ => false,
        };
        if changed {
            hook.context_changed(event == EVENT_OBJECT_FOCUS);
        }
    });
}

/// The window's caption. For another process's window Windows reads it without sending the window
/// a message, so this cannot block the hook thread.
fn window_title(window: HWND) -> Vec<u16> {
    let mut text = [0u16; 1024];
    let length = unsafe { GetWindowTextW(window, &mut text) };
    text[..usize::try_from(length).unwrap_or(0)].to_vec()
}

#[cfg(test)]
mod tests {
    use super::*;
    use tsuzuki_core::{
        Anchor, AppPaths, HostError, InputSnapshot, InsertResult, Insertion, Notice, PlatformHost,
        TextDirection,
    };

    /// A shell that has no field to capture, so the engine never sends a request.
    struct NullHost;

    impl PlatformHost for NullHost {
        fn capture(&self, _want_image: bool) -> Option<InputSnapshot> {
            None
        }
        fn insert(&self, _insertion: Insertion) -> InsertResult {
            InsertResult::Inserted
        }
        fn show_pending(&self, _anchor: Anchor) {}
        fn show_suggestion(&self, _anchor: Anchor, _text: String, _direction: TextDirection) {}
        fn hide(&self) {}
        fn notify(&self, _notice: Notice) {}
        fn secret_get(&self, _key: String) -> Option<String> {
            None
        }
        fn secret_set(&self, _key: String, _value: String) -> Result<(), HostError> {
            Ok(())
        }
    }

    fn temp_paths(name: &str) -> (std::path::PathBuf, AppPaths) {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |since| since.as_nanos());
        let root = std::env::temp_dir().join(format!(
            "tsuzuki-input-{name}-{}-{nanos}",
            std::process::id()
        ));
        let paths = AppPaths {
            config_dir: root.join("config"),
            data_dir: root.join("data"),
        };
        (root, paths)
    }

    #[test]
    fn the_trace_target_matches_diag() {
        assert_eq!(crate::input_logic::TRACE_TARGET, crate::diag::NATIVE_TARGET);
    }

    #[test]
    fn the_gate_holds_one_window() {
        let gate = SuggestionGate::new();
        assert_eq!(gate.window(), 0);
        gate.show(1234, 5, gate.context());
        assert_eq!(gate.window(), 1234);
        assert_eq!(gate.typed_mark(), 5);
        gate.show(99, 7, gate.context());
        assert_eq!(gate.window(), 99);
        assert_eq!(gate.typed_mark(), 7);
        gate.clear();
        assert_eq!(gate.window(), 0);
    }

    #[test]
    fn context_change_disarms_visible_and_late_suggestions_in_the_same_window() {
        let gate = SuggestionGate::new();
        let context = gate.context();
        gate.show(1234, 5, context);
        assert_eq!(gate.window(), 1234);

        gate.context_changed();
        assert_eq!(gate.window(), 0);
        gate.show(1234, 5, context);
        assert_eq!(gate.window(), 0);

        gate.show(1234, 5, gate.context());
        assert_eq!(gate.window(), 1234);
    }

    #[test]
    fn starts_and_stops_cleanly() {
        let (root, paths) = temp_paths("start");
        let engine = Engine::new(paths, Arc::new(NullHost)).expect("the engine starts");
        let gate = SuggestionGate::new();
        for round in 0..2 {
            let monitor = match InputMonitor::start(
                engine.clone(),
                gate.clone(),
                ImeKeys::new(),
                true,
                |_| {},
            ) {
                Ok(monitor) => monitor,
                Err(error) => {
                    eprintln!("skipped: no desktop to install the keyboard hook on ({error})");
                    let _ = std::fs::remove_dir_all(&root);
                    return;
                }
            };
            assert_ne!(monitor.hook_thread_id, 0, "round {round}");
            assert_eq!(Arc::strong_count(&engine), 2, "the worker holds the engine");
            let started = Instant::now();
            drop(monitor);
            assert!(started.elapsed() < STOP_TIMEOUT, "round {round}");
            assert_eq!(
                Arc::strong_count(&engine),
                1,
                "the worker released the engine"
            );
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn dropping_without_a_hook_thread_is_safe() {
        let (sender, receiver) = mpsc::channel::<()>();
        let worker = thread::spawn(move || while receiver.recv().is_ok() {});
        drop(sender);
        let failed_hook = thread::spawn(|| {});
        let monitor = InputMonitor {
            hook_thread_id: 0,
            hook_thread: Some(failed_hook),
            worker: Some(worker),
            trace: false,
        };
        drop(monitor);
        drop(InputMonitor {
            hook_thread_id: 0,
            hook_thread: None,
            worker: None,
            trace: false,
        });
    }
}
