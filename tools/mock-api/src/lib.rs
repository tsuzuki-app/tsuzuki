//! A small HTTP server that answers like the OpenAI Chat Completions and Anthropic Messages APIs.
//! It listens on a loopback port, records every request, and never contacts a real LLM.
//!
//! The reply shape follows the path: `.../chat/completions` answers in the OpenAI format and
//! `.../messages` in the Anthropic format. `GET .../models` lists the names given to
//! [`MockApi::set_models`], in the shape both families share.

use serde_json::{json, Value};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

/// What the server answers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Reply {
    /// A normal completion with this text.
    Text(String),
    /// The model stopped at its output limit after this text.
    OutputLimit(String),
    /// An HTTP error with a provider-style error body.
    Error { status: u16, message: String },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Scenario {
    pub reply: Reply,
    /// How long to wait after reading the request before answering.
    pub delay: Duration,
}

impl Scenario {
    pub fn text(text: &str) -> Self {
        Self {
            reply: Reply::Text(text.into()),
            delay: Duration::ZERO,
        }
    }

    pub fn delayed(mut self, delay: Duration) -> Self {
        self.delay = delay;
        self
    }
}

/// A request as the server received it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Received {
    pub method: String,
    pub path: String,
    /// Header names are lowercase.
    pub headers: Vec<(String, String)>,
    pub body: String,
}

impl Received {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }

    pub fn json(&self) -> Value {
        serde_json::from_str(&self.body).unwrap_or(Value::Null)
    }
}

#[derive(Default)]
struct Shared {
    scenario: Mutex<Option<Scenario>>,
    requests: Mutex<Vec<Received>>,
    active: AtomicUsize,
    max_active: AtomicUsize,
    /// Requests whose client went away before the reply was written.
    abandoned: AtomicUsize,
    /// What `GET .../models` lists.
    models: Mutex<Vec<String>>,
}

pub struct MockApi {
    /// For example `http://127.0.0.1:50123/v1`.
    pub base_url: String,
    shared: Arc<Shared>,
    task: tokio::task::JoinHandle<()>,
}

impl MockApi {
    /// Starts the server on a free loopback port on the current Tokio runtime.
    pub async fn start(scenario: Scenario) -> std::io::Result<Self> {
        Self::bind("127.0.0.1:0", scenario).await
    }

    pub async fn bind(address: &str, scenario: Scenario) -> std::io::Result<Self> {
        let listener = TcpListener::bind(address).await?;
        let base_url = format!("http://{}/v1", listener.local_addr()?);
        let shared = Arc::new(Shared::default());
        *shared.scenario.lock().unwrap() = Some(scenario);
        let state = shared.clone();
        let task = tokio::spawn(async move {
            while let Ok((socket, _)) = listener.accept().await {
                tokio::spawn(serve(socket, state.clone()));
            }
        });
        Ok(Self {
            base_url,
            shared,
            task,
        })
    }

    pub fn set_scenario(&self, scenario: Scenario) {
        *self.shared.scenario.lock().unwrap() = Some(scenario);
    }

    /// Sets the model names that `GET .../models` lists.
    pub fn set_models(&self, names: &[&str]) {
        *self.shared.models.lock().unwrap() = names.iter().map(|name| (*name).to_owned()).collect();
    }

    pub fn requests(&self) -> Vec<Received> {
        self.shared.requests.lock().unwrap().clone()
    }

    /// The most requests that were open at the same time.
    pub fn max_concurrent(&self) -> usize {
        self.shared.max_active.load(Ordering::SeqCst)
    }

    /// Requests whose client disconnected while the server was still waiting to answer.
    pub fn abandoned(&self) -> usize {
        self.shared.abandoned.load(Ordering::SeqCst)
    }
}

impl Drop for MockApi {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn serve(mut socket: TcpStream, shared: Arc<Shared>) {
    let Some(received) = read_request(&mut socket).await else {
        return;
    };
    let now = shared.active.fetch_add(1, Ordering::SeqCst) + 1;
    shared.max_active.fetch_max(now, Ordering::SeqCst);
    let anthropic = received.path.ends_with("/messages");
    let lists_models = received.method == "GET"
        && received
            .path
            .split('?')
            .next()
            .is_some_and(|path| path.ends_with("/models"));
    shared.requests.lock().unwrap().push(received);
    if lists_models {
        let data: Vec<Value> = shared
            .models
            .lock()
            .unwrap()
            .iter()
            .map(|name| json!({"id": name, "object": "model", "type": "model"}))
            .collect();
        let body = json!({"object": "list", "data": data, "has_more": false}).to_string();
        let response = format!(
            "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
            body.len()
        );
        let _ = socket.write_all(response.as_bytes()).await;
        let _ = socket.shutdown().await;
        shared.active.fetch_sub(1, Ordering::SeqCst);
        return;
    }
    let scenario = shared
        .scenario
        .lock()
        .unwrap()
        .clone()
        .unwrap_or_else(|| Scenario::text(""));

    // Wait for the delay, but notice when the client gives up (a cancelled prediction).
    let mut probe = [0u8; 1];
    let gone = tokio::select! {
        _ = tokio::time::sleep(scenario.delay) => false,
        read = socket.read(&mut probe) => matches!(read, Ok(0) | Err(_)),
    };
    if gone {
        shared.abandoned.fetch_add(1, Ordering::SeqCst);
    } else {
        let (status, body) = reply_body(&scenario.reply, anthropic);
        let response = format!(
            "HTTP/1.1 {status} {}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
            if status == 200 { "OK" } else { "Error" },
            body.len()
        );
        let _ = socket.write_all(response.as_bytes()).await;
        let _ = socket.shutdown().await;
    }
    shared.active.fetch_sub(1, Ordering::SeqCst);
}

fn reply_body(reply: &Reply, anthropic: bool) -> (u16, String) {
    let (status, value) = match (reply, anthropic) {
        (Reply::Text(text), false) => (
            200,
            json!({"choices": [{"index": 0, "finish_reason": "stop", "message": {"role": "assistant", "content": text}}]}),
        ),
        (Reply::OutputLimit(text), false) => (
            200,
            json!({"choices": [{"index": 0, "finish_reason": "length", "message": {"role": "assistant", "content": text}}]}),
        ),
        (Reply::Text(text), true) => (
            200,
            json!({"type": "message", "role": "assistant", "stop_reason": "end_turn", "content": [{"type": "text", "text": text}]}),
        ),
        (Reply::OutputLimit(text), true) => (
            200,
            json!({"type": "message", "role": "assistant", "stop_reason": "max_tokens", "content": [{"type": "text", "text": text}]}),
        ),
        (Reply::Error { status, message }, _) => (
            *status,
            json!({"type": "error", "error": {"type": "api_error", "message": message}}),
        ),
    };
    (status, value.to_string())
}

async fn read_request(socket: &mut TcpStream) -> Option<Received> {
    let mut data = Vec::new();
    let mut buffer = [0u8; 8192];
    let header_end = loop {
        let read = socket.read(&mut buffer).await.ok()?;
        if read == 0 {
            return None;
        }
        data.extend_from_slice(&buffer[..read]);
        if let Some(end) = data.windows(4).position(|window| window == b"\r\n\r\n") {
            break end;
        }
    };
    let head = String::from_utf8_lossy(&data[..header_end]).to_string();
    let mut lines = head.split("\r\n");
    let mut request_line = lines.next()?.split(' ');
    let method = request_line.next()?.to_owned();
    let path = request_line.next()?.to_owned();
    let headers = lines
        .filter_map(|line| {
            let (name, value) = line.split_once(':')?;
            Some((name.trim().to_ascii_lowercase(), value.trim().to_owned()))
        })
        .collect::<Vec<_>>();
    let length = headers
        .iter()
        .find(|(name, _)| name == "content-length")
        .and_then(|(_, value)| value.parse::<usize>().ok())
        .unwrap_or(0);
    let mut body = data[header_end + 4..].to_vec();
    while body.len() < length {
        let read = socket.read(&mut buffer).await.ok()?;
        if read == 0 {
            return None;
        }
        body.extend_from_slice(&buffer[..read]);
    }
    Some(Received {
        method,
        path,
        headers,
        body: String::from_utf8_lossy(&body).to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn post(url: &str, body: &str) -> String {
        let address = url.trim_start_matches("http://").split('/').next().unwrap();
        let path = &url[url.find("/v1").unwrap()..];
        let mut socket = TcpStream::connect(address).await.unwrap();
        let request = format!(
            "POST {path} HTTP/1.1\r\nhost: {address}\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\r\n{body}",
            body.len()
        );
        socket.write_all(request.as_bytes()).await.unwrap();
        let mut response = String::new();
        socket.read_to_string(&mut response).await.unwrap();
        response
    }

    #[tokio::test]
    async fn answers_in_each_provider_format_and_records_requests() {
        let api = MockApi::start(Scenario::text(" world")).await.unwrap();
        let openai = post(&format!("{}/chat/completions", api.base_url), "{\"a\":1}").await;
        assert!(openai.starts_with("HTTP/1.1 200"));
        assert!(openai.contains("\"finish_reason\":\"stop\""));
        let anthropic = post(&format!("{}/messages", api.base_url), "{}").await;
        assert!(anthropic.contains("\"stop_reason\":\"end_turn\""));

        api.set_scenario(Scenario {
            reply: Reply::OutputLimit("cut".into()),
            delay: Duration::ZERO,
        });
        assert!(post(&format!("{}/messages", api.base_url), "{}")
            .await
            .contains("\"max_tokens\""));
        api.set_scenario(Scenario {
            reply: Reply::Error {
                status: 429,
                message: "slow down".into(),
            },
            delay: Duration::ZERO,
        });
        let error = post(&format!("{}/chat/completions", api.base_url), "{}").await;
        assert!(error.starts_with("HTTP/1.1 429") && error.contains("slow down"));

        let requests = api.requests();
        assert_eq!(requests.len(), 4);
        assert_eq!(requests[0].path, "/v1/chat/completions");
        assert_eq!(requests[0].json()["a"], 1);
        assert_eq!(requests[0].header("Content-Type"), Some("application/json"));
    }

    #[tokio::test]
    async fn notices_clients_that_give_up() {
        let api = MockApi::start(Scenario::text("late").delayed(Duration::from_secs(5)))
            .await
            .unwrap();
        let url = format!("{}/chat/completions", api.base_url);
        let client = tokio::spawn(async move { post(&url, "{}").await });
        tokio::time::sleep(Duration::from_millis(100)).await;
        client.abort();
        let _ = client.await;
        for _ in 0..100 {
            if api.abandoned() == 1 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(api.abandoned(), 1);
    }
}
