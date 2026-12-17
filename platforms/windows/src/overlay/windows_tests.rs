//! Tests of the offscreen drawing and of the real overlay windows. The windows are created on
//! a thread of their own that pumps messages; they are never activated, and nothing here clicks
//! or sends input.

use super::*;
use crate::language::Language;
use crate::layered::window_bounds;
use crate::notification_logic::{faded, kind_style, shadow_margin};
use crate::overlay_logic::{rgb, DOT_COLORS, KEY_LIME};
use crate::presentation::Popup;
use crate::render::{
    create_font, face_name, message_font_face, notification_fonts, render_notification,
};
use crate::strings::Strings;
use crate::{demo, notification};
use std::time::Duration;
use windows::Win32::UI::HiDpi::{
    SetThreadDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, GetForegroundWindow, GetWindowLongPtrW, PeekMessageW, TranslateMessage,
    GWL_EXSTYLE, MSG, PM_REMOVE, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
};

const MAGENTA: u32 = 0x00FF_00FF;

/// Runs `body` on a new Per-Monitor V2 thread, as the app's UI thread is, and destroys the
/// windows it created afterwards.
fn on_ui_thread<T: Send + 'static>(body: impl FnOnce() -> T + Send + 'static) -> T {
    std::thread::spawn(move || {
        unsafe {
            SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        }
        let result = body();
        destroy();
        notification::destroy();
        result
    })
    .join()
    .expect("the UI thread finished")
}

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
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn visible(window: HWND) -> bool {
    unsafe { IsWindowVisible(window) }.as_bool()
}

fn ex_style(window: HWND) -> u32 {
    unsafe { GetWindowLongPtrW(window, GWL_EXSTYLE) as u32 }
}

fn font(name: Option<&str>, pixels: f64, bold: bool, italic: bool) -> crate::render::Font {
    let info = FontInfo {
        name: name.map(str::to_owned),
        weight: bold.then_some(700),
        italic,
        ..FontInfo::default()
    };
    create_font(&info, pixels, Smoothing::Aliased, 96).expect("a font")
}

/// Every pixel is the key or the text color, and some are the text color.
fn assert_two_colors(frame: &Frame, text: u32, key: u32) {
    let text = colorref_to_pixel(text);
    let key = colorref_to_pixel(key);
    let mut glyph_pixels = 0;
    for pixel in &frame.pixels {
        let pixel = pixel & 0x00FF_FFFF;
        if pixel == text {
            glyph_pixels += 1;
        } else {
            assert_eq!(pixel, key, "the transparency key blended into a glyph");
        }
    }
    assert!(glyph_pixels > 0, "no candidate pixels were drawn");
}

#[test]
fn typing_animation_draws_three_colored_dots_without_blending() {
    for (width, height) in [(90, 55), (180, 110), (30, 18), (45, 28)] {
        for elapsed in [0.0, 0.25, 0.6, 0.95, 1.4, 3.7] {
            let frame = render_dots(width, height, elapsed).expect("a frame");
            assert_eq!(frame.pixels.len(), (width * height) as usize);
            for color in DOT_COLORS {
                assert!(
                    frame.pixels.contains(&color),
                    "dot {color:06x} missing at {width}x{height}, {elapsed} s"
                );
            }
            assert!(frame
                .pixels
                .iter()
                .all(|pixel| *pixel == MAGENTA || DOT_COLORS.contains(pixel)));
        }
    }
}

#[test]
fn typing_animation_keeps_the_dots_close_to_the_baseline() {
    // The scale is 0.5, so a dot at rest spans rows 22-32 and may rise only a few pixels.
    for elapsed in [0.0, 0.3, 0.6, 0.8, 1.0, 1.2, 1.5] {
        let frame = render_dots(90, 55, elapsed).expect("a frame");
        let top = frame
            .pixels
            .iter()
            .position(|pixel| *pixel != MAGENTA)
            .expect("dots were drawn")
            / 90;
        assert!(top >= 19, "the dots rose to row {top} at {elapsed} s");
    }
}

#[test]
fn candidate_glyphs_use_the_text_color_without_blending_the_key() {
    let navy = rgb(0, 0, 128);
    let consolas = font(Some("Consolas"), 14.0, false, false);
    let frame =
        render_candidate("Prediction text", &consolas, navy, MAGENTA, 180, 24, 2).expect("a frame");
    assert_two_colors(&frame, navy, MAGENTA);

    // Bold italic, CJK through font linking, and the message font all stay aliased.
    let styled = font(Some("Segoe UI"), 20.0, true, true);
    let frame = render_candidate("Bold italic", &styled, navy, MAGENTA, 200, 30, 0).unwrap();
    assert_two_colors(&frame, navy, MAGENTA);
    let message = font(None, 22.0, false, false);
    let japanese = "続きを提案します。中文也可以";
    let (width, height) = measure_line(&message, japanese);
    assert!(width > 100 && height >= 22, "{width}x{height}");
    let frame = render_candidate(japanese, &message, navy, MAGENTA, width + 2, height, 0).unwrap();
    assert_two_colors(&frame, navy, MAGENTA);

    // Magenta text is drawn on the lime key instead.
    let key = color_key_for(KEY_MAGENTA);
    assert_eq!(key, KEY_LIME);
    let frame = render_candidate("Magenta", &consolas, KEY_MAGENTA, key, 100, 24, 0).unwrap();
    assert_two_colors(&frame, KEY_MAGENTA, key);
}

#[test]
fn long_candidates_stay_on_one_line_within_the_window() {
    let consolas = font(Some("Consolas"), 14.0, false, false);
    let text = "a long candidate that cannot fit ".repeat(10);
    let (width, height) = measure_line(&consolas, &text);
    assert!(width > 1000);
    assert!(height < 30, "one line, not wrapped: {height}");
    let frame = render_candidate(&text, &consolas, 0, MAGENTA, 120, 24, 0).unwrap();
    assert_two_colors(&frame, 0, MAGENTA);
    // Only the top line holds glyphs: nothing wrapped onto a second line.
    let lowest_row = frame
        .pixels
        .chunks(120)
        .rposition(|row| row.iter().any(|pixel| pixel & 0x00FF_FFFF == 0))
        .unwrap();
    assert!(lowest_row < 20, "drawn down to row {lowest_row}");
}

#[test]
fn unknown_font_names_fall_back_to_the_message_font() {
    let expected = message_font_face(96).map(|face| {
        let end = face.iter().position(|&unit| unit == 0).unwrap_or(32);
        String::from_utf16_lossy(&face[..end])
    });
    let fallback = font(Some("No Such Font For Tsuzuki"), 16.0, false, false);
    assert_eq!(face_name(&fallback), expected);
    let consolas = font(Some("consolas"), 16.0, false, false);
    assert_eq!(face_name(&consolas).as_deref(), Some("Consolas"));
    // The line height follows the pixel size.
    assert!(consolas.line_height >= 16 && consolas.line_height < 24);
}

#[test]
fn notification_cards_fit_their_text_in_both_themes() {
    assert!(notification_fonts(96).is_some());
    let margin = shadow_margin(96);
    for language in Language::ALL {
        let strings = Strings::for_language(language);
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
            for light in [true, false] {
                let frame = render_notification(kind, text, 96, light).expect("a card");
                let (card_width, card_height) =
                    (frame.width - margin * 2, frame.height - margin * 2);
                // Two lines of 10 pt text beside the icon, and never wider than the limit.
                assert!(
                    card_width > 120 && card_height > 40,
                    "{language:?} {kind:?}: {card_width}x{card_height}"
                );
                assert!(
                    card_width <= 4 + 12 + 20 + 10 + 440 + 14 && card_height < 110,
                    "{language:?} {kind:?}: {card_width}x{card_height}"
                );
                // The card is 75% opaque, and its color band has the kind's accent.
                let row = (frame.height / 2) as usize * frame.width as usize;
                let middle = frame.pixels[row + frame.width as usize - margin as usize - 6];
                assert_eq!(middle >> 24, faded(0) >> 24);
                assert_eq!(middle >> 24, 191);
                let band = frame.pixels[row + margin as usize + 1];
                assert_eq!(band, faded(kind_style(kind).0), "{kind:?}");
            }
        }
    }
    let short = render_notification(Popup::RateLimited, "Short", 96, true).unwrap();
    let long = render_notification(
        Popup::RateLimited,
        "A much longer notification text",
        96,
        true,
    )
    .unwrap();
    let two_lines =
        render_notification(Popup::RateLimited, "Short\nSecond line", 96, true).unwrap();
    assert!(long.width > short.width);
    assert!(two_lines.height > short.height);
    // A very long line wraps instead of growing past the limit.
    let wrapped = render_notification(Popup::RateLimited, &"word ".repeat(80), 96, true).unwrap();
    assert!(wrapped.width <= long.width.max(4 + 12 + 20 + 10 + 440 + 14 + margin * 2));
    assert!(wrapped.height > two_lines.height);
    // At 200% the card is about twice as large.
    let large = render_notification(
        Popup::RateLimited,
        "A much longer notification text",
        192,
        true,
    )
    .unwrap();
    assert!(large.width > long.width * 17 / 10 && large.height > long.height * 15 / 10);
}

#[test]
fn measured_screen_height_scales_a_candidate_with_unzoomed_points() {
    let mut info = FontInfo {
        name: Some("Segoe UI".into()),
        points: Some(10.5),
        ..FontInfo::default()
    };
    let (_, reported_pixels) = candidate_font(&info, 20, Smoothing::Aliased, 144).unwrap();
    assert_eq!(reported_pixels, 21.0);

    info.screen_text_height = Some(48);
    for dpi in [96, 144] {
        let (font, pixels) = candidate_font(&info, 20, Smoothing::Aliased, dpi).unwrap();
        assert!(pixels > reported_pixels);
        assert!((font.line_height - 48).abs() <= 2);
    }
}

#[test]
fn a_field_without_a_font_size_gets_a_font_as_tall_as_its_line() {
    for name in [None, Some("Segoe UI"), Some("Meiryo"), Some("Yu Gothic UI")] {
        let info = FontInfo {
            name: name.map(str::to_owned),
            ..FontInfo::default()
        };
        for line in [16, 20, 30, 45, 60] {
            let (font, pixels) =
                candidate_font(&info, line, Smoothing::Aliased, 144).expect("a font");
            // Hinting and the rounding to whole pixels move the line by a pixel or two.
            assert!(
                (font.line_height - line).abs() <= 2,
                "{name:?} line {line}: {pixels:.1}px gives {}",
                font.line_height
            );
        }
    }
}

fn caret_on(work: RECT, x: i32, y: i32, height: i32) -> Rect {
    Rect {
        x: work.left + x,
        y: work.top + y,
        // As wide as a character: the rectangle before the caret, where there is no caret's.
        width: 16,
        height,
    }
}

fn extras_for(caret: Rect) -> CaptureExtras {
    CaptureExtras {
        window: 0,
        field_right: caret.x + 600,
        font: FontInfo {
            name: Some("Segoe UI".into()),
            points: Some(11.0),
            color: Some(rgb(20, 20, 20)),
            ..FontInfo::default()
        },
        ..CaptureExtras::default()
    }
}

#[test]
fn overlay_windows_land_exactly_at_the_caret_on_every_monitor() {
    on_ui_thread(|| {
        let areas = demo::work_areas();
        assert!(!areas.is_empty());
        // Twice around, so that the windows also move between monitors in both directions.
        for work in areas.iter().chain(areas.iter()) {
            let caret = caret_on(*work, 40, 40, 24);
            let extras = extras_for(caret);
            assert!(show_pending(Anchor { caret }, Some(&extras)));
            let state = snapshot().expect("the overlay exists");
            assert!(state.dots && !state.text);
            let start = insertion_point(caret);
            let expected = dots_bounds(
                start,
                room_at(start, extras.field_right, edges(*work)).unwrap(),
            )
            .unwrap();
            assert_eq!(
                window_bounds(state.popup),
                Some(expected),
                "work area {work:?}"
            );
            assert!(visible(state.popup));
            // The animation keeps the window where it is.
            pump(Duration::from_millis(160));
            assert_eq!(window_bounds(state.popup), Some(expected));

            assert!(show_suggestion(
                Anchor { caret },
                "a suggestion",
                Some(&extras)
            ));
            let state = snapshot().unwrap();
            assert!(state.text && !state.dots);
            let bounds = window_bounds(state.popup).unwrap();
            assert_eq!(
                (bounds.x, bounds.y),
                (caret.x + caret.width, caret.y),
                "work area {work:?}"
            );
            assert!(bounds.width > 10 && bounds.width <= 600);
            assert!(bounds.height >= caret.height);
            pump(Duration::from_millis(60));
            assert_eq!(window_bounds(state.popup), Some(bounds));
        }
        let popup = snapshot().unwrap().popup;
        let style = ex_style(popup);
        for flag in [
            WS_EX_NOACTIVATE,
            WS_EX_TOOLWINDOW,
            WS_EX_TRANSPARENT,
            WS_EX_LAYERED,
            WS_EX_TOPMOST,
        ] {
            assert_eq!(style & flag.0, flag.0, "{flag:?}");
        }
        assert_ne!(unsafe { GetForegroundWindow() }, popup);
        hide();
        assert!(!visible(popup));
    });
}

#[test]
fn a_hidden_pending_indicator_never_comes_back() {
    on_ui_thread(|| {
        let work = demo::work_areas()[0];
        let caret = caret_on(work, 60, 60, 20);
        assert!(show_pending(Anchor { caret }, None));
        hide();
        let state = snapshot().unwrap();
        assert!(!state.dots && !visible(state.popup));
        // Timer messages that were already queued must not show it again.
        pump(Duration::from_millis(200));
        assert!(!visible(snapshot().unwrap().popup));
        // Without capture extras the dots still show, limited by the work area only.
        assert!(show_pending(Anchor { caret }, None));
        assert!(visible(snapshot().unwrap().popup));
        assert!(show_suggestion(Anchor { caret }, "text", None));
        hide();
        pump(Duration::from_millis(100));
        assert!(!visible(snapshot().unwrap().popup));
    });
}

#[test]
fn nothing_is_shown_off_the_work_area_or_without_room() {
    on_ui_thread(|| {
        let work = demo::work_areas()[0];
        let caret = caret_on(work, 60, 60, 20);
        assert!(show_pending(Anchor { caret }, None));
        let far = Rect {
            x: -1_000_000,
            y: -1_000_000,
            width: 1,
            height: 20,
        };
        assert!(!show_pending(Anchor { caret: far }, None));
        assert!(!visible(snapshot().unwrap().popup));
        assert!(!show_suggestion(Anchor { caret: far }, "text", None));
        let mut no_room = extras_for(caret);
        no_room.field_right = caret.x;
        assert!(!show_suggestion(Anchor { caret }, "text", Some(&no_room)));
        let state = snapshot().unwrap();
        assert!(!visible(state.popup));
        let flat = Rect { height: 0, ..caret };
        assert!(!show_pending(Anchor { caret: flat }, None));
    });
}

#[test]
fn notifications_are_clickable_never_activated_and_replace_each_other() {
    on_ui_thread(|| {
        let strings = Strings::for_language(Language::Japanese);
        assert!(notification::show(
            Popup::CreditsExhausted,
            &strings.credits_exhausted
        ));
        let (window, shown) = notification::snapshot().expect("the notification exists");
        assert!(shown && visible(window));
        let style = ex_style(window);
        assert_eq!(style & WS_EX_TRANSPARENT.0, 0, "it must stay clickable");
        for flag in [
            WS_EX_NOACTIVATE,
            WS_EX_TOOLWINDOW,
            WS_EX_TOPMOST,
            WS_EX_LAYERED,
        ] {
            assert_eq!(style & flag.0, flag.0, "{flag:?}");
        }
        assert_ne!(unsafe { GetForegroundWindow() }, window);
        let first = window_bounds(window).unwrap();

        assert!(notification::show(
            Popup::RateLimited,
            "A different, much longer notification text\nline two"
        ));
        let (again, shown) = notification::snapshot().unwrap();
        assert_eq!(again, window);
        assert!(shown && visible(window));
        let second = window_bounds(window).unwrap();
        assert_ne!(first.width, second.width);
        // Both sit in the same corner of the primary monitor's work area.
        assert!(
            first.x + first.width == second.x + second.width || first.x == second.x,
            "{first:?} {second:?}"
        );
        pump(Duration::from_millis(600));
        notification::hide();
        assert!(!visible(window));
        assert_eq!(
            notification::snapshot().map(|(_, shown)| shown),
            Some(false)
        );
    });
}
