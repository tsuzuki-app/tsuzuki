//! What the tray icon says about the app (the rules are in `tsuzuki_core::status`, which the
//! macOS shell uses too) and whether the taskbar is light or dark. No Windows types, so that the
//! rules are tested on every platform.

pub use tsuzuki_core::status::{
    first_line, FilterAction, HeldBack, MaskBadge, Tracker, TrayStatus, TrayTexts, MASK_BADGE,
};

/// Whether the taskbar is light, from the values under
/// `HKCU\Software\Microsoft\Windows\CurrentVersion\Themes\Personalize`: `SystemUsesLightTheme`
/// (1 for a light taskbar) and `ColorPrevalence` (1 when the taskbar takes the accent color), and
/// the accent color itself (`AccentColorMenu` under `...\Explorer\Accent`, as `0xAABBGGRR`). A
/// missing value counts as the Windows 11 default, a dark taskbar.
pub fn light_taskbar(
    uses_light_theme: Option<u32>,
    color_prevalence: Option<u32>,
    accent: Option<u32>,
) -> bool {
    if color_prevalence == Some(1) {
        if let Some(accent) = accent {
            let channel = |shift: u32| f64::from((accent >> shift) & 0xFF);
            // Relative luminance, roughly; above the middle, black reads better than white.
            let luma = 0.2126 * channel(0) + 0.7152 * channel(8) + 0.0722 * channel(16);
            return luma > 140.0;
        }
    }
    uses_light_theme == Some(1)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::presentation::TOOLTIP_LIMIT;
    use std::time::{Duration, Instant};
    use tsuzuki_core::Notice;

    fn texts() -> TrayTexts {
        TrayTexts {
            active: "on".into(),
            waiting_for_key: "type".into(),
            waiting_for_field: "focus a field".into(),
            waiting_for_prediction: "waiting for completion".into(),
            prediction_skipped: "completion skipped".into(),
            paused: "paused".into(),
            sign_in: "sign in".into(),
            usage_limit: "usage".into(),
            credits: "credits".into(),
            api_key: "key".into(),
            rate_limited: "rate".into(),
            request_failed: "failed".into(),
            masked: "masked".into(),
            not_sent: "not sent".into(),
            image_not_sent: "image not sent".into(),
            password_manager: "password manager".into(),
            private_window: "private window".into(),
            password_field: "password field".into(),
            sensitive_site: "sensitive site".into(),
        }
    }

    fn failed() -> Notice {
        Notice::RequestFailed {
            message: "HTTP 503".into(),
        }
    }

    #[test]
    fn input_status_respects_focus_mouse_and_manual_pause() {
        let mut tracker = Tracker::new(false);
        tracker.focus_changed();
        let previous_focus = tracker.focus_revision();
        tracker.focus_changed();
        tracker.set_field_focused(previous_focus, true);
        assert_eq!(tracker.status(), TrayStatus::WaitingForField);
        assert_eq!(tracker.tooltip(&texts()), "Tsuzuki — focus a field");
        tracker.set_field_focused(tracker.focus_revision(), true);
        assert_eq!(tracker.status(), TrayStatus::WaitingForKey);
        assert_eq!(tracker.tooltip(&texts()), "Tsuzuki — type");
        tracker.set_keyboard_last(true);
        assert_eq!(tracker.status(), TrayStatus::Active);
        tracker.set_keyboard_last(false);
        assert_eq!(tracker.status(), TrayStatus::WaitingForKey);
        tracker.set_paused(true);
        tracker.set_keyboard_last(true);
        assert_eq!(tracker.status(), TrayStatus::Paused);
        assert_eq!(TrayStatus::Paused.dot_colors(), [0xD4B000; 3]);
        assert_eq!(TrayStatus::WaitingForKey.dot_colors(), [0x8A8F98; 3]);
        assert_eq!(TrayStatus::WaitingForField.dot_colors(), [0x8A8F98; 3]);
    }

    #[test]
    fn privacy_holds_name_their_reason_until_the_focus_moves() {
        let mut tracker = Tracker::new(false);
        tracker.focus_changed();
        let revision = tracker.focus_revision();
        tracker.set_field_focused(revision, false);
        tracker.set_held_back(revision, Some(HeldBack::PrivateWindow));
        assert_eq!(tracker.status(), TrayStatus::WaitingForField);
        assert_eq!(tracker.held_back(), Some(HeldBack::PrivateWindow));
        assert_eq!(tracker.tooltip(&texts()), "Tsuzuki — private window");
        tracker.set_held_back(revision, Some(HeldBack::PasswordManager));
        assert_eq!(tracker.tooltip(&texts()), "Tsuzuki — password manager");
        tracker.set_held_back(revision, Some(HeldBack::PasswordField));
        assert_eq!(tracker.tooltip(&texts()), "Tsuzuki — password field");
        tracker.set_held_back(revision, Some(HeldBack::SensitiveSite));
        assert_eq!(tracker.tooltip(&texts()), "Tsuzuki — sensitive site");
        tracker.set_paused(true);
        assert_eq!(tracker.tooltip(&texts()), "Tsuzuki — paused");
        tracker.set_paused(false);
        // A stale probe does not hold back the next focus.
        tracker.focus_changed();
        tracker.set_held_back(revision, Some(HeldBack::PrivateWindow));
        assert_eq!(tracker.held_back(), None);
        assert_eq!(tracker.tooltip(&texts()), "Tsuzuki — focus a field");
    }

    #[test]
    fn prediction_stays_gray_until_eligible_input_schedules_a_request() {
        let mut tracker = Tracker::new(false);
        tracker.prediction_checking();
        assert_eq!(tracker.status(), TrayStatus::WaitingForPrediction);
        assert_eq!(tracker.status().dot_colors(), [0x8A8F98; 3]);
        assert_eq!(
            tracker.tooltip(&texts()),
            "Tsuzuki — waiting for completion"
        );
        tracker.prediction_skipped();
        assert_eq!(tracker.status(), TrayStatus::PredictionSkipped);
        assert_eq!(tracker.status().dot_colors(), [0x8A8F98; 3]);
        assert_eq!(tracker.tooltip(&texts()), "Tsuzuki — completion skipped");
        tracker.prediction_checking();
        assert_eq!(tracker.status(), TrayStatus::PredictionSkipped);
        tracker.prediction_scheduled();
        assert_eq!(tracker.status(), TrayStatus::Active);
        tracker.prediction_started();
        assert_eq!(tracker.status(), TrayStatus::Active);
    }

    #[test]
    fn scheduled_prediction_confirms_focus_even_if_the_tray_probe_missed_it() {
        let mut tracker = Tracker::new(false);
        tracker.focus_changed();
        let revision = tracker.focus_revision();
        tracker.set_keyboard_last(true);
        tracker.set_field_focused(revision, false);
        assert_eq!(tracker.status(), TrayStatus::WaitingForField);

        tracker.prediction_scheduled();
        tracker.set_field_focused(revision, false);
        tracker.prediction_started();
        assert_eq!(tracker.status(), TrayStatus::Active);
        assert_eq!(tracker.tooltip(&texts()), "Tsuzuki — on");

        tracker.focus_changed();
        tracker.set_field_focused(revision, true);
        assert_eq!(tracker.status(), TrayStatus::WaitingForField);
    }

    #[test]
    fn a_new_tracker_is_active_or_paused() {
        assert_eq!(Tracker::new(false).status(), TrayStatus::Active);
        assert_eq!(Tracker::new(true).status(), TrayStatus::Paused);
        assert_eq!(Tracker::new(false).tooltip(&texts()), "Tsuzuki — on");
        assert_eq!(Tracker::new(true).tooltip(&texts()), "Tsuzuki — paused");
    }

    #[test]
    fn persistent_problems_show_at_once_and_clear_on_success() {
        for (notice, text) in [
            (Notice::SignInRequired, "sign in"),
            (Notice::UsageLimitReached, "usage"),
            (Notice::CreditsExhausted, "credits"),
            (Notice::ApiKeyMissing, "key"),
        ] {
            let mut tracker = Tracker::new(false);
            tracker.notice(&notice);
            assert_eq!(tracker.status(), TrayStatus::Error);
            assert_eq!(tracker.tooltip(&texts()), format!("Tsuzuki — {text}"));
            tracker.succeeded();
            assert_eq!(tracker.status(), TrayStatus::Active);
        }
    }

    #[test]
    fn verified_chatgpt_inference_clears_the_sign_in_error() {
        let mut tracker = Tracker::new(false);
        tracker.notice(&Notice::SignInRequired);
        assert_eq!(tracker.status(), TrayStatus::Error);
        tracker.chatgpt_verified();
        assert_eq!(tracker.status(), TrayStatus::Active);
        assert_eq!(tracker.tooltip(&texts()), "Tsuzuki — on");

        tracker.notice(&Notice::ApiKeyMissing);
        tracker.chatgpt_verified();
        assert_eq!(tracker.tooltip(&texts()), "Tsuzuki — key");
    }

    #[test]
    fn a_successful_connection_check_clears_any_shown_problem() {
        for notice in [
            Notice::SignInRequired,
            Notice::UsageLimitReached,
            Notice::CreditsExhausted,
            Notice::ApiKeyMissing,
        ] {
            let mut tracker = Tracker::new(false);
            tracker.notice(&notice);
            assert_eq!(tracker.status(), TrayStatus::Error);
            tracker.connection_verified();
            assert_eq!(tracker.status(), TrayStatus::Active);
            assert_eq!(tracker.tooltip(&texts()), "Tsuzuki — on");
        }
        // Failures that had not yet turned the icon red start counting again.
        let mut tracker = Tracker::new(false);
        tracker.notice(&failed());
        tracker.connection_verified();
        tracker.notice(&failed());
        assert_eq!(tracker.status(), TrayStatus::Active);
    }

    #[test]
    fn one_transient_failure_does_not_flip_the_icon() {
        let mut tracker = Tracker::new(false);
        tracker.notice(&Notice::RateLimited);
        assert_eq!(tracker.status(), TrayStatus::Active);
        tracker.succeeded();
        tracker.notice(&failed());
        assert_eq!(tracker.status(), TrayStatus::Active);
        // A success in between starts the count again.
        tracker.succeeded();
        tracker.notice(&failed());
        assert_eq!(tracker.status(), TrayStatus::Active);
    }

    #[test]
    fn two_transient_failures_in_a_row_show_the_last_one() {
        let mut tracker = Tracker::new(false);
        tracker.notice(&Notice::RateLimited);
        tracker.notice(&failed());
        assert_eq!(tracker.status(), TrayStatus::Error);
        assert_eq!(tracker.tooltip(&texts()), "Tsuzuki — failed: HTTP 503");
        // An answer without a candidate still proves that the service works.
        tracker.notice(&Notice::NoCandidate);
        assert_eq!(tracker.status(), TrayStatus::Active);
    }

    #[test]
    fn a_shown_problem_stays_through_one_transient_failure() {
        let mut tracker = Tracker::new(false);
        tracker.notice(&Notice::SignInRequired);
        tracker.notice(&failed());
        assert_eq!(tracker.tooltip(&texts()), "Tsuzuki — sign in");
    }

    #[test]
    fn a_pause_wins_over_an_error_and_the_error_returns_after_resume() {
        let mut tracker = Tracker::new(false);
        tracker.notice(&Notice::SignInRequired);
        tracker.set_paused(true);
        assert_eq!(tracker.status(), TrayStatus::Paused);
        assert_eq!(tracker.tooltip(&texts()), "Tsuzuki — paused");
        tracker.set_paused(false);
        assert_eq!(tracker.status(), TrayStatus::Error);
    }

    #[test]
    fn sensitive_notices_change_nothing() {
        let mut tracker = Tracker::new(false);
        tracker.notice(&Notice::SignInRequired);
        tracker.notice(&Notice::SensitiveTextProtected);
        assert_eq!(tracker.status(), TrayStatus::Error);
        let mut tracker = Tracker::new(false);
        tracker.notice(&Notice::SensitiveImageOmitted);
        assert_eq!(tracker.status(), TrayStatus::Active);
    }

    #[test]
    fn the_colors_differ_by_status() {
        let active = TrayStatus::Active.dot_colors();
        assert_ne!(active, TrayStatus::Paused.dot_colors());
        assert_ne!(active, TrayStatus::Error.dot_colors());
        assert_eq!(TrayStatus::Error.dot_colors(), [0xE34B4B; 3]);
        assert_ne!(
            TrayStatus::Paused.dot_colors(),
            TrayStatus::Error.dot_colors()
        );
    }

    #[test]
    fn the_first_line_names_the_problem() {
        assert_eq!(first_line("A\nB"), "A");
        assert_eq!(first_line(""), "");
    }

    #[test]
    fn masking_adds_a_tooltip_line_without_changing_the_status() {
        let mut tracker = Tracker::new(false);
        tracker.filtered("09:41", FilterAction::Masked);
        assert_eq!(tracker.status(), TrayStatus::Active);
        assert_eq!(tracker.tooltip(&texts()), "Tsuzuki — on\n09:41 masked");
        tracker.set_paused(true);
        assert_eq!(tracker.status(), TrayStatus::Paused);
        assert_eq!(tracker.tooltip(&texts()), "Tsuzuki — paused\n09:41 masked");
        // The latest masking replaces the earlier one, and a success keeps it.
        tracker.set_paused(false);
        tracker.filtered("09:42", FilterAction::Masked);
        tracker.succeeded();
        assert_eq!(tracker.tooltip(&texts()), "Tsuzuki — on\n09:42 masked");
    }

    #[test]
    fn a_stopped_request_adds_its_own_tooltip_line_without_changing_the_status() {
        let mut tracker = Tracker::new(false);
        tracker.filtered("09:41", FilterAction::Masked);
        tracker.filtered("09:43", FilterAction::NotSent);
        assert_eq!(tracker.status(), TrayStatus::Active);
        assert_eq!(tracker.tooltip(&texts()), "Tsuzuki — on\n09:43 not sent");
        tracker.filtered("09:44", FilterAction::ImageNotSent);
        assert_eq!(
            tracker.tooltip(&texts()),
            "Tsuzuki — on\n09:44 image not sent"
        );
        // A later masking replaces it.
        tracker.filtered("09:45", FilterAction::Masked);
        assert_eq!(tracker.tooltip(&texts()), "Tsuzuki — on\n09:45 masked");
    }

    #[test]
    fn a_long_state_gives_way_to_the_masking_line() {
        let mut tracker = Tracker::new(false);
        let long = Notice::RequestFailed {
            message: format!("HTTP 500\n{}", "x".repeat(300)),
        };
        tracker.notice(&long);
        tracker.notice(&long);
        tracker.filtered("23:59", FilterAction::Masked);
        let tooltip = tracker.tooltip(&texts());
        assert!(tooltip.encode_utf16().count() <= TOOLTIP_LIMIT, "{tooltip}");
        assert!(
            tooltip.starts_with("Tsuzuki — failed: HTTP 500 xxx"),
            "{tooltip}"
        );
        assert!(tooltip.ends_with("\n23:59 masked"), "{tooltip}");
        assert_eq!(tooltip.lines().count(), 2);
    }

    #[test]
    fn the_mask_badge_lasts_five_seconds_from_the_latest_masking() {
        let start = Instant::now();
        let at = |ms: u64| start + Duration::from_millis(ms);
        let mut badge = MaskBadge::default();
        assert!(!badge.shown());
        assert_eq!(badge.remaining(start), None);
        badge.show(at(0));
        assert!(badge.shown());
        assert_eq!(badge.remaining(at(1000)), Some(Duration::from_millis(4000)));
        // A second masking while shown starts the five seconds again.
        badge.show(at(3000));
        assert!(!badge.expire(at(5000)));
        assert!(badge.shown());
        assert!(!badge.expire(at(7999)));
        assert!(badge.expire(at(8000)));
        assert!(!badge.shown());
        assert!(!badge.expire(at(9000)));
    }

    #[test]
    fn the_mask_badge_is_independent_of_the_status() {
        let start = Instant::now();
        let mut tracker = Tracker::new(false);
        let mut badge = MaskBadge::default();
        badge.show(start);
        tracker.filtered("10:00", FilterAction::Masked);
        // Mouse use, typing, and pausing change the dots but not the badge.
        tracker.set_keyboard_last(false);
        assert_eq!(tracker.status(), TrayStatus::WaitingForKey);
        tracker.set_keyboard_last(true);
        tracker.set_paused(true);
        assert_eq!(tracker.status(), TrayStatus::Paused);
        tracker.set_paused(false);
        assert_eq!(tracker.status(), TrayStatus::Active);
        assert!(badge.shown());
        // When the time is up, only the badge goes; the status and the tooltip line stay.
        assert!(badge.expire(start + MASK_BADGE));
        assert_eq!(tracker.status(), TrayStatus::Active);
        assert_eq!(tracker.tooltip(&texts()), "Tsuzuki — on\n10:00 masked");
    }

    #[test]
    fn the_taskbar_color_follows_the_theme_or_the_accent() {
        assert!(light_taskbar(Some(1), None, None));
        assert!(!light_taskbar(Some(0), None, None));
        assert!(!light_taskbar(None, None, None));
        // An accent-colored taskbar goes by the accent's brightness.
        assert!(!light_taskbar(Some(1), Some(1), Some(0xFF80_3000)));
        assert!(light_taskbar(Some(0), Some(1), Some(0xFFA0_E0F0)));
        // Without the accent color, the theme decides.
        assert!(light_taskbar(Some(1), Some(1), None));
        // A taskbar without the accent color ignores it.
        assert!(light_taskbar(Some(1), Some(0), Some(0xFF00_0000)));
    }
}
