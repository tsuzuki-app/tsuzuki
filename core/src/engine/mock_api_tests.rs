//! Engine tests over real HTTP against the local mock API. They use the real clock because a
//! paused clock would let request timeouts fire while sockets are busy.

use super::tests::{local_config, Event, FakeHost};
use super::*;
use crate::settings::ConfigFile;
use mock_api::{MockApi, Reply, Scenario};

async fn wait_until(what: &str, condition: impl Fn() -> bool) {
    for _ in 0..500 {
        if condition() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("timed out waiting until {what}");
}

fn start(config: ConfigFile, host: Arc<FakeHost>) -> (Arc<Engine>, tempfile::TempDir) {
    super::tests::start(config, host, Arc::new(HttpClient::new().unwrap()))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn connection_check_sends_only_synthetic_text_and_reports_http_errors() {
    let good = MockApi::start(Scenario::text(" blue")).await.unwrap();
    let bad = MockApi::start(Scenario {
        reply: Reply::Error {
            status: 429,
            message: "quota exhausted".into(),
        },
        ..Scenario::text("")
    })
    .await
    .unwrap();
    let host = FakeHost::with_text("Private editor text");
    let (engine, _directory) = start(ConfigFile::default(), host.clone());
    let check = |base_url: String| {
        let (sender, receiver) = tokio::sync::oneshot::channel();
        engine.verify_connection(
            SettingsPatch {
                provider: Some(Provider::OpenAi),
                base_url: Some(base_url),
                model: Some("probe-model".into()),
                ..SettingsPatch::default()
            },
            None,
            move |result| {
                let _ = sender.send(result);
            },
        );
        receiver
    };
    assert_eq!(
        check(good.base_url.clone()).await.unwrap(),
        Ok(Provider::OpenAi)
    );
    assert_eq!(
        check(bad.base_url.clone()).await.unwrap().unwrap_err(),
        "API HTTP 429: quota exhausted"
    );
    let requests = good.requests();
    // The text check, then the check with a small picture.
    assert_eq!(requests.len(), 2);
    assert!(requests[1].json().to_string().contains("image_url"));
    assert!(!requests[1]
        .json()
        .to_string()
        .contains("Private editor text"));
    assert_eq!(requests[0].method, "POST");
    let body = requests[0].json();
    assert_eq!(body["model"], "probe-model");
    assert!(body.to_string().contains("The sky is"));
    assert!(!body.to_string().contains("Private editor text"));
    assert!(host.events().is_empty());
    assert_ne!(engine.settings().model, "probe-model");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn predicts_and_accepts_over_local_http() {
    let api = MockApi::start(Scenario::text("\n world\nsecond"))
        .await
        .unwrap();
    let host = FakeHost::with_text("Hello");
    let (engine, _directory) = start(local_config(&api.base_url), host.clone());

    engine.activity(ActivityKind::Input);
    wait_until("the suggestion is shown", || {
        host.events().contains(&Event::Suggestion(" world".into()))
    })
    .await;
    assert_eq!(
        engine.accept(),
        Some(Insertion {
            text: " world".into()
        })
    );
    assert_eq!(host.events().last(), Some(&Event::Insert(" world".into())));

    let requests = api.requests();
    assert_eq!(requests.len(), 1);
    let request = &requests[0];
    assert_eq!(request.method, "POST");
    assert_eq!(request.path, "/v1/chat/completions");
    assert_eq!(request.header("authorization"), None);
    assert_eq!(request.header("x-api-key"), None);
    assert!(request
        .header("user-agent")
        .is_some_and(|agent| agent.starts_with("Tsuzuki/")));
    assert_eq!(request.json()["model"], "fixture");
    assert_eq!(request.json()["max_tokens"], 16000);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn uses_the_anthropic_format_and_keeps_text_cut_at_the_output_limit() {
    let api = MockApi::start(Scenario {
        reply: Reply::OutputLimit("cut".into()),
        delay: Duration::ZERO,
    })
    .await
    .unwrap();
    let host = FakeHost::with_text("Hello");
    let mut config = ConfigFile {
        provider: Some("anthropic".into()),
        ..ConfigFile::default()
    };
    config.anthropic.base_url = Some(api.base_url.clone());
    config.anthropic.model = Some("claude-haiku-5-5".into());
    let (engine, _directory) = start(config, host.clone());

    engine.activity(ActivityKind::Input);
    // The text up to the limit is kept as the suggestion.
    wait_until("the cut-off text is suggested", || {
        host.events()
            .iter()
            .any(|event| matches!(event, Event::Suggestion(text) if text.contains("cut")))
    })
    .await;
    assert!(!host.notices().contains(&Notice::OutputLimitReached));
    let request = &api.requests()[0];
    assert_eq!(request.path, "/v1/messages");
    assert_eq!(request.header("anthropic-version"), Some("2026-10-21"));
    assert!(request.json().get("thinking").is_none());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn typing_cancels_the_request_and_only_one_is_open() {
    let api = MockApi::start(Scenario::text(" late").delayed(Duration::from_secs(3)))
        .await
        .unwrap();
    let host = FakeHost::with_text("Hello");
    let (engine, _directory) = start(local_config(&api.base_url), host.clone());

    for round in 1..=3 {
        engine.activity(ActivityKind::Input);
        wait_until("the request arrives", || api.requests().len() == round).await;
    }
    engine.dismiss();
    wait_until("the server sees the clients leave", || api.abandoned() == 3).await;
    assert_eq!(api.max_concurrent(), 1);
    assert!(!host
        .events()
        .iter()
        .any(|event| matches!(event, Event::Suggestion(_))));
    assert_eq!(host.events().last(), Some(&Event::Hide));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn sensitive_text_and_errors_over_local_http() {
    let api = MockApi::start(Scenario::text(" x")).await.unwrap();
    let host = FakeHost::with_text("API key: sk-proj-abcdefghijklmnopqrstuv");
    let (engine, _directory) = start(local_config(&api.base_url), host.clone());
    engine.activity(ActivityKind::Input);
    wait_until("the input is blocked", || {
        host.notices().contains(&Notice::SensitiveTextBlocked)
    })
    .await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(api.requests().is_empty());

    api.set_scenario(Scenario {
        reply: Reply::Error {
            status: 503,
            message: "overloaded".into(),
        },
        delay: Duration::ZERO,
    });
    *host.snapshot.lock().unwrap() = FakeHost::with_text("Hello")
        .snapshot
        .lock()
        .unwrap()
        .clone();
    engine.activity(ActivityKind::Input);
    wait_until("the error is reported", || {
        host.notices().contains(&Notice::RequestFailed {
            message: "API HTTP 503: overloaded".into(),
        })
    })
    .await;
}

/// Runs `Engine::list_models` and waits for its answer.
async fn models_of(
    engine: &Engine,
    provider: Provider,
    base_url: &str,
) -> Result<Vec<String>, String> {
    let (sender, receiver) = tokio::sync::oneshot::channel();
    engine.list_models(provider, Some(base_url), move |result| {
        let _ =
            sender.send(result.map(|models| models.into_iter().map(|model| model.id).collect()));
    });
    tokio::time::timeout(Duration::from_secs(5), receiver)
        .await
        .expect("an answer in time")
        .expect("the answer")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn lists_the_models_of_a_local_service_without_a_key() {
    let api = MockApi::start(Scenario::text("")).await.unwrap();
    api.set_models(&["zeta-chat", "text-embedding-small", "alpha-chat"]);
    let (engine, _directory) = start(local_config(&api.base_url), FakeHost::with_text("Hello"));

    // OpenAI style: sorted, with the embedding model left out.
    let models = models_of(&engine, Provider::OpenAi, &api.base_url).await;
    assert_eq!(
        models,
        Ok(vec!["alpha-chat".to_owned(), "zeta-chat".to_owned()])
    );
    let requests = api.requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].method, "GET");
    assert_eq!(requests[0].path, "/v1/models");
    assert_eq!(requests[0].header("authorization"), None);

    // Anthropic style: all of the models in the order given, asked for in one page, with the
    // version header.
    api.set_models(&["claude-b", "claude-a"]);
    let models = models_of(&engine, Provider::Anthropic, &api.base_url).await;
    assert_eq!(
        models,
        Ok(vec!["claude-b".to_owned(), "claude-a".to_owned()])
    );
    let request = &api.requests()[1];
    assert_eq!(request.path, "/v1/models?limit=1000");
    assert!(request.header("anthropic-version").is_some());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn listing_models_over_https_needs_the_saved_key_and_sends_it_only_there() {
    let host = FakeHost::with_text("Hello");
    let (engine, _directory) = start(
        ConfigFile {
            provider: Some("openai".into()),
            ..ConfigFile::default()
        },
        host.clone(),
    );
    // Nothing is sent without a key, and an address that is not valid is refused.
    let error = models_of(&engine, Provider::OpenAi, "https://127.0.0.1:9/v1")
        .await
        .unwrap_err();
    assert!(error.contains("No API key"), "{error}");
    assert!(
        models_of(&engine, Provider::OpenAi, "http://example.com/v1")
            .await
            .unwrap_err()
            .contains("HTTPS")
    );
    assert!(models_of(&engine, Provider::OpenAi, "not a url")
        .await
        .is_err());

    // With a key saved for the address that predictions use, the request is made (here it fails
    // to connect, since nothing listens), and the failure does not repeat the address.
    host.secrets.lock().unwrap().insert(
        "https://127.0.0.1:9/v1/chat/completions".into(),
        "sk-secret".into(),
    );
    let error = models_of(&engine, Provider::OpenAi, "https://127.0.0.1:9/v1")
        .await
        .unwrap_err();
    assert!(
        !error.contains("sk-secret") && !error.contains("127.0.0.1"),
        "{error}"
    );
}
