//! Draws the overlay's pictures offscreen: the candidate text, the pending dots, and the notification card. Nothing here needs a window, so tests read the pixels.

use crate::capture_info::FontInfo;
use crate::geometry::{fitted_font_pixels, font_pixels, CandidateLine};
use crate::layered::{Dib, Frame};
use crate::notification_logic::{
    draw_icon, finish, kind_style, layout, max_text_width, paint_background, palette, split_title,
    NOTIFICATION_POINTS,
};
use crate::overlay_logic::{colorref_to_pixel, draw_dots, pixel_to_colorref, KEY_MAGENTA};
use crate::presentation::Popup;
use windows::Win32::Foundation::{COLORREF, RECT};
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateFontIndirectW, DeleteDC, DeleteObject, DrawTextW, GetTextFaceW,
    GetTextMetricsW, SelectObject, SetBkMode, SetTextColor, DEFAULT_CHARSET, DEFAULT_QUALITY,
    DRAW_TEXT_FORMAT, DT_CALCRECT, DT_END_ELLIPSIS, DT_LEFT, DT_NOPREFIX, DT_SINGLELINE, DT_TOP,
    DT_WORDBREAK, FONT_QUALITY, FW_NORMAL, HDC, HFONT, HGDIOBJ, LOGFONTW, NONANTIALIASED_QUALITY,
    TEXTMETRICW, TRANSPARENT,
};
use windows::Win32::UI::HiDpi::SystemParametersInfoForDpi;
use windows::Win32::UI::WindowsAndMessaging::{NONCLIENTMETRICSW, SPI_GETNONCLIENTMETRICS};

/// The flags for measuring and drawing the candidate: one line, `&` is not a mnemonic.
const LINE: DRAW_TEXT_FORMAT = DRAW_TEXT_FORMAT(DT_SINGLELINE.0 | DT_NOPREFIX.0);

/// A GDI font with its line height (`tmHeight + tmExternalLeading`, like GDI+'s `GetHeight`).
pub struct Font {
    handle: HFONT,
    pub line_height: i32,
}

impl Font {
    /// The font as a GDI object, for selecting it into a DC.
    pub fn gdi_object(&self) -> HGDIOBJ {
        HGDIOBJ(self.handle.0)
    }
}

impl Drop for Font {
    fn drop(&mut self) {
        unsafe {
            let _ = DeleteObject(HGDIOBJ(self.handle.0));
        }
    }
}

/// How glyph edges are drawn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Smoothing {
    /// Single-bit glyphs: every pixel is either the text color or the background. The overlay
    /// needs this so that the transparency key never blends into glyph edges.
    Aliased,
    /// The system's choice (usually ClearType), for text on an opaque background.
    System,
}

/// A memory DC with a font selected, for measuring.
struct FontDc {
    dc: HDC,
    previous: HGDIOBJ,
}

impl FontDc {
    fn new(font: HFONT) -> Option<Self> {
        unsafe {
            let dc = CreateCompatibleDC(None);
            if dc.is_invalid() {
                return None;
            }
            let previous = SelectObject(dc, HGDIOBJ(font.0));
            Some(Self { dc, previous })
        }
    }
}

impl Drop for FontDc {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.dc, self.previous);
            let _ = DeleteDC(self.dc);
        }
    }
}

/// The face name of the system message font (the old shell's `SystemFonts.MessageBoxFont`).
pub fn message_font_face(dpi: u32) -> Option<[u16; 32]> {
    let mut metrics = NONCLIENTMETRICSW {
        cbSize: std::mem::size_of::<NONCLIENTMETRICSW>() as u32,
        ..Default::default()
    };
    unsafe {
        SystemParametersInfoForDpi(
            SPI_GETNONCLIENTMETRICS.0,
            metrics.cbSize,
            Some((&mut metrics as *mut NONCLIENTMETRICSW).cast()),
            0,
            dpi.max(1),
        )
        .ok()?;
    }
    Some(metrics.lfMessageFont.lfFaceName)
}

fn face_from_name(name: &str) -> Option<[u16; 32]> {
    let units: Vec<u16> = name.encode_utf16().collect();
    if units.is_empty() || units.len() > 31 || units.contains(&0) {
        return None;
    }
    let mut face = [0u16; 32];
    face[..units.len()].copy_from_slice(&units);
    Some(face)
}

fn face_to_string(face: &[u16]) -> String {
    let end = face
        .iter()
        .position(|&unit| unit == 0)
        .unwrap_or(face.len());
    String::from_utf16_lossy(&face[..end])
}

/// Creates a font of `pixels` em height. A missing or unknown face falls back to the system
/// message font, as the old shell did when `new Font(name)` failed; GDI would otherwise
/// silently substitute an unrelated face.
pub fn create_font(info: &FontInfo, pixels: f64, smoothing: Smoothing, dpi: u32) -> Option<Font> {
    let requested = info.name.as_deref().and_then(face_from_name);
    let fallback = message_font_face(dpi);
    if let Some(face) = requested {
        if let Some(font) = create_font_with_face(face, info, pixels, smoothing) {
            if fallback.is_none() || font_face_matches(&font, &face) {
                return Some(font);
            }
        }
    }
    let face = fallback.unwrap_or([0; 32]);
    create_font_with_face(face, info, pixels, smoothing)
}

fn create_font_with_face(
    face: [u16; 32],
    info: &FontInfo,
    pixels: f64,
    smoothing: Smoothing,
) -> Option<Font> {
    let height = if pixels.is_finite() {
        pixels.round().clamp(1.0, 2000.0) as i32
    } else {
        16
    };
    let quality: FONT_QUALITY = match smoothing {
        Smoothing::Aliased => NONANTIALIASED_QUALITY,
        Smoothing::System => DEFAULT_QUALITY,
    };
    let logical = LOGFONTW {
        // Negative: the em height, not the cell height, as GDI+ pixel fonts use.
        lfHeight: -height,
        lfWeight: info.weight.unwrap_or(FW_NORMAL.0 as i32),
        lfItalic: u8::from(info.italic),
        lfCharSet: DEFAULT_CHARSET,
        lfQuality: quality,
        lfFaceName: face,
        ..Default::default()
    };
    let handle = unsafe { CreateFontIndirectW(&logical) };
    if handle.is_invalid() {
        return None;
    }
    let mut font = Font {
        handle,
        line_height: height,
    };
    let dc = FontDc::new(handle)?;
    let mut metrics = TEXTMETRICW::default();
    if unsafe { GetTextMetricsW(dc.dc, &mut metrics) }.as_bool() {
        font.line_height = metrics.tmHeight + metrics.tmExternalLeading;
    }
    drop(dc);
    Some(font)
}

/// The size at which a face's line height is measured to fit it to an editor's line.
const FIT_PROBE_PIXELS: i32 = 1000;

/// The candidate's font and pixel size. Prefer measured text height where point sizes omit
/// zoom, then the reported point size, then the height of the caret.
pub fn candidate_font(
    info: &FontInfo,
    line_height: i32,
    smoothing: Smoothing,
    dpi: u32,
) -> Option<(Font, f64)> {
    let pixels = match (info.screen_text_height, font_pixels(info.points, dpi)) {
        (None, Some(pixels)) => pixels,
        (height, _) => {
            let probe = create_font(info, f64::from(FIT_PROBE_PIXELS), smoothing, dpi)?;
            fitted_font_pixels(
                height.unwrap_or(line_height),
                FIT_PROBE_PIXELS,
                probe.line_height,
            )
        }
    };
    create_font(info, pixels, smoothing, dpi).map(|font| (font, pixels))
}

/// The face GDI actually chose for the font.
pub(crate) fn face_name(font: &Font) -> Option<String> {
    let dc = FontDc::new(font.handle)?;
    let mut actual = [0u16; 32];
    let length = unsafe { GetTextFaceW(dc.dc, Some(&mut actual)) };
    (length > 0).then(|| face_to_string(&actual))
}

fn font_face_matches(font: &Font, face: &[u16; 32]) -> bool {
    face_name(font)
        .is_some_and(|actual| actual.to_lowercase() == face_to_string(face).to_lowercase())
}

fn measure(font: &Font, text: &str, flags: DRAW_TEXT_FORMAT) -> (i32, i32) {
    let Some(dc) = FontDc::new(font.handle) else {
        return (0, font.line_height);
    };
    let mut units: Vec<u16> = text.encode_utf16().collect();
    if units.is_empty() {
        return (0, font.line_height);
    }
    let mut bounds = RECT::default();
    unsafe { DrawTextW(dc.dc, &mut units, &mut bounds, flags | DT_CALCRECT) };
    (
        (bounds.right - bounds.left).max(0),
        (bounds.bottom - bounds.top).max(0),
    )
}

/// The size of the candidate on one line.
pub fn measure_line(font: &Font, text: &str) -> (i32, i32) {
    measure(font, text, LINE)
}

fn draw_text(dib: &Dib, font: &Font, text: &str, color: u32, mut bounds: RECT, flags: u32) {
    let mut units: Vec<u16> = text.encode_utf16().collect();
    if units.is_empty() {
        return;
    }
    unsafe {
        let previous = SelectObject(dib.dc(), HGDIOBJ(font.handle.0));
        SetBkMode(dib.dc(), TRANSPARENT);
        SetTextColor(dib.dc(), COLORREF(color));
        DrawTextW(dib.dc(), &mut units, &mut bounds, DRAW_TEXT_FORMAT(flags));
        SelectObject(dib.dc(), previous);
    }
}

/// Draws the candidate in `color` on the `key` background (both `COLORREF`s), on one line from
/// `top` down, with an ellipsis when it does not fit. Use an aliased font so that every pixel is
/// either `color` or `key`.
pub fn render_candidate(
    text: &str,
    font: &Font,
    color: u32,
    key: u32,
    width: i32,
    height: i32,
    top: i32,
) -> Option<Frame> {
    let mut dib = Dib::new(width, height)?;
    dib.pixels_mut().fill(colorref_to_pixel(key));
    let bounds = RECT {
        left: 0,
        top,
        right: width,
        bottom: height,
    };
    let flags = LINE.0 | DT_LEFT.0 | DT_TOP.0 | DT_END_ELLIPSIS.0;
    draw_text(&dib, font, text, color, bounds, flags);
    Some(Frame {
        width,
        height,
        pixels: dib.pixels().to_vec(),
    })
}

/// Draw the candidate line by line; the first row starts at the caret and the following
/// rows share the editor's text margin. The last row may clip a longer candidate.
pub fn render_wrapped_candidate(
    lines: &[CandidateLine<'_>],
    font: &Font,
    color: u32,
    key: u32,
    // Bitmap dimensions, first-row indent, top inset, and line advance in physical pixels.
    (width, height): (i32, i32),
    (first_indent, top, advance): (i32, i32, i32),
) -> Option<Frame> {
    let mut dib = Dib::new(width, height)?;
    dib.pixels_mut().fill(colorref_to_pixel(key));
    let flags = LINE.0 | DT_LEFT.0 | DT_TOP.0 | DT_END_ELLIPSIS.0;
    for line in lines {
        let y = top + line.row * advance;
        draw_text(
            &dib,
            font,
            line.text,
            color,
            RECT {
                left: if line.row == 0 { first_indent } else { 0 },
                top: y,
                right: width,
                bottom: (y + font.line_height).min(height),
            },
            flags,
        );
    }
    Some(Frame {
        width,
        height,
        pixels: dib.pixels().to_vec(),
    })
}

/// One frame of the pending dots on a magenta key, `elapsed` seconds into the animation.
pub fn render_dots(width: i32, height: i32, elapsed: f64) -> Option<Frame> {
    let mut frame = Frame::filled(width, height, 0)?;
    frame.pixels = draw_dots(
        width as usize,
        height as usize,
        elapsed,
        colorref_to_pixel(KEY_MAGENTA),
    );
    Some(frame)
}

/// The notification fonts at `dpi`: the system message font at 10 points, bold for the title.
pub fn notification_fonts(dpi: u32) -> Option<(Font, Font)> {
    let pixels = NOTIFICATION_POINTS * f64::from(dpi.max(1)) / 72.0;
    let bold = FontInfo {
        weight: Some(700),
        ..FontInfo::default()
    };
    Some((
        create_font(&bold, pixels, Smoothing::System, dpi)?,
        create_font(&FontInfo::default(), pixels, Smoothing::System, dpi)?,
    ))
}

/// The flags for notification text: wrapped at word breaks, `&` is not a mnemonic.
const CARD_TEXT: DRAW_TEXT_FORMAT = DRAW_TEXT_FORMAT(DT_NOPREFIX.0 | DT_LEFT.0 | DT_WORDBREAK.0);

/// The size of `text` wrapped to `width`.
fn measure_wrapped(font: &Font, text: &str, width: i32) -> (i32, i32) {
    let Some(dc) = FontDc::new(font.handle) else {
        return (0, 0);
    };
    let mut units: Vec<u16> = text.encode_utf16().collect();
    if units.is_empty() {
        return (0, 0);
    }
    let mut bounds = RECT {
        right: width,
        ..Default::default()
    };
    unsafe { DrawTextW(dc.dc, &mut units, &mut bounds, CARD_TEXT | DT_CALCRECT) };
    (
        (bounds.right - bounds.left).max(0),
        (bounds.bottom - bounds.top).max(0),
    )
}

/// The notification card of `kind` for `text` (its first line is the title) at `dpi`, in the
/// light or dark theme: opaque, with rounded corners and a shadow, premultiplied.
pub fn render_notification(kind: Popup, text: &str, dpi: u32, light: bool) -> Option<Frame> {
    let (bold, regular) = notification_fonts(dpi)?;
    let (title, body) = split_title(text);
    let limit = max_text_width(dpi);
    let title_size = measure_wrapped(&bold, title, limit);
    let body_size = measure_wrapped(&regular, body, limit);
    let layout = layout(dpi, title_size, body_size);
    let colors = palette(light);
    let (accent, icon) = kind_style(kind);
    let mut dib = Dib::new(layout.width, layout.height)?;
    paint_background(dib.pixels_mut(), &layout, colors, accent);
    draw_icon(dib.pixels_mut(), layout.width, layout.icon, icon, accent);
    let text_color = pixel_to_colorref(colors.text);
    for (font, text, area) in [(&bold, title, layout.title), (&regular, body, layout.body)] {
        let bounds = RECT {
            left: area.left,
            top: area.top,
            right: area.left + limit,
            bottom: area.top + area.height,
        };
        draw_text(&dib, font, text, text_color, bounds, CARD_TEXT.0);
    }
    let mut pixels = dib.pixels().to_vec();
    finish(&mut pixels, &layout, colors);
    Some(Frame {
        width: layout.width,
        height: layout.height,
        pixels,
    })
}
