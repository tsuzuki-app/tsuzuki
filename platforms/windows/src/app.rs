//! Program start, the tray menu, and the message loop.

use crate::cli::{self, Options};
use crate::field::FieldCapture;
use crate::host::{NoticeTexts, WindowsHost};
use crate::ime_logic::ImeKeys;
use crate::input::{InputMonitor, SuggestionGate};
use crate::memory_watch::MemoryWatch;
use crate::secrets::Secrets;
use crate::settings_window::{self, Page, SettingsContext};
use crate::strings::Strings;
use crate::tray_status::TrayTexts;
use crate::ui::Ui;
use crate::{demo, diag, notification, overlay, tray};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use std::time::Duration;
use tsuzuki_core::{AppPaths, Engine, SettingsPatch};
use windows::core::{w, HSTRING, PCWSTR};
use windows::Win32::Foundation::{GetLastError, ERROR_ALREADY_EXISTS, HWND, POINT};
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_SHIFT};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, DestroyMenu, DispatchMessageW, GetCursorPos, GetMessageW,
    MessageBoxW, PostMessageW, SetForegroundWindow, TrackPopupMenu, TranslateMessage, MB_ICONERROR,
    MB_OK, MB_SETFOREGROUND, MF_GRAYED, MF_SEPARATOR, MF_STRING, MSG, SW_SHOWNORMAL,
    TPM_BOTTOMALIGN, TPM_RETURNCMD, TPM_RIGHTBUTTON, WM_NULL,
};

const MENU_PAUSE: usize = 1;
const MENU_WELCOME: usize = 2;
const MENU_QUIT: usize = 3;
const MENU_DIAGNOSE_INPUT: usize = 4;
const MENU_REPORT_PROBLEM: usize = 5;
const MENU_VERSION: usize = 6;

pub struct App {
    pub engine: Arc<Engine>,
    pub ui: Arc<Ui>,
    pub strings: Strings,
    pub paths: AppPaths,
    field: Arc<FieldCapture>,
    diagnosing_input: AtomicBool,
    /// Taken and dropped when the message loop ends, which stops its threads. None when the
    /// keyboard hook could not be installed.
    input: Mutex<Option<InputMonitor>>,
    secrets: Arc<Secrets>,
}

static APP: OnceLock<Arc<App>> = OnceLock::new();

fn app() -> Option<&'static Arc<App>> {
    APP.get()
}

/// Runs the program and returns its exit code.
pub fn run(args: Vec<String>) -> i32 {
    let options = match cli::parse(args) {
        Ok(options) => options,
        Err(message) => {
            show_error(&format!("{message}\n\n{}", cli::USAGE));
            return 2;
        }
    };
    let logging = diag::init(&options);
    if options.help {
        diag::attach_console();
        println!("{}", cli::USAGE);
        return 0;
    }
    if options.diagnose_input {
        diagnose_input(&options);
    }
    if options.overlay_demo {
        return demo::run(&Strings::current());
    }

    // Only one copy runs per user session. The handle stays open until the process ends.
    let _single_instance = unsafe {
        let mutex = CreateMutexW(None, false, w!("Local\\Tsuzuki.SingleInstance"));
        if mutex.is_err() || GetLastError() == ERROR_ALREADY_EXISTS {
            // Quiet on purpose: the tray icon of the running copy is the sign that it is there.
            log::info!("Tsuzuki is already running");
            return 1;
        }
        mutex
    };

    let paths = match (&options.config_dir, &options.data_dir) {
        (Some(config_dir), Some(data_dir)) => AppPaths {
            config_dir: config_dir.clone(),
            data_dir: data_dir.clone(),
        },
        (config_dir, data_dir) => match AppPaths::for_current_user() {
            Some(mut paths) => {
                if let Some(config_dir) = config_dir {
                    paths.config_dir = config_dir.clone();
                }
                if let Some(data_dir) = data_dir {
                    paths.data_dir = data_dir.clone();
                }
                paths
            }
            None => {
                show_error("Could not find the settings folder of this Windows user.");
                return 1;
            }
        },
    };

    let ui = Ui::new();
    let gate = SuggestionGate::new();
    let strings = Strings::current();
    // With --log-to-console, every change in what the field capture finds is printed, as with
    // --diagnose-input.
    // The keyboard hook records the keys that may start or end an IME composition, and the
    // capture refuses a field while one is in progress.
    let ime_keys = ImeKeys::new();
    let field = Arc::new(
        FieldCapture::start(options.log_to_console, options.trace_native)
            .with_ime_keys(ime_keys.clone()),
    );
    // API keys live in Credential Manager.
    let secrets = Arc::new(Secrets::credential_manager());
    // Reports from the host reach the tray through this, from the first notice on.
    tray::init_status(
        ui.clone(),
        TrayTexts::for_language(Strings::current_language()),
        false,
    );
    let host = WindowsHost::new(
        ui.clone(),
        gate.clone(),
        field.clone(),
        notice_texts(&strings),
        secrets.clone(),
    );
    // Take the timestamp before the engine reads the file at startup.
    let memory_watch = MemoryWatch::new(paths.memory_file());
    let engine = match Engine::new(paths.clone(), host) {
        Ok(engine) => engine,
        Err(error) => {
            show_error(&format!("Tsuzuki could not start.\n\n{error}"));
            return 1;
        }
    };
    let input = match InputMonitor::start(
        engine.clone(),
        gate,
        ime_keys,
        options.trace_native,
        tray::watch_input(),
    ) {
        Ok(monitor) => Some(monitor),
        Err(error) => {
            // Keep running: the tray menu still works, and the tooltip says what is wrong.
            log::info!("input detection is off: {error}");
            ui.post(|| tray::set_tooltip("Tsuzuki - could not watch the keyboard"));
            None
        }
    };
    let paused = engine.settings().paused;
    let app = Arc::new(App {
        engine,
        ui: ui.clone(),
        strings,
        paths,
        field,
        diagnosing_input: AtomicBool::new(false),
        input: Mutex::new(input),
        secrets: secrets.clone(),
    });
    let _ = APP.set(app.clone());
    if logging {
        log::info!("started; settings in {}", app.paths.config_dir.display());
    }

    tray::report_paused(paused);
    let (status, tooltip) = tray::initial_status();
    let window = match tray::create(status, &tooltip) {
        Ok(window) => window,
        Err(error) => {
            show_error(&format!("Could not create the tray icon: {error}"));
            return 1;
        }
    };
    ui.attach(window);
    crate::tray_promote::promote_in_background();
    // A new user starts with the first-run guide. It opens from inside the message loop.
    let settings = app.engine.settings();
    if !settings.welcomed {
        let app = app.clone();
        ui.post(move || open_page(&app, Page::Welcome));
    }
    let memory_stop = memory_watch
        .start(app.engine.clone())
        .inspect_err(|error| log::info!("could not watch MEMORY.md: {error}"));
    let exit_code = message_loop();
    drop(memory_stop);
    // Stop watching input before the tray goes away; the threads end here.
    drop(
        app.input
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .take(),
    );
    overlay::destroy();
    notification::destroy();
    settings_window::close();
    tray::destroy();
    exit_code
}

fn notice_texts(strings: &Strings) -> NoticeTexts {
    NoticeTexts {
        rate_limited: strings.rate_limited.clone(),
        credits_exhausted: strings.credits_exhausted.clone(),
        sign_in_required: strings.sign_in_required.clone(),
        usage_limit_reached: strings.usage_limit_reached.clone(),
        api_key_missing: strings.api_key_missing.clone(),
        response_filtered: strings.response_filtered.clone(),
        response_refused: strings.response_refused.clone(),
        response_stopped: strings.response_stopped.clone(),
        no_candidate: strings.no_candidate.clone(),
        request_timed_out: strings.request_timed_out.clone(),
    }
}

/// How often `--diagnose-input` reads the focused field.
const DIAGNOSE_INTERVAL: Duration = Duration::from_millis(120);

/// Prints how the focused field is detected until the user presses Ctrl+C. No tray, engine,
/// hooks, or network; only the control type and the reason are printed, never the text.
fn diagnose_input(options: &Options) -> ! {
    println!("Input diagnosis only. No text is printed or sent. Stop with Ctrl+C.");
    let field = FieldCapture::start(true, options.trace_native);
    loop {
        let _ = field.capture();
        std::thread::sleep(DIAGNOSE_INTERVAL);
    }
}

fn message_loop() -> i32 {
    unsafe {
        let mut message = MSG::default();
        loop {
            match GetMessageW(&mut message, None, 0, 0).0 {
                -1 => {
                    let error = std::io::Error::last_os_error();
                    log::error!("could not read a Windows UI message: {error}");
                    return 1;
                }
                0 => return message.wParam.0 as i32,
                _ => {
                    let _ = TranslateMessage(&message);
                    DispatchMessageW(&message);
                }
            }
        }
    }
}

/// Runs the closures that other threads posted. Called on the UI thread.
pub(crate) fn drain_ui() {
    if let Some(app) = app() {
        app.ui.drain();
    }
}

/// Shows the tray menu at the cursor. Called on the UI thread.
pub(crate) fn show_menu(window: HWND) {
    let Some(app) = app() else { return };
    let settings = app.engine.settings();
    let strings = &app.strings;
    unsafe {
        let Ok(menu) = CreatePopupMenu() else { return };
        let item = |id: usize, text: &str| {
            let text = HSTRING::from(text);
            let _ = AppendMenuW(menu, MF_STRING, id, PCWSTR(text.as_ptr()));
        };
        item(
            MENU_PAUSE,
            if settings.paused {
                &strings.resume
            } else {
                &strings.pause
            },
        );
        item(MENU_WELCOME, &strings.welcome);
        item(MENU_REPORT_PROBLEM, &strings.report_problem);
        if GetAsyncKeyState(i32::from(VK_SHIFT.0)) < 0 {
            item(
                MENU_DIAGNOSE_INPUT,
                &Strings::current_language().text("diagnoseInputMenu"),
            );
        }
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
        // A line of text, not a command: it only tells the user which version is running.
        let version = HSTRING::from(
            strings
                .version
                .replace("{version}", env!("CARGO_PKG_VERSION")),
        );
        let _ = AppendMenuW(
            menu,
            MF_STRING | MF_GRAYED,
            MENU_VERSION,
            PCWSTR(version.as_ptr()),
        );
        item(MENU_QUIT, &strings.quit);

        let mut cursor = POINT::default();
        let _ = GetCursorPos(&mut cursor);
        // The window must be in front for the menu to close when the user clicks elsewhere.
        let _ = SetForegroundWindow(window);
        let command = TrackPopupMenu(
            menu,
            TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_BOTTOMALIGN,
            cursor.x,
            cursor.y,
            None,
            window,
            None,
        );
        let _ = PostMessageW(
            Some(window),
            WM_NULL,
            Default::default(),
            Default::default(),
        );
        let _ = DestroyMenu(menu);
        handle_command(app, command.0 as usize, &settings);
    }
}

fn handle_command(app: &Arc<App>, command: usize, settings: &tsuzuki_core::Settings) {
    let patch = |patch: SettingsPatch| {
        if let Err(error) = app.engine.update_settings(patch) {
            log::info!("settings were not saved: {error}");
            tray::set_tooltip("Tsuzuki - could not save settings");
            return false;
        }
        true
    };
    match command {
        MENU_PAUSE => {
            let paused = !settings.paused;
            if patch(SettingsPatch {
                paused: Some(paused),
                ..SettingsPatch::default()
            }) {
                tray::report_paused(paused);
            }
        }
        MENU_WELCOME => {
            if let Err(error) = open_welcome() {
                show_error(&error);
            }
        }
        MENU_REPORT_PROBLEM => {
            let form = Strings::current_language().feedback_url(env!("CARGO_PKG_VERSION"));
            if let Err(error) = open_url(&form) {
                show_error(&error);
            }
        }
        MENU_DIAGNOSE_INPUT => diagnose_focused_input(app),
        MENU_QUIT => unsafe { windows::Win32::UI::WindowsAndMessaging::PostQuitMessage(0) },
        _ => {}
    }
}

fn diagnose_focused_input(app: &Arc<App>) {
    if app.diagnosing_input.swap(true, Ordering::Relaxed) {
        return;
    }
    let worker_app = app.clone();
    if let Err(error) = thread::Builder::new()
        .name("tsuzuki-input-diagnostic".into())
        .spawn(move || {
            thread::sleep(Duration::from_secs(3));
            let report = worker_app.field.diagnose_focus();
            let ui = worker_app.ui.clone();
            ui.post(move || {
                let language = Strings::current_language();
                let title = HSTRING::from(language.text("diagnoseInputTitle"));
                let instructions = language.text("diagnoseInputReport");
                let copy = language.text("diagnoseInputWindowsCopy");
                let message = HSTRING::from(format!("{instructions}\n{copy}\n\n{report}"));
                unsafe { MessageBoxW(None, &message, &title, MB_OK | MB_SETFOREGROUND) };
                worker_app.diagnosing_input.store(false, Ordering::Relaxed);
            });
        })
    {
        app.diagnosing_input.store(false, Ordering::Relaxed);
        log::info!("input diagnosis could not start: {error}");
        show_error(&Strings::current_language().text("diagnoseInputUnavailable"));
    }
}

/// Replaces the window that is open with the first-run guide.
fn open_welcome() -> Result<(), String> {
    let app = app().ok_or("The program is not running.")?.clone();
    let ui = app.ui.clone();
    ui.post(move || open_page(&app, Page::Welcome));
    Ok(())
}

/// Opens the requested page or brings it to the front.
/// Called on the UI thread.
fn open_page(app: &App, page: Page) {
    let (title, failure) = match page {
        Page::Welcome => (&app.strings.welcome, "The first-run guide could not open."),
    };
    let context = SettingsContext {
        page,
        engine: app.engine.clone(),
        paths: app.paths.clone(),
        secrets: app.secrets.clone(),
        language: Strings::current_language(),
        ui: app.ui.clone(),
        title: format!("Tsuzuki - {}", title.trim_end_matches('.')),
    };
    if let Err(error) = settings_window::open(context) {
        log::info!("the window did not open: {error}");
        show_error(&format!("{failure}\n\n{error}"));
    }
}

/// Opens a web address in the default browser. The settings backend calls this with an address
/// from a fixed list (`ipc::LINKS` in the core), and the menu with the feedback form's address
/// from the locale data. Only `https` addresses are opened.
pub(crate) fn open_url(url: &str) -> Result<(), String> {
    if !url.starts_with("https://") {
        return Err("Only https addresses can be opened.".to_owned());
    }
    let url = HSTRING::from(url);
    unsafe {
        ShellExecuteW(None, w!("open"), &url, None, None, SW_SHOWNORMAL);
    }
    Ok(())
}

fn show_error(message: &str) {
    unsafe {
        MessageBoxW(
            None,
            &HSTRING::from(message),
            w!("Tsuzuki"),
            MB_OK | MB_ICONERROR,
        );
    }
}
