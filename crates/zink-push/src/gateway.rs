//! The gateway domain: one wake request in, one reply out. Knows nothing of
//! hyper or FCM; the edge hands it the request's shape and the `Push` port
//! does the sending.

use std::collections::HashMap;
use std::future::Future;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use crate::clock::Clock;

/// The longest push token accepted. Firebase promises no size; this only
/// keeps a hostile path small.
pub const MAX_TOKEN_BYTES: usize = 4096;

/// An FCM registration token, as it arrived in a wake URL's path.
///
/// Parsed, not trusted: non-empty, bounded, and limited to URL-unreserved
/// characters and `:` (the alphabet tokens are issued in), so a token can be
/// placed in a JSON string or a log-safe context without escaping surprises.
/// Whether it names a real install is for FCM to say.
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct FcmToken(String);

impl FcmToken {
    pub fn parse(token: &str) -> Option<Self> {
        let allowed =
            |c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '~' | ':');
        (!token.is_empty() && token.len() <= MAX_TOKEN_BYTES && token.chars().all(allowed))
            .then(|| Self(token.to_string()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Redacted: a token is a capability to wake a device.
impl std::fmt::Debug for FcmToken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "FcmToken({} bytes)", self.0.len())
    }
}

/// What the push service made of one wake.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PushOutcome {
    Sent,
    /// The push service says this token will never work again.
    Unregistered,
    /// The push service refused the request as this gateway made it: bad
    /// credentials, wrong project, a malformed message. Not the token's
    /// fault, and not transient.
    Rejected(String),
    /// The push service could not be reached or asked to be retried later.
    Unavailable(String),
}

/// The port: send one content-free wake to a token.
pub trait Push: Send + Sync + 'static {
    fn push(&self, token: &FcmToken) -> impl Future<Output = PushOutcome> + Send;
}

/// What the edge saw of a request: enough to decide, nothing more.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WakeRequest<'a> {
    pub is_post: bool,
    pub path: &'a str,
    pub has_body: bool,
}

/// The gateway's answer, as the relay's wake sender reads it: any 2xx is
/// "sent", `410` makes the relay forget the wake URL, everything else is a
/// failure it logs and does not retry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reply {
    /// The push service accepted the wake.
    Woken,
    /// The token is dead; the caller should forget this URL.
    Gone,
    /// The request carried a body. Wakes are empty by contract.
    BodyRefused,
    NotFound,
    MethodNotAllowed,
    RateLimited,
    /// The push service refused this gateway's request.
    UpstreamRejected,
    /// The push service is unreachable or busy.
    UpstreamUnavailable,
}

impl Reply {
    pub fn status(self) -> u16 {
        match self {
            Self::Woken => 204,
            Self::Gone => 410,
            Self::BodyRefused => 400,
            Self::NotFound => 404,
            Self::MethodNotAllowed => 405,
            Self::RateLimited => 429,
            Self::UpstreamRejected => 502,
            Self::UpstreamUnavailable => 503,
        }
    }
}

/// How many wakes one token may receive per window. The only abuse control:
/// a wake URL is a bearer capability, and this bounds what a holder (or a
/// relay in a loop) can make the gateway send.
#[derive(Debug, Clone, Copy)]
pub struct RateLimit {
    pub max: u32,
    pub per: Duration,
}

impl Default for RateLimit {
    fn default() -> Self {
        Self {
            max: 30,
            per: Duration::from_secs(60),
        }
    }
}

/// Tokens tracked for rate limiting before the table is pruned. Bounds the
/// one piece of memory a stranger can grow.
const MAX_TRACKED_TOKENS: usize = 10_000;

pub struct Gateway<P, C> {
    push: P,
    clock: C,
    limit: RateLimit,
    /// Per token: when its current window began, and the wakes in it.
    /// In-memory only; a restart forgets it.
    windows: Mutex<HashMap<FcmToken, (Instant, u32)>>,
}

impl<P, C> std::fmt::Debug for Gateway<P, C> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Gateway")
            .field("limit", &self.limit)
            .finish_non_exhaustive()
    }
}

impl<P: Push, C: Clock> Gateway<P, C> {
    pub fn new(push: P, clock: C, limit: RateLimit) -> Self {
        Self {
            push,
            clock,
            limit,
            windows: Mutex::default(),
        }
    }

    pub async fn handle(&self, request: WakeRequest<'_>) -> Reply {
        let Some(token) = request.path.strip_prefix("/fcm/").and_then(FcmToken::parse) else {
            return Reply::NotFound;
        };
        if !request.is_post {
            return Reply::MethodNotAllowed;
        }
        if request.has_body {
            return Reply::BodyRefused;
        }
        if !self.admit(&token) {
            return Reply::RateLimited;
        }
        match self.push.push(&token).await {
            PushOutcome::Sent => Reply::Woken,
            PushOutcome::Unregistered => Reply::Gone,
            PushOutcome::Rejected(error) => {
                tracing::error!(error, "push service rejected the gateway's request");
                Reply::UpstreamRejected
            }
            PushOutcome::Unavailable(error) => {
                tracing::warn!(error, "push service unavailable");
                Reply::UpstreamUnavailable
            }
        }
    }

    /// Count this wake against the token's window; false if it is over.
    fn admit(&self, token: &FcmToken) -> bool {
        let now = self.clock.now();
        let per = self.limit.per;
        let mut windows = self.windows.lock().expect("rate-limit lock");
        if windows.len() >= MAX_TRACKED_TOKENS && !windows.contains_key(token) {
            windows.retain(|_, (started, _)| now.duration_since(*started) < per);
            if windows.len() >= MAX_TRACKED_TOKENS {
                // Every tracked token is inside its window: more distinct
                // tokens than the table holds in one window. Start over
                // rather than grow; briefly forgetting counts is the cost.
                windows.clear();
            }
        }
        let (started, count) = windows.entry(token.clone()).or_insert((now, 0));
        if now.duration_since(*started) >= per {
            (*started, *count) = (now, 0);
        }
        if *count >= self.limit.max {
            return false;
        }
        *count += 1;
        true
    }
}
