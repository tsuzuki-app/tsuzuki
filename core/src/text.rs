pub(crate) fn utf16_len(text: &str) -> usize {
    text.encode_utf16().count()
}

pub(crate) fn truncate_utf16(text: &str, max_units: usize) -> String {
    let mut units = 0;
    let mut end = 0;
    for (index, character) in text.char_indices() {
        let next = units + character.len_utf16();
        if next > max_units {
            break;
        }
        units = next;
        end = index + character.len_utf8();
    }
    text[..end].to_owned()
}

pub fn inline_space(text: &str, read_limit: usize) -> bool {
    let line = text.split(['\r', '\n']).next().unwrap_or_default();
    utf16_len(line) < read_limit
        && line
            .chars()
            .all(|c| c.is_whitespace() || matches!(c, '\u{200b}' | '\u{feff}'))
}

/// Whether a text range holds content beyond whitespace and empty editor markers.
pub fn has_editor_text(text: &str) -> bool {
    text.chars().any(|c| {
        !c.is_whitespace()
            && !matches!(
                c,
                '\u{200b}'..='\u{200d}' | '\u{2060}' | '\u{feff}' | '\u{fffc}'
            )
    })
}

/// Representative recent writing script for measuring character widths locally. No text from
/// the sample is sent to the service. CJK scripts need substantially more horizontal room.
pub fn suggestion_budget_sample(before: &str) -> &'static str {
    let tail: String = before
        .chars()
        .rev()
        .take(80)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    match crate::Language::detect(&tail) {
        crate::Language::Japanese
        | crate::Language::SimplifiedChinese
        | crate::Language::TraditionalChinese => "文章の続きを提案します。",
        crate::Language::Korean => "이 문장의 다음 내용을 제안합니다.",
        _ => "The quick brown fox jumps over the lazy dog.",
    }
}

/// A soft budget from native layout widths, in Unicode scalar values, with a small margin
/// for variable glyph widths and wrapping. Reject invalid geometry before converting numbers.
pub fn estimate_suggestion_budget(width: f64, sample_width: f64, sample_chars: u32) -> Option<u32> {
    if !width.is_finite()
        || !sample_width.is_finite()
        || width <= 0.0
        || sample_width <= 0.0
        || sample_chars == 0
    {
        return None;
    }
    let estimate = (width / sample_width * f64::from(sample_chars) * 0.9).floor();
    if estimate.is_finite() {
        Some(estimate.clamp(1.0, 1024.0) as u32)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn display_budget_is_bounded_and_script_aware() {
        assert_eq!(estimate_suggestion_budget(200.0, 100.0, 10), Some(18));
        assert_eq!(estimate_suggestion_budget(20.0, 100.0, 10), Some(1));
        assert_eq!(estimate_suggestion_budget(f64::NAN, 100.0, 10), None);
        assert_eq!(estimate_suggestion_budget(100.0, 0.0, 10), None);
        assert_eq!(estimate_suggestion_budget(100000.0, 10.0, 10), Some(1024));
        assert_ne!(
            suggestion_budget_sample("メールを書きます"),
            suggestion_budget_sample("A sentence in English")
        );
    }

    #[test]
    fn zero_width_editor_markers_leave_room_for_inline_text() {
        assert!(inline_space("\u{200b}\u{feff}\nNext paragraph", 8));
        assert!(!inline_space("\u{200b}Text\nNext paragraph", 8));
        assert!(!inline_space("\u{200b}\u{feff}", 2));
    }
}
