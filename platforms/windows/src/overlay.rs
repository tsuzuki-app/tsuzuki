//! Draws the pending dots and candidate text next to the caret on the UI thread.
//!
//! # Rendering technique
//!
//! The old shell drew with GDI+ into a form with `Opacity = 0.48` and a `TransparencyKey`
//! (`SetLayeredWindowAttributes(LWA_ALPHA | LWA_COLORKEY)`) and kept the text and dots aliased so
//! that the key color never blended into their edges. This port keeps that look exactly but
//! presents it differently:
//!
//! 1. The picture is drawn offscreen into a 32-bit DIB on a key color (magenta, or lime for
//!    magenta text), with GDI text in `NONANTIALIASED_QUALITY` and dots rasterized by pixel
//!    centers. Every pixel is therefore either the key or a content color.
//! 2. Key pixels become fully transparent and all others get alpha 122 (0.48), premultiplied.
//! 3. One `UpdateLayeredWindow(ULW_ALPHA)` call sets the content, the position, and the size.
//!
//! Compared with `SetLayeredWindowAttributes` plus `WM_PAINT`, this changes the window's bounds
//! and content atomically (no flash of the old content at the new place, no flicker while the
//! dots animate), it never depends on the window's own DPI scaling because the bitmap already
//! has the physical size, and the pixels that reach the screen are exactly the ones the tests
//! inspect. Anti-aliased text (DirectWrite with per-pixel alpha) would read slightly better at
//! low DPI, but it needs Direct2D, makes glyph edges translucent over unknown backgrounds, and
//! would change the established look; it can replace step 1 later without touching the rest.
//!
//! # DPI and monitors
//!
//! The process is Per-Monitor V2 aware, so the caret rectangle, the field edge, work areas, and
//! window rectangles are all physical pixels in one virtual-screen space (negative left of or
//! above the primary monitor). The monitor is the one that contains the caret point; its work
//! area bounds the overlay. The font's pixel size uses the DPI at which the editor's text
//! appears: `GetDpiForWindow` for per-monitor aware editors, else the DPI of the editor's
//! monitor (Windows stretches DPI-unaware and system-aware windows to it). Overlay windows are
//! created at (0, 0) on the primary monitor; when `UpdateLayeredWindow` moves one onto a monitor
//! with another scale, Windows sends `WM_GETDPISCALEDSIZE` and `WM_DPICHANGED`, and
//! `layered::dpi_message` keeps the size and ignores the suggested rectangle. After every show
//! the window rectangle is compared with the requested one and presented again if it differs.

use crate::capture_info::{CaptureExtras, FontInfo};
use crate::geometry::{
    candidate_bounds, dots_bounds, effective_dpi, insertion_point, readable_candidate, room_at,
    text_top_inset, wrap_candidate, Edges, EditorDpi, Room,
};
use crate::layered::{self, dpi_message, present, window_bounds, Frame};
use crate::overlay_logic::{
    color_key_for, colorref_to_pixel, composite_on_background, keyed_to_premultiplied,
    opacity_alpha, DOTS_FRAME_MS, KEY_MAGENTA, OVERLAY_OPACITY,
};
use crate::render::{
    candidate_font, face_name, measure_line, render_candidate, render_dots,
    render_wrapped_candidate, Font, Smoothing,
};
use std::cell::RefCell;
use std::ffi::c_void;
use std::time::Instant;
use tsuzuki_core::{Anchor, Rect};
use windows::core::w;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    GetDC, GetMonitorInfoW, GetPixel, GetSysColor, MonitorFromPoint, MonitorFromWindow, ReleaseDC,
    CLR_INVALID, COLOR_WINDOWTEXT, HMONITOR, MONITORINFO, MONITOR_DEFAULTTONEAREST,
    MONITOR_DEFAULTTONULL,
};
use windows::Win32::UI::HiDpi::{
    GetAwarenessFromDpiAwarenessContext, GetDpiForMonitor, GetDpiForWindow,
    GetWindowDpiAwarenessContext, DPI_AWARENESS_PER_MONITOR_AWARE, MDT_EFFECTIVE_DPI,
};
use windows::Win32::UI::WindowsAndMessaging::{
    DefWindowProcW, DestroyWindow, IsWindowVisible, KillTimer, SetTimer, SetWindowPos, ShowWindow,
    HTTRANSPARENT, HWND_TOPMOST, MA_NOACTIVATE, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE,
    SWP_SHOWWINDOW, SW_HIDE, WM_MOUSEACTIVATE, WM_NCHITTEST, WM_TIMER, WS_EX_TRANSPARENT,
};

const NATIVE: &str = crate::diag::NATIVE_TARGET;
const CLASS: windows::core::PCWSTR = w!("Tsuzuki.Overlay");
const DOTS_TIMER: usize = 1;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Mode {
    Hidden,
    Dots { bounds: Rect, started: Instant },
    Text { bounds: Rect },
}

struct Overlay {
    popup: HWND,
    mode: Mode,
}

thread_local! {
    static OVERLAY: RefCell<Option<Overlay>> = const { RefCell::new(None) };
}

/// Where the overlay may go for one caret.
#[derive(Clone, Copy, Debug)]
struct Placement {
    caret: Rect,
    work: Edges,
    room: Room,
    dpi: u32,
}

fn hwnd(value: isize) -> HWND {
    HWND(value as *mut c_void)
}

fn monitor_dpi(monitor: HMONITOR) -> Option<u32> {
    let (mut x, mut y) = (0, 0);
    unsafe { GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut x, &mut y) }.ok()?;
    (x > 0).then_some(x)
}

/// The DPI at which the editor window's text appears.
pub(crate) fn editor_dpi(window: isize, caret_monitor: HMONITOR) -> u32 {
    if window == 0 {
        return effective_dpi(EditorDpi::Unknown, monitor_dpi(caret_monitor));
    }
    let handle = hwnd(window);
    unsafe {
        let context = GetWindowDpiAwarenessContext(handle);
        if context.0.is_null() {
            return effective_dpi(EditorDpi::Unknown, monitor_dpi(caret_monitor));
        }
        if GetAwarenessFromDpiAwarenessContext(context) == DPI_AWARENESS_PER_MONITOR_AWARE {
            return effective_dpi(
                EditorDpi::PerMonitor(GetDpiForWindow(handle)),
                monitor_dpi(caret_monitor),
            );
        }
        let own = MonitorFromWindow(handle, MONITOR_DEFAULTTONEAREST);
        let dpi = monitor_dpi(own).or_else(|| monitor_dpi(caret_monitor));
        effective_dpi(EditorDpi::Stretched, dpi)
    }
}

fn edges(rect: RECT) -> Edges {
    Edges {
        left: rect.left,
        top: rect.top,
        right: rect.right,
        bottom: rect.bottom,
    }
}

/// The work area and room at the caret, or None when the caret is on no monitor or there is no
/// room. Without capture extras the field is taken to reach the work area's right edge.
fn place(caret: Rect, extras: Option<&CaptureExtras>, allow_wrap: bool) -> Option<Placement> {
    let monitor = unsafe {
        MonitorFromPoint(
            POINT {
                x: caret.x,
                y: caret.y,
            },
            MONITOR_DEFAULTTONULL,
        )
    };
    if monitor.is_invalid() {
        return None;
    }
    let mut info = MONITORINFO {
        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    if !unsafe { GetMonitorInfoW(monitor, &mut info) }.as_bool() {
        return None;
    }
    let work = edges(info.rcWork);
    let field_right = extras.map_or(i32::MAX, |extras| extras.field_right);
    let room = room_at(caret, field_right, work).or_else(|| {
        // An exact right-edge caret can still wrap if the lower rows belong to the editor.
        if allow_wrap && extras.is_some_and(|e| e.wrap_area.is_some()) && caret.x == field_right {
            return room_at(caret, i32::MAX, work).map(|room| Room { width: 0, ..room });
        }
        log::trace!(
            target: NATIVE,
            "overlay has no room: caret {},{} height {}, field right {}, work area {:?}",
            caret.x,
            caret.y,
            caret.height,
            field_right,
            work,
        );
        None
    })?;
    let dpi = editor_dpi(extras.map_or(0, |extras| extras.window), monitor);
    Some(Placement {
        caret,
        work,
        room,
        dpi,
    })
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
        WM_TIMER if wparam.0 == DOTS_TIMER => {
            tick();
            LRESULT(0)
        }
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
        WM_NCHITTEST => LRESULT(HTTRANSPARENT as isize),
        _ => DefWindowProcW(window, message, wparam, lparam),
    }
}

fn with_overlay(action: impl FnOnce(&mut Overlay) -> Option<()>) -> bool {
    OVERLAY
        .with(|cell| {
            let mut slot = cell.try_borrow_mut().ok()?;
            if slot.is_none() {
                layered::register_class(CLASS, Some(window_proc));
                let popup = layered::create_window(CLASS, WS_EX_TRANSPARENT)?;
                *slot = Some(Overlay {
                    popup,
                    mode: Mode::Hidden,
                });
            }
            let overlay = slot.as_mut()?;
            if action(overlay).is_none() {
                overlay.hide();
                return None;
            }
            Some(())
        })
        .is_some()
}

/// Shows the pending dots at the caret. Returns false (and hides everything) when there is no
/// room at the caret.
pub fn show_pending(anchor: Anchor, extras: Option<&CaptureExtras>) -> bool {
    if extras.is_some_and(|extras| extras.inline_placeholder.is_some()) {
        // The editor is already displaying its own placeholder where the dots would appear.
        hide();
        return true;
    }
    let caret = insertion_point(anchor.caret);
    with_overlay(|overlay| {
        let placement = place(caret, extras, false)?;
        let bounds = dots_bounds(caret, placement.room)?;
        overlay.stop_dots();
        let frame = dots_frame(bounds, 0.0)?;
        if !overlay.show_popup(&frame, bounds) {
            return None;
        }
        overlay.mode = Mode::Dots {
            bounds,
            started: Instant::now(),
        };
        unsafe { SetTimer(Some(overlay.popup), DOTS_TIMER, DOTS_FRAME_MS, None) };
        log::trace!(
            target: NATIVE,
            "overlay pending at {},{} {}x{} work area {},{},{},{}",
            bounds.x,
            bounds.y,
            bounds.width,
            bounds.height,
            placement.work.left,
            placement.work.top,
            placement.work.right,
            placement.work.bottom,
        );
        Some(())
    })
}

/// Best-effort visible text capacity using the same font and geometry as the overlay.
pub fn suggestion_budget(caret: Rect, before: &str, extras: &CaptureExtras) -> Option<u32> {
    if extras.field_right <= 0 && caret.x >= 0 {
        return None;
    }
    let caret = insertion_point(caret);
    let text_line = extras
        .font
        .reference_line
        .map_or(caret, |(y, height)| Rect { y, height, ..caret });
    let placement =
        place(text_line, Some(extras), true).or_else(|| place(caret, Some(extras), true))?;
    let (font, _) = candidate_font(
        &extras.font,
        caret.height,
        Smoothing::Aliased,
        placement.dpi,
    )?;
    let sample = tsuzuki_core::suggestion_budget_sample(before);
    let sample_width = measure_line(&font, sample).0;
    let top = text_top_inset(placement.caret.height, font.line_height);
    let width = wrap_metrics(placement, Some(extras), &font, top).map_or(
        f64::from(placement.room.width),
        |(_, _, width, _, max_lines, _)| {
            f64::from(placement.room.width) + f64::from(width) * f64::from(max_lines - 1)
        },
    );
    tsuzuki_core::estimate_suggestion_budget(
        width,
        f64::from(sample_width),
        sample.chars().count() as u32,
    )
}

/// Shows the candidate at the caret, replacing the pending dots. Returns false (and hides
/// everything) when there is no room at the caret or the text cannot be drawn.
pub fn show_suggestion(anchor: Anchor, text: &str, extras: Option<&CaptureExtras>) -> bool {
    let caret = insertion_point(anchor.caret);
    with_overlay(|overlay| {
        overlay.stop_dots();
        let default_font = FontInfo::default();
        let font_info = extras.map_or(&default_font, |extras| &extras.font);
        let text_line =
            font_info
                .reference_line
                .map_or(caret, |(y, height)| Rect { y, height, ..caret });
        let mut placement =
            place(text_line, extras, true).or_else(|| place(caret, extras, true))?;
        let (font, pixels) =
            candidate_font(font_info, caret.height, Smoothing::Aliased, placement.dpi)?;
        if font_info.align_reference_bottom {
            let line = placement.caret;
            let aligned_line = Rect {
                y: line
                    .y
                    .saturating_add(line.height)
                    .saturating_sub(font.line_height),
                height: font.line_height,
                ..line
            };
            placement = place(aligned_line, extras, true).unwrap_or(placement);
        }
        let color = font_info
            .color
            .unwrap_or_else(|| unsafe { GetSysColor(COLOR_WINDOWTEXT) })
            & 0x00FF_FFFF;
        let key = color_key_for(color);
        let (text_width, text_height) = measure_line(&font, text);
        let measure = |text: &str| measure_line(&font, text).0;
        let top = text_top_inset(placement.caret.height, font.line_height);
        if text_width > placement.room.width {
            if let Some((bounds, mut frame, lines)) =
                wrapped_frame(placement, extras, text, &font, color, top, measure)
            {
                keyed_to_premultiplied(&mut frame.pixels, key, opacity_alpha(OVERLAY_OPACITY));
                if !overlay.show_popup(&frame, bounds) {
                    return None;
                }
                overlay.mode = Mode::Text { bounds };
                log::trace!(target: NATIVE, "overlay suggestion wrapped rows={lines} at {},{} {}x{}",
                    bounds.x, bounds.y, bounds.width, bounds.height);
                return Some(());
            }
        }
        if !readable_candidate(text, placement.room.width, &measure) {
            return None;
        }
        let mut bounds = candidate_bounds(placement.caret, placement.room, text_width, text_height);
        let mask = if let Some(prompt) = extras.and_then(|extras| extras.inline_placeholder) {
            let right = prompt.x.saturating_add(prompt.width);
            let bottom = prompt.y.saturating_add(prompt.height);
            bounds.width = bounds
                .width
                .max(right.saturating_sub(bounds.x))
                .min(placement.room.width);
            bounds.height = bounds
                .height
                .max(bottom.saturating_sub(bounds.y))
                .min(placement.room.height);
            Some((
                prompt,
                editor_background(
                    right.saturating_add(3),
                    prompt.y.saturating_add(prompt.height / 2),
                )?,
            ))
        } else {
            None
        };
        let mut frame =
            render_candidate(text, &font, color, key, bounds.width, bounds.height, top)?;
        keyed_to_premultiplied(&mut frame.pixels, key, opacity_alpha(OVERLAY_OPACITY));
        if let Some((prompt, background)) = mask {
            let left = prompt.x.saturating_sub(bounds.x).clamp(0, bounds.width) as usize;
            let right = prompt
                .x
                .saturating_add(prompt.width)
                .saturating_sub(bounds.x)
                .clamp(0, bounds.width) as usize;
            let top = prompt.y.saturating_sub(bounds.y).clamp(0, bounds.height) as usize;
            let bottom = prompt
                .y
                .saturating_add(prompt.height)
                .saturating_sub(bounds.y)
                .clamp(0, bounds.height) as usize;
            for row in frame
                .pixels
                .chunks_mut(bounds.width as usize)
                .take(bottom)
                .skip(top)
            {
                composite_on_background(&mut row[left..right], background);
            }
        }
        if !overlay.show_popup(&frame, bounds) {
            return None;
        }
        overlay.mode = Mode::Text { bounds };
        log::trace!(
            target: NATIVE,
            "overlay suggestion at {},{} {}x{} font {:.1}px ({}) weight {:?} at {} dpi, inset {}, clipped={}, work area {},{},{},{}",
            bounds.x,
            bounds.y,
            bounds.width,
            bounds.height,
            pixels,
            face_name(&font).as_deref().unwrap_or("unknown face"),
            font_info.weight,
            placement.dpi,
            top,
            text_width > bounds.width,
            placement.work.left,
            placement.work.top,
            placement.work.right,
            placement.work.bottom,
        );
        Some(())
    })
}

fn wrap_metrics(
    placement: Placement,
    extras: Option<&CaptureExtras>,
    font: &Font,
    top: i32,
) -> Option<(i32, i32, i32, i32, i32, i32)> {
    let (extras, wrap) = extras.and_then(|e| e.wrap_area.map(|area| (e, area)))?;
    let x = wrap.left.max(placement.work.left);
    let y = placement.caret.y;
    let width = extras
        .field_right
        .min(placement.work.right)
        .saturating_sub(x);
    let available = wrap.bottom.min(placement.work.bottom).saturating_sub(y);
    let line_size = placement
        .caret
        .height
        .max(top.saturating_add(font.line_height));
    let advance = wrap.line_height.max(line_size);
    if advance <= 0 || available < line_size.saturating_add(advance) || width <= 0 {
        return None;
    }
    // A large document can expose many empty rows; keep the overlay itself small.
    let max_lines = (1 + (available - line_size) / advance).min(8);
    Some((x, y, width, advance, max_lines, line_size))
}

fn wrapped_frame(
    placement: Placement,
    extras: Option<&CaptureExtras>,
    text: &str,
    font: &Font,
    color: u32,
    top: i32,
    measure: impl Fn(&str) -> i32,
) -> Option<(Rect, Frame, i32)> {
    let (x, y, width, advance, max_lines, line_size) = wrap_metrics(placement, extras, font, top)?;
    let lines = wrap_candidate(text, placement.room.width, width, max_lines, measure);
    let last_row = lines.last()?.row;
    if last_row == 0 {
        return None;
    }
    let height = line_size + last_row * advance;
    let frame = render_wrapped_candidate(
        &lines,
        font,
        color,
        color_key_for(color),
        (width, height),
        (placement.caret.x.saturating_sub(x), top, advance),
    )?;
    Some((
        Rect {
            x,
            y,
            width,
            height,
        },
        frame,
        last_row + 1,
    ))
}

fn editor_background(x: i32, y: i32) -> Option<u32> {
    unsafe {
        let dc = GetDC(None);
        if dc.0.is_null() {
            return None;
        }
        let color = GetPixel(dc, x, y);
        ReleaseDC(None, dc);
        (color.0 != CLR_INVALID).then(|| colorref_to_pixel(color.0))
    }
}

/// Hides the dots or the candidate.
pub fn hide() {
    OVERLAY.with(|cell| {
        if let Ok(mut slot) = cell.try_borrow_mut() {
            if let Some(overlay) = slot.as_mut() {
                overlay.hide();
            }
        }
    });
}

/// Destroys the overlay windows. Call on the UI thread before it ends.
pub fn destroy() {
    OVERLAY.with(|cell| {
        if let Ok(mut slot) = cell.try_borrow_mut() {
            if let Some(overlay) = slot.take() {
                unsafe {
                    let _ = KillTimer(Some(overlay.popup), DOTS_TIMER);
                    let _ = DestroyWindow(overlay.popup);
                }
            }
        }
    });
}

/// Redraws the dots. Called by the timer while they are shown.
fn tick() {
    OVERLAY.with(|cell| {
        let Ok(mut slot) = cell.try_borrow_mut() else {
            return;
        };
        let Some(overlay) = slot.as_mut() else {
            return;
        };
        // A timer message may still arrive after the dots were replaced or hidden.
        let Mode::Dots { bounds, started } = overlay.mode else {
            overlay.stop_dots();
            return;
        };
        if !unsafe { IsWindowVisible(overlay.popup) }.as_bool() {
            overlay.stop_dots();
            return;
        }
        if let Some(frame) = dots_frame(bounds, started.elapsed().as_secs_f64()) {
            present(overlay.popup, &frame, bounds.x, bounds.y);
        }
    });
}

/// A premultiplied frame of the dots, ready for the window.
fn dots_frame(bounds: Rect, elapsed: f64) -> Option<Frame> {
    let mut frame = render_dots(bounds.width, bounds.height, elapsed)?;
    keyed_to_premultiplied(
        &mut frame.pixels,
        colorref_to_pixel(KEY_MAGENTA),
        opacity_alpha(OVERLAY_OPACITY),
    );
    Some(frame)
}

impl Overlay {
    fn stop_dots(&mut self) {
        unsafe {
            let _ = KillTimer(Some(self.popup), DOTS_TIMER);
        }
        if matches!(self.mode, Mode::Dots { .. }) {
            self.mode = Mode::Hidden;
        }
    }

    fn hide(&mut self) {
        self.stop_dots();
        self.mode = Mode::Hidden;
        unsafe {
            let _ = ShowWindow(self.popup, SW_HIDE);
        }
    }

    fn show_popup(&mut self, frame: &Frame, bounds: Rect) -> bool {
        if !present(self.popup, frame, bounds.x, bounds.y) {
            return false;
        }
        unsafe {
            let _ = SetWindowPos(
                self.popup,
                Some(HWND_TOPMOST),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW,
            );
        }
        if window_bounds(self.popup) != Some(bounds) {
            // A DPI change while moving must not leave the window scaled or shifted.
            log::trace!(
                target: NATIVE,
                "overlay landed at {:?} instead of {},{} {}x{}; placing it again",
                window_bounds(self.popup).map(|r| (r.x, r.y, r.width, r.height)),
                bounds.x,
                bounds.y,
                bounds.width,
                bounds.height
            );
            present(self.popup, frame, bounds.x, bounds.y);
        }
        true
    }
}

/// What the tests read back from the overlay on their thread.
#[cfg(test)]
#[derive(Debug)]
pub(crate) struct Snapshot {
    pub popup: HWND,
    pub dots: bool,
    pub text: bool,
}

#[cfg(test)]
pub(crate) fn snapshot() -> Option<Snapshot> {
    OVERLAY.with(|cell| {
        cell.borrow().as_ref().map(|overlay| Snapshot {
            popup: overlay.popup,
            dots: matches!(overlay.mode, Mode::Dots { .. }),
            text: matches!(overlay.mode, Mode::Text { .. }),
        })
    })
}

#[cfg(all(test, windows))]
mod windows_tests;
