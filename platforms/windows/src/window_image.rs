//! The window screenshot with local OCR that `capture(want_image)` attaches to the snapshot.
//!
//! The window is rendered with `PrintWindow`, scaled so that its longer side is at most 1280
//! pixels, and encoded as JPEG. Windows' own OCR then reads that same JPEG, so the rectangles it
//! returns are in the coordinates of the image that is sent. The core decides what to black out.
//!
//! Everything runs on one worker thread with a deadline. `PrintWindow` waits for the target
//! window's thread and OCR can take a while, and neither may stall the engine for long.

use std::time::Duration;
use tsuzuki_core::{OcrLine, OcrWord, Rect, WindowImage};

#[cfg(any(windows, test))]
fn needs_page_crop(class: &str) -> bool {
    class.starts_with("Chrome_WidgetWin_") || class == "MozillaWindowClass"
}

/// The longer side of the sent image, in pixels.
pub const MAX_SIDE: u32 = 1280;
/// Windows larger than this many pixels are not captured.
const MAX_PIXELS: u64 = 20_000_000;
/// JPEG quality of the sent image.
const JPEG_QUALITY: u8 = 80;
/// How long a capture with OCR may take before the image is given up.
const TIMEOUT: Duration = Duration::from_millis(4000);

/// The size after scaling the longer side down to `MAX_SIDE`. Never scales up.
pub fn scaled_size(width: u32, height: u32) -> (u32, u32) {
    let longest = width.max(height);
    if width == 0 || height == 0 || longest <= MAX_SIDE {
        return (width, height);
    }
    let scale = f64::from(MAX_SIDE) / f64::from(longest);
    let scale_side = |side: u32| ((f64::from(side) * scale) as u32).max(1);
    (scale_side(width), scale_side(height))
}

/// Whether a window of this size is captured at all.
pub fn is_capturable(width: i64, height: i64) -> bool {
    width > 0 && height > 0 && (width as u64) * (height as u64) <= MAX_PIXELS
}

/// The smallest whole-pixel rectangle that contains an OCR rectangle given in fractional pixels.
/// Rounding outward keeps every part of the word inside, so that blacking it out covers it.
pub fn enclosing_rect(x: f32, y: f32, width: f32, height: f32) -> Option<Rect> {
    if ![x, y, width, height].iter().all(|value| value.is_finite()) {
        return None;
    }
    let left = x.floor() as i64;
    let top = y.floor() as i64;
    let right = (x + width).ceil() as i64;
    let bottom = (y + height).ceil() as i64;
    let fits = |value: i64| i32::try_from(value).ok();
    Some(Rect {
        x: fits(left)?,
        y: fits(top)?,
        width: fits(right - left)?,
        height: fits(bottom - top)?,
    })
}

/// Turns the 32-bit pixels of a top-down bitmap (blue, green, red, unused) into RGB bytes.
pub fn bgrx_to_rgb(pixels: &[u8]) -> Vec<u8> {
    let mut rgb = Vec::with_capacity(pixels.len() / 4 * 3);
    for pixel in pixels.as_chunks::<4>().0 {
        rgb.extend_from_slice(&[pixel[2], pixel[1], pixel[0]]);
    }
    rgb
}

/// Scales RGB pixels with a triangle filter and encodes them as JPEG.
pub fn encode_jpeg(width: u32, height: u32, rgb: Vec<u8>) -> Option<(Vec<u8>, u32, u32)> {
    let bitmap = image::RgbImage::from_raw(width, height, rgb)?;
    let (target_width, target_height) = scaled_size(width, height);
    let scaled;
    let bitmap = if (target_width, target_height) == (width, height) {
        &bitmap
    } else {
        scaled = image::imageops::resize(
            &bitmap,
            target_width,
            target_height,
            image::imageops::FilterType::Triangle,
        );
        &scaled
    };
    let mut jpeg = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, JPEG_QUALITY)
        .encode(
            bitmap.as_raw(),
            bitmap.width(),
            bitmap.height(),
            image::ExtendedColorType::Rgb8,
        )
        .ok()?;
    Some((jpeg, bitmap.width(), bitmap.height()))
}

/// Captures the top-level `window` that holds the field as a scaled-down JPEG with OCR results.
/// Returns None when no image should be attached: the window is not in front, is minimized or
/// too large, cannot be rendered, or took too long.
#[cfg(windows)]
pub fn capture_window_image(window: isize) -> Option<WindowImage> {
    platform::capture(window, true, TIMEOUT)
}

#[cfg(not(windows))]
pub fn capture_window_image(_window: isize) -> Option<WindowImage> {
    None
}

#[cfg(windows)]
mod platform {
    use super::*;
    use std::ffi::c_void;
    use std::sync::OnceLock;
    use windows::core::Interface;
    use windows::Graphics::Imaging::BitmapDecoder;
    use windows::Media::Ocr::OcrEngine;
    use windows::Storage::Streams::{DataWriter, IRandomAccessStream, InMemoryRandomAccessStream};
    use windows::Win32::Foundation::{HWND, RECT};
    use windows::Win32::Graphics::Gdi::{
        CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GdiFlush, GetDC, ReleaseDC,
        SelectObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, HGDIOBJ,
    };
    use windows::Win32::Storage::Xps::{PrintWindow, PRINT_WINDOW_FLAGS};
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER,
        COINIT_MULTITHREADED,
    };
    use windows::Win32::UI::Accessibility::{
        CUIAutomation, IUIAutomation, UIA_DocumentControlTypeId,
    };
    use windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowRect, IsIconic};

    use crate::capture_worker::Worker;

    /// `PW_RENDERFULLCONTENT`: also renders DirectComposition content such as browsers.
    const RENDER_FULL_CONTENT: u32 = 2;

    /// Keeps the worker thread's COM apartment alive.
    struct Apartment;

    impl Drop for Apartment {
        fn drop(&mut self) {
            unsafe { CoUninitialize() };
        }
    }

    static WORKER: OnceLock<Result<Worker<Apartment>, String>> = OnceLock::new();

    pub(super) fn capture(
        window: isize,
        require_foreground: bool,
        timeout: Duration,
    ) -> Option<WindowImage> {
        let worker = WORKER
            .get_or_init(|| {
                Worker::start("tsuzuki-image", || {
                    unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }
                        .ok()
                        .map_err(|error| format!("COM could not start: {error}"))?;
                    Ok(Apartment)
                })
            })
            .as_ref()
            .ok()?;
        worker
            .run(timeout, move |_| capture_now(window, require_foreground))
            .ok()
            .flatten()
    }

    fn capture_now(window: isize, require_foreground: bool) -> Option<WindowImage> {
        let handle = HWND(window as *mut c_void);
        let in_front = || !require_foreground || unsafe { GetForegroundWindow() } == handle;
        if window == 0 || !in_front() || unsafe { IsIconic(handle) }.as_bool() {
            return None;
        }
        let class = crate::field::window_class(handle);
        if class.is_empty() {
            return None;
        }
        let page_bounds = if needs_page_crop(&class) {
            Some(focused_page_bounds(handle)?)
        } else {
            None
        };
        let (bounds, rgb) = render(handle)?;
        // The window may have changed while it was rendered; then the picture is stale.
        if !in_front() {
            return None;
        }
        let (width, height) = (
            (bounds.right - bounds.left) as u32,
            (bounds.bottom - bounds.top) as u32,
        );
        let (width, height, rgb) = if let Some(page) = page_bounds {
            let mut current = RECT::default();
            unsafe { GetWindowRect(handle, &mut current) }.ok()?;
            if current != bounds || focused_page_bounds(handle)? != page {
                return None;
            }
            crop_page(bounds, page, width, height, rgb)?
        } else {
            (width, height, rgb)
        };
        let (jpeg, _, _) = encode_jpeg(width, height, rgb)?;
        let recognized = recognize(&jpeg).ok();
        if !in_front() {
            return None;
        }
        let (ocr, text_angle) = match recognized {
            Some((lines, angle)) => (Some(lines), angle),
            None => (None, None),
        };
        Some(WindowImage {
            jpeg,
            ocr,
            text_angle,
        })
    }

    /// Finds the outermost document containing focus, stopping at the captured window.
    /// Browser chrome (including a focused address bar) is outside the document tree.
    fn focused_page_bounds(window: HWND) -> Option<RECT> {
        unsafe {
            let automation: IUIAutomation =
                CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER).ok()?;
            let root = automation.ElementFromHandle(window).ok()?;
            let walker = automation.RawViewWalker().ok()?;
            let mut element = automation.GetFocusedElement().ok()?;
            let mut page = None;
            for _ in 0..128 {
                if automation.CompareElements(&root, &element).ok()?.as_bool() {
                    return page;
                }
                if element.CurrentControlType().ok()? == UIA_DocumentControlTypeId {
                    if element.CurrentIsOffscreen().ok()?.as_bool() {
                        return None;
                    }
                    page = Some(element.CurrentBoundingRectangle().ok()?);
                }
                element = walker.GetParentElement(&element).ok()?;
            }
            None
        }
    }

    pub(super) fn crop_page(
        bounds: RECT,
        page: RECT,
        width: u32,
        height: u32,
        rgb: Vec<u8>,
    ) -> Option<(u32, u32, Vec<u8>)> {
        // Reject inconsistent coordinates and layouts where the document starts at the top
        // of the image and browser controls could overlay it (for example, fullscreen).
        if page.left < bounds.left
            || page.top <= bounds.top
            || page.right > bounds.right
            || page.bottom > bounds.bottom
            || page.right <= page.left
            || page.bottom <= page.top
        {
            return None;
        }
        let bitmap = image::RgbImage::from_raw(width, height, rgb)?;
        let cropped = image::imageops::crop_imm(
            &bitmap,
            (page.left - bounds.left) as u32,
            (page.top - bounds.top) as u32,
            (page.right - page.left) as u32,
            (page.bottom - page.top) as u32,
        )
        .to_image();
        Some((cropped.width(), cropped.height(), cropped.into_raw()))
    }

    /// Renders the window into a 32-bit device-independent bitmap and returns its RGB pixels.
    fn render(window: HWND) -> Option<(RECT, Vec<u8>)> {
        unsafe {
            let mut bounds = RECT::default();
            GetWindowRect(window, &mut bounds).ok()?;
            let width = i64::from(bounds.right) - i64::from(bounds.left);
            let height = i64::from(bounds.bottom) - i64::from(bounds.top);
            if !is_capturable(width, height) {
                return None;
            }
            let (width, height) = (width as i32, height as i32);
            let screen = GetDC(None);
            let memory = CreateCompatibleDC(Some(screen));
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
            let bitmap = CreateDIBSection(Some(memory), &info, DIB_RGB_COLORS, &mut bits, None, 0);
            let result = match bitmap {
                Ok(bitmap) if !bits.is_null() => {
                    let previous = SelectObject(memory, HGDIOBJ(bitmap.0));
                    let drawn =
                        PrintWindow(window, memory, PRINT_WINDOW_FLAGS(RENDER_FULL_CONTENT))
                            .as_bool();
                    let _ = GdiFlush();
                    let rgb = drawn.then(|| {
                        let length = width as usize * height as usize * 4;
                        bgrx_to_rgb(std::slice::from_raw_parts(bits as *const u8, length))
                    });
                    SelectObject(memory, previous);
                    let _ = DeleteObject(HGDIOBJ(bitmap.0));
                    rgb
                }
                _ => None,
            };
            let _ = DeleteDC(memory);
            ReleaseDC(None, screen);
            result.map(|rgb| (bounds, rgb))
        }
    }

    /// Reads the JPEG with Windows OCR in the user's profile languages. Returns the lines (with
    /// their words) and the text angle in degrees when OCR reports one.
    pub(super) fn recognize(jpeg: &[u8]) -> windows::core::Result<(Vec<OcrLine>, Option<f32>)> {
        let stream = InMemoryRandomAccessStream::new()?;
        let writer = DataWriter::CreateDataWriter(&stream.GetOutputStreamAt(0)?)?;
        writer.WriteBytes(jpeg)?;
        writer.StoreAsync()?.join()?;
        writer.DetachStream()?;
        stream.Seek(0)?;
        let stream: IRandomAccessStream = stream.cast()?;
        let decoder = BitmapDecoder::CreateAsync(&stream)?.join()?;
        let bitmap = decoder.GetSoftwareBitmapAsync()?.join()?;
        let engine = OcrEngine::TryCreateFromUserProfileLanguages()?;
        let result = engine.RecognizeAsync(&bitmap)?.join()?;
        let mut lines = Vec::new();
        for line in &result.Lines()? {
            let mut words = Vec::new();
            for word in &line.Words()? {
                let bounds = word.BoundingRect()?;
                // A word without a usable rectangle is kept with an empty one, which the core
                // treats as "cannot black out" when the line turns out to be sensitive.
                let bounds = enclosing_rect(bounds.X, bounds.Y, bounds.Width, bounds.Height)
                    .unwrap_or_default();
                words.push(OcrWord {
                    text: word.Text()?.to_string_lossy(),
                    bounds,
                });
            }
            lines.push(OcrLine {
                text: line.Text()?.to_string_lossy(),
                words,
            });
        }
        let angle = result
            .TextAngle()
            .and_then(|angle| angle.Value())
            .ok()
            .map(|angle| angle as f32);
        Ok((lines, angle))
    }
}

#[cfg(all(test, windows))]
mod windows_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn browser_window_classes_require_a_page_crop() {
        assert!(needs_page_crop("Chrome_WidgetWin_1"));
        assert!(needs_page_crop("MozillaWindowClass"));
        assert!(!needs_page_crop("Notepad"));
    }

    #[test]
    fn scales_only_down_and_keeps_the_proportions() {
        assert_eq!(scaled_size(800, 600), (800, 600));
        assert_eq!(scaled_size(1280, 720), (1280, 720));
        assert_eq!(scaled_size(2560, 1440), (1280, 720));
        assert_eq!(scaled_size(1440, 2560), (720, 1280));
        assert_eq!(scaled_size(3840, 100), (1280, 33));
        assert_eq!(scaled_size(100_000, 10), (1280, 1));
        assert_eq!(scaled_size(0, 10), (0, 10));
    }

    #[test]
    fn limits_the_size_of_captured_windows() {
        assert!(is_capturable(1920, 1080));
        assert!(is_capturable(5000, 4000));
        assert!(!is_capturable(5001, 4000));
        assert!(!is_capturable(0, 100));
        assert!(!is_capturable(-5, 100));
    }

    #[test]
    fn rounds_ocr_rectangles_outward() {
        assert_eq!(
            enclosing_rect(10.2, 20.7, 30.0, 12.1),
            Some(Rect {
                x: 10,
                y: 20,
                width: 31,
                height: 13
            })
        );
        assert_eq!(
            enclosing_rect(0.0, 0.0, 5.0, 5.0),
            Some(Rect {
                x: 0,
                y: 0,
                width: 5,
                height: 5
            })
        );
        // A rectangle left of the image stays negative, so the core refuses to use it.
        assert_eq!(
            enclosing_rect(-0.5, 1.0, 3.0, 3.0).map(|r| (r.x, r.width)),
            Some((-1, 4))
        );
        assert_eq!(enclosing_rect(f32::NAN, 0.0, 1.0, 1.0), None);
        assert_eq!(enclosing_rect(0.0, 0.0, f32::INFINITY, 1.0), None);
    }

    #[test]
    fn converts_bitmap_pixels_and_encodes_scaled_jpeg() {
        assert_eq!(
            bgrx_to_rgb(&[1, 2, 3, 255, 10, 20, 30, 0]),
            vec![3, 2, 1, 30, 20, 10]
        );
        let rgb = vec![200u8; 2000 * 1000 * 3];
        let (jpeg, width, height) = encode_jpeg(2000, 1000, rgb).expect("a JPEG");
        assert_eq!((width, height), (1280, 640));
        let decoded = image::load_from_memory_with_format(&jpeg, image::ImageFormat::Jpeg).unwrap();
        assert_eq!((decoded.width(), decoded.height()), (1280, 640));
        assert!(encode_jpeg(10, 10, vec![0; 5]).is_none());
    }
}
