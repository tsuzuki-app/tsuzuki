//! The notification card's look, as pure arithmetic on pixels: its layout, its colors in the
//! light and dark themes, the icon of each kind, and the rounded, shadowed card around text
//! that GDI has drawn. Pixels are `0x00RRGGBB` while drawing and premultiplied `0xAARRGGBB`
//! once the card is finished.

use crate::presentation::Popup;

/// How long a card stays at least, in seconds. It then disappears once the user has been
/// idle for `NOTIFICATION_IDLE_MS`.
pub const NOTIFICATION_SECONDS: f64 = 5.0;
/// The notification font size in points.
pub const NOTIFICATION_POINTS: f64 = 10.0;
/// The whole card's opacity, so that it does not hide what is behind it.
pub const NOTIFICATION_OPACITY: f64 = 0.75;

/// Sizes in pixels at 96 DPI.
const BAND: f64 = 4.0;
const BORDER: f64 = 1.0;
const RADIUS: f64 = 8.0;
const PAD_LEFT: f64 = 12.0;
const PAD_RIGHT: f64 = 14.0;
const PAD_Y: f64 = 10.0;
const ICON: f64 = 20.0;
const ICON_GAP: f64 = 10.0;
const LINE_GAP: f64 = 2.0;
/// The widest text before it wraps.
const MAX_TEXT: f64 = 440.0;
/// Room around the card for its shadow, the shadow's drop, and its softness.
const SHADOW_MARGIN: f64 = 16.0;
const SHADOW_DROP: f64 = 4.0;
const SHADOW_SIGMA: f64 = 6.0;
const SHADOW_OPACITY: f64 = 0.28;

/// The mark at the left of a card.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Icon {
    Clock,
    Warning,
    Key,
}

/// Blue for a rate limit, red for what stops Tsuzuki until the user acts.
pub const BLUE: u32 = 0x2563EB;
pub const RED: u32 = 0xDC2626;
/// Amber for an answer that ended without a candidate (nothing for the user to fix).
pub const AMBER: u32 = 0xD97706;

/// The color band and icon of a kind of notification.
pub fn kind_style(popup: Popup) -> (u32, Icon) {
    match popup {
        Popup::RateLimited => (BLUE, Icon::Clock),
        Popup::CreditsExhausted | Popup::UsageLimitReached => (RED, Icon::Warning),
        Popup::SignInRequired | Popup::ApiKeyMissing => (RED, Icon::Key),
        Popup::ResponseFiltered
        | Popup::ResponseRefused
        | Popup::ResponseStopped
        | Popup::NoCandidate
        | Popup::RequestTimedOut => (AMBER, Icon::Warning),
    }
}

/// The card's colors, as pixels, in the system's light or dark theme.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Palette {
    pub background: u32,
    pub border: u32,
    pub text: u32,
}

pub fn palette(light: bool) -> Palette {
    if light {
        Palette {
            background: 0xFFFFFF,
            border: 0xD8DDE3,
            text: 0x1F2328,
        }
    } else {
        Palette {
            background: 0x2B2F36,
            border: 0x3D434B,
            text: 0xE8EAED,
        }
    }
}

/// The first line of a notification text, shown in bold, and the rest.
pub fn split_title(text: &str) -> (&str, &str) {
    match text.split_once('\n') {
        Some((title, body)) => (title.trim(), body.trim()),
        None => (text.trim(), ""),
    }
}

/// A rectangle in the card's frame, in pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Area {
    pub left: i32,
    pub top: i32,
    pub width: i32,
    pub height: i32,
}

/// Where everything goes in the frame, which is the card plus room for its shadow.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Layout {
    pub width: i32,
    pub height: i32,
    pub card: Area,
    pub band: i32,
    pub border: i32,
    pub radius: f64,
    pub icon: Area,
    pub title: Area,
    pub body: Area,
    pub shadow_drop: f64,
    pub shadow_sigma: f64,
}

fn px(value: f64, scale: f64) -> i32 {
    (value * scale).round().max(1.0) as i32
}

/// The scale at `dpi` against 96.
pub fn scale_for(dpi: u32) -> f64 {
    f64::from(dpi.max(1)) / 96.0
}

/// The widest text, in pixels, before it wraps at `dpi`.
pub fn max_text_width(dpi: u32) -> i32 {
    px(MAX_TEXT, scale_for(dpi))
}

/// The layout for a title and a body (which may be empty) of the measured sizes, at `dpi`.
pub fn layout(dpi: u32, title: (i32, i32), body: (i32, i32)) -> Layout {
    let scale = scale_for(dpi);
    let margin = shadow_margin(dpi);
    let band = px(BAND, scale);
    let border = px(BORDER, scale);
    let icon_size = px(ICON, scale);
    let pad_y = px(PAD_Y, scale);
    let text_left = band + px(PAD_LEFT, scale) + icon_size + px(ICON_GAP, scale);
    let text_width = title.0.max(body.0).max(0);
    let gap = if body.1 > 0 { px(LINE_GAP, scale) } else { 0 };
    let text_height = title.1.max(0) + gap + body.1.max(0);
    let card_width = text_left + text_width + px(PAD_RIGHT, scale);
    let card_height = (pad_y * 2 + text_height).max(pad_y * 2 + icon_size);
    let card = Area {
        left: margin,
        top: margin,
        width: card_width,
        height: card_height,
    };
    // The icon sits beside the first line, a little lower than its top.
    let icon_top = card.top + pad_y + ((title.1 - icon_size) / 2).max(0);
    Layout {
        width: card_width + margin * 2,
        height: card_height + margin * 2,
        card,
        band,
        border,
        radius: RADIUS * scale,
        icon: Area {
            left: card.left + band + px(PAD_LEFT, scale),
            top: icon_top,
            width: icon_size,
            height: icon_size,
        },
        title: Area {
            left: card.left + text_left,
            top: card.top + pad_y,
            width: title.0,
            height: title.1,
        },
        body: Area {
            left: card.left + text_left,
            top: card.top + pad_y + title.1 + gap,
            width: body.0,
            height: body.1,
        },
        shadow_drop: SHADOW_DROP * scale,
        shadow_sigma: SHADOW_SIGMA * scale,
    }
}

/// The room around the card for its shadow at `dpi`, on every side of the frame.
pub fn shadow_margin(dpi: u32) -> i32 {
    px(SHADOW_MARGIN, scale_for(dpi))
}

/// The signed distance from (x, y) to a rounded rectangle; negative inside.
fn rounded_distance(x: f64, y: f64, area: Area, radius: f64) -> f64 {
    let half_width = f64::from(area.width) / 2.0;
    let half_height = f64::from(area.height) / 2.0;
    let radius = radius.min(half_width).min(half_height);
    let center_x = f64::from(area.left) + half_width;
    let center_y = f64::from(area.top) + half_height;
    let qx = (x - center_x).abs() - (half_width - radius);
    let qy = (y - center_y).abs() - (half_height - radius);
    let outside = (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt();
    outside + qx.max(qy).min(0.0) - radius
}

fn mix(from: u32, to: u32, amount: f64) -> u32 {
    let amount = amount.clamp(0.0, 1.0);
    let channel = |shift: u32| {
        let a = f64::from((from >> shift) & 0xFF);
        let b = f64::from((to >> shift) & 0xFF);
        ((a + (b - a) * amount).round() as u32) << shift
    };
    channel(16) | channel(8) | channel(0)
}

/// The complementary error function, to within about 1e-7 (Numerical Recipes' `erfcc`).
fn erfc(x: f64) -> f64 {
    let z = x.abs();
    let t = 1.0 / (1.0 + 0.5 * z);
    let r = t
        * (-z * z - 1.265_512_23
            + t * (1.000_023_68
                + t * (0.374_091_96
                    + t * (0.096_784_18
                        + t * (-0.186_288_06
                            + t * (0.278_868_07
                                + t * (-1.135_203_98
                                    + t * (1.488_515_87
                                        + t * (-0.822_152_23 + t * 0.170_872_77)))))))))
            .exp();
    if x >= 0.0 {
        r
    } else {
        2.0 - r
    }
}

/// Paints the card's background and color band into `pixels` (the whole frame, opaque),
/// before GDI draws the text on it.
pub fn paint_background(pixels: &mut [u32], layout: &Layout, palette: Palette, accent: u32) {
    let band_right = layout.card.left + layout.band;
    for y in 0..layout.height {
        for x in 0..layout.width {
            let index = (y * layout.width + x) as usize;
            if let Some(pixel) = pixels.get_mut(index) {
                *pixel = if x < band_right {
                    accent
                } else {
                    palette.background
                };
            }
        }
    }
}

/// Finishes the card that GDI drew text on: rounds its corners, draws its border, adds the
/// shadow, and makes it all `NOTIFICATION_OPACITY` opaque, leaving premultiplied pixels. The
/// color band keeps its color to the edge.
pub fn finish(pixels: &mut [u32], layout: &Layout, palette: Palette) {
    let card = layout.card;
    let shadow = Area {
        top: card.top + layout.shadow_drop.round() as i32,
        ..card
    };
    let band_right = card.left + layout.band;
    let border = f64::from(layout.border);
    for y in 0..layout.height {
        for x in 0..layout.width {
            let index = (y * layout.width + x) as usize;
            let Some(pixel) = pixels.get_mut(index) else {
                continue;
            };
            let (cx, cy) = (f64::from(x) + 0.5, f64::from(y) + 0.5);
            let distance = rounded_distance(cx, cy, card, layout.radius);
            let coverage = (0.5 - distance).clamp(0.0, 1.0);
            let mut color = *pixel & 0x00FF_FFFF;
            if x >= band_right {
                // 1 on the border, 0 inside it.
                let on_border = (distance + border + 0.5).clamp(0.0, 1.0);
                color = mix(color, palette.border, on_border);
            }
            let shadow_distance = rounded_distance(cx, cy, shadow, layout.radius);
            let shadow_alpha = SHADOW_OPACITY
                * 0.5
                * erfc(shadow_distance / (layout.shadow_sigma * std::f64::consts::SQRT_2));
            let alpha = coverage + shadow_alpha * (1.0 - coverage);
            *pixel = premultiplied(
                color,
                coverage * NOTIFICATION_OPACITY,
                alpha * NOTIFICATION_OPACITY,
            );
        }
    }
}

/// An opaque card pixel of `color` as the finished card shows it.
#[cfg(test)]
pub fn faded(color: u32) -> u32 {
    premultiplied(color, NOTIFICATION_OPACITY, NOTIFICATION_OPACITY)
}

/// `color` at `coverage` over black at the rest of `alpha`, premultiplied.
fn premultiplied(color: u32, coverage: f64, alpha: f64) -> u32 {
    let channel = |shift: u32| {
        let value = f64::from((color >> shift) & 0xFF) * coverage;
        (value.round().clamp(0.0, 255.0) as u32) << shift
    };
    let alpha = (alpha * 255.0).round().clamp(0.0, 255.0) as u32;
    alpha << 24 | channel(16) | channel(8) | channel(0)
}

/// A shape of an icon in its 20 x 20 view box.
enum Shape {
    Polygon(Vec<(f64, f64)>),
    Ring {
        x: f64,
        y: f64,
        radius: f64,
        width: f64,
    },
    Line {
        from: (f64, f64),
        to: (f64, f64),
        width: f64,
    },
}

impl Shape {
    fn contains(&self, x: f64, y: f64) -> bool {
        match self {
            Shape::Polygon(points) => {
                let mut inside = false;
                let mut previous = points[points.len() - 1];
                for &point in points {
                    if (point.1 > y) != (previous.1 > y)
                        && x < (previous.0 - point.0) * (y - point.1) / (previous.1 - point.1)
                            + point.0
                    {
                        inside = !inside;
                    }
                    previous = point;
                }
                inside
            }
            Shape::Ring {
                x: center_x,
                y: center_y,
                radius,
                width,
            } => ((x - center_x).hypot(y - center_y) - radius).abs() <= width / 2.0,
            Shape::Line { from, to, width } => {
                let (dx, dy) = (to.0 - from.0, to.1 - from.1);
                let length = dx * dx + dy * dy;
                let t = if length == 0.0 {
                    0.0
                } else {
                    (((x - from.0) * dx + (y - from.1) * dy) / length).clamp(0.0, 1.0)
                };
                (x - from.0 - t * dx).hypot(y - from.1 - t * dy) <= width / 2.0
            }
        }
    }
}

/// The icon's shapes, each painted in the accent (false) or white (true), in order.
fn shapes(icon: Icon) -> Vec<(Shape, bool)> {
    match icon {
        Icon::Clock => vec![
            (
                Shape::Ring {
                    x: 10.0,
                    y: 10.0,
                    radius: 7.5,
                    width: 2.0,
                },
                false,
            ),
            (
                Shape::Line {
                    from: (10.0, 5.5),
                    to: (10.0, 10.0),
                    width: 2.0,
                },
                false,
            ),
            (
                Shape::Line {
                    from: (10.0, 10.0),
                    to: (13.0, 12.0),
                    width: 2.0,
                },
                false,
            ),
        ],
        Icon::Warning => vec![
            (
                Shape::Polygon(vec![(10.0, 2.5), (18.5, 17.5), (1.5, 17.5)]),
                false,
            ),
            (
                Shape::Line {
                    from: (10.0, 8.0),
                    to: (10.0, 12.0),
                    width: 2.0,
                },
                true,
            ),
            (
                Shape::Line {
                    from: (10.0, 14.6),
                    to: (10.0, 14.7),
                    width: 2.2,
                },
                true,
            ),
        ],
        Icon::Key => {
            let line = |from, to| {
                (
                    Shape::Line {
                        from,
                        to,
                        width: 2.2,
                    },
                    false,
                )
            };
            vec![
                (
                    Shape::Ring {
                        x: 6.5,
                        y: 10.0,
                        radius: 3.8,
                        width: 2.2,
                    },
                    false,
                ),
                line((10.3, 10.0), (18.0, 10.0)),
                line((15.0, 10.0), (15.0, 13.0)),
                line((18.0, 10.0), (18.0, 12.5)),
            ]
        }
    }
}

/// Samples per pixel along each axis, for smooth edges.
const SAMPLES: usize = 4;

/// Draws `icon` in `accent` into `area` of an opaque frame `width` pixels wide.
pub fn draw_icon(pixels: &mut [u32], width: i32, area: Area, icon: Icon, accent: u32) {
    let shapes = shapes(icon);
    let scale = 20.0 / f64::from(area.width.max(1));
    let total = (SAMPLES * SAMPLES) as f64;
    for row in 0..area.height {
        for column in 0..area.width {
            let (x, y) = (area.left + column, area.top + row);
            if x < 0 || y < 0 || x >= width {
                continue;
            }
            let Some(pixel) = pixels.get_mut((y * width + x) as usize) else {
                continue;
            };
            let mut colors = [0.0f64; 3];
            let mut accent_hits = 0.0;
            let mut white_hits = 0.0;
            for sample_y in 0..SAMPLES {
                for sample_x in 0..SAMPLES {
                    let view_x =
                        (f64::from(column) + (sample_x as f64 + 0.5) / SAMPLES as f64) * scale;
                    let view_y =
                        (f64::from(row) + (sample_y as f64 + 0.5) / SAMPLES as f64) * scale;
                    // The last shape that covers the sample wins.
                    let paint = shapes
                        .iter()
                        .rev()
                        .find(|(shape, _)| shape.contains(view_x, view_y))
                        .map(|&(_, white)| white);
                    match paint {
                        Some(true) => white_hits += 1.0,
                        Some(false) => accent_hits += 1.0,
                        None => {}
                    }
                }
            }
            if accent_hits + white_hits == 0.0 {
                continue;
            }
            let base = *pixel & 0x00FF_FFFF;
            for (index, shift) in [16u32, 8, 0].into_iter().enumerate() {
                let channel = |color: u32| f64::from((color >> shift) & 0xFF);
                let empty = total - accent_hits - white_hits;
                colors[index] =
                    (channel(base) * empty + channel(accent) * accent_hits + 255.0 * white_hits)
                        / total;
            }
            *pixel = (colors[0].round() as u32) << 16
                | (colors[1].round() as u32) << 8
                | colors[2].round() as u32;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(pixels: &[u32], layout: &Layout, x: i32, y: i32) -> u32 {
        pixels[(y * layout.width + x) as usize]
    }

    #[test]
    fn each_kind_has_its_color_and_icon() {
        assert_eq!(kind_style(Popup::RateLimited), (BLUE, Icon::Clock));
        assert_eq!(kind_style(Popup::CreditsExhausted), (RED, Icon::Warning));
        assert_eq!(kind_style(Popup::UsageLimitReached), (RED, Icon::Warning));
        assert_eq!(kind_style(Popup::SignInRequired), (RED, Icon::Key));
        assert_eq!(kind_style(Popup::ApiKeyMissing), (RED, Icon::Key));
        for popup in [
            Popup::ResponseFiltered,
            Popup::ResponseRefused,
            Popup::ResponseStopped,
            Popup::NoCandidate,
            Popup::RequestTimedOut,
        ] {
            assert_eq!(kind_style(popup), (AMBER, Icon::Warning));
        }
    }

    #[test]
    fn the_first_line_is_the_title() {
        assert_eq!(split_title("A\nB"), ("A", "B"));
        assert_eq!(split_title("A\nB\nC"), ("A", "B\nC"));
        assert_eq!(split_title("Only"), ("Only", ""));
    }

    #[test]
    fn the_layout_leaves_room_for_the_icon_text_and_shadow() {
        let layout = layout(96, (200, 18), (240, 18));
        assert_eq!(layout.card.left, 16);
        assert_eq!(layout.width, layout.card.width + 32);
        // Band, padding, icon, gap, then the text.
        assert_eq!(layout.icon.left, 16 + 4 + 12);
        assert_eq!(layout.title.left, 16 + 4 + 12 + 20 + 10);
        assert_eq!(layout.card.width, 4 + 12 + 20 + 10 + 240 + 14);
        assert_eq!(layout.card.height, 10 + 18 + 2 + 18 + 10);
        assert_eq!(layout.body.top, layout.title.top + 18 + 2);
        // At 200% everything doubles.
        let large = super::layout(192, (400, 36), (480, 36));
        assert_eq!(large.card.width, layout.card.width * 2);
        assert_eq!(large.card.height, layout.card.height * 2);
        assert_eq!(large.icon.width, 40);
        // One line: no gap, and still room for the icon.
        let single = super::layout(96, (100, 18), (0, 0));
        assert_eq!(single.card.height, 10 + 20 + 10);
        assert_eq!(shadow_margin(96), 16);
        assert_eq!(shadow_margin(144), 24);
    }

    #[test]
    fn the_card_is_slightly_transparent_with_rounded_corners_and_a_soft_shadow() {
        for light in [true, false] {
            let colors = palette(light);
            let layout = layout(96, (200, 18), (240, 18));
            let mut pixels = vec![0; (layout.width * layout.height) as usize];
            paint_background(&mut pixels, &layout, colors, RED);
            finish(&mut pixels, &layout, colors);
            let card = layout.card;
            let middle = at(&pixels, &layout, card.left + card.width / 2, card.top + 20);
            assert_eq!(middle, faded(colors.background), "slightly transparent");
            // The band keeps the accent, the edge has the border.
            assert_eq!(
                at(&pixels, &layout, card.left + 1, card.top + 20),
                faded(RED)
            );
            assert_eq!(
                at(&pixels, &layout, card.left + card.width - 1, card.top + 20),
                faded(colors.border)
            );
            // The very corner is outside the rounded card: only shadow.
            let corner = at(&pixels, &layout, card.left, card.top);
            assert!(
                corner >> 24 < 0x80 && corner & 0xFFFFFF == 0,
                "{corner:08X}"
            );
            // The shadow is darker below the card than above it, and fades out.
            let below = at(&pixels, &layout, card.left + 40, card.top + card.height + 2) >> 24;
            let above = at(&pixels, &layout, card.left + 40, card.top - 3) >> 24;
            assert!(below > above && below > 0, "{below} {above}");
            assert!(at(&pixels, &layout, 0, 0) >> 24 <= 1);
            // Premultiplied: no channel exceeds alpha.
            for &pixel in &pixels {
                let alpha = pixel >> 24;
                assert!((pixel >> 16 & 0xFF) <= alpha && (pixel & 0xFF) <= alpha);
            }
        }
    }

    #[test]
    fn icons_are_drawn_in_the_accent_inside_their_box() {
        for icon in [Icon::Clock, Icon::Warning, Icon::Key] {
            let width = 30;
            let mut pixels = vec![0xFFFFFF; 30 * 30];
            let area = Area {
                left: 5,
                top: 5,
                width: 20,
                height: 20,
            };
            draw_icon(&mut pixels, width, area, icon, BLUE);
            let painted: Vec<usize> = (0..pixels.len())
                .filter(|&index| pixels[index] != 0xFFFFFF)
                .collect();
            assert!(painted.len() > 40, "{icon:?}");
            assert!(pixels.contains(&BLUE), "{icon:?}");
            for index in painted {
                let (x, y) = (index as i32 % width, index as i32 / width);
                assert!((5..25).contains(&x) && (5..25).contains(&y), "{icon:?}");
            }
        }
        // The warning's mark is white on the accent.
        let mut pixels = vec![0; 20 * 20];
        let area = Area {
            left: 0,
            top: 0,
            width: 20,
            height: 20,
        };
        draw_icon(&mut pixels, 20, area, Icon::Warning, RED);
        assert_eq!(pixels[10 * 20 + 10] & 0xFFFFFF, 0xFFFFFF);
        assert_eq!(pixels[15 * 20 + 5], RED);
    }

    #[test]
    fn the_error_function_is_close() {
        assert!((erfc(0.0) - 1.0).abs() < 1e-6);
        assert!((erfc(1.0) - 0.157_299_2).abs() < 1e-6);
        assert!((erfc(-1.0) - 1.842_700_8).abs() < 1e-6);
    }
}
