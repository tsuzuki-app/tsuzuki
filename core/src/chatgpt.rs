//! Sign in with ChatGPT: the user signs in to OpenAI in the browser, and Tsuzuki makes its
//! predictions with the user's ChatGPT plan instead of an API key
//! (<https://developers.openai.com/siwc/token-sharing-open-source>).
//!
//! This is an OAuth authorization-code flow with PKCE, like [`crate::oauth`], with these
//! differences:
//!
//! - The program registers itself on the first login: it asks for `client_id=dynamic_agent_client`
//!   and the service returns the client id it issued in the callback. That id is kept and used from
//!   then on, together with a host id that stays the same on this computer.
//! - The redirect address is `http://127.0.0.1:<port>/auth/callback` (`localhost` is refused).
//! - The result is not a key but an access token (valid for an hour), a refresh token (valid for
//!   30 days, and replaced by every refresh), and an ID token whose signature, issuer, audience,
//!   expiry, and nonce are checked against the service's published keys.
//!
//! Only the client id, the refresh token, and the host id are saved, in the secret store of the
//! shell. The access token lives in memory. Refreshing is done one at a time, because every
//! refresh replaces the refresh token. The token is sent only to `api.openai.com`.

use crate::host::PlatformHost;
use crate::http::{is_loopback, network_message};
use crate::oauth::{bind_loopback, pkce_challenge, random_token, receive_callback};
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::net::TcpListener as StdTcpListener;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use url::Url;

/// Where predictions go. The access token is never sent anywhere else.
pub(crate) const MODELS_ENDPOINT: &str = "https://api.openai.com/v1/models";
pub(crate) const RESPONSES_ENDPOINT: &str = "https://api.openai.com/v1/responses";
/// The API the token is issued for (the `resource` of the login).
const RESOURCE: &str = "https://api.openai.com/v1";
/// The name to register on the first login, shown to the user on OpenAI's page.
const AGENT_NAME: &str = "Tsuzuki";
const REGISTRATION_CLIENT_ID: &str = "dynamic_agent_client";
const SCOPE: &str = "openid profile email offline_access resource.invoke chatgpt.tokens.use.direct";
const CALLBACK_PATH: &str = "/auth/callback";
/// Where the client id and the refresh token are kept in the secret store. The shell's store is
/// keyed by an HTTPS address, so these are addresses of the service that issued them.
pub const CREDENTIALS_KEY: &str = "https://auth.openai.com/api/accounts/oauth/token";
const HOST_ID_KEY: &str = "https://auth.openai.com/tsuzuki/host-id";
/// An access token that expires within this time is renewed before it is used.
const EXPIRY_MARGIN: Duration = Duration::from_secs(60);
/// The lifetime to assume when the service does not say how long the access token lasts.
const DEFAULT_LIFETIME: Duration = Duration::from_secs(3600);
/// A clock that is a little off does not make a fresh ID token expired.
const CLOCK_LEEWAY_SECONDS: u64 = 120;

/// The addresses of the service. Tests point them at a local server.
#[derive(Clone, Debug)]
pub(crate) struct Endpoints {
    pub authorize: String,
    pub token: String,
    /// The OpenID Connect discovery document, which names the issuer, the signing keys, and the
    /// address that revokes a token.
    pub discovery: String,
}

impl Endpoints {
    pub fn official() -> Self {
        Self {
            authorize: "https://auth.openai.com/api/accounts/authorize".to_owned(),
            token: "https://auth.openai.com/api/accounts/oauth/token".to_owned(),
            discovery: "https://auth.openai.com/.well-known/openid-configuration".to_owned(),
        }
    }
}

/// Why no access token could be had.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum AuthError {
    /// Nobody is signed in.
    SignedOut,
    /// The service no longer accepts the saved sign-in (the refresh token expired or was
    /// revoked). The saved sign-in has been removed.
    Expired,
    /// Anything else, such as a network failure or a service error. Signing in again is not
    /// needed.
    Failed(String),
}

impl std::fmt::Display for AuthError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::SignedOut => formatter.write_str("Not signed in to ChatGPT."),
            Self::Expired => formatter.write_str("The ChatGPT sign-in has expired."),
            Self::Failed(message) => formatter.write_str(message),
        }
    }
}

/// What is kept between runs about the sign-in.
#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
struct Credentials {
    client_id: String,
    refresh_token: String,
}

impl std::fmt::Debug for Credentials {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("Credentials")
            .field("client_id", &self.client_id)
            .field("refresh_token", &"…")
            .finish()
    }
}

fn load_credentials(host: &dyn PlatformHost) -> Option<Credentials> {
    let text = host.secret_get(CREDENTIALS_KEY.to_owned())?;
    serde_json::from_str::<Credentials>(&text)
        .ok()
        .filter(|credentials| {
            !credentials.client_id.is_empty() && !credentials.refresh_token.is_empty()
        })
}

fn save_credentials(host: &dyn PlatformHost, credentials: &Credentials) -> Result<(), String> {
    let text = serde_json::to_string(credentials).map_err(|error| error.to_string())?;
    host.secret_set(CREDENTIALS_KEY.to_owned(), text)
        .map_err(|error| format!("The sign-in could not be saved: {error}"))
}

/// A random UUID (version 4) as a `urn:uuid:` URI, one of the forms that OpenAI accepts for the
/// host id (the others are JWK thumbprint and `did:key` URIs).
fn new_uuid() -> Result<String, String> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).map_err(|error| format!("No random numbers: {error}"))?;
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    let hex: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
    Ok(format!(
        "urn:uuid:{}-{}-{}-{}-{}",
        &hex[0..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..32]
    ))
}

fn is_uuid(text: &str) -> bool {
    let Some(text) = text.strip_prefix("urn:uuid:") else {
        return false;
    };
    let groups: Vec<&str> = text.split('-').collect();
    groups.iter().map(|group| group.len()).eq([8, 4, 4, 4, 12])
        && groups
            .iter()
            .all(|group| group.chars().all(|c| c.is_ascii_hexdigit()))
}

/// The id that tells OpenAI which computer this is. It is made once and then kept. An id in
/// another form (an earlier version made one that OpenAI refuses) is replaced.
fn host_id(host: &dyn PlatformHost) -> Result<String, String> {
    if let Some(id) = host
        .secret_get(HOST_ID_KEY.to_owned())
        .filter(|id| is_uuid(id.trim()))
    {
        return Ok(id.trim().to_owned());
    }
    let id = new_uuid()?;
    host.secret_set(HOST_ID_KEY.to_owned(), id.clone())
        .map_err(|error| format!("The sign-in could not be saved: {error}"))?;
    Ok(id)
}

/// Whether the address may be contacted with a token: HTTPS, or this computer (for tests).
fn trusted(address: &str) -> Result<Url, String> {
    let url = Url::parse(address).map_err(|_| "The service gave an invalid address.".to_owned())?;
    if url.scheme() == "https" || (url.scheme() == "http" && is_loopback(&url)) {
        Ok(url)
    } else {
        Err("The service gave an address that is not HTTPS.".to_owned())
    }
}

struct CachedToken {
    value: String,
    expires_at: Instant,
    expires_wall_at: SystemTime,
}

impl CachedToken {
    fn new(value: String, lifetime: Duration) -> Self {
        Self {
            value,
            expires_at: Instant::now() + lifetime,
            expires_wall_at: SystemTime::now() + lifetime,
        }
    }

    fn is_fresh(&self) -> bool {
        // On macOS Instant uses an uptime clock that stops during sleep, but the
        // server's token lifetime continues. Check wall time too, retaining the
        // monotonic deadline to guard against a backwards wall-clock adjustment.
        self.expires_at > Instant::now() + EXPIRY_MARGIN
            && self.expires_wall_at > SystemTime::now() + EXPIRY_MARGIN
    }
}

/// The sign-in of this computer: the saved credentials and the access token in memory.
pub(crate) struct ChatGptSession {
    host: Arc<dyn PlatformHost>,
    client: reqwest::Client,
    endpoints: Mutex<Endpoints>,
    /// Held while a token is renewed, so that renewals happen one at a time.
    token: Arc<tokio::sync::Mutex<Option<CachedToken>>>,
}

impl ChatGptSession {
    pub fn new(host: Arc<dyn PlatformHost>) -> Result<Self, String> {
        let client = reqwest::Client::builder()
            .timeout(crate::http::REQUEST_TIMEOUT)
            .user_agent(concat!("Tsuzuki/", env!("CARGO_PKG_VERSION")))
            // A redirect could carry a code or token elsewhere.
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|error| error.to_string())?;
        Ok(Self {
            host,
            client,
            endpoints: Mutex::new(Endpoints::official()),
            token: Arc::new(tokio::sync::Mutex::new(None)),
        })
    }

    /// Puts an access token in memory, as if a login or a refresh had just given it.
    #[cfg(test)]
    pub fn seed_token(&self, token: &str) {
        *self.token.try_lock().unwrap() =
            Some(CachedToken::new(token.to_owned(), DEFAULT_LIFETIME));
    }

    #[cfg(test)]
    pub fn set_endpoints(&self, endpoints: Endpoints) {
        *self.endpoints.lock().unwrap() = endpoints;
    }

    fn endpoints(&self) -> Endpoints {
        self.endpoints
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .clone()
    }

    /// Whether a sign-in is saved on this computer.
    pub fn is_connected(&self) -> bool {
        load_credentials(self.host.as_ref()).is_some()
    }

    /// An access token that is valid now. `rejected` is a token that the API just refused: it is
    /// not returned again, and a new one is fetched even if it looks valid.
    pub async fn access_token(
        self: &Arc<Self>,
        rejected: Option<&str>,
    ) -> Result<String, AuthError> {
        let cache = self.token.clone().lock_owned().await;
        if let Some(cached) = cache.as_ref() {
            if cached.is_fresh() && rejected != Some(cached.value.as_str()) {
                return Ok(cached.value.clone());
            }
        }
        // Once a refresh starts, the server may consume the old refresh token even if the
        // prediction waiting for it is cancelled. Move the lock into a separate task so
        // dropping that prediction cannot lose the replacement credentials. Waiters that
        // are cancelled before acquiring the lock do not start a refresh at all.
        let session = self.clone();
        tokio::spawn(async move { session.refresh_token(cache).await })
            .await
            .map_err(|_| AuthError::Failed("The sign-in renewal was interrupted.".into()))?
    }

    async fn refresh_token(
        &self,
        mut cache: tokio::sync::OwnedMutexGuard<Option<CachedToken>>,
    ) -> Result<String, AuthError> {
        let credentials = load_credentials(self.host.as_ref()).ok_or(AuthError::SignedOut)?;
        let endpoints = self.endpoints();
        let form = [
            ("grant_type", "refresh_token"),
            ("refresh_token", credentials.refresh_token.as_str()),
            ("client_id", credentials.client_id.as_str()),
            ("resource", RESOURCE),
        ];
        let response = match self.token_request(&endpoints.token, &form).await {
            Ok(response) => response,
            Err(TokenError::Rejected) => {
                // The refresh token is no good any more; keeping it would only repeat this.
                *cache = None;
                let _ = self.host.secret_delete(CREDENTIALS_KEY.to_owned());
                return Err(AuthError::Expired);
            }
            Err(TokenError::Failed(message)) => return Err(AuthError::Failed(message)),
        };
        // Every refresh replaces the refresh token, so the new one is saved before anything else.
        if let Some(refresh_token) = response.refresh_token.clone() {
            save_credentials(
                self.host.as_ref(),
                &Credentials {
                    client_id: credentials.client_id,
                    refresh_token,
                },
            )
            .map_err(AuthError::Failed)?;
        }
        let value = response.access_token.clone();
        *cache = Some(response.cached());
        Ok(value)
    }

    /// Starts a login: opens the loopback port and builds the address of the sign-in page.
    pub fn begin_login(&self) -> Result<ChatGptLogin, String> {
        let host_id = host_id(self.host.as_ref())?;
        let known = load_credentials(self.host.as_ref()).map(|credentials| credentials.client_id);
        ChatGptLogin::begin(&self.endpoints(), &host_id, known)
    }

    /// Waits for the browser, trades the code for tokens, checks the ID token, and saves the
    /// sign-in. Dropping the future closes the port, which is how a login is cancelled.
    pub async fn finish_login(&self, login: ChatGptLogin) -> Result<(), String> {
        let endpoints = self.endpoints();
        let received = receive_callback(login.listener, CALLBACK_PATH, &login.state).await?;
        let client_id = received
            .client_id
            .or(login.known_client_id)
            .ok_or("The service did not issue a client id.")?;
        let form = [
            ("grant_type", "authorization_code"),
            ("code", received.code.as_str()),
            ("redirect_uri", login.redirect_uri.as_str()),
            ("client_id", client_id.as_str()),
            ("code_verifier", login.verifier.as_str()),
            ("resource", RESOURCE),
        ];
        let tokens =
            self.token_request(&endpoints.token, &form)
                .await
                .map_err(|error| match error {
                    TokenError::Rejected => {
                        "The service refused the sign-in code. Try signing in again.".to_owned()
                    }
                    TokenError::Failed(message) => message,
                })?;
        let refresh_token = tokens
            .refresh_token
            .clone()
            .ok_or("The service did not give a refresh token.")?;
        let id_token = tokens
            .id_token
            .clone()
            .ok_or("The service did not give an ID token.")?;
        let discovery = self.discovery(&endpoints).await?;
        let issuer = discovery
            .get("issuer")
            .and_then(Value::as_str)
            .ok_or("The service did not name its issuer.")?;
        let jwks_uri = discovery
            .get("jwks_uri")
            .and_then(Value::as_str)
            .ok_or("The service did not name its signing keys.")?;
        let jwks = self.get_json(jwks_uri).await?;
        verify_id_token(
            &id_token,
            &jwks,
            issuer,
            &client_id,
            &login.nonce,
            now_unix(),
        )?;
        // Commit the credentials and cache together, after any in-flight renewal.
        // Otherwise that renewal could overwrite this new sign-in.
        let mut cache = self.token.lock().await;
        save_credentials(
            self.host.as_ref(),
            &Credentials {
                client_id,
                refresh_token,
            },
        )?;
        *cache = Some(tokens.cached());
        Ok(())
    }

    /// Signs out: asks the service to revoke the refresh token and removes the saved sign-in.
    /// Returns whether the service confirmed the revocation. The saved sign-in is removed even
    /// when it could not be revoked (for example without a network).
    pub async fn disconnect(&self) -> Result<bool, String> {
        let mut cache = self.token.lock().await;
        let credentials = load_credentials(self.host.as_ref());
        let revoked = match &credentials {
            Some(credentials) => match self.revoke(credentials).await {
                Ok(()) => true,
                Err(message) => {
                    log::info!("ChatGPT sign-in could not be revoked: {message}");
                    false
                }
            },
            None => false,
        };
        *cache = None;
        self.host
            .secret_delete(CREDENTIALS_KEY.to_owned())
            .map_err(|error| format!("The sign-in could not be removed: {error}"))?;
        Ok(revoked)
    }

    async fn revoke(&self, credentials: &Credentials) -> Result<(), String> {
        let discovery = self.discovery(&self.endpoints()).await?;
        let address = discovery
            .get("revocation_endpoint")
            .and_then(Value::as_str)
            .ok_or("The service has no revocation address.")?;
        let url = trusted(address)?;
        let body = form_body(&[
            ("token", credentials.refresh_token.as_str()),
            ("token_type_hint", "refresh_token"),
            ("client_id", credentials.client_id.as_str()),
        ]);
        let response = self
            .client
            .post(url)
            .header(
                reqwest::header::CONTENT_TYPE,
                "application/x-www-form-urlencoded",
            )
            .body(body)
            .send()
            .await
            .map_err(network_message)?;
        if response.status().is_success() {
            Ok(())
        } else {
            Err(format!(
                "The service did not revoke the token (HTTP {}).",
                response.status().as_u16()
            ))
        }
    }

    async fn discovery(&self, endpoints: &Endpoints) -> Result<Value, String> {
        self.get_json(&endpoints.discovery).await
    }

    async fn get_json(&self, address: &str) -> Result<Value, String> {
        let url = trusted(address)?;
        let response = self.client.get(url).send().await.map_err(network_message)?;
        let status = response.status();
        let bytes = response.bytes().await.map_err(|error| error.to_string())?;
        if !status.is_success() {
            return Err(format!(
                "The service could not be reached (HTTP {}).",
                status.as_u16()
            ));
        }
        serde_json::from_slice(&bytes).map_err(|_| "The service answered with bad data.".to_owned())
    }

    /// Posts to the token address. Error texts never contain a token or a code.
    async fn token_request(
        &self,
        address: &str,
        form: &[(&str, &str)],
    ) -> Result<TokenResponse, TokenError> {
        let url = trusted(address).map_err(TokenError::Failed)?;
        let response = self
            .client
            .post(url)
            .header(
                reqwest::header::CONTENT_TYPE,
                "application/x-www-form-urlencoded",
            )
            .header(reqwest::header::ACCEPT, "application/json")
            .body(form_body(form))
            .send()
            .await
            .map_err(|error| TokenError::Failed(network_message(error)))?;
        let status = response.status();
        let bytes = response
            .bytes()
            .await
            .map_err(|error| TokenError::Failed(network_message(error)))?;
        let value = serde_json::from_slice::<Value>(&bytes).ok();
        if !status.is_success() {
            let error = value
                .as_ref()
                .and_then(|value| value.get("error")?.as_str())
                .unwrap_or_default();
            // The service says the code or the refresh token is no good, as opposed to being
            // busy or broken.
            let refused = matches!(status.as_u16(), 400 | 401 | 403)
                && (status.as_u16() != 400
                    || matches!(error, "invalid_grant" | "invalid_token" | "invalid_request"));
            return Err(if refused {
                TokenError::Rejected
            } else {
                TokenError::Failed(format!(
                    "The service could not give a token (HTTP {}).",
                    status.as_u16()
                ))
            });
        }
        let field = |name: &str| {
            value
                .as_ref()
                .and_then(|value| value.get(name)?.as_str())
                .filter(|text| !text.is_empty())
                .map(str::to_owned)
        };
        let access_token = field("access_token").ok_or_else(|| {
            TokenError::Failed("The service answered without an access token.".to_owned())
        })?;
        let lifetime = value
            .as_ref()
            .and_then(|value| value.get("expires_in")?.as_u64())
            .map_or(DEFAULT_LIFETIME, Duration::from_secs);
        Ok(TokenResponse {
            access_token,
            refresh_token: field("refresh_token"),
            id_token: field("id_token"),
            lifetime,
        })
    }
}

enum TokenError {
    /// The service refused the code or the refresh token.
    Rejected,
    Failed(String),
}

struct TokenResponse {
    access_token: String,
    refresh_token: Option<String>,
    id_token: Option<String>,
    lifetime: Duration,
}

impl TokenResponse {
    fn cached(&self) -> CachedToken {
        CachedToken::new(self.access_token.clone(), self.lifetime)
    }
}

fn form_body(form: &[(&str, &str)]) -> String {
    let mut serializer = url::form_urlencoded::Serializer::new(String::new());
    for (name, value) in form {
        serializer.append_pair(name, value);
    }
    serializer.finish()
}

fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs())
}

/// A login that has started: the loopback port is open and the address to show the user is known.
#[derive(Debug)]
pub(crate) struct ChatGptLogin {
    listener: StdTcpListener,
    authorize_url: String,
    redirect_uri: String,
    verifier: String,
    state: String,
    nonce: String,
    /// The client id from an earlier login, which is used instead of registering again.
    known_client_id: Option<String>,
}

impl ChatGptLogin {
    fn begin(
        endpoints: &Endpoints,
        host_id: &str,
        known_client_id: Option<String>,
    ) -> Result<Self, String> {
        let (listener, port) = bind_loopback()?;
        let verifier = random_token(32)?;
        let state = random_token(16)?;
        let nonce = random_token(16)?;
        // Only 127.0.0.1 is accepted as the redirect host, not localhost.
        let redirect_uri = format!("http://127.0.0.1:{port}{CALLBACK_PATH}");
        let mut url = Url::parse(&endpoints.authorize).map_err(|error| error.to_string())?;
        {
            let mut query = url.query_pairs_mut();
            query
                .append_pair("response_type", "code")
                .append_pair(
                    "client_id",
                    known_client_id.as_deref().unwrap_or(REGISTRATION_CLIENT_ID),
                )
                .append_pair("redirect_uri", &redirect_uri)
                .append_pair("scope", SCOPE)
                .append_pair("resource", RESOURCE)
                .append_pair("code_challenge", &pkce_challenge(&verifier))
                .append_pair("code_challenge_method", "S256")
                .append_pair("state", &state)
                .append_pair("nonce", &nonce)
                .append_pair("ext_agent_host_id", host_id);
            if known_client_id.is_none() {
                query.append_pair("agent_name_hint", AGENT_NAME);
            }
        }
        Ok(Self {
            listener,
            authorize_url: url.into(),
            redirect_uri,
            verifier,
            state,
            nonce,
            known_client_id,
        })
    }

    /// The address to open in the browser.
    pub fn authorize_url(&self) -> &str {
        &self.authorize_url
    }
}

fn decode_part(part: &str) -> Result<Vec<u8>, String> {
    URL_SAFE_NO_PAD
        .decode(part.trim_end_matches('='))
        .map_err(|_| "The ID token is malformed.".to_owned())
}

/// Checks an ID token: an RS256 signature by one of the service's published keys, the issuer,
/// the audience (this client), the expiry, and the nonce of this login.
pub(crate) fn verify_id_token(
    id_token: &str,
    jwks: &Value,
    issuer: &str,
    client_id: &str,
    nonce: &str,
    now: u64,
) -> Result<(), String> {
    let bad = |what: &str| format!("The ID token was not accepted: {what}.");
    let parts: Vec<&str> = id_token.split('.').collect();
    let [header, claims, signature] = parts[..] else {
        return Err(bad("it is malformed"));
    };
    let header: Value =
        serde_json::from_slice(&decode_part(header)?).map_err(|_| bad("it is malformed"))?;
    // Only RS256 is expected; refusing every other name also refuses "none".
    if header.get("alg").and_then(Value::as_str) != Some("RS256") {
        return Err(bad("unexpected signing method"));
    }
    let keys: Vec<&Value> = jwks
        .get("keys")
        .and_then(Value::as_array)
        .map(|keys| {
            keys.iter()
                .filter(|key| key.get("kty").and_then(Value::as_str) == Some("RSA"))
                .collect()
        })
        .unwrap_or_default();
    let kid = header.get("kid").and_then(Value::as_str);
    let key = keys
        .iter()
        .find(|key| key.get("kid").and_then(Value::as_str) == kid)
        .ok_or_else(|| bad("its signing key is unknown"))?;
    let component = |name: &str| {
        key.get(name)
            .and_then(Value::as_str)
            .ok_or_else(|| bad("its signing key is unusable"))
            .and_then(decode_part)
    };
    let public_key = ring::signature::RsaPublicKeyComponents {
        n: component("n")?,
        e: component("e")?,
    };
    let signed = &id_token[..header_and_claims_len(id_token)];
    public_key
        .verify(
            &ring::signature::RSA_PKCS1_2048_8192_SHA256,
            signed.as_bytes(),
            &decode_part(signature)?,
        )
        .map_err(|_| bad("the signature is wrong"))?;

    let claims: Value =
        serde_json::from_slice(&decode_part(claims)?).map_err(|_| bad("it is malformed"))?;
    if claims.get("iss").and_then(Value::as_str) != Some(issuer) {
        return Err(bad("wrong issuer"));
    }
    let audience_matches = match claims.get("aud") {
        Some(Value::String(audience)) => audience == client_id,
        Some(Value::Array(audiences)) => audiences
            .iter()
            .any(|audience| audience.as_str() == Some(client_id)),
        _ => false,
    };
    if !audience_matches {
        return Err(bad("wrong audience"));
    }
    let expires = claims
        .get("exp")
        .and_then(Value::as_u64)
        .ok_or_else(|| bad("no expiry"))?;
    if expires + CLOCK_LEEWAY_SECONDS < now {
        return Err(bad("it has expired"));
    }
    if claims.get("nonce").and_then(Value::as_str) != Some(nonce) {
        return Err(bad("wrong nonce"));
    }
    Ok(())
}

/// The length of `header.claims`, the part of a token that the signature covers.
fn header_and_claims_len(id_token: &str) -> usize {
    id_token.rfind('.').unwrap_or(id_token.len())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::engine::tests::FakeHost;
    use serde_json::json;
    use std::collections::HashMap;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::{TcpListener, TcpStream};

    const KEY_ID: &str = "test-key-1";
    pub(crate) const CLIENT_ID: &str = "client_issued_1";

    fn private_key() -> ring::signature::RsaKeyPair {
        let der = base64::engine::general_purpose::STANDARD
            .decode(include_str!("../testdata/test-rsa-pkcs1.b64").trim())
            .unwrap();
        ring::signature::RsaKeyPair::from_der(&der).unwrap()
    }

    fn jwks() -> Value {
        json!({"keys": [
            {"kty": "RSA", "kid": KEY_ID, "alg": "RS256", "use": "sig",
             "n": include_str!("../testdata/test-rsa-n.txt").trim(), "e": "AQAB"},
            // Keys of other kinds are skipped.
            {"kty": "EC", "kid": "ec-1", "crv": "P-256", "x": "", "y": ""},
        ]})
    }

    fn sign(header: &Value, claims: &Value) -> String {
        let part = |value: &Value| URL_SAFE_NO_PAD.encode(value.to_string());
        let input = format!("{}.{}", part(header), part(claims));
        let key = private_key();
        let mut signature = vec![0u8; key.public().modulus_len()];
        key.sign(
            &ring::signature::RSA_PKCS1_SHA256,
            &ring::rand::SystemRandom::new(),
            input.as_bytes(),
            &mut signature,
        )
        .unwrap();
        format!("{input}.{}", URL_SAFE_NO_PAD.encode(signature))
    }

    fn claims(nonce: &str) -> Value {
        json!({
            "iss": "https://auth.example.test",
            "aud": CLIENT_ID,
            "exp": now_unix() + 3600,
            "nonce": nonce,
            "sub": "user-1",
        })
    }

    pub(crate) fn id_token(nonce: &str) -> String {
        sign(&json!({"alg": "RS256", "kid": KEY_ID}), &claims(nonce))
    }

    #[test]
    fn a_good_id_token_is_accepted() {
        let token = id_token("n1");
        verify_id_token(
            &token,
            &jwks(),
            "https://auth.example.test",
            CLIENT_ID,
            "n1",
            now_unix(),
        )
        .unwrap();
        // The audience may be a list.
        let mut with_list = claims("n1");
        with_list["aud"] = json!(["other", CLIENT_ID]);
        let token = sign(&json!({"alg": "RS256", "kid": KEY_ID}), &with_list);
        verify_id_token(
            &token,
            &jwks(),
            "https://auth.example.test",
            CLIENT_ID,
            "n1",
            now_unix(),
        )
        .unwrap();
    }

    #[test]
    fn a_bad_id_token_is_refused() {
        let issuer = "https://auth.example.test";
        let check = |token: &str, nonce: &str| {
            verify_id_token(token, &jwks(), issuer, CLIENT_ID, nonce, now_unix())
        };
        let header = json!({"alg": "RS256", "kid": KEY_ID});
        let with = |key: &str, value: Value| {
            let mut changed = claims("n1");
            changed[key] = value;
            sign(&header, &changed)
        };
        assert!(check(&id_token("n1"), "n1").is_ok());
        assert!(check(&id_token("n1"), "other")
            .unwrap_err()
            .contains("nonce"));
        assert!(check(&with("iss", json!("https://evil.test")), "n1")
            .unwrap_err()
            .contains("issuer"));
        assert!(check(&with("aud", json!("someone-else")), "n1")
            .unwrap_err()
            .contains("audience"));
        assert!(check(&with("aud", json!(["a", "b"])), "n1")
            .unwrap_err()
            .contains("audience"));
        assert!(check(&with("exp", json!(now_unix() - 3600)), "n1")
            .unwrap_err()
            .contains("expired"));
        // A token that expired a moment ago is within the clock leeway.
        assert!(check(&with("exp", json!(now_unix() - 30)), "n1").is_ok());
        // Another signing method, including none, is never accepted.
        for alg in ["none", "HS256", "RS512"] {
            let token = sign(&json!({"alg": alg, "kid": KEY_ID}), &claims("n1"));
            assert!(check(&token, "n1").unwrap_err().contains("method"), "{alg}");
        }
        let unknown = sign(&json!({"alg": "RS256", "kid": "other"}), &claims("n1"));
        assert!(check(&unknown, "n1").unwrap_err().contains("key"));
        // Changed claims or a changed signature break the signature.
        let good = id_token("n1");
        let parts: Vec<&str> = good.split('.').collect();
        let forged_claims = URL_SAFE_NO_PAD.encode(claims("other").to_string());
        let forged = format!("{}.{forged_claims}.{}", parts[0], parts[2]);
        assert!(check(&forged, "other").unwrap_err().contains("signature"));
        let mut signature = decode_part(parts[2]).unwrap();
        signature[0] ^= 1;
        let tampered = format!(
            "{}.{}.{}",
            parts[0],
            parts[1],
            URL_SAFE_NO_PAD.encode(signature)
        );
        assert!(check(&tampered, "n1").unwrap_err().contains("signature"));
        for malformed in ["", "a.b", "a.b.c.d", "!!.!!.!!"] {
            assert!(check(malformed, "n1").is_err(), "{malformed}");
        }
    }

    /// What the mock service answers for one request path.
    #[derive(Clone)]
    pub(crate) struct Reply {
        status: u16,
        body: String,
        gate: Option<Arc<tokio::sync::Notify>>,
    }

    impl Reply {
        pub(crate) fn gated(mut self, gate: Arc<tokio::sync::Notify>) -> Self {
            self.gate = Some(gate);
            self
        }
    }

    /// A local service that answers by request path, in order (the last answer repeats), and
    /// records the requests it gets.
    pub(crate) struct Mock {
        base: String,
        requests: Arc<Mutex<Vec<String>>>,
        routes: Arc<Mutex<HashMap<String, Vec<Reply>>>>,
    }

    impl Mock {
        pub(crate) async fn start(routes: Vec<(&str, Vec<Reply>)>) -> Self {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let base = format!("http://{}", listener.local_addr().unwrap());
            let requests = Arc::new(Mutex::new(Vec::new()));
            let routes: Arc<Mutex<HashMap<String, Vec<Reply>>>> = Arc::new(Mutex::new(
                routes
                    .into_iter()
                    .map(|(path, replies)| (path.to_owned(), replies))
                    .collect(),
            ));
            let shared = routes.clone();
            let recorded = requests.clone();
            tokio::spawn(async move {
                loop {
                    let Ok((mut stream, _)) = listener.accept().await else {
                        return;
                    };
                    let request = read_http_request(&mut stream).await;
                    let path = request
                        .split(' ')
                        .nth(1)
                        .unwrap_or_default()
                        .split('?')
                        .next()
                        .unwrap_or_default()
                        .to_owned();
                    recorded.lock().unwrap().push(request);
                    let reply = {
                        let mut routes = shared.lock().unwrap();
                        match routes.get_mut(&path) {
                            Some(replies) if replies.len() > 1 => replies.remove(0),
                            Some(replies) => replies[0].clone(),
                            None => Reply {
                                status: 404,
                                body: "{}".into(),
                                gate: None,
                            },
                        }
                    };
                    if let Some(gate) = &reply.gate {
                        gate.notified().await;
                    }
                    let text = format!(
                        "HTTP/1.1 {} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        reply.status,
                        reply.body.len(),
                        reply.body
                    );
                    let _ = stream.write_all(text.as_bytes()).await;
                    let _ = stream.shutdown().await;
                }
            });
            Self {
                base,
                requests,
                routes,
            }
        }

        /// Sets the answers for a path from now on.
        pub(crate) fn set(&self, path: &str, replies: Vec<Reply>) {
            self.routes.lock().unwrap().insert(path.to_owned(), replies);
        }

        pub(crate) fn endpoints(&self) -> Endpoints {
            Endpoints {
                authorize: "https://auth.example.test/authorize".to_owned(),
                token: format!("{}/token", self.base),
                discovery: format!("{}/.well-known/openid-configuration", self.base),
            }
        }

        fn discovery(&self) -> Reply {
            ok(json!({
                "issuer": "https://auth.example.test",
                "jwks_uri": format!("{}/jwks", self.base),
                "revocation_endpoint": format!("{}/revoke", self.base),
            }))
        }

        /// The requests to a path, as received.
        pub(crate) fn to(&self, path: &str) -> Vec<String> {
            self.requests
                .lock()
                .unwrap()
                .iter()
                .filter(|request| {
                    request
                        .split(' ')
                        .nth(1)
                        .is_some_and(|p| p.starts_with(path))
                })
                .cloned()
                .collect()
        }
    }

    pub(crate) fn ok(body: Value) -> Reply {
        Reply {
            status: 200,
            body: body.to_string(),
            gate: None,
        }
    }

    pub(crate) fn failure(status: u16, body: Value) -> Reply {
        Reply {
            status,
            body: body.to_string(),
            gate: None,
        }
    }

    async fn read_http_request(stream: &mut TcpStream) -> String {
        let mut data = Vec::new();
        let mut chunk = [0u8; 4096];
        loop {
            let read = stream.read(&mut chunk).await.unwrap_or(0);
            data.extend_from_slice(&chunk[..read]);
            let text = String::from_utf8_lossy(&data).into_owned();
            if let Some((head, rest)) = text.split_once("\r\n\r\n") {
                let length = head
                    .lines()
                    .find_map(|line| {
                        line.to_ascii_lowercase()
                            .strip_prefix("content-length:")
                            .and_then(|value| value.trim().parse::<usize>().ok())
                    })
                    .unwrap_or(0);
                if rest.len() >= length || read == 0 {
                    return text;
                }
            } else if read == 0 {
                return text;
            }
        }
    }

    pub(crate) fn body_of(request: &str) -> HashMap<String, String> {
        url::form_urlencoded::parse(request.split("\r\n\r\n").nth(1).unwrap_or("").as_bytes())
            .into_owned()
            .collect()
    }

    fn session(mock: &Mock) -> (Arc<ChatGptSession>, Arc<FakeHost>) {
        let host = Arc::new(FakeHost::default());
        let session = Arc::new(ChatGptSession::new(host.clone()).unwrap());
        session.set_endpoints(mock.endpoints());
        (session, host)
    }

    pub(crate) fn sign_in(host: &FakeHost) {
        save_credentials(
            host,
            &Credentials {
                client_id: CLIENT_ID.into(),
                refresh_token: "rt-old".into(),
            },
        )
        .unwrap();
    }

    pub(crate) fn query_of(url: &str, name: &str) -> Option<String> {
        Url::parse(url)
            .unwrap()
            .query_pairs()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.into_owned())
    }

    /// What the sign-in page would send the browser back with.
    pub(crate) async fn browse(redirect_uri: &str, query: &str) -> String {
        let url = Url::parse(redirect_uri).unwrap();
        let mut stream = TcpStream::connect(("127.0.0.1", url.port().unwrap()))
            .await
            .unwrap();
        stream
            .write_all(
                format!(
                    "GET {}?{query} HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n",
                    url.path()
                )
                .as_bytes(),
            )
            .await
            .unwrap();
        let mut answer = String::new();
        stream.read_to_string(&mut answer).await.unwrap();
        answer
    }

    #[test]
    fn the_sign_in_address_registers_the_first_time_and_reuses_the_client_after() {
        let endpoints = Endpoints::official();
        let first = ChatGptLogin::begin(&endpoints, "host-1", None).unwrap();
        let url = first.authorize_url();
        assert!(url.starts_with("https://auth.openai.com/api/accounts/authorize?"));
        let query = |name: &str| query_of(url, name);
        assert_eq!(query("response_type").as_deref(), Some("code"));
        assert_eq!(query("client_id").as_deref(), Some("dynamic_agent_client"));
        assert_eq!(query("agent_name_hint").as_deref(), Some("Tsuzuki"));
        assert_eq!(query("ext_agent_host_id").as_deref(), Some("host-1"));
        assert_eq!(query("scope").as_deref(), Some(SCOPE));
        assert_eq!(
            query("resource").as_deref(),
            Some("https://api.openai.com/v1")
        );
        assert_eq!(query("code_challenge_method").as_deref(), Some("S256"));
        assert_eq!(
            query("code_challenge"),
            Some(pkce_challenge(&first.verifier))
        );
        assert_eq!(query("state").as_deref(), Some(first.state.as_str()));
        assert_eq!(query("nonce").as_deref(), Some(first.nonce.as_str()));
        // Only 127.0.0.1 is accepted, with a port that is open, at the one path.
        let redirect = Url::parse(&query("redirect_uri").unwrap()).unwrap();
        assert_eq!(redirect.scheme(), "http");
        assert_eq!(redirect.host_str(), Some("127.0.0.1"));
        assert_eq!(redirect.path(), "/auth/callback");
        assert!(redirect.port().is_some());
        // The secrets are not in the address.
        assert!(!url.contains(&first.verifier));
        // Fresh secrets every time.
        let again = ChatGptLogin::begin(&endpoints, "host-1", None).unwrap();
        assert_ne!(first.verifier, again.verifier);
        assert_ne!(first.state, again.state);
        assert_ne!(first.nonce, again.nonce);
        // After a registration the issued client is used and no name is offered.
        let known = ChatGptLogin::begin(&endpoints, "host-1", Some("app_1".into())).unwrap();
        assert_eq!(
            query_of(known.authorize_url(), "client_id").as_deref(),
            Some("app_1")
        );
        assert_eq!(query_of(known.authorize_url(), "agent_name_hint"), None);
    }

    #[test]
    fn the_host_id_is_made_once_and_kept() {
        let host = FakeHost::default();
        let first = host_id(&host).unwrap();
        assert!(is_uuid(&first), "{first}");
        assert!(first.starts_with("urn:uuid:"));
        assert_eq!(first.as_bytes()[9 + 14], b'4');
        // The plain UUID that an earlier version sent is replaced too.
        host.secret_set(
            HOST_ID_KEY.to_owned(),
            "3f2b8c1e-5a4d-4e6f-8a9b-0c1d2e3f4a5b".to_owned(),
        )
        .unwrap();
        assert!(host_id(&host).unwrap().starts_with("urn:uuid:"));
        // An id of the earlier form is replaced by one in the accepted form.
        host.secret_set(HOST_ID_KEY.to_owned(), "abc_DEF-ghi123".to_owned())
            .unwrap();
        let replaced = host_id(&host).unwrap();
        assert!(is_uuid(&replaced));
        let first = replaced;
        assert_eq!(host_id(&host).unwrap(), first);
        let other = FakeHost::default();
        assert_ne!(host_id(&other).unwrap(), first);
    }

    /// A mock service with discovery and signing keys, as OpenAI publishes them.
    pub(crate) async fn service() -> Mock {
        let mock = Mock::start(vec![]).await;
        mock.set("/.well-known/openid-configuration", vec![mock.discovery()]);
        mock.set("/jwks", vec![ok(jwks())]);
        mock.set("/revoke", vec![ok(json!({}))]);
        mock
    }

    pub(crate) fn tokens(id_token: &str) -> Reply {
        ok(json!({
            "access_token": "at-1",
            "refresh_token": "rt-1",
            "id_token": id_token,
            "expires_in": 3600,
            "token_type": "Bearer",
        }))
    }

    /// Runs a login in which the browser comes back with the issued client id and a code.
    async fn log_in(
        session: &Arc<ChatGptSession>,
        mock: &Mock,
        id_token_nonce: Option<&str>,
    ) -> Result<(), String> {
        let login = session.begin_login().unwrap();
        let nonce = id_token_nonce.map_or_else(|| login.nonce.clone(), str::to_owned);
        mock.set("/token", vec![tokens(&id_token(&nonce))]);
        let redirect = query_of(login.authorize_url(), "redirect_uri").unwrap();
        let state = login.state.clone();
        let task = tokio::spawn({
            let session = session.clone();
            async move { session.finish_login(login).await }
        });
        // A stray request and a request with the wrong state do not end the login.
        assert!(browse(&redirect, "code=x&state=wrong")
            .await
            .contains("404"));
        let page = browse(
            &redirect,
            &format!("code=the-code&state={state}&client_id={CLIENT_ID}"),
        )
        .await;
        assert!(page.contains("200 OK"));
        task.await.unwrap()
    }

    /// Starts `finish_login` and has the browser come back with `query` (`{state}` and
    /// `{client}` are filled in).
    async fn come_back(
        session: &Arc<ChatGptSession>,
        login: ChatGptLogin,
        query: &str,
    ) -> Result<(), String> {
        let redirect = query_of(login.authorize_url(), "redirect_uri").unwrap();
        let query = query
            .replace("{state}", &login.state)
            .replace("{client}", CLIENT_ID);
        let task = tokio::spawn({
            let session = session.clone();
            async move { session.finish_login(login).await }
        });
        browse(&redirect, &query).await;
        task.await.unwrap()
    }

    #[tokio::test]
    async fn a_login_registers_checks_the_id_token_and_saves_the_sign_in() {
        let mock = service().await;
        let (session, host) = session(&mock);
        assert!(!session.is_connected());
        log_in(&session, &mock, None).await.unwrap();
        assert!(session.is_connected());

        // The code was traded with the issued client, a loopback redirect address, and a verifier.
        let request = &mock.to("/token")[0];
        assert!(request.starts_with("POST /token"));
        let form = body_of(request);
        assert_eq!(form["grant_type"], "authorization_code");
        assert_eq!(form["code"], "the-code");
        assert_eq!(form["client_id"], CLIENT_ID);
        assert_eq!(form["resource"], "https://api.openai.com/v1");
        assert!(form["redirect_uri"].starts_with("http://127.0.0.1:"));
        assert!(form["redirect_uri"].ends_with("/auth/callback"));
        assert!(form["code_verifier"].len() >= 43);

        // The client, the refresh token, and the host id are kept; the access token is not.
        let saved = load_credentials(host.as_ref()).unwrap();
        assert_eq!(saved.client_id, CLIENT_ID);
        assert_eq!(saved.refresh_token, "rt-1");
        assert!(!host
            .secrets
            .lock()
            .unwrap()
            .values()
            .any(|value| value.contains("at-1")));
        assert!(host.secret_get(HOST_ID_KEY.to_owned()).is_some());
        // The access token from the login is used without asking for another.
        assert_eq!(session.access_token(None).await.unwrap(), "at-1");
        assert_eq!(mock.to("/token").len(), 1);
    }

    #[tokio::test]
    async fn a_login_that_fails_the_id_token_check_saves_nothing() {
        let mock = service().await;
        let (session, host) = session(&mock);
        let error = log_in(&session, &mock, Some("not-this-logins-nonce"))
            .await
            .unwrap_err();
        assert!(error.contains("nonce"), "{error}");
        assert!(!session.is_connected());
        assert_eq!(
            session.access_token(None).await.unwrap_err(),
            AuthError::SignedOut
        );
        assert!(host.secret_get(CREDENTIALS_KEY.to_owned()).is_none());
    }

    #[tokio::test]
    async fn a_login_needs_a_client_a_refresh_token_and_an_id_token() {
        let mock = service().await;
        let (session, _host) = session(&mock);
        // The callback names no client and none was issued before.
        let login = session.begin_login().unwrap();
        let error = come_back(&session, login, "code=c&state={state}")
            .await
            .unwrap_err();
        assert!(error.contains("client id"), "{error}");
        // The service leaves out the refresh token or the ID token.
        for (missing, message) in [("refresh_token", "refresh token"), ("id_token", "ID token")] {
            let login = session.begin_login().unwrap();
            let mut answer = json!({
                "access_token": "at", "refresh_token": "rt",
                "id_token": id_token(&login.nonce), "expires_in": 60,
            });
            answer.as_object_mut().unwrap().remove(missing);
            mock.set("/token", vec![ok(answer)]);
            let error = come_back(&session, login, "code=c&state={state}&client_id={client}")
                .await
                .unwrap_err();
            assert!(error.contains(message), "{missing}: {error}");
        }
        assert!(!session.is_connected());
    }

    #[tokio::test]
    async fn a_refused_code_and_saying_no_end_the_login_without_secrets() {
        let mock = service().await;
        let (session, _host) = session(&mock);
        mock.set(
            "/token",
            vec![failure(
                400,
                json!({"error": "invalid_grant", "error_description": "rt-leak"}),
            )],
        );
        let login = session.begin_login().unwrap();
        let error = come_back(&session, login, "code=c&state={state}&client_id={client}")
            .await
            .unwrap_err();
        assert!(
            error.contains("refused") && !error.contains("rt-leak"),
            "{error}"
        );
        let login = session.begin_login().unwrap();
        let error = come_back(&session, login, "error=access_denied&state={state}")
            .await
            .unwrap_err();
        assert_eq!(error, "The sign-in was cancelled.");
    }

    #[tokio::test]
    async fn dropping_a_login_closes_its_port() {
        let mock = service().await;
        let (session, _host) = session(&mock);
        let login = session.begin_login().unwrap();
        let port = Url::parse(&query_of(login.authorize_url(), "redirect_uri").unwrap())
            .unwrap()
            .port()
            .unwrap();
        let task = tokio::spawn({
            let session = session.clone();
            async move { session.finish_login(login).await }
        });
        tokio::task::yield_now().await;
        task.abort();
        let _ = task.await;
        assert!(TcpStream::connect(("127.0.0.1", port)).await.is_err());
    }

    #[tokio::test]
    async fn a_refresh_replaces_the_refresh_token_and_is_done_one_at_a_time() {
        let mock = service().await;
        let (session, host) = session(&mock);
        sign_in(host.as_ref());
        mock.set(
            "/token",
            vec![ok(json!({
                "access_token": "at-2", "refresh_token": "rt-new", "expires_in": 3600
            }))],
        );
        // Several predictions ask at once; one refresh answers them all.
        let asks: Vec<_> = (0..4)
            .map(|_| {
                let session = session.clone();
                tokio::spawn(async move { session.access_token(None).await })
            })
            .collect();
        for ask in asks {
            assert_eq!(ask.await.unwrap().unwrap(), "at-2");
        }
        assert_eq!(mock.to("/token").len(), 1);
        let form = body_of(&mock.to("/token")[0]);
        assert_eq!(form["grant_type"], "refresh_token");
        assert_eq!(form["refresh_token"], "rt-old");
        assert_eq!(form["client_id"], CLIENT_ID);
        // The new refresh token is what is kept.
        assert_eq!(
            load_credentials(host.as_ref()).unwrap().refresh_token,
            "rt-new"
        );
    }

    #[tokio::test]
    async fn cancelling_a_refresh_waiter_does_not_lose_a_rotated_token() {
        let mock = service().await;
        let (session, host) = session(&mock);
        sign_in(host.as_ref());
        let gate = Arc::new(tokio::sync::Notify::new());
        mock.set(
            "/token",
            vec![
                ok(json!({"access_token": "at-new", "refresh_token": "rt-new", "expires_in": 3600}))
                    .gated(gate.clone()),
                failure(400, json!({"error": "invalid_grant"})),
            ],
        );
        let waiter = tokio::spawn({
            let session = session.clone();
            async move { session.access_token(None).await }
        });
        // The server has consumed the old token, but has not returned the new one yet.
        tokio::time::timeout(Duration::from_secs(5), async {
            while mock.to("/token").is_empty() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap();
        waiter.abort();
        assert!(waiter.await.unwrap_err().is_cancelled());
        gate.notify_one();

        // A later prediction must receive the new token, not retry the consumed one.
        assert_eq!(session.access_token(None).await.unwrap(), "at-new");
        assert_eq!(mock.to("/token").len(), 1);
        assert_eq!(
            load_credentials(host.as_ref()).unwrap().refresh_token,
            "rt-new"
        );
    }

    #[tokio::test]
    async fn signing_out_during_a_detached_refresh_revokes_the_new_token() {
        let mock = service().await;
        let (session, host) = session(&mock);
        sign_in(host.as_ref());
        let gate = Arc::new(tokio::sync::Notify::new());
        mock.set(
            "/token",
            vec![ok(
                json!({"access_token": "at-new", "refresh_token": "rt-new", "expires_in": 3600}),
            )
            .gated(gate.clone())],
        );
        let waiter = tokio::spawn({
            let session = session.clone();
            async move { session.access_token(None).await }
        });
        tokio::time::timeout(Duration::from_secs(5), async {
            while mock.to("/token").is_empty() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap();
        waiter.abort();
        assert!(waiter.await.unwrap_err().is_cancelled());

        let disconnect = session.disconnect();
        tokio::pin!(disconnect);
        // Disconnect must wait for the new token, rather than revoking the old one.
        tokio::select! {
            biased;
            _ = &mut disconnect => panic!("sign-out raced the refresh"),
            _ = tokio::task::yield_now() => {}
        }
        gate.notify_one();
        assert!(disconnect.await.unwrap());
        assert_eq!(body_of(&mock.to("/revoke")[0])["token"], "rt-new");
        assert!(!session.is_connected());
        assert_eq!(
            session.access_token(None).await.unwrap_err(),
            AuthError::SignedOut
        );
    }

    #[tokio::test]
    async fn a_token_that_expires_during_sleep_is_renewed_before_use() {
        let mock = service().await;
        let (session, host) = session(&mock);
        sign_in(host.as_ref());
        session.seed_token("at-before-sleep");
        {
            let mut cache = session.token.lock().await;
            let cached = cache.as_mut().unwrap();
            // Simulate sleep longer than the token lifetime: wall time has
            // expired, while the monotonic uptime clock still looks fresh.
            cached.expires_wall_at = SystemTime::now() - Duration::from_secs(1);
            assert!(cached.expires_at > Instant::now() + EXPIRY_MARGIN);
            assert!(!cached.is_fresh());
        }
        mock.set(
            "/token",
            vec![ok(json!({
                "access_token": "at-after-sleep",
                "refresh_token": "rt-after-sleep",
                "expires_in": 3600
            }))],
        );
        assert_eq!(session.access_token(None).await.unwrap(), "at-after-sleep");
        assert_eq!(session.access_token(None).await.unwrap(), "at-after-sleep");
        assert_eq!(mock.to("/token").len(), 1);
        assert_eq!(
            load_credentials(host.as_ref()).unwrap().refresh_token,
            "rt-after-sleep"
        );
    }

    #[test]
    fn a_wall_clock_adjustment_cannot_extend_a_tokens_monotonic_lifetime() {
        let mut cached = CachedToken::new("fixture".into(), DEFAULT_LIFETIME);
        cached.expires_at = Instant::now();
        assert!(cached.expires_wall_at > SystemTime::now() + EXPIRY_MARGIN);
        assert!(!cached.is_fresh());
    }

    #[tokio::test]
    async fn a_token_the_api_refused_is_replaced_and_a_short_one_is_renewed() {
        let mock = service().await;
        let (session, host) = session(&mock);
        sign_in(host.as_ref());
        let answer = |token: &str, refresh: &str, lifetime: u64| {
            ok(json!({"access_token": token, "refresh_token": refresh, "expires_in": lifetime}))
        };
        mock.set(
            "/token",
            vec![
                answer("at-1", "rt-1", 3600),
                answer("at-2", "rt-2", 3600),
                // Under the safety margin: used once, then renewed.
                answer("at-3", "rt-3", 30),
                answer("at-4", "rt-4", 3600),
            ],
        );
        assert_eq!(session.access_token(None).await.unwrap(), "at-1");
        assert_eq!(session.access_token(None).await.unwrap(), "at-1");
        // The API refused at-1: a new one is fetched, with the refresh token that came last.
        assert_eq!(session.access_token(Some("at-1")).await.unwrap(), "at-2");
        assert_eq!(body_of(&mock.to("/token")[1])["refresh_token"], "rt-1");
        // Refusing a token that is no longer the current one does not fetch another.
        assert_eq!(session.access_token(Some("at-1")).await.unwrap(), "at-2");
        assert_eq!(mock.to("/token").len(), 2);
        assert_eq!(session.access_token(Some("at-2")).await.unwrap(), "at-3");
        assert_eq!(session.access_token(None).await.unwrap(), "at-4");
    }

    #[tokio::test]
    async fn a_refresh_token_that_is_no_good_signs_the_user_out_but_a_busy_service_does_not() {
        let mock = service().await;
        let (session, host) = session(&mock);
        assert_eq!(
            session.access_token(None).await.unwrap_err(),
            AuthError::SignedOut
        );
        sign_in(host.as_ref());
        for busy in [
            failure(500, json!({})),
            failure(429, json!({"error": "rate_limited"})),
            failure(400, json!({"error": "temporarily_unavailable"})),
            ok(json!({"refresh_token": "x"})),
        ] {
            mock.set("/token", vec![busy]);
            assert!(matches!(
                session.access_token(None).await.unwrap_err(),
                AuthError::Failed(_)
            ));
            assert!(session.is_connected());
        }
        for refused in [
            failure(
                400,
                json!({"error": "invalid_grant", "error_description": "rt-old"}),
            ),
            failure(401, json!({})),
        ] {
            sign_in(host.as_ref());
            mock.set("/token", vec![refused]);
            assert_eq!(
                session.access_token(None).await.unwrap_err(),
                AuthError::Expired
            );
            // The sign-in that no longer works is removed, so that the user signs in again.
            assert!(!session.is_connected());
            assert_eq!(
                session.access_token(None).await.unwrap_err(),
                AuthError::SignedOut
            );
        }
    }

    #[tokio::test]
    async fn disconnecting_revokes_the_token_and_removes_the_sign_in() {
        let mock = service().await;
        let (session, host) = session(&mock);
        sign_in(host.as_ref());
        mock.set(
            "/token",
            vec![ok(
                json!({"access_token": "at", "refresh_token": "rt-cur", "expires_in": 3600}),
            )],
        );
        session.access_token(None).await.unwrap();
        assert!(session.disconnect().await.unwrap());
        let form = body_of(&mock.to("/revoke")[0]);
        assert_eq!(form["token"], "rt-cur");
        assert_eq!(form["token_type_hint"], "refresh_token");
        assert_eq!(form["client_id"], CLIENT_ID);
        assert!(!session.is_connected());
        assert_eq!(
            session.access_token(None).await.unwrap_err(),
            AuthError::SignedOut
        );

        // When the service refuses, or cannot be reached, the sign-in is still removed.
        sign_in(host.as_ref());
        mock.set("/revoke", vec![failure(500, json!({}))]);
        assert!(!session.disconnect().await.unwrap());
        assert!(!session.is_connected());
        sign_in(host.as_ref());
        session.set_endpoints(Endpoints {
            discovery: "http://127.0.0.1:9/.well-known/openid-configuration".into(),
            ..mock.endpoints()
        });
        assert!(!session.disconnect().await.unwrap());
        assert!(!session.is_connected());
        // Disconnecting when nobody is signed in is harmless.
        assert!(!session.disconnect().await.unwrap());
    }

    #[test]
    fn only_secure_addresses_are_contacted() {
        assert!(trusted("https://auth.openai.com/x").is_ok());
        assert!(trusted("http://127.0.0.1:1/x").is_ok());
        assert!(trusted("http://auth.openai.com/x").is_err());
        assert!(trusted("http://evil.example/x").is_err());
        assert!(trusted("ftp://example.com").is_err());
        assert!(trusted("not a url").is_err());
    }

    #[test]
    fn credentials_never_print_the_refresh_token() {
        let credentials = Credentials {
            client_id: "c".into(),
            refresh_token: "rt-secret".into(),
        };
        assert!(!format!("{credentials:?}").contains("rt-secret"));
    }
}
