//! Chooses the interface language from a Windows language identifier (LANGID).

pub use tsuzuki_core::Language;

/// Unsupported languages use English.
pub fn from_langid(id: u16) -> Language {
    match id & 0x03ff {
        0x11 => Language::Japanese,
        0x12 => Language::Korean,
        0x0a => Language::Spanish,
        0x0c => Language::French,
        0x07 => Language::German,
        // Taiwan, Hong Kong, Macao, and the neutral Traditional Chinese identifier.
        0x04 if matches!(id, 0x0404 | 0x0c04 | 0x1404 | 0x7c04) => Language::TraditionalChinese,
        0x04 => Language::SimplifiedChinese,
        _ => Language::English,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_language_identifiers() {
        assert_eq!(from_langid(0x0411), Language::Japanese);
        assert_eq!(from_langid(0x0409), Language::English);
        assert_eq!(from_langid(0x0809), Language::English);
        assert_eq!(from_langid(0x0412), Language::Korean);
        assert_eq!(from_langid(0x0c0a), Language::Spanish);
        assert_eq!(from_langid(0x040c), Language::French);
        assert_eq!(from_langid(0x0407), Language::German);
        assert_eq!(from_langid(0x0816), Language::English);
        assert_eq!(from_langid(0x0804), Language::SimplifiedChinese);
        assert_eq!(from_langid(0x1004), Language::SimplifiedChinese);
        assert_eq!(from_langid(0x0004), Language::SimplifiedChinese);
        for traditional in [0x0404, 0x0c04, 0x1404, 0x7c04] {
            assert_eq!(from_langid(traditional), Language::TraditionalChinese);
        }
    }
}
