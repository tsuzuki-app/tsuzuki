//! The settings window and the first-run guide: pages in `ui/settings/` shown by WebView2 inside a
//! window of our own. Only one of them is open at a time.
//!
//! The page and the shell talk through `tsuzuki_core::settings_page::ipc` (the page's `window.ipc.postMessage`, and
//! `window.tsuzukiReply` for the answers). The window lives on the UI thread; WebView2 keeps its
//! profile in the data folder, not next to the program.

use crate::language::Language;
use crate::secrets::Secrets;
use crate::settings_shell::WindowsShell;
use crate::ui::Ui;
use raw_window_handle::{HandleError, HasWindowHandle, RawWindowHandle, Win32WindowHandle};
use std::cell::RefCell;
use std::num::NonZeroIsize;
use std::rc::Rc;
use std::sync::Arc;
use tsuzuki_core::settings_page::assets::{asset, is_own_address, CONTENT_SECURITY_POLICY, ORIGIN};
use tsuzuki_core::settings_page::backend::PageBackend;
use tsuzuki_core::settings_page::ipc::{self, Later};
use tsuzuki_core::{AppPaths, Engine};
use windows::core::{w, HSTRING};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MonitorFromPoint, MONITORINFO, MONITOR_DEFAULTTOPRIMARY,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, GetDpiForSystem, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetCursorPos, IsIconic, RegisterClassW,
    SetForegroundWindow, SetWindowPos, ShowWindow, CS_HREDRAW, CS_VREDRAW, CW_USEDEFAULT,
    SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SWP_SHOWWINDOW, SW_RESTORE,
    WINDOW_EX_STYLE, WM_DESTROY, WNDCLASSW, WS_OVERLAPPEDWINDOW,
};
use wry::http::{Request, Response};
use wry::{NewWindowResponse, WebContext, WebView, WebViewBuilder};

/// The first-run guide is wide: its steps lay out in columns. The settings window has the same size,
/// so that the memory editor and the six tabs have room.
const WELCOME_WIDTH: i32 = 1100;
const WELCOME_HEIGHT: i32 = 800;

/// The most of the work area (the screen without the taskbar) that the window may take, in percent.
/// The rest is a margin, so that the window never reaches under the taskbar or off the screen.
const MAX_SHARE_PERCENT: i32 = 92;

/// Where the window goes, in pixels.
#[derive(Debug, PartialEq, Eq)]
struct Placement {
    x: i32,
    y: i32,
    width: i32,
    height: i32,
}

/// Fits a window with the given client size (at 96 DPI) into the work area `(left, top, right,
/// bottom)` of a monitor with the given DPI: the size is cut to the room there is, and the window
/// is centered. The outer size is a little larger than the client size; the frame is small enough
/// for this to be close, and the page scrolls when it is cut.
fn place(work: (i32, i32, i32, i32), dpi: u32, client: (i32, i32)) -> Placement {
    let (left, top, right, bottom) = work;
    let (room_width, room_height) = (right - left, bottom - top);
    let scale = |size: i32| (i64::from(size) * i64::from(dpi) / 96) as i32;
    let width = scale(client.0 + 16).min(room_width * MAX_SHARE_PERCENT / 100);
    let height = scale(client.1 + 39).min(room_height * MAX_SHARE_PERCENT / 100);
    Placement {
        x: left + (room_width - width) / 2,
        y: top + (room_height - height) / 2,
        width,
        height,
    }
}

/// The work area and the DPI of the monitor that the mouse pointer is on.
fn current_monitor() -> Option<((i32, i32, i32, i32), u32)> {
    unsafe {
        let mut cursor = POINT::default();
        let _ = GetCursorPos(&mut cursor);
        let monitor = MonitorFromPoint(cursor, MONITOR_DEFAULTTOPRIMARY);
        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if !GetMonitorInfoW(monitor, &mut info).as_bool() {
            return None;
        }
        let (mut dpi, mut unused) = (0, 0);
        if GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi, &mut unused).is_err() || dpi == 0
        {
            dpi = GetDpiForSystem();
        }
        let work = info.rcWork;
        Some(((work.left, work.top, work.right, work.bottom), dpi.max(96)))
    }
}

/// Which page the window shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Page {
    /// The first-run guide.
    Welcome,
}

impl Page {
    /// The client size of the window for this page at 96 DPI.
    fn size(self) -> (i32, i32) {
        match self {
            Self::Welcome => (WELCOME_WIDTH, WELCOME_HEIGHT),
        }
    }

    fn path(self) -> &'static str {
        match self {
            Self::Welcome => "/welcome.html",
        }
    }
}

/// What the settings window needs from the program.
pub struct SettingsContext {
    pub page: Page,
    pub engine: Arc<Engine>,
    pub paths: AppPaths,
    pub secrets: Arc<Secrets>,
    pub language: Language,
    /// Runs closures on the UI thread; answers that arrive from other threads go through it.
    pub ui: Arc<Ui>,
    /// The window title, for example `Tsuzuki - Settings`.
    pub title: String,
}

struct Open {
    page: Page,
    window: HWND,
    webview: WebView,
    /// WebView2's profile folder setting; it must outlive the web view.
    _context: Box<WebContext>,
}

thread_local! {
    static OPEN: RefCell<Option<Rc<Open>>> = const { RefCell::new(None) };
}

/// The window handle in the form that `wry` wants.
struct Handle(isize);

impl HasWindowHandle for Handle {
    fn window_handle(&self) -> Result<raw_window_handle::WindowHandle<'_>, HandleError> {
        let handle = NonZeroIsize::new(self.0).ok_or(HandleError::Unavailable)?;
        let raw = RawWindowHandle::Win32(Win32WindowHandle::new(handle));
        // The window outlives this value: it is only used while the window is being built.
        Ok(unsafe { raw_window_handle::WindowHandle::borrow_raw(raw) })
    }
}

/// Opens the requested page, or brings it to the front if it is already open. Call on the UI thread.
pub fn open(context: SettingsContext) -> Result<(), String> {
    let existing = OPEN.with(|open| {
        open.try_borrow()
            .ok()?
            .as_ref()
            .map(|open| (open.page, open.window))
    });
    if let Some((page, window)) = existing {
        if page != context.page {
            unsafe { DestroyWindow(window) }.map_err(|error| error.to_string())?;
        } else {
            return present(window);
        }
    }
    let window = create_window(&context.title, context.page.size())?;
    match build_web_view(window, context) {
        Ok(open) => {
            // Drop an earlier Open (a nested open() can leave one) after the borrow ends: closing
            // its WebView can run native code.
            let earlier = OPEN.with(|slot| {
                slot.try_borrow_mut()
                    .ok()
                    .and_then(|mut slot| slot.replace(Rc::new(open)))
            });
            drop(earlier);
            let result = present(window);
            if result.is_err() {
                close();
            }
            result
        }
        Err(error) => {
            unsafe {
                let _ = DestroyWindow(window);
            }
            Err(error)
        }
    }
}

fn present(window: HWND) -> Result<(), String> {
    unsafe {
        if IsIconic(window).as_bool() {
            let _ = ShowWindow(window, SW_RESTORE);
        }
        // A hidden launch can override the process's first call to ShowWindow.
        SetWindowPos(
            window,
            None,
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_SHOWWINDOW,
        )
        .map_err(|error| error.to_string())?;
        let _ = SetForegroundWindow(window);
    }
    Ok(())
}

/// Closes the window if it is open. Call on the UI thread.
pub fn close() {
    let window = OPEN.with(|open| open.try_borrow().ok()?.as_ref().map(|open| open.window));
    if let Some(window) = window {
        unsafe {
            let _ = DestroyWindow(window);
        }
    }
}

fn create_window(title: &str, (width, height): (i32, i32)) -> Result<HWND, String> {
    unsafe {
        let module = GetModuleHandleW(None).map_err(|error| error.to_string())?;
        let class = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(window_proc),
            hInstance: module.into(),
            lpszClassName: w!("Tsuzuki.Settings"),
            ..Default::default()
        };
        // A second registration fails because the class exists, which is fine.
        RegisterClassW(&class);
        // Beside the pointer, inside the part of the screen that the taskbar leaves.
        let placement = match current_monitor() {
            Some((work, dpi)) => place(work, dpi, (width, height)),
            None => {
                let dpi = GetDpiForSystem();
                let mut placement = place((0, 0, i32::MAX / 4, i32::MAX / 4), dpi, (width, height));
                (placement.x, placement.y) = (CW_USEDEFAULT, CW_USEDEFAULT);
                placement
            }
        };
        CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("Tsuzuki.Settings"),
            &HSTRING::from(title),
            WS_OVERLAPPEDWINDOW,
            placement.x,
            placement.y,
            placement.width,
            placement.height,
            None,
            None,
            Some(module.into()),
            None,
        )
        .map_err(|error| error.to_string())
    }
}

fn build_web_view(window: HWND, context: SettingsContext) -> Result<Open, String> {
    let backend = Rc::new(PageBackend {
        engine: context.engine.clone(),
        paths: context.paths.clone(),
        shell: Arc::new(WindowsShell {
            engine: context.engine,
            secrets: context.secrets,
            window: window.0 as isize,
        }),
        language: context.language,
        login: Default::default(),
    });
    let mut web_context = Box::new(WebContext::new(Some(
        context.paths.data_dir.join("webview2"),
    )));
    let handler_backend = backend.clone();
    let ui = context.ui.clone();
    let window_id = window.0 as isize;
    let later: Later = Arc::new(move |reply| ui.post(move || answer(window_id, &reply)));
    let webview = WebViewBuilder::new_with_web_context(&mut web_context)
        .with_custom_protocol("tsuzuki".into(), |_, request| serve(&request))
        .with_url(format!("{ORIGIN}{}", context.page.path()))
        .with_ipc_handler(move |request: Request<String>| {
            if let Some(reply) =
                ipc::handle_with(handler_backend.as_ref(), request.body(), later.clone())
            {
                answer(window_id, &reply);
            }
        })
        .with_navigation_handler(|url| is_own_address(&url))
        .with_new_window_req_handler(|_, _| NewWindowResponse::Deny)
        .with_devtools(false)
        .build(&Handle(window.0 as isize))
        .map_err(|error| format!("The settings page could not start: {error}"))?;
    Ok(Open {
        page: context.page,
        window,
        webview,
        _context: web_context,
    })
}

/// Hands an answer to the page.
fn answer(window_id: isize, reply: &str) {
    // Keep the WebView and its profile alive, but release the slot borrow before calling COM.
    let open = OPEN.with(|open| {
        open.try_borrow()
            .ok()?
            .as_ref()
            .filter(|open| open.window.0 as isize == window_id)
            .cloned()
    });
    if let Some(open) = open {
        let _ = open
            .webview
            .evaluate_script(&format!("window.tsuzukiReply({reply})"));
    }
}

fn serve(request: &Request<Vec<u8>>) -> Response<std::borrow::Cow<'static, [u8]>> {
    use std::borrow::Cow;

    let respond = |status: u16, content_type: &str, body: Cow<'static, [u8]>| {
        Response::builder()
            .status(status)
            .header("Content-Type", content_type)
            .header("Content-Security-Policy", CONTENT_SECURITY_POLICY)
            .header("X-Content-Type-Options", "nosniff")
            .header("Cache-Control", "no-store")
            .body(body)
            .unwrap_or_default()
    };
    let path = request.uri().path();
    if let Some((content_type, body)) = asset(path) {
        respond(200, content_type, Cow::Borrowed(body.as_bytes()))
    } else if let Some(icon) = crate::tray::guide_icon(path) {
        respond(200, "image/svg+xml", Cow::Owned(icon.into_bytes()))
    } else {
        respond(
            404,
            "text/plain; charset=utf-8",
            Cow::Borrowed(b"Not found"),
        )
    }
}

unsafe extern "system" fn window_proc(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    // A panic must not unwind into Windows, where it aborts the process.
    crate::ui::guarded(
        "the settings window procedure",
        || unsafe { DefWindowProcW(window, message, wparam, lparam) },
        || {
            if message == WM_DESTROY {
                // The page goes first, then its profile settings.
                let open = OPEN.with(|open| {
                    open.try_borrow_mut()
                        .ok()
                        .and_then(|mut slot| slot.take())
                });
                drop(open);
                return LRESULT(0);
            }
            unsafe { DefWindowProcW(window, message, wparam, lparam) }
        },
    )
}

#[cfg(test)]
mod windows_tests;

#[cfg(test)]
mod placement_tests {
    use super::*;

    #[test]
    fn a_window_that_fits_is_centered_in_the_work_area() {
        // The first monitor is on the left of the primary one, and has no taskbar on its side.
        let placement = place((-1920, 0, 0, 1040), 96, (1000, 680));
        assert_eq!(
            placement,
            Placement {
                x: -1920 + (1920 - 1016) / 2,
                y: (1040 - 719) / 2,
                width: 1016,
                height: 719,
            }
        );
    }

    #[test]
    fn a_window_that_is_too_large_is_cut_to_the_work_area_and_stays_above_the_taskbar() {
        // A 1080p screen at 150%: the taskbar takes the bottom 48 pixels.
        let work = (0, 0, 1920, 1032);
        let placement = place(work, 144, (1100, 800));
        assert_eq!(placement.width, 1674);
        assert_eq!(placement.height, 1032 * 92 / 100);
        assert!(placement.y >= work.1);
        assert!(placement.y + placement.height <= work.3);
        assert!(placement.x >= work.0);
        assert!(placement.x + placement.width <= work.2);
    }

    #[test]
    fn a_small_screen_still_gets_a_window_inside_it() {
        let work = (0, 40, 1024, 728);
        let placement = place(work, 96, (1100, 800));
        assert_eq!(placement.width, 1024 * 92 / 100);
        assert_eq!(placement.height, (728 - 40) * 92 / 100);
        assert!(placement.x >= work.0 && placement.x + placement.width <= work.2);
        assert!(placement.y >= work.1 && placement.y + placement.height <= work.3);
    }
}

#[cfg(test)]
mod guard_tests {
    use super::*;

    #[test]
    fn closing_while_the_slot_is_busy_does_not_take_the_process_down() {
        let window = create_window("Tsuzuki guard test", (400, 300)).expect("create a window");
        OPEN.with(|slot| {
            let _busy = slot.borrow_mut();
            // WM_DESTROY cannot take the slot now; it must not panic.
            unsafe { DestroyWindow(window) }.expect("destroy the window");
            answer(window.0 as isize, "null");
            close();
        });
        assert!(OPEN.with(|slot| slot.borrow().is_none()));
    }
}
