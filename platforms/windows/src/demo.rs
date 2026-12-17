//! `--overlay-demo`: shows the overlay over a fixture window on every monitor, then a
//! notification, and exits. There is no engine, keyboard hook, or network; it is for checking
//! by eye how the display looks at each scale factor.

use crate::capture_info::{CaptureExtras, FontInfo};
use crate::overlay_logic::rgb;
use crate::presentation::Popup;
use crate::render::{create_font, Smoothing};
use crate::strings::Strings;
use crate::{diag, layered, notification, overlay};
use std::time::{Duration, Instant};
use tsuzuki_core::{Anchor, Rect};
use windows::core::{w, BOOL, HSTRING};
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, ClientToScreen, CreateSolidBrush, DeleteObject, DrawTextW, EndPaint,
    EnumDisplayMonitors, FillRect, GetMonitorInfoW, SelectObject, SetBkMode, SetTextColor,
    DT_NOPREFIX, DT_SINGLELINE, HDC, HGDIOBJ, HMONITOR, MONITORINFO, PAINTSTRUCT, TRANSPARENT,
};
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetClientRect, PeekMessageW,
    SetWindowPos, TranslateMessage, HWND_TOPMOST, MSG, PM_REMOVE, SWP_NOACTIVATE, SWP_SHOWWINDOW,
    WM_DPICHANGED, WM_PAINT, WS_CAPTION, WS_EX_NOACTIVATE, WS_EX_TOPMOST, WS_POPUP, WS_VISIBLE,
};

const BACKGROUND: u32 = rgb(30, 31, 34);
const TEXT: u32 = rgb(220, 220, 220);
const INSET: i32 = 24;
const POINTS: f64 = 12.0;

/// The fixture's size in pixels at 96 DPI.
const SIZE: (i32, i32) = (720, 200);

unsafe extern "system" fn fixture_proc(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match message {
        WM_PAINT => {
            let mut paint = PAINTSTRUCT::default();
            let dc = BeginPaint(window, &mut paint);
            paint_fixture(window, dc);
            let _ = EndPaint(window, &paint);
            LRESULT(0)
        }
        // The demo places the fixture itself in physical pixels.
        WM_DPICHANGED => LRESULT(0),
        _ => DefWindowProcW(window, message, wparam, lparam),
    }
}

fn fixture_font(dpi: u32) -> Option<crate::render::Font> {
    let info = FontInfo {
        name: Some("Segoe UI".into()),
        ..FontInfo::default()
    };
    create_font(
        &info,
        POINTS * f64::from(dpi) / 72.0,
        Smoothing::System,
        dpi,
    )
}

unsafe fn paint_fixture(window: HWND, dc: HDC) {
    let mut client = RECT::default();
    let _ = GetClientRect(window, &mut client);
    let brush = CreateSolidBrush(COLORREF(BACKGROUND));
    FillRect(dc, &client, brush);
    let _ = DeleteObject(HGDIOBJ(brush.0));
    let dpi = GetDpiForWindow(window).max(96);
    let Some(font) = fixture_font(dpi) else {
        return;
    };
    let scale = |value: i32| value * dpi as i32 / 96;
    let previous = SelectObject(dc, font.gdi_object());
    SetBkMode(dc, TRANSPARENT);
    SetTextColor(dc, COLORREF(TEXT));
    let mut second = RECT {
        left: scale(INSET),
        top: scale(INSET) * 3,
        right: client.right,
        bottom: scale(INSET) * 3 + font.line_height,
    };
    let mut units: Vec<u16> = format!("Tsuzuki overlay demo at {dpi} DPI")
        .encode_utf16()
        .collect();
    DrawTextW(dc, &mut units, &mut second, DT_SINGLELINE | DT_NOPREFIX);
    SelectObject(dc, previous);
}

/// Runs the message loop for `duration`.
fn pump(duration: Duration) {
    let deadline = Instant::now() + duration;
    while Instant::now() < deadline {
        unsafe {
            let mut message = MSG::default();
            while PeekMessageW(&mut message, None, 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&message);
                DispatchMessageW(&message);
            }
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

unsafe extern "system" fn collect_monitor(
    monitor: HMONITOR,
    _dc: HDC,
    _rect: *mut RECT,
    data: LPARAM,
) -> BOOL {
    let monitors = &mut *(data.0 as *mut Vec<RECT>);
    let mut info = MONITORINFO {
        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    if GetMonitorInfoW(monitor, &mut info).as_bool() {
        monitors.push(info.rcWork);
    }
    BOOL(1)
}

/// The work areas of all monitors.
pub(crate) fn work_areas() -> Vec<RECT> {
    let mut monitors: Vec<RECT> = Vec::new();
    unsafe {
        let _ = EnumDisplayMonitors(
            None,
            None,
            Some(collect_monitor),
            LPARAM(&mut monitors as *mut Vec<RECT> as isize),
        );
    }
    monitors
}

/// Shows the demo and returns the exit code.
pub fn run(strings: &Strings) -> i32 {
    diag::attach_console();
    println!("Overlay demo: no engine, hooks, or network. It ends by itself.");
    layered::register_class(w!("Tsuzuki.OverlayDemo"), Some(fixture_proc));
    // Never activated, so the demo does not take the keyboard from the app in use.
    let fixture = unsafe {
        CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_NOACTIVATE,
            w!("Tsuzuki.OverlayDemo"),
            &HSTRING::from("Tsuzuki overlay demo"),
            WS_POPUP | WS_CAPTION | WS_VISIBLE,
            100,
            100,
            SIZE.0,
            SIZE.1,
            None,
            None,
            None,
            None,
        )
    };
    let Ok(fixture) = fixture else {
        println!("The fixture window could not be created.");
        return 1;
    };
    for (index, work) in work_areas().iter().enumerate() {
        show_on_monitor(fixture, index, *work);
    }
    for (kind, text) in [
        (Popup::RateLimited, &strings.rate_limited),
        (Popup::CreditsExhausted, &strings.credits_exhausted),
        (Popup::UsageLimitReached, &strings.usage_limit_reached),
        (Popup::SignInRequired, &strings.sign_in_required),
        (Popup::ApiKeyMissing, &strings.api_key_missing),
        (Popup::ResponseFiltered, &strings.response_filtered),
        (Popup::ResponseRefused, &strings.response_refused),
        (Popup::ResponseStopped, &strings.response_stopped),
        (Popup::NoCandidate, &strings.no_candidate),
        (Popup::RequestTimedOut, &strings.request_timed_out),
    ] {
        // Each card replaces the one before it.
        println!("Notification: {kind:?}.");
        notification::show(kind, text);
        pump(Duration::from_secs(2));
    }
    overlay::destroy();
    notification::destroy();
    unsafe {
        let _ = DestroyWindow(fixture);
    }
    println!("Overlay demo finished.");
    0
}

fn show_on_monitor(fixture: HWND, index: usize, work: RECT) {
    unsafe {
        // Place the fixture first, then read its DPI on that monitor.
        let _ = SetWindowPos(
            fixture,
            Some(HWND_TOPMOST),
            work.left + 80,
            work.top + 80,
            SIZE.0,
            SIZE.1,
            SWP_NOACTIVATE | SWP_SHOWWINDOW,
        );
        let dpi = GetDpiForWindow(fixture).max(96);
        let scale = |value: i32| value * dpi as i32 / 96;
        let _ = SetWindowPos(
            fixture,
            Some(HWND_TOPMOST),
            work.left + scale(80),
            work.top + scale(80),
            scale(SIZE.0),
            scale(SIZE.1),
            SWP_NOACTIVATE | SWP_SHOWWINDOW,
        );
        pump(Duration::from_millis(400));
        let Some(font) = fixture_font(dpi) else {
            return;
        };
        let mut client = RECT::default();
        let _ = GetClientRect(fixture, &mut client);
        let mut origin = windows::Win32::Foundation::POINT::default();
        let _ = ClientToScreen(fixture, &mut origin);
        let caret = Rect {
            x: origin.x + scale(INSET),
            y: origin.y + scale(INSET),
            width: 1,
            height: font.line_height,
        };
        let extras = CaptureExtras {
            window: fixture.0 as isize,
            field_right: origin.x + client.right - scale(INSET),
            font: FontInfo {
                name: Some("Segoe UI".into()),
                points: Some(POINTS),
                color: Some(TEXT),
                ..FontInfo::default()
            },
            ..CaptureExtras::default()
        };
        let anchor = Anchor { caret };
        println!(
            "Monitor {index}: work area {},{},{},{}; fixture at {},{}; caret {},{} height {} at {dpi} DPI",
            work.left, work.top, work.right, work.bottom, origin.x, origin.y, caret.x, caret.y,
            caret.height
        );
        println!("  pending dots");
        overlay::show_pending(anchor, Some(&extras));
        pump(Duration::from_secs(2));
        println!("  candidate text");
        overlay::show_suggestion(
            anchor,
            "continues the sentence with a helpful suggestion",
            Some(&extras),
        );
        pump(Duration::from_secs(3));
        println!("  a long candidate cut at the field edge with an ellipsis");
        overlay::show_suggestion(
            anchor,
            &"and this candidate is much too long to fit in the field, so it ends early ".repeat(4),
            Some(&extras),
        );
        pump(Duration::from_secs(2));
        overlay::hide();
        pump(Duration::from_millis(300));
    }
}
