//! Languages the program has locale data for: interface text and the keywords of the
//! sensitive-information filter. The data lives in `core/locales/<key>/`.

use std::collections::HashMap;
use std::sync::LazyLock;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Language {
    English,
    Japanese,
    SimplifiedChinese,
    TraditionalChinese,
    Korean,
    Spanish,
    French,
    German,
}

macro_rules! locale_file {
    ($key:literal, $file:literal) => {
        include_str!(concat!("../locales/", $key, "/", $file))
    };
}

impl Language {
    /// Every supported language; English comes first and is the fallback.
    pub const ALL: [Language; 8] = [
        Self::English,
        Self::Japanese,
        Self::SimplifiedChinese,
        Self::TraditionalChinese,
        Self::Korean,
        Self::Spanish,
        Self::French,
        Self::German,
    ];

    /// The folder name under `core/locales`, which is also the language's script-aware tag.
    pub fn key(self) -> &'static str {
        match self {
            Self::English => "en",
            Self::Japanese => "ja",
            Self::SimplifiedChinese => "zh-Hans",
            Self::TraditionalChinese => "zh-Hant",
            Self::Korean => "ko",
            Self::Spanish => "es",
            Self::French => "fr",
            Self::German => "de",
        }
    }

    /// Reads a BCP 47 tag such as `ja-JP`, `zh-TW` or `zh-Hant-HK`. Unsupported languages use
    /// English. Chinese is Traditional for a Traditional script, Taiwan, Hong Kong or Macao.
    pub fn from_tag(tag: &str) -> Self {
        let lowered = tag.trim().replace('_', "-").to_ascii_lowercase();
        let mut parts = lowered.split('-');
        match parts.next().unwrap_or("") {
            "ja" => Self::Japanese,
            "ko" => Self::Korean,
            "es" => Self::Spanish,
            "fr" => Self::French,
            "de" => Self::German,
            "zh" => {
                let traditional = parts.any(|part| matches!(part, "hant" | "tw" | "hk" | "mo"));
                if traditional {
                    Self::TraditionalChinese
                } else {
                    Self::SimplifiedChinese
                }
            }
            _ => Self::English,
        }
    }

    /// The address of the feedback form in this language, with the app's version filled in.
    /// The locale text holds the form's pre-filled link with `{version}` where the version goes.
    pub fn feedback_url(self, version: &str) -> String {
        let encoded: String = version
            .bytes()
            .map(|byte| match byte {
                b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                    char::from(byte).to_string()
                }
                _ => format!("%{byte:02X}"),
            })
            .collect();
        self.text("feedbackUrl").replace("{version}", &encoded)
    }

    fn strings_source(self) -> &'static str {
        match self {
            Self::English => locale_file!("en", "strings.json"),
            Self::Japanese => locale_file!("ja", "strings.json"),
            Self::SimplifiedChinese => locale_file!("zh-Hans", "strings.json"),
            Self::TraditionalChinese => locale_file!("zh-Hant", "strings.json"),
            Self::Korean => locale_file!("ko", "strings.json"),
            Self::Spanish => locale_file!("es", "strings.json"),
            Self::French => locale_file!("fr", "strings.json"),
            Self::German => locale_file!("de", "strings.json"),
        }
    }

    fn keywords_source(self) -> &'static str {
        match self {
            Self::English => locale_file!("en", "keywords.txt"),
            Self::Japanese => locale_file!("ja", "keywords.txt"),
            Self::SimplifiedChinese => locale_file!("zh-Hans", "keywords.txt"),
            Self::TraditionalChinese => locale_file!("zh-Hant", "keywords.txt"),
            Self::Korean => locale_file!("ko", "keywords.txt"),
            Self::Spanish => locale_file!("es", "keywords.txt"),
            Self::French => locale_file!("fr", "keywords.txt"),
            Self::German => locale_file!("de", "keywords.txt"),
        }
    }

    /// The BIP39 word list of this language (2048 words, one per line), if BIP39 defines one.
    pub fn bip39_words(self) -> Option<&'static str> {
        match self {
            Self::English => Some(locale_file!("en", "bip39.txt")),
            Self::Japanese => Some(locale_file!("ja", "bip39.txt")),
            Self::SimplifiedChinese => Some(locale_file!("zh-Hans", "bip39.txt")),
            Self::TraditionalChinese => Some(locale_file!("zh-Hant", "bip39.txt")),
            Self::Korean => Some(locale_file!("ko", "bip39.txt")),
            Self::Spanish => Some(locale_file!("es", "bip39.txt")),
            Self::French => Some(locale_file!("fr", "bip39.txt")),
            // BIP39 has no German word list.
            Self::German => None,
        }
    }

    /// Words that name a secret (such as a password) in this language. The filter treats such
    /// a word followed by `:` or `=` as a marker.
    pub fn secret_keywords(self) -> impl Iterator<Item = &'static str> {
        self.keywords_source()
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
    }

    /// The language a text is written in, judged by script: kana make it Japanese, Hangul
    /// Korean, and Han characters without kana Chinese (Simplified stands for both kinds, which
    /// share every limit). Any other text, including text without letters, is English, which
    /// stands for the Latin-script languages. Used for the limits below, not for the interface.
    pub fn detect(text: &str) -> Self {
        let (mut kana, mut han, mut hangul) = (0usize, 0usize, 0usize);
        for character in text.chars().filter(|character| character.is_alphabetic()) {
            match character {
                '\u{3040}'..='\u{30FF}' | '\u{31F0}'..='\u{31FF}' | '\u{FF66}'..='\u{FF9F}' => {
                    kana += 1
                }
                '\u{4E00}'..='\u{9FFF}' | '\u{3400}'..='\u{4DBF}' | '\u{F900}'..='\u{FAFF}' => {
                    han += 1
                }
                '\u{AC00}'..='\u{D7AF}' | '\u{1100}'..='\u{11FF}' | '\u{3130}'..='\u{318F}' => {
                    hangul += 1
                }
                _ => {}
            }
        }
        if kana > 0 {
            Self::Japanese
        } else if hangul > 0 && hangul >= han {
            Self::Korean
        } else if han > 0 {
            Self::SimplifiedChinese
        } else {
            Self::English
        }
    }

    /// How much of `MEMORY.md` is read, in UTF-16 code units. The same text takes more tokens in
    /// the CJK languages, and every request carries the memory, so they get less.
    pub fn memory_limit_utf16(self) -> usize {
        match self {
            Self::Japanese | Self::SimplifiedChinese | Self::TraditionalChinese => 2000,
            Self::Korean => 2500,
            _ => 4000,
        }
    }

    /// Interface text for `key`, falling back to English and then to the key itself.
    pub fn text(self, key: &str) -> String {
        let lookup = |language: Language| LOCALE_TEXT.get(&language).and_then(|map| map.get(key));
        lookup(self)
            .or_else(|| lookup(Self::English))
            .cloned()
            .unwrap_or_else(|| key.to_owned())
    }
}

static LOCALE_TEXT: LazyLock<HashMap<Language, HashMap<String, String>>> = LazyLock::new(|| {
    Language::ALL
        .into_iter()
        .map(|language| {
            let map = serde_json::from_str(language.strings_source()).unwrap_or_else(|error| {
                panic!("valid strings.json for {}: {error}", language.key())
            });
            (language, map)
        })
        .collect()
});

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_language_tags() {
        assert_eq!(Language::from_tag("ja-JP"), Language::Japanese);
        assert_eq!(Language::from_tag("en-GB"), Language::English);
        assert_eq!(Language::from_tag("ko_KR"), Language::Korean);
        assert_eq!(Language::from_tag("es-419"), Language::Spanish);
        assert_eq!(Language::from_tag("fr-CA"), Language::French);
        assert_eq!(Language::from_tag("de-AT"), Language::German);
        assert_eq!(Language::from_tag("zh"), Language::SimplifiedChinese);
        assert_eq!(Language::from_tag("zh-CN"), Language::SimplifiedChinese);
        assert_eq!(
            Language::from_tag("zh-Hans-SG"),
            Language::SimplifiedChinese
        );
        for traditional in ["zh-TW", "zh-HK", "zh-MO", "zh-Hant", "zh-Hant-HK"] {
            assert_eq!(
                Language::from_tag(traditional),
                Language::TraditionalChinese
            );
        }
        assert_eq!(Language::from_tag("pt-BR"), Language::English);
        assert_eq!(Language::from_tag(""), Language::English);
    }

    #[test]
    fn menu_shows_the_version_and_links_the_feedback_form_for_its_language() {
        for language in Language::ALL {
            assert!(
                language.text("version").contains("{version}"),
                "{language:?}"
            );
            assert!(!language.text("reportProblem").is_empty(), "{language:?}");
            let url = language.feedback_url("0.1.1");
            // Both forms open with the kind of report already set: 不具合, or Problem in the English form.
            let (form, kind) = if language == Language::Japanese {
                (
                    "1FAIpQLScpmEksgyfSInnx0qmqFxcm3aSsXFJpT1znRqbYaTyTYj1cFQ",
                    "&entry.545068129=%E4%B8%8D%E5%85%B7%E5%90%88",
                )
            } else {
                (
                    "1FAIpQLSd-jVcW8Sw8IiMXCMTz5H4cHh174Y_lz8aIGB6UrHa5FffEtg",
                    "&entry.545068129=Problem",
                )
            };
            assert_eq!(
                url,
                format!(
                    "https://docs.google.com/forms/d/e/{form}/viewform?usp=pp_url{kind}&entry.1539497683=0.1.1"
                ),
                "{language:?}"
            );
        }
    }

    #[test]
    fn feedback_url_encodes_the_version() {
        assert!(Language::English
            .feedback_url("1.0 beta&x=1")
            .ends_with("entry.1539497683=1.0%20beta%26x%3D1"));
    }

    #[test]
    fn every_language_has_every_interface_string() {
        let english: HashMap<String, String> =
            serde_json::from_str(Language::English.strings_source()).unwrap();
        for language in Language::ALL {
            let map: HashMap<String, String> =
                serde_json::from_str(language.strings_source()).unwrap();
            for key in english.keys() {
                let text = map
                    .get(key)
                    .unwrap_or_else(|| panic!("{} lacks {key}", language.key()));
                assert!(!text.is_empty(), "{} {key}", language.key());
            }
            assert_eq!(
                map.len(),
                english.len(),
                "{} has extra keys",
                language.key()
            );
        }
    }

    #[test]
    fn text_falls_back_to_the_key() {
        assert_eq!(Language::Japanese.text("pause"), "補完を一時停止");
        assert_eq!(Language::English.text("quit"), "Exit Tsuzuki");
        assert_eq!(Language::German.text("no-such-key"), "no-such-key");
    }

    #[test]
    fn detects_the_language_of_a_text_by_script() {
        assert_eq!(Language::detect("明日の会議ですが"), Language::Japanese);
        assert_eq!(
            Language::detect("会议改到下午"),
            Language::SimplifiedChinese
        );
        assert_eq!(Language::detect("회의를 오후로"), Language::Korean);
        assert_eq!(Language::detect("the meeting"), Language::English);
        assert_eq!(Language::detect("la réunion"), Language::English);
        assert_eq!(Language::detect("123 !"), Language::English);
        assert_eq!(Language::detect(""), Language::English);
        // A little English in Japanese or Korean writing does not change the language.
        assert_eq!(Language::detect("OKです"), Language::Japanese);
        assert_eq!(Language::detect("OK 회의"), Language::Korean);
    }

    #[test]
    fn cjk_languages_get_shorter_memory_limits() {
        for language in Language::ALL {
            let memory = language.memory_limit_utf16();
            match language {
                Language::Japanese
                | Language::SimplifiedChinese
                | Language::TraditionalChinese
                | Language::Korean => assert!(memory < 4000, "{}", language.key()),
                _ => assert_eq!(memory, 4000, "{}", language.key()),
            }
        }
    }

    #[test]
    fn bip39_lists_have_2048_distinct_words() {
        use unicode_normalization::UnicodeNormalization;
        for language in Language::ALL {
            let Some(list) = language.bip39_words() else {
                assert_eq!(language, Language::German);
                continue;
            };
            let words: Vec<String> = list
                .lines()
                .map(|word| word.trim().nfkc().collect::<String>().to_lowercase())
                .collect();
            assert_eq!(words.len(), 2048, "{}", language.key());
            let distinct: std::collections::HashSet<&String> = words.iter().collect();
            assert_eq!(distinct.len(), 2048, "{}", language.key());
            assert!(
                words.iter().all(|word| !word.is_empty()),
                "{}",
                language.key()
            );
        }
    }

    #[test]
    fn keywords_are_written_in_nfkc() {
        use unicode_normalization::UnicodeNormalization;
        for language in Language::ALL {
            for word in language.secret_keywords() {
                let normalized: String = word.nfkc().collect();
                assert_eq!(word, normalized, "{}", language.key());
            }
        }
    }
}
