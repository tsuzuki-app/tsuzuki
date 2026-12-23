//! Sends prediction requests and reads the responses. The transport rules match the PowerShell
//! shell: API keys travel only over HTTPS, plain HTTP is allowed only to a loopback address and
//! then without credentials, and remote HTTP is refused.

use crate::provider::Provider;
pub use crate::response::Interruption;
use crate::response::{
    get_candidate, interruption, parse_responses_stream, response_text, StreamError,
};
use serde_json::Value;
use std::net::IpAddr;
use std::time::Duration;
use url::{Host, Url};

/// Models think at their own default depth, which can take tens of seconds (Gemini 4 Neon went
/// past 15 seconds), so the limit only catches a request that is stuck.
pub const REQUEST_TIMEOUT: Duration = Duration::from_secs(60);

/// One prediction request, ready to send.
#[derive(Clone, Debug)]
pub struct PredictionRequest {
    pub provider: Provider,
    pub endpoint: String,
    /// The JSON request body exactly as it will be sent.
    pub body: String,
    /// Required for HTTPS endpoints and refused for HTTP ones.
    pub api_key: Option<String>,
    /// The text before the cursor, used to decide the candidate's leading space.
    pub context: String,
}

/// A request for the list of models a service offers.
#[derive(Clone, Debug)]
pub struct ModelsRequest {
    pub provider: Provider,
    pub endpoint: String,
    /// Required for HTTPS endpoints and refused for HTTP ones.
    pub api_key: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct ModelChoice {
    pub id: String,
    pub display_name: String,
}

/// The parsed outcome of a successful HTTP exchange.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PredictionOutcome {
    pub candidate: Option<String>,
    /// True when the model stopped at its output token limit.
    pub truncated: bool,
    /// Why the answer gave no text, when it did not end normally (not for the output limit).
    pub interruption: Option<Interruption>,
    /// The response body as received, for saving next to the saved request.
    pub body: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SendError {
    /// The endpoint or credentials break the transport rules; nothing was sent.
    Refused(String),
    /// The server answered with a non-success status.
    Status { code: u16, message: Option<String> },
    /// The server accepted the request, then reported inside the answer that it failed (the
    /// Responses API does this when a plan's usage limit is reached).
    Failed {
        code: Option<String>,
        message: Option<String>,
    },
    /// The connection failed, or the body was not JSON.
    Network(String),
    /// The service did not answer within the time limit.
    TimedOut,
    /// The browser sign-in is missing or is no longer accepted, so nothing was sent or the
    /// service refused the token even after it was renewed.
    SignInRequired,
}

impl SendError {
    /// Whether the service refused the request because it does not take the JSON schema of the
    /// answer (for this model, or at all). The same request without it may work.
    pub(crate) fn rejects_response_schema(&self) -> bool {
        let Self::Status {
            code: 400 | 404 | 415 | 422,
            message: Some(message),
        } = self
        else {
            return false;
        };
        let message = message.to_ascii_lowercase();
        [
            "response_format",
            "output_config",
            "schema",
            "structured output",
            "text.format",
            "output_format",
            "response format",
        ]
        .iter()
        .any(|term| message.contains(term))
    }

    pub(crate) fn rejects_image_input(&self) -> bool {
        let (code, message) = match self {
            Self::Status {
                code: 404,
                message: Some(message),
            } => {
                return message
                    .trim()
                    .eq_ignore_ascii_case("No endpoints found that support image input");
            }
            Self::Status {
                code: 400 | 415 | 422,
                message,
            } => (None, message.as_deref()),
            Self::Failed { code, message } => (code.as_deref(), message.as_deref()),
            _ => return false,
        };
        if matches!(
            code,
            Some("unsupported_image_input" | "image_input_not_supported")
        ) {
            return true;
        }
        let message = message.unwrap_or_default().to_ascii_lowercase();
        let mentions_image = ["image", "vision", "multimodal"]
            .iter()
            .any(|term| message.contains(term));
        mentions_image
            && [
                "does not support image",
                "does not support vision",
                "does not support multimodal",
                "does not support input_image",
                "image input is not supported",
                "image input not supported",
                "images are not supported",
                "image_url is only supported",
                "only supports text",
                "only support text",
                "not a multimodal model",
            ]
            .iter()
            .any(|term| message.contains(term))
    }
}

impl std::fmt::Display for SendError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Refused(message) | Self::Network(message) => formatter.write_str(message),
            Self::TimedOut => formatter.write_str("The API request timed out."),
            Self::SignInRequired => formatter.write_str("Sign in to ChatGPT again."),
            Self::Status {
                code,
                message: Some(message),
            } => write!(formatter, "API HTTP {code}: {message}"),
            Self::Status {
                code,
                message: None,
            } => write!(formatter, "API HTTP {code}"),
            Self::Failed { code, message } => match (code, message) {
                (Some(code), Some(message)) => write!(formatter, "API error {code}: {message}"),
                (Some(text), None) | (None, Some(text)) => write!(formatter, "API error: {text}"),
                (None, None) => formatter.write_str("The API reported an error."),
            },
        }
    }
}

/// True for `localhost` and loopback IP addresses, like .NET's `Uri.IsLoopback`.
pub fn is_loopback(url: &Url) -> bool {
    match url.host() {
        Some(Host::Domain(domain)) => domain.eq_ignore_ascii_case("localhost"),
        Some(Host::Ipv4(address)) => IpAddr::V4(address).is_loopback(),
        Some(Host::Ipv6(address)) => IpAddr::V6(address).is_loopback(),
        None => false,
    }
}

/// True for an address inside a private network: private and link-local IP addresses, unique
/// local IPv6 addresses, `.local`-style names, and single-label names such as `llm`. Plain HTTP
/// may go there, for a model that runs on an intranet.
pub fn is_private_network(url: &Url) -> bool {
    match url.host() {
        Some(Host::Domain(domain)) => {
            let domain = domain.trim_end_matches('.').to_ascii_lowercase();
            !domain.contains('.')
                || ["local", "lan", "internal", "intranet", "home.arpa"]
                    .iter()
                    .any(|suffix| domain.ends_with(&format!(".{suffix}")))
        }
        Some(Host::Ipv4(address)) => address.is_private() || address.is_link_local(),
        Some(Host::Ipv6(address)) => {
            // Unique local (fc00::/7) and link-local (fe80::/10).
            let first = address.segments()[0];
            first & 0xfe00 == 0xfc00 || first & 0xffc0 == 0xfe80
        }
        None => false,
    }
}

/// True when the address is plain HTTP to another computer on the network: allowed, but the text
/// is not encrypted on the way, so the settings warn about it.
pub fn is_unencrypted_network(url: &Url) -> bool {
    url.scheme() == "http" && !is_loopback(url) && is_private_network(url)
}

/// Checks where a request may go and whether it may carry the API key.
pub fn check_transport(endpoint: &Url, api_key: Option<&str>) -> Result<(), SendError> {
    let has_key = api_key.is_some_and(|key| !key.is_empty());
    match endpoint.scheme() {
        "https" if has_key => Ok(()),
        "https" => Err(SendError::Refused(
            "An API key is required for HTTPS endpoints.".into(),
        )),
        "http" if !is_loopback(endpoint) && !is_private_network(endpoint) => {
            Err(SendError::Refused(
                "Endpoints on the internet must use HTTPS. API keys must never be sent over HTTP."
                    .into(),
            ))
        }
        "http" if has_key => Err(SendError::Refused(
            "HTTP predictions must not include authorization headers.".into(),
        )),
        "http" => Ok(()),
        _ => Err(SendError::Refused(
            "API endpoints must use HTTP or HTTPS.".into(),
        )),
    }
}

/// A reusable HTTP client. Certificates are checked against the OS certificate store.
#[derive(Clone)]
pub struct HttpClient {
    client: reqwest::Client,
}

impl HttpClient {
    pub fn new() -> Result<Self, String> {
        let client = reqwest::Client::builder()
            .timeout(REQUEST_TIMEOUT)
            // Some services, especially ones behind a content delivery network, refuse a request
            // that names no client. Only the program's name and version are sent.
            .user_agent(concat!("Tsuzuki/", env!("CARGO_PKG_VERSION")))
            // Never follow a redirect: it could carry the key elsewhere or downgrade to HTTP.
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|error| error.to_string())?;
        Ok(Self { client })
    }

    /// Sends the request. Dropping the returned future cancels the request.
    pub async fn send(&self, request: &PredictionRequest) -> Result<PredictionOutcome, SendError> {
        let endpoint = Url::parse(&request.endpoint)
            .map_err(|_| SendError::Refused("Invalid API endpoint.".into()))?;
        check_transport(&endpoint, request.api_key.as_deref())?;

        let mut builder = self
            .client
            .post(endpoint)
            .header(
                reqwest::header::CONTENT_TYPE,
                "application/json; charset=utf-8",
            )
            .body(request.body.clone());
        if request.provider == Provider::ChatGpt {
            builder = builder.header(reqwest::header::ACCEPT, "text/event-stream");
        }
        let builder = with_provider_headers(builder, request.provider, request.api_key.as_deref())?;

        let response = builder.send().await.map_err(network_error)?;
        let status = response.status();
        let bytes = response.bytes().await.map_err(network_error)?;
        if !status.is_success() {
            return Err(SendError::Status {
                code: status.as_u16(),
                message: error_message(&bytes),
            });
        }
        let value = if request.provider == Provider::ChatGpt {
            // The Responses API answers with an event stream, which is read when it is complete.
            parse_responses_stream(&String::from_utf8_lossy(&bytes)).map_err(
                |error| match error {
                    StreamError::Failed { code, message } => SendError::Failed { code, message },
                    StreamError::Ended => SendError::Network(
                        "The API response ended before it was complete.".to_owned(),
                    ),
                },
            )?
        } else {
            serde_json::from_slice::<Value>(&bytes).map_err(|error| {
                SendError::Network(format!("The API response was not JSON: {error}"))
            })?
        };
        let mut outcome = parse_outcome(request.provider, &value, &request.context);
        outcome.body = String::from_utf8_lossy(&bytes).into_owned();
        Ok(outcome)
    }
}

impl HttpClient {
    /// Asks the service which models it offers. Dropping the returned future cancels the request.
    pub async fn list_models(
        &self,
        request: &ModelsRequest,
    ) -> Result<Vec<ModelChoice>, SendError> {
        let endpoint = Url::parse(&request.endpoint)
            .map_err(|_| SendError::Refused("Invalid API endpoint.".into()))?;
        if request.provider == Provider::ChatGpt
            && endpoint.as_str() != crate::chatgpt::MODELS_ENDPOINT
        {
            return Err(SendError::Refused(
                "Invalid ChatGPT model-list endpoint.".into(),
            ));
        }
        check_transport(&endpoint, request.api_key.as_deref())?;
        if request.provider == Provider::OpenAi
            && endpoint.as_str() == crate::provider::GEMINI_MODELS_ENDPOINT
        {
            let key = sensitive_header_value(request.api_key.as_deref().unwrap_or_default())?;
            let mut names = Vec::new();
            let mut page_tokens = std::collections::HashSet::new();
            let mut page_url = endpoint.clone();
            loop {
                let value =
                    read_model_page(self.client.get(page_url).header("x-goog-api-key", &key))
                        .await?;
                names.extend(parse_gemini_models(&value)?);
                let Some(token) = value["nextPageToken"]
                    .as_str()
                    .filter(|token| !token.is_empty())
                else {
                    break;
                };
                if !page_tokens.insert(token.to_owned()) {
                    return Err(SendError::Network(
                        "Google repeated a model list page token.".into(),
                    ));
                }
                page_url = endpoint.clone();
                page_url.query_pairs_mut().append_pair("pageToken", token);
            }
            return Ok(gemini_model_choices(names));
        }
        if endpoint.as_str() == crate::provider::CLAUDE_MODELS_ENDPOINT {
            return self
                .list_claude_models(endpoint, request.api_key.as_deref())
                .await;
        }
        let builder = with_provider_headers(
            self.client.get(endpoint),
            request.provider,
            request.api_key.as_deref(),
        )?;
        let value = read_model_page(builder).await?;
        if request.provider == Provider::ChatGpt {
            return parse_chatgpt_models(&value);
        }
        Ok(parse_models(request.provider, &value)
            .into_iter()
            .map(model_choice)
            .collect())
    }

    async fn list_claude_models(
        &self,
        endpoint: Url,
        api_key: Option<&str>,
    ) -> Result<Vec<ModelChoice>, SendError> {
        let mut models = Vec::new();
        let mut seen_models = std::collections::HashSet::new();
        let mut page_cursors = std::collections::HashSet::new();
        let mut page_url = endpoint.clone();
        loop {
            let builder =
                with_provider_headers(self.client.get(page_url), Provider::Anthropic, api_key)?;
            let page = read_model_page(builder).await?;
            if !page["data"].is_array() {
                return Err(SendError::Network(
                    "The Claude model list has no data array.".into(),
                ));
            }
            for id in parse_models(Provider::Anthropic, &page) {
                if seen_models.insert(id.clone()) {
                    models.push(model_choice(id));
                }
            }
            if page["has_more"].as_bool() != Some(true) {
                return Ok(models);
            }
            let cursor = page["last_id"].as_str().filter(|id| !id.is_empty());
            let Some(cursor) = cursor.filter(|id| page_cursors.insert((*id).to_owned())) else {
                return Err(SendError::Network(
                    "Claude returned an invalid model list cursor.".into(),
                ));
            };
            page_url = endpoint.clone();
            page_url.query_pairs_mut().append_pair("after_id", cursor);
        }
    }
}

fn model_choice(id: String) -> ModelChoice {
    ModelChoice {
        display_name: id.clone(),
        id,
    }
}

fn gemini_model_choices(mut ids: Vec<String>) -> Vec<ModelChoice> {
    use crate::presets::GEMINI_DEFAULT_MODEL;

    ids.sort_unstable_by(|left, right| {
        (right == GEMINI_DEFAULT_MODEL)
            .cmp(&(left == GEMINI_DEFAULT_MODEL))
            .then_with(|| compare_model_ids(right, left))
    });
    ids.dedup();
    ids.into_iter().map(model_choice).collect()
}

// Compare runs of digits as integers, including runs too long for an integer type.
fn compare_model_ids(left: &str, right: &str) -> std::cmp::Ordering {
    let mut left_runs = left
        .as_bytes()
        .chunk_by(|a, b| a.is_ascii_digit() == b.is_ascii_digit());
    let mut right_runs = right
        .as_bytes()
        .chunk_by(|a, b| a.is_ascii_digit() == b.is_ascii_digit());
    loop {
        let (a, b) = match (left_runs.next(), right_runs.next()) {
            (Some(a), Some(b)) => (a, b),
            (None, Some(_)) => return std::cmp::Ordering::Less,
            (Some(_), None) => return std::cmp::Ordering::Greater,
            // Break ties consistently, including different spellings of the same number.
            (None, None) => return left.cmp(right),
        };
        let order = if a[0].is_ascii_digit() && b[0].is_ascii_digit() {
            let a = &a[a.iter().position(|&digit| digit != b'0').unwrap_or(a.len())..];
            let b = &b[b.iter().position(|&digit| digit != b'0').unwrap_or(b.len())..];
            a.len().cmp(&b.len()).then_with(|| a.cmp(b))
        } else {
            a.cmp(b)
        };
        if order != std::cmp::Ordering::Equal {
            return order;
        }
    }
}

async fn read_model_page(builder: reqwest::RequestBuilder) -> Result<Value, SendError> {
    let response = builder.send().await.map_err(network_error)?;
    let status = response.status();
    let bytes = response.bytes().await.map_err(network_error)?;
    if !status.is_success() {
        return Err(SendError::Status {
            code: status.as_u16(),
            message: error_message(&bytes),
        });
    }
    serde_json::from_slice::<Value>(&bytes)
        .map_err(|error| SendError::Network(format!("The model list was not JSON: {error}")))
}

fn parse_gemini_models(response: &Value) -> Result<impl Iterator<Item = String> + '_, SendError> {
    let entries = response["models"].as_array().ok_or_else(|| {
        SendError::Network("The Google model list is missing the models array.".into())
    })?;
    Ok(entries.iter().filter_map(|entry| {
        let id = entry["name"].as_str()?.strip_prefix("models/")?;
        let family = id.strip_prefix("gemini-")?;
        let major = family.split(['.', '-']).next()?.parse::<u32>();
        let text_generation = entry["supportedGenerationMethods"]
            .as_array()?
            .iter()
            .any(|method| method.as_str() == Some("generateContent"));
        const SPECIALIZED: &[&str] = &[
            "live",
            "translate",
            "translation",
            "translator",
            "computer-use",
            "custom-tool",
            "nano-banana",
            "imagen",
            "omni",
            "video",
            "veo",
            "robotics",
            "deep-research",
            "antigravity",
            "emb",
            "native-audio",
            "music",
            "lyria",
            "aqa",
            "safety-classifier",
        ];
        (text_generation
            && (id == crate::presets::GEMINI_DEFAULT_MODEL
                || major.is_ok_and(|major| major >= 3)
                || family.ends_with("-latest"))
            && is_text_model(id)
            && !SPECIALIZED.iter().any(|word| id.contains(word)))
        .then(|| id.to_owned())
    }))
}

/// Adds the headers that the provider needs: its fixed ones and the API key.
fn with_provider_headers(
    mut builder: reqwest::RequestBuilder,
    provider: Provider,
    api_key: Option<&str>,
) -> Result<reqwest::RequestBuilder, SendError> {
    if let Value::Object(headers) = provider.extra_headers() {
        for (name, value) in headers {
            if let Some(value) = value.as_str() {
                builder = builder.header(name, value);
            }
        }
    }
    if let Some(key) = api_key.filter(|key| !key.is_empty()) {
        let (header, value) = auth_header(provider, key)?;
        builder = builder.header(header, value);
    }
    Ok(builder)
}

#[cfg(test)]
#[test]
fn chatgpt_catalog_preserves_display_order_and_model_ids() {
    let catalog = serde_json::json!({"models": [
        {"visibility":"list","slug":"z-model","display_name":"First"},
        {"visibility":"hide","slug":"hidden","display_name":"Hidden"},
        {"visibility":"list","slug":"a-model"},
        {"visibility":"list","slug":"z-model","display_name":"Duplicate"},
        {"visibility":"list","slug":""}
    ]});
    assert_eq!(
        parse_chatgpt_models(&catalog).unwrap(),
        [
            ModelChoice {
                id: "z-model".into(),
                display_name: "First".into()
            },
            ModelChoice {
                id: "a-model".into(),
                display_name: "a-model".into()
            },
        ]
    );
    assert!(parse_chatgpt_models(&serde_json::json!({"data": []})).is_err());
}

fn parse_chatgpt_models(response: &Value) -> Result<Vec<ModelChoice>, SendError> {
    let entries = response["models"].as_array().ok_or_else(|| {
        SendError::Network("The ChatGPT model list is missing the models array.".into())
    })?;
    let mut seen = std::collections::HashSet::new();
    Ok(entries
        .iter()
        .filter_map(|entry| {
            if entry["visibility"].as_str() != Some("list") {
                return None;
            }
            let id = entry["slug"].as_str().filter(|id| !id.trim().is_empty())?;
            if !seen.insert(id) {
                return None;
            }
            let display_name = entry["display_name"]
                .as_str()
                .filter(|name| !name.trim().is_empty())
                .unwrap_or(id);
            Some(ModelChoice {
                id: id.into(),
                display_name: display_name.into(),
            })
        })
        .collect())
}

/// The names of the models a service offers that can write text, from its model list.
///
/// The list is `{"data": [{"id": ...}]}` (OpenAI, Anthropic, and compatible services). IDs with
/// the `models/` prefix are shortened to their model name. Models for
/// other uses (embeddings, speech, images) are left out. OpenAI-style lists have no useful order,
/// so they are sorted; Anthropic lists the newest first, which is kept.
pub fn parse_models(provider: Provider, response: &Value) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    for entry in response
        .get("data")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let Some(id) = entry.get("id").and_then(Value::as_str) else {
            continue;
        };
        let name = id.strip_prefix("models/").unwrap_or(id).trim();
        if !name.is_empty() && is_text_model(name) && !names.iter().any(|known| known == name) {
            names.push(name.to_owned());
        }
    }
    if provider != Provider::Anthropic {
        names.sort();
    }
    names
}

/// Whether a model name is not one for embeddings, speech, images, or moderation. A guess from
/// the name, which only keeps the list short; the user can still type any name.
fn is_text_model(name: &str) -> bool {
    const OTHER_USES: [&str; 11] = [
        "embed",
        "whisper",
        "tts",
        "speech",
        "transcribe",
        "dall-e",
        "image",
        "moderation",
        "rerank",
        "realtime",
        "audio",
    ];
    let name = name.to_ascii_lowercase();
    !OTHER_USES.iter().any(|word| name.contains(word))
}

#[cfg(test)]
#[test]
fn google_catalog_lists_general_text_models_from_generation_three_onward_and_aliases() {
    let names = [
        "gemini-3.8-flash",
        "gemini-3.5-flash-lite",
        "gemini-3.1-pro-preview",
        "gemini-4-hydrogen",
        "gemini-5.2-flash-preview",
        "gemini-10-pro",
        "gemini-flash-lite-latest",
        "gemini-helium",
        "gemini-2.5-pro",
        "gemini-3-flash-live",
        "gemini-3-flash-tts",
        "gemini-3-flash-audio",
        "gemini-3-translate",
        "gemini-3-translation",
        "gemini-5-translator",
        "gemini-3-computer-use",
        "gemini-3-custom-tools",
        "gemini-3-nano-banana",
        "gemini-3-pro-image",
        "gemini-3-imagen",
        "gemini-3-omni",
        "gemini-3-video",
        "gemini-3-robotics",
        "gemini-3-deep-research",
        "gemini-3-antigravity",
        "gemini-3-emb",
        "gemini-5-safety-classifier",
        "gemini-image-latest",
        "veo-3",
        "gemma-4",
    ];
    let mut entries: Vec<_> = names
        .iter()
        .map(|name| {
            serde_json::json!({
                "name": format!("models/{name}"),
                "supportedGenerationMethods": ["generateContent"],
            })
        })
        .collect();
    entries.push(serde_json::json!({
        "name": "models/gemini-4-flash",
        "supportedGenerationMethods": ["countTokens"],
    }));
    let catalog = serde_json::json!({"models": entries});
    assert_eq!(
        parse_gemini_models(&catalog).unwrap().collect::<Vec<_>>(),
        &names[..8]
    );
    assert!(parse_gemini_models(&serde_json::json!({"data": []})).is_err());
}

#[cfg(test)]
#[test]
fn google_choices_pin_the_default_and_sort_unique_ids_by_descending_natural_order() {
    let ids = [
        "gemini-3.2-flash",
        "gemini-5-flash-preview-2",
        "gemini-10-pro",
        "gemini-helium",
        "gemini-5-flash-preview-10",
        "gemini-3.10-flash",
        "gemini-10-pro",
        "gemini-helium",
    ];
    let models = gemini_model_choices(ids.map(str::to_owned).to_vec());
    assert_eq!(
        models
            .iter()
            .map(|model| model.id.as_str())
            .collect::<Vec<_>>(),
        [ids[3], ids[2], ids[4], ids[1], ids[5], ids[0]],
    );
    assert!(gemini_model_choices(Vec::new()).is_empty());
}

/// Applies the candidate rules in `response` to a parsed response body.
pub fn parse_outcome(provider: Provider, response: &Value, context: &str) -> PredictionOutcome {
    let (text, truncated) = response_text(provider, response);
    let interrupted = if text.is_none() && !truncated {
        interruption(provider, response)
    } else {
        None
    };
    PredictionOutcome {
        candidate: text.and_then(|text| get_candidate(&text, context)),
        truncated,
        interruption: interrupted,
        body: String::new(),
    }
}

/// The header that carries the API key, marked sensitive so that it never appears in debug output.
fn auth_header(
    provider: Provider,
    key: &str,
) -> Result<(&'static str, reqwest::header::HeaderValue), SendError> {
    let (header, scheme) = provider.auth_header();
    let value = if scheme.is_empty() {
        key.to_owned()
    } else {
        format!("{scheme} {key}")
    };
    Ok((header, sensitive_header_value(&value)?))
}

fn sensitive_header_value(value: &str) -> Result<reqwest::header::HeaderValue, SendError> {
    let mut value = reqwest::header::HeaderValue::from_str(value)
        .map_err(|_| SendError::Refused("The API key contains invalid characters.".into()))?;
    value.set_sensitive(true);
    Ok(value)
}

/// The provider's error message, if the body has the usual `{"error": {"message": ...}}` shape.
fn error_message(body: &[u8]) -> Option<String> {
    let value = serde_json::from_slice::<Value>(body).ok()?;
    // Google wraps the error in an array.
    let value = value
        .as_array()
        .and_then(|list| list.first())
        .unwrap_or(&value);
    let message = value.get("error")?.get("message")?.as_str()?;
    Some(message.chars().take(200).collect())
}

/// A transport failure as a send error: a timeout is told apart from the rest.
pub(crate) fn network_error(error: reqwest::Error) -> SendError {
    if error.is_timeout() {
        SendError::TimedOut
    } else {
        SendError::Network(network_message(error))
    }
}

/// Describes a transport failure without the URL, which could hold private details.
pub(crate) fn network_message(error: reqwest::Error) -> String {
    if error.is_timeout() {
        "The API request timed out.".into()
    } else if error.is_connect() {
        "Could not connect to the API endpoint.".into()
    } else {
        format!("The API request failed: {}", error.without_url())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn transport_rules_for_local_private_and_public_addresses() {
        let url = |text: &str| Url::parse(text).unwrap();
        let key = Some("sk-test");
        assert!(check_transport(&url("https://api.openai.com/v1/chat/completions"), key).is_ok());
        assert!(check_transport(&url("https://api.openai.com/v1/chat/completions"), None).is_err());
        for local in [
            "http://localhost:8000/v1/chat/completions",
            "http://LOCALHOST/v1",
            "http://127.0.0.1:1234/v1",
            "http://127.8.9.10/v1",
            "http://[::1]:8000/v1",
        ] {
            assert!(check_transport(&url(local), None).is_ok(), "{local}");
            assert!(
                matches!(
                    check_transport(&url(local), key),
                    Err(SendError::Refused(_))
                ),
                "{local}"
            );
        }
        // Another computer on a private network may be reached over HTTP, without a key.
        for intranet in [
            "http://192.168.1.2:8000/v1",
            "http://10.0.0.5/v1",
            "http://172.16.0.1/v1",
            "http://172.31.255.254/v1",
            "http://169.254.1.1/v1",
            "http://[fd12:3456::1]:8000/v1",
            "http://[fe80::1]/v1",
            "http://llm:8000/v1",
            "http://llm.intra.local/v1",
            "http://gpu-box.lan/v1",
            "http://ollama.home.arpa/v1",
        ] {
            let parsed = url(intranet);
            assert!(is_unencrypted_network(&parsed), "{intranet}");
            assert!(check_transport(&parsed, None).is_ok(), "{intranet}");
            assert!(check_transport(&parsed, key).is_err(), "{intranet}");
        }
        assert!(!is_unencrypted_network(&url("http://localhost:8000/v1")));
        assert!(!is_unencrypted_network(&url("https://192.168.1.2/v1")));
        for remote in [
            "http://example.com/v1",
            "http://172.32.0.1/v1",
            "http://172.15.0.1/v1",
            "http://8.8.8.8/v1",
            "http://0.0.0.0/v1",
            "http://localhost.example.com/v1",
            "http://evil.example.local.com/v1",
            "http://[::2]/v1",
            "http://[2001:db8::1]/v1",
        ] {
            assert!(
                matches!(
                    check_transport(&url(remote), None),
                    Err(SendError::Refused(_))
                ),
                "{remote}"
            );
            assert!(check_transport(&url(remote), key).is_err(), "{remote}");
        }
        assert!(check_transport(&url("ftp://localhost/v1"), None).is_err());
    }

    #[test]
    fn reads_the_model_list_of_each_family() {
        // OpenAI-style: sorted, with models for other uses and repeats left out.
        let openai = serde_json::json!({"object": "list", "data": [
            {"id": "gpt-6.2-sol"}, {"id": "text-embedding-3-small"}, {"id": "gpt-6-luna"},
            {"id": "whisper-1"}, {"id": "gpt-image-1"}, {"id": "gpt-6-luna"}, {"id": "tts-1"},
            {"id": "omni-moderation-latest"}, {"id": 5}, {"name": "no-id"}, {"id": " "},
        ]});
        assert_eq!(
            parse_models(Provider::OpenAi, &openai),
            ["gpt-6-luna", "gpt-6.2-sol"]
        );
        // Gemini's compatible endpoint prefixes the names.
        let gemini = serde_json::json!({"data": [
            {"id": "models/gemini-2.5-flash"}, {"id": "models/gemini-embedding-001"},
            {"id": "models/gemini-2.5-pro"},
        ]});
        assert_eq!(
            parse_models(Provider::OpenAi, &gemini),
            ["gemini-2.5-flash", "gemini-2.5-pro"]
        );
        // Anthropic lists the newest first, and that order stays.
        let anthropic = serde_json::json!({"has_more": false, "data": [
            {"type": "model", "id": "claude-opus-5-5", "display_name": "Claude Opus 5.5"},
            {"type": "model", "id": "claude-haiku-5-5"},
            {"type": "model", "id": "claude-3-haiku-20240307"},
        ]});
        assert_eq!(
            parse_models(Provider::Anthropic, &anthropic),
            [
                "claude-opus-5-5",
                "claude-haiku-5-5",
                "claude-3-haiku-20240307"
            ]
        );
        for empty in [
            serde_json::json!({}),
            serde_json::json!({"data": null}),
            serde_json::json!({"data": "x"}),
            serde_json::json!([]),
        ] {
            assert!(parse_models(Provider::OpenAi, &empty).is_empty());
        }
    }

    #[test]
    fn builds_provider_auth_headers() {
        let (header, value) = auth_header(Provider::OpenAi, "sk-test").unwrap();
        assert_eq!(
            (header, value.to_str().unwrap()),
            ("Authorization", "Bearer sk-test")
        );
        assert!(value.is_sensitive());
        let (header, value) = auth_header(Provider::Anthropic, "sk-ant").unwrap();
        assert_eq!((header, value.to_str().unwrap()), ("x-api-key", "sk-ant"));
        assert!(auth_header(Provider::OpenAi, "bad\nkey").is_err());
    }

    /// Serves one HTTP response on a loopback port and returns the request it received.
    async fn serve_once(
        status: &'static str,
        body: &'static str,
        delay: Duration,
    ) -> (String, tokio::task::JoinHandle<String>) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let handle = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut received = Vec::new();
            let mut buffer = [0; 4096];
            loop {
                let read = socket.read(&mut buffer).await.unwrap();
                received.extend_from_slice(&buffer[..read]);
                let text = String::from_utf8_lossy(&received).to_string();
                if let Some(end) = text.find("\r\n\r\n") {
                    let length = text[..end]
                        .lines()
                        .find_map(|line| {
                            let (name, value) = line.split_once(':')?;
                            name.eq_ignore_ascii_case("content-length")
                                .then(|| value.trim().parse::<usize>().ok())?
                        })
                        .unwrap_or(0);
                    if received.len() >= end + 4 + length {
                        break;
                    }
                }
                if read == 0 {
                    break;
                }
            }
            tokio::time::sleep(delay).await;
            let response = format!(
                "HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = socket.write_all(response.as_bytes()).await;
            String::from_utf8_lossy(&received).to_string()
        });
        (format!("http://{address}/v1/chat/completions"), handle)
    }

    fn request(provider: Provider, endpoint: String) -> PredictionRequest {
        PredictionRequest {
            provider,
            endpoint,
            body: r#"{"model":"fixture"}"#.into(),
            api_key: None,
            context: "Hello".into(),
        }
    }

    #[tokio::test]
    async fn sends_to_local_http_without_credentials() {
        let (endpoint, server) = serve_once(
            "200 OK",
            r#"{"choices":[{"finish_reason":"stop","message":{"content":" world\nmore"}}]}"#,
            Duration::ZERO,
        )
        .await;
        let outcome = HttpClient::new()
            .unwrap()
            .send(&request(Provider::OpenAi, endpoint))
            .await
            .unwrap();
        assert_eq!(outcome.candidate.as_deref(), Some(" world"));
        assert!(!outcome.truncated);
        assert!(outcome.body.contains("finish_reason"));
        let received = server.await.unwrap().to_ascii_lowercase();
        assert!(received.starts_with("post /v1/chat/completions http/1.1"));
        assert!(received.contains("content-type: application/json"));
        assert!(!received.contains("authorization") && !received.contains("x-api-key"));
        assert!(received.ends_with(r#"{"model":"fixture"}"#));
    }

    #[tokio::test]
    async fn sends_anthropic_headers_and_reads_truncation() {
        let (endpoint, server) = serve_once(
            "200 OK",
            r#"{"stop_reason":"max_tokens","content":[{"type":"text","text":"partial"}]}"#,
            Duration::ZERO,
        )
        .await;
        let outcome = HttpClient::new()
            .unwrap()
            .send(&request(Provider::Anthropic, endpoint))
            .await
            .unwrap();
        assert_eq!(outcome.candidate.as_deref(), Some("partial"));
        assert!(outcome.truncated);
        let received = server.await.unwrap().to_ascii_lowercase();
        assert!(received.contains("anthropic-version: 2026-10-21"));
    }

    /// Server-sent events, leaked because the test server wants a `'static` body.
    fn stream(events: &[(&str, &str)]) -> &'static str {
        let text: String = events
            .iter()
            .map(|(name, data)| format!("event: {name}\ndata: {data}\n\n"))
            .collect();
        Box::leak(text.into_boxed_str())
    }

    #[tokio::test]
    async fn reads_the_event_stream_of_the_responses_api() {
        let body = stream(&[
            (
                "response.created",
                r#"{"type":"response.created","response":{}}"#,
            ),
            (
                "response.output_text.delta",
                r#"{"type":"response.output_text.delta","delta":" world"}"#,
            ),
            (
                "response.completed",
                r#"{"type":"response.completed","response":{"output":[{"type":"message","content":[{"type":"output_text","text":" world\nmore"}]}]}}"#,
            ),
        ]);
        let (endpoint, server) = serve_once("200 OK", body, Duration::ZERO).await;
        let outcome = HttpClient::new()
            .unwrap()
            .send(&request(Provider::ChatGpt, endpoint))
            .await
            .unwrap();
        assert_eq!(outcome.candidate.as_deref(), Some(" world"));
        assert!(!outcome.truncated);
        assert!(outcome.body.contains("response.completed"));
        let received = server.await.unwrap().to_ascii_lowercase();
        assert!(received.contains("accept: text/event-stream"));
        // The other providers do not ask for a stream.
        let (endpoint, server) = serve_once("200 OK", "{}", Duration::ZERO).await;
        let _ = HttpClient::new()
            .unwrap()
            .send(&request(Provider::OpenAi, endpoint))
            .await;
        assert!(!server
            .await
            .unwrap()
            .to_ascii_lowercase()
            .contains("text/event-stream"));
    }

    #[tokio::test]
    async fn a_failure_inside_the_stream_is_an_error_with_its_code() {
        let body = stream(&[(
            "response.failed",
            r#"{"type":"response.failed","response":{"error":{"code":"subscription_sharing_usage_limit_exceeded","message":"limit"}}}"#,
        )]);
        let (endpoint, _server) = serve_once("200 OK", body, Duration::ZERO).await;
        let error = HttpClient::new()
            .unwrap()
            .send(&request(Provider::ChatGpt, endpoint))
            .await
            .unwrap_err();
        assert_eq!(
            error,
            SendError::Failed {
                code: Some("subscription_sharing_usage_limit_exceeded".into()),
                message: Some("limit".into()),
            }
        );
        // A stream that stops early is a network failure, not a result.
        let cut = stream(&[(
            "response.output_text.delta",
            r#"{"type":"response.output_text.delta","delta":"x"}"#,
        )]);
        let (endpoint, _server) = serve_once("200 OK", cut, Duration::ZERO).await;
        let error = HttpClient::new()
            .unwrap()
            .send(&request(Provider::ChatGpt, endpoint))
            .await
            .unwrap_err();
        assert!(matches!(error, SendError::Network(_)));
        // The output limit is reported as such.
        let limit = stream(&[(
            "response.incomplete",
            r#"{"type":"response.incomplete","response":{"incomplete_details":{"reason":"max_output_tokens"}}}"#,
        )]);
        let (endpoint, _server) = serve_once("200 OK", limit, Duration::ZERO).await;
        let outcome = HttpClient::new()
            .unwrap()
            .send(&request(Provider::ChatGpt, endpoint))
            .await
            .unwrap();
        assert!(outcome.truncated && outcome.candidate.is_none());
    }

    #[tokio::test]
    async fn reports_http_errors() {
        let (endpoint, _server) = serve_once(
            "401 Unauthorized",
            r#"{"error":{"message":"invalid key"}}"#,
            Duration::ZERO,
        )
        .await;
        let error = HttpClient::new()
            .unwrap()
            .send(&request(Provider::OpenAi, endpoint))
            .await
            .unwrap_err();
        assert_eq!(
            error,
            SendError::Status {
                code: 401,
                message: Some("invalid key".into())
            }
        );
    }

    #[tokio::test]
    async fn refuses_remote_http_and_keys_over_http_before_connecting() {
        let client = HttpClient::new().unwrap();
        let remote = request(
            Provider::OpenAi,
            "http://example.invalid/v1/chat/completions".into(),
        );
        assert!(matches!(
            client.send(&remote).await,
            Err(SendError::Refused(_))
        ));
        let (endpoint, server) = serve_once("200 OK", "{}", Duration::ZERO).await;
        let mut keyed = request(Provider::OpenAi, endpoint);
        keyed.api_key = Some("sk-test".into());
        assert!(matches!(
            client.send(&keyed).await,
            Err(SendError::Refused(_))
        ));
        server.abort();
    }

    #[tokio::test]
    async fn dropping_the_request_cancels_it() {
        let (endpoint, server) = serve_once(
            "200 OK",
            r#"{"choices":[{"finish_reason":"stop","message":{"content":"late"}}]}"#,
            Duration::from_secs(10),
        )
        .await;
        let client = HttpClient::new().unwrap();
        let pending =
            tokio::spawn(async move { client.send(&request(Provider::OpenAi, endpoint)).await });
        tokio::time::sleep(Duration::from_millis(100)).await;
        let started = std::time::Instant::now();
        pending.abort();
        assert!(pending.await.unwrap_err().is_cancelled());
        assert!(started.elapsed() < Duration::from_secs(1));
        server.abort();
    }

    #[test]
    fn reads_error_messages() {
        assert_eq!(
            error_message(br#"{"error":{"message":"bad key","type":"auth"}}"#).as_deref(),
            Some("bad key")
        );
        assert_eq!(error_message(b"<html>"), None);
        // Google's error body is a list.
        assert_eq!(
            error_message(
                br#"[{"error":{"code":400,"message":"unrecognized type 'x' at top-level"}}]"#
            )
            .as_deref(),
            Some("unrecognized type 'x' at top-level")
        );
    }
}

#[cfg(test)]
#[test]
fn only_a_refusal_that_names_the_schema_is_read_as_one() {
    let status = |code, message: &str| SendError::Status {
        code,
        message: Some(message.into()),
    };
    for error in [
        status(400, "Unsupported parameter: 'response_format'."),
        status(
            400,
            "output_config.format: json_schema is not supported by this model",
        ),
        status(
            400,
            "Invalid JSON payload received. Unknown name \"responseSchema\"",
        ),
        status(422, "Structured outputs are not available for this model"),
        status(400, "Invalid schema for response_format 'completion'"),
        status(
            400,
            "output_config.format.schema: Invalid JSON Schema in output format: 'x' is not valid",
        ),
    ] {
        assert!(error.rejects_response_schema(), "{error:?}");
    }
    for error in [
        status(400, "Your credit balance is too low"),
        status(400, "This model does not support image input"),
        status(401, "response_format needs a valid key"),
        status(429, "Rate limit reached"),
        status(500, "response_format internal error"),
        SendError::Status {
            code: 400,
            message: None,
        },
        SendError::TimedOut,
    ] {
        assert!(!error.rejects_response_schema(), "{error:?}");
    }
}
