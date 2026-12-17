//! Where the overlay and the notification go, as pure arithmetic on physical screen pixels.
//!
//! The Windows layer looks up the monitor that holds the caret, its work area, and the DPI that
//! the editor renders with, and passes the plain numbers here. Everything is computed in `i64`
//! so that monitors left of or above the primary one (negative coordinates) and absurd values
//! from a misbehaving UI Automation provider never overflow.

use tsuzuki_core::Rect;

/// A screen rectangle given by its edges, like a Win32 `RECT`. `right` and `bottom` are
/// exclusive.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Edges {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl Edges {
    /// Whether the point is inside, with the right and bottom edges excluded as in
    /// `System.Drawing.Rectangle.Contains`.
    pub fn contains(&self, x: i32, y: i32) -> bool {
        self.left <= x && x < self.right && self.top <= y && y < self.bottom
    }
}

/// The room next to the caret, once the caret is known to be on a work area.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Room {
    /// From the caret to the nearer of the field's right edge and the work area's right edge.
    pub width: i32,
    /// From the caret to the bottom of the work area.
    pub height: i32,
}

/// The view box of the pending indicator; the dots are laid out in these units.
pub const DOTS_VIEW_WIDTH: f64 = 180.0;
pub const DOTS_VIEW_HEIGHT: f64 = 110.0;
/// The smallest line height the indicator is scaled for, so that it stays visible in tiny text.
const DOTS_MIN_LINE: i32 = 18;
/// The notification's distance from the work area's edges.
pub const NOTIFICATION_MARGIN: i32 = 12;

fn clamp(value: i64) -> i32 {
    value.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32
}

/// The room at the caret, or None when nothing may be shown: the line height is not positive,
/// the caret is not on the work area, or there is no width left before the field's or the work
/// area's right edge.
pub fn room_at(caret: Rect, field_right: i32, work: Edges) -> Option<Room> {
    if caret.height <= 0 || !work.contains(caret.x, caret.y) {
        return None;
    }
    let width = i64::from(field_right.min(work.right)) - i64::from(caret.x);
    let height = i64::from(work.bottom) - i64::from(caret.y);
    if width <= 0 || height <= 0 {
        return None;
    }
    Some(Room {
        width: clamp(width),
        height: clamp(height),
    })
}

/// Where the overlay starts: the right edge of the caret rectangle, on the caret's line. Where a
/// provider gives no rectangle for the caret (as Qt does), the rectangle is the one of the
/// character before it, so starting at its left edge would draw over that character.
pub fn insertion_point(caret: Rect) -> Rect {
    Rect {
        x: caret.x.saturating_add(caret.width.max(0)),
        width: 0,
        ..caret
    }
}

/// The candidate window: at the caret, as wide as the text plus 2 pixels and as tall as the
/// larger of the line and the text, both cut to the room.
pub fn candidate_bounds(caret: Rect, room: Room, text_width: i32, text_height: i32) -> Rect {
    let width = (i64::from(text_width) + 2).min(i64::from(room.width));
    let height = i64::from(caret.height.max(text_height)).min(i64::from(room.height));
    Rect {
        x: caret.x,
        y: caret.y,
        width: clamp(width.max(1)),
        height: clamp(height.max(1)),
    }
}

/// The part of a candidate that can be shown on a single row. If truncated, leave enough
/// room for two visible characters plus the ellipsis (the same check as on macOS).
pub fn readable_candidate(text: &str, width: i32, measure: &impl Fn(&str) -> i32) -> bool {
    if width <= 0 || text.trim().is_empty() {
        return false;
    }
    let size = measure(text);
    if size > 0 && size <= width {
        return true;
    }
    let start = text.trim_start();
    let two = start.chars().take(2).collect::<String>();
    let leading = &text[..text.len() - start.len()];
    let minimum = measure(&format!("{leading}{two}…"));
    minimum > 0 && minimum <= width
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CandidateLine<'a> {
    pub row: i32,
    pub text: &'a str,
}

/// Split only at valid Unicode line breaks. A word that cannot fit after the caret may
/// start on the next row, provided there is already room inside the editor.
pub fn wrap_candidate<'a>(
    mut text: &'a str,
    first_width: i32,
    next_width: i32,
    max_lines: i32,
    measure: impl Fn(&str) -> i32,
) -> Vec<CandidateLine<'a>> {
    let mut result = Vec::new();
    for row in 0..max_lines {
        let width = if row == 0 { first_width } else { next_width };
        if text.trim().is_empty() {
            break;
        }
        let size = measure(text);
        if size > 0 && size <= width {
            result.push(CandidateLine { row, text });
            break;
        }
        if row + 1 == max_lines {
            if readable_candidate(text, width, &measure) {
                result.push(CandidateLine { row, text });
            }
            break;
        }

        let split = unicode_linebreak::linebreaks(text)
            .map(|(offset, _)| offset)
            .take_while(|&offset| offset < text.len())
            .filter(|&offset| {
                let head = text[..offset].trim_end();
                let size = measure(head);
                !head.trim().is_empty() && size > 0 && size <= width
            })
            .last();
        if let Some(offset) = split {
            result.push(CandidateLine {
                row,
                text: text[..offset].trim_end(),
            });
            text = text[offset..].trim_start();
        } else if row == 0 {
            text = text.trim_start();
        } else {
            if readable_candidate(text, width, &measure) {
                result.push(CandidateLine { row, text });
            }
            break;
        }
    }
    result
}

/// The font's pixel size from the field's size in points at the editor's DPI, or None when the
/// field reports no plausible size.
pub fn font_pixels(points: Option<f64>, dpi: u32) -> Option<f64> {
    let dpi = if dpi == 0 { 96 } else { dpi };
    points
        .filter(|points| points.is_finite() && *points > 0.0 && *points < 1000.0)
        .map(|points| points * f64::from(dpi) / 72.0)
}

/// The pixel size at which a face's line is as tall as the editor's line, given the line height
/// that the face has at `probe_pixels`. Never below one pixel.
pub fn fitted_font_pixels(line_height: i32, probe_pixels: i32, probe_line_height: i32) -> f64 {
    let pixels =
        f64::from(line_height) * f64::from(probe_pixels) / f64::from(probe_line_height.max(1));
    pixels.max(1.0)
}

/// How far down the text starts so that the font's line is centered in the editor's line. The
/// overlay's own height may be larger than the line, so it is not used here.
pub fn text_top_inset(line_height: i32, font_height: i32) -> i32 {
    clamp(((i64::from(line_height) - i64::from(font_height)) / 2).max(0))
}

/// The scale of the pending indicator's view box: as tall as the line (at least 18 pixels) but
/// never wider or taller than the room.
pub fn dots_scale(line_height: i32, room: Room) -> f64 {
    let by_line = f64::from(line_height.max(DOTS_MIN_LINE)) / DOTS_VIEW_HEIGHT;
    let by_width = f64::from(room.width) / DOTS_VIEW_WIDTH;
    let by_height = f64::from(room.height) / DOTS_VIEW_HEIGHT;
    by_line.min(by_width.min(by_height))
}

/// The pending indicator's window at the caret, or None when it would have no size.
pub fn dots_bounds(caret: Rect, room: Room) -> Option<Rect> {
    let scale = dots_scale(caret.height, room);
    if scale.is_nan() || scale <= 0.0 {
        return None;
    }
    // Rounding error must not add a pixel: 110 * (18 / 110) is 18, not 19.
    let ceil = |value: f64| (value - 1e-9).ceil();
    let width = ceil(DOTS_VIEW_WIDTH * scale);
    let height = ceil(DOTS_VIEW_HEIGHT * scale);
    if width < 1.0 || height < 1.0 {
        return None;
    }
    Some(Rect {
        x: caret.x,
        y: caret.y,
        width: width as i32,
        height: height as i32,
    })
}

/// The notification's top-left corner: the bottom-right corner of the primary monitor's work
/// area, or the left or top side when the taskbar is docked there.
pub fn notification_origin(screen: Edges, work: Edges, width: i32, height: i32) -> (i32, i32) {
    let margin = i64::from(NOTIFICATION_MARGIN);
    let mut x = i64::from(work.right) - i64::from(width) - margin;
    let mut y = i64::from(work.bottom) - i64::from(height) - margin;
    if work.left > screen.left {
        x = i64::from(work.left) + margin;
    }
    if work.top > screen.top {
        y = i64::from(work.top) + margin;
    }
    (clamp(x), clamp(y))
}

/// How the editor window handles DPI, as far as its rendering scale is concerned.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EditorDpi {
    /// The window draws at its own DPI (per-monitor aware); `GetDpiForWindow` is that DPI.
    PerMonitor(u32),
    /// The window draws at 96 or at the system DPI and Windows stretches it to the DPI of the
    /// monitor it is on, so its text appears at that monitor's DPI.
    Stretched,
    /// Nothing is known about the window.
    Unknown,
}

/// The DPI at which the editor's text appears on screen, for turning its font size in points
/// into physical pixels. `monitor_dpi` is the DPI of the editor's monitor (or the caret's).
pub fn effective_dpi(editor: EditorDpi, monitor_dpi: Option<u32>) -> u32 {
    let monitor = monitor_dpi.filter(|&dpi| dpi > 0);
    match editor {
        EditorDpi::PerMonitor(dpi) if dpi > 0 => dpi,
        _ => monitor.unwrap_or(96),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const WORK: Edges = Edges {
        left: 0,
        top: 0,
        right: 1920,
        bottom: 1040,
    };

    fn caret(x: i32, y: i32, height: i32) -> Rect {
        Rect {
            x,
            y,
            width: 1,
            height,
        }
    }

    #[test]
    fn nothing_is_shown_when_the_caret_is_off_the_work_area() {
        assert_eq!(room_at(caret(-1, 10, 20), 500, WORK), None);
        assert_eq!(room_at(caret(10, -1, 20), 500, WORK), None);
        // Right and bottom edges are outside, as in Rectangle.Contains.
        assert_eq!(room_at(caret(1920, 10, 20), 3000, WORK), None);
        assert_eq!(room_at(caret(10, 1040, 20), 500, WORK), None);
        // The taskbar strip below the work area is off the work area.
        assert_eq!(room_at(caret(10, 1060, 20), 500, WORK), None);
        assert!(room_at(caret(0, 0, 20), 500, WORK).is_some());
        assert!(room_at(caret(1919, 1039, 20), 3000, WORK).is_some());
    }

    #[test]
    fn nothing_is_shown_without_width_or_line_height() {
        // The field's right edge is at or left of the caret.
        assert_eq!(room_at(caret(500, 10, 20), 500, WORK), None);
        assert_eq!(room_at(caret(500, 10, 20), 400, WORK), None);
        assert_eq!(room_at(caret(500, 10, 0), 900, WORK), None);
        assert_eq!(room_at(caret(500, 10, -3), 900, WORK), None);
        assert_eq!(
            room_at(caret(500, 10, 20), 501, WORK),
            Some(Room {
                width: 1,
                height: 1030
            })
        );
    }

    #[test]
    fn the_room_ends_at_the_nearer_right_edge() {
        assert_eq!(room_at(caret(100, 40, 20), 700, WORK).unwrap().width, 600);
        // A field that extends past the monitor stops at the work area.
        assert_eq!(room_at(caret(100, 40, 20), 5000, WORK).unwrap().width, 1820);
        assert_eq!(room_at(caret(100, 40, 20), 700, WORK).unwrap().height, 1000);
    }

    #[test]
    fn monitors_left_of_and_above_the_primary_use_negative_coordinates() {
        let left = Edges {
            left: -2560,
            top: -300,
            right: 0,
            bottom: 1100,
        };
        let room = room_at(caret(-2000, -250, 30), -1500, left).unwrap();
        assert_eq!(
            room,
            Room {
                width: 500,
                height: 1350
            }
        );
        assert_eq!(
            candidate_bounds(caret(-2000, -250, 30), room, 200, 24),
            Rect {
                x: -2000,
                y: -250,
                width: 202,
                height: 30
            }
        );
        // The field reaches onto the primary monitor; the room still stops at this work area.
        assert_eq!(room_at(caret(-100, 0, 30), 400, left).unwrap().width, 100);
        assert_eq!(room_at(caret(10, 0, 30), 400, left), None);
    }

    #[test]
    fn extreme_values_do_not_overflow() {
        let huge = Edges {
            left: i32::MIN,
            top: i32::MIN,
            right: i32::MAX,
            bottom: i32::MAX,
        };
        let room = room_at(caret(i32::MIN, i32::MIN, i32::MAX), i32::MAX, huge).unwrap();
        assert_eq!(room.width, i32::MAX);
        let bounds = candidate_bounds(caret(0, 0, 20), room, i32::MAX, 10);
        assert_eq!(bounds.width, i32::MAX);
        assert_eq!(text_top_inset(i32::MIN, i32::MAX), 0);
        assert_eq!(text_top_inset(i32::MAX, i32::MIN), i32::MAX);
    }

    #[test]
    fn candidate_wraps_in_the_editor_at_unicode_line_breaks() {
        let measure = |text: &str| text.chars().count() as i32 * 10;
        assert_eq!(
            wrap_candidate("one two three", 45, 100, 2, measure),
            [
                CandidateLine {
                    row: 0,
                    text: "one"
                },
                CandidateLine {
                    row: 1,
                    text: "two three"
                }
            ],
        );
        assert_eq!(
            wrap_candidate("明日晴れます", 20, 50, 2, measure),
            [
                CandidateLine {
                    row: 0,
                    text: "明日"
                },
                CandidateLine {
                    row: 1,
                    text: "晴れます"
                }
            ],
        );
        assert_eq!(
            wrap_candidate("hello", 0, 50, 2, measure),
            [CandidateLine {
                row: 1,
                text: "hello"
            }],
        );
        assert!(wrap_candidate("hello", 20, 50, 1, measure).is_empty());
        assert!(!readable_candidate(" hello", 30, &measure));
        assert!(readable_candidate("hello", 30, &measure));
        assert!(readable_candidate("日", 10, &measure));
    }

    #[test]
    fn candidate_bounds_follow_the_text_and_stop_at_the_room() {
        let room = Room {
            width: 300,
            height: 500,
        };
        assert_eq!(
            candidate_bounds(caret(10, 20, 24), room, 100, 18),
            Rect {
                x: 10,
                y: 20,
                width: 102,
                height: 24
            }
        );
        // Taller text than the line makes the window taller.
        assert_eq!(
            candidate_bounds(caret(10, 20, 24), room, 100, 30).height,
            30
        );
        // Wide text is cut at the room (and drawn with an ellipsis).
        assert_eq!(
            candidate_bounds(caret(10, 20, 24), room, 400, 18).width,
            300
        );
        assert_eq!(
            candidate_bounds(caret(10, 20, 24), room, 298, 18).width,
            300
        );
        // Near the bottom of the work area the height is cut.
        let low = Room {
            width: 300,
            height: 12,
        };
        assert_eq!(candidate_bounds(caret(10, 20, 24), low, 100, 30).height, 12);
        // An empty text still gives a window of at least one pixel.
        assert_eq!(candidate_bounds(caret(10, 20, 24), room, 0, 0).width, 2);
    }

    #[test]
    fn the_overlay_starts_after_the_caret_rectangle() {
        // The character before the caret, as read from Qt: the overlay must not cover it.
        let previous = Rect {
            x: 628,
            y: 1267,
            width: 16,
            height: 30,
        };
        let start = Rect {
            x: 644,
            width: 0,
            ..previous
        };
        assert_eq!(insertion_point(previous), start);
        // A rectangle without width, as of an empty editor's placeholder, stays where it is.
        assert_eq!(insertion_point(start), start);
        let negative = Rect {
            width: -5,
            ..previous
        };
        assert_eq!(insertion_point(negative).x, 628);
        let edge = Rect {
            x: i32::MAX,
            ..previous
        };
        assert_eq!(insertion_point(edge).x, i32::MAX);
    }

    #[test]
    fn font_size_comes_from_points_and_dpi() {
        assert_eq!(font_pixels(Some(12.0), 96), Some(16.0));
        assert_eq!(font_pixels(Some(12.0), 144), Some(24.0));
        assert_eq!(font_pixels(Some(10.5), 120), Some(17.5));
        // An unknown DPI counts as 96.
        assert_eq!(font_pixels(Some(9.0), 0), Some(12.0));
        assert_eq!(font_pixels(Some(999.0), 72), Some(999.0));
        // No or implausible sizes leave the size to the line height.
        for points in [None, Some(0.0), Some(-3.0), Some(1000.0), Some(f64::NAN)] {
            assert_eq!(font_pixels(points, 96), None, "{points:?}");
        }
    }

    #[test]
    fn a_size_fitted_to_the_line_follows_the_faces_line_height() {
        // A face whose line is 1.33 em, as Yu Gothic UI and Segoe UI roughly are, in a 30 pixel
        // line.
        assert_eq!(fitted_font_pixels(30, 1000, 1330).round(), 23.0);
        // A taller face (1.5 em) gets a smaller em for the same line.
        assert_eq!(fitted_font_pixels(30, 1000, 1500), 20.0);
        assert_eq!(fitted_font_pixels(1, 1000, 1330), 1.0);
        assert_eq!(fitted_font_pixels(0, 1000, 1330), 1.0);
        // A face that reports no line height does not divide by zero.
        assert_eq!(fitted_font_pixels(2, 1000, 0), 2000.0);
    }

    #[test]
    fn text_is_centered_in_the_editor_line() {
        assert_eq!(text_top_inset(30, 20), 5);
        assert_eq!(text_top_inset(31, 20), 5);
        assert_eq!(text_top_inset(20, 20), 0);
        assert_eq!(text_top_inset(16, 22), 0);
    }

    #[test]
    fn the_dots_scale_with_the_line_and_fit_the_room() {
        let wide = Room {
            width: 1000,
            height: 1000,
        };
        assert_eq!(dots_scale(55, wide), 0.5);
        assert_eq!(
            dots_bounds(caret(5, 6, 55), wide),
            Some(Rect {
                x: 5,
                y: 6,
                width: 90,
                height: 55
            })
        );
        // Tiny lines are drawn as if they were 18 pixels tall.
        let tiny = dots_bounds(caret(5, 6, 4), wide).unwrap();
        assert_eq!((tiny.width, tiny.height), (30, 18));
        // A narrow room shrinks the indicator.
        let narrow = Room {
            width: 45,
            height: 1000,
        };
        assert_eq!(dots_scale(110, narrow), 0.25);
        let bounds = dots_bounds(caret(0, 0, 110), narrow).unwrap();
        assert_eq!((bounds.width, bounds.height), (45, 28));
        // So does the bottom of the work area.
        let short = Room {
            width: 1000,
            height: 11,
        };
        assert!((dots_scale(110, short) - 0.1).abs() < 1e-9);
        let bounds = dots_bounds(caret(0, 0, 110), short).unwrap();
        assert_eq!((bounds.width, bounds.height), (18, 11));
        // Every line height gives exactly the line's height (until the room limits it).
        for line in 18..400 {
            let bounds = dots_bounds(caret(0, 0, line), wide).unwrap();
            assert_eq!(bounds.height, line.min(1000), "line {line}");
        }
        // A room of a single pixel still gives a visible window.
        let one = Room {
            width: 1,
            height: 1,
        };
        let bounds = dots_bounds(caret(0, 0, 30), one).unwrap();
        assert_eq!((bounds.width, bounds.height), (1, 1));
        assert_eq!(
            dots_bounds(
                caret(0, 0, 30),
                Room {
                    width: 0,
                    height: 10
                }
            ),
            None
        );
    }

    #[test]
    fn notifications_sit_in_the_corner_away_from_the_taskbar() {
        let screen = Edges {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1080,
        };
        // Taskbar at the bottom (or right): bottom-right corner.
        let bottom = Edges {
            bottom: 1032,
            ..screen
        };
        assert_eq!(notification_origin(screen, bottom, 200, 40), (1708, 980));
        let right = Edges {
            right: 1860,
            ..screen
        };
        assert_eq!(notification_origin(screen, right, 200, 40), (1648, 1028));
        // Taskbar on the left: left side, still at the bottom.
        let left = Edges { left: 62, ..screen };
        assert_eq!(notification_origin(screen, left, 200, 40), (74, 1028));
        // Taskbar on the top: top side, still at the right.
        let top = Edges { top: 48, ..screen };
        assert_eq!(notification_origin(screen, top, 200, 40), (1708, 60));
    }

    #[test]
    fn font_dpi_is_the_dpi_the_editor_appears_at() {
        assert_eq!(effective_dpi(EditorDpi::PerMonitor(144), Some(96)), 144);
        // Stretched windows (DPI unaware or system aware) appear at the monitor's DPI.
        assert_eq!(effective_dpi(EditorDpi::Stretched, Some(144)), 144);
        assert_eq!(effective_dpi(EditorDpi::Unknown, Some(120)), 120);
        assert_eq!(effective_dpi(EditorDpi::PerMonitor(0), Some(120)), 120);
        assert_eq!(effective_dpi(EditorDpi::Unknown, None), 96);
        assert_eq!(effective_dpi(EditorDpi::Stretched, Some(0)), 96);
    }
}
