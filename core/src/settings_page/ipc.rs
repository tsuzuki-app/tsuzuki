//! The messages between the settings page and the shell. The page sends
//! `{"id": 1, "cmd": "save", "args": {...}}`; the shell answers with
//! `{"id": 1, "ok": true, "value": ...}` or `{"id": 1, "ok": false, "error": "..."}`.
//!
//! Messages can carry the API key, so they are never logged and an error text never repeats
//! the message.

use crate::{Provider, SettingsPatch};
use serde_json::{json, Value};
use std::sync::Arc;

/// Delivers the answer to a message that is answered later. It may be called from any thread.
pub type Later = Arc<dyn Fn(String) + Send + Sync>;

/// Hands over the outcome of work that finishes later. Called once, from any thread.
pub type Done = Box<dyn FnOnce(Result<Value, String>) + Send>;

/// What the settings window needs from the shell. The real implementation talks to the engine,
/// the secret store, and the file system; tests use a fake.
pub trait Backend {
    fn state(&self) -> Result<Value, String>;
    fn save(&self, patch: SettingsPatch) -> Result<(), String>;
    /// `{"state": "saved" | "missing" | "not_needed", "endpoint": "..."}` without the key.
    fn api_key_status(&self, provider: Provider, base_url: &str) -> Result<Value, String>;
    fn set_api_key(&self, provider: Provider, base_url: &str, key: &str) -> Result<(), String>;
    fn delete_api_key(&self, provider: Provider, base_url: &str) -> Result<(), String>;
    /// The text of `MEMORY.md`, or an empty text when there is no file:
    /// `{"text": "...", "limit": number}`.
    fn read_memory(&self) -> Result<Value, String>;
    /// Replaces `MEMORY.md` with the text (a code block around all of it is removed, and an
    /// empty text clears the file): `{"text": "what was saved", "over_limit": bool, "limit": number}`.
    fn save_memory(&self, text: &str) -> Result<Value, String>;
    /// Turns the start at sign-in on or off.
    fn set_autostart(&self, _enabled: bool) -> Result<(), String> {
        Err("Changing the startup setting is not supported here.".to_owned())
    }
    /// Closes the window the page is in, after the answer to this message.
    fn close_window(&self) -> Result<(), String>;
    /// A command that only one platform has (for example asking for a permission).
    fn platform_action(&self, _name: &str, _args: &Value) -> Result<Value, String> {
        Err("This action is not supported here.".to_owned())
    }
    /// Asks the service for the models it offers, using the saved key. Does not wait: `done` gets
    /// `{"models": [...]}` or the reason it failed.
    fn list_models(&self, provider: Provider, base_url: &str, done: Done);
    fn verify_connection(&self, _patch: SettingsPatch, _key: Option<String>, done: Done) {
        done(Err(
            "Connection verification is not supported here.".to_owned()
        ));
    }
    /// Signs in to a known service in the default browser and saves the API key it hands out.
    /// Does not wait: `done` gets `null` when the key is saved, or the reason it was not. A login
    /// that was started before is cancelled.
    fn browser_login(&self, _service: &str, done: Done) {
        done(Err("Browser login is not supported here.".to_owned()));
    }
    /// Cancels the browser login that is waiting, if any.
    fn cancel_browser_login(&self) {}
    /// Signs out of ChatGPT. Does not wait: `done` gets `{"revoked": bool}` (whether OpenAI
    /// confirmed the revocation; the saved sign-in is removed either way) or the reason it failed.
    fn chatgpt_disconnect(&self, done: Done) {
        done(Err(
            "Signing out of ChatGPT is not supported here.".to_owned()
        ));
    }
}

/// Answers one message from the page. The result is the JSON text for `window.tsuzukiReply`.
/// Messages that need time (`list_models`) are not answered here.
pub fn handle(backend: &dyn Backend, message: &str) -> String {
    let parsed = serde_json::from_str::<Value>(message).ok();
    let outcome = match &parsed {
        Some(message) => dispatch(backend, message),
        None => Err("The message was not valid JSON.".to_owned()),
    };
    reply_json(message_id(parsed.as_ref()), outcome)
}

/// Answers one message from the page, either at once (the returned text) or later (None, and
/// `later` gets the text). The page can have several messages waiting.
pub fn handle_with(backend: &dyn Backend, message: &str, later: Later) -> Option<String> {
    let parsed = serde_json::from_str::<Value>(message).ok();
    let command = parsed
        .as_ref()
        .and_then(|message| message.get("cmd"))
        .and_then(Value::as_str);
    if !matches!(
        command,
        Some("list_models" | "browser_login" | "chatgpt_disconnect" | "verify_connection")
    ) {
        return Some(handle(backend, message));
    }
    let id = message_id(parsed.as_ref());
    let args = parsed.as_ref().and_then(|message| message.get("args"));
    let text = |name: &str| args.and_then(|args| args.get(name)).and_then(Value::as_str);
    let done: Done = Box::new(move |outcome| later(reply_json(id, outcome)));
    if command == Some("verify_connection") {
        return match parse_patch(args.unwrap_or(&Value::Null)) {
            Ok(patch) if patch.provider.is_some() => {
                backend.verify_connection(patch, text("key").map(str::to_owned), done);
                None
            }
            Ok(_) => Some(reply_json(
                id,
                Err("verify_connection needs provider.".to_owned()),
            )),
            Err(error) => Some(reply_json(id, Err(error))),
        };
    }
    if command == Some("chatgpt_disconnect") {
        backend.chatgpt_disconnect(done);
        return None;
    }
    if command == Some("browser_login") {
        return match text("service") {
            Some(service) => {
                backend.browser_login(service, done);
                None
            }
            None => Some(reply_json(
                id,
                Err("browser_login needs service.".to_owned()),
            )),
        };
    }
    let provider = Provider::parse(text("provider"));
    match (provider, text("base_url")) {
        (Ok(provider), Some(base_url)) => {
            backend.list_models(provider, base_url, done);
            None
        }
        (Err(error), _) => Some(reply_json(id, Err(error))),
        (_, None) => Some(reply_json(
            id,
            Err("list_models needs base_url.".to_owned()),
        )),
    }
}

fn message_id(message: Option<&Value>) -> u64 {
    message
        .and_then(|message| message.get("id"))
        .and_then(Value::as_u64)
        .unwrap_or(0)
}

fn reply_json(id: u64, outcome: Result<Value, String>) -> String {
    match outcome {
        Ok(value) => json!({ "id": id, "ok": true, "value": value }),
        Err(error) => json!({ "id": id, "ok": false, "error": error }),
    }
    .to_string()
}

fn dispatch(backend: &dyn Backend, message: &Value) -> Result<Value, String> {
    let command = message
        .get("cmd")
        .and_then(Value::as_str)
        .ok_or("The message has no command.")?;
    let args = message.get("args").unwrap_or(&Value::Null);
    let text = |name: &str| -> Result<&str, String> {
        args.get(name)
            .and_then(Value::as_str)
            .ok_or_else(|| format!("{command} needs {name}."))
    };
    let provider = || Provider::parse(Some(text("provider")?));
    match command {
        "get_state" => backend.state(),
        "save" => {
            backend.save(parse_patch(args)?)?;
            Ok(Value::Null)
        }
        "api_key_status" => backend.api_key_status(provider()?, text("base_url")?),
        "set_api_key" => {
            backend.set_api_key(provider()?, text("base_url")?, text("key")?)?;
            Ok(Value::Null)
        }
        "delete_api_key" => {
            backend.delete_api_key(provider()?, text("base_url")?)?;
            Ok(Value::Null)
        }
        "read_memory" => backend.read_memory(),
        "save_memory" => backend.save_memory(text("text")?),
        "set_autostart" => {
            let enabled = args
                .get("enabled")
                .and_then(Value::as_bool)
                .ok_or("set_autostart needs enabled.")?;
            backend.set_autostart(enabled)?;
            Ok(Value::Null)
        }
        "cancel_browser_login" => {
            backend.cancel_browser_login();
            Ok(Value::Null)
        }
        "platform_action" => backend.platform_action(text("name")?, args),
        "close_window" => {
            backend.close_window()?;
            Ok(Value::Null)
        }
        other => Err(format!("Unknown command {other}.")),
    }
}

/// Reads the fields of the page's save command. Fields that are absent stay unchanged.
pub fn parse_patch(args: &Value) -> Result<SettingsPatch, String> {
    let object = args.as_object().ok_or("save needs the settings.")?;
    let text = |name: &str| match object.get(name) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(text)) => Ok(Some(text.trim().to_owned())),
        Some(_) => Err(format!("{name} must be text.")),
    };
    let flag = |name: &str| match object.get(name) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Bool(flag)) => Ok(Some(*flag)),
        Some(_) => Err(format!("{name} must be true or false.")),
    };
    let provider = match text("provider")? {
        Some(name) => Some(Provider::parse(Some(&name))?),
        None => None,
    };
    Ok(SettingsPatch {
        provider,
        base_url: text("base_url")?,
        model: text("model")?,
        paused: flag("paused")?,
        system_prompt: text("system_prompt")?,
        welcomed: flag("welcomed")?,
        // The consent to use the ChatGPT plan is given by signing in, not by a setting that a
        // page could change on its own.
        chatgpt_consent: None,
        // Given on the last step of the first-run guide, with the page's own checkbox.
        // Information-sharing consent is recorded by the installer.
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    #[derive(Default)]
    struct Fake {
        calls: RefCell<Vec<String>>,
        fail: bool,
    }

    impl Fake {
        fn note(&self, call: &str) -> Result<(), String> {
            self.calls.borrow_mut().push(call.to_owned());
            if self.fail {
                Err("it failed".into())
            } else {
                Ok(())
            }
        }
    }

    impl Backend for Fake {
        fn state(&self) -> Result<Value, String> {
            self.note("state")?;
            Ok(json!({"provider": "openai"}))
        }
        fn save(&self, patch: SettingsPatch) -> Result<(), String> {
            self.note(&format!("save {patch:?}"))
        }
        fn api_key_status(&self, provider: Provider, base_url: &str) -> Result<Value, String> {
            self.note(&format!("status {} {base_url}", provider.name()))?;
            Ok(json!({"state": "missing", "endpoint": "https://example.com"}))
        }
        fn set_api_key(&self, provider: Provider, base_url: &str, key: &str) -> Result<(), String> {
            self.note(&format!("key {} {base_url} {}", provider.name(), key.len()))
        }
        fn delete_api_key(&self, provider: Provider, base_url: &str) -> Result<(), String> {
            self.note(&format!("delete_key {} {base_url}", provider.name()))
        }
        fn read_memory(&self) -> Result<Value, String> {
            self.note("read_memory")?;
            Ok(json!({"text": "notes", "limit": 4000}))
        }
        fn save_memory(&self, text: &str) -> Result<Value, String> {
            self.note(&format!("save_memory {text}"))?;
            Ok(json!({"text": text, "over_limit": false, "limit": 4000}))
        }
        fn close_window(&self) -> Result<(), String> {
            self.note("close_window")
        }
        fn browser_login(&self, service: &str, done: Done) {
            let _ = self.note(&format!("browser_login {service}"));
            done(if self.fail {
                Err("it failed".into())
            } else {
                Ok(Value::Null)
            });
        }
        fn cancel_browser_login(&self) {
            let _ = self.note("cancel_browser_login");
        }
        fn chatgpt_disconnect(&self, done: Done) {
            let _ = self.note("chatgpt_disconnect");
            done(Ok(json!({"revoked": true})));
        }
        fn list_models(&self, provider: Provider, base_url: &str, done: Done) {
            let _ = self.note(&format!("list_models {} {base_url}", provider.name()));
            done(if self.fail {
                Err("it failed".into())
            } else {
                Ok(json!({"models": ["a", "b"]}))
            });
        }
    }

    fn reply(fake: &Fake, message: &str) -> Value {
        serde_json::from_str(&handle(fake, message)).unwrap()
    }

    #[test]
    fn answers_each_command() {
        let fake = Fake::default();
        assert_eq!(
            reply(&fake, r#"{"id":7,"cmd":"get_state"}"#),
            json!({"id": 7, "ok": true, "value": {"provider": "openai"}})
        );
        assert_eq!(
            reply(&fake, r#"{"id":3,"cmd":"read_memory"}"#)["value"]["text"],
            "notes"
        );
        let saved = reply(
            &fake,
            r#"{"id":10,"cmd":"save_memory","args":{"text":"New notes"}}"#,
        );
        assert_eq!(saved["value"]["text"], "New notes");
        assert!(fake
            .calls
            .borrow()
            .contains(&"save_memory New notes".to_owned()));
        // The text is required, and the old commands are gone.
        assert_eq!(
            reply(&fake, r#"{"id":11,"cmd":"save_memory"}"#)["ok"],
            false
        );
        for gone in ["open_memory", "import_memory", "import_memory_text"] {
            let message = format!(r#"{{"id":12,"cmd":"{gone}"}}"#);
            assert_eq!(reply(&fake, &message)["ok"], false, "{gone}");
        }
        assert_eq!(reply(&fake, r#"{"id":9,"cmd":"close_window"}"#)["ok"], true);
        assert!(fake.calls.borrow().contains(&"close_window".to_owned()));
        let status = reply(
            &fake,
            r#"{"id":4,"cmd":"api_key_status","args":{"provider":"anthropic","base_url":""}}"#,
        );
        assert_eq!(status["value"]["state"], "missing");
        assert!(fake
            .calls
            .borrow()
            .contains(&"status anthropic ".to_owned()));
    }

    #[test]
    fn the_api_key_is_passed_on_but_never_echoed() {
        let fake = Fake::default();
        let answer = handle(
            &fake,
            r#"{"id":5,"cmd":"set_api_key","args":{"provider":"openai","base_url":"","key":"sk-secret-value"}}"#,
        );
        assert!(!answer.contains("sk-secret-value"));
        assert!(fake.calls.borrow().contains(&"key openai  15".to_owned()));
        // An error never repeats the message either.
        let bad = handle(
            &fake,
            r#"{"id":6,"cmd":"set_api_key","args":{"key":"sk-secret-value"}}"#,
        );
        assert!(bad.contains("\"ok\":false") && !bad.contains("sk-secret-value"));
    }

    #[test]
    fn a_browser_login_is_answered_later_and_can_be_cancelled() {
        let fake = Fake::default();
        let answers = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let sink = answers.clone();
        let later: Later = Arc::new(move |text| sink.lock().unwrap().push(text));
        let login = r#"{"id":5,"cmd":"browser_login","args":{"service":"chatgpt"}}"#;
        assert_eq!(handle_with(&fake, login, later.clone()), None);
        let answered: Value = serde_json::from_str(&answers.lock().unwrap()[0]).unwrap();
        assert_eq!(answered, json!({"id": 5, "ok": true, "value": null}));
        assert!(fake
            .calls
            .borrow()
            .contains(&"browser_login chatgpt".to_owned()));
        // The service is required, and cancelling is an ordinary message.
        let bad = r#"{"id":6,"cmd":"browser_login"}"#;
        let answer = handle_with(&fake, bad, later.clone()).expect("an answer at once");
        assert_eq!(serde_json::from_str::<Value>(&answer).unwrap()["ok"], false);
        assert_eq!(
            reply(&fake, r#"{"id":7,"cmd":"cancel_browser_login"}"#)["ok"],
            true
        );
        assert!(fake
            .calls
            .borrow()
            .contains(&"cancel_browser_login".to_owned()));
    }

    #[test]
    fn signing_out_of_chatgpt_is_answered_later_and_consent_cannot_be_saved_from_the_page() {
        let fake = Fake::default();
        let answers = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let sink = answers.clone();
        let later: Later = Arc::new(move |text| sink.lock().unwrap().push(text));
        let message = r#"{"id":8,"cmd":"chatgpt_disconnect"}"#;
        assert_eq!(handle_with(&fake, message, later), None);
        let answered: Value = serde_json::from_str(&answers.lock().unwrap()[0]).unwrap();
        assert_eq!(
            answered,
            json!({"id": 8, "ok": true, "value": {"revoked": true}})
        );
        assert!(fake
            .calls
            .borrow()
            .contains(&"chatgpt_disconnect".to_owned()));
        // A page that sends the consent has it ignored.
        let patch = parse_patch(&json!({"provider": "chatgpt", "chatgpt_consent": true})).unwrap();
        assert_eq!(patch.provider, Some(Provider::ChatGpt));
        assert_eq!(patch.chatgpt_consent, None);
    }

    #[test]
    fn the_model_list_is_answered_later_and_other_messages_at_once() {
        let fake = Fake::default();
        let delivered = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let sink = delivered.clone();
        let later: Later = Arc::new(move |text| sink.lock().unwrap().push(text));

        let at_once = handle_with(&fake, r#"{"id":1,"cmd":"get_state"}"#, later.clone());
        assert!(at_once.is_some() && delivered.lock().unwrap().is_empty());

        let listing = r#"{"id":2,"cmd":"list_models","args":{"provider":"openai","base_url":"http://localhost:1/v1"}}"#;
        assert_eq!(handle_with(&fake, listing, later.clone()), None);
        let answers = delivered.lock().unwrap().clone();
        assert_eq!(answers.len(), 1);
        assert_eq!(
            serde_json::from_str::<Value>(&answers[0]).unwrap(),
            json!({"id": 2, "ok": true, "value": {"models": ["a", "b"]}})
        );
        assert!(fake
            .calls
            .borrow()
            .contains(&"list_models openai http://localhost:1/v1".to_owned()));

        // A failure is an answer too, and a message that cannot be used is answered at once.
        let failing = Fake {
            fail: true,
            ..Fake::default()
        };
        assert_eq!(handle_with(&failing, listing, later.clone()), None);
        let answers = delivered.lock().unwrap().clone();
        assert_eq!(
            serde_json::from_str::<Value>(&answers[1]).unwrap()["error"],
            "it failed"
        );
        for bad in [
            r#"{"id":3,"cmd":"list_models","args":{"provider":"gemini","base_url":""}}"#,
            r#"{"id":4,"cmd":"list_models","args":{"provider":"openai"}}"#,
            r#"{"id":5,"cmd":"list_models"}"#,
        ] {
            let answer = handle_with(&fake, bad, later.clone()).expect("an answer at once");
            assert_eq!(serde_json::from_str::<Value>(&answer).unwrap()["ok"], false);
        }
        // `handle` never starts the work.
        assert_eq!(reply(&fake, listing)["ok"], false);
        assert_eq!(delivered.lock().unwrap().len(), 2);
    }

    #[test]
    fn startup_commands_reach_the_backend() {
        let fake = Fake::default();
        // The fake does not support them, which is an error answer and not a crash.
        let message = r#"{"id":3,"cmd":"set_autostart","args":{"enabled":true}}"#;
        assert_eq!(reply(&fake, message)["ok"], false, "{message}");
        // The old command is gone, and the flag is required.
        for message in [
            r#"{"id":1,"cmd":"open_logs"}"#,
            r#"{"id":2,"cmd":"clear_logs"}"#,
            r#"{"id":4,"cmd":"open_requests"}"#,
            r#"{"id":5,"cmd":"set_autostart","args":{}}"#,
            r#"{"id":6,"cmd":"set_autostart","args":{"enabled":"yes"}}"#,
        ] {
            assert_eq!(reply(&fake, message)["ok"], false, "{message}");
        }
    }

    #[test]
    fn rejects_malformed_messages() {
        let fake = Fake::default();
        assert_eq!(reply(&fake, "not json")["ok"], false);
        assert_eq!(reply(&fake, r#"{"id":1}"#)["ok"], false);
        assert_eq!(reply(&fake, r#"{"id":1,"cmd":"nope"}"#)["ok"], false);
        assert_eq!(
            reply(&fake, r#"{"id":1,"cmd":"browse","args":{}}"#)["ok"],
            false
        );
        assert_eq!(
            reply(
                &fake,
                r#"{"id":1,"cmd":"api_key_status","args":{"provider":"gemini","base_url":""}}"#
            )["ok"],
            false
        );
        let failing = Fake {
            fail: true,
            ..Fake::default()
        };
        let answer = reply(&failing, r#"{"id":2,"cmd":"get_state"}"#);
        assert_eq!(answer["error"], "it failed");
        assert_eq!(answer["id"], 2);
    }

    #[test]
    fn parses_the_save_command() {
        let patch = parse_patch(&json!({
            "provider": "anthropic",
            "base_url": "  http://localhost:8000/v1 ",
            "model": "",
            "system_prompt": "  Continue the text.
        ",
            "welcomed": true,
            "share_consent": true
        }))
        .unwrap();
        assert_eq!(patch.welcomed, Some(true));
        assert_eq!(patch.provider, Some(Provider::Anthropic));
        assert_eq!(patch.base_url.as_deref(), Some("http://localhost:8000/v1"));
        assert_eq!(patch.model.as_deref(), Some(""));
        assert_eq!(patch.paused, None);
        assert_eq!(patch.system_prompt.as_deref(), Some("Continue the text."));
        assert_eq!(parse_patch(&json!({})).unwrap(), SettingsPatch::default());
        for bad in [
            json!({"provider": "gemini"}),
            json!({"model": 5}),
            json!({"welcomed": 1}),
            json!({"system_prompt": 5}),
        ] {
            assert!(parse_patch(&bad).is_err(), "{bad}");
        }
        assert!(parse_patch(&json!(["x"])).is_err());
    }
}
