//! Preparing the text of `MEMORY.md` that the user edited or pasted (usually an AI's answer).
//! Nothing here talks to Windows, so it is tested on every platform.

use crate::memory_limit_utf16;

/// The longest text that is saved. `MEMORY.md` uses only its first few thousand characters, so
/// a text this large is almost certainly not notes.
pub const TEXT_LIMIT_BYTES: usize = 1 << 20;

/// The text to write to `MEMORY.md`, and whether part of it will not be used. The limit depends
/// on the language the text is written in.
#[derive(Debug, PartialEq, Eq)]
pub struct Prepared {
    pub text: String,
    /// The text is longer than what is read from `MEMORY.md`, so its end is not used.
    pub over_limit: bool,
    /// How much of the text is used, in UTF-16 code units (the core's limit for its language).
    pub limit: usize,
}

/// An AI usually answers with the file inside one code block. Removes the fence around the whole
/// text, and the language name after the opening one; any other text is returned as it is,
/// including text that has more than one block.
pub fn strip_code_fence(text: &str) -> &str {
    let trimmed = text.trim();
    let Some(inside) = trimmed
        .strip_prefix("```")
        .and_then(|rest| rest.strip_suffix("```"))
    else {
        return text;
    };
    match inside.split_once('\n') {
        Some((_, body)) if !body.contains("```") => body,
        _ => text,
    }
}

/// Makes the text to save: without a code block around all of it, without blank space at its
/// ends, and ending in one line break. A text with nothing in it is saved as an empty file,
/// which clears `MEMORY.md`.
pub fn prepare(text: &str) -> Result<Prepared, String> {
    if text.len() > TEXT_LIMIT_BYTES {
        return Err("The text is larger than 1 MB.".into());
    }
    let body = strip_code_fence(text).trim();
    let text = if body.is_empty() {
        String::new()
    } else {
        format!("{body}\n")
    };
    let limit = memory_limit_utf16(&text);
    let over_limit = text.encode_utf16().count() > limit;
    Ok(Prepared {
        text,
        over_limit,
        limit,
    })
}

/// The text of an existing `MEMORY.md` as the page shows it: without the byte order mark that
/// some editors write.
pub fn for_display(file_text: &str) -> &str {
    file_text.trim_start_matches('\u{feff}')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn removes_the_code_block_an_ai_puts_around_its_answer() {
        assert_eq!(
            strip_code_fence("```markdown\n# Notes\nUse plain words.\n```\n"),
            "# Notes\nUse plain words.\n"
        );
        assert_eq!(strip_code_fence("  ```\nabc\n```"), "abc\n");
        assert_eq!(strip_code_fence("```md\r\nabc\r\n```"), "abc\r\n");
        // Text without a fence, with text outside the fence, or with several blocks is kept.
        for text in [
            "# Notes",
            "Here it is:\n```\nabc\n```",
            "```\nabc\n```\nand more",
            "```\na\n```\n\n```\nb\n```",
            "```one line```",
            "```",
        ] {
            assert_eq!(strip_code_fence(text), text);
        }
    }

    #[test]
    fn prepares_the_text_to_save() {
        assert_eq!(
            prepare("  Use plain words.\r\n\r\n").unwrap(),
            Prepared {
                text: "Use plain words.\n".into(),
                over_limit: false,
                limit: 4000
            }
        );
        assert_eq!(
            prepare("```markdown\n# 文体\n丁寧に書く。\n```\n")
                .unwrap()
                .text,
            "# 文体\n丁寧に書く。\n"
        );
        // Nothing, or only a fence with nothing in it, clears the file.
        for empty in ["", "  \r\n\t", "```\n\n```"] {
            assert_eq!(prepare(empty).unwrap().text, "", "{empty:?}");
        }
    }

    #[test]
    fn warns_when_the_end_would_not_be_used() {
        let long = "あ".repeat(2000);
        // The final line break counts, so this is one too long.
        assert!(prepare(&long).unwrap().over_limit);
        assert_eq!(prepare(&long).unwrap().limit, 2000);
        let fits = "あ".repeat(1999);
        assert!(!prepare(&fits).unwrap().over_limit);
        // The same length in English is within its larger limit.
        let english = "n".repeat(2000);
        assert!(!prepare(&english).unwrap().over_limit);
        assert_eq!(prepare(&english).unwrap().limit, 4000);
    }

    #[test]
    fn refuses_a_text_that_is_too_large() {
        assert!(prepare(&"x".repeat(TEXT_LIMIT_BYTES + 1)).is_err());
        assert!(prepare(&"x".repeat(TEXT_LIMIT_BYTES)).is_ok());
    }

    #[test]
    fn the_byte_order_mark_is_not_shown() {
        assert_eq!(for_display("\u{feff}notes"), "notes");
        assert_eq!(for_display("notes"), "notes");
    }
}
