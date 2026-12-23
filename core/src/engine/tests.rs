//! Engine tests with a fake shell, a fake transport, and a paused clock.

use super::*;
use crate::host::{HostError, OcrLine, Rect, TextDirection, WindowImage};
use crate::settings::{ConfigFile, Endpoint};
use serde_json::Value;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Event {
    Pending,
    Suggestion(String),
    Hide,
    Notice(Notice),
    Insert(String),
}

/// Records what the engine asks of the shell.
#[derive(Default)]
pub(crate) struct FakeHost {
    pub snapshot: Mutex<Option<InputSnapshot>>,
    pub events: Mutex<Vec<Event>>,
    pub secrets: Mutex<HashMap<String, String>>,
    /// Runs when the engine asks for a secret, before the answer.
    pub on_secret_get: Mutex<Option<Box<dyn Fn() + Send + Sync>>>,
    pub captures: AtomicUsize,
    retry_preflight: AtomicBool,
    reject_insert: AtomicBool,
    skipped: AtomicUsize,
    scheduled: AtomicUsize,
}

impl FakeHost {
    pub fn with_text(before: &str) -> Arc<Self> {
        let host = Self::default();
        *host.snapshot.lock().unwrap() = Some(InputSnapshot {
            before: before.into(),
            caret: Rect {
                x: 100,
                y: 200,
                width: 1,
                height: 20,
            },
            ..InputSnapshot::default()
        });
        Arc::new(host)
    }

    pub fn events(&self) -> Vec<Event> {
        self.events.lock().unwrap().clone()
    }

    pub fn notices(&self) -> Vec<Notice> {
        self.events()
            .into_iter()
            .filter_map(|event| match event {
                Event::Notice(notice) => Some(notice),
                _ => None,
            })
            .collect()
    }

    fn push(&self, event: Event) {
        self.events.lock().unwrap().push(event);
    }
}

impl PlatformHost for FakeHost {
    fn capture(&self, want_image: bool) -> Option<InputSnapshot> {
        self.captures.fetch_add(1, Ordering::SeqCst);
        let mut snapshot = self.snapshot.lock().unwrap().clone()?;
        if !want_image {
            snapshot.image = None;
        }
        Some(snapshot)
    }
    fn capture_preflight(self: Arc<Self>) -> PreflightCapture {
        if self.retry_preflight.load(Ordering::SeqCst) {
            self.captures.fetch_add(1, Ordering::SeqCst);
            return PreflightCapture::Retry(Box::new(move || self.capture(true)));
        }
        match self.capture(false) {
            Some(snapshot) => PreflightCapture::Ready(snapshot),
            None => PreflightCapture::Unavailable,
        }
    }
    fn insert(&self, insertion: Insertion) -> InsertResult {
        self.push(Event::Insert(insertion.text));
        if self.reject_insert.load(Ordering::SeqCst) {
            return InsertResult::Failed {
                message: "The field refused the text.".into(),
            };
        }
        InsertResult::Inserted
    }
    fn prediction_scheduled(&self) {
        self.scheduled.fetch_add(1, Ordering::SeqCst);
    }
    fn prediction_skipped(&self) {
        self.skipped.fetch_add(1, Ordering::SeqCst);
    }
    fn show_pending(&self, _anchor: Anchor) {
        self.push(Event::Pending);
    }
    fn show_suggestion(&self, _anchor: Anchor, text: String, _direction: TextDirection) {
        self.push(Event::Suggestion(text));
    }
    fn hide(&self) {
        self.push(Event::Hide);
    }
    fn notify(&self, notice: Notice) {
        self.push(Event::Notice(notice));
    }
    fn secret_get(&self, key: String) -> Option<String> {
        if let Some(hook) = self.on_secret_get.lock().unwrap().as_ref() {
            hook();
        }
        self.secrets.lock().unwrap().get(&key).cloned()
    }
    fn secret_set(&self, key: String, value: String) -> Result<(), HostError> {
        self.secrets.lock().unwrap().insert(key, value);
        Ok(())
    }
    fn secret_delete(&self, key: String) -> Result<(), HostError> {
        self.secrets.lock().unwrap().remove(&key);
        Ok(())
    }
}

/// Answers after a delay on the (paused) clock and counts concurrent and cancelled requests.
pub(crate) struct FakeTransport {
    pub delay: Duration,
    pub outcome: Mutex<Result<PredictionOutcome, SendError>>,
    /// Outcomes to give first, in order, before `outcome` repeats.
    pub queue: Mutex<Vec<Result<PredictionOutcome, SendError>>>,
    pub requests: Mutex<Vec<PredictionRequest>>,
    model_requests: Mutex<Vec<ModelsRequest>>,
    pub in_flight: AtomicUsize,
    pub max_in_flight: AtomicUsize,
    pub cancelled: AtomicUsize,
}

impl FakeTransport {
    pub fn answering(candidate: &str) -> Arc<Self> {
        Arc::new(Self {
            delay: Duration::from_millis(500),
            outcome: Mutex::new(Ok(PredictionOutcome {
                candidate: Some(candidate.into()),
                truncated: false,
                interruption: None,
                body: format!("{{\"fixture\":\"{candidate}\"}}"),
            })),
            queue: Mutex::default(),
            requests: Mutex::default(),
            model_requests: Mutex::default(),
            in_flight: AtomicUsize::new(0),
            max_in_flight: AtomicUsize::new(0),
            cancelled: AtomicUsize::new(0),
        })
    }

    pub fn sent(&self) -> Vec<PredictionRequest> {
        self.requests.lock().unwrap().clone()
    }
}

struct InFlight<'a> {
    transport: &'a FakeTransport,
    finished: bool,
}

impl Drop for InFlight<'_> {
    fn drop(&mut self) {
        self.transport.in_flight.fetch_sub(1, Ordering::SeqCst);
        if !self.finished {
            self.transport.cancelled.fetch_add(1, Ordering::SeqCst);
        }
    }
}

impl Transport for FakeTransport {
    fn list_models<'a>(
        &'a self,
        request: &'a ModelsRequest,
    ) -> BoxFuture<'a, Result<Vec<ModelChoice>, SendError>> {
        Box::pin(async move {
            self.model_requests.lock().unwrap().push(request.clone());
            Ok(vec![ModelChoice {
                id: "example-model".into(),
                display_name: "Example".into(),
            }])
        })
    }

    fn send<'a>(
        &'a self,
        request: &'a PredictionRequest,
    ) -> BoxFuture<'a, Result<PredictionOutcome, SendError>> {
        Box::pin(async move {
            self.requests.lock().unwrap().push(request.clone());
            let now = self.in_flight.fetch_add(1, Ordering::SeqCst) + 1;
            self.max_in_flight.fetch_max(now, Ordering::SeqCst);
            let mut guard = InFlight {
                transport: self,
                finished: false,
            };
            tokio::time::sleep(self.delay).await;
            guard.finished = true;
            let mut queue = self.queue.lock().unwrap();
            if queue.is_empty() {
                self.outcome.lock().unwrap().clone()
            } else {
                queue.remove(0)
            }
        })
    }
}

/// Lets spawned tasks and the blocking capture run without moving the paused clock.
pub(crate) async fn settle() {
    for _ in 0..50 {
        tokio::task::yield_now().await;
        std::thread::sleep(Duration::from_millis(1));
    }
}

/// Lets pending tasks register their timers, then moves the paused clock.
pub(crate) async fn advance_ms(milliseconds: u64) {
    settle().await;
    tokio::time::advance(Duration::from_millis(milliseconds)).await;
}

pub(crate) fn local_config(base_url: &str) -> ConfigFile {
    ConfigFile {
        provider: Some("openai".into()),
        openai: Endpoint {
            base_url: Some(base_url.into()),
            model: Some("fixture".into()),
        },
        ..ConfigFile::default()
    }
}

pub(crate) fn start(
    config: ConfigFile,
    host: Arc<FakeHost>,
    transport: Arc<dyn Transport>,
) -> (Arc<Engine>, tempfile::TempDir) {
    let directory = tempfile::tempdir().unwrap();
    let paths = AppPaths {
        config_dir: directory.path().join("config"),
        data_dir: directory.path().join("data"),
    };
    config.save(&paths.config_file()).unwrap();
    let engine =
        Engine::with_transport(paths, host, transport, tokio::runtime::Handle::current()).unwrap();
    (engine, directory)
}

const LOCAL: &str = "http://localhost:9/v1";

#[tokio::test(start_paused = true)]
async fn a_title_change_preserves_the_idle_wait_and_cancels_an_active_prediction() {
    let host = FakeHost::with_text("Hello");
    let transport = FakeTransport::answering(" world");
    let (engine, _directory) = start(local_config(LOCAL), host.clone(), transport.clone());

    engine.activity(ActivityKind::Input);
    advance_ms(500).await;
    settle().await;
    engine.activity(ActivityKind::TitleChanged);
    advance_ms(500).await;
    settle().await;
    assert_eq!(transport.sent().len(), 1);
    assert_eq!(host.events(), [Event::Pending]);

    engine.activity(ActivityKind::TitleChanged);
    advance_ms(500).await;
    settle().await;
    assert_eq!(host.events(), [Event::Pending, Event::Hide]);
}

#[tokio::test(start_paused = true)]
async fn the_connection_check_uses_the_saved_key_and_names_a_missing_one() {
    const CLAUDE: &str = "https://api.anthropic.com/v1/messages";
    let host = FakeHost::with_text("Private editor text");
    let transport = FakeTransport::answering(" blue");
    let (engine, _directory) = start(ConfigFile::default(), host.clone(), transport.clone());
    let check = || {
        let (sender, receiver) = tokio::sync::oneshot::channel();
        engine.verify_connection(
            SettingsPatch {
                provider: Some(Provider::Anthropic),
                base_url: Some("https://api.anthropic.com/v1".into()),
                model: Some("claude-sonnet-5-5".into()),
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
        check().await.unwrap().unwrap_err(),
        format!("No API key is saved for {CLAUDE}.")
    );
    assert!(transport.sent().is_empty());
    host.secrets
        .lock()
        .unwrap()
        .insert(CLAUDE.into(), "sk-ant-saved".into());
    assert_eq!(check().await.unwrap(), Ok(Provider::Anthropic));
    let requests = transport.sent();
    // The text check, then the check with a small picture.
    assert_eq!(requests.len(), 2);
    assert!(!requests[0].body.contains("\"image\""));
    assert!(requests[1].body.contains("\"image\""));
    assert_eq!(requests[0].endpoint, CLAUDE);
    assert_eq!(requests[0].api_key.as_deref(), Some("sk-ant-saved"));
}

#[tokio::test(start_paused = true)]
async fn a_service_that_refuses_the_response_schema_is_asked_again_without_it() {
    const CLAUDE: &str = "https://api.anthropic.com/v1/messages";
    let host = FakeHost::with_text("Hello");
    host.secrets
        .lock()
        .unwrap()
        .insert(CLAUDE.into(), "sk-ant-saved".into());
    let transport = FakeTransport::answering(" blue");
    transport.queue.lock().unwrap().push(Err(SendError::Status {
        code: 400,
        message: Some(
            "output_config.format: this model does not support structured outputs".into(),
        ),
    }));
    let (engine, _directory) = start(ConfigFile::default(), host.clone(), transport.clone());
    let check = || {
        let (sender, receiver) = tokio::sync::oneshot::channel();
        engine.verify_connection(
            SettingsPatch {
                provider: Some(Provider::Anthropic),
                base_url: Some("https://api.anthropic.com/v1".into()),
                model: Some("claude-sonnet-5-5".into()),
                ..SettingsPatch::default()
            },
            None,
            move |result| {
                let _ = sender.send(result);
            },
        );
        receiver
    };
    assert_eq!(check().await.unwrap(), Ok(Provider::Anthropic));
    let sent = transport.sent();
    // Refused, then the same request without the schema, then the check with a picture.
    assert_eq!(sent.len(), 3);
    assert!(sent[0].body.contains("output_config"));
    assert!(!sent[1].body.contains("output_config"));
    assert!(!sent[2].body.contains("output_config"));
    assert!(sent[1].body.len() < sent[0].body.len());

    // The refusal is remembered: the next check does not send the schema at all.
    assert_eq!(check().await.unwrap(), Ok(Provider::Anthropic));
    let sent = transport.sent();
    assert_eq!(sent.len(), 5);
    assert!(sent[3..].iter().all(|r| !r.body.contains("output_config")));
}

#[tokio::test(start_paused = true)]
async fn an_unrelated_error_is_not_retried_without_the_response_schema() {
    const CLAUDE: &str = "https://api.anthropic.com/v1/messages";
    let host = FakeHost::with_text("Hello");
    host.secrets
        .lock()
        .unwrap()
        .insert(CLAUDE.into(), "sk-ant-saved".into());
    let transport = FakeTransport::answering(" blue");
    transport.queue.lock().unwrap().push(Err(SendError::Status {
        code: 400,
        message: Some("Your credit balance is too low".into()),
    }));
    let (engine, _directory) = start(ConfigFile::default(), host.clone(), transport.clone());
    let (sender, receiver) = tokio::sync::oneshot::channel();
    engine.verify_connection(
        SettingsPatch {
            provider: Some(Provider::Anthropic),
            base_url: Some("https://api.anthropic.com/v1".into()),
            model: Some("claude-sonnet-5-5".into()),
            ..SettingsPatch::default()
        },
        None,
        move |result| {
            let _ = sender.send(result);
        },
    );
    assert!(receiver.await.unwrap().is_err());
    assert_eq!(transport.sent().len(), 1);
}

#[tokio::test(start_paused = true)]
async fn prediction_starts_after_the_idle_delay() {
    let host = FakeHost::with_text("Hello");
    let transport = FakeTransport::answering(" world");
    let (engine, _directory) = start(local_config(LOCAL), host.clone(), transport.clone());

    engine.activity(ActivityKind::Input);
    advance_ms(999).await;
    settle().await;
    assert_eq!(host.captures.load(Ordering::SeqCst), 1);
    assert_eq!(host.scheduled.load(Ordering::SeqCst), 1);
    assert!(transport.sent().is_empty());

    advance_ms(1).await;
    settle().await;
    assert_eq!(host.captures.load(Ordering::SeqCst), 2);
    assert_eq!(transport.sent().len(), 1);
    assert_eq!(host.events(), [Event::Pending]);

    advance_ms(500).await;
    settle().await;
    assert_eq!(
        host.events(),
        [Event::Pending, Event::Suggestion(" world".into())]
    );
    let request = &transport.sent()[0];
    assert_eq!(request.endpoint, "http://localhost:9/v1/chat/completions");
    assert_eq!(request.api_key, None);
    assert!(request.body.contains("\\\"before_cursor\\\":\\\"Hello\\\""));
}

#[tokio::test(start_paused = true)]
async fn transient_capture_retries_once_after_idle_and_stops_on_dismissal() {
    let host = FakeHost::with_text("Hello");
    host.retry_preflight.store(true, Ordering::SeqCst);
    let transport = FakeTransport::answering(" world");
    let (engine, _directory) = start(local_config(LOCAL), host.clone(), transport.clone());

    engine.activity(ActivityKind::Input);
    advance_ms(999).await;
    settle().await;
    assert_eq!(host.captures.load(Ordering::SeqCst), 1);
    assert!(transport.sent().is_empty());
    engine.dismiss();
    advance_ms(1).await;
    settle().await;
    assert_eq!(host.captures.load(Ordering::SeqCst), 1);

    engine.activity(ActivityKind::Input);
    advance_ms(1_000).await;
    settle().await;
    assert_eq!(host.captures.load(Ordering::SeqCst), 3);
    assert_eq!(transport.sent().len(), 1);
}

#[tokio::test(start_paused = true)]
async fn new_activity_cancels_the_request_and_keeps_one_in_flight() {
    let host = FakeHost::with_text("Hello");
    let transport = FakeTransport::answering(" world");
    let (engine, _directory) = start(local_config(LOCAL), host.clone(), transport.clone());

    for _ in 0..3 {
        engine.activity(ActivityKind::Input);
        advance_ms(1000).await;
        settle().await;
        assert_eq!(transport.in_flight.load(Ordering::SeqCst), 1);
        advance_ms(200).await;
        settle().await;
    }
    engine.activity(ActivityKind::CaretMoved);
    settle().await;
    assert_eq!(transport.in_flight.load(Ordering::SeqCst), 0);
    assert_eq!(transport.max_in_flight.load(Ordering::SeqCst), 1);
    assert_eq!(transport.cancelled.load(Ordering::SeqCst), 3);
    assert!(!host
        .events()
        .iter()
        .any(|e| matches!(e, Event::Suggestion(_))));
    assert_eq!(
        host.events(),
        [
            Event::Pending,
            Event::Hide,
            Event::Pending,
            Event::Hide,
            Event::Pending,
            Event::Hide
        ]
    );

    // Typing restarts the idle wait. Only the eligibility reads happen.
    let captures_before_typing = host.captures.load(Ordering::SeqCst);
    engine.activity(ActivityKind::Input);
    advance_ms(600).await;
    engine.activity(ActivityKind::Input);
    advance_ms(600).await;
    settle().await;
    assert_eq!(
        host.captures.load(Ordering::SeqCst),
        captures_before_typing + 2
    );
}

#[tokio::test(start_paused = true)]
async fn accept_inserts_the_suggestion_once() {
    let host = FakeHost::with_text("Hello");
    let transport = FakeTransport::answering(" world");
    let (engine, _directory) = start(local_config(LOCAL), host.clone(), transport);
    assert_eq!(engine.accept(), None);

    engine.activity(ActivityKind::Input);
    advance_ms(1000).await;
    advance_ms(500).await;
    settle().await;
    assert_eq!(
        engine.accept(),
        Some(Insertion {
            text: " world".into()
        })
    );
    assert_eq!(engine.accept(), None);
    assert_eq!(
        host.events(),
        [
            Event::Pending,
            Event::Suggestion(" world".into()),
            Event::Hide,
            Event::Insert(" world".into())
        ]
    );
}

#[tokio::test(start_paused = true)]
async fn failed_insertion_is_not_reported_as_accepted() {
    let host = FakeHost::with_text("Hello");
    host.reject_insert.store(true, Ordering::SeqCst);
    let (engine, _directory) = start(
        local_config(LOCAL),
        host.clone(),
        FakeTransport::answering(" world"),
    );
    engine.activity(ActivityKind::Input);
    advance_ms(1000).await;
    advance_ms(500).await;
    settle().await;
    assert_eq!(engine.accept(), None);
    assert_eq!(engine.accept(), None);
    assert_eq!(
        host.events(),
        [
            Event::Pending,
            Event::Suggestion(" world".into()),
            Event::Hide,
            Event::Insert(" world".into()),
            Event::Notice(Notice::RequestFailed {
                message: "The field refused the text.".into(),
            }),
        ]
    );
}

#[tokio::test(start_paused = true)]
async fn dismiss_hides_the_suggestion() {
    let host = FakeHost::with_text("Hello");
    let (engine, _directory) = start(
        local_config(LOCAL),
        host.clone(),
        FakeTransport::answering(" world"),
    );
    engine.activity(ActivityKind::Input);
    advance_ms(1000).await;
    advance_ms(500).await;
    settle().await;
    engine.dismiss();
    assert_eq!(host.events().last(), Some(&Event::Hide));
    assert_eq!(engine.accept(), None);
}

#[tokio::test(start_paused = true)]
async fn unredactable_sensitive_text_is_never_sent() {
    let host = FakeHost::with_text("password: hunter2");
    let transport = FakeTransport::answering("x");
    let (engine, _directory) = start(local_config(LOCAL), host.clone(), transport.clone());
    // Typing shows nothing yet: the notice waits for the pause, when it would have been sent.
    for _ in 0..3 {
        engine.activity(ActivityKind::Input);
        advance_ms(500).await;
        settle().await;
        assert!(host.events().is_empty());
    }
    advance_ms(500).await;
    settle().await;
    assert!(transport.sent().is_empty());
    assert_eq!(host.events(), [Event::Notice(Notice::SensitiveTextBlocked)]);
    assert_eq!(host.skipped.load(Ordering::SeqCst), 1);
    assert_eq!(host.scheduled.load(Ordering::SeqCst), 3);
}

#[tokio::test(start_paused = true)]
async fn redactable_sensitive_text_is_sent_redacted() {
    let host = FakeHost::with_text("Write to user@example.com and ");
    let transport = FakeTransport::answering("x");
    let (engine, _directory) = start(local_config(LOCAL), host.clone(), transport.clone());
    engine.activity(ActivityKind::Input);
    advance_ms(1000).await;
    settle().await;
    let body = &transport.sent()[0].body;
    assert!(body.contains("[redacted]") && !body.contains("user@example.com"));
    assert_eq!(host.notices(), [Notice::SensitiveTextProtected]);
}

#[tokio::test(start_paused = true)]
async fn remote_http_is_refused_and_https_needs_a_key() {
    let host = FakeHost::with_text("Hello");
    let transport = FakeTransport::answering("x");
    let (engine, _directory) = start(
        local_config("http://example.com/v1"),
        host.clone(),
        transport.clone(),
    );
    engine.activity(ActivityKind::Input);
    advance_ms(1000).await;
    settle().await;
    assert!(transport.sent().is_empty());
    assert!(matches!(
        host.notices().as_slice(),
        [Notice::RequestFailed { message }] if message.contains("HTTPS")
    ));

    let host = FakeHost::with_text("Hello");
    let (engine, _directory) = start(
        local_config("https://api.example.com/v1"),
        host.clone(),
        transport.clone(),
    );
    engine.activity(ActivityKind::Input);
    advance_ms(1000).await;
    settle().await;
    assert!(transport.sent().is_empty());
    assert_eq!(host.notices(), [Notice::ApiKeyMissing]);

    host.secret_set(
        "https://api.example.com/v1/chat/completions".into(),
        "sk-test".into(),
    )
    .unwrap();
    engine.activity(ActivityKind::Input);
    advance_ms(1000).await;
    settle().await;
    assert_eq!(transport.sent()[0].api_key.as_deref(), Some("sk-test"));
}

#[tokio::test(start_paused = true)]
async fn window_images_need_clean_ocr() {
    let image = |ocr: Option<&str>| WindowImage {
        jpeg: vec![1, 2, 3],
        text_angle: None,
        ocr: ocr.map(|text| {
            vec![OcrLine {
                text: text.into(),
                words: Vec::new(),
            }]
        }),
    };
    for (ocr, sent, notices) in [
        (Some("Inbox"), true, vec![]),
        (None, false, vec![]),
        (
            Some("Call 090-1234-5678"),
            false,
            vec![Notice::SensitiveImageOmitted],
        ),
    ] {
        let host = FakeHost::with_text("Hello");
        host.snapshot.lock().unwrap().as_mut().unwrap().image = Some(image(ocr));
        let transport = FakeTransport::answering("x");
        let (engine, _directory) = start(local_config(LOCAL), host.clone(), transport.clone());
        engine.activity(ActivityKind::Input);
        advance_ms(1000).await;
        settle().await;
        assert_eq!(
            transport.sent()[0]
                .body
                .contains("data:image/jpeg;base64,AQID"),
            sent,
            "{ocr:?}"
        );
        assert_eq!(host.notices(), notices, "{ocr:?}");
    }
}

#[tokio::test(start_paused = true)]
async fn image_rejection_retries_with_text_and_remembers_the_model() {
    assert_image_rejection_retries(400, "This model does not support image input").await;
    assert_image_rejection_retries(404, "No endpoints found that support image input").await;
}

async fn assert_image_rejection_retries(code: u16, message: &str) {
    let host = FakeHost::with_text("Hello");
    host.snapshot.lock().unwrap().as_mut().unwrap().image = Some(WindowImage {
        jpeg: vec![1, 2, 3],
        text_angle: None,
        ocr: Some(vec![OcrLine {
            text: "Inbox".into(),
            words: Vec::new(),
        }]),
    });
    let transport = FakeTransport::answering(" world");
    transport.queue.lock().unwrap().push(Err(SendError::Status {
        code,
        message: Some(message.into()),
    }));
    let (engine, _directory) = start(local_config(LOCAL), host.clone(), transport.clone());

    engine.activity(ActivityKind::Input);
    advance_ms(1000).await;
    settle().await;
    advance_ms(500).await;
    settle().await;
    advance_ms(500).await;
    settle().await;

    let sent = transport.sent();
    assert_eq!(sent.len(), 2);
    let first: Value = serde_json::from_str(&sent[0].body).unwrap();
    let retry: Value = serde_json::from_str(&sent[1].body).unwrap();
    assert_eq!(first["messages"][1]["content"][0]["type"], "image_url");
    assert_eq!(
        retry["messages"][1]["content"],
        first["messages"][1]["content"][1]["text"]
    );
    assert!(host.events().contains(&Event::Suggestion(" world".into())));
    assert!(host.notices().is_empty());

    engine.activity(ActivityKind::Input);
    advance_ms(1000).await;
    settle().await;
    let sent = transport.sent();
    assert_eq!(sent.len(), 3);
    let next: Value = serde_json::from_str(&sent[2].body).unwrap();
    assert!(next["messages"][1]["content"].is_string());
}

#[tokio::test(start_paused = true)]
async fn the_connection_check_finds_out_once_that_a_model_takes_no_images() {
    let host = FakeHost::with_text("Hello");
    host.snapshot.lock().unwrap().as_mut().unwrap().image = Some(WindowImage {
        jpeg: vec![1, 2, 3],
        text_angle: None,
        ocr: None,
    });
    let transport = FakeTransport::answering(" world");
    {
        let mut queue = transport.queue.lock().unwrap();
        queue.push(Ok(PredictionOutcome {
            candidate: Some(" blue".into()),
            truncated: false,
            interruption: None,
            body: String::new(),
        }));
        queue.push(Err(SendError::Status {
            code: 400,
            message: Some("This model does not support image input".into()),
        }));
    }
    let (engine, directory) = start(local_config(LOCAL), host.clone(), transport.clone());
    let (sender, receiver) = tokio::sync::oneshot::channel();
    engine.verify_connection(SettingsPatch::default(), None, move |result| {
        let _ = sender.send(result);
    });
    // A model without images still passes the check.
    assert!(receiver.await.unwrap().is_ok());
    assert_eq!(transport.sent().len(), 2);

    // The prediction sends no image, and nothing is retried.
    engine.activity(ActivityKind::Input);
    advance_ms(1000).await;
    settle().await;
    advance_ms(500).await;
    settle().await;
    let sent = transport.sent();
    assert_eq!(sent.len(), 3);
    let body: Value = serde_json::from_str(&sent[2].body).unwrap();
    assert!(body["messages"][1]["content"].is_string());
    assert!(host.events().contains(&Event::Suggestion(" world".into())));

    // The answer is kept, so a new run does not ask again either.
    drop(engine);
    let config_dir = directory.path().join("config");
    let paths = AppPaths {
        config_dir,
        data_dir: directory.path().join("data"),
    };
    let restarted = Engine::with_transport(
        paths,
        host.clone(),
        transport.clone(),
        tokio::runtime::Handle::current(),
    )
    .unwrap();
    restarted.activity(ActivityKind::Input);
    advance_ms(1000).await;
    settle().await;
    advance_ms(500).await;
    settle().await;
    let sent = transport.sent();
    assert_eq!(sent.len(), 4);
    let body: Value = serde_json::from_str(&sent[3].body).unwrap();
    assert!(body["messages"][1]["content"].is_string());
}

#[tokio::test(start_paused = true)]
async fn trigger_rules_skip_empty_fields_selections_and_text_after_the_caret() {
    for (before, after, selection, sent) in [
        ("Hello", "", true, false),
        ("Hello", "world", false, false),
        ("Hello", "  \nnext line", false, true),
        ("", "", false, false),
        ("  ", "\n\t", false, false),
        ("\u{fffc}\u{200b}", "\n\u{feff}", false, false),
        ("Earlier text\n", "", false, true),
        ("", "\nnext line", false, true),
        ("\u{1f642}", "", false, true),
    ] {
        let host = FakeHost::with_text(before);
        {
            let mut snapshot = host.snapshot.lock().unwrap();
            let snapshot = snapshot.as_mut().unwrap();
            snapshot.after = after.into();
            snapshot.has_selection = selection;
        }
        let transport = FakeTransport::answering("x");
        let config = local_config(LOCAL);
        let (engine, _directory) = start(config, host.clone(), transport.clone());
        engine.activity(ActivityKind::Input);
        advance_ms(1000).await;
        settle().await;
        assert_eq!(!transport.sent().is_empty(), sent, "{before:?} {after:?}");
        assert_eq!(host.skipped.load(Ordering::SeqCst), usize::from(!sent));
        assert_eq!(host.scheduled.load(Ordering::SeqCst), usize::from(sent));
    }
}

/// Reading a secret can wait on the OS (a Keychain prompt on a Mac), and the shell's own thread
/// calls `dismiss` and `activity` meanwhile, so the state lock must not be held across it.
#[tokio::test(start_paused = true)]
async fn secrets_are_read_without_the_state_lock() {
    let host = FakeHost::with_text("Hello");
    let transport = FakeTransport::answering("x");
    let (engine, _directory) = start(
        local_config("https://example.test/v1"),
        host.clone(),
        transport.clone(),
    );
    let engine_weak = Arc::downgrade(&engine);
    let asked = Arc::new(AtomicBool::new(false));
    let free = Arc::new(AtomicBool::new(false));
    *host.on_secret_get.lock().unwrap() = Some(Box::new({
        let (asked, free) = (asked.clone(), free.clone());
        move || {
            asked.store(true, Ordering::SeqCst);
            let Some(engine) = engine_weak.upgrade() else {
                return;
            };
            let (done, finished) = std::sync::mpsc::channel();
            std::thread::spawn(move || {
                engine.dismiss();
                let _ = done.send(());
            });
            let answered = finished.recv_timeout(Duration::from_secs(2)).is_ok();
            free.store(answered, Ordering::SeqCst);
        }
    }));
    engine.activity(ActivityKind::Input);
    advance_ms(1000).await;
    settle().await;
    assert!(asked.load(Ordering::SeqCst));
    assert!(free.load(Ordering::SeqCst));
    assert!(
        host.notices().is_empty(),
        "the cancelled preflight must not notify"
    );
    assert!(
        transport.sent().is_empty(),
        "the cancelled preflight must not send"
    );

    *host.on_secret_get.lock().unwrap() = None;
    engine.activity(ActivityKind::Input);
    advance_ms(1000).await;
    settle().await;
    assert_eq!(host.notices(), vec![Notice::ApiKeyMissing]);
    assert!(transport.sent().is_empty());
}

#[tokio::test(start_paused = true)]
async fn failures_hide_and_notify() {
    let host = FakeHost::with_text("Hello");
    let transport = FakeTransport::answering("x");
    *transport.outcome.lock().unwrap() = Err(SendError::Status {
        code: 500,
        message: None,
    });
    let (engine, _directory) = start(local_config(LOCAL), host.clone(), transport.clone());
    engine.activity(ActivityKind::Input);
    advance_ms(1000).await;
    advance_ms(500).await;
    settle().await;
    assert_eq!(
        host.events(),
        [
            Event::Pending,
            Event::Hide,
            Event::Notice(Notice::RequestFailed {
                message: "API HTTP 500".into()
            })
        ]
    );

    *transport.outcome.lock().unwrap() = Ok(PredictionOutcome {
        candidate: None,
        truncated: true,
        interruption: None,
        body: String::new(),
    });
    engine.activity(ActivityKind::Input);
    advance_ms(1000).await;
    advance_ms(500).await;
    settle().await;
    assert_eq!(
        host.events().last(),
        Some(&Event::Notice(Notice::OutputLimitReached))
    );
}

#[tokio::test(start_paused = true)]
async fn settings_updates_are_saved_and_pausing_stops_predictions() {
    let host = FakeHost::with_text("Hello");
    let transport = FakeTransport::answering(" world");
    let (engine, directory) = start(local_config(LOCAL), host.clone(), transport.clone());

    engine
        .update_settings(SettingsPatch {
            model: Some("other".into()),
            ..SettingsPatch::default()
        })
        .unwrap();
    let saved = ConfigFile::load(&directory.path().join("config").join("config.toml")).unwrap();
    assert_eq!(saved.openai.model.as_deref(), Some("other"));
    assert_eq!(saved.openai.base_url.as_deref(), Some(LOCAL));

    // Finishing the first-run guide is remembered, and later changes keep it.
    assert!(!engine.settings().welcomed);
    engine
        .update_settings(SettingsPatch {
            welcomed: Some(true),
            ..SettingsPatch::default()
        })
        .unwrap();
    engine
        .update_settings(SettingsPatch {
            model: Some("another".into()),
            ..SettingsPatch::default()
        })
        .unwrap();
    assert!(engine.settings().welcomed);
    let saved = ConfigFile::load(&directory.path().join("config").join("config.toml")).unwrap();
    assert_eq!(saved.welcomed, Some(true));

    assert!(engine
        .update_settings(SettingsPatch {
            provider: Some(Provider::OpenAi),
            base_url: Some("https://user:pass@example.com/v1".into()),
            ..SettingsPatch::default()
        })
        .is_err());
    let unchanged = ConfigFile::load(&directory.path().join("config").join("config.toml")).unwrap();
    assert_eq!(unchanged, saved);

    engine
        .update_settings(SettingsPatch {
            paused: Some(true),
            ..SettingsPatch::default()
        })
        .unwrap();
    engine.activity(ActivityKind::Input);
    advance_ms(2000).await;
    settle().await;
    assert_eq!(host.captures.load(Ordering::SeqCst), 0);
    assert!(transport.sent().is_empty());
}

#[tokio::test(start_paused = true)]
async fn prediction_does_not_depend_on_the_installer_consent_flag() {
    let host = FakeHost::with_text("Hello");
    let transport = FakeTransport::answering(" world");
    let config = local_config(LOCAL);
    let (engine, _directory) = start(config, host.clone(), transport.clone());

    engine.activity(ActivityKind::Input);
    advance_ms(2000).await;
    settle().await;
    assert_eq!(host.captures.load(Ordering::SeqCst), 2);
    assert_eq!(transport.sent().len(), 1);
}

#[tokio::test(start_paused = true)]
async fn memory_is_sent_redacted_as_fixed_context() {
    let host = FakeHost::with_text("Hello");
    let transport = FakeTransport::answering("x");
    let directory = tempfile::tempdir().unwrap();
    let paths = AppPaths {
        config_dir: directory.path().join("config"),
        data_dir: directory.path().join("data"),
    };
    local_config(LOCAL).save(&paths.config_file()).unwrap();
    std::fs::write(paths.memory_file(), "Contact: test@example.invalid").unwrap();
    let engine = Engine::with_transport(
        paths,
        host.clone(),
        transport.clone(),
        tokio::runtime::Handle::current(),
    )
    .unwrap();
    engine.activity(ActivityKind::Input);
    advance_ms(1000).await;
    settle().await;
    let body: Value = serde_json::from_str(&transport.sent()[0].body).unwrap();
    assert_eq!(
        body["messages"][1]["content"],
        "{\"memory\":\"Contact: [redacted]\"}"
    );
    assert_eq!(host.notices(), [Notice::SensitiveTextProtected]);
}

#[test]
fn new_starts_its_own_runtime_and_shuts_down() {
    let directory = tempfile::tempdir().unwrap();
    let paths = AppPaths {
        config_dir: directory.path().join("config"),
        data_dir: directory.path().join("data"),
    };
    let host = FakeHost::with_text("Hello");
    let engine = Engine::new(paths.clone(), host).unwrap();
    engine.activity(ActivityKind::Input);
    drop(engine);

    std::fs::create_dir_all(&paths.config_dir).unwrap();
    std::fs::write(paths.config_file(), "provider = \"gemini\"\n").unwrap();
    assert!(matches!(
        Engine::new(paths, FakeHost::with_text("")),
        Err(TsuzukiError::Settings { .. })
    ));
}

fn white_jpeg(width: u32, height: u32) -> Vec<u8> {
    let bitmap = image::RgbImage::from_pixel(width, height, image::Rgb([255, 255, 255]));
    let mut output = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut output, 90)
        .encode(
            bitmap.as_raw(),
            width,
            height,
            image::ExtendedColorType::Rgb8,
        )
        .unwrap();
    output
}

/// The first attached JPEG of a sent OpenAI request body.
fn sent_image(body: &str) -> Option<image::RgbImage> {
    use base64::Engine as _;
    let value: Value = serde_json::from_str(body).unwrap();
    let messages = value["messages"].as_array().unwrap();
    let url = messages.last().unwrap()["content"][0]["image_url"]["url"].as_str()?;
    let data = url.strip_prefix("data:image/jpeg;base64,")?;
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(data)
        .unwrap();
    Some(image::load_from_memory(&bytes).unwrap().to_rgb8())
}

#[tokio::test(start_paused = true)]
async fn sensitive_window_text_is_blacked_out_before_sending() {
    let host = FakeHost::with_text("Hello");
    let word = |text: &str, x: i32, y: i32| crate::host::OcrWord {
        text: text.into(),
        bounds: Rect {
            x,
            y,
            width: 60,
            height: 12,
        },
    };
    host.snapshot.lock().unwrap().as_mut().unwrap().image = Some(WindowImage {
        jpeg: white_jpeg(300, 120),
        text_angle: None,
        ocr: Some(vec![
            OcrLine {
                text: "Inbox".into(),
                words: vec![word("Inbox", 10, 10)],
            },
            OcrLine {
                text: "Call 090-1234-5678".into(),
                words: vec![word("Call", 100, 60), word("090-1234-5678", 170, 60)],
            },
        ]),
    });
    let transport = FakeTransport::answering("x");
    let mut config = local_config(LOCAL);
    config.options = ConfigFile::parse("[options]\nsend_window_image = false\n")
        .unwrap()
        .options;
    let (engine, _directory) = start(config, host.clone(), transport.clone());
    engine.activity(ActivityKind::Input);
    advance_ms(1000).await;
    settle().await;

    let image = sent_image(&transport.sent()[0].body).expect("the image is sent");
    assert!(image.get_pixel(120, 66).0.iter().all(|c| *c < 40));
    assert!(image.get_pixel(200, 66).0.iter().all(|c| *c < 40));
    assert!(image.get_pixel(30, 16).0.iter().all(|c| *c > 215));
    assert_eq!(host.notices(), [Notice::SensitiveImageRedacted]);
}

#[tokio::test(start_paused = true)]
async fn legacy_request_logging_setting_does_not_save_predictions() {
    let host = FakeHost::with_text("Hello");
    let transport = FakeTransport::answering(" world");
    let mut config = local_config(LOCAL);
    config.options = ConfigFile::parse("[options]\nsave_requests = true\n")
        .unwrap()
        .options;
    let (engine, directory) = start(config, host.clone(), transport.clone());

    engine.activity(ActivityKind::Input);
    advance_ms(1000).await;
    advance_ms(500).await;
    settle().await;
    assert!(!directory.path().join("data").join("logs").exists());
    assert_eq!(transport.sent().len(), 1);
    assert!(host
        .events()
        .iter()
        .any(|event| matches!(event, Event::Suggestion(..))));
}

#[tokio::test(start_paused = true)]
async fn request_logs_from_older_versions_are_deleted_at_start() {
    let directory = tempfile::tempdir().unwrap();
    let paths = AppPaths {
        config_dir: directory.path().join("config"),
        data_dir: directory.path().join("data"),
    };
    let logs = paths.logs_dir();
    std::fs::create_dir_all(logs.join("20000101_000000_001")).unwrap();
    std::fs::create_dir_all(logs.join("not-a-log")).unwrap();
    local_config(LOCAL).save(&paths.config_file()).unwrap();
    let _engine = Engine::with_transport(
        paths,
        FakeHost::with_text("Hello"),
        FakeTransport::answering(" world"),
        tokio::runtime::Handle::current(),
    )
    .unwrap();
    assert!(!logs.join("20000101_000000_001").exists());
    assert!(logs.join("not-a-log").exists());
}

#[tokio::test(start_paused = true)]
async fn a_custom_system_prompt_is_sent_and_an_empty_one_restores_the_default() {
    let host = FakeHost::with_text("Hello");
    let transport = FakeTransport::answering(" world");
    let (engine, _directory) = start(local_config(LOCAL), host, transport.clone());
    engine
        .update_settings(SettingsPatch {
            system_prompt: Some("Only continue the text.".into()),
            ..SettingsPatch::default()
        })
        .unwrap();
    assert_eq!(
        engine.settings().system_prompt.as_deref(),
        Some("Only continue the text.")
    );
    engine.activity(ActivityKind::Input);
    advance_ms(1000).await;
    settle().await;
    assert!(transport.sent()[0].body.contains("Only continue the text."));

    engine
        .update_settings(SettingsPatch {
            system_prompt: Some(String::new()),
            ..SettingsPatch::default()
        })
        .unwrap();
    assert_eq!(engine.settings().system_prompt, None);
}

#[tokio::test(start_paused = true)]
async fn an_answer_without_a_candidate_is_reported() {
    let host = FakeHost::with_text("Hello");
    let transport = FakeTransport::answering("x");
    *transport.outcome.lock().unwrap() = Ok(PredictionOutcome {
        candidate: None,
        truncated: false,
        interruption: None,
        body: String::new(),
    });
    let (engine, _directory) = start(local_config(LOCAL), host.clone(), transport);
    engine.activity(ActivityKind::Input);
    advance_ms(1000).await;
    advance_ms(500).await;
    settle().await;
    assert_eq!(host.notices(), [Notice::NoCandidate]);
    assert_eq!(host.events().first(), Some(&Event::Pending));
}

#[tokio::test(start_paused = true)]
async fn an_interrupted_answer_gives_its_reason_once() {
    let host = FakeHost::with_text("Hello");
    let transport = FakeTransport::answering("x");
    *transport.outcome.lock().unwrap() = Ok(PredictionOutcome {
        candidate: None,
        truncated: false,
        interruption: Some(crate::Interruption::Filtered),
        body: String::new(),
    });
    let (engine, _directory) = start(local_config(LOCAL), host.clone(), transport);
    for _ in 0..2 {
        engine.activity(ActivityKind::Input);
        advance_ms(1000).await;
        advance_ms(500).await;
        settle().await;
    }
    assert_eq!(host.notices(), [Notice::ResponseFiltered]);
}

/// Captures log lines for the test below. A process has one logger, so it is shared; the test
/// looks for text that only it uses.
struct Capture;

static LOG_LINES: Mutex<Vec<String>> = Mutex::new(Vec::new());
static CONTENT_ON: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

impl log::Log for Capture {
    fn enabled(&self, metadata: &log::Metadata) -> bool {
        metadata.target() != CONTENT_LOG_TARGET || CONTENT_ON.load(Ordering::SeqCst)
    }
    fn log(&self, record: &log::Record) {
        if self.enabled(record.metadata()) {
            LOG_LINES
                .lock()
                .unwrap()
                .push(format!("{}|{}", record.target(), record.args()));
        }
    }
    fn flush(&self) {}
}

#[tokio::test(start_paused = true)]
async fn events_are_logged_and_private_text_only_when_asked() {
    let _ = log::set_logger(&Capture);
    log::set_max_level(log::LevelFilter::Info);
    let lines_with = |needle: &str| {
        LOG_LINES
            .lock()
            .unwrap()
            .iter()
            .filter(|line| line.contains(needle))
            .cloned()
            .collect::<Vec<_>>()
    };

    // Content logging off: the events appear, the text does not.
    CONTENT_ON.store(false, Ordering::SeqCst);
    let host = FakeHost::with_text("log-input-off-xyz");
    let transport = FakeTransport::answering(" log-candidate-off-xyz");
    let (engine, _directory) = start(local_config(LOCAL), host, transport);
    engine.activity(ActivityKind::Input);
    advance_ms(1000).await;
    advance_ms(500).await;
    settle().await;
    assert!(lines_with("log-input-off-xyz").is_empty());
    assert!(lines_with("log-candidate-off-xyz").is_empty());
    let timing = lines_with("prediction timing context_lookup_ms=");
    assert!(
        timing.iter().any(|line| line.contains("api_elapsed_ms=")),
        "{timing:?}"
    );
    assert!(!lines_with("prediction requested").is_empty());

    // Cancelling a request in flight is logged.
    let before = lines_with("prediction cancelled").len();
    engine.activity(ActivityKind::Input);
    advance_ms(1000).await;
    settle().await;
    engine.activity(ActivityKind::Input);
    settle().await;
    assert!(lines_with("prediction cancelled").len() > before);

    // Content logging on: the sent input and the candidate appear, with the content target.
    CONTENT_ON.store(true, Ordering::SeqCst);
    let host = FakeHost::with_text("log-input-on-xyz");
    let transport = FakeTransport::answering(" log-candidate-on-xyz");
    let (engine, _directory) = start(local_config(LOCAL), host, transport);
    engine.activity(ActivityKind::Input);
    advance_ms(1000).await;
    advance_ms(500).await;
    settle().await;
    let input = lines_with("log-input-on-xyz");
    assert!(
        input
            .iter()
            .any(|line| line.starts_with("tsuzuki::content|input ")),
        "{input:?}"
    );
    assert!(lines_with("log-candidate-on-xyz")
        .iter()
        .any(|line| line.starts_with("tsuzuki::content|prediction \" log-candidate-on-xyz\"")));
    CONTENT_ON.store(false, Ordering::SeqCst);
}

fn status(code: u16, message: Option<&str>) -> SendError {
    SendError::Status {
        code,
        message: message.map(str::to_owned),
    }
}

#[test]
fn tells_rate_limits_and_used_up_credit_from_other_failures() {
    use super::limit_notice;
    for (error, expected) in [
        (status(429, Some("Rate limit reached for requests")), Some(Notice::RateLimited)),
        (status(429, None), Some(Notice::RateLimited)),
        (status(429, Some("Rate limited")), Some(Notice::RateLimited)),
        // OpenAI answers 429 when the quota is gone.
        (
            status(429, Some("You exceeded your current quota, please check your plan and billing details.")),
            Some(Notice::CreditsExhausted),
        ),
        (status(402, None), Some(Notice::CreditsExhausted)),
        (status(402, Some("Insufficient Balance")), Some(Notice::CreditsExhausted)),
        // Anthropic answers 400 when the credit balance is too low.
        (
            status(400, Some("Your credit balance is too low to access the Anthropic API.")),
            Some(Notice::CreditsExhausted),
        ),
        (
            status(403, Some("Your team has either used all available credits or reached its monthly spending limit.")),
            Some(Notice::CreditsExhausted),
        ),
        (status(400, Some("Invalid model name")), None),
        (status(403, Some("Forbidden")), None),
        (status(401, Some("Incorrect API key")), None),
        (status(503, Some("overloaded")), None),
        (SendError::Network("timed out".into()), None),
        (SendError::Refused("An API key is required.".into()), None),
    ] {
        assert_eq!(limit_notice(&error), expected, "{error:?}");
    }
}

#[tokio::test(start_paused = true)]
async fn a_rate_limit_or_used_up_credit_is_reported_once_while_it_lasts() {
    let host = FakeHost::with_text("Hello");
    let transport = FakeTransport::answering("x");
    let (engine, _directory) = start(local_config(LOCAL), host.clone(), transport.clone());
    let fail_with = |error: SendError| *transport.outcome.lock().unwrap() = Err(error);

    // A pause in typing makes a request, which fails.
    fail_with(status(429, Some("Rate limit reached")));
    for _ in 0..3 {
        engine.activity(ActivityKind::Input);
        advance_ms(1000).await;
        advance_ms(500).await;
        settle().await;
    }
    assert_eq!(transport.sent().len(), 3, "every pause still tries");
    assert_eq!(
        host.notices(),
        [Notice::RateLimited],
        "but the user is told once"
    );

    // Another kind of limit is a different notice, and other failures are not held back.
    fail_with(status(402, Some("Insufficient Balance")));
    engine.activity(ActivityKind::Input);
    advance_ms(1000).await;
    advance_ms(500).await;
    settle().await;
    fail_with(status(503, Some("overloaded")));
    for _ in 0..2 {
        engine.activity(ActivityKind::Input);
        advance_ms(1000).await;
        advance_ms(500).await;
        settle().await;
    }
    let overloaded = || Notice::RequestFailed {
        message: "API HTTP 503: overloaded".into(),
    };
    assert_eq!(
        host.notices(),
        [
            Notice::RateLimited,
            Notice::CreditsExhausted,
            overloaded(),
            overloaded()
        ]
    );
}

// Sign in with ChatGPT.

mod chatgpt {
    use super::*;
    use crate::chatgpt::tests::{
        browse, failure, id_token, ok, query_of, service, sign_in, tokens, CLIENT_ID,
    };
    use crate::chatgpt::RESPONSES_ENDPOINT;
    use crate::settings::Options;

    fn config(consent: bool) -> ConfigFile {
        ConfigFile {
            provider: Some("chatgpt".into()),
            chatgpt: Endpoint {
                // Not used: the address is fixed.
                base_url: Some("http://localhost:9/v1".into()),
                model: Some("gpt-6.2-sol".into()),
            },
            options: Options {
                chatgpt_consent: consent.then_some(true),
                ..Options::default()
            },
            ..ConfigFile::default()
        }
    }

    fn signed_in_host() -> Arc<FakeHost> {
        let host = FakeHost::with_text("Hello");
        sign_in(host.as_ref());
        host
    }

    async fn type_and_wait(engine: &Engine) {
        engine.activity(ActivityKind::Input);
        advance_ms(1000).await;
        advance_ms(500).await;
        settle().await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn isolated_engines_share_one_chatgpt_token_refresh() {
        let mock = service().await;
        mock.set("/token", vec![ok(json!({"access_token":"at-shared", "refresh_token":"rt-rotated", "expires_in":3600}))]);
        let secret_host = signed_in_host();
        let sign_in = SignInSession::new(secret_host.clone()).unwrap();
        sign_in.inner.set_endpoints(mock.endpoints());
        for _ in 0..2 {
            let host = FakeHost::with_text("Hello");
            let transport = FakeTransport::answering(" world");
            let directory = tempfile::tempdir().unwrap();
            let paths = AppPaths {
                config_dir: directory.path().join("config"),
                data_dir: directory.path().join("data"),
            };
            config(true).save(&paths.config_file()).unwrap();
            let engine = Engine::with_transport_and_sign_in(
                paths,
                host.clone(),
                transport.clone(),
                tokio::runtime::Handle::current(),
                &sign_in,
            )
            .unwrap();
            engine.activity(ActivityKind::Input);
            wait_for_events(&host, |events| {
                events.contains(&Event::Suggestion(" world".into()))
            })
            .await;
            assert_eq!(transport.sent()[0].api_key.as_deref(), Some("at-shared"));
        }
        assert_eq!(mock.to("/token").len(), 1);
        assert!(secret_host
            .secrets
            .lock()
            .unwrap()
            .values()
            .any(|value| value.contains("rt-rotated")));
    }

    #[tokio::test(start_paused = true)]
    async fn nothing_is_sent_without_the_consent_and_a_sign_in() {
        // Signed in, but the user never agreed to background predictions.
        let host = signed_in_host();
        let transport = FakeTransport::answering(" world");
        let (engine, _directory) = start(config(false), host.clone(), transport.clone());
        engine.chatgpt.seed_token("at-seeded");
        type_and_wait(&engine).await;
        assert!(transport.sent().is_empty());
        assert_eq!(host.notices(), [Notice::SignInRequired]);

        // Agreed, but not signed in. Typing alone does not show it; the pause does.
        let host = FakeHost::with_text("Hello");
        let transport = FakeTransport::answering(" world");
        let (engine, _directory) = start(config(true), host.clone(), transport.clone());
        engine.activity(ActivityKind::Input);
        advance_ms(500).await;
        settle().await;
        assert!(host.notices().is_empty());
        type_and_wait(&engine).await;
        assert!(transport.sent().is_empty());
        assert_eq!(host.notices(), [Notice::SignInRequired]);

        // Later pauses do not repeat it within a minute, but do after one.
        for _ in 0..3 {
            type_and_wait(&engine).await;
        }
        assert_eq!(host.notices(), [Notice::SignInRequired]);
        advance_ms(60_000).await;
        type_and_wait(&engine).await;
        assert_eq!(
            host.notices(),
            [Notice::SignInRequired, Notice::SignInRequired]
        );
    }

    #[tokio::test(start_paused = true)]
    async fn the_claude_catalog_uses_the_key_saved_for_chat_completions() {
        let host = FakeHost::with_text("Hello");
        host.secret_set(
            "https://api.anthropic.com/v1/chat/completions".into(),
            "sk-test".into(),
        )
        .unwrap();
        let transport = FakeTransport::answering(" world");
        let (engine, _directory) = start(config(true), host, transport.clone());
        let (sender, receiver) = tokio::sync::oneshot::channel();
        engine.list_models(
            Provider::OpenAi,
            Some("https://api.anthropic.com/v1"),
            move |result| {
                let _ = sender.send(result);
            },
        );

        assert_eq!(receiver.await.unwrap().unwrap()[0].id, "example-model");
        let requests = transport.model_requests.lock().unwrap();
        assert_eq!(requests[0].provider, Provider::Anthropic);
        assert_eq!(requests[0].endpoint, CLAUDE_MODELS_ENDPOINT);
        assert_eq!(requests[0].api_key.as_deref(), Some("sk-test"));
    }

    #[tokio::test(start_paused = true)]
    async fn the_chatgpt_catalog_uses_the_sign_in_token_and_fixed_address() {
        let transport = FakeTransport::answering(" world");
        let (engine, _directory) = start(
            config(true),
            FakeHost::with_text("Hello"),
            transport.clone(),
        );
        let (sender, receiver) = tokio::sync::oneshot::channel();
        engine.list_models(Provider::ChatGpt, None, move |result| {
            let _ = sender.send(result);
        });
        assert!(receiver.await.unwrap().is_err());
        assert!(transport.model_requests.lock().unwrap().is_empty());

        engine.chatgpt.seed_token("at-seeded");
        let (sender, receiver) = tokio::sync::oneshot::channel();
        engine.list_models(
            Provider::ChatGpt,
            Some("https://example.invalid/v1"),
            move |result| {
                let _ = sender.send(result);
            },
        );
        assert_eq!(receiver.await.unwrap().unwrap()[0].id, "example-model");
        let requests = transport.model_requests.lock().unwrap();
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].endpoint, crate::chatgpt::MODELS_ENDPOINT);
        assert_eq!(requests[0].api_key.as_deref(), Some("at-seeded"));
    }

    #[tokio::test(start_paused = true)]
    async fn the_chatgpt_connection_check_requires_sign_in_and_sends_a_prediction() {
        let host = FakeHost::with_text("Private editor text");
        let transport = FakeTransport::answering(" blue");
        let (engine, _directory) = start(config(false), host.clone(), transport.clone());
        let check = || {
            let (sender, receiver) = tokio::sync::oneshot::channel();
            engine.verify_connection(
                SettingsPatch {
                    provider: Some(Provider::ChatGpt),
                    model: Some("gpt-6.2-sol".into()),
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
            check().await.unwrap().unwrap_err(),
            "Sign in to ChatGPT again."
        );
        assert!(transport.sent().is_empty());
        engine.chatgpt.seed_token("at-seeded");
        assert_eq!(check().await.unwrap(), Ok(Provider::ChatGpt));
        let requests = transport.sent();
        // The text check, then the check with a small picture.
        assert_eq!(requests.len(), 2);
        assert!(requests[1].body.contains("input_image"));
        assert_eq!(requests[0].endpoint, RESPONSES_ENDPOINT);
        assert_eq!(requests[0].api_key.as_deref(), Some("at-seeded"));
        assert!(requests[0].body.contains("The sky is"));
        assert!(!requests[0].body.contains("Private editor text"));
        assert!(host.events().is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn a_prediction_goes_to_the_responses_api_with_the_access_token() {
        let host = signed_in_host();
        let transport = FakeTransport::answering(" world");
        let (engine, _directory) = start(config(true), host.clone(), transport.clone());
        engine.chatgpt.seed_token("at-seeded");
        type_and_wait(&engine).await;
        assert_eq!(
            host.events(),
            [Event::Pending, Event::Suggestion(" world".into())]
        );
        let request = &transport.sent()[0];
        // Only OpenAI's own address, whatever base URL the file holds.
        assert_eq!(request.provider, Provider::ChatGpt);
        assert_eq!(request.endpoint, RESPONSES_ENDPOINT);
        assert_eq!(request.api_key.as_deref(), Some("at-seeded"));
        let body: Value = serde_json::from_str(&request.body).unwrap();
        assert_eq!(body["model"], "gpt-6.2-sol");
        assert_eq!(body["store"], false);
        assert_eq!(body["stream"], true);
        assert!(body.get("reasoning").is_none());
        assert!(body["instructions"]
            .as_str()
            .unwrap()
            .contains("before_cursor"));
        let input = body["input"].as_array().unwrap();
        assert_eq!(input[0]["role"], "user");
        assert!(input[0]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("\"before_cursor\":\"Hello\""));
        // Fields that the service refuses, and chat-style messages, are not there.
        for field in [
            "messages",
            "system",
            "max_output_tokens",
            "max_tokens",
            "max_completion_tokens",
            "temperature",
            "top_p",
        ] {
            assert!(body.get(field).is_none(), "{field}");
        }
        // The token is not in the saved settings or the request body.
        assert!(!request.body.contains("at-seeded"));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn dismissing_a_prediction_during_refresh_keeps_the_sign_in() {
        let mock = service().await;
        let gate = Arc::new(tokio::sync::Notify::new());
        mock.set(
            "/token",
            vec![
                ok(json!({"access_token": "at-new", "refresh_token": "rt-new", "expires_in": 3600}))
                    .gated(gate.clone()),
                failure(400, json!({"error": "invalid_grant"})),
            ],
        );
        let host = signed_in_host();
        let transport = FakeTransport::answering(" world");
        let (engine, _directory) = start(config(true), host.clone(), transport.clone());
        engine.chatgpt.set_endpoints(mock.endpoints());
        engine.activity(ActivityKind::Input);
        tokio::time::timeout(Duration::from_secs(5), async {
            while mock.to("/token").is_empty() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap();
        engine.dismiss();
        gate.notify_one();
        // Wait for the detached renewal, but do not start another prediction yet.
        assert_eq!(engine.chatgpt.access_token(None).await.unwrap(), "at-new");
        assert!(transport.sent().is_empty());
        assert!(host.notices().is_empty());

        engine.activity(ActivityKind::Input);
        wait_for_events(&host, |events| {
            events.contains(&Event::Suggestion(" world".into()))
        })
        .await;
        assert_eq!(mock.to("/token").len(), 1);
        assert_eq!(transport.sent().len(), 1);
        assert_eq!(transport.sent()[0].api_key.as_deref(), Some("at-new"));
        assert!(engine.chatgpt_connected());
        assert!(host.notices().is_empty());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_token_the_api_refuses_is_replaced_once_and_then_the_user_is_asked_to_sign_in() {
        let mock = service().await;
        mock.set(
            "/token",
            vec![
                ok(json!({"access_token": "at-1", "refresh_token": "rt-1", "expires_in": 3600})),
                ok(json!({"access_token": "at-2", "refresh_token": "rt-2", "expires_in": 3600})),
                ok(json!({"access_token": "at-3", "refresh_token": "rt-3", "expires_in": 3600})),
            ],
        );
        let host = signed_in_host();
        let transport = FakeTransport::answering(" world");
        transport.queue.lock().unwrap().extend([
            Err(status(401, Some("expired"))),
            Ok(transport.outcome.lock().unwrap().clone().unwrap()),
        ]);
        let (engine, _directory) = start(config(true), host.clone(), transport.clone());
        engine.chatgpt.set_endpoints(mock.endpoints());
        engine.activity(ActivityKind::Input);
        wait_for_events(&host, |events| {
            events.contains(&Event::Suggestion(" world".into()))
        })
        .await;
        let keys: Vec<_> = transport
            .sent()
            .iter()
            .map(|request| request.api_key.clone().unwrap())
            .collect();
        assert_eq!(keys, ["at-1", "at-2"]);
        assert!(host.notices().is_empty());

        // The renewed token is refused too: the user signs in again.
        engine.dismiss();
        transport.requests.lock().unwrap().clear();
        transport
            .queue
            .lock()
            .unwrap()
            .extend([Err(status(401, Some("no"))), Err(status(401, Some("no")))]);
        engine.activity(ActivityKind::Input);
        wait_for_events(&host, |events| {
            events.contains(&Event::Notice(Notice::SignInRequired))
        })
        .await;
        assert_eq!(transport.sent().len(), 2);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_sign_in_the_service_no_longer_accepts_is_reported_and_removed() {
        let mock = service().await;
        mock.set(
            "/token",
            vec![failure(400, json!({"error": "invalid_grant"}))],
        );
        let host = signed_in_host();
        let transport = FakeTransport::answering(" world");
        let (engine, _directory) = start(config(true), host.clone(), transport.clone());
        engine.chatgpt.set_endpoints(mock.endpoints());
        assert!(engine.chatgpt_connected());
        engine.activity(ActivityKind::Input);
        wait_for_events(&host, |events| {
            events.contains(&Event::Notice(Notice::SignInRequired))
        })
        .await;
        assert!(transport.sent().is_empty());
        assert!(!engine.chatgpt_connected());
    }

    #[tokio::test(start_paused = true)]
    async fn a_used_up_plan_is_reported_as_a_usage_limit_once() {
        let host = signed_in_host();
        let transport = FakeTransport::answering("x");
        let (engine, _directory) = start(config(true), host.clone(), transport.clone());
        engine.chatgpt.seed_token("at-seeded");
        let fail_with = |error: SendError| *transport.outcome.lock().unwrap() = Err(error);
        fail_with(SendError::Failed {
            code: Some("subscription_sharing_usage_limit_exceeded".into()),
            message: Some("You have reached your usage limit.".into()),
        });
        for _ in 0..3 {
            type_and_wait(&engine).await;
        }
        assert_eq!(transport.sent().len(), 3);
        assert_eq!(host.notices(), [Notice::UsageLimitReached]);
        // A plan has no credit: a quota answer is the same usage limit, so it is not told again.
        fail_with(status(429, Some("You exceeded your current quota")));
        type_and_wait(&engine).await;
        assert_eq!(transport.sent().len(), 4);
        assert_eq!(host.notices(), [Notice::UsageLimitReached]);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn signing_in_and_out_through_the_engine() {
        let mock = service().await;
        let host = FakeHost::with_text("Hello");
        let transport = FakeTransport::answering(" world");
        let (engine, _directory) = start(config(false), host.clone(), transport);
        engine.chatgpt.set_endpoints(mock.endpoints());
        assert!(!engine.chatgpt_connected());

        let opened = Arc::new(Mutex::new(None::<String>));
        let outcome = Arc::new(Mutex::new(None::<Result<(), String>>));
        let (seen, sink) = (opened.clone(), outcome.clone());
        let _login = engine
            .browser_login(
                "chatgpt",
                move |url| {
                    *seen.lock().unwrap() = Some(url.to_owned());
                    Ok(())
                },
                move |result| *sink.lock().unwrap() = Some(result),
            )
            .unwrap();
        let url = opened
            .lock()
            .unwrap()
            .clone()
            .expect("the browser was asked to open");
        assert!(url.starts_with("https://auth.example.test/authorize?"));
        // The browser comes back with the code and the client id that the service issued.
        let nonce = query_of(&url, "nonce").unwrap();
        mock.set("/token", vec![tokens(&id_token(&nonce))]);
        let redirect = query_of(&url, "redirect_uri").unwrap();
        let state = query_of(&url, "state").unwrap();
        browse(
            &redirect,
            &format!("code=c&state={state}&client_id={CLIENT_ID}"),
        )
        .await;
        for _ in 0..200 {
            if outcome.lock().unwrap().is_some() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(outcome.lock().unwrap().take(), Some(Ok(())));
        assert!(engine.chatgpt_connected());

        // Signing out revokes the token, removes the sign-in, and takes the consent back.
        engine
            .update_settings(SettingsPatch {
                chatgpt_consent: Some(true),
                ..SettingsPatch::default()
            })
            .unwrap();
        assert!(engine.settings().chatgpt_consent);
        let (sink, receive) = std::sync::mpsc::channel();
        engine.chatgpt_disconnect(move |result| sink.send(result).unwrap());
        let revoked = receive.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(revoked, Ok(true));
        assert!(!engine.chatgpt_connected());
        assert!(!engine.settings().chatgpt_consent);
        assert_eq!(body_param(&mock.to("/revoke")[0], "token"), "rt-1");
    }

    fn body_param(request: &str, name: &str) -> String {
        crate::chatgpt::tests::body_of(request)[name].clone()
    }

    async fn wait_for_events(host: &FakeHost, done: impl Fn(&[Event]) -> bool) {
        for _ in 0..500 {
            if done(&host.events()) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("timed out; events: {:?}", host.events());
    }

    #[test]
    fn browser_login_knows_the_chatgpt_service() {
        assert!(crate::login_service_ids().contains(&"chatgpt"));
        assert!(crate::service_presets()
            .iter()
            .any(|preset| preset.id == "chatgpt" && preset.provider == Provider::ChatGpt));
    }
}

#[test]
fn tells_the_chatgpt_failures_from_each_other() {
    use super::limit_notice;
    let failed = |code: &str, message: &str| SendError::Failed {
        code: Some(code.into()),
        message: Some(message.into()),
    };
    for (error, expected) in [
        (
            failed("subscription_sharing_usage_limit_exceeded", "x"),
            Some(Notice::UsageLimitReached),
        ),
        (
            failed("usage_limit_reached", ""),
            Some(Notice::UsageLimitReached),
        ),
        (
            failed("rate_limit_exceeded", "slow"),
            Some(Notice::RateLimited),
        ),
        (failed("invalid_token", "bad"), Some(Notice::SignInRequired)),
        (failed("server_error", "oops"), None),
        (SendError::SignInRequired, Some(Notice::SignInRequired)),
    ] {
        assert_eq!(limit_notice(&error), expected, "{error:?}");
    }
    assert_eq!(
        SendError::Failed {
            code: Some("server_error".into()),
            message: Some("oops".into())
        }
        .to_string(),
        "API error server_error: oops"
    );
}
