//! The settings window with the real WebView2, the embedded page, and a real engine. It needs
//! the WebView2 runtime and skips itself without it.

use super::*;
use crate::testing::{Memory, NoHost};
use std::sync::Mutex;
use std::time::{Duration, Instant};
use tsuzuki_core::{
    BoxFuture, ConfigFile, ModelChoice, ModelsRequest, PredictionOutcome, PredictionRequest,
    SendError, Transport,
};
use windows::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, PeekMessageW, TranslateMessage, MSG, PM_REMOVE,
};

/// Serves the window's messages (WebView2 needs them) for `duration`.
fn pump(duration: Duration) {
    let end = Instant::now() + duration;
    while Instant::now() < end {
        let mut message = MSG::default();
        while unsafe { PeekMessageW(&mut message, None, 0, 0, PM_REMOVE) }.as_bool() {
            unsafe {
                let _ = TranslateMessage(&message);
                DispatchMessageW(&message);
            }
        }
        std::thread::sleep(Duration::from_millis(15));
    }
}

/// Runs a script in the page and returns its result as JSON text, or None after `timeout`.
fn run_script(script: &str, timeout: Duration) -> Option<String> {
    let result = Arc::new(Mutex::new(None));
    let sink = result.clone();
    OPEN.with(|open| {
        open.borrow()
            .as_ref()?
            .webview
            .evaluate_script_with_callback(script, move |value| {
                *sink.lock().unwrap() = Some(value);
            })
            .ok()
    })?;
    let end = Instant::now() + timeout;
    while Instant::now() < end {
        pump(Duration::from_millis(30));
        if let Some(value) = result.lock().unwrap().take() {
            return Some(value);
        }
    }
    None
}

/// Waits until a script gives `expected`, for up to `timeout`.
fn wait_for(script: &str, expected: &str, timeout: Duration) -> bool {
    wait_for_result(script, expected, timeout, || {})
}

fn wait_for_result(script: &str, expected: &str, timeout: Duration, before: impl Fn()) -> bool {
    let end = Instant::now() + timeout;
    while Instant::now() < end {
        before();
        if run_script(script, Duration::from_secs(2)).as_deref() == Some(expected) {
            return true;
        }
        pump(Duration::from_millis(100));
    }
    false
}

struct GuideTransport;

impl Transport for GuideTransport {
    fn send<'a>(
        &'a self,
        request: &'a PredictionRequest,
    ) -> BoxFuture<'a, Result<PredictionOutcome, SendError>> {
        Box::pin(async move {
            if request.api_key.as_deref() == Some("rejected-fixture") {
                return Err(SendError::Status {
                    code: 401,
                    message: Some("invalid key".into()),
                });
            }
            Ok(PredictionOutcome {
                candidate: Some(" blue".into()),
                truncated: false,
                interruption: None,
                body: String::new(),
            })
        })
    }

    fn list_models<'a>(
        &'a self,
        _request: &'a ModelsRequest,
    ) -> BoxFuture<'a, Result<Vec<ModelChoice>, SendError>> {
        Box::pin(async {
            Err(SendError::Status {
                code: 503,
                message: None,
            })
        })
    }
}

fn guide_engine(paths: AppPaths, secrets: Arc<Secrets>) -> (tokio::runtime::Runtime, Arc<Engine>) {
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let engine = Engine::with_transport(
        paths,
        Arc::new(NoHost {
            secrets: Some(secrets),
        }),
        Arc::new(GuideTransport),
        runtime.handle().clone(),
    )
    .unwrap();
    (runtime, engine)
}

#[test]
fn the_guide_walks_through_its_steps_and_remembers_that_it_is_done() {
    let directory = tempfile::tempdir().unwrap();
    let paths = AppPaths {
        config_dir: directory.path().join("config"),
        data_dir: directory.path().join("data"),
    };
    // A memory (MEMORY.md) from before, which the guide shows in its editor.
    std::fs::create_dir_all(&paths.config_dir).unwrap();
    std::fs::write(paths.memory_file(), "既存のメモリ\n").unwrap();
    // Both predictions were turned off before; the guide leaves them so.
    std::fs::write(
        paths.config_file(),
        "provider = \"openai\"\n[options]\nsend_window_image = false\nshare_consent = true\n",
    )
    .unwrap();
    let secrets = Arc::new(Secrets::new(Box::new(Memory::default())));
    let (_runtime, engine) = guide_engine(paths.clone(), secrets.clone());
    let ui = crate::ui::Ui::new();
    let context = || SettingsContext {
        page: Page::Welcome,
        engine: engine.clone(),
        paths: paths.clone(),
        secrets: secrets.clone(),
        language: Language::Japanese,
        ui: ui.clone(),
        title: "Tsuzuki - はじめに".into(),
    };
    if let Err(error) = open(context()) {
        eprintln!("skipped: the guide could not start ({error})");
        return;
    }
    // The first step is shown with Japanese text and the key status of the default address.
    assert!(
        wait_for(
            "document.getElementById('progress').textContent",
            "\"手順 1 / 3\"",
            Duration::from_secs(25)
        ),
        "the guide did not show its first step"
    );
    let visible = |id: &str| {
        run_script(
            &format!("!document.getElementById('{id}').hidden"),
            Duration::from_secs(5),
        )
    };
    assert_eq!(visible("step-1").as_deref(), Some("true"));
    assert_eq!(visible("step-2").as_deref(), Some("false"));
    assert_eq!(visible("back").as_deref(), Some("false"));
    assert!(wait_for(
        "document.getElementById('key-status').textContent",
        "\"未保存：\"",
        Duration::from_secs(10)
    ));
    // The saved settings are OpenAI's own, which the list of services shows as OpenAI.
    assert_eq!(
        run_script(
            "document.getElementById('service').value",
            Duration::from_secs(5)
        )
        .as_deref(),
        Some("\"openai\"")
    );
    // The address is always shown in the guide, without a fold to open first.
    assert_eq!(
        run_script(
            "document.getElementById('base-url').offsetParent !== null",
            Duration::from_secs(5)
        )
        .as_deref(),
        Some("true")
    );
    // The address and the model are shown as values, not as hints, even when the settings leave
    // them to the defaults.
    for (field, expected) in [
        ("base-url", "\"https://api.openai.com/v1\""),
        ("model", "\"gpt-6.2-sol\""),
    ] {
        assert_eq!(
            run_script(
                &format!("document.getElementById('{field}').value"),
                Duration::from_secs(5)
            )
            .as_deref(),
            Some(expected)
        );
    }

    // Choosing another known service fills in its address and its first model, shows the
    // others as suggestions, and the key status follows the new address.
    run_script(
        "(document.getElementById('service').value = 'gemini', document.getElementById('service').dispatchEvent(new Event('change')), 1)",
        Duration::from_secs(5),
    );
    assert!(wait_for(
        "document.getElementById('base-url').value",
        "\"https://generativelanguage.googleapis.com/v1beta/openai\"",
        Duration::from_secs(5)
    ));
    assert_eq!(
        run_script(
            "document.getElementById('model').value",
            Duration::from_secs(5)
        )
        .as_deref(),
        Some("\"gemini-helium\"")
    );
    assert_eq!(
        run_script(
            "Array.from(document.querySelectorAll('#model-pick [role=option]'), item => item.dataset.value).join()",
            Duration::from_secs(5)
        )
        .as_deref(),
        Some("\"gemini-helium,gemini-flash-lite-latest,gemini-4-neon,gemini-4-hydrogen,gemini-4-carbon\"")
    );
    assert!(wait_for(
        "Array.from(document.querySelectorAll('#model-pick [role=group]'), group => group.getAttribute('aria-label')).join()",
        "\"有料枠のおすすめ,無料枠のおすすめ,すべてのモデル\"",
        Duration::from_secs(5),
    ));
    assert!(wait_for(
        "String(document.querySelector('[data-i18n=otherServicesTitle]').textContent === 'API接続' && document.querySelector('#service option[value=openai]').textContent === 'OpenAI')",
        "\"true\"",
        Duration::from_secs(5)
    ));
    // Only the services the guide offers are in the list.
    assert_eq!(
        run_script(
            "[...document.getElementById('service').options].map(item => item.value).join()",
            Duration::from_secs(5)
        )
        .as_deref(),
        Some("\"gemini,anthropic,openai,openrouter,ollama,other\"")
    );
    assert!(wait_for(
        "document.getElementById('key-target').textContent",
        "\"https://generativelanguage.googleapis.com/v1beta/openai/chat/completions\"",
        Duration::from_secs(10)
    ));
    run_script(
        "(document.getElementById('service').value = 'anthropic', document.getElementById('service').dispatchEvent(new Event('change')), 1)",
        Duration::from_secs(5),
    );
    assert!(wait_for(
        "document.getElementById('key-target').textContent",
        "\"https://api.anthropic.com/v1/messages\"",
        Duration::from_secs(5)
    ));
    run_script(
        "(document.getElementById('service').value = 'openrouter', document.getElementById('service').dispatchEvent(new Event('change')), 1)",
        Duration::from_secs(5),
    );
    assert!(wait_for(
        "document.getElementById('key-target').textContent",
        "\"https://openrouter.ai/api/v1/chat/completions\"",
        Duration::from_secs(5)
    ));
    assert!(wait_for(
        "document.getElementById('model').value",
        "\"openai/gpt-6.2-sol\"",
        Duration::from_secs(5)
    ));
    run_script(
        "(document.getElementById('service').value = 'gemini', document.getElementById('service').dispatchEvent(new Event('change')), 1)",
        Duration::from_secs(5),
    );
    // The fallback choice is available even after typing a model by hand.
    run_script(
        "(() => { const model = document.getElementById('model'); model.value = 'manual-model'; document.getElementById('model-toggle').click(); document.querySelector('#model-pick [role=option]').click(); return 1; })()",
        Duration::from_secs(5),
    );
    assert_eq!(
        run_script(
            "document.getElementById('model').value",
            Duration::from_secs(5)
        )
        .as_deref(),
        Some("\"gemini-helium\"")
    );
    // The local LLM fills in its address and its first model.
    run_script(
        "(document.getElementById('service').value = 'ollama', document.getElementById('service').dispatchEvent(new Event('change')), 1)",
        Duration::from_secs(5),
    );
    assert!(wait_for(
        "document.getElementById('base-url').value",
        "\"http://localhost:11434/v1\"",
        Duration::from_secs(5)
    ));
    assert_eq!(
        run_script(
            "document.getElementById('model').value",
            Duration::from_secs(5)
        )
        .as_deref(),
        Some("\"gemma3:12b\"")
    );
    // Back to Gemini with a manually entered model, which should be saved as typed.
    run_script(
        "(() => { const service = document.getElementById('service'); service.value = 'gemini'; service.dispatchEvent(new Event('change')); const model = document.getElementById('model'); model.value = 'gemini-3.6-flash'; model.dispatchEvent(new Event('input', { bubbles: true })); return 1; })()",
        Duration::from_secs(5),
    );
    assert!(wait_for(
        "document.getElementById('model').value",
        "\"gemini-3.6-flash\"",
        Duration::from_secs(5)
    ));
    // "Other" offers a custom OpenAI-compatible URL with no format selector.
    run_script(
        "(document.getElementById('service').value = 'other', document.getElementById('service').dispatchEvent(new Event('change')), 1)",
        Duration::from_secs(5),
    );
    assert!(wait_for(
        "String(!document.getElementById('provider') && document.querySelector('label[for=base-url]').dataset.i18n === 'baseUrl' && document.getElementById('model').value === '')",
        "\"true\"",
        Duration::from_secs(5)
    ));

    run_script(
        "(() => { const model = document.getElementById('model'); model.value = 'gemini-3.6-flash'; model.dispatchEvent(new Event('input', { bubbles: true })); return 1; })()",
        Duration::from_secs(5),
    );

    // Next is disabled while the API requires a key and the field is empty.
    assert!(wait_for(
        "String(document.getElementById('next').disabled)",
        "\"true\"",
        Duration::from_secs(10)
    ));
    run_script(
        "(document.getElementById('api-key').value = 'sk-test-key', document.getElementById('save-key').click(), 1)",
        Duration::from_secs(5),
    );
    assert!(wait_for(
        "String(document.getElementById('next').disabled)",
        "\"false\"",
        Duration::from_secs(10)
    ));
    let catalog_failed =
        "String(document.getElementById('model-note')?.textContent.includes('API HTTP 503'))";
    assert!(wait_for_result(
        catalog_failed,
        "\"true\"",
        Duration::from_secs(5),
        || ui.drain()
    ));

    // An address on a private network is allowed over plain http, with a warning and no key; the
    // warning goes away when the address is back to https.
    let set_base_url = |value: &str| {
        run_script(
            &format!(
                "(document.getElementById('base-url').value = '{value}', document.getElementById('base-url').dispatchEvent(new Event('input')), 1)"
            ),
            Duration::from_secs(5),
        );
    };
    let original = run_script(
        "document.getElementById('base-url').value",
        Duration::from_secs(5),
    )
    .unwrap();
    set_base_url("http://192.168.1.20:8000/v1");
    assert!(wait_for(
        "String(document.getElementById('key-warning').hidden)",
        "\"false\"",
        Duration::from_secs(10)
    ));
    set_base_url(original.trim_matches('"'));
    assert!(wait_for(
        "String(document.getElementById('key-warning').hidden)",
        "\"true\"",
        Duration::from_secs(10)
    ));

    // Next shows the second step, the memory: the prompt for the user's AI in one line, and an
    // editor that already holds the memory that was there.
    run_script(
        "(document.getElementById('next').click(), 1)",
        Duration::from_secs(5),
    );
    assert!(wait_for_result(
        "document.getElementById('progress').textContent",
        "\"手順 2 / 3\"",
        Duration::from_secs(5),
        || ui.drain(),
    ));
    assert_eq!(visible("step-2").as_deref(), Some("true"));
    assert_eq!(
        run_script(
            "document.getElementById('next').textContent",
            Duration::from_secs(5)
        )
        .as_deref(),
        Some("\"保存して次へ\"")
    );
    assert_eq!(
        run_script(
            "document.getElementById('memory-prompt').value.startsWith('文章補完AI向けのメモリとして、')",
            Duration::from_secs(5)
        )
        .as_deref(),
        Some("true")
    );
    // The prompt stays compact when focused.
    let height = || {
        run_script(
            "document.getElementById('memory-prompt').clientHeight",
            Duration::from_secs(5),
        )
        .and_then(|value| value.parse::<u32>().ok())
        .unwrap_or(0)
    };
    let initial_height = height();
    assert!(
        initial_height > 0 && initial_height <= 62,
        "the prompt is {initial_height}px high"
    );
    run_script(
        "(document.getElementById('memory-prompt').focus(), 1)",
        Duration::from_secs(5),
    );
    assert_eq!(height(), initial_height, "the prompt grew on focus");
    // "Restore" puts the original prompt back over an edit.
    run_script(
        "(document.getElementById('memory-prompt').value = '編集', document.getElementById('restore-prompt').click(), 1)",
        Duration::from_secs(5),
    );
    assert_eq!(
        run_script(
            "document.getElementById('memory-prompt').value.startsWith('文章補完AI向けのメモリとして、')",
            Duration::from_secs(5)
        )
        .as_deref(),
        Some("true")
    );
    assert_eq!(
        run_script(
            "document.getElementById('memory-prompt').readOnly",
            Duration::from_secs(5),
        )
        .as_deref(),
        Some("false")
    );
    assert_eq!(
        run_script(
            "document.getElementById('memory-text').value",
            Duration::from_secs(5)
        )
        .as_deref(),
        Some("\"既存のメモリ\\n\"")
    );
    assert_eq!(
        run_script(
            "document.getElementById('memory-count').textContent",
            Duration::from_secs(5)
        )
        .as_deref(),
        Some("\"7 / 2000文字\"")
    );
    // The AI's answer is pasted over it and edited. "Next" saves it, without the code block
    // around it.
    run_script(
        "(document.getElementById('memory-prompt').value = '編集したプロンプト', document.getElementById('memory-text').value = '```markdown\\n# 文体\\n丁寧に書く。\\n```', document.getElementById('memory-text').dispatchEvent(new Event('input')), document.getElementById('next').click(), 1)",
        Duration::from_secs(5),
    );
    assert!(wait_for(
        "document.getElementById('progress').textContent",
        "\"手順 3 / 3\"",
        Duration::from_secs(10)
    ));
    assert_eq!(
        std::fs::read_to_string(paths.memory_file()).unwrap(),
        "# 文体\n丁寧に書く。\n"
    );

    // Back to the memory: what was saved is in the editor, and "Set up later" goes on without
    // saving a further change.
    run_script(
        "(document.getElementById('back').click(), 1)",
        Duration::from_secs(5),
    );
    assert!(wait_for(
        "document.getElementById('progress').textContent",
        "\"手順 2 / 3\"",
        Duration::from_secs(5)
    ));
    assert_eq!(
        run_script(
            "document.getElementById('memory-text').value",
            Duration::from_secs(5)
        )
        .as_deref(),
        Some("\"# 文体\\n丁寧に書く。\\n\"")
    );
    // The edit of the prompt did not last past the step.
    assert_eq!(
        run_script(
            "document.getElementById('memory-prompt').value.startsWith('文章補完AI向けのメモリとして、')",
            Duration::from_secs(5)
        )
        .as_deref(),
        Some("true")
    );
    run_script(
        "(document.getElementById('memory-text').value = ' ', document.getElementById('memory-text').dispatchEvent(new Event('input')), document.getElementById('next').click(), 1)",
        Duration::from_secs(5),
    );
    assert!(wait_for(
        "document.getElementById('progress').textContent",
        "\"手順 3 / 3\"",
        Duration::from_secs(5)
    ));
    assert_eq!(
        std::fs::read_to_string(paths.memory_file()).unwrap(),
        "# 文体\n丁寧に書く。\n"
    );

    // The final step shows the usage guide and the three kinds of information being shared.
    assert_eq!(visible("step-windows").as_deref(), Some("true"));
    assert_eq!(
        run_script(
            "document.querySelectorAll('#windows-sharing li').length === 3 && document.querySelector('#windows-sharing > label:last-child #sharing-consent') !== null",
            Duration::from_secs(5)
        )
        .as_deref(),
        Some("true")
    );
    assert!(wait_for(
        "Array.from(document.querySelectorAll('#step-windows .tray-guide img'), icon => icon.complete && icon.naturalWidth > 0).join()",
        "\"true,true,true\"",
        Duration::from_secs(5)
    ));
    assert_eq!(visible("finish").as_deref(), Some("true"));
    assert_eq!(visible("next").as_deref(), Some("false"));
    // No sharing controls are present. Windows start is on for a new user.
    assert_eq!(
        run_script(
            "Boolean(document.querySelector('#share-form, #consent'))",
            Duration::from_secs(5)
        )
        .as_deref(),
        Some("false")
    );
    assert_eq!(
        run_script(
            "document.getElementById('autostart').checked",
            Duration::from_secs(5)
        )
        .as_deref(),
        Some("true")
    );
    let before = ConfigFile::load(&paths.config_file()).unwrap();
    assert_eq!(before.welcomed, None);
    // The test must not change the autostart of the computer it runs on: the box is set to what
    // is there now, so that finishing leaves it alone.
    run_script(
        &format!(
            "(document.getElementById('autostart').checked = {}, 1)",
            crate::autostart::is_enabled()
        ),
        Duration::from_secs(5),
    );
    assert_eq!(
        run_script(
            "!document.getElementById('sharing-consent').checked && document.getElementById('finish').disabled && document.getElementById('autostart-hint').hidden",
            Duration::from_secs(5)
        )
        .as_deref(),
        Some("true")
    );
    run_script(
        "(document.getElementById('sharing-consent').click(), 1)",
        Duration::from_secs(5),
    );
    assert!(wait_for(
        "String(document.getElementById('finish').disabled)",
        "\"false\"",
        Duration::from_secs(5)
    ));

    // Finishing saves the service and the setup completion flag, and closes the window.
    run_script(
        "(document.getElementById('finish').click(), 1)",
        Duration::from_secs(5),
    );
    let end = Instant::now() + Duration::from_secs(15);
    while Instant::now() < end && OPEN.with(|open| open.borrow().is_some()) {
        pump(Duration::from_millis(100));
    }
    assert!(
        OPEN.with(|open| open.borrow().is_none()),
        "the guide did not close"
    );
    let saved = ConfigFile::load(&paths.config_file()).unwrap();
    assert_eq!(saved.welcomed, Some(true));
    assert!(!std::fs::read_to_string(paths.config_file())
        .unwrap()
        .contains("share_consent"));
    // The window image keeps its choice.
    // The edit that was skipped is not saved.
    assert_eq!(
        std::fs::read_to_string(paths.memory_file()).unwrap(),
        "# 文体\n丁寧に書く。\n"
    );
    // The address and model of the service that was chosen last ("Other", keeping what the
    // previous choice had filled in) are saved for the OpenAI-style API.
    assert_eq!(saved.provider.as_deref(), Some("openai"));
    assert_eq!(
        saved.openai.base_url.as_deref(),
        Some("https://generativelanguage.googleapis.com/v1beta/openai")
    );
    assert_eq!(saved.openai.model.as_deref(), Some("gemini-3.6-flash"));

    // Opening the connection settings again preserves the saved model even when listing fails.
    open(context()).expect("reopen the connection settings");
    assert!(wait_for_result(
        catalog_failed,
        "\"true\"",
        Duration::from_secs(10),
        || ui.drain()
    ));
    assert_eq!(
        run_script(
            "document.getElementById('model').value",
            Duration::from_secs(5)
        )
        .as_deref(),
        Some("\"gemini-3.6-flash\""),
    );
    assert_eq!(
        run_script(
            "document.querySelector('#model-pick [role=option]').dataset.value",
            Duration::from_secs(5)
        )
        .as_deref(),
        Some("\"gemini-helium\""),
    );
    // A successful catalog groups the available recommendations and keeps the saved model.
    run_script(
        r#"(() => {
            const ipc = window.chrome.webview;
            const post = ipc.postMessage.bind(ipc);
            ipc.postMessage = (body) => {
                const { id, cmd } = JSON.parse(body);
                if (cmd === "list_models") {
                    return window.tsuzukiReply({ id, ok: true, value: { models: [
                        "gemini-3.8-flash", "gemini-helium", "gemini-flash-lite-latest", "gemini-3.6-flash",
                    ] } });
                }
                return post(body);
            };
            document.getElementById("base-url").dispatchEvent(new Event("input"));
            return true;
        })()"#,
        Duration::from_secs(5),
    );
    assert!(wait_for_result(
        r##"String(
            document.getElementById("model").value === "gemini-3.6-flash" &&
            [...document.querySelectorAll("#model-pick [role=group]")].map(group =>
                group.getAttribute("aria-label") + ":" +
                [...group.querySelectorAll("[role=option]")].map(item => item.dataset.value).join()
            ).join("|") === "有料枠のおすすめ:gemini-helium|無料枠のおすすめ:gemini-flash-lite-latest|すべてのモデル:gemini-3.8-flash,gemini-3.6-flash"
        )"##,
        "\"true\"",
        Duration::from_secs(5),
        || ui.drain(),
    ));
    assert_eq!(
        run_script(
            r#"(() => {
                document.getElementById("model-toggle").click();
                document.querySelector('#model-pick [data-value="gemini-helium"]').click();
                return document.getElementById("model").value;
            })()"#,
            Duration::from_secs(5),
        )
        .as_deref(),
        Some("\"gemini-helium\""),
    );
    close();
}

#[test]
fn the_guide_starts_with_the_chatgpt_sign_in_and_waits_for_the_login() {
    let directory = tempfile::tempdir().unwrap();
    let paths = AppPaths {
        config_dir: directory.path().join("config"),
        data_dir: directory.path().join("data"),
    };
    let secrets = Arc::new(Secrets::new(Box::new(Memory::default())));
    let (_runtime, engine) = guide_engine(paths.clone(), secrets.clone());
    let ui = crate::ui::Ui::new();
    let context = SettingsContext {
        page: Page::Welcome,
        engine,
        paths: paths.clone(),
        secrets,
        language: Language::Japanese,
        ui: ui.clone(),
        title: "Tsuzuki - はじめに".into(),
    };
    if let Err(error) = open(context) {
        eprintln!("skipped: the guide could not start ({error})");
        return;
    }
    assert!(
        wait_for(
            "document.getElementById('progress').textContent",
            "\"手順 1 / 3\"",
            Duration::from_secs(25)
        ),
        "the guide did not show its first step"
    );
    let script = |text: &str| run_script(text, Duration::from_secs(5));
    // The login action and API form are both available without a radio selection.
    assert_eq!(
        script("document.getElementById('gpt-model').value").as_deref(),
        Some("\"gpt-6.2-sol\"")
    );
    assert_eq!(
        script("document.querySelector('#ai-form input[type=radio]') === null").as_deref(),
        Some("true")
    );
    assert_eq!(
        script("document.getElementById('service').getClientRects().length > 0").as_deref(),
        Some("true")
    );
    assert_eq!(
        script("document.querySelector('#step-1 .lead').textContent").as_deref(),
        Some("\"どちらか一方を設定すれば使えます。\"")
    );
    assert_eq!(
        script("document.getElementById('gpt-panel').nextElementSibling.textContent").as_deref(),
        Some("\"または\"")
    );
    assert_eq!(
        script("document.querySelector('.stepper li:first-child span:last-child').textContent")
            .as_deref(),
        Some("\"AIに接続\"")
    );
    assert_eq!(
        script("document.getElementById('step-1-title').textContent").as_deref(),
        Some("\"その続きを、AIと。\"")
    );
    assert_eq!(
        script("document.querySelector('#gpt-panel h3').textContent").as_deref(),
        Some("\"ブラウザでログイン\"")
    );
    // The model is chosen after signing in, so it is not shown yet.
    assert_eq!(
        script("document.getElementById('gpt-model-field').hidden").as_deref(),
        Some("true")
    );
    assert_eq!(
        script("[...document.getElementById('service').options].some(item => item.value === 'chatgpt')")
            .as_deref(),
        Some("false")
    );
    // The login button identifies the plans, and the only static hint explains the return step.
    assert_eq!(
        script("document.getElementById('gpt-login').textContent").as_deref(),
        Some("\"ChatGPT Plus/Proでログイン\"")
    );
    assert_eq!(
        script("document.querySelector('#gpt-panel > .hint').textContent === 'ブラウザでログインしたあと、この画面に戻ってください。'").as_deref(),
        Some("true")
    );
    assert_eq!(
        script("document.querySelector('[data-i18n=baseUrlHint]') === null && !document.getElementById('api-key-hint').hidden").as_deref(),
        Some("true")
    );
    // Small work areas can clip the guide. The key field must remain
    // reachable by scrolling, with the footer still visible.
    assert!(
        wait_for(
            r#"(() => {
                const content = document.querySelector('.content');
                const key = document.getElementById('api-key');
                key.scrollIntoView({ block: 'center', behavior: 'instant' });
                const field = key.getBoundingClientRect();
                const viewport = content.getBoundingClientRect();
                const next = document.getElementById('next').getBoundingClientRect();
                return field.height > 0 && field.top >= viewport.top - 1
                    && field.bottom <= viewport.bottom + 1
                    && next.height > 0 && next.bottom <= window.innerHeight + 1;
            })()"#,
            "true",
            Duration::from_secs(5),
        ),
        "the API key field could not be scrolled into view with the Next button visible"
    );
    // Next stays disabled until the API connection has what it needs.
    assert_eq!(
        script("document.getElementById('next').disabled").as_deref(),
        Some("true")
    );
    script("(() => { const key = document.getElementById('api-key'); key.value = 'rejected-fixture'; key.dispatchEvent(new Event('input', { bubbles: true })); return 1; })()");
    assert!(wait_for(
        "String(document.getElementById('next').disabled)",
        "\"false\"",
        Duration::from_secs(10)
    ));
    script("(document.getElementById('next').click(), 1)");
    assert!(wait_for_result(
        "document.getElementById('status').textContent.includes('API HTTP 401: invalid key')",
        "true",
        Duration::from_secs(5),
        || ui.drain(),
    ));
    assert_eq!(
        script("document.getElementById('progress').textContent").as_deref(),
        Some("\"手順 1 / 3\"")
    );
    script("(document.getElementById('api-key').value = 'test-key', document.getElementById('next').click(), 1)");
    assert!(wait_for_result(
        "document.getElementById('progress').textContent",
        "\"手順 2 / 3\"",
        Duration::from_secs(10),
        || ui.drain(),
    ));
    script("(document.getElementById('back').click(), 1)");
    // Simulate the OAuth callback and ChatGPT transport without an external account.
    script(
        r#"(() => {
            const ipc = window.chrome.webview;
            const post = ipc.postMessage.bind(ipc);
            window.chatgptChecks = [];
            ipc.postMessage = (body) => {
                const { id, cmd, args } = JSON.parse(body);
                const ok = (value) => window.tsuzukiReply({ id, ok: true, value });
                if (cmd === "browser_login") return ok({});
                if (cmd === "api_key_status" && args.provider === "chatgpt") return ok({ state: "saved" });
                if (cmd === "list_models" && args.provider === "chatgpt") {
                    return ok({ models: [
                        { id: "gpt-6.2-sol", display_name: "Default model" },
                        { id: "fixture-model", display_name: "Other model" },
                    ] });
                }
                if (cmd === "verify_connection" && args.provider === "chatgpt") {
                    window.chatgptChecks.push(args.model);
                    if (window.chatgptChecks.length === 1) {
                        return window.tsuzukiReply({ id, ok: false, error: "fixture unavailable" });
                    }
                    return ok({});
                }
                return post(body);
            };
            document.getElementById("gpt-login").click();
            return true;
        })()"#,
    );
    assert!(wait_for(
        r#"String(!document.getElementById("gpt-model-field").hidden &&
            !document.getElementById("next").disabled &&
            !!document.querySelector('#gpt-model option[value="fixture-model"]'))"#,
        "\"true\"",
        Duration::from_secs(5),
    ));
    assert_eq!(
        script("document.getElementById('progress').textContent").as_deref(),
        Some("\"手順 1 / 3\"")
    );
    assert_eq!(script("window.chatgptChecks.length").as_deref(), Some("0"));
    script(
        r#"(() => {
            const model = document.getElementById("gpt-model");
            model.value = "fixture-model";
            model.dispatchEvent(new Event("change"));
            document.getElementById("next").click();
            return true;
        })()"#,
    );
    assert!(wait_for(
        "document.getElementById('status').textContent.includes('fixture unavailable')",
        "true",
        Duration::from_secs(5),
    ));
    assert_eq!(
        script("document.getElementById('progress').textContent").as_deref(),
        Some("\"手順 1 / 3\"")
    );
    assert_eq!(
        script("window.chatgptChecks.join()").as_deref(),
        Some("\"fixture-model\"")
    );
    script("(document.getElementById('next').click(), 1)");
    assert!(wait_for(
        "document.getElementById('progress').textContent",
        "\"手順 2 / 3\"",
        Duration::from_secs(5),
    ));
    assert_eq!(
        script("window.chatgptChecks.join()").as_deref(),
        Some("\"fixture-model,fixture-model\"")
    );
    close();
    pump(Duration::from_millis(300));
    assert!(OPEN.with(|open| open.borrow().is_none()));
}
