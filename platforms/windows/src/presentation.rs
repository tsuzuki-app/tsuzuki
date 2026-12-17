//! How the shell presents the core's notices: notification popups for what the user needs to
//! know, and a check on the tray icon for what the sensitive information filter did. The tray icon shows their
//! effect on the status too (see `tray_status`).

pub use tsuzuki_core::status::{filter_action, fit_units, TOOLTIP_LIMIT};
use tsuzuki_core::Notice;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Popup {
    /// The service refused the request because of its rate limit.
    RateLimited,
    /// The service refused the request because the credit or quota is used up.
    CreditsExhausted,
    /// The ChatGPT sign-in is missing or no longer accepted.
    SignInRequired,
    /// The plan's usage allowance behind the ChatGPT sign-in is used up.
    UsageLimitReached,
    /// The endpoint needs an API key that is not stored.
    ApiKeyMissing,
    /// The service's safety filter stopped the answer.
    ResponseFiltered,
    /// The model declined to answer.
    ResponseRefused,
    /// The answer ended some other abnormal way.
    ResponseStopped,
    /// The answer was normal but gave no usable text.
    NoCandidate,
    /// The service did not answer within the time limit.
    RequestTimedOut,
}

/// The popup that a notice calls for, if any. What the sensitive information filter did has
/// none (see [`filter_action`]).
pub fn popup_for(notice: &Notice) -> Option<Popup> {
    match notice {
        Notice::RateLimited => Some(Popup::RateLimited),
        Notice::CreditsExhausted => Some(Popup::CreditsExhausted),
        Notice::SignInRequired => Some(Popup::SignInRequired),
        Notice::UsageLimitReached => Some(Popup::UsageLimitReached),
        Notice::ApiKeyMissing => Some(Popup::ApiKeyMissing),
        Notice::ResponseFiltered => Some(Popup::ResponseFiltered),
        Notice::ResponseRefused => Some(Popup::ResponseRefused),
        Notice::ResponseStopped => Some(Popup::ResponseStopped),
        Notice::NoCandidate => Some(Popup::NoCandidate),
        Notice::RequestTimedOut => Some(Popup::RequestTimedOut),
        Notice::SensitiveTextProtected
        | Notice::SensitiveImageRedacted
        | Notice::SensitiveTextBlocked
        | Notice::SensitiveImageOmitted
        | Notice::OutputLimitReached
        | Notice::RequestFailed { .. } => None,
    }
}

/// Cuts text to the tooltip limit without splitting a character or a surrogate pair. Line
/// breaks stay; other control characters are dropped.
pub fn fit_tooltip(text: &str) -> String {
    fit_units(text, TOOLTIP_LIMIT)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tray_status::FilterAction;

    #[test]
    fn notices_that_need_the_user_have_a_popup() {
        assert_eq!(
            popup_for(&Notice::SignInRequired),
            Some(Popup::SignInRequired)
        );
        assert_eq!(
            popup_for(&Notice::UsageLimitReached),
            Some(Popup::UsageLimitReached)
        );
        assert_eq!(popup_for(&Notice::RateLimited), Some(Popup::RateLimited));
        assert_eq!(
            popup_for(&Notice::CreditsExhausted),
            Some(Popup::CreditsExhausted)
        );
    }

    #[test]
    fn status_notices_have_no_popup() {
        assert_eq!(popup_for(&Notice::OutputLimitReached), None);
        assert_eq!(popup_for(&Notice::NoCandidate), Some(Popup::NoCandidate));
        assert_eq!(
            popup_for(&Notice::RequestTimedOut),
            Some(Popup::RequestTimedOut)
        );
        assert_eq!(
            popup_for(&Notice::ApiKeyMissing),
            Some(Popup::ApiKeyMissing)
        );
        assert_eq!(
            popup_for(&Notice::ResponseFiltered),
            Some(Popup::ResponseFiltered)
        );
        assert_eq!(
            popup_for(&Notice::ResponseRefused),
            Some(Popup::ResponseRefused)
        );
        assert_eq!(
            popup_for(&Notice::ResponseStopped),
            Some(Popup::ResponseStopped)
        );
        assert_eq!(
            popup_for(&Notice::RequestFailed {
                message: "API HTTP 503".into()
            }),
            None
        );
    }

    #[test]
    fn tooltips_fit_the_tray_limit() {
        let long = "あ".repeat(500);
        assert_eq!(fit_tooltip(&long).encode_utf16().count(), 127);
        // A pair of surrogates is never split.
        let emoji = "😀".repeat(100);
        let fitted = fit_tooltip(&emoji);
        assert_eq!(fitted.chars().count(), 63);
        assert!(fitted.encode_utf16().count() <= 127);
        assert_eq!(fit_tooltip("a\nb\tc"), "a\nbc");
        assert_eq!(fit_units("abcdef", 3), "abc");
    }

    #[test]
    fn the_filter_has_a_badge_instead_of_a_popup() {
        for (notice, action) in [
            (Notice::SensitiveTextProtected, FilterAction::Masked),
            (Notice::SensitiveImageRedacted, FilterAction::Masked),
            (Notice::SensitiveTextBlocked, FilterAction::NotSent),
            (Notice::SensitiveImageOmitted, FilterAction::ImageNotSent),
        ] {
            assert_eq!(filter_action(&notice), Some(action), "{notice:?}");
            assert_eq!(popup_for(&notice), None, "{notice:?}");
        }
        assert_eq!(filter_action(&Notice::RateLimited), None);
    }
}
