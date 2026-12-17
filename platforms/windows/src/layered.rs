//! Offscreen 32-bit bitmaps and the layered windows that show them.
//!
//! Every overlay window is a `WS_EX_LAYERED` popup whose content, position, and size are set
//! together by one `UpdateLayeredWindow` call from a premultiplied 32-bit DIB. There is no
//! `WM_PAINT`, so nothing flickers between a move and a repaint, and the window lands exactly on
//! the requested physical rectangle whatever DPI its monitor has (see [`dpi_message`]).

use std::ffi::c_void;
use tsuzuki_core::Rect;
use windows::core::PCWSTR;
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GdiFlush, SelectObject,
    AC_SRC_ALPHA, AC_SRC_OVER, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, BLENDFUNCTION, DIB_RGB_COLORS,
    HBITMAP, HDC, HGDIOBJ,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, GetWindowRect, RegisterClassW, UpdateLayeredWindow, ULW_ALPHA,
    WINDOW_EX_STYLE, WM_DPICHANGED, WM_GETDPISCALEDSIZE, WNDCLASSW, WNDPROC, WS_EX_LAYERED,
    WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};

/// The largest bitmap drawn, in pixels; larger requests are refused rather than allocated.
const MAX_PIXELS: i64 = 64 * 1024 * 1024;

/// A picture in the pixel layout of a 32-bit top-down DIB (`0xAARRGGBB` per `u32`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Frame {
    pub width: i32,
    pub height: i32,
    pub pixels: Vec<u32>,
}

impl Frame {
    pub fn filled(width: i32, height: i32, pixel: u32) -> Option<Self> {
        let count = pixel_count(width, height)?;
        Some(Self {
            width,
            height,
            pixels: vec![pixel; count],
        })
    }
}

fn pixel_count(width: i32, height: i32) -> Option<usize> {
    let count = i64::from(width) * i64::from(height);
    (width > 0 && height > 0 && count <= MAX_PIXELS).then_some(count as usize)
}

/// A 32-bit top-down DIB selected into its own memory DC. GDI can draw into it without any
/// window, and its pixels can be read and written directly.
pub struct Dib {
    dc: HDC,
    bitmap: HBITMAP,
    previous: HGDIOBJ,
    bits: *mut u32,
    count: usize,
}

impl Dib {
    pub fn new(width: i32, height: i32) -> Option<Self> {
        let count = pixel_count(width, height)?;
        unsafe {
            let dc = CreateCompatibleDC(None);
            if dc.is_invalid() {
                return None;
            }
            let info = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: width,
                    // A negative height makes the rows run from the top.
                    biHeight: -height,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut bits: *mut c_void = std::ptr::null_mut();
            match CreateDIBSection(Some(dc), &info, DIB_RGB_COLORS, &mut bits, None, 0) {
                Ok(bitmap) if !bits.is_null() => {
                    let previous = SelectObject(dc, HGDIOBJ(bitmap.0));
                    Some(Self {
                        dc,
                        bitmap,
                        previous,
                        bits: bits.cast(),
                        count,
                    })
                }
                Ok(bitmap) => {
                    let _ = DeleteObject(HGDIOBJ(bitmap.0));
                    let _ = DeleteDC(dc);
                    None
                }
                Err(_) => {
                    let _ = DeleteDC(dc);
                    None
                }
            }
        }
    }

    pub fn dc(&self) -> HDC {
        self.dc
    }

    /// The pixels, after GDI has finished drawing.
    pub fn pixels(&self) -> &[u32] {
        unsafe {
            let _ = GdiFlush();
            std::slice::from_raw_parts(self.bits, self.count)
        }
    }

    pub fn pixels_mut(&mut self) -> &mut [u32] {
        unsafe {
            let _ = GdiFlush();
            std::slice::from_raw_parts_mut(self.bits, self.count)
        }
    }
}

impl Drop for Dib {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.dc, self.previous);
            let _ = DeleteObject(HGDIOBJ(self.bitmap.0));
            let _ = DeleteDC(self.dc);
        }
    }
}

/// Registers a window class once per process. Registering again fails harmlessly.
pub fn register_class(name: PCWSTR, procedure: WNDPROC) {
    unsafe {
        let Ok(module) = GetModuleHandleW(None) else {
            return;
        };
        let class = WNDCLASSW {
            lpfnWndProc: procedure,
            hInstance: module.into(),
            lpszClassName: name,
            ..Default::default()
        };
        RegisterClassW(&class);
    }
}

/// Creates a hidden top-most layered popup that is never activated and stays out of the
/// taskbar and Alt+Tab. `extra` adds styles such as `WS_EX_TRANSPARENT`.
pub fn create_window(class: PCWSTR, extra: WINDOW_EX_STYLE) -> Option<HWND> {
    unsafe {
        let module = GetModuleHandleW(None).ok()?;
        CreateWindowExW(
            WS_EX_LAYERED | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_TOPMOST | extra,
            class,
            PCWSTR::null(),
            WS_POPUP,
            0,
            0,
            1,
            1,
            None,
            None,
            Some(module.into()),
            None,
        )
        .ok()
    }
}

/// Puts `frame` on `window` at (`x`, `y`) in physical screen pixels. `pixels` must already be
/// premultiplied (see `overlay_logic::keyed_to_premultiplied`). Position, size, and content
/// change in one step; the window's visibility does not change.
pub fn present(window: HWND, frame: &Frame, x: i32, y: i32) -> bool {
    let Some(mut dib) = Dib::new(frame.width, frame.height) else {
        return false;
    };
    let target = dib.pixels_mut();
    if target.len() != frame.pixels.len() {
        return false;
    }
    target.copy_from_slice(&frame.pixels);
    let position = POINT { x, y };
    let size = SIZE {
        cx: frame.width,
        cy: frame.height,
    };
    let source = POINT::default();
    let blend = BLENDFUNCTION {
        BlendOp: AC_SRC_OVER as u8,
        BlendFlags: 0,
        SourceConstantAlpha: 255,
        AlphaFormat: AC_SRC_ALPHA as u8,
    };
    unsafe {
        UpdateLayeredWindow(
            window,
            None,
            Some(&position),
            Some(&size),
            Some(dib.dc()),
            Some(&source),
            COLORREF(0),
            Some(&blend),
            ULW_ALPHA,
        )
        .is_ok()
    }
}

/// The window's rectangle in physical screen pixels.
pub fn window_bounds(window: HWND) -> Option<Rect> {
    let mut bounds = RECT::default();
    unsafe { GetWindowRect(window, &mut bounds) }.ok()?;
    Some(Rect {
        x: bounds.left,
        y: bounds.top,
        width: bounds.right - bounds.left,
        height: bounds.bottom - bounds.top,
    })
}

/// Handles the DPI messages of a Per-Monitor V2 window that is moved between monitors with
/// different scale factors. The overlay is always placed in physical pixels that were already
/// computed for the target monitor, so the window keeps its size (`WM_GETDPISCALEDSIZE`) and
/// ignores the rectangle that Windows suggests (`WM_DPICHANGED`). Returns None for other
/// messages.
pub fn dpi_message(window: HWND, message: u32, _wparam: WPARAM, lparam: LPARAM) -> Option<LRESULT> {
    match message {
        WM_GETDPISCALEDSIZE => {
            let size = lparam.0 as *mut SIZE;
            match (window_bounds(window), size.is_null()) {
                (Some(bounds), false) => {
                    unsafe {
                        *size = SIZE {
                            cx: bounds.width,
                            cy: bounds.height,
                        };
                    }
                    Some(LRESULT(1))
                }
                _ => Some(LRESULT(0)),
            }
        }
        WM_DPICHANGED => Some(LRESULT(0)),
        _ => None,
    }
}
