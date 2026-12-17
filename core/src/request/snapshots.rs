//! Snapshot tests that pin each provider's request JSON, so that later changes to how requests
//! are built show up as reviewable diffs in `core/src/request/snapshots/`.
//!
//! After an intended change, run `cargo insta review` (or set `INSTA_UPDATE=always`) and commit
//! the updated `.snap` files.

use super::*;
use serde_json::json;

fn body(
    provider: &str,
    endpoint: &str,
    model: &str,
    memory: Option<&str>,
    image: Option<&str>,
) -> Value {
    let built = build_prediction(&json!({
        "context": "会議の議題は",
        "following": "\n次の行",
        "memory": memory,
        "window_image": image,
        "model": model,
        "endpoint": endpoint,
        "provider": provider,
        "local_datetime": "2026-11-26T10:00:00+09:00"
    }))
    .unwrap();
    serde_json::from_str(built["body"].as_str().unwrap()).unwrap()
}

#[test]
fn openai_official_with_memory_and_image() {
    insta::assert_json_snapshot!(body(
        "openai",
        "https://api.openai.com/v1/chat/completions",
        "gpt-6.2-sol",
        Some("Prefer short sentences."),
        Some("AQID"),
    ));
}

#[test]
fn openai_compatible_without_memory() {
    insta::assert_json_snapshot!(body(
        "openai",
        "http://localhost:8000/v1/chat/completions",
        "local-model",
        None,
        None,
    ));
}

#[test]
fn anthropic_with_memory_and_image() {
    insta::assert_json_snapshot!(body(
        "anthropic",
        "https://api.anthropic.com/v1/messages",
        "claude-haiku-5-5",
        Some("Prefer short sentences."),
        Some("AQID"),
    ));
}

#[test]
fn anthropic_without_memory() {
    insta::assert_json_snapshot!(body(
        "anthropic",
        "https://api.anthropic.com/v1/messages",
        "claude-opus-5-5",
        None,
        None,
    ));
}

#[test]
fn prompts_use_lf_line_endings_on_every_checkout() {
    let body = body(
        "openai",
        "http://localhost:8000/v1/chat/completions",
        "local-model",
        None,
        None,
    );
    let system = body["messages"][0]["content"].as_str().unwrap();
    assert!(system.contains('\n') && !system.contains('\r'));
}
