//! The card that tells the user something they need to know, such as a request that was not
//! sent or a limit that was reached. It sits in a corner of the primary monitor's work area,
//! never takes focus, closes when clicked, and disappears on its own once it has been visible
//! for 5 seconds and the user has been idle for 2 seconds.
//!
//! The card is 75% opaque, in the system's light or dark theme, with a color band and
//! an icon for its kind and the first line in bold (see `notification_logic`). Unlike the overlay it is not
//! mouse-transparent (no `WS_EX_TRANSPARENT`), so that it can be clicked; `WS_EX_NOACTIVATE`
//! and `MA_NOACTIVATE` keep the click from activating it. It is a layered window presented
//! with `UpdateLayeredWindow`; the text is drawn on the opaque card in the bitmap, so it may use
//! the system's ClearType smoothing, and the whole card is then made slightly transparent.

use crate::geometry::{notification_origin, Edges};
use crate::layered::{self, dpi_message, present, Frame};
use crate::notification_logic::shadow_margin;
use crate::overlay_logic::{is_idle, should_dismiss, NOTIFICATION_CHECK_MS, NOTIFICATION_IDLE_MS};
use crate::presentation::Popup;
use crate::render::render_notification;
use std::cell::RefCell;
use std::time::Instant;
use windows::core::w;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MonitorFromPoint, MONITORINFO, MONITOR_DEFAULTTOPRIMARY,
};
use windows::Win32::System::SystemInformation::GetTickCount;
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};
use windows::Win32::UI::WindowsAndMessaging::{
    DefWindowProcW, DestroyWindow, KillTimer, SetTimer, SetWindowPos, ShowWindow, HWND_TOPMOST,
    MA_NOACTIVATE, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_SHOWWINDOW, SW_HIDE,
    WINDOW_EX_STYLE, WM_LBUTTONUP, WM_MOUSEACTIVATE, WM_RBUTTONUP, WM_TIMER,
};

const NATIVE: &str = crate::diag::NATIVE_TARGET;
const CLASS: windows::core::PCWSTR = w!("Tsuzuki.Notification");
const CHECK_TIMER: usize = 1;

struct Notification {
    window: HWND,
    /// When the current card appeared, or None while hidden.
    shown_at: Option<Instant>,
}

thread_local! {
    static NOTIFICATION: RefCell<Option<Notification>> = const { RefCell::new(None) };
}

unsafe extern "system" fn window_proc(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if let Some(result) = dpi_message(window, message, wparam, lparam) {
        return result;
    }
    match message {
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
        WM_LBUTTONUP | WM_RBUTTONUP => {
            hide();
            LRESULT(0)
        }
        WM_TIMER if wparam.0 == CHECK_TIMER => {
            check();
            LRESULT(0)
        }
        _ => DefWindowProcW(window, message, wparam, lparam),
    }
}

/// The primary monitor's bounds, work area, and DPI.
fn primary_monitor() -> Option<(Edges, Edges, u32)> {
    unsafe {
        let monitor = MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY);
        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if !GetMonitorInfoW(monitor, &mut info).as_bool() {
            return None;
        }
        let edges = |rect: windows::Win32::Foundation::RECT| Edges {
            left: rect.left,
            top: rect.top,
            right: rect.right,
            bottom: rect.bottom,
        };
        let (mut dpi, mut unused) = (0, 0);
        if GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi, &mut unused).is_err() || dpi == 0
        {
            dpi = 96;
        }
        Some((edges(info.rcMonitor), edges(info.rcWork), dpi))
    }
}

/// The card of `kind` for `text` at `dpi` in the system theme, premultiplied and ready for
/// the window.
pub(crate) fn card(kind: Popup, text: &str, dpi: u32) -> Option<Frame> {
    render_notification(kind, text, dpi, crate::tray::system_light_theme())
}

/// Shows `text` on a card of `kind`, replacing any card that is already shown. Returns
/// whether it is shown.
pub fn show(kind: Popup, text: &str) -> bool {
    NOTIFICATION.with(|cell| {
        let Ok(mut slot) = cell.try_borrow_mut() else {
            return false;
        };
        if slot.is_none() {
            layered::register_class(CLASS, Some(window_proc));
            let Some(window) = layered::create_window(CLASS, WINDOW_EX_STYLE(0)) else {
                return false;
            };
            *slot = Some(Notification {
                window,
                shown_at: None,
            });
        }
        let Some(notification) = slot.as_mut() else {
            return false;
        };
        let Some((screen, work, dpi)) = primary_monitor() else {
            return false;
        };
        let Some(frame) = card(kind, text, dpi) else {
            return false;
        };
        // The card, not its shadow, keeps the usual distance from the work area's edges.
        let margin = shadow_margin(dpi);
        let (card_x, card_y) = notification_origin(
            screen,
            work,
            frame.width - margin * 2,
            frame.height - margin * 2,
        );
        let (x, y) = (card_x - margin, card_y - margin);
        if !present(notification.window, &frame, x, y) {
            return false;
        }
        unsafe {
            let _ = SetWindowPos(
                notification.window,
                Some(HWND_TOPMOST),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW,
            );
            SetTimer(
                Some(notification.window),
                CHECK_TIMER,
                NOTIFICATION_CHECK_MS,
                None,
            );
        }
        notification.shown_at = Some(Instant::now());
        log::trace!(
            target: NATIVE,
            "notification at {x},{y} {}x{} dpi {dpi}",
            frame.width,
            frame.height
        );
        true
    })
}

/// Hides the card.
pub fn hide() {
    NOTIFICATION.with(|cell| {
        if let Ok(mut slot) = cell.try_borrow_mut() {
            if let Some(notification) = slot.as_mut() {
                notification.hide();
            }
        }
    });
}

/// Destroys the card's window. Call on the UI thread before it ends.
pub fn destroy() {
    NOTIFICATION.with(|cell| {
        if let Ok(mut slot) = cell.try_borrow_mut() {
            if let Some(notification) = slot.take() {
                unsafe {
                    let _ = KillTimer(Some(notification.window), CHECK_TIMER);
                    let _ = DestroyWindow(notification.window);
                }
            }
        }
    });
}

/// Whether the user has not touched the keyboard or mouse for `NOTIFICATION_IDLE_MS`.
fn user_idle() -> bool {
    let mut info = LASTINPUTINFO {
        cbSize: std::mem::size_of::<LASTINPUTINFO>() as u32,
        dwTime: 0,
    };
    unsafe {
        GetLastInputInfo(&mut info).as_bool()
            && is_idle(GetTickCount(), info.dwTime, NOTIFICATION_IDLE_MS)
    }
}

fn check() {
    NOTIFICATION.with(|cell| {
        let Ok(mut slot) = cell.try_borrow_mut() else {
            return;
        };
        let Some(notification) = slot.as_mut() else {
            return;
        };
        match notification.shown_at {
            Some(shown_at) => {
                if should_dismiss(shown_at.elapsed().as_secs_f64(), user_idle()) {
                    notification.hide();
                }
            }
            None => notification.hide(),
        }
    });
}

impl Notification {
    fn hide(&mut self) {
        self.shown_at = None;
        unsafe {
            let _ = KillTimer(Some(self.window), CHECK_TIMER);
            let _ = ShowWindow(self.window, SW_HIDE);
        }
    }
}

/// The card's window and whether it is shown, for the tests on this thread.
#[cfg(test)]
pub(crate) fn snapshot() -> Option<(HWND, bool)> {
    NOTIFICATION.with(|cell| {
        cell.borrow()
            .as_ref()
            .map(|notification| (notification.window, notification.shown_at.is_some()))
    })
}
