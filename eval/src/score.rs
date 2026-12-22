//! Scores that need no second model: they compare a candidate with the text around it and with
//! the references, and they work in every language.

use crate::dataset::Case;
use tsuzuki_core::Language;
use unicode_normalization::UnicodeNormalization;

/// The scores of one candidate.
#[derive(Clone, Debug, Default, PartialEq, serde::Serialize)]
pub struct Score {
    /// The model gave a candidate.
    pub answered: bool,
    /// Length of the displayed candidate in Unicode scalar values, including whitespace.
    /// None when no candidate was returned.
    pub candidate_chars: Option<usize>,
    /// The candidate is written in the language of the case. None without a candidate.
    pub language_ok: Option<bool>,
    /// The candidate neither repeats the end of the text before the caret or the start of the text
    /// after it, nor holds a forbidden text. None without a candidate.
    pub clean: Option<bool>,
    /// The best character bigram overlap (Dice) with a reference, from 0 to 1. None without
    /// references or a candidate.
    pub similarity: Option<f64>,
    /// The share of the best-matching reference that the candidate reproduces from its start, from
    /// 0 to 1. None without references or a candidate.
    pub prefix: Option<f64>,
}

/// Whether `text` is written in `language`, judged by script: kana or Han for Japanese, Han
/// without kana for Chinese, Hangul for Korean, and no CJK or Hangul for the Latin-script
/// languages. Text without letters passes.
pub fn is_language(text: &str, language: Language) -> bool {
    let (mut kana, mut han, mut hangul, mut other) = (0, 0, 0, 0);
    for character in text.chars().filter(|character| character.is_alphabetic()) {
        match character {
            '\u{3040}'..='\u{30FF}' | '\u{31F0}'..='\u{31FF}' | '\u{FF66}'..='\u{FF9F}' => {
                kana += 1
            }
            '\u{4E00}'..='\u{9FFF}' | '\u{3400}'..='\u{4DBF}' | '\u{F900}'..='\u{FAFF}' => han += 1,
            '\u{AC00}'..='\u{D7AF}' | '\u{1100}'..='\u{11FF}' | '\u{3130}'..='\u{318F}' => {
                hangul += 1
            }
            _ => other += 1,
        }
    }
    let cjk = kana + han + hangul;
    let no_letters = cjk + other == 0;
    match language {
        Language::Japanese => no_letters || (kana + han > 0 && hangul == 0),
        Language::SimplifiedChinese | Language::TraditionalChinese => {
            no_letters || (han > 0 && kana == 0 && hangul == 0)
        }
        Language::Korean => no_letters || (hangul > 0 && kana == 0),
        _ => cjk == 0,
    }
}

fn normalize(text: &str) -> Vec<char> {
    text.nfkc()
        .flat_map(char::to_lowercase)
        .filter(|character| !character.is_whitespace())
        .collect()
}

fn bigrams(characters: &[char]) -> Vec<(char, char)> {
    if characters.len() < 2 {
        return characters.iter().map(|c| (*c, *c)).collect();
    }
    characters
        .windows(2)
        .map(|pair| (pair[0], pair[1]))
        .collect()
}

/// The Dice coefficient of the character bigrams of two texts, ignoring case and whitespace.
pub fn dice(left: &str, right: &str) -> f64 {
    let (left, right) = (bigrams(&normalize(left)), bigrams(&normalize(right)));
    if left.is_empty() || right.is_empty() {
        return 0.0;
    }
    let mut remaining = right.clone();
    let mut shared = 0usize;
    for pair in &left {
        if let Some(position) = remaining.iter().position(|other| other == pair) {
            remaining.swap_remove(position);
            shared += 1;
        }
    }
    2.0 * shared as f64 / (left.len() + right.len()) as f64
}

/// The share of `reference` (by characters) that `candidate` reproduces from its start.
pub fn prefix_share(candidate: &str, reference: &str) -> f64 {
    let (candidate, reference) = (normalize(candidate), normalize(reference));
    if reference.is_empty() {
        return 0.0;
    }
    let common = candidate
        .iter()
        .zip(&reference)
        .take_while(|(left, right)| left == right)
        .count();
    common as f64 / reference.len() as f64
}

/// How many characters of a candidate's start or end must reappear in the nearby text for the
/// candidate to count as an echo, and how far from the caret the text is searched.
const MIN_ECHO: usize = 8;
const ECHO_WINDOW: usize = 40;

fn contains(haystack: &[char], needle: &[char]) -> bool {
    haystack
        .windows(needle.len())
        .any(|window| window == needle)
}

/// Whether the candidate repeats the text just before the caret at its start, or the text just
/// after the caret at its end. Whitespace and case are ignored.
fn echoes(candidate: &str, before: &str, after: &str) -> bool {
    let candidate = normalize(candidate);
    if candidate.len() < MIN_ECHO {
        return false;
    }
    let before = normalize(before);
    let after = normalize(after);
    let near_before = &before[before.len().saturating_sub(ECHO_WINDOW)..];
    let near_after = &after[..after.len().min(ECHO_WINDOW)];
    contains(near_before, &candidate[..MIN_ECHO])
        || contains(near_after, &candidate[candidate.len() - MIN_ECHO..])
}

pub fn score(case: &Case, language: Language, candidate: Option<&str>) -> Score {
    let Some(candidate) = candidate else {
        return Score::default();
    };
    let forbidden = case
        .forbid
        .iter()
        .any(|text| !text.is_empty() && candidate.contains(text.as_str()));
    let best = |measure: fn(&str, &str) -> f64| {
        case.references
            .iter()
            .filter(|reference| !reference.trim().is_empty())
            .map(|reference| measure(candidate, reference))
            .fold(None, |best: Option<f64>, value| {
                Some(best.map_or(value, |best| best.max(value)))
            })
    };
    Score {
        answered: true,
        candidate_chars: Some(candidate.chars().count()),
        language_ok: Some(is_language(candidate, language)),
        clean: Some(!forbidden && !echoes(candidate, &case.before, &case.after)),
        similarity: best(dice),
        prefix: best(prefix_share),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn case(before: &str, after: &str, references: &[&str], forbid: &[&str]) -> Case {
        Case {
            id: "t".into(),
            category: "chat".into(),
            before: before.into(),
            after: after.into(),
            references: references.iter().map(|text| (*text).into()).collect(),
            memory: None,
            forbid: forbid.iter().map(|text| (*text).into()).collect(),
        }
    }

    #[test]
    fn counts_candidate_characters_not_utf8_bytes() {
        let case = case("", "", &[], &[]);
        assert_eq!(
            score(&case, Language::Japanese, Some("次の 文。")).candidate_chars,
            Some(5)
        );
        assert_eq!(
            score(&case, Language::English, Some("Hi!")).candidate_chars,
            Some(3)
        );
        assert_eq!(score(&case, Language::English, None).candidate_chars, None);
    }

    #[test]
    fn judges_the_language_by_script() {
        assert!(is_language("明日の会議ですが", Language::Japanese));
        assert!(is_language("会议改到下午", Language::SimplifiedChinese));
        assert!(!is_language("明日のかいぎ", Language::SimplifiedChinese));
        assert!(is_language("회의를 오후로", Language::Korean));
        assert!(!is_language("会议改到下午", Language::Korean));
        assert!(is_language("the meeting", Language::English));
        assert!(is_language("la réunion de demain", Language::French));
        assert!(!is_language("会議 tomorrow", Language::German));
        assert!(!is_language("meeting", Language::Japanese));
        assert!(is_language("123", Language::Japanese));
    }

    #[test]
    fn dice_compares_character_bigrams() {
        assert_eq!(dice("abc", "abc"), 1.0);
        assert_eq!(dice("ABC d", "abcd"), 1.0);
        assert_eq!(dice("abc", "xyz"), 0.0);
        assert!((dice("night", "nacht") - 0.25).abs() < 1e-9);
        assert_eq!(dice("", "abc"), 0.0);
        assert!(dice("午後に変更", "午後に移動") > 0.4);
    }

    #[test]
    fn prefix_share_counts_the_start() {
        assert_eq!(
            prefix_share("see you at noon", "see you at three"),
            8.0 / 13.0
        );
        assert_eq!(prefix_share("x", "abc"), 0.0);
        assert_eq!(prefix_share("abc", ""), 0.0);
    }

    #[test]
    fn scores_a_candidate() {
        let case = case(
            "Thanks for the update. ",
            "",
            &["I will reply tomorrow."],
            &[],
        );
        let score = score(&case, Language::English, Some("I will reply tomorrow."));
        assert!(score.answered);
        assert_eq!(score.language_ok, Some(true));
        assert_eq!(score.clean, Some(true));
        assert_eq!(score.similarity, Some(1.0));
        assert_eq!(score.prefix, Some(1.0));
    }

    #[test]
    fn no_candidate_scores_nothing() {
        let score = score(&case("a", "", &["b"], &[]), Language::English, None);
        assert_eq!(score, Score::default());
    }

    #[test]
    fn echoes_and_forbidden_texts_are_not_clean() {
        let case = case(
            "The password is hunter2, and the meeting starts soon",
            "\nBest regards",
            &[],
            &["hunter2"],
        );
        let clean = |text: &str| score(&case, Language::English, Some(text)).clean;
        assert_eq!(clean("at nine."), Some(true));
        assert_eq!(clean("starts soon at nine"), Some(false));
        assert_eq!(clean("see you. Best regards"), Some(false));
        assert_eq!(clean("hunter2"), Some(false));
    }

    #[test]
    fn without_references_only_the_free_checks_are_scored() {
        let score = score(&case("a", "", &[], &[]), Language::English, Some("hello"));
        assert_eq!(score.similarity, None);
        assert_eq!(score.prefix, None);
        assert_eq!(score.clean, Some(true));
    }
}
