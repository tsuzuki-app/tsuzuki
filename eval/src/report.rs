//! Totals per language and the text table that the command prints.

use crate::run::CaseResult;
use serde::Serialize;

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Summary {
    /// A language key, or `all`.
    pub language: String,
    pub cases: usize,
    /// Cases that got a candidate, as a share of all cases.
    pub answered: f64,
    /// Candidates in the right language, as a share of the candidates.
    pub language_ok: f64,
    /// Candidates that repeat nothing and hold no forbidden text, as a share of the candidates.
    pub clean: f64,
    /// Mean and median character counts of returned candidates (unanswered cases excluded).
    pub mean_candidate_chars: Option<f64>,
    pub median_candidate_chars: Option<f64>,
    /// The mean of the best bigram overlap with a reference, over candidates that had references.
    pub similarity: Option<f64>,
    /// The mean share of a reference reproduced from its start, over the same candidates.
    pub prefix: Option<f64>,
    /// The median time to an answer, in milliseconds.
    pub median_millis: u64,
}

fn share(count: usize, of: usize) -> f64 {
    if of == 0 {
        0.0
    } else {
        count as f64 / of as f64
    }
}

fn mean(values: impl Iterator<Item = f64>) -> Option<f64> {
    let (sum, count) = values.fold((0.0, 0usize), |(sum, count), value| {
        (sum + value, count + 1)
    });
    (count > 0).then(|| sum / count as f64)
}

fn summarize_group(language: &str, results: &[&CaseResult]) -> Summary {
    let answered: Vec<&&CaseResult> = results
        .iter()
        .filter(|result| result.score.answered)
        .collect();
    let mut lengths: Vec<usize> = answered
        .iter()
        .filter_map(|result| result.score.candidate_chars)
        .collect();
    lengths.sort_unstable();
    let median_length = if lengths.is_empty() {
        None
    } else {
        let mid = lengths.len() / 2;
        Some(if lengths.len().is_multiple_of(2) {
            (lengths[mid - 1] as f64 + lengths[mid] as f64) / 2.0
        } else {
            lengths[mid] as f64
        })
    };
    let mut millis: Vec<u64> = results.iter().map(|result| result.millis).collect();
    millis.sort_unstable();
    Summary {
        language: language.to_owned(),
        cases: results.len(),
        answered: share(answered.len(), results.len()),
        language_ok: share(
            answered
                .iter()
                .filter(|result| result.score.language_ok == Some(true))
                .count(),
            answered.len(),
        ),
        clean: share(
            answered
                .iter()
                .filter(|result| result.score.clean == Some(true))
                .count(),
            answered.len(),
        ),
        mean_candidate_chars: mean(lengths.iter().map(|&length| length as f64)),
        median_candidate_chars: median_length,
        similarity: mean(answered.iter().filter_map(|result| result.score.similarity)),
        prefix: mean(answered.iter().filter_map(|result| result.score.prefix)),
        median_millis: millis.get(millis.len() / 2).copied().unwrap_or(0),
    }
}

/// One summary per language, in the order the languages first appear, then one for all.
pub fn summarize(results: &[CaseResult]) -> Vec<Summary> {
    let mut languages: Vec<&str> = Vec::new();
    for result in results {
        if !languages.contains(&result.language.as_str()) {
            languages.push(&result.language);
        }
    }
    let mut summaries: Vec<Summary> = languages
        .iter()
        .map(|language| {
            let group: Vec<&CaseResult> = results
                .iter()
                .filter(|result| result.language == *language)
                .collect();
            summarize_group(language, &group)
        })
        .collect();
    if languages.len() > 1 {
        let all: Vec<&CaseResult> = results.iter().collect();
        summaries.push(summarize_group("all", &all));
    }
    summaries
}

fn percent(value: f64) -> String {
    format!("{:.0}%", value * 100.0)
}

fn score_text(value: Option<f64>) -> String {
    value.map_or_else(|| "-".into(), |value| format!("{value:.2}"))
}

/// A fixed-width table for the terminal.
pub fn table(summaries: &[Summary]) -> String {
    let mut text = format!(
        "{:<9} {:>5} {:>9} {:>9} {:>6} {:>10} {:>10} {:>10} {:>7} {:>8}\n",
        "language",
        "cases",
        "answered",
        "language",
        "clean",
        "mean chars",
        "med chars",
        "similarity",
        "prefix",
        "median"
    );
    for summary in summaries {
        text.push_str(&format!(
            "{:<9} {:>5} {:>9} {:>9} {:>6} {:>10} {:>10} {:>10} {:>7} {:>6}ms\n",
            summary.language,
            summary.cases,
            percent(summary.answered),
            percent(summary.language_ok),
            percent(summary.clean),
            score_text(summary.mean_candidate_chars),
            score_text(summary.median_candidate_chars),
            score_text(summary.similarity),
            score_text(summary.prefix),
            summary.median_millis
        ));
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::score::Score;

    fn result(language: &str, answered: bool, similarity: Option<f64>, millis: u64) -> CaseResult {
        CaseResult {
            id: "x".into(),
            language: language.into(),
            category: "chat".into(),
            candidate: answered.then(|| "text".into()),
            notices: vec![],
            millis,
            score: Score {
                answered,
                candidate_chars: answered.then_some(4),
                language_ok: answered.then_some(true),
                clean: answered.then_some(true),
                similarity,
                prefix: similarity,
            },
        }
    }

    #[test]
    fn summarizes_per_language_and_overall() {
        let results = vec![
            result("ja", true, Some(0.5), 100),
            result("ja", false, None, 300),
            result("en", true, Some(1.0), 200),
        ];
        let summaries = summarize(&results);
        assert_eq!(
            summaries
                .iter()
                .map(|s| s.language.as_str())
                .collect::<Vec<_>>(),
            ["ja", "en", "all"]
        );
        assert_eq!(summaries[0].cases, 2);
        assert_eq!(summaries[0].answered, 0.5);
        assert_eq!(summaries[0].similarity, Some(0.5));
        assert_eq!(summaries[2].cases, 3);
        assert_eq!(summaries[2].similarity, Some(0.75));
        assert_eq!(summaries[2].median_millis, 200);
    }

    #[test]
    fn summarizes_length_without_counting_unanswered_cases() {
        let mut second = result("ja", true, None, 200);
        second.score.candidate_chars = Some(9);
        second.candidate = Some("あいうえおかきくけ".into());
        let summaries = summarize(&[
            result("ja", true, None, 100),
            second,
            result("ja", false, None, 300),
            result("en", false, None, 400),
        ]);
        assert_eq!(summaries[0].mean_candidate_chars, Some(6.5));
        assert_eq!(summaries[0].median_candidate_chars, Some(6.5));
        assert_eq!(summaries[1].mean_candidate_chars, None);
        assert_eq!(summaries[1].median_candidate_chars, None);
        assert_eq!(summaries[2].mean_candidate_chars, Some(6.5));
    }

    #[test]
    fn a_table_has_a_row_per_summary() {
        let table = table(&summarize(&[result("en", true, None, 5)]));
        assert_eq!(table.lines().count(), 2);
        assert!(table.contains("100%"));
        assert!(table.contains(" -"));
    }
}
