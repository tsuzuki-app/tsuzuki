use crate::provider::Provider;
use serde_json::Value;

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

/// The first usable line of the response. Its length is left to the model and the prompt.
pub(crate) fn get_candidate(content: &str, context: &str) -> Option<String> {
    for line in content.split('\n') {
        let line = line.strip_suffix('\r').unwrap_or(line);
        let mut suffix = line.trim().to_owned();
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
}
