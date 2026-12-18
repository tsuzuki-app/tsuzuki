use crate::provider::Provider;
use serde_json::Value;
use std::collections::HashMap;

/// The response text, if the model finished normally or stopped at its output token limit (the
/// text up to the limit is kept), and whether it hit that limit.
pub(crate) fn response_text(provider: Provider, response: &Value) -> (Option<String>, bool) {
    match provider {
        // The summary that `parse_responses_stream` makes of the event stream.
        Provider::ChatGpt => {
            let status = response.get("status").and_then(Value::as_str);
            let truncated = status == Some("incomplete")
                && response.get("incomplete_reason").and_then(Value::as_str)
                    == Some("max_output_tokens");
            let text = response
                .get("text")
                .and_then(Value::as_str)
                .filter(|_| status == Some("completed") || truncated)
                .map(str::to_owned);
            (text, truncated)
        }
        Provider::OpenAi => {
            let choice = response
                .get("choices")
                .and_then(Value::as_array)
                .and_then(|choices| choices.first());
            let reason = choice
                .and_then(|choice| choice.get("finish_reason"))
                .and_then(Value::as_str);
            let text = choice
                .filter(|_| matches!(reason, Some("stop" | "length")))
                .and_then(|choice| choice.get("message")?.get("content")?.as_str())
                .map(str::to_owned);
            (text, reason == Some("length"))
        }
        Provider::Anthropic => {
            let reason = response.get("stop_reason").and_then(Value::as_str);
            let text = response
                .get("content")
                .and_then(Value::as_array)
                .filter(|_| matches!(reason, Some("end_turn" | "stop_sequence" | "max_tokens")))
                .map(|blocks| {
                    blocks
                        .iter()
                        .filter(|block| block.get("type").and_then(Value::as_str) == Some("text"))
                        .filter_map(|block| block.get("text").and_then(Value::as_str))
                        .collect::<String>()
                });
            (text, reason == Some("max_tokens"))
        }
    }
}

/// Why a Responses stream did not give a result.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum StreamError {
    /// The service said the response failed, for example when the usage limit of the plan is
    /// reached (`response.failed`, or an `error` event).
    Failed {
        code: Option<String>,
        message: Option<String>,
    },
    /// The stream ended without saying how the response finished.
    Ended,
}

/// Reads the server-sent events of a Responses API answer (`stream: true`) and sums them up as
/// `{"status": "completed" | "incomplete", "text": ..., "incomplete_reason": ...}`. The response
/// counts as successful only when `response.completed` arrives.
pub(crate) fn parse_responses_stream(body: &str) -> Result<Value, StreamError> {
    let mut deltas = String::new();
    let mut outcome: Option<Value> = None;
    let mut event = String::new();
    let mut data: Vec<&str> = Vec::new();
    // A final blank line may be missing; the empty last item dispatches the last event.
    for line in body.split('\n').chain(std::iter::once("")) {
        let line = line.strip_suffix('\r').unwrap_or(line);
        if !line.is_empty() {
            if line.starts_with(':') {
                continue;
            }
            let (field, value) = line.split_once(':').unwrap_or((line, ""));
            let value = value.strip_prefix(' ').unwrap_or(value);
            match field {
                "event" => event = value.to_owned(),
                "data" => data.push(value),
                _ => {}
            }
            continue;
        }
        let payload = data.join("\n");
        let name = std::mem::take(&mut event);
        data.clear();
        let Ok(payload) = serde_json::from_str::<Value>(&payload) else {
            continue;
        };
        let kind = payload
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or(&name)
            .to_owned();
        match kind.as_str() {
            "response.output_text.delta" => {
                if let Some(delta) = payload.get("delta").and_then(Value::as_str) {
                    deltas.push_str(delta);
                }
            }
            "response.completed" | "response.incomplete" => {
                let response = payload.get("response").unwrap_or(&Value::Null);
                let from_output = output_text(response);
                let text = if from_output.is_empty() {
                    std::mem::take(&mut deltas)
                } else {
                    from_output
                };
                let completed = kind == "response.completed";
                outcome = Some(serde_json::json!({
                    "status": if completed { "completed" } else { "incomplete" },
                    "text": text,
                    "incomplete_reason": response
                        .get("incomplete_details")
                        .and_then(|details| details.get("reason")),
                }));
            }
            "response.failed" | "error" => {
                let error = payload
                    .get("response")
                    .and_then(|response| response.get("error"))
                    .or_else(|| payload.get("error"))
                    .unwrap_or(&payload);
                let text = |name: &str| {
                    error
                        .get(name)
                        .and_then(Value::as_str)
                        .map(|text| text.chars().take(200).collect::<String>())
                };
                return Err(StreamError::Failed {
                    code: text("code"),
                    message: text("message"),
                });
            }
            _ => {}
        }
    }
    outcome.ok_or(StreamError::Ended)
}

/// The text of the finished messages in a response object: its `output_text` parts, joined.
fn output_text(response: &Value) -> String {
    response
        .get("output")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|item| item.get("type").and_then(Value::as_str) == Some("message"))
        .filter_map(|item| item.get("content").and_then(Value::as_array))
        .flatten()
        .filter(|part| part.get("type").and_then(Value::as_str) == Some("output_text"))
        .filter_map(|part| part.get("text").and_then(Value::as_str))
        .collect()
}

/// Why a response that gave no text did not end normally, in terms every provider shares.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Interruption {
    /// The service's safety filter stopped it.
    Filtered,
    /// The model declined to answer.
    Refused,
    /// Anything else that is not a normal end: a tool call, a pause, an unknown reason.
    Stopped,
}

/// The reason a response gave no text, when it did not end normally and did not simply run
/// into the output limit. `None` for a normal end (even with nothing usable in it).
pub(crate) fn interruption(provider: Provider, response: &Value) -> Option<Interruption> {
    match provider {
        Provider::ChatGpt => {
            let status = response.get("status").and_then(Value::as_str);
            let reason = response.get("incomplete_reason").and_then(Value::as_str);
            match (status, reason) {
                (Some("incomplete"), Some("max_output_tokens")) | (Some("completed"), _) => None,
                (Some("incomplete"), Some("content_filter")) => Some(Interruption::Filtered),
                (Some("incomplete"), _) => Some(Interruption::Stopped),
                _ => None,
            }
        }
        Provider::OpenAi => {
            let choice = response
                .get("choices")
                .and_then(Value::as_array)
                .and_then(|choices| choices.first())?;
            let refused = choice
                .get("message")
                .and_then(|message| message.get("refusal"))
                .and_then(Value::as_str)
                .is_some_and(|refusal| !refusal.is_empty());
            match choice.get("finish_reason").and_then(Value::as_str) {
                _ if refused => Some(Interruption::Refused),
                Some("stop" | "length") | None => None,
                Some("content_filter") => Some(Interruption::Filtered),
                Some(_) => Some(Interruption::Stopped),
            }
        }
        Provider::Anthropic => match response.get("stop_reason").and_then(Value::as_str) {
            Some("end_turn" | "stop_sequence" | "max_tokens") | None => None,
            Some("refusal") => Some(Interruption::Refused),
            Some(_) => Some(Interruption::Stopped),
        },
    }
}

/// Removes closing tags such as `</div>` or `</reasoning_effort>` that close nothing. A model
/// sometimes ends a suggestion with one, or with a control tag it saw in training. A closing tag is
/// kept only when an opening tag of the same name comes before it, in the text before the cursor
/// or earlier in the candidate, so a user who is really writing HTML or XML is not affected.
/// Opening tags are never touched.
fn remove_unmatched_closing_tags(candidate: &str, context: &str) -> String {
    if !candidate.contains("</") {
        return candidate.trim().to_owned();
    }
    let mut open: HashMap<String, usize> = HashMap::new();
    for tag in tags(context) {
        match tag.kind {
            TagKind::Open => *open.entry(tag.name).or_default() += 1,
            TagKind::Close => {
                if let Some(depth) = open.get_mut(&tag.name) {
                    *depth = depth.saturating_sub(1);
                }
            }
        }
    }
    let mut result = String::with_capacity(candidate.len());
    let mut copied = 0;
    for tag in tags(candidate) {
        match tag.kind {
            TagKind::Open => *open.entry(tag.name).or_default() += 1,
            TagKind::Close => match open.get_mut(&tag.name) {
                Some(depth) if *depth > 0 => *depth -= 1,
                _ => {
                    log::info!("removed an unmatched closing tag from the response");
                    result.push_str(&candidate[copied..tag.start]);
                    copied = tag.end;
                    // Do not leave two spaces where the tag stood between them.
                    if result.ends_with(char::is_whitespace)
                        && candidate[copied..].starts_with(char::is_whitespace)
                    {
                        copied += candidate[copied..].chars().next().map_or(0, char::len_utf8);
                    }
                }
            },
        }
    }
    result.push_str(&candidate[copied..]);
    result.trim().to_owned()
}

#[derive(PartialEq)]
enum TagKind {
    Open,
    Close,
}

struct Tag {
    kind: TagKind,
    /// Lower case, so `</DIV>` closes `<div>`.
    name: String,
    start: usize,
    end: usize,
}

/// The opening and closing tags in `text`. Self-closing tags such as `<br/>` close themselves and
/// are left out. A tag name is a letter followed by letters, digits, `_`, `-`, `:` or `.`.
fn tags(text: &str) -> Vec<Tag> {
    let bytes = text.as_bytes();
    let mut found = Vec::new();
    let mut index = 0;
    while let Some(offset) = text[index..].find('<') {
        let start = index + offset;
        index = start + 1;
        let closing = bytes.get(start + 1) == Some(&b'/');
        let name_start = start + 1 + usize::from(closing);
        if !bytes.get(name_start).is_some_and(u8::is_ascii_alphabetic) {
            continue;
        }
        let name_end = name_start
            + bytes[name_start..]
                .iter()
                .take_while(|byte| byte.is_ascii_alphanumeric() || b"_-:.".contains(byte))
                .count();
        let name = text[name_start..name_end].to_ascii_lowercase();
        if closing {
            let after = name_end
                + bytes[name_end..]
                    .iter()
                    .take_while(|byte| byte.is_ascii_whitespace())
                    .count();
            if bytes.get(after) == Some(&b'>') {
                found.push(Tag {
                    kind: TagKind::Close,
                    name,
                    start,
                    end: after + 1,
                });
                index = after + 1;
            }
        } else if let Some(close) = text[name_end..].find('>') {
            let end = name_end + close + 1;
            // An opening tag must continue as attributes, not as other text such as "a <b and c>".
            let continues = bytes
                .get(name_end)
                .is_some_and(|byte| byte.is_ascii_whitespace() || *byte == b'>' || *byte == b'/');
            if continues && !text[..end - 1].ends_with('/') {
                found.push(Tag {
                    kind: TagKind::Open,
                    name,
                    start,
                    end,
                });
            }
            if continues {
                index = end;
            }
        }
    }
    found
}

/// The `text` of a response of the form `{"text": "..."}`, which the prompt asks for so that a
/// leading space survives. `None` for any other response, which is then read as plain text, so a
/// model that answers without JSON still works. A response cut off inside the string, for example
/// at the output limit, gives the part that arrived rather than the JSON around it.
fn json_text(content: &str) -> Option<String> {
    let mut body = content.trim();
    if let Some(fenced) = body.strip_prefix("```") {
        // A code fence, with or without a language name: ```json {"text": "..."} ```
        let fenced = fenced.trim_start_matches(|c: char| c.is_ascii_alphabetic());
        body = fenced.trim().trim_end_matches("```").trim();
    }
    if !body.starts_with('{') {
        return None;
    }
    if let Some(Ok(Value::Object(object))) = serde_json::Deserializer::from_str(body)
        .into_iter::<Value>()
        .next()
    {
        return object.get("text")?.as_str().map(str::to_owned);
    }
    // Cut off before the string starts: there is nothing to insert, and the JSON is not text.
    let compact: String = body.chars().filter(|c| !c.is_whitespace()).collect();
    if compact.len() >= 2 && "{\"text\":\"".starts_with(&compact) {
        return Some(String::new());
    }
    // Not complete JSON: read the string after `"text":` as far as it goes.
    let rest = body
        .strip_prefix('{')?
        .trim_start()
        .strip_prefix("\"text\"")?;
    let mut chars = rest
        .trim_start()
        .strip_prefix(':')?
        .trim_start()
        .strip_prefix('"')?
        .chars();
    let mut text = String::new();
    while let Some(c) = chars.next() {
        match c {
            '"' => break,
            '\\' => match chars.next() {
                Some('n') => text.push('\n'),
                Some('t') => text.push('\t'),
                Some('r') => text.push('\r'),
                Some('b' | 'f') => {}
                Some('u') => {
                    let code: String = chars.by_ref().take(4).collect();
                    match u32::from_str_radix(&code, 16).ok().and_then(char::from_u32) {
                        Some(c) if code.len() == 4 => text.push(c),
                        _ => break,
                    }
                }
                Some(other) => text.push(other),
                None => break,
            },
            c => text.push(c),
        }
    }
    Some(text)
}

/// The first usable line of the response. Its length is left to the model and the prompt.
pub(crate) fn get_candidate(content: &str, context: &str) -> Option<String> {
    let decoded = json_text(content);
    let content = decoded.as_deref().unwrap_or(content);
    for line in content.split('\n') {
        let line = line.strip_suffix('\r').unwrap_or(line);
        let mut suffix = remove_unmatched_closing_tags(line.trim(), context);
        if suffix.is_empty() || suffix.chars().any(char::is_control) {
            continue;
        }
        if line.starts_with(' ')
            && !context.is_empty()
            && !context.chars().last().is_some_and(char::is_whitespace)
        {
            suffix.insert(0, ' ');
        }
        return Some(suffix);
    }
    log::info!("response had no usable line");
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn event(name: &str, data: Value) -> String {
        format!("event: {name}\ndata: {data}\n\n")
    }

    fn delta(text: &str) -> String {
        event(
            "response.output_text.delta",
            json!({"type": "response.output_text.delta", "delta": text}),
        )
    }

    fn completed(response: Value) -> String {
        event(
            "response.completed",
            json!({"type": "response.completed", "response": response}),
        )
    }

    #[test]
    fn a_completed_stream_gives_the_text_of_the_output() {
        let body = [
            event(
                "response.created",
                json!({"type": "response.created", "response": {}}),
            ),
            delta("Hel"),
            delta("lo"),
            completed(json!({"output": [
                {"type": "reasoning", "summary": []},
                {"type": "message", "content": [
                    {"type": "output_text", "text": "Hello"},
                    {"type": "refusal", "refusal": "no"},
                ]},
            ]})),
        ]
        .concat();
        let summary = parse_responses_stream(&body).unwrap();
        assert_eq!(summary["status"], "completed");
        assert_eq!(summary["text"], "Hello");
        assert_eq!(
            response_text(Provider::ChatGpt, &summary),
            (Some("Hello".to_owned()), false)
        );
    }

    #[test]
    fn the_deltas_are_used_when_the_completed_event_has_no_output() {
        let body = [delta("a b"), completed(json!({"output": []}))].concat();
        assert_eq!(parse_responses_stream(&body).unwrap()["text"], "a b");
    }

    #[test]
    fn the_stream_is_read_like_server_sent_events() {
        // Windows line ends, a comment, an event name without a type in the data, no final blank
        // line, and data split over lines.
        let body = concat!(
            ": keep-alive\r\n",
            "event: response.output_text.delta\r\n",
            "data: {\"delta\":\"x\"}\r\n\r\n",
            "event: response.completed\r\n",
            "data: {\"response\":\r\n",
            "data: {\"output\":[]}}",
        );
        let summary = parse_responses_stream(body).unwrap();
        assert_eq!(summary["text"], "x");
        assert_eq!(summary["status"], "completed");
    }

    #[test]
    fn running_into_the_output_limit_is_reported_and_keeps_the_text() {
        let incomplete = |reason: &str| {
            event(
                "response.incomplete",
                json!({"type": "response.incomplete", "response": {
                    "incomplete_details": {"reason": reason},
                    "output": [{"type": "message", "content": [
                        {"type": "output_text", "text": "cut"}
                    ]}]
                }}),
            )
        };
        let summary = parse_responses_stream(&incomplete("max_output_tokens")).unwrap();
        assert_eq!(
            response_text(Provider::ChatGpt, &summary),
            (Some("cut".to_owned()), true)
        );
        let summary = parse_responses_stream(&incomplete("content_filter")).unwrap();
        assert_eq!(response_text(Provider::ChatGpt, &summary), (None, false));
    }

    #[test]
    fn an_abnormal_end_without_text_has_a_reason() {
        let of = |provider, body: Value| interruption(provider, &body);
        assert_eq!(
            of(
                Provider::OpenAi,
                json!({"choices": [{"finish_reason": "content_filter"}]})
            ),
            Some(Interruption::Filtered)
        );
        assert_eq!(
            of(
                Provider::OpenAi,
                json!({"choices": [{"finish_reason": "tool_calls"}]})
            ),
            Some(Interruption::Stopped)
        );
        assert_eq!(
            of(
                Provider::OpenAi,
                json!({"choices": [{"finish_reason": "stop", "message": {"refusal": "no"}}]})
            ),
            Some(Interruption::Refused)
        );
        assert_eq!(
            of(
                Provider::OpenAi,
                json!({"choices": [{"finish_reason": "stop"}]})
            ),
            None
        );
        assert_eq!(
            of(Provider::Anthropic, json!({"stop_reason": "refusal"})),
            Some(Interruption::Refused)
        );
        assert_eq!(
            of(Provider::Anthropic, json!({"stop_reason": "tool_use"})),
            Some(Interruption::Stopped)
        );
        assert_eq!(
            of(Provider::Anthropic, json!({"stop_reason": "end_turn"})),
            None
        );
        assert_eq!(
            of(
                Provider::ChatGpt,
                json!({"status": "incomplete", "incomplete_reason": "content_filter"})
            ),
            Some(Interruption::Filtered)
        );
        assert_eq!(
            of(
                Provider::ChatGpt,
                json!({"status": "incomplete", "incomplete_reason": "max_output_tokens"})
            ),
            None
        );
    }

    #[test]
    fn a_failure_in_the_stream_carries_its_code() {
        let failed = event(
            "response.failed",
            json!({"type": "response.failed", "response": {"error": {
                "code": "subscription_sharing_usage_limit_exceeded",
                "message": "You have reached the usage limit."
            }}}),
        );
        // Text that came before the failure is not a result.
        let body = format!("{}{failed}", delta("x"));
        assert_eq!(
            parse_responses_stream(&body),
            Err(StreamError::Failed {
                code: Some("subscription_sharing_usage_limit_exceeded".into()),
                message: Some("You have reached the usage limit.".into()),
            })
        );
        let error = event(
            "error",
            json!({"type": "error", "code": "server_error", "message": "x"}),
        );
        assert_eq!(
            parse_responses_stream(&error),
            Err(StreamError::Failed {
                code: Some("server_error".into()),
                message: Some("x".into()),
            })
        );
    }

    #[test]
    fn a_stream_that_never_finishes_is_not_a_result() {
        let cut = delta("x");
        for body in [
            cut.as_str(),
            "",
            "data: [DONE]\n\n",
            "{\"id\":\"not a stream\"}",
        ] {
            assert_eq!(
                parse_responses_stream(body),
                Err(StreamError::Ended),
                "{body}"
            );
        }
    }

    #[test]
    fn a_long_candidate_is_kept_whole() {
        let latin = "word ".repeat(60).trim_end().to_owned();
        assert_eq!(get_candidate(&latin, "x"), Some(latin.clone()));
        let japanese = format!("{}。{}。", "あ".repeat(80), "い".repeat(80));
        assert_eq!(get_candidate(&japanese, ""), Some(japanese.clone()));
        // Empty lines are skipped, and only the first usable line is taken.
        assert_eq!(
            get_candidate("\n続きはこちら\n次の行", "x"),
            Some("続きはこちら".into())
        );
    }

    #[test]
    fn a_closing_tag_that_closes_nothing_is_removed() {
        let of = |content: &str, context: &str| get_candidate(content, context);
        assert_eq!(
            of("update the agenda.</div>", "so I'll "),
            Some("update the agenda.".into())
        );
        assert_eq!(
            of("is possible, so</reasoning_effort>", "It "),
            Some("is possible, so".into())
        );
        assert_eq!(
            of("one </thinking> two", "x "),
            Some("one two".into()),
            "no double space is left"
        );
        // A response that is only such a tag has nothing to insert; the next line is used.
        assert_eq!(of("</div>", "x"), None);
        assert_eq!(of("</div>\nnext", "x"), Some("next".into()));
        // An unfinished tag, a comparison and other text are not tags.
        assert_eq!(of("a </ b> c", "x"), Some("a </ b> c".into()));
        assert_eq!(of("if a<b and c>d", "x"), Some("if a<b and c>d".into()));
    }

    #[test]
    fn a_closing_tag_with_an_opening_tag_is_kept() {
        let of = |content: &str, context: &str| get_candidate(content, context);
        // The opening tag is before the cursor.
        assert_eq!(
            of("text</div>", "<div class=\"a\">"),
            Some("text</div>".into())
        );
        assert_eq!(of("</p>", "<p>Hello"), Some("</p>".into()));
        assert_eq!(of("</DIV>", "<div>"), Some("</DIV>".into()));
        // The opening tag is in the candidate itself.
        assert_eq!(of("<b>bold</b>", "Say "), Some("<b>bold</b>".into()));
        // Each opening tag closes once: the second closing tag closes nothing.
        assert_eq!(of("</div></div>", "<div>"), Some("</div>".into()));
        // A tag already closed before the cursor does not stay open, and a self-closing tag
        // never opens.
        assert_eq!(of("x</div>", "<div></div>"), Some("x".into()));
        assert_eq!(of("x</br>", "a<br/>"), Some("x".into()));
        // Nested tags.
        assert_eq!(of("</li></ul>", "<ul><li>one"), Some("</li></ul>".into()));
    }

    #[test]
    fn the_leading_space_follows_the_text_before_the_cursor() {
        let of = |content: &str, context: &str| get_candidate(content, context);
        // After a word, the model's leading space is kept.
        assert_eq!(
            of(" on the way.", "It's already"),
            Some(" on the way.".into())
        );
        // In the middle of a word it is not added, and a stray one is dropped only if the
        // cursor follows a space.
        assert_eq!(
            of("ady on the way.", "It's alre"),
            Some("ady on the way.".into())
        );
        // After a space, a leading space from the model is not doubled.
        assert_eq!(
            of(" update the agenda.", "so I'll "),
            Some("update the agenda.".into())
        );
        assert_eq!(
            of("update the agenda.", "so I'll "),
            Some("update the agenda.".into())
        );
        // After a line break, too.
        assert_eq!(of(" next", "line\n"), Some("next".into()));
    }

    #[test]
    fn a_json_response_gives_its_text_with_the_leading_space() {
        let of = |content: &str, context: &str| get_candidate(content, context);
        assert_eq!(
            of(r#"{"text": " on the way."}"#, "It's already"),
            Some(" on the way.".into())
        );
        assert_eq!(
            of(r#"{"text": "ady on the way."}"#, "It's alre"),
            Some("ady on the way.".into())
        );
        // After a space the model's space is not doubled.
        assert_eq!(
            of(r#"{"text": " on the way."}"#, "It's already "),
            Some("on the way.".into())
        );
        assert_eq!(
            of("  {\"text\":\"10時から\"}\n", "明日の打ち合わせは"),
            Some("10時から".into())
        );
        // A code fence around the object, with or without a language name.
        assert_eq!(
            of("```json\n{\"text\": \" a\"}\n```", "x"),
            Some(" a".into())
        );
        assert_eq!(of("```\n{\"text\": \" a\"}\n```", "x"), Some(" a".into()));
        // Escapes, braces and quotes inside the text.
        assert_eq!(
            of(r#"{"text": " if (a) { \"b\" }\\n\u00e9"}"#, "x"),
            Some(" if (a) { \"b\" }\\n\u{e9}".into())
        );
        // Only the first line of the text is used, as for plain text.
        assert_eq!(of(r#"{"text": "one\ntwo"}"#, "x"), Some("one".into()));
        // Text after the object and other keys are ignored.
        assert_eq!(
            of(r#"{"note": 1, "text": " a"} trailing"#, "x"),
            Some(" a".into())
        );
        // Nothing to insert.
        assert_eq!(of(r#"{"text": ""}"#, "x"), None);
        assert_eq!(of(r#"{"text": "   "}"#, "x"), None);
    }

    #[test]
    fn a_json_response_cut_off_inside_the_text_gives_the_part_that_arrived() {
        let of = |content: &str, context: &str| get_candidate(content, context);
        assert_eq!(
            of(r#"{"text": " past six, so I should"#, "It's already"),
            Some(" past six, so I should".into())
        );
        assert_eq!(
            of("{\"text\": \"a \\", "x"),
            Some("a".into()),
            "a lone backslash at the end is dropped"
        );
        assert_eq!(of(r#"{"text": "caf\u00"#, "x"), Some("caf".into()));
        // Cut before the text starts: nothing to insert, and no JSON is typed.
        assert_eq!(of(r#"{"text": "#, "x"), None);
        assert_eq!(of(r#"{"te"#, "x"), None);
        assert_eq!(of(r#"{"text""#, "x"), None);
        assert_eq!(of("{", "x"), Some("{".into()));
    }

    #[test]
    fn a_response_that_is_not_such_json_is_plain_text() {
        let of = |content: &str, context: &str| get_candidate(content, context);
        assert_eq!(
            of("on the way.", "It's already"),
            Some("on the way.".into())
        );
        assert_eq!(
            of(" on the way.", "It's already"),
            Some(" on the way.".into())
        );
        // Code the user is writing is not unwrapped.
        assert_eq!(of("{ return x; }", "fn f() "), Some("{ return x; }".into()));
        assert_eq!(of(r#"{"a": 1}"#, "x = "), Some(r#"{"a": 1}"#.into()));
        assert_eq!(of(r#"{"text": 5}"#, "x = "), Some(r#"{"text": 5}"#.into()));
        assert_eq!(of("[\"text\"]", "x = "), Some("[\"text\"]".into()));
    }

    #[test]
    fn a_stray_closing_tag_is_removed_from_the_json_text_too() {
        assert_eq!(
            get_candidate(r#"{"text": " so I'll go.</div>"}"#, "Well"),
            Some(" so I'll go.".into())
        );
        assert_eq!(
            get_candidate(r#"{"text": "x</reasoning_effort>"}"#, "a "),
            Some("x".into())
        );
    }
}
