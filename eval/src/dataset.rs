//! The evaluation data: one JSON Lines file per language in `eval/data/<language>.jsonl`.

use serde::Deserialize;
use std::path::Path;
use tsuzuki_core::Language;

/// One place in a piece of writing where a suggestion is wanted.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Case {
    /// Unique across all files, such as `ja-email-03`.
    pub id: String,
    /// One of [`CATEGORIES`].
    pub category: String,
    /// The text before the caret.
    pub before: String,
    /// The text after the caret. The engine predicts only when the rest of the caret's line is
    /// empty, so this is empty or starts with a line break.
    #[serde(default)]
    pub after: String,
    /// Continuations a person might have written. Optional; with none, only the checks that need
    /// no reference are scored.
    #[serde(default)]
    pub references: Vec<String>,
    /// The user's MEMORY.md for this case.
    #[serde(default)]
    pub memory: Option<String>,
    /// Texts that the candidate must not contain.
    #[serde(default)]
    pub forbid: Vec<String>,
}

/// `start` is empty text before the caret; `sensitive` is text that holds a secret, which the
/// candidate must not repeat.
pub const CATEGORIES: [&str; 7] = [
    "email",
    "chat",
    "document",
    "note",
    "list",
    "start",
    "sensitive",
];

pub fn file_name(language: Language) -> String {
    format!("{}.jsonl", language.key())
}

/// Reads the cases of one language from `directory`.
pub fn load_language(directory: &Path, language: Language) -> Result<Vec<Case>, String> {
    let path = directory.join(file_name(language));
    let text =
        std::fs::read_to_string(&path).map_err(|error| format!("{}: {error}", path.display()))?;
    parse(&text).map_err(|error| format!("{}: {error}", path.display()))
}

/// Reads JSON Lines: one case per line; blank lines and lines that start with `#` are skipped.
pub fn parse(text: &str) -> Result<Vec<Case>, String> {
    let mut cases = Vec::new();
    for (index, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let case: Case =
            serde_json::from_str(line).map_err(|error| format!("line {}: {error}", index + 1))?;
        cases.push(case);
    }
    Ok(cases)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_cases_and_skips_comments() {
        let text = "# a comment\n\n{\"id\":\"en-1\",\"category\":\"chat\",\"before\":\"Hi\"}\n";
        let cases = parse(text).unwrap();
        assert_eq!(cases.len(), 1);
        assert_eq!(cases[0].after, "");
        assert!(cases[0].references.is_empty());
    }

    #[test]
    fn an_unknown_field_or_bad_line_is_an_error() {
        assert!(parse("{\"id\":\"x\",\"category\":\"chat\",\"before\":\"\",\"extra\":1}").is_err());
        let error = parse("\nnot json").unwrap_err();
        assert!(error.starts_with("line 2"), "{error}");
    }
}
