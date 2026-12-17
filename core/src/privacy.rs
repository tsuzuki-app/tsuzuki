use crate::lang::Language;
use fancy_regex::Regex;
use std::collections::HashSet;
use std::ops::Range;
use std::sync::LazyLock;
use unicode_normalization::char::canonical_combining_class;
use unicode_normalization::UnicodeNormalization;

pub(crate) static SENSITIVE_PATTERN: LazyLock<Regex> = LazyLock::new(|| {
    // The marker words of the other languages come from `core/locales/*/keywords.txt`; the
    // template uses `@KEYWORDS@` because the pattern is full of braces.
    let template = r#"(?ix)
          [\p{L}\p{N}._%+!#$&'*\/=\?^{}|~-]+ @ [\p{L}\p{N}-]+ (?: \. [\p{L}\p{N}-]+ )+
        | (?<![0-9a-f]) [0-9a-f]{8} (?:-[0-9a-f]{4}){3} -[0-9a-f]{12} (?![0-9a-f])
        | [0-9a-f]{32,}
        | (?<hash_marker> \$(?:2[aby]|argon2(?:id|i|d)?)\$ )
        | (?<key_marker> -----BEGIN[ ]+(?:[A-Z]+[ ]+)*PRIVATE[ ]KEY----- )
        | \b(?:sk-(?:proj-)?|gh[pousr]_|github_pat_|xox[baprs]-)[A-Za-z0-9_-]{12,}
        | \b(?:AKIA|ASIA)[A-Z0-9]{16}\b
        | \bBearer[ ]+[A-Za-z0-9._~+/-]{16,}
        | \beyJ[A-Za-z0-9_-]+\.[A-Za-z0-9_-]+\.[A-Za-z0-9_-]+
        | (?<marker> (?:\b(?:password|passphrase|api[ _-]?key|(?:access|refresh)[ _-]?token|(?:seed|recovery)[ _-]?phrase|mnemonic(?:[ _-]?phrase)?)\b
            | @KEYWORDS@ ) ["']? [\t ]* [:=] )"#;
    Regex::new(&template.replace("@KEYWORDS@", &locale_keyword_pattern()))
        .expect("valid sensitive-data pattern")
});

/// An alternation of the secret-naming words of every language. A word that starts or ends with
/// a Latin letter gets a word boundary there, so that it does not match inside a longer word.
/// CJK and Hangul words attach to other text and get none.
fn locale_keyword_pattern() -> String {
    let is_latin = |character: char| character.is_alphanumeric() && character < '\u{250}';
    let mut words: Vec<String> = Language::ALL
        .into_iter()
        .flat_map(Language::secret_keywords)
        .map(|word| word.nfkc().collect::<String>())
        .collect();
    words.sort();
    words.dedup();
    let alternatives: Vec<String> = words
        .iter()
        .map(|word| {
            let escaped = fancy_regex::escape(word).replace(' ', "[ ]+");
            let start = if word.chars().next().is_some_and(is_latin) {
                r"\b"
            } else {
                ""
            };
            let end = if word.chars().last().is_some_and(is_latin) {
                r"\b"
            } else {
                ""
            };
            format!("{start}{escaped}{end}")
        })
        .collect();
    format!("(?:{})", alternatives.join(" | "))
}

// Separators include dashes, the minus sign, and the prolonged sound mark that Japanese IMEs
// and OCR often produce in place of a hyphen (for example 090ー1234ー5678).
pub(crate) static NUMBER_PATTERN: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?<!\d)(?:\+?\(?[0-9])(?:[ .()\p{Pd}\x{2212}\x{30FC}]*[0-9]){9,}")
        .expect("valid number pattern")
});
// Dates such as 2026-11-26, 26.11.2026, 11/26/2026 or the Korean 2026. 11. 26., optionally followed by a clock time, are
// common in ordinary writing. They are masked before the long-number check so that a date and an
// hour do not add up to ten digits. Each date uses one separator throughout and a valid month/day.
pub(crate) static DATE_TIME_PATTERN: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?x)
        (?<![0-9])
        (?: (?:19|20)[0-9]{2} (?<a>[-/.][ ]?) (?:0?[1-9]|1[0-2]) \k<a> (?:0?[1-9]|[12][0-9]|3[01]) \.?
          | (?:0?[1-9]|[12][0-9]|3[01]) (?<b>[-/.][ ]?) (?:0?[1-9]|1[0-2]) \k<b> (?:19|20)[0-9]{2}
          | (?:0?[1-9]|1[0-2]) (?<c>[-/.][ ]?) (?:0?[1-9]|[12][0-9]|3[01]) \k<c> (?:19|20)[0-9]{2} )
        (?: [T\ ]+ (?:[01]?[0-9]|2[0-3]) : [0-5][0-9] (?: : [0-5][0-9] )? )?
        (?![0-9])",
    )
    .expect("valid date-time pattern")
});
pub(crate) static WORD_PATTERN: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[\p{L}\p{M}]+").expect("valid mnemonic word pattern"));

/// The BIP39 word list of every language that has one, as sets of normalized lowercase words.
pub(crate) static BIP39_WORDS: LazyLock<Vec<HashSet<String>>> = LazyLock::new(|| {
    Language::ALL
        .into_iter()
        .filter_map(Language::bip39_words)
        .map(|list| {
            list.lines()
                .map(|word| word.trim().nfkc().collect::<String>().to_lowercase())
                .collect()
        })
        .collect()
});

/// NFKC-normalized text that remembers which original characters produced each normalized part,
/// so that detections in the normalized text can be redacted in the original text.
pub(crate) struct Normalized {
    text: String,
    segments: Vec<Segment>,
}

pub(crate) struct Segment {
    normalized: Range<usize>,
    original: Range<usize>,
}

/// Returns true for a character that NFKC may compose with the character before it.
pub(crate) fn continues_segment(character: char) -> bool {
    character
        .nfkd()
        .next()
        .is_some_and(|first| canonical_combining_class(first) != 0)
        || ('\u{1160}'..='\u{11FF}').contains(&character)
        || ('\u{D7B0}'..='\u{D7FF}').contains(&character)
}

pub(crate) fn normalize(text: &str) -> Normalized {
    let mut normalized = String::with_capacity(text.len());
    let mut segments = Vec::new();
    let mut characters = text.char_indices().peekable();
    while let Some((start, _)) = characters.next() {
        while characters
            .peek()
            .is_some_and(|(_, next)| continues_segment(*next))
        {
            characters.next();
        }
        let end = characters.peek().map_or(text.len(), |(index, _)| *index);
        let normalized_start = normalized.len();
        normalized.extend(text[start..end].nfkc());
        segments.push(Segment {
            normalized: normalized_start..normalized.len(),
            original: start..end,
        });
    }
    Normalized {
        text: normalized,
        segments,
    }
}

impl Normalized {
    /// Maps a byte range of the normalized text to the original characters that produced it.
    pub(crate) fn original_range(&self, span: &Range<usize>) -> Range<usize> {
        let first = self
            .segments
            .partition_point(|segment| segment.normalized.end <= span.start);
        let last = self
            .segments
            .partition_point(|segment| segment.normalized.start < span.end);
        let start = self.segments.get(first).map_or(0, |s| s.original.start);
        let end = last
            .checked_sub(1)
            .and_then(|index| self.segments.get(index))
            .map_or(start, |s| s.original.end);
        start..end.max(start)
    }
}

/// Replaces date-time text with underscores of the same byte length, or returns None on a
/// matching error so that callers fail closed.
pub(crate) fn mask_date_times(normalized: &str) -> Option<String> {
    let mut masked = normalized.to_owned();
    for found in DATE_TIME_PATTERN.find_iter(normalized) {
        let found = found.ok()?;
        masked.replace_range(found.range(), &"_".repeat(found.end() - found.start()));
    }
    Some(masked)
}

pub(crate) fn contains_sensitive_number(normalized: &str) -> bool {
    mask_date_times(normalized)
        .is_none_or(|masked| NUMBER_PATTERN.is_match(&masked).unwrap_or(true))
}

/// Byte ranges in the normalized text to redact, or None when a match cannot be bounded safely.
pub(crate) fn sensitive_spans(normalized: &str) -> Option<Vec<Range<usize>>> {
    let mut spans = Vec::new();
    for captures in SENSITIVE_PATTERN.captures_iter(normalized) {
        let captures = captures.ok()?;
        // Each marker needs its own group name: with a repeated name, only the last group is
        // reported, and the other markers were redacted while the value after them was sent.
        if ["hash_marker", "key_marker", "marker"]
            .iter()
            .any(|name| captures.name(name).is_some())
        {
            return None;
        }
        spans.push(captures.get(0)?.range());
    }
    let masked = mask_date_times(normalized)?;
    for found in NUMBER_PATTERN.find_iter(&masked) {
        spans.push(found.ok()?.range());
    }
    Some(spans)
}

pub(crate) fn is_sensitive(text: &str) -> bool {
    let normalized = normalize(text).text;
    if SENSITIVE_PATTERN.is_match(&normalized).unwrap_or(true)
        || contains_sensitive_number(&normalized)
    {
        return true;
    }

    // A recovery phrase is 12 or more words of one language's list in a row.
    let mut runs = vec![0usize; BIP39_WORDS.len()];
    let mut previous_end = 0;
    for token in WORD_PATTERN.find_iter(&normalized) {
        let token = match token {
            Ok(token) => token,
            Err(_) => return true,
        };
        if normalized[previous_end..token.start()]
            .chars()
            .any(|character| !character.is_whitespace())
        {
            // Punctuation and symbols break a phrase; whitespace separates its words.
            runs.fill(0);
        }
        let word = token.as_str().to_lowercase();
        for (run, words) in runs.iter_mut().zip(BIP39_WORDS.iter()) {
            if words.contains(&word) {
                *run += 1;
            } else {
                *run = 0;
            }
        }
        if runs.iter().any(|run| *run >= 12) {
            return true;
        }
        previous_end = token.end();
    }
    false
}

pub(crate) fn redact_text(text: &str) -> Option<String> {
    if !is_sensitive(text) {
        return Some(text.to_owned());
    }

    // Detect in the normalized text, but replace the matching characters in the original text so
    // that unrelated full-width letters, half-width kana and other characters stay as typed.
    let normalized = normalize(text);
    let mut ranges = sensitive_spans(&normalized.text)?
        .iter()
        .map(|span| normalized.original_range(span))
        .collect::<Vec<_>>();
    ranges.sort_by_key(|range| range.start);
    let mut merged: Vec<Range<usize>> = Vec::new();
    for range in ranges {
        match merged.last_mut() {
            Some(last) if range.start <= last.end => last.end = last.end.max(range.end),
            _ => merged.push(range),
        }
    }
    let mut redacted = String::with_capacity(text.len());
    let mut copied = 0;
    for range in merged {
        redacted.push_str(&text[copied..range.start]);
        redacted.push_str("[redacted]");
        copied = range.end;
    }
    redacted.push_str(&text[copied..]);
    if is_sensitive(&redacted) {
        None
    } else {
        Some(redacted)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_and_redacts_sensitive_text() {
        for text in [
            "email user@example.com",
            "UUID 123e4567-e89b-12d3-a456-426614174000",
            "number +1 (234) 567-8901",
            "電話 090ー1234ー5678",
            "Phone: 090-1234 ー 5678",
            "phone 090−1234−5678",
            "電話 ０９０ｰ１２３４ｰ５６７８",
            "API key: sk-proj-abcdefghijklmnopqrstuv",
            "secret: 0123456789abcdef0123456789abcdef",
            "ＳＥＥＤ　ＰＨＲＡＳＥ： word",
        ] {
            assert!(is_sensitive(text), "not detected: {text}");
        }
        assert_eq!(
            redact_text("Email user@example.com"),
            Some("Email [redacted]".into())
        );
        assert_eq!(
            redact_text("電話 090ー1234ー5678 まで"),
            Some("電話 [redacted] まで".into())
        );
        assert!(!is_sensitive("ラーメン 2023ー2024"));
        assert_eq!(redact_text("password: secret"), None);
        assert_eq!(redact_text("hello, world"), Some("hello, world".into()));
    }

    #[test]
    fn secret_keywords_of_every_language_are_markers() {
        for text in [
            "パスワード：秘密",
            "暗証番号: abc",
            "密码：123abc",
            "密碼: 123abc",
            "助记词：abandon",
            "비밀번호: abc",
            "시드 구문: abc",
            "contraseña: abc",
            "Clave   privada = abc",
            "mot de passe : abc",
            "clé privée: abc",
            "Passwort: abc",
            "privater Schlüssel: abc",
            "Seed-Phrase = abc",
        ] {
            assert!(is_sensitive(text), "not detected: {text}");
            assert_eq!(redact_text(text), None, "{text}");
        }
        // The word alone, or inside a longer word, or without a separator, is ordinary writing.
        assert!(!is_sensitive("パスワードを忘れました"));
        assert!(!is_sensitive("密码是什么意思"));
        assert!(!is_sensitive("Mi contraseña es larga"));
        assert!(!is_sensitive("Le mot de passe est long"));
    }

    #[test]
    fn every_marker_blocks_redaction() {
        use crate::request::{build_prediction, get_memory};
        use serde_json::json;
        for text in [
            "hash $2b$12$abcdefghijklmnopqrstuv end",
            "hash $2a$10$abcdefghijklmnopqrstuv",
            "x $argon2id$v=19$m=65536 y",
            "x $argon2$v=19 y",
            "a -----BEGIN PRIVATE KEY----- b",
            "a -----BEGIN OPENSSH PRIVATE KEY----- b",
            "a -----BEGIN RSA PRIVATE KEY----- MIIEow",
            "password: hunter2",
            "パスワード：秘密",
            "seed phrase: abandon",
        ] {
            assert!(is_sensitive(text), "not detected: {text}");
            assert_eq!(
                redact_text(text),
                None,
                "redacted instead of blocked: {text}"
            );
        }
        let built = build_prediction(&json!({
            "context": "key -----BEGIN PRIVATE KEY----- MIIEvQ",
            "model": "fixture",
            "endpoint": "http://localhost:8000/v1/chat/completions",
            "provider": "openai"
        }))
        .unwrap();
        assert_eq!(built["sensitive"], true);
        assert!(built["error"].is_string() && built.get("body").is_none());
        // A marker in MEMORY.md drops the memory instead of sending part of it.
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("MEMORY.md");
        std::fs::write(&path, "Deploy hash $2b$12$abcdefghijklmnopqrstuv").unwrap();
        assert_eq!(get_memory(&path).unwrap(), (None, true));
    }

    #[test]
    fn detects_bip39_phrases_and_fails_closed_for_unredactable_sequences() {
        for language in Language::ALL {
            let Some(list) = language.bip39_words() else {
                continue;
            };
            // The Japanese list is written with an ideographic space between words in phrases.
            let separator = if language == Language::Japanese {
                "　"
            } else {
                " "
            };
            let phrase = list
                .lines()
                .skip(100)
                .take(12)
                .collect::<Vec<_>>()
                .join(separator);
            assert!(is_sensitive(&phrase), "{}: {phrase}", language.key());
            assert_eq!(redact_text(&phrase), None, "{}", language.key());
            let eleven = list
                .lines()
                .skip(100)
                .take(11)
                .collect::<Vec<_>>()
                .join(separator);
            assert!(!is_sensitive(&eleven), "{}: eleven words", language.key());
            // A punctuation mark between the words ends the phrase.
            let broken = list
                .lines()
                .skip(100)
                .take(12)
                .collect::<Vec<_>>()
                .join(&format!(",{separator}"));
            assert!(
                !is_sensitive(&broken),
                "{}: broken by commas",
                language.key()
            );
        }
    }

    #[test]
    fn dates_and_times_are_not_treated_as_phone_numbers() {
        for text in [
            "会議は2026-11-26 10:30から",
            "Due 2026/11/26 09:00:15 or 26.11.2026 18:45",
            "From 11/26/2026 10:30 to 2026-12-01 9:00",
            "ISO 2026-11-26T10:30",
            "회의는 2026. 11. 26. 10:30에 시작",
            "Termin am 26. 11. 2026 18:45 Uhr",
            "2026年11月26日 10:30",
        ] {
            assert!(!is_sensitive(text), "date-time was detected: {text}");
        }
        for text in [
            "2026-11-26 090-1234-5678",
            "2026-11-26 0312345678",
            "0120-12-3456-78",
            "2026-13-26 10:30",
        ] {
            assert!(is_sensitive(text), "number was not detected: {text}");
        }
        assert_eq!(
            redact_text("2026-11-26 10:30 call 090-1234-5678"),
            Some("2026-11-26 10:30 call [redacted]".into())
        );
    }

    #[test]
    fn redaction_keeps_unrelated_characters_as_typed() {
        assert_eq!(
            redact_text("ＡＢＣ 090-1234-5678 ｶﾞ ① ㈱"),
            Some("ＡＢＣ [redacted] ｶﾞ ① ㈱".into())
        );
        assert_eq!(
            redact_text("電話 ０９０ｰ１２３４ｰ５６７８ です"),
            Some("電話 [redacted] です".into())
        );
        assert_eq!(
            redact_text("ｍａｉｌ：ｕｓｅｒ＠ｅｘａｍｐｌｅ．ｃｏｍ。"),
            Some("ｍａｉｌ：[redacted]。".into())
        );
        // Overlapping detections become a single replacement.
        assert_eq!(
            redact_text("id 0123456789abcdef0123456789abcdef0123"),
            Some("id [redacted]".into())
        );
        // Half-width voiced marks compose with the preceding kana and stay in one segment.
        let normalized = normalize("ｶﾞｷﾞ");
        assert_eq!(normalized.text, "ガギ");
        assert_eq!(normalized.segments.len(), 2);
    }
}

#[cfg(test)]
mod properties;
