//! Doubles shared by the gateway's tests: one per port, plus an in-process
//! stand-in for Google (its token endpoint and FCM).
//!
//! Each test file uses its own subset.
#![allow(dead_code)]

use std::convert::Infallible;
use std::future::Future;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use http_body_util::{BodyExt, Full};
use hyper::body::{Bytes, Incoming};
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper::{Request, Response, StatusCode};
use hyper_util::rt::TokioIo;
use tokio::net::TcpListener;
use tokio::sync::watch;
use zink_push::clock::{Clock, WallClock};
use zink_push::fcm::ServiceAccount;
use zink_push::gateway::{FcmToken, Push, PushOutcome};

/// The wall time the tests run at (unix seconds).
pub const T0: u64 = 1_800_000_000;

/// A hand-driven monotonic clock: `now` moves only on `advance`, and a
/// `sleep` resolves when an `advance` crosses its deadline. Clones share
/// one timeline.
#[derive(Clone)]
pub struct TestClock(Arc<watch::Sender<Instant>>);

impl TestClock {
    pub fn new() -> Self {
        Self(Arc::new(watch::channel(Instant::now()).0))
    }

    pub fn advance(&self, by: Duration) {
        self.0.send_modify(|now| *now += by);
    }
}

impl Clock for TestClock {
    fn now(&self) -> Instant {
        *self.0.borrow()
    }

    fn sleep(&self, dur: Duration) -> impl Future<Output = ()> + Send {
        let mut now = self.0.subscribe();
        let deadline = *now.borrow() + dur;
        async move {
            while *now.borrow_and_update() < deadline {
                if now.changed().await.is_err() {
                    std::future::pending::<()>().await;
                }
            }
        }
    }
}

/// A settable wall clock (unix seconds). Clones share the value.
#[derive(Clone)]
pub struct TestWallClock(Arc<Mutex<u64>>);

impl TestWallClock {
    pub fn new(now_secs: u64) -> Self {
        Self(Arc::new(Mutex::new(now_secs)))
    }

    pub fn set_secs(&self, now_secs: u64) {
        *self.0.lock().unwrap() = now_secs;
    }
}

impl WallClock for TestWallClock {
    fn now_secs(&self) -> u64 {
        *self.0.lock().unwrap()
    }
}

/// Records every pushed token and answers with a scripted outcome.
#[derive(Clone)]
pub struct RecordingPush {
    pushed: Arc<Mutex<Vec<String>>>,
    outcome: Arc<Mutex<PushOutcome>>,
}

impl RecordingPush {
    pub fn new() -> Self {
        Self {
            pushed: Arc::default(),
            outcome: Arc::new(Mutex::new(PushOutcome::Sent)),
        }
    }

    pub fn answer(&self, outcome: PushOutcome) {
        *self.outcome.lock().unwrap() = outcome;
    }

    pub fn pushed(&self) -> Vec<String> {
        self.pushed.lock().unwrap().clone()
    }
}

impl Push for RecordingPush {
    async fn push(&self, token: &FcmToken) -> PushOutcome {
        self.pushed.lock().unwrap().push(token.as_str().to_string());
        self.outcome.lock().unwrap().clone()
    }
}

/// One request as the fake Google received it.
#[derive(Debug, Clone)]
pub struct Seen {
    pub path: String,
    pub authorization: Option<String>,
    pub content_type: Option<String>,
    pub body: String,
}

/// What the fake answers a request with.
#[derive(Debug, Clone)]
pub enum Script {
    Answer(u16, String),
    /// Accept the request and never answer.
    Hang,
}

struct State {
    token_requests: Vec<Seen>,
    sends: Vec<Seen>,
    token_script: Option<Script>,
    send_script: Script,
}

/// An in-process stand-in for Google: `/token` issues `access-1`,
/// `access-2`, … (an hour each); everything else is the FCM send endpoint,
/// answering `200` until scripted otherwise.
#[derive(Clone)]
pub struct FakeGoogle {
    pub origin: String,
    state: Arc<Mutex<State>>,
}

impl FakeGoogle {
    pub async fn spawn() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let state = Arc::new(Mutex::new(State {
            token_requests: Vec::new(),
            sends: Vec::new(),
            token_script: None,
            send_script: Script::Answer(200, r#"{"name":"projects/x/messages/1"}"#.to_string()),
        }));
        let served = state.clone();
        tokio::spawn(async move {
            loop {
                let (stream, _) = listener.accept().await.unwrap();
                let state = served.clone();
                tokio::spawn(async move {
                    let service = service_fn(move |request| respond(state.clone(), request));
                    let _ = http1::Builder::new()
                        .serve_connection(TokioIo::new(stream), service)
                        .await;
                });
            }
        });
        Self { origin, state }
    }

    /// The test fixture's service account, pointed at this fake.
    pub fn service_account(&self) -> ServiceAccount {
        let fixture = include_str!("../fixtures/service-account.json")
            .replace("TOKEN_URI_SET_BY_THE_TEST", &self.token_uri());
        ServiceAccount::from_json(fixture.as_bytes()).unwrap()
    }

    pub fn token_uri(&self) -> String {
        format!("{}/token", self.origin)
    }

    pub fn script_sends(&self, script: Script) {
        self.state.lock().unwrap().send_script = script;
    }

    pub fn script_token_endpoint(&self, script: Script) {
        self.state.lock().unwrap().token_script = Some(script);
    }

    pub fn token_requests(&self) -> Vec<Seen> {
        self.state.lock().unwrap().token_requests.clone()
    }

    pub fn sends(&self) -> Vec<Seen> {
        self.state.lock().unwrap().sends.clone()
    }
}

async fn respond(
    state: Arc<Mutex<State>>,
    request: Request<Incoming>,
) -> Result<Response<Full<Bytes>>, Infallible> {
    let header = |name: &str| {
        request
            .headers()
            .get(name)
            .and_then(|value| value.to_str().ok())
            .map(str::to_string)
    };
    let mut seen = Seen {
        path: request.uri().path().to_string(),
        authorization: header("authorization"),
        content_type: header("content-type"),
        body: String::new(),
    };
    let body = request.into_body().collect().await.unwrap().to_bytes();
    seen.body = String::from_utf8_lossy(&body).into_owned();
    let script = {
        let mut state = state.lock().unwrap();
        if seen.path == "/token" {
            state.token_requests.push(seen);
            let issued = state.token_requests.len();
            state.token_script.clone().unwrap_or_else(|| {
                Script::Answer(
                    200,
                    format!(
                        r#"{{"access_token":"access-{issued}","expires_in":3600,"token_type":"Bearer"}}"#
                    ),
                )
            })
        } else {
            state.sends.push(seen);
            state.send_script.clone()
        }
    };
    match script {
        Script::Answer(status, body) => {
            let mut response = Response::new(Full::new(Bytes::from(body)));
            *response.status_mut() = StatusCode::from_u16(status).unwrap();
            Ok(response)
        }
        Script::Hang => std::future::pending().await,
    }
}

/// FCM's v1 error body for a token that is no longer registered.
pub fn unregistered_body() -> String {
    r#"{"error":{"code":404,"message":"Requested entity was not found.","status":"NOT_FOUND","details":[{"@type":"type.googleapis.com/google.firebase.fcm.v1.FcmError","errorCode":"UNREGISTERED"}]}}"#.to_string()
}
