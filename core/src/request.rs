use crate::lang::Language;
use crate::privacy::{is_sensitive, redact_text};
use crate::provider::{model_options, response_format, Provider};
use crate::text::{truncate_utf16, utf16_len};
use serde::Serialize;
use serde_json::{json, Value};
use std::fs;
use std::path::Path;
use url::Url;

pub(crate) const PREDICTION_PROMPT: &str = include_str!("../prediction-prompt.txt");

/// Merges `patch` into `target`. Objects merge recursively, null removes a field, and any other
/// value replaces the field.
pub(crate) fn merge_json(target: &mut Value, patch: &Value) {
    match (target, patch) {
        (Value::Object(target), Value::Object(patch)) => {
            for (key, value) in patch {
                if value.is_null() {
                    target.remove(key);
                } else if let Some(existing) = target.get_mut(key) {
                    merge_json(existing, value);
                } else {
                    target.insert(key.clone(), value.clone());
                }
            }
        }
        (target, patch) => *target = patch.clone(),
    }
}

/// How many characters of a memory decide which language it is written in.
const MEMORY_DETECT_UTF16: usize = 8000;

/// How much of `MEMORY.md` is used, in UTF-16 code units, counted from the top. The limit depends
/// on the language the memory is written in ([`Language::memory_limit_utf16`]). Longer files are
/// cut at the last complete line.
pub fn memory_limit_utf16(text: &str) -> usize {
    Language::detect(&truncate_utf16(text, MEMORY_DETECT_UTF16)).memory_limit_utf16()
}

pub(crate) fn get_memory(path: &Path) -> Result<(Option<String>, bool), String> {
    if !path.exists() {
        return Ok((None, false));
    }
    let contents = fs::read_to_string(path).map_err(|error| error.to_string())?;
    let limit = memory_limit_utf16(&contents);
    let mut prefix = truncate_utf16(&contents, limit + 1);
    if utf16_len(&contents) > limit {
        let last_newline = prefix
            .match_indices('\n')
            .map(|(index, _)| index)
            .rfind(|index| utf16_len(&prefix[..*index]) < limit)
            .ok_or("MEMORY.md has no complete line within the limit.")?;
        prefix.truncate(last_newline);
    }
    let memo = prefix.trim().to_owned();
    if memo.is_empty() {
        return Ok((None, false));
    }
    let sensitive = is_sensitive(&memo);
    if sensitive {
        return Ok((redact_text(&memo), true));
    }
    Ok((Some(memo), false))
}

/// The built-in system prompt.
pub fn default_system_prompt() -> String {
    // The prompt file may be checked out with CRLF or mixed line endings (core.autocrlf), so
    // normalize it so that every build sends the same text.
    PREDICTION_PROMPT.trim_end().replace("\r\n", "\n")
}

/// The changing input, in the order it is sent: the text before the cursor comes last, right
/// where the suggestion continues it.
#[derive(Serialize)]
struct PredictionInput<'a> {
    local_datetime: &'a Value,
    after_cursor: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    suggested_max_chars: Option<u32>,
    before_cursor: &'a str,
}

pub(crate) fn build_prediction(args: &Value) -> Result<Value, String> {
    if PREDICTION_PROMPT.trim().is_empty() {
        return Err("The prediction prompt file must contain text.".into());
    }
    let mut sensitive = false;
    let context = args
        .get("context")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let following = args
        .get("following")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let mut context = context.to_owned();
    let mut following = following.to_owned();
    if is_sensitive(&format!("{context}{following}")) {
        sensitive = true;
        let safe_context = redact_text(&context);
        let safe_following = redact_text(&following);
        match (safe_context, safe_following) {
            (Some(before), Some(after)) if !is_sensitive(&format!("{before}{after}")) => {
                context = before;
                following = after;
            }
            _ => {
                return Ok(json!({
                    "error": "Prediction input was blocked by the local filter.",
                    "sensitive": true
                }))
            }
        }
    }

    let local_datetime = args
        .get("local_datetime")
        .cloned()
        .unwrap_or_else(|| Value::String(String::new()));
    let input_json = PredictionInput {
        local_datetime: &local_datetime,
        after_cursor: &following,
        suggested_max_chars: args
            .get("suggested_max_chars")
            .and_then(Value::as_u64)
            .and_then(|n| u32::try_from(n).ok())
            .filter(|&n| n > 0),
        before_cursor: &context,
    };
    let logged_input = if args
        .get("log_to_console")
        .and_then(Value::as_bool)
        .unwrap_or(false)
    {
        Some(serde_json::to_string(&input_json).map_err(|error| error.to_string())?)
    } else {
        None
    };

    let system_prompt = args
        .get("system_prompt")
        .and_then(Value::as_str)
        .filter(|prompt| !prompt.trim().is_empty())
        .map_or_else(default_system_prompt, |prompt| prompt.replace("\r\n", "\n"));
    let mut memory_text = None;
    if let Some(memory) = args
        .get("memory")
        .and_then(Value::as_str)
        .filter(|m| utf16_len(m) <= memory_limit_utf16(m))
    {
        if is_sensitive(memory) {
            sensitive = true;
        }
        if let Some(memory) = redact_text(memory) {
            memory_text = Some(
                serde_json::to_string(&json!({ "memory": memory }))
                    .map_err(|error| error.to_string())?,
            );
        }
    }
    let input_text = serde_json::to_string(&input_json).map_err(|error| error.to_string())?;
    let image = args
        .get("window_image")
        .and_then(Value::as_str)
        .filter(|image| !image.is_empty());

    let provider = Provider::parse(args.get("provider").and_then(Value::as_str))?;
    let endpoint = args
        .get("endpoint")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let url = Url::parse(endpoint).map_err(|_| "Invalid API endpoint.".to_owned())?;
    let model = args
        .get("model")
        .and_then(Value::as_str)
        .unwrap_or_default();

    // Fixed context comes first so that providers can reuse a cached prompt prefix.
    let mut payload = match provider {
        Provider::OpenAi => {
            let mut messages = vec![json!({ "role": "system", "content": system_prompt })];
            if let Some(memory) = &memory_text {
                messages.push(json!({ "role": "user", "content": memory }));
            }
            let content = match image {
                Some(image) => json!([
                    {"type": "image_url", "image_url": {"url": format!("data:image/jpeg;base64,{image}"), "detail": "auto"}},
                    {"type": "text", "text": input_text}
                ]),
                None => json!(input_text),
            };
            messages.push(json!({ "role": "user", "content": content }));
            json!({ "model": model, "messages": messages })
        }
        Provider::ChatGpt => {
            // The Responses API takes the system prompt as `instructions` (a system-role message
            // is refused) and the messages as typed content parts in `input`.
            let mut input = Vec::new();
            if let Some(memory) = &memory_text {
                input.push(json!({
                    "role": "user",
                    "content": [{ "type": "input_text", "text": memory }]
                }));
            }
            let mut content = Vec::new();
            if let Some(image) = image {
                content.push(json!({
                    "type": "input_image",
                    "image_url": format!("data:image/jpeg;base64,{image}")
                }));
            }
            content.push(json!({ "type": "input_text", "text": input_text }));
            input.push(json!({ "role": "user", "content": content }));
            json!({ "model": model, "instructions": system_prompt, "input": input })
        }
        Provider::Anthropic => {
            let mut system = json!([{ "type": "text", "text": system_prompt }]);
            let mut content = Vec::new();
            match &memory_text {
                Some(memory) => content.push(json!({
                    "type": "text",
                    "text": memory,
                    "cache_control": { "type": "ephemeral" }
                })),
                None => system[0]["cache_control"] = json!({ "type": "ephemeral" }),
            }
            if let Some(image) = image {
                content.push(json!({
                    "type": "image",
                    "source": { "type": "base64", "media_type": "image/jpeg", "data": image }
                }));
            }
            content.push(json!({ "type": "text", "text": input_text }));
            json!({
                "model": model,
                "system": system,
                "messages": [{ "role": "user", "content": content }]
            })
        }
    };
    merge_json(&mut payload, &model_options(provider, &url, model));
    if let Some(format) = response_format(provider, &url) {
        merge_json(&mut payload, &format);
    }

    Ok(json!({
        "body": serde_json::to_string(&payload).map_err(|error| error.to_string())?,
        "logged_input": logged_input,
        "sensitive": sensitive
    }))
}

/// Removes the screenshot from an already filtered prediction, leaving its text and options intact.
pub(crate) fn without_window_image(provider: Provider, body: &str) -> Option<String> {
    let mut payload: Value = serde_json::from_str(body).ok()?;
    let (messages, image_type) = match provider {
        Provider::OpenAi => ("messages", "image_url"),
        Provider::ChatGpt => ("input", "input_image"),
        Provider::Anthropic => ("messages", "image"),
    };
    let content = &mut payload.get_mut(messages)?.as_array_mut()?.last_mut()?["content"];
    let parts = content.as_array_mut()?;
    let count = parts.len();
    parts.retain(|part| part["type"] != image_type);
    if parts.len() == count {
        return None;
    }
    if provider == Provider::OpenAi {
        *content = parts.first()?.get("text")?.clone();
    }
    serde_json::to_string(&payload).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn optional_display_budget_is_sent_as_context() {
        for budget in [json!(42), Value::Null, json!(0)] {
            let built = build_prediction(&json!({
                "context": "Hello",
                "model": "fixture",
                "provider": "openai",
                "endpoint": "https://api.openai.com/v1/chat/completions",
                "suggested_max_chars": budget
            }))
            .unwrap();
            let body: Value = serde_json::from_str(built["body"].as_str().unwrap()).unwrap();
            let input: Value =
                serde_json::from_str(body["messages"][1]["content"].as_str().unwrap()).unwrap();
            if budget == json!(42) {
                assert_eq!(input["suggested_max_chars"], 42);
            } else {
                assert!(input.get("suggested_max_chars").is_none());
            }
            assert_eq!(input["before_cursor"], "Hello");
        }
    }

    #[test]
    fn builds_provider_specific_requests() {
        let args = |provider: &str, endpoint: &str, model: &str| {
            json!({
                "context": "Hello",
                "following": "",
                "memory": "Prefer short sentences.",
                "window_image": "AQID",
                "model": model,
                "endpoint": endpoint,
                "provider": provider,
                "local_datetime": "2026-11-26T10:00:00+09:00"
            })
        };
        let parse = |built: Value| -> Value {
            serde_json::from_str(built["body"].as_str().unwrap()).unwrap()
        };

        let body = parse(
            build_prediction(&args(
                "anthropic",
                "https://api.anthropic.com/v1/messages",
                "claude-haiku-5-5",
            ))
            .unwrap(),
        );
        assert_eq!(body["model"], "claude-haiku-5-5");
        assert_eq!(body["max_tokens"], 16000);
        assert!(body.get("thinking").is_none());
        assert!(body["system"][0]["text"]
            .as_str()
            .unwrap()
            .contains("before_cursor"));
        let content = body["messages"][0]["content"].as_array().unwrap();
        assert_eq!(body["messages"].as_array().unwrap().len(), 1);
        assert_eq!(content[0]["cache_control"]["type"], "ephemeral");
        assert!(content[0]["text"]
            .as_str()
            .unwrap()
            .contains("Prefer short sentences."));
        // The image comes before the input, so that the text before the cursor is last.
        assert_eq!(content[1]["source"]["media_type"], "image/jpeg");
        assert_eq!(content[1]["source"]["data"], "AQID");
        assert!(content[2]["text"]
            .as_str()
            .unwrap()
            .ends_with("\"before_cursor\":\"Hello\"}"));
        assert!(body.get("store").is_none() && body.get("max_completion_tokens").is_none());

        let body = parse(
            build_prediction(&args(
                "openai",
                "https://api.openai.com/v1/chat/completions",
                "gpt-6.2-sol",
            ))
            .unwrap(),
        );
        assert_eq!(body["store"], false);
        assert_eq!(body["max_completion_tokens"], 16000);
        assert!(body.get("reasoning_effort").is_none());

        assert!(build_prediction(&args("gemini", "https://example.invalid/", "m")).is_err());
    }

    #[test]
    fn builds_a_responses_request_for_chatgpt() {
        let args = || {
            json!({
                "context": "Hello",
                "following": "",
                "memory": "Prefer short sentences.",
                "window_image": "AQID",
                "model": "gpt-6.2-sol",
                "endpoint": "https://api.openai.com/v1/responses",
                "provider": "chatgpt",
                "local_datetime": "2026-11-26T10:00:00+09:00"
            })
        };
        let build = || -> Value {
            let built = build_prediction(&args()).unwrap();
            serde_json::from_str(built["body"].as_str().unwrap()).unwrap()
        };
        let body = build();
        assert_eq!(body["model"], "gpt-6.2-sol");
        assert_eq!(body["store"], false);
        assert_eq!(body["stream"], true);
        assert!(body.get("reasoning").is_none());
        // The system prompt is `instructions`; no message has the system role.
        assert!(body["instructions"]
            .as_str()
            .unwrap()
            .contains("before_cursor"));
        assert!(body.get("messages").is_none() && body.get("system").is_none());
        let input = body["input"].as_array().unwrap();
        assert_eq!(input.len(), 2);
        assert!(input.iter().all(|item| item["role"] == "user"));
        // The memory comes first, as fixed context; then the image and the input.
        assert_eq!(input[0]["content"][0]["type"], "input_text");
        assert!(input[0]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("Prefer short sentences."));
        let content = input[1]["content"].as_array().unwrap();
        assert_eq!(content[0]["type"], "input_image");
        assert_eq!(content[0]["image_url"], "data:image/jpeg;base64,AQID");
        assert!(content[1]["text"]
            .as_str()
            .unwrap()
            .ends_with("\"before_cursor\":\"Hello\"}"));
        // Fields the service refuses are never added by the defaults.
        for field in [
            "max_output_tokens",
            "max_tokens",
            "max_completion_tokens",
            "temperature",
            "top_p",
        ] {
            assert!(body.get(field).is_none(), "{field}");
        }
    }

    #[test]
    fn memory_limit_uses_complete_line() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("MEMORY.md");
        fs::write(&path, format!("{}\nrest", "x".repeat(3999))).unwrap();
        let (memory, _) = get_memory(&path).unwrap();
        assert_eq!(memory.unwrap().len(), 3999);
        fs::write(&path, "x".repeat(4001)).unwrap();
        assert!(get_memory(&path).is_err());
    }

    #[test]
    fn the_memory_limit_follows_the_language_of_the_memory() {
        assert_eq!(memory_limit_utf16("Writes formal emails."), 4000);
        assert_eq!(memory_limit_utf16("丁寧なメールを書く。"), 2000);
        assert_eq!(memory_limit_utf16("正式的邮件。"), 2000);
        assert_eq!(memory_limit_utf16("정중한 메일을 쓴다."), 2500);
        assert_eq!(memory_limit_utf16(""), 4000);

        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("MEMORY.md");
        // 1,999 characters and a second line: the first line fits in Japanese, and the whole
        // would have fit in English but is cut here.
        fs::write(
            &path,
            format!(
                "{}
あと",
                "あ".repeat(1999)
            ),
        )
        .unwrap();
        assert_eq!(get_memory(&path).unwrap().0.unwrap().chars().count(), 1999);
        fs::write(
            &path,
            format!(
                "{}
あと",
                "あ".repeat(2001)
            ),
        )
        .unwrap();
        assert!(get_memory(&path).is_err());
        fs::write(
            &path,
            format!(
                "{}
rest",
                "n".repeat(2001)
            ),
        )
        .unwrap();
        assert_eq!(
            get_memory(&path).unwrap().0.unwrap().chars().count(),
            2001 + 5
        );
    }
}

#[cfg(test)]
mod snapshots;

#[cfg(test)]
mod system_prompt_tests {
    use super::*;

    fn system_text(custom: Value) -> String {
        let built = build_prediction(&json!({
            "context": "Hello",
            "following": "",
            "model": "m",
            "endpoint": "https://api.openai.com/v1/chat/completions",
            "provider": "openai",
            "system_prompt": custom,
            "local_datetime": "2026-11-26T10:00:00+09:00"
        }))
        .unwrap();
        let body: Value = serde_json::from_str(built["body"].as_str().unwrap()).unwrap();
        body["messages"][0]["content"].as_str().unwrap().to_owned()
    }

    #[test]
    fn a_custom_system_prompt_replaces_the_built_in_one() {
        assert_eq!(
            system_text(json!("Continue the text.\r\nBriefly.")),
            "Continue the text.\nBriefly."
        );
        for unset in [Value::Null, json!(""), json!("  \n")] {
            assert_eq!(system_text(unset), default_system_prompt());
        }
    }
}
