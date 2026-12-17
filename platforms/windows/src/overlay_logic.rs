//! The overlay's pixel and timing rules, without any Windows types so that they are tested on
//! every platform.
//!
//! Pixels are 32-bit values laid out like a 32-bit top-down DIB read as little-endian `u32`:
//! `0xAARRGGBB`. Win32 colors (`COLORREF`) are `0x00BBGGRR`; [`colorref_to_pixel`] converts.

/// The overlay's overall opacity (the old `TsuzukiPopup.Opacity`).
pub const OVERLAY_OPACITY: f64 = 0.48;

/// The pending dots' colors (#548BDF, #51B6DB, #49C5A6) as pixels.
pub use tsuzuki_core::status::DOT_COLORS;
/// The dots' centers and radius in the 180 x 110 view box.
const DOT_CENTERS: [f64; 3] = [48.0, 90.0, 132.0];
const DOT_BASELINE: f64 = 55.0;
const DOT_RADIUS: f64 = 10.0;
/// A small, slow hop keeps the indicator from drawing attention away from the text.
const DOT_HOP: f64 = 5.0;
const DOT_PERIOD: f64 = 1.8;
const DOT_RISE: f64 = 0.6;
const DOT_STAGGER: f64 = 0.2;
/// How often the pending dots are redrawn while visible, in milliseconds.
pub const DOTS_FRAME_MS: u32 = 50;

/// How often the notification checks whether it may disappear, in milliseconds.
pub const NOTIFICATION_CHECK_MS: u32 = 500;
/// How long the user must have been idle before the notification disappears.
pub const NOTIFICATION_IDLE_MS: u32 = 2000;

/// The transparency keys. Magenta, unless the text itself is magenta.
pub const KEY_MAGENTA: u32 = rgb(255, 0, 255);
pub const KEY_LIME: u32 = rgb(0, 255, 0);

/// A `COLORREF` from its components.
pub const fn rgb(red: u8, green: u8, blue: u8) -> u32 {
    red as u32 | (green as u32) << 8 | (blue as u32) << 16
}

/// A `COLORREF` (0x00BBGGRR) as a pixel (0x00RRGGBB).
pub const fn colorref_to_pixel(color: u32) -> u32 {
    (color & 0xFF) << 16 | (color & 0xFF00) | (color >> 16) & 0xFF
}

/// A pixel (any alpha) as a `COLORREF`.
pub const fn pixel_to_colorref(pixel: u32) -> u32 {
    (pixel >> 16) & 0xFF | (pixel & 0xFF00) | (pixel & 0xFF) << 16
}

/// The background key for text of this color (both as `COLORREF`s). The key never equals the
/// text color, so no glyph pixel can be mistaken for background.
pub fn color_key_for(text: u32) -> u32 {
    if text & 0x00FF_FFFF == KEY_MAGENTA {
        KEY_LIME
    } else {
        KEY_MAGENTA
    }
}

/// An opacity as the 0-255 alpha that Windows Forms used (truncated).
pub fn opacity_alpha(opacity: f64) -> u8 {
    (opacity.clamp(0.0, 1.0) * 255.0) as u8
}

/// How far dot `index` is lifted at `elapsed` seconds, from 0 (at rest) to 1 (the top of the
/// hop). Each dot rises for 0.6 s, falls for 0.6 s, and rests, every 1.8 s, 0.2 s after the
/// previous one.
pub fn dot_lift(elapsed: f64, index: usize) -> f64 {
    if !elapsed.is_finite() {
        return 0.0;
    }
    let phase = (elapsed - index as f64 * DOT_STAGGER).rem_euclid(DOT_PERIOD);
    if phase < DOT_RISE {
        phase / DOT_RISE
    } else if phase < DOT_RISE * 2.0 {
        (DOT_RISE * 2.0 - phase) / DOT_RISE
    } else {
        0.0
    }
}

/// Draws the pending dots into a `width` x `height` frame filled with `key` (a pixel). The view
/// box is scaled by the frame height, as the old `DrawTypingDots` did with the client height.
/// The dots are aliased: a pixel belongs to a dot when its center is inside the circle, so the
/// frame holds only the key and the three dot colors.
pub fn draw_dots(width: usize, height: usize, elapsed: f64, key: u32) -> Vec<u32> {
    let mut pixels = vec![key; width * height];
    let scale = height as f64 / 110.0;
    let radius = DOT_RADIUS * scale;
    let baseline = DOT_BASELINE * scale;
    let hop = DOT_HOP * scale;
    for (index, (&center, &color)) in DOT_CENTERS.iter().zip(&DOT_COLORS).enumerate() {
        let x = center * scale;
        let y = baseline - hop * dot_lift(elapsed, index);
        fill_circle(&mut pixels, width, height, x, y, radius, color);
    }
    pixels
}

/// The tray icon: the three pending dots, as large as the square allows, hopping as in the
/// overlay `elapsed` seconds into the animation (at rest when 0), in premultiplied `0xAARRGGBB`
/// pixels. Edges are smoothed by 4 x 4 supersampling because the icon is tiny.
pub fn tray_icon_pixels(size: usize, elapsed: f64) -> Vec<u32> {
    tray_icon_pixels_colored(size, elapsed, DOT_COLORS)
}

/// [`tray_icon_pixels`] with the dots in other colors (`0xRRGGBB`).
pub fn tray_icon_pixels_colored(size: usize, elapsed: f64, colors: [u32; 3]) -> Vec<u32> {
    const SAMPLES: usize = 4;
    let mut pixels = vec![0u32; size * size];
    let scale = size as f64;
    let radius = scale * 0.15;
    for (row, line) in pixels.chunks_mut(size.max(1)).enumerate() {
        for (column, pixel) in line.iter_mut().enumerate() {
            let mut covered = [0u32; 3];
            for sy in 0..SAMPLES {
                for sx in 0..SAMPLES {
                    let x = column as f64 + (sx as f64 + 0.5) / SAMPLES as f64;
                    let y = row as f64 + (sy as f64 + 0.5) / SAMPLES as f64;
                    for (index, count) in covered.iter_mut().enumerate() {
                        let dx = x - scale * (0.2 + 0.3 * index as f64);
                        let dy = y - scale * (0.5 - 0.12 * dot_lift(elapsed, index));
                        if dx * dx + dy * dy <= radius * radius {
                            *count += 1;
                        }
                    }
                }
            }
            let total: u32 = covered.iter().sum();
            if total == 0 {
                continue;
            }
            // The dots never overlap, so at most one color contributes to a pixel.
            let index = covered.iter().position(|&count| count > 0).unwrap_or(0);
            let color = colors[index];
            let alpha = total * 255 / (SAMPLES * SAMPLES) as u32;
            let channel = |shift: u32| ((color >> shift) & 0xFF) * alpha / 255;
            *pixel = alpha << 24 | channel(16) << 16 | channel(8) << 8 | channel(0);
        }
    }
    pixels
}

/// The mask badge's color on a light taskbar and on a dark one: the opposite of the taskbar,
/// so that the check stands out without a color of its own.
pub const BADGE_ON_LIGHT: u32 = 0x1A1A1A;
pub const BADGE_ON_DARK: u32 = 0xFFFFFF;
/// How long the mask badge stays after the latest masking, in milliseconds.
pub const MASK_BADGE_MS: u32 = 5000;

/// The badge color for a light or a dark taskbar.
pub fn badge_color(light_taskbar: bool) -> u32 {
    if light_taskbar {
        BADGE_ON_LIGHT
    } else {
        BADGE_ON_DARK
    }
}

/// The check drawn pixel by pixel for the 16 px icon, where a smoothed line would blur. It sits
/// under the third dot, at columns 10 to 14 and rows 11 to 15.
const CHECK_16: [&str; 5] = ["....#", "...##", "#.##.", "###..", ".#..."];
const CHECK_16_LEFT: usize = 10;
const CHECK_16_TOP: usize = 11;

/// The box of the check in a larger icon: under the third dot, at the bottom edge. Returns
/// (left, top, width, height).
pub fn check_box(size: usize) -> (usize, usize, usize, usize) {
    if size == 16 {
        return (CHECK_16_LEFT, CHECK_16_TOP, 5, 5);
    }
    let height = ((size as f64 * 5.0 / 16.0).round() as usize).clamp(4, size);
    let width = (height | 1).min(size);
    let center = size as f64 * 0.8;
    let left = ((center - width as f64 / 2.0).round().max(0.0) as usize).min(size - width);
    (left, size - height, width, height)
}

/// The distance from a point to a line segment.
fn segment_distance(point: (f64, f64), from: (f64, f64), to: (f64, f64)) -> f64 {
    let (dx, dy) = (to.0 - from.0, to.1 - from.1);
    let along = ((point.0 - from.0) * dx + (point.1 - from.1) * dy) / (dx * dx + dy * dy);
    let t = along.clamp(0.0, 1.0);
    ((point.0 - from.0 - t * dx).powi(2) + (point.1 - from.1 - t * dy).powi(2)).sqrt()
}

/// How much of pixel (`row`, `column`) the check covers, out of `SAMPLES` squared.
fn check_coverage(size: usize, row: usize, column: usize) -> u32 {
    const SAMPLES: usize = 4;
    let (left, top, width, height) = check_box(size);
    if size == 16 {
        let (y, x) = (row.wrapping_sub(top), column.wrapping_sub(left));
        let inside = CHECK_16
            .get(y)
            .and_then(|line| line.as_bytes().get(x))
            .is_some_and(|&cell| cell == b'#');
        return if inside {
            (SAMPLES * SAMPLES) as u32
        } else {
            0
        };
    }
    let (left, top, width, height) = (left as f64, top as f64, width as f64, height as f64);
    let point = |u: f64, v: f64| (left + u * width, top + v * height);
    let (start, corner, end) = (point(0.05, 0.55), point(0.38, 0.88), point(0.95, 0.12));
    let half = size as f64 / 16.0 * 1.8 / 2.0;
    let mut covered = 0;
    for sy in 0..SAMPLES {
        for sx in 0..SAMPLES {
            let x = column as f64 + (sx as f64 + 0.5) / SAMPLES as f64;
            let y = row as f64 + (sy as f64 + 0.5) / SAMPLES as f64;
            let distance =
                segment_distance((x, y), start, corner).min(segment_distance((x, y), corner, end));
            if distance <= half {
                covered += 1;
            }
        }
    }
    covered
}

/// Puts a plain check in `color` (`0xRRGGBB`, see [`badge_color`]) in the empty space under the
/// third dot, over premultiplied `0xAARRGGBB` pixels such as [`tray_icon_pixels_colored`] gives.
/// The dots at rest keep their shape. At 16 px the check is drawn pixel by pixel.
pub fn add_mask_badge(pixels: &mut [u32], size: usize, color: u32) {
    if size < 16 || pixels.len() != size * size {
        return;
    }
    let total = 16u32;
    let (left, top, width, height) = check_box(size);
    for row in top..(top + height).min(size) {
        for column in left..(left + width).min(size) {
            let inside = check_coverage(size, row, column);
            if inside == 0 {
                continue;
            }
            let old = pixels[row * size + column];
            let channel = |shift: u32| {
                let kept = ((old >> shift) & 0xFF) * (total - inside);
                ((kept + ((color >> shift) & 0xFF) * inside) / total).min(255)
            };
            let alpha = (((old >> 24) * (total - inside) + 0xFF * inside) / total).min(255);
            pixels[row * size + column] =
                alpha << 24 | channel(16) << 16 | channel(8) << 8 | channel(0);
        }
    }
}

fn fill_circle(
    pixels: &mut [u32],
    width: usize,
    height: usize,
    x: f64,
    y: f64,
    radius: f64,
    color: u32,
) {
    if radius <= 0.0 {
        return;
    }
    let first_row = ((y - radius).floor().max(0.0)) as usize;
    let last_row = ((y + radius).ceil().max(0.0) as usize).min(height);
    let first_column = ((x - radius).floor().max(0.0)) as usize;
    let last_column = ((x + radius).ceil().max(0.0) as usize).min(width);
    let squared = radius * radius;
    for row in first_row..last_row {
        let dy = row as f64 + 0.5 - y;
        for column in first_column..last_column {
            let dx = column as f64 + 0.5 - x;
            if dx * dx + dy * dy <= squared {
                pixels[row * width + column] = color;
            }
        }
    }
}

/// Turns a frame drawn on a key color into premultiplied pixels for a per-pixel alpha layered
/// window: key pixels become fully transparent, every other pixel gets `alpha`. Because the
/// content is drawn aliased, no pixel is a blend of the key and the content.
pub fn keyed_to_premultiplied(pixels: &mut [u32], key: u32, alpha: u8) {
    let key = key & 0x00FF_FFFF;
    for pixel in pixels.iter_mut() {
        let color = *pixel & 0x00FF_FFFF;
        *pixel = if color == key {
            0
        } else {
            premultiply(color, alpha)
        };
    }
}

/// Composites a premultiplied frame over a solid editor background.
pub fn composite_on_background(pixels: &mut [u32], background: u32) {
    for pixel in pixels {
        let remaining = 255 - (*pixel >> 24);
        let channel = |shift| {
            let shift: u32 = shift;
            (((*pixel >> shift) & 0xFF) + ((background >> shift) & 0xFF) * remaining / 255) << shift
        };
        *pixel = 0xFF00_0000 | channel(16) | channel(8) | channel(0);
    }
}

#[cfg(test)]
#[test]
fn opaque_editor_background_preserves_candidate_opacity() {
    let mut pixels = [0, 0x8000_0000];
    composite_on_background(&mut pixels, 0x00FF_FFFF);
    assert_eq!(pixels, [0xFFFF_FFFF, 0xFF7F_7F7F]);
}

/// Makes every pixel `alpha` (premultiplied), for windows without transparent parts.
#[cfg(test)]
pub fn opaque_to_premultiplied(pixels: &mut [u32], alpha: u8) {
    for pixel in pixels.iter_mut() {
        *pixel = premultiply(*pixel & 0x00FF_FFFF, alpha);
    }
}

fn premultiply(color: u32, alpha: u8) -> u32 {
    let alpha32 = u32::from(alpha);
    let channel = |shift: u32| {
        let value = (color >> shift) & 0xFF;
        ((value * alpha32 + 127) / 255) << shift
    };
    alpha32 << 24 | channel(16) | channel(8) | channel(0)
}

/// Whether the notification may disappear on its own: shown for at least
/// `NOTIFICATION_SECONDS` and the user has been idle for 2 seconds.
pub fn should_dismiss(visible_seconds: f64, user_idle: bool) -> bool {
    visible_seconds >= crate::notification_logic::NOTIFICATION_SECONDS && user_idle
}

/// Whether the last input (a `GetLastInputInfo` tick) is at least `idle_ms` before `now` (a
/// `GetTickCount` tick). Both wrap around every 49.7 days.
pub fn is_idle(now: u32, last_input: u32, idle_ms: u32) -> bool {
    now.wrapping_sub(last_input) >= idle_ms
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tray_icon_draws_three_hopping_dots() {
        for size in [16, 24, 32] {
            let rest = tray_icon_pixels(size, 0.0);
            assert_eq!(rest.len(), size * size);
            let middle = size / 2;
            // Each dot's center is opaque; the corners stay transparent.
            for fraction in [0.2, 0.5, 0.8] {
                let column = (size as f64 * fraction) as usize;
                assert_eq!(rest[middle * size + column] >> 24, 0xFF, "size {size}");
            }
            assert_eq!(rest[0], 0);
            // The first dot is at the top of its hop 0.6 s in, so the picture changes.
            assert_ne!(rest, tray_icon_pixels(size, 0.6));
        }
    }

    #[test]
    fn the_check_sits_under_the_third_dot() {
        assert_eq!(check_box(16), (10, 11, 5, 5));
        for size in [16, 20, 24, 32, 40] {
            let (left, top, width, height) = check_box(size);
            assert_eq!(top + height, size, "{size}");
            assert!(left + width <= size, "{size}");
            let center = size as f64 * 0.8;
            assert!(
                left as f64 <= center && center <= (left + width) as f64,
                "{size}"
            );
        }
    }

    #[test]
    fn the_check_takes_the_color_opposite_the_taskbar() {
        assert_eq!(badge_color(true), BADGE_ON_LIGHT);
        assert_eq!(badge_color(false), BADGE_ON_DARK);
        let size = 16;
        for light in [true, false] {
            let color = badge_color(light);
            let mut pixels = tray_icon_pixels(size, 0.0);
            add_mask_badge(&mut pixels, size, color);
            // The 16 px check is drawn pixel by pixel: solid, with no blurred edge.
            for (y, line) in CHECK_16.iter().enumerate() {
                for (x, cell) in line.bytes().enumerate() {
                    let pixel = pixels[(11 + y) * size + 10 + x];
                    if cell == b'#' {
                        assert_eq!(pixel, 0xFF00_0000 | color);
                    } else {
                        assert_ne!(pixel, 0xFF00_0000 | color);
                    }
                }
            }
        }
    }

    #[test]
    fn the_check_leaves_the_dots_alone() {
        for size in [16, 20, 24, 32, 40] {
            for colors in [DOT_COLORS, [0x8A8F98; 3], [0xD4B000; 3]] {
                let plain = tray_icon_pixels_colored(size, 0.0, colors);
                let mut badged = plain.clone();
                add_mask_badge(&mut badged, size, BADGE_ON_DARK);
                let (left, top, width, height) = check_box(size);
                let mut drawn = 0;
                for (index, (&before, &after)) in plain.iter().zip(&badged).enumerate() {
                    let (row, column) = (index / size, index % size);
                    let in_box = (top..top + height).contains(&row)
                        && (left..left + width).contains(&column);
                    if !in_box {
                        assert_eq!(before, after, "{size}: {row},{column}");
                    } else if before != after {
                        drawn += 1;
                        // The dots at rest end above the check.
                        assert!(before >> 24 < 0xFF, "{size}: {row},{column}");
                    }
                    let alpha = after >> 24;
                    for shift in [0, 8, 16] {
                        assert!((after >> shift) & 0xFF <= alpha, "{size}: {after:08X}");
                    }
                }
                assert!(drawn >= 8, "{size}");
            }
        }
    }

    #[test]
    fn the_check_is_the_same_while_the_dots_hop() {
        for size in [16, 24, 32] {
            let mut rest = tray_icon_pixels(size, 0.0);
            let mut hop = tray_icon_pixels(size, 0.6);
            add_mask_badge(&mut rest, size, BADGE_ON_LIGHT);
            add_mask_badge(&mut hop, size, BADGE_ON_LIGHT);
            let (left, top, width, height) = check_box(size);
            for row in top..top + height {
                for column in left..left + width {
                    let (a, b) = (rest[row * size + column], hop[row * size + column]);
                    if a >> 24 == 0xFF || b >> 24 == 0xFF {
                        assert_eq!(a, b, "{size}: {row},{column}");
                    }
                }
            }
        }
    }

    #[test]
    fn tray_icon_keeps_its_shape_in_other_colors() {
        let size = 16;
        let blue = tray_icon_pixels(size, 0.0);
        let gray = tray_icon_pixels_colored(size, 0.0, [0x8A8F98; 3]);
        let alpha = |pixels: &[u32]| pixels.iter().map(|p| p >> 24).collect::<Vec<_>>();
        assert_eq!(alpha(&blue), alpha(&gray));
        assert_ne!(blue, gray);
        // The center of the first dot is fully opaque, so its color is exact.
        let center = size / 2 * size + (size as f64 * 0.2) as usize;
        assert_eq!(gray[center], 0xFF00_0000 | 0x8A8F98);
    }

    #[test]
    fn converts_between_colorref_and_pixels() {
        assert_eq!(rgb(0x12, 0x34, 0x56), 0x0056_3412);
        assert_eq!(colorref_to_pixel(0x0056_3412), 0x0012_3456);
        assert_eq!(pixel_to_colorref(0xFF12_3456), 0x0056_3412);
        assert_eq!(colorref_to_pixel(KEY_MAGENTA), 0x00FF_00FF);
        assert_eq!(colorref_to_pixel(KEY_LIME), 0x0000_FF00);
    }

    #[test]
    fn the_key_never_equals_the_text_color() {
        assert_eq!(color_key_for(rgb(0, 0, 128)), KEY_MAGENTA);
        assert_eq!(color_key_for(rgb(0, 0, 0)), KEY_MAGENTA);
        assert_eq!(color_key_for(KEY_MAGENTA), KEY_LIME);
        assert_eq!(color_key_for(KEY_LIME), KEY_MAGENTA);
        assert_eq!(opacity_alpha(OVERLAY_OPACITY), 122);
        assert_eq!(opacity_alpha(0.5), 127);
        assert_eq!(opacity_alpha(2.0), 255);
    }

    /// A `width` x `height` area of `color`, with the columns from `edge` on painted `margin`.
    #[test]
    fn the_dots_hop_in_turn_and_rest() {
        assert_eq!(dot_lift(0.0, 0), 0.0);
        assert!((dot_lift(0.3, 0) - 0.5).abs() < 1e-9);
        assert!((dot_lift(0.6, 0) - 1.0).abs() < 1e-9);
        assert!((dot_lift(0.9, 0) - 0.5).abs() < 1e-9);
        assert_eq!(dot_lift(1.2, 0), 0.0);
        assert_eq!(dot_lift(1.7, 0), 0.0);
        // The period repeats.
        assert!((dot_lift(1.8 + 0.3, 0) - 0.5).abs() < 1e-9);
        // The second dot follows 0.2 s later; before its first hop it is in the rest phase.
        assert_eq!(dot_lift(0.1, 1), 0.0);
        assert!((dot_lift(0.5, 1) - 0.5).abs() < 1e-9);
        assert!((dot_lift(0.7, 2) - 0.5).abs() < 1e-9);
        assert_eq!(dot_lift(f64::NAN, 0), 0.0);
        for step in 0..400 {
            let lift = dot_lift(step as f64 * 0.013, step % 3);
            assert!((0.0..=1.0).contains(&lift));
        }
    }

    #[test]
    fn the_dots_are_aliased_and_stay_near_the_baseline() {
        let key = 0x00FF_00FF;
        for elapsed in [0.0, 0.3, 0.6, 0.8, 1.0, 1.2, 1.5] {
            let pixels = draw_dots(90, 55, elapsed, key);
            for color in DOT_COLORS {
                assert!(pixels.contains(&color), "{color:x} at {elapsed}");
            }
            assert!(pixels
                .iter()
                .all(|pixel| *pixel == key || DOT_COLORS.contains(pixel)));
            // At scale 0.5 a dot at rest spans rows 22-32 and may rise only a few pixels.
            let top = pixels.iter().position(|pixel| *pixel != key).unwrap() / 90;
            assert!(top >= 19, "rose to row {top} at {elapsed}");
            assert!(top <= 23, "row {top} at {elapsed}");
        }
        // Tiny frames hold no other colors either.
        assert!(draw_dots(3, 1, 0.0, key)
            .iter()
            .all(|pixel| *pixel == key || DOT_COLORS.contains(pixel)));
        assert!(draw_dots(0, 0, 0.0, key).is_empty());
    }

    #[test]
    fn keyed_frames_become_transparent_or_uniformly_translucent() {
        let key = 0x00FF_00FF;
        let mut pixels = vec![key, 0x0000_0080, 0xFFFF_00FF, 0x00FF_FFFF, 0];
        keyed_to_premultiplied(&mut pixels, key, 122);
        assert_eq!(pixels[0], 0);
        assert_eq!(pixels[2], 0, "the key matches whatever alpha GDI left");
        assert_eq!(pixels[1], 0x7A00_003D);
        assert_eq!(pixels[3], 0x7A7A_7A7A);
        assert_eq!(pixels[4], 0x7A00_0000);
        let mut card = vec![colorref_to_pixel(rgb(38, 43, 50))];
        opaque_to_premultiplied(&mut card, 255);
        assert_eq!(card[0], 0xFF26_2B32);
    }

    #[test]
    fn the_notification_stays_five_seconds_and_waits_for_two_idle_seconds() {
        assert!(!should_dismiss(4.9, true));
        assert!(!should_dismiss(5.0, false));
        assert!(should_dismiss(5.0, true));
        assert!(should_dismiss(30.0, true));
        assert!(is_idle(10_000, 8_000, 2000));
        assert!(!is_idle(10_000, 8_001, 2000));
        // The tick count wraps around.
        assert!(is_idle(1500, u32::MAX - 600, 2000));
        assert!(!is_idle(100, u32::MAX - 600, 2000));
    }
}
