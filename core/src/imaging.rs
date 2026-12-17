//! Blacks out sensitive text in a window image before it is sent.
//!
//! The shell reads the image with local OCR and passes the lines, words, and rectangles. The core
//! decides what to cover, using the same filter as for typed text. It fails closed: an image that
//! cannot be covered safely is not sent.

use crate::host::{OcrLine, Rect, WindowImage};
use crate::privacy::{is_sensitive, redact_text};
use image::{ExtendedColorType, ImageFormat, Rgb, RgbImage};

/// Space added around each covered word, in pixels, so that glyph edges are not left visible.
const MARGIN: i32 = 4;
/// JPEG quality for the re-encoded image.
const QUALITY: u8 = 85;
/// OCR text tilted more than this many degrees has no reliable word rectangles.
const MAX_ANGLE: f32 = 0.01;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ImageProtection {
    /// The OCR text is not sensitive, so the image is sent as it is.
    Safe,
    /// Sensitive text was covered; send these JPEG bytes instead.
    Redacted(Vec<u8>),
    /// OCR was unavailable, so the image cannot be checked and is not sent.
    Omitted,
    /// The image has sensitive text that cannot be covered safely, so it is not sent.
    SensitiveOmitted,
}

pub(crate) fn protect_window_image(image: &WindowImage) -> ImageProtection {
    let Some(lines) = image.ocr.as_deref() else {
        return ImageProtection::Omitted;
    };
    let text = join_lines(lines.iter());
    if !is_sensitive(&text) {
        return ImageProtection::Safe;
    }
    if image
        .text_angle
        .is_some_and(|angle| angle.abs() > MAX_ANGLE)
    {
        return ImageProtection::SensitiveOmitted;
    }

    // Cover the lines that match. When the match comes from a marker, from text that spans
    // lines, or from the lines taken together, the exact lines are unknown, so cover them all.
    let sensitive = lines
        .iter()
        .filter(|line| is_sensitive(&line.text))
        .collect::<Vec<_>>();
    let other = join_lines(lines.iter().filter(|line| !is_sensitive(&line.text)));
    let unredactable = redact_text(&text).is_none();
    let covered = if unredactable || sensitive.is_empty() || is_sensitive(&other) {
        lines.iter().collect()
    } else {
        sensitive
    };
    if covered.is_empty() {
        return ImageProtection::SensitiveOmitted;
    }
    match black_out(&image.jpeg, &covered) {
        Some(jpeg) => ImageProtection::Redacted(jpeg),
        None => ImageProtection::SensitiveOmitted,
    }
}

fn join_lines<'a>(lines: impl Iterator<Item = &'a OcrLine>) -> String {
    lines
        .map(|line| line.text.as_str())
        .collect::<Vec<_>>()
        .join("\n")
}

/// Covers every word of `lines` and returns the re-encoded JPEG, or None when any word has no
/// usable rectangle or the image cannot be read or written.
fn black_out(jpeg: &[u8], lines: &[&OcrLine]) -> Option<Vec<u8>> {
    let mut bitmap = image::load_from_memory_with_format(jpeg, ImageFormat::Jpeg)
        .ok()?
        .to_rgb8();
    let (width, height) = (i64::from(bitmap.width()), i64::from(bitmap.height()));
    for line in lines {
        if line.words.is_empty() {
            return None;
        }
        for word in &line.words {
            let Rect {
                x,
                y,
                width: w,
                height: h,
            } = word.bounds;
            let (x, y, w, h) = (i64::from(x), i64::from(y), i64::from(w), i64::from(h));
            if w <= 0 || h <= 0 || x < 0 || y < 0 || x + w > width || y + h > height {
                return None;
            }
            let margin = i64::from(MARGIN);
            fill(
                &mut bitmap,
                (x - margin).max(0),
                (y - margin).max(0),
                (x + w + margin).min(width),
                (y + h + margin).min(height),
            );
        }
    }
    let mut output = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut output, QUALITY)
        .encode(
            bitmap.as_raw(),
            bitmap.width(),
            bitmap.height(),
            ExtendedColorType::Rgb8,
        )
        .ok()?;
    Some(output)
}

fn fill(bitmap: &mut RgbImage, left: i64, top: i64, right: i64, bottom: i64) {
    for y in top..bottom {
        for x in left..right {
            bitmap.put_pixel(x as u32, y as u32, Rgb([0, 0, 0]));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::OcrWord;

    const WIDTH: u32 = 400;
    const HEIGHT: u32 = 200;
    const WHITE: [u8; 3] = [255, 255, 255];

    fn jpeg() -> Vec<u8> {
        let bitmap = RgbImage::from_pixel(WIDTH, HEIGHT, Rgb(WHITE));
        let mut output = Vec::new();
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut output, 90)
            .encode(bitmap.as_raw(), WIDTH, HEIGHT, ExtendedColorType::Rgb8)
            .unwrap();
        output
    }

    fn line(text: &str, x: i32, y: i32, words: usize) -> OcrLine {
        OcrLine {
            text: text.into(),
            words: (0..words as i32)
                .map(|index| OcrWord {
                    text: "w".into(),
                    bounds: Rect {
                        x: x + index * 60,
                        y,
                        width: 50,
                        height: 12,
                    },
                })
                .collect(),
        }
    }

    fn window(lines: Vec<OcrLine>) -> WindowImage {
        WindowImage {
            jpeg: jpeg(),
            ocr: Some(lines),
            text_angle: None,
        }
    }

    fn pixel(jpeg: &[u8], x: u32, y: u32) -> [u8; 3] {
        image::load_from_memory_with_format(jpeg, ImageFormat::Jpeg)
            .unwrap()
            .to_rgb8()
            .get_pixel(x, y)
            .0
    }

    fn is_black(color: [u8; 3]) -> bool {
        color.iter().all(|channel| *channel < 40)
    }

    fn is_white(color: [u8; 3]) -> bool {
        color.iter().all(|channel| *channel > 215)
    }

    #[test]
    fn clean_text_and_missing_ocr() {
        let clean = window(vec![line("Inbox", 10, 10, 1)]);
        assert_eq!(protect_window_image(&clean), ImageProtection::Safe);
        let no_ocr = WindowImage {
            jpeg: jpeg(),
            ocr: None,
            text_angle: None,
        };
        assert_eq!(protect_window_image(&no_ocr), ImageProtection::Omitted);
        let rotated_clean = WindowImage {
            text_angle: Some(12.0),
            ..clean
        };
        assert_eq!(protect_window_image(&rotated_clean), ImageProtection::Safe);
    }

    #[test]
    fn covers_only_the_sensitive_line_with_a_margin() {
        let image = window(vec![
            line("Inbox", 10, 10, 1),
            line("Call 090-1234-5678", 100, 100, 2),
            line("Sent", 10, 150, 1),
        ]);
        let ImageProtection::Redacted(jpeg) = protect_window_image(&image) else {
            panic!("expected a redacted image");
        };
        // Both words of the sensitive line and the margin around them are black.
        assert!(is_black(pixel(&jpeg, 125, 106)));
        assert!(is_black(pixel(&jpeg, 185, 106)));
        assert!(is_black(pixel(&jpeg, 99, 99)));
        assert!(is_black(pixel(&jpeg, 211, 113)));
        // Other lines and pixels outside the margin stay as they were.
        assert!(is_white(pixel(&jpeg, 35, 16)));
        assert!(is_white(pixel(&jpeg, 35, 156)));
        assert!(is_white(pixel(&jpeg, 90, 106)));
        assert!(is_white(pixel(&jpeg, 230, 106)));
    }

    #[test]
    fn a_marker_covers_every_line() {
        let image = window(vec![
            line("Deploy key", 10, 10, 1),
            line("password: hunter2", 100, 100, 2),
            line("Sent", 10, 150, 1),
        ]);
        let ImageProtection::Redacted(jpeg) = protect_window_image(&image) else {
            panic!("expected a redacted image");
        };
        assert!(is_black(pixel(&jpeg, 35, 16)));
        assert!(is_black(pixel(&jpeg, 125, 106)));
        assert!(is_black(pixel(&jpeg, 35, 156)));
        assert!(is_white(pixel(&jpeg, 300, 60)));
    }

    #[test]
    fn text_split_across_lines_covers_every_line() {
        // Neither line is sensitive alone, but together they are twelve recovery phrase words.
        let (first, second) = (
            "abandon ability able about above absent",
            "absorb abstract absurd abuse access accident",
        );
        let image = window(vec![
            line(first, 10, 10, 1),
            line(second, 10, 60, 1),
            line("Sent", 10, 150, 1),
        ]);
        assert!(!is_sensitive(first) && !is_sensitive(second));
        assert!(is_sensitive(&format!("{first}\n{second}\nSent")));
        let ImageProtection::Redacted(jpeg) = protect_window_image(&image) else {
            panic!("expected a redacted image");
        };
        assert!(is_black(pixel(&jpeg, 35, 16)));
        assert!(is_black(pixel(&jpeg, 35, 66)));
        assert!(is_black(pixel(&jpeg, 35, 156)));
    }

    #[test]
    fn unsafe_images_are_not_sent() {
        let sensitive = || line("user@example.com", 100, 100, 1);
        // Rotated text has no reliable rectangles.
        let rotated = WindowImage {
            text_angle: Some(0.5),
            ..window(vec![sensitive()])
        };
        assert_eq!(
            protect_window_image(&rotated),
            ImageProtection::SensitiveOmitted
        );
        let level = WindowImage {
            text_angle: Some(0.005),
            ..window(vec![sensitive()])
        };
        assert!(matches!(
            protect_window_image(&level),
            ImageProtection::Redacted(_)
        ));
        // A sensitive line without word positions.
        assert_eq!(
            protect_window_image(&window(vec![line("user@example.com", 100, 100, 0)])),
            ImageProtection::SensitiveOmitted
        );
        // Rectangles outside the image, or empty.
        for (x, y, width, height) in [
            (-1, 10, 50, 12),
            (10, -1, 50, 12),
            (360, 10, 50, 12),
            (10, 195, 50, 12),
            (10, 10, 0, 12),
            (10, 10, 50, 0),
        ] {
            let mut bad = sensitive();
            bad.words[0].bounds = Rect {
                x,
                y,
                width,
                height,
            };
            assert_eq!(
                protect_window_image(&window(vec![bad])),
                ImageProtection::SensitiveOmitted,
                "{x} {y} {width} {height}"
            );
        }
        // Bytes that are not a JPEG.
        let broken = WindowImage {
            jpeg: vec![1, 2, 3],
            ..window(vec![sensitive()])
        };
        assert_eq!(
            protect_window_image(&broken),
            ImageProtection::SensitiveOmitted
        );
    }

    #[test]
    fn margins_stop_at_the_image_edges() {
        let mut edge = line("user@example.com", 0, 0, 1);
        edge.words[0].bounds = Rect {
            x: 0,
            y: 0,
            width: WIDTH as i32,
            height: HEIGHT as i32,
        };
        let ImageProtection::Redacted(jpeg) = protect_window_image(&window(vec![edge])) else {
            panic!("expected a redacted image");
        };
        assert!(is_black(pixel(&jpeg, 0, 0)));
        assert!(is_black(pixel(&jpeg, WIDTH - 1, HEIGHT - 1)));
    }
}
