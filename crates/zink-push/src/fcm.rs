//! The FCM adapter for the [`Push`] port: Firebase Cloud Messaging, HTTP v1.
//!
//! Two requests. A short-lived access token, bought from Google's token
//! endpoint with a JWT the service-account key signs (RS256) and cached
//! until shortly before it expires; then the message itself, authorised by
//! that token. The message is data-only and fixed: nothing from the
//! incoming wake but the token reaches it.

use std::time::{Duration, Instant};

use data_encoding::BASE64URL_NOPAD;
use reqwest::StatusCode;
use ring::rand::SystemRandom;
use ring::signature::RSA_PKCS1_SHA256;
use rustls::pki_types::PrivatePkcs8KeyDer;
use rustls::pki_types::pem::PemObject;
use serde_json::{Value, json};

use crate::clock::{Clock, WallClock};
use crate::gateway::{FcmToken, Push, PushOutcome};

/// The OAuth scope that permits sending FCM messages, and nothing else.
const SCOPE: &str = "https://www.googleapis.com/auth/firebase.messaging";

/// How long the JWT asks the access token to live. Google's maximum.
const TOKEN_LIFETIME: Duration = Duration::from_secs(3600);

/// A cached access token is replaced this long before it expires, so a
/// request never leaves with one about to lapse.
const TOKEN_MARGIN: Duration = Duration::from_secs(60);

/// Bound on one wake's whole upstream exchange. Below the relay's own wake
/// deadline, so the relay hears "unavailable" instead of timing out.
const UPSTREAM_TIMEOUT: Duration = Duration::from_secs(8);

/// Where FCM lives. Overridable for tests only.
const FCM_ORIGIN: &str = "https://fcm.googleapis.com";

/// The parts of a Google service-account key file this gateway uses.
pub struct ServiceAccount {
    project_id: String,
    client_email: String,
    token_uri: String,
    key: ring::rsa::KeyPair,
}

impl ServiceAccount {
    /// Parse the JSON key file Firebase issues. The error names the missing
    /// or unusable field and never echoes the file's contents.
    pub fn from_json(bytes: &[u8]) -> Result<Self, String> {
        let json: Value =
            serde_json::from_slice(bytes).map_err(|_| "not valid JSON".to_string())?;
        let field = |name: &str| {
            json.get(name)
                .and_then(Value::as_str)
                .filter(|value| !value.is_empty())
                .map(str::to_string)
                .ok_or(format!("missing field `{name}`"))
        };
        let pem = field("private_key")?;
        let der = PrivatePkcs8KeyDer::from_pem_slice(pem.as_bytes())
            .map_err(|_| "`private_key` is not a PKCS#8 PEM key".to_string())?;
        let key = ring::rsa::KeyPair::from_pkcs8(der.secret_pkcs8_der())
            .map_err(|_| "`private_key` is not a usable RSA key".to_string())?;
        Ok(Self {
            project_id: field("project_id")?,
            client_email: field("client_email")?,
            token_uri: field("token_uri")?,
            key,
        })
    }

    pub fn project_id(&self) -> &str {
        &self.project_id
    }

    /// A signed request for an access token, valid from `now_secs`.
    fn assertion(&self, now_secs: u64) -> Result<String, String> {
        let header = json!({ "alg": "RS256", "typ": "JWT" });
        let claims = json!({
            "iss": self.client_email,
            "scope": SCOPE,
            "aud": self.token_uri,
            "iat": now_secs,
            "exp": now_secs.saturating_add(TOKEN_LIFETIME.as_secs()),
        });
        let signing_input = format!(
            "{}.{}",
            BASE64URL_NOPAD.encode(header.to_string().as_bytes()),
            BASE64URL_NOPAD.encode(claims.to_string().as_bytes()),
        );
        let mut signature = vec![0; self.key.public().modulus_len()];
        self.key
            .sign(
                &RSA_PKCS1_SHA256,
                &SystemRandom::new(),
                signing_input.as_bytes(),
                &mut signature,
            )
            .map_err(|_| "could not sign the token request".to_string())?;
        Ok(format!(
            "{signing_input}.{}",
            BASE64URL_NOPAD.encode(&signature)
        ))
    }
}

/// Never prints the key.
impl std::fmt::Debug for ServiceAccount {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ServiceAccount")
            .field("project_id", &self.project_id)
            .finish_non_exhaustive()
    }
}

struct AccessToken {
    value: String,
    /// When to stop using it: its expiry less [`TOKEN_MARGIN`].
    stale_at: Instant,
}

pub struct FcmPush<C, W> {
    account: ServiceAccount,
    http: reqwest::Client,
    send_url: String,
    clock: C,
    wall_clock: W,
    /// Held across a refresh, so concurrent wakes buy one token, not many.
    access: tokio::sync::Mutex<Option<AccessToken>>,
}

impl<C, W> std::fmt::Debug for FcmPush<C, W> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FcmPush")
            .field("account", &self.account)
            .finish_non_exhaustive()
    }
}

impl<C: Clock, W: WallClock> FcmPush<C, W> {
    pub fn new(account: ServiceAccount, clock: C, wall_clock: W) -> Result<Self, reqwest::Error> {
        Self::with_fcm_origin(account, FCM_ORIGIN, clock, wall_clock)
    }

    /// As [`Self::new`], sending to an FCM at another origin: the seam the
    /// tests use to stand in for Google.
    pub fn with_fcm_origin(
        account: ServiceAccount,
        fcm_origin: &str,
        clock: C,
        wall_clock: W,
    ) -> Result<Self, reqwest::Error> {
        // reqwest is built without a bundled crypto provider; ring is the
        // one this binary carries. An installed default is left alone.
        let _ = rustls::crypto::ring::default_provider().install_default();
        let http = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .no_proxy()
            .build()?;
        let send_url = format!(
            "{fcm_origin}/v1/projects/{}/messages:send",
            account.project_id
        );
        Ok(Self {
            account,
            http,
            send_url,
            clock,
            wall_clock,
            access: tokio::sync::Mutex::new(None),
        })
    }

    /// A usable access token, bought if the cached one is missing or stale.
    async fn access_token(&self) -> Result<String, PushOutcome> {
        let mut access = self.access.lock().await;
        if let Some(token) = access.as_ref()
            && self.clock.now() < token.stale_at
        {
            return Ok(token.value.clone());
        }
        let assertion = self
            .account
            .assertion(self.wall_clock.now_secs())
            .map_err(PushOutcome::Rejected)?;
        let response = self
            .http
            .post(&self.account.token_uri)
            .header(
                reqwest::header::CONTENT_TYPE,
                "application/x-www-form-urlencoded",
            )
            // The assertion is base64url and dots: already form-safe.
            .body(format!(
                "grant_type=urn%3Aietf%3Aparams%3Aoauth%3Agrant-type%3Ajwt-bearer&assertion={assertion}"
            ))
            .send()
            .await
            .map_err(|e| PushOutcome::Unavailable(format!("token endpoint: {e}")))?;
        let status = response.status();
        if status.is_server_error() || status == StatusCode::TOO_MANY_REQUESTS {
            return Err(PushOutcome::Unavailable(format!(
                "token endpoint: {status}"
            )));
        }
        if !status.is_success() {
            // A refused assertion: a revoked key, or a wall clock far off.
            return Err(PushOutcome::Rejected(format!("token endpoint: {status}")));
        }
        let body: Value = response
            .bytes()
            .await
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .ok_or_else(|| PushOutcome::Unavailable("token endpoint: unreadable answer".into()))?;
        let (Some(value), Some(expires_in)) = (
            body.get("access_token").and_then(Value::as_str),
            body.get("expires_in").and_then(Value::as_u64),
        ) else {
            return Err(PushOutcome::Unavailable(
                "token endpoint: answer without a token".into(),
            ));
        };
        let usable = Duration::from_secs(expires_in).saturating_sub(TOKEN_MARGIN);
        let stale_at = self
            .clock
            .now()
            .checked_add(usable)
            .ok_or_else(|| PushOutcome::Unavailable("token endpoint: absurd expiry".into()))?;
        *access = Some(AccessToken {
            value: value.to_string(),
            stale_at,
        });
        Ok(value.to_string())
    }

    async fn send(&self, token: &FcmToken) -> PushOutcome {
        let access = match self.access_token().await {
            Ok(access) => access,
            Err(outcome) => return outcome,
        };
        // Data-only and high priority: the app is started to handle it even
        // from deep sleep, and nothing is shown that the app did not decide
        // to show. One collapse key: a phone that was offline gets a single
        // wake, not one per missed message.
        let message = json!({
            "message": {
                "token": token.as_str(),
                "data": { "zink": "wake" },
                "android": { "priority": "HIGH", "collapse_key": "zink-wake" },
            }
        });
        let response = match self
            .http
            .post(&self.send_url)
            .bearer_auth(&access)
            .header(reqwest::header::CONTENT_TYPE, "application/json")
            .body(message.to_string())
            .send()
            .await
        {
            Ok(response) => response,
            Err(e) => return PushOutcome::Unavailable(format!("fcm: {e}")),
        };
        let status = response.status();
        if status.is_success() {
            return PushOutcome::Sent;
        }
        if status == StatusCode::UNAUTHORIZED {
            // The cached token was refused; buy a fresh one for the next wake.
            *self.access.lock().await = None;
            return PushOutcome::Unavailable(format!("fcm: {status}"));
        }
        if status.is_server_error() || status == StatusCode::TOO_MANY_REQUESTS {
            return PushOutcome::Unavailable(format!("fcm: {status}"));
        }
        // "Unregistered" must come from FCM's own error code, never from the
        // status alone: a wrong project id is also a 404, and reporting that
        // as a dead token would make every relay forget every wake URL.
        let body = response.bytes().await.unwrap_or_default();
        if fcm_error_code(&body).as_deref() == Some("UNREGISTERED") {
            return PushOutcome::Unregistered;
        }
        PushOutcome::Rejected(format!("fcm: {status}{}", fcm_error_reason(&body, token)))
    }
}

/// The longest FCM error message kept for the log.
const MAX_REASON_CHARS: usize = 200;

/// FCM's own account of a refusal, for the operator's log: ` (STATUS:
/// message)`, or nothing when the body carries neither. The message is
/// Google's text about the request, so the token is cut out of it should
/// Google ever quote it back, and its length is bounded.
fn fcm_error_reason(body: &[u8], token: &FcmToken) -> String {
    let Ok(json) = serde_json::from_slice::<Value>(body) else {
        return String::new();
    };
    let field = |name: &str| {
        json.get("error")
            .and_then(|error| error.get(name))
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty())
    };
    let message = field("message").map(|message| {
        message
            .replace(token.as_str(), "<token>")
            .chars()
            .take(MAX_REASON_CHARS)
            .collect::<String>()
    });
    match (field("status"), message) {
        (Some(status), Some(message)) => format!(" ({status}: {message})"),
        (Some(status), None) => format!(" ({status})"),
        (None, Some(message)) => format!(" ({message})"),
        (None, None) => String::new(),
    }
}

/// The `errorCode` of the `FcmError` detail in an FCM v1 error body.
fn fcm_error_code(body: &[u8]) -> Option<String> {
    let json: Value = serde_json::from_slice(body).ok()?;
    json.get("error")?
        .get("details")?
        .as_array()?
        .iter()
        .find_map(|detail| detail.get("errorCode")?.as_str())
        .map(str::to_string)
}

impl<C: Clock, W: WallClock> Push for FcmPush<C, W> {
    async fn push(&self, token: &FcmToken) -> PushOutcome {
        match self.clock.timeout(UPSTREAM_TIMEOUT, self.send(token)).await {
            Ok(outcome) => outcome,
            Err(_) => PushOutcome::Unavailable("fcm: timed out".to_string()),
        }
    }
}
