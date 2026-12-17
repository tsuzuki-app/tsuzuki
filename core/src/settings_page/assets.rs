//! The files of the first-run guide, built into the program from `ui/settings/`, so that nothing
//! is read from disk at run time and the page cannot be swapped for another one.

/// The address of the page. WebView2 serves a custom protocol named `tsuzuki` at this host.
pub const ORIGIN: &str = "http://tsuzuki.localhost";

/// The page, then its other files: path, content type, and content.
const FILES: [(&str, &str, &str); 12] = [
    (
        "/style.css",
        "text/css; charset=utf-8",
        include_str!("../../../ui/settings/style.css"),
    ),
    (
        "/strings.en.js",
        "text/javascript; charset=utf-8",
        include_str!("../../../ui/settings/strings.en.js"),
    ),
    (
        "/strings.ja.js",
        "text/javascript; charset=utf-8",
        include_str!("../../../ui/settings/strings.ja.js"),
    ),
    (
        "/strings.zh-Hans.js",
        "text/javascript; charset=utf-8",
        include_str!("../../../ui/settings/strings.zh-Hans.js"),
    ),
    (
        "/strings.zh-Hant.js",
        "text/javascript; charset=utf-8",
        include_str!("../../../ui/settings/strings.zh-Hant.js"),
    ),
    (
        "/strings.ko.js",
        "text/javascript; charset=utf-8",
        include_str!("../../../ui/settings/strings.ko.js"),
    ),
    (
        "/strings.es.js",
        "text/javascript; charset=utf-8",
        include_str!("../../../ui/settings/strings.es.js"),
    ),
    (
        "/strings.fr.js",
        "text/javascript; charset=utf-8",
        include_str!("../../../ui/settings/strings.fr.js"),
    ),
    (
        "/strings.de.js",
        "text/javascript; charset=utf-8",
        include_str!("../../../ui/settings/strings.de.js"),
    ),
    (
        "/common.js",
        "text/javascript; charset=utf-8",
        include_str!("../../../ui/settings/common.js"),
    ),
    (
        "/welcome.html",
        "text/html; charset=utf-8",
        include_str!("../../../ui/settings/welcome.html"),
    ),
    (
        "/welcome.js",
        "text/javascript; charset=utf-8",
        include_str!("../../../ui/settings/welcome.js"),
    ),
];

/// The content type and content for a request path, or None. The query and fragment are ignored.
pub fn asset(path: &str) -> Option<(&'static str, &'static str)> {
    let path = path.split(['?', '#']).next().unwrap_or_default();
    let path = if path.is_empty() || path == "/" {
        "/welcome.html"
    } else {
        path
    };
    FILES
        .iter()
        .find(|(name, _, _)| *name == path)
        .map(|(_, content_type, content)| (*content_type, *content))
}

/// What the page may do: load its own files, run its own scripts, and talk to the shell. It makes
/// no network requests.
pub const CONTENT_SECURITY_POLICY: &str =
    "default-src 'none'; script-src 'self'; style-src 'self'; img-src 'self' data:; \
     base-uri 'none'; form-action 'none'; frame-ancestors 'none'";

/// Whether a navigation stays on the page's own address.
pub fn is_own_address(url: &str) -> bool {
    url == ORIGIN
        || url
            .strip_prefix(ORIGIN)
            .is_some_and(|rest| rest.starts_with(['/', '?', '#']))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Language;

    #[test]
    fn serves_each_file_and_the_page_for_the_root() {
        for (path, content_type) in [
            ("/style.css", "text/css"),
            ("/strings.en.js", "text/javascript"),
            ("/strings.zh-Hant.js", "text/javascript"),
            ("/strings.de.js", "text/javascript"),
            ("/common.js", "text/javascript"),
            ("/welcome.html", "text/html"),
            ("/welcome.js", "text/javascript"),
        ] {
            let (found, content) = asset(path).unwrap_or_else(|| panic!("{path} is served"));
            assert!(found.starts_with(content_type), "{path}");
            assert!(!content.trim().is_empty(), "{path}");
        }
        assert_eq!(asset("/"), asset("/welcome.html"));
        assert_eq!(asset(""), asset("/welcome.html"));
        assert_eq!(asset("/welcome.js?v=2#top"), asset("/welcome.js"));
    }

    #[test]
    fn refuses_anything_else() {
        for path in [
            "/missing.js",
            "/../index.html",
            "/%2e%2e/index.html",
            "/index.html/",
            "index.html",
            "/app.js",
            "/index.html",
            "/App.js",
        ] {
            assert!(asset(path).is_none(), "{path}");
        }
    }

    #[test]
    fn each_page_uses_only_files_that_are_served() {
        for (page, scripts) in [("/welcome.html", ["common.js", "welcome.js"])] {
            let (_, html) = asset(page).unwrap();
            let languages = Language::ALL.map(|language| format!("strings.{}.js", language.key()));
            for reference in
                languages
                    .iter()
                    .map(String::as_str)
                    .chain(["style.css", scripts[0], scripts[1]])
            {
                assert!(html.contains(reference), "{page} uses {reference}");
                assert!(asset(&format!("/{reference}")).is_some());
            }
            // No inline script or style, which the content security policy would block, and no
            // address outside the page.
            assert!(!html.contains("<script>"), "{page}");
            assert!(!html.contains("style=\""), "{page}");
            assert!(
                !html.contains("http://") && !html.contains("https://"),
                "{page}"
            );
        }
    }

    #[test]
    fn the_scripts_talk_only_to_the_shell() {
        for path in ["/common.js", "/welcome.js"] {
            let (_, script) = asset(path).unwrap();
            for forbidden in [
                "fetch(",
                "XMLHttpRequest",
                "WebSocket",
                "eval(",
                "innerHTML",
            ] {
                assert!(!script.contains(forbidden), "{path} has {forbidden}");
            }
        }
        let (_, common) = asset("/common.js").unwrap();
        assert!(common.contains("window.ipc.postMessage"));
    }

    /// The text keys of a language file: the names at the start of each line of the table.
    fn keys_and_values(language: Language) -> Vec<(String, String)> {
        let (_, source) = asset(&format!("/strings.{}.js", language.key())).unwrap();
        source
            .lines()
            .filter(|line| line.starts_with("  "))
            .filter_map(|line| {
                let (key, value) = line.trim().split_once(": ")?;
                Some((key.to_owned(), value.to_owned()))
            })
            .collect()
    }

    fn placeholders(text: &str) -> Vec<String> {
        let mut found: Vec<String> = text
            .split('{')
            .skip(1)
            .filter_map(|rest| rest.split_once('}').map(|(name, _)| name.to_owned()))
            .collect();
        found.sort();
        found
    }

    #[test]
    fn every_language_has_the_same_text_keys_and_placeholders() {
        let english = keys_and_values(Language::English);
        assert!(english.len() > 100);
        for language in Language::ALL {
            let table = keys_and_values(language);
            assert_eq!(table.len(), english.len(), "{}", language.key());
            for ((key, value), (english_key, english_value)) in table.iter().zip(&english) {
                assert_eq!(
                    key,
                    english_key,
                    "{}: same keys, same order",
                    language.key()
                );
                assert!(value.len() > 2, "{}: {key} is empty", language.key());
                assert_eq!(
                    placeholders(value),
                    placeholders(english_value),
                    "{}: {key}",
                    language.key()
                );
                // Line breaks in a text are written as a backslash and n; they must survive translation.
                assert_eq!(
                    value.matches(r"\n").count(),
                    english_value.matches(r"\n").count(),
                    "{}: {key}",
                    language.key()
                );
            }
        }
    }

    /// The numbers in a text, reading a separator between groups of three digits (`1,000`,
    /// `1.000`, `1 000`) as part of the number.
    fn numbers(text: &str) -> Vec<usize> {
        let characters: Vec<char> = text.chars().collect();
        let mut found = Vec::new();
        let mut index = 0;
        while index < characters.len() {
            if !characters[index].is_ascii_digit() {
                index += 1;
                continue;
            }
            let mut digits = String::new();
            while index < characters.len() {
                let character = characters[index];
                let groups = matches!(character, ',' | '.' | ' ' | '\u{a0}' | '\u{202f}')
                    && !digits.is_empty()
                    && characters.get(index + 1..index + 4).is_some_and(|next| {
                        next.iter().all(|digit| digit.is_ascii_digit())
                            && !characters.get(index + 4).is_some_and(char::is_ascii_digit)
                    });
                if character.is_ascii_digit() {
                    digits.push(character);
                } else if !groups {
                    break;
                }
                index += 1;
            }
            found.extend(digits.parse::<usize>());
        }
        found
    }

    #[test]
    fn the_memory_prompt_asks_for_about_half_of_what_the_language_reads() {
        for language in Language::ALL {
            let table = keys_and_values(language);
            let prompt = &table
                .iter()
                .find(|(key, _)| key == "memoryPrompt")
                .unwrap()
                .1;
            // The AI writes the memory in the language of the prompt.
            let half = language.memory_limit_utf16() / 2;
            assert!(
                numbers(prompt)
                    .iter()
                    .any(|number| (half - 100..=half).contains(number)),
                "{}: the prompt should ask for about {half} characters: {prompt}",
                language.key()
            );
        }
    }

    #[test]
    fn the_pages_do_not_set_sharing_consent_or_offer_a_memory_switch() {
        let (_, welcome) = asset("/welcome.js").unwrap();
        assert!(!welcome.contains("share_consent"));
        assert!(welcome.contains("welcomed"));
        // There is no separate switch for the memory: an empty memory is not sent, a written one is.
        for path in ["/welcome.html", "/welcome.js"] {
            let (_, source) = asset(path).unwrap();
            assert!(!source.to_lowercase().contains("personaliz"), "{path}");
        }
    }

    #[test]
    fn every_text_key_the_pages_use_exists_in_every_language() {
        for path in ["/welcome.html"] {
            let (_, html) = asset(path).unwrap();
            for attribute in ["data-i18n=\"", "data-i18n-placeholder=\""] {
                for key in html
                    .split(attribute)
                    .skip(1)
                    .filter_map(|rest| rest.split('"').next())
                {
                    for language in Language::ALL {
                        assert!(
                            keys_and_values(language)
                                .iter()
                                .any(|(name, _)| name == key),
                            "{path}: {key} in {}",
                            language.key()
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn only_the_pages_own_address_is_navigated_to() {
        assert!(is_own_address("http://tsuzuki.localhost/"));
        assert!(is_own_address("http://tsuzuki.localhost"));
        assert!(is_own_address("http://tsuzuki.localhost/index.html?x=1"));
        for url in [
            "https://tsuzuki.localhost/",
            "http://tsuzuki.localhost.evil.example/",
            "http://tsuzuki.localhostx/",
            "http://example.com/",
            "about:blank",
            "file:///C:/Windows/win.ini",
            "",
        ] {
            assert!(!is_own_address(url), "{url}");
        }
    }
}
