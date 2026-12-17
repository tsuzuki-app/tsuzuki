//! The browser side of a sign-in: a loopback port that receives the one-time code the service
//! redirects the browser to, and the PKCE helpers. [`crate::chatgpt`] builds Sign in with ChatGPT
//! on top of it. No relay server is involved.
//!
//! The browser is opened by the shell. This module does everything else, so that other OS shells
//! share it.

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use sha2::{Digest, Sha256};
use std::net::{Ipv4Addr, SocketAddr, TcpListener as StdTcpListener};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use url::Url;

/// How long the user has to finish signing in.
pub const LOGIN_TIMEOUT: Duration = Duration::from_secs(5 * 60);
/// How long one connection to the loopback port may take to send its request.
const CONNECTION_TIMEOUT: Duration = Duration::from_secs(10);
/// A callback request is a short line; anything larger is not one.
const MAX_REQUEST_BYTES: usize = 8 * 1024;

/// What the browser brought back to the loopback port.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct CallbackCode {
    /// The one-time authorization code.
    pub code: String,
    /// The client id the service issued, when the callback carries one (OpenAI's dynamic
    /// registration returns it here).
    pub client_id: Option<String>,
}

/// Opens a loopback port on a free port, in non-blocking mode, and returns it with its number.
pub(crate) fn bind_loopback() -> Result<(StdTcpListener, u16), String> {
    let listener = StdTcpListener::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, 0)))
        .map_err(|error| format!("Could not listen for the browser: {error}"))?;
    listener
        .set_nonblocking(true)
        .map_err(|error| error.to_string())?;
    let port = listener
        .local_addr()
        .map_err(|error| error.to_string())?
        .port();
    Ok((listener, port))
}

/// The base64url (no padding) SHA-256 of a PKCE verifier.
pub(crate) fn pkce_challenge(verifier: &str) -> String {
    URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()).as_slice())
}

/// Waits on a loopback listener for the callback at `path` that carries `state`, answers the
/// browser, and returns what it brought. Dropping the future closes the port.
pub(crate) async fn receive_callback(
    listener: StdTcpListener,
    path: &str,
    state: &str,
) -> Result<CallbackCode, String> {
    let listener = TcpListener::from_std(listener).map_err(|error| error.to_string())?;
    tokio::time::timeout(LOGIN_TIMEOUT, wait_for_code(&listener, path, state))
        .await
        .map_err(|_| "The sign-in was not finished in time.".to_owned())?
}

/// The ids of the services that support browser login. Only Sign in with ChatGPT does
/// ([`crate::chatgpt`]); it gives no key.
pub fn login_service_ids() -> &'static [&'static str] {
    &["chatgpt"]
}

/// Random bytes as URL-safe text without padding, for the verifier and the state.
pub(crate) fn random_token(bytes: usize) -> Result<String, String> {
    let mut buffer = vec![0u8; bytes];
    getrandom::fill(&mut buffer).map_err(|error| format!("No random numbers: {error}"))?;
    Ok(URL_SAFE_NO_PAD.encode(buffer))
}

/// What a request to the loopback port asked for.
#[derive(Debug, PartialEq, Eq)]
enum Callback {
    /// The service sent the one-time code back.
    Code(CallbackCode),
    /// The user said no, or the service reported an error.
    Denied(String),
    /// Not the callback of this login: a browser's extra request, or someone else's.
    Other,
}

/// Reads the request line `GET <path>?code=...&state=... HTTP/1.1`.
fn parse_callback(request: &str, path: &str, state: &str) -> Callback {
    let mut parts = request.lines().next().unwrap_or_default().split(' ');
    let (Some("GET"), Some(target)) = (parts.next(), parts.next()) else {
        return Callback::Other;
    };
    let Ok(url) = Url::parse(&format!("http://localhost{target}")) else {
        return Callback::Other;
    };
    if url.path() != path {
        return Callback::Other;
    }
    let query = |name: &str| {
        url.query_pairs()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.into_owned())
    };
    // A request without this login's state did not come from the sign-in page we opened.
    if query("state").as_deref() != Some(state) {
        return Callback::Other;
    }
    if let Some(error) = query("error") {
        return Callback::Denied(error);
    }
    match query("code").filter(|code| !code.is_empty()) {
        Some(code) => Callback::Code(CallbackCode {
            code,
            client_id: query("client_id").filter(|id| !id.is_empty()),
        }),
        None => Callback::Other,
    }
}

async fn wait_for_code(
    listener: &TcpListener,
    path: &str,
    state: &str,
) -> Result<CallbackCode, String> {
    loop {
        let (mut stream, _) = listener
            .accept()
            .await
            .map_err(|error| format!("Could not listen for the browser: {error}"))?;
        let request =
            match tokio::time::timeout(CONNECTION_TIMEOUT, read_request(&mut stream)).await {
                Ok(Some(request)) => request,
                _ => continue,
            };
        match parse_callback(&request, path, state) {
            Callback::Code(received) => {
                respond(&mut stream, 200, DONE_PAGE).await;
                return Ok(received);
            }
            Callback::Denied(_) => {
                respond(&mut stream, 200, DENIED_PAGE).await;
                return Err("The sign-in was cancelled.".to_owned());
            }
            Callback::Other => respond(&mut stream, 404, "Not found").await,
        }
    }
}

/// The head of a request, up to the empty line.
async fn read_request(stream: &mut TcpStream) -> Option<String> {
    let mut data = Vec::new();
    let mut chunk = [0u8; 1024];
    while !data.windows(4).any(|window| window == b"\r\n\r\n") {
        let read = stream.read(&mut chunk).await.ok()?;
        if read == 0 || data.len() + read > MAX_REQUEST_BYTES {
            return None;
        }
        data.extend_from_slice(&chunk[..read]);
    }
    Some(String::from_utf8_lossy(&data).into_owned())
}

async fn respond(stream: &mut TcpStream, status: u16, body: &str) {
    let reason = if status == 200 { "OK" } else { "Not Found" };
    let message = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: text/html; charset=utf-8\r\n\
         Content-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\
         Referrer-Policy: no-referrer\r\n\r\n{body}",
        body.len()
    );
    let _ = stream.write_all(message.as_bytes()).await;
    let _ = stream.shutdown().await;
}

const DONE_PAGE: &str = "<!doctype html><meta charset=\"utf-8\"><title>Tsuzuki</title>\
<body style=\"font-family:sans-serif;margin:3em\"><h1>Tsuzuki</h1>\
<p>Signed in. You can close this tab and go back to Tsuzuki.</p>\
<p>ログインが完了しました。このタブを閉じてTsuzukiに戻ってください。</p></body>";

const DENIED_PAGE: &str = "<!doctype html><meta charset=\"utf-8\"><title>Tsuzuki</title>\
<body style=\"font-family:sans-serif;margin:3em\"><h1>Tsuzuki</h1>\
<p>The sign-in was cancelled. You can close this tab.</p>\
<p>ログインはキャンセルされました。このタブを閉じてください。</p></body>";

#[cfg(test)]
mod tests {
    use super::*;

    /// Sends a request to the loopback port and returns the whole answer.
    async fn browse(port: u16, target: &str) -> String {
        let mut stream = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        stream
            .write_all(format!("GET {target} HTTP/1.1\r\nHost: localhost\r\n\r\n").as_bytes())
            .await
            .unwrap();
        let mut answer = String::new();
        stream.read_to_string(&mut answer).await.unwrap();
        answer
    }

    #[test]
    fn only_the_callback_with_this_logins_state_counts() {
        let parse = |line: &str| parse_callback(line, "/callback", "S");
        let code = |code: &str, client_id: Option<&str>| {
            Callback::Code(CallbackCode {
                code: code.into(),
                client_id: client_id.map(Into::into),
            })
        };
        assert_eq!(
            parse("GET /callback?code=abc&state=S HTTP/1.1\r\n"),
            code("abc", None)
        );
        // A client id that the service issued comes along, and the path is the one asked for.
        assert_eq!(
            parse("GET /callback?code=abc&state=S&client_id=app_1 HTTP/1.1"),
            code("abc", Some("app_1"))
        );
        let at = |path: &str, request: &str| parse_callback(request, path, "S");
        assert_eq!(
            at(
                "/auth/callback",
                "GET /auth/callback?code=abc&state=S HTTP/1.1"
            ),
            code("abc", None)
        );
        assert_eq!(
            at("/auth/callback", "GET /callback?code=abc&state=S HTTP/1.1"),
            Callback::Other
        );
        assert_eq!(
            parse("GET /callback?code=abc&state=X HTTP/1.1"),
            Callback::Other
        );
        assert_eq!(parse("GET /callback?code=abc HTTP/1.1"), Callback::Other);
        assert_eq!(parse("GET /favicon.ico HTTP/1.1"), Callback::Other);
        assert_eq!(
            parse("POST /callback?code=abc&state=S HTTP/1.1"),
            Callback::Other
        );
        assert_eq!(parse("GET /callback?state=S HTTP/1.1"), Callback::Other);
        assert_eq!(
            parse("GET /callback?error=access_denied&state=S HTTP/1.1"),
            Callback::Denied("access_denied".into())
        );
        assert_eq!(parse(""), Callback::Other);
    }

    #[tokio::test]
    async fn only_the_request_with_this_logins_state_ends_the_wait() {
        let (listener, port) = bind_loopback().unwrap();
        let wait = tokio::spawn(receive_callback(listener, "/callback", "S"));
        // A stray request and a request with the wrong state do not end it.
        assert!(browse(port, "/x").await.contains("404"));
        assert!(browse(port, "/callback?code=evil&state=wrong")
            .await
            .contains("404"));
        let page = browse(port, "/callback?code=the-code&state=S").await;
        assert!(page.contains("200 OK"));
        assert_eq!(wait.await.unwrap().unwrap().code, "the-code");
    }

    #[tokio::test]
    async fn saying_no_in_the_browser_ends_the_wait() {
        let (listener, port) = bind_loopback().unwrap();
        let wait = tokio::spawn(receive_callback(listener, "/callback", "S"));
        browse(port, "/callback?error=access_denied&state=S").await;
        assert_eq!(
            wait.await.unwrap().unwrap_err(),
            "The sign-in was cancelled."
        );
    }

    #[tokio::test]
    async fn dropping_the_wait_closes_the_port() {
        let (listener, port) = bind_loopback().unwrap();
        let wait = tokio::spawn(receive_callback(listener, "/callback", "S"));
        tokio::task::yield_now().await;
        wait.abort();
        let _ = wait.await;
        assert!(TcpStream::connect(("127.0.0.1", port)).await.is_err());
    }

    #[test]
    fn only_the_chatgpt_sign_in_works_through_the_browser() {
        assert_eq!(login_service_ids(), ["chatgpt"]);
        for id in login_service_ids() {
            assert!(crate::service_presets()
                .iter()
                .any(|preset| preset.id == *id));
        }
    }
}
