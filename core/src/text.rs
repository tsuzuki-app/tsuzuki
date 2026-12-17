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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zero_width_editor_markers_leave_room_for_inline_text() {
        assert!(inline_space("\u{200b}\u{feff}\nNext paragraph", 8));
        assert!(!inline_space("\u{200b}Text\nNext paragraph", 8));
        assert!(!inline_space("\u{200b}\u{feff}", 2));
    }
}
