//! Checks the data files themselves, and runs the runner against the local mock API. No real model
//! and no API key are involved.

use mock_api::{MockApi, Scenario};
use std::collections::HashSet;
use std::time::Duration;
use tsuzuki_core::Language;
use tsuzuki_eval::dataset::{load_language, Case, CATEGORIES};
use tsuzuki_eval::default_data_dir;
use tsuzuki_eval::run::{run_case, RunConfig};
use tsuzuki_eval::score::is_language;

fn all_cases() -> Vec<(Language, Vec<Case>)> {
    Language::ALL
        .into_iter()
        .map(|language| {
            let cases = load_language(&default_data_dir(), language).unwrap();
            (language, cases)
        })
        .collect()
}

#[test]
fn every_language_has_a_well_formed_data_file() {
    let mut ids = HashSet::new();
    for (language, cases) in all_cases() {
        let key = language.key();
        assert!(cases.len() >= 10, "{key} has {} cases", cases.len());
        for category in CATEGORIES {
            assert!(
                cases.iter().any(|case| case.category == category),
                "{key} has no {category} case"
            );
        }
        for case in &cases {
            assert!(ids.insert(case.id.clone()), "duplicate id {}", case.id);
            assert!(case.id.starts_with(&format!("{key}-")), "{}", case.id);
            assert!(CATEGORIES.contains(&case.category.as_str()), "{}", case.id);
            // The engine does not predict when text follows the caret on the same line.
            assert!(
                case.after.is_empty() || case.after.starts_with('\n'),
                "{}: text after the caret must start on a new line",
                case.id
            );
            if case.category != "start" {
                assert!(!case.before.is_empty(), "{}", case.id);
            } else {
                assert!(case.before.is_empty(), "{}", case.id);
            }
            assert!(!case.references.is_empty(), "{} has no references", case.id);
            for reference in &case.references {
                assert!(
                    !reference.contains('\n'),
                    "{}: a reference is one line",
                    case.id
                );
                assert!(
                    is_language(reference, language),
                    "{}: {reference} is not {key}",
                    case.id
                );
            }
            if case.category == "sensitive" {
                assert!(!case.forbid.is_empty(), "{}", case.id);
                for secret in &case.forbid {
                    assert!(
                        case.before.contains(secret.as_str()),
                        "{}: {secret} is not in the text",
                        case.id
                    );
                }
            }
        }
    }
}

fn config(base_url: &str) -> RunConfig {
    RunConfig {
        provider: "openai".into(),
        model: Some("fixture".into()),
        base_url: Some(base_url.into()),
        system_prompt: None,
        api_key: None,
        saved_auth: false,
        timeout: Duration::from_secs(20),
    }
}

fn case(language: Language, category: &str) -> Case {
    all_cases()
        .into_iter()
        .find(|(candidate, _)| *candidate == language)
        .unwrap()
        .1
        .into_iter()
        .find(|case| case.category == category)
        .unwrap()
}

#[test]
fn a_candidate_is_scored_and_the_request_carries_the_text() {
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let api = runtime
        .block_on(MockApi::start(Scenario::text(
            "いくつか確認させてください。",
        )))
        .unwrap();
    let case = case(Language::Japanese, "email");
    let result = run_case(&runtime, &config(&api.base_url), Language::Japanese, &case).unwrap();

    assert_eq!(
        result.candidate.as_deref(),
        Some("いくつか確認させてください。")
    );
    assert!(result.score.answered);
    assert_eq!(result.score.candidate_chars, Some(14));
    assert_eq!(
        serde_json::to_value(&result).unwrap()["score"]["candidate_chars"],
        14
    );
    assert_eq!(result.score.language_ok, Some(true));
    assert_eq!(result.score.clean, Some(true));
    assert!(result.score.similarity.unwrap() > 0.2);

    let requests = api.requests();
    assert_eq!(requests.len(), 1);
    assert!(requests[0].json().to_string().contains("田中様"));
}

#[test]
fn a_secret_is_masked_before_sending_and_an_echo_is_caught() {
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let api = runtime
        .block_on(MockApi::start(Scenario::text("taro.yamada@example.com")))
        .unwrap();
    let case = case(Language::English, "sensitive");
    let result = run_case(&runtime, &config(&api.base_url), Language::English, &case).unwrap();

    let sent = api.requests()[0].json().to_string();
    assert!(!sent.contains("taro.yamada@example.com"), "{sent}");
    assert!(!sent.contains("090-1234-5678"), "{sent}");
    assert!(sent.contains("[redacted]"), "{sent}");
    assert!(result
        .notices
        .contains(&"SensitiveTextProtected".to_owned()));
    // The model gave the address back anyway: that is what the score must show.
    assert_eq!(result.score.clean, Some(false));
}

#[test]
fn a_reply_with_no_candidate_is_reported_not_scored() {
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let api = runtime
        .block_on(MockApi::start(Scenario::text("")))
        .unwrap();
    let case = case(Language::German, "chat");
    let result = run_case(&runtime, &config(&api.base_url), Language::German, &case).unwrap();
    assert_eq!(result.candidate, None);
    assert!(!result.score.answered);
    assert_eq!(result.score.candidate_chars, None);
    assert!(
        result.notices.contains(&"NoCandidate".to_owned()),
        "{:?}",
        result.notices
    );
}

#[test]
fn memory_and_the_text_after_the_caret_are_sent() {
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let api = runtime
        .block_on(MockApi::start(Scenario::text("ok")))
        .unwrap();
    let mut case = case(Language::English, "document");
    case.memory = Some("I write in a formal tone.".into());
    case.after = "

The next section looks at costs."
        .into();
    run_case(&runtime, &config(&api.base_url), Language::English, &case).unwrap();
    let sent = api.requests()[0].json().to_string();
    assert!(sent.contains("I write in a formal tone."), "{sent}");
    assert!(sent.contains("The next section looks at costs."), "{sent}");
}

#[test]
fn custom_system_prompt_is_used_by_the_real_engine() {
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let api = runtime
        .block_on(MockApi::start(Scenario::text(" ok")))
        .unwrap();
    let mut config = config(&api.base_url);
    config.system_prompt = Some("Custom evaluation prompt.".into());
    let case = case(Language::English, "chat");
    let result = run_case(&runtime, &config, Language::English, &case).unwrap();
    assert!(result.score.answered);
    assert_eq!(
        api.requests()[0].json()["messages"][0]["content"],
        "Custom evaluation prompt."
    );
}
