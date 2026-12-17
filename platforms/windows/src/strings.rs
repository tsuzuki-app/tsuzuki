//! Interface text for the menu and notifications, from the core's locale data
//! (`core/locales/<language>/strings.json`).

use crate::language::Language;
use windows::Win32::Globalization::GetUserDefaultUILanguage;

#[derive(Clone, Debug)]
pub struct Strings {
    pub pause: String,
    pub resume: String,
    /// The title of the first-run guide window.
    pub welcome: String,
    pub quit: String,
    /// The menu line that shows the app's version; `{version}` stands for the number.
    pub version: String,
    pub report_problem: String,
    pub rate_limited: String,
    pub credits_exhausted: String,
    pub sign_in_required: String,
    pub usage_limit_reached: String,
    pub api_key_missing: String,
    pub response_filtered: String,
    pub response_refused: String,
    pub response_stopped: String,
    pub no_candidate: String,
    pub request_timed_out: String,
}

impl Strings {
    /// The Windows display language, narrowed to the ones this program has text for.
    pub fn current_language() -> Language {
        crate::language::from_langid(unsafe { GetUserDefaultUILanguage() })
    }

    /// The strings for the Windows display language.
    pub fn current() -> Self {
        Self::for_language(Self::current_language())
    }

    pub fn for_language(language: Language) -> Self {
        let text = |key: &str| language.text(key);
        Self {
            pause: text("pause"),
            resume: text("resume"),
            welcome: text("welcome"),
            quit: text("quit"),
            version: text("version"),
            report_problem: text("reportProblem"),
            rate_limited: text("rateLimited"),
            credits_exhausted: text("creditsExhausted"),
            sign_in_required: text("signInRequired"),
            usage_limit_reached: text("usageLimitReached"),
            api_key_missing: text("apiKeyMissing"),
            response_filtered: text("responseFiltered"),
            response_refused: text("responseRefused"),
            response_stopped: text("responseStopped"),
            no_candidate: text("noCandidate"),
            request_timed_out: text("requestTimedOut"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_language_has_every_string() {
        for language in Language::ALL {
            let strings = Strings::for_language(language);
            for text in [
                &strings.pause,
                &strings.resume,
                &strings.welcome,
                &strings.quit,
                &strings.version,
                &strings.report_problem,
                &strings.rate_limited,
                &strings.credits_exhausted,
                &strings.sign_in_required,
                &strings.usage_limit_reached,
                &strings.api_key_missing,
                &strings.response_filtered,
                &strings.response_refused,
                &strings.response_stopped,
                &strings.no_candidate,
                &strings.request_timed_out,
            ] {
                assert!(!text.is_empty(), "{language:?}");
            }
        }
        assert_eq!(
            Strings::for_language(Language::Japanese).pause,
            "補完を一時停止"
        );
        assert_eq!(
            Strings::for_language(Language::English).quit,
            "Exit Tsuzuki"
        );
    }
}
