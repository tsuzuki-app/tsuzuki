//! Tests against a real window and the real Windows OCR.

use super::platform::{capture, crop_page, recognize};
use super::*;
use std::ffi::c_void;
use std::sync::{mpsc, Mutex};
use std::thread::{self, JoinHandle};
use windows::core::{w, HSTRING};
use windows::Media::Ocr::OcrEngine;
use windows::Win32::Foundation::{HWND, LPARAM, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    CreateFontW, DeleteObject, FONT_CHARSET, FONT_CLIP_PRECISION, FONT_OUTPUT_PRECISION,
    FONT_QUALITY, HGDIOBJ,
};
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DestroyWindow, DispatchMessageW, GetForegroundWindow, GetMessageW,
    PostThreadMessageW, SendMessageW, ShowWindow, TranslateMessage, MSG, SW_MINIMIZE,
    WINDOW_EX_STYLE, WINDOW_STYLE, WM_QUIT, WM_SETFONT, WS_OVERLAPPEDWINDOW, WS_VISIBLE,
};

/// Much longer than the app's deadline: the first OCR call on a fresh machine, such as a CI
/// runner, can take longer than that.
const PATIENCE: Duration = Duration::from_secs(30);

#[test]
fn browser_crop_excludes_chrome_and_rejects_unsafe_bounds() {
    let bounds = RECT {
        left: -2,
        top: 10,
        right: 2,
        bottom: 14,
    };
    let page = RECT {
        left: -1,
        top: 12,
        right: 1,
        bottom: 14,
    };
    let mut rgb = vec![255; 4 * 4 * 3];
    rgb[2 * 4 * 3..].fill(42);
    assert_eq!(
        crop_page(bounds, page, 4, 4, rgb.clone()),
        Some((2, 2, vec![42; 12]))
    );
    assert!(crop_page(bounds, bounds, 4, 4, rgb.clone()).is_none());
    assert!(crop_page(bounds, RECT { bottom: 15, ..page }, 4, 4, rgb).is_none());
}

/// Held by the tests that capture, because the one capture thread refuses a job while it is busy.
static CAPTURE: Mutex<()> = Mutex::new(());

/// A top-level window that shows large text, on a thread that pumps messages so that
/// `PrintWindow` can ask it to paint.
struct Fixture {
    window: isize,
    thread_id: u32,
    thread: Option<JoinHandle<()>>,
}

impl Fixture {
    fn new(text: &str) -> Self {
        let text = text.to_owned();
        let (sender, receiver) = mpsc::channel();
        let thread = thread::spawn(move || unsafe {
            // A STATIC control as a top-level window; the low bit is SS_CENTER.
            let style = WINDOW_STYLE(WS_OVERLAPPEDWINDOW.0 | WS_VISIBLE.0 | 1);
            let window = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                w!("STATIC"),
                &HSTRING::from(text),
                style,
                120,
                120,
                900,
                320,
                None,
                None,
                None,
                None,
            )
            .expect("a fixture window");
            let font = CreateFontW(
                72,
                0,
                0,
                0,
                400,
                0,
                0,
                0,
                FONT_CHARSET(0),
                FONT_OUTPUT_PRECISION(0),
                FONT_CLIP_PRECISION(0),
                FONT_QUALITY(0),
                0,
                w!("Segoe UI"),
            );
            SendMessageW(
                window,
                WM_SETFONT,
                Some(WPARAM(font.0 as usize)),
                Some(LPARAM(1)),
            );
            sender
                .send((window.0 as isize, GetCurrentThreadId()))
                .expect("the test is waiting");
            let mut message = MSG::default();
            while GetMessageW(&mut message, None, 0, 0).as_bool() {
                let _ = TranslateMessage(&message);
                DispatchMessageW(&message);
            }
            let _ = DestroyWindow(window);
            let _ = DeleteObject(HGDIOBJ(font.0));
        });
        let (window, thread_id) = receiver.recv().expect("the fixture started");
        Self {
            window,
            thread_id,
            thread: Some(thread),
        }
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        unsafe {
            let _ = PostThreadMessageW(self.thread_id, WM_QUIT, WPARAM(0), LPARAM(0));
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn ocr_available() -> bool {
    OcrEngine::TryCreateFromUserProfileLanguages().is_ok()
}

#[test]
fn captures_a_window_as_a_scaled_jpeg_with_ocr_rectangles_inside_it() {
    let _capture = CAPTURE.lock().unwrap_or_else(|poison| poison.into_inner());
    let fixture = Fixture::new("Hello Tsuzuki");
    let image = capture(fixture.window, false, PATIENCE).expect("an image of the fixture window");
    let decoded =
        image::load_from_memory_with_format(&image.jpeg, image::ImageFormat::Jpeg).expect("a JPEG");
    assert!(decoded.width().max(decoded.height()) <= MAX_SIDE);
    assert!(decoded.width() >= 100 && decoded.height() >= 50);

    if !ocr_available() {
        assert!(image.ocr.is_none());
        return;
    }
    let lines = image
        .ocr
        .expect("OCR results when a recognizer is installed");
    let text = lines
        .iter()
        .map(|line| line.text.to_lowercase())
        .collect::<Vec<_>>()
        .join(" ");
    assert!(
        text.contains("hello") || text.contains("tsuzuki"),
        "OCR read {text:?}"
    );
    for word in lines.iter().flat_map(|line| &line.words) {
        let bounds = word.bounds;
        assert!(bounds.width > 0 && bounds.height > 0);
        assert!(bounds.x >= 0 && bounds.y >= 0, "{bounds:?}");
        assert!(
            bounds.x + bounds.width <= decoded.width() as i32,
            "{bounds:?}"
        );
        assert!(
            bounds.y + bounds.height <= decoded.height() as i32,
            "{bounds:?}"
        );
    }
    assert!(image.text_angle.is_none_or(|angle| angle.abs() < 5.0));
}

#[test]
fn recognizes_text_in_an_encoded_image_directly() {
    if !ocr_available() {
        return;
    }
    // A white picture holds no text; recognition must still succeed and report no lines.
    let (jpeg, _, _) = encode_jpeg(300, 100, vec![255; 300 * 100 * 3]).expect("a JPEG");
    let (lines, _) = recognize(&jpeg).expect("OCR runs on a blank image");
    assert!(lines.iter().all(|line| line.text.trim().is_empty()) || lines.is_empty());
    // Bytes that are not an image are an error, not a panic.
    assert!(recognize(&[1, 2, 3]).is_err());
}

#[test]
fn refuses_windows_that_are_gone_minimized_or_not_in_front() {
    let _capture = CAPTURE.lock().unwrap_or_else(|poison| poison.into_inner());
    assert!(capture(0, false, PATIENCE).is_none());
    assert!(capture(0x7fff_ffff, false, PATIENCE).is_none());

    let fixture = Fixture::new("Not in front");
    let in_front = unsafe { GetForegroundWindow() }.0 as isize == fixture.window;
    if !in_front {
        // The foreground rule: an image of a window the user is not typing in is never taken.
        assert!(capture(fixture.window, true, PATIENCE).is_none());
    }
    unsafe {
        let _ = ShowWindow(HWND(fixture.window as *mut c_void), SW_MINIMIZE);
    }
    assert!(capture(fixture.window, false, PATIENCE).is_none());
}
