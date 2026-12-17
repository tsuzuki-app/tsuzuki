//! Property tests for redaction.

use super::*;
use crate::request::build_prediction;
use proptest::prelude::*;
use serde_json::{json, Value};

/// Secrets whose whole text the filter detects and can redact.
const REDACTABLE: &[&str] = &[
    "user@example.com",
    "taro.yamada+news@mail.example.co.jp",
    "090-1234-5678",
    "+81 (90) 1234 5678",
    "０９０ー１２３４ー５６７８",
    "123e4567-e89b-12d3-a456-426614174000",
    "sk-proj-abcdefghijklmnopqrstuv",
    "ghp_abcdefghijklmnopqrstuvwxyz",
    "AKIAABCDEFGHIJKLMNOP",
    "Bearer abcdefghijklmnopqrstuvwx",
    "eyJhbGciOi.eyJzdWIiOi.c2lnbmF0dXJl",
    "0123456789abcdef0123456789abcdef",
];

/// Markers whose value cannot be bounded, so the text can never be redacted safely.
const UNREDACTABLE: &[&str] = &[
    "password: hunter2",
    "API key = abc",
    "パスワード：秘密",
    "seed phrase: abandon",
    "-----BEGIN PRIVATE KEY-----",
    "$2b$12$abcdefghijklmnopqrstuv",
    "$argon2id$v=19$m=65536",
];

/// Ordinary text with letters, kana, digits, and punctuation, but no `[` so that the
/// `[redacted]` placeholder cannot be confused with the input.
fn plain() -> impl Strategy<Value = String> {
    "[a-zA-Z0-9 ,.!?ぁ-んァ-ン一-龥ａ-ｚ、。ｶﾞ\\n]{0,16}"
}

fn with_secrets(
    secrets: &'static [&'static str],
) -> impl Strategy<Value = (String, Vec<&'static str>)> {
    prop::collection::vec((plain(), prop::sample::select(secrets)), 1..4).prop_flat_map(|parts| {
        plain().prop_map(move |tail| {
            let mut text = String::new();
            let mut used = Vec::new();
            for (before, secret) in &parts {
                text.push_str(before);
                text.push(' ');
                text.push_str(secret);
                text.push(' ');
                used.push(*secret);
            }
            text.push_str(&tail);
            (text, used)
        })
    })
}

fn build(context: &str) -> Value {
    build_prediction(&json!({
        "context": context,
        "following": "",
        "model": "fixture",
        "endpoint": "http://localhost:8000/v1/chat/completions",
        "provider": "openai",
        "local_datetime": "2026-11-26T10:00:00+09:00"
    }))
    .unwrap()
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]

    /// No detected secret survives redaction, and the output passes the filter.
    #[test]
    fn detected_secrets_never_remain((text, secrets) in with_secrets(REDACTABLE)) {
        prop_assert!(is_sensitive(&text));
        if let Some(redacted) = redact_text(&text) {
            for secret in secrets {
                prop_assert!(!redacted.contains(secret), "{secret:?} remained in {redacted:?}");
            }
            prop_assert!(!is_sensitive(&redacted));
        }
    }

    /// Everything outside the redacted ranges is kept exactly, in order.
    #[test]
    fn text_outside_detections_is_kept(text in prop_oneof![
        plain(),
        with_secrets(REDACTABLE).prop_map(|(text, _)| text),
    ]) {
        if let Some(redacted) = redact_text(&text) {
            let pieces = redacted.split("[redacted]").collect::<Vec<_>>();
            prop_assert!(text.starts_with(pieces[0]));
            prop_assert!(text.ends_with(pieces[pieces.len() - 1]));
            let mut rest = text.as_str();
            for piece in &pieces {
                let at = rest.find(piece);
                prop_assert!(at.is_some(), "{piece:?} is not in the input in order");
                rest = &rest[at.unwrap() + piece.len()..];
            }
            if pieces.len() == 1 {
                prop_assert_eq!(redacted, text);
            }
        }
    }

    /// Input that cannot be redacted safely always stops the request.
    #[test]
    fn unredactable_input_is_never_sent((text, _) in with_secrets(UNREDACTABLE)) {
        prop_assert_eq!(redact_text(&text), None);
        let built = build(&text);
        prop_assert_eq!(&built["sensitive"], &json!(true));
        prop_assert!(built["error"].is_string());
        prop_assert!(built.get("body").is_none());
    }

    /// Whatever is sent passes the filter.
    #[test]
    fn sent_input_always_passes_the_filter(text in prop_oneof![
        plain(),
        with_secrets(REDACTABLE).prop_map(|(text, _)| text),
        with_secrets(UNREDACTABLE).prop_map(|(text, _)| text),
    ]) {
        let built = build(&text);
        if let Some(body) = built["body"].as_str() {
            let body: Value = serde_json::from_str(body).unwrap();
            let input: Value = serde_json::from_str(body["messages"][1]["content"].as_str().unwrap()).unwrap();
            prop_assert!(!is_sensitive(input["before_cursor"].as_str().unwrap()));
        }
    }
}
