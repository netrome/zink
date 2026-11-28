//! The gateway domain on doubles: which requests become a push, and what
//! each push outcome tells the caller.

mod common;

use std::time::Duration;

use common::{RecordingPush, TestClock};
use zink_push::gateway::{Gateway, PushOutcome, RateLimit, Reply, WakeRequest};

struct Rig {
    gateway: Gateway<RecordingPush, TestClock>,
    push: RecordingPush,
    clock: TestClock,
}

fn rig_with(limit: RateLimit) -> Rig {
    let push = RecordingPush::new();
    let clock = TestClock::new();
    Rig {
        gateway: Gateway::new(push.clone(), clock.clone(), limit),
        push,
        clock,
    }
}

fn rig() -> Rig {
    rig_with(RateLimit::default())
}

fn wake(path: &str) -> WakeRequest<'_> {
    WakeRequest {
        is_post: true,
        path,
        has_body: false,
    }
}

#[tokio::test]
#[allow(non_snake_case)]
async fn handle__should_push_the_token_from_the_path() {
    // Given
    let rig = rig();

    // When
    let reply = rig.gateway.handle(wake("/fcm/fX1-_a:APA91b.tok~en")).await;

    // Then
    assert_eq!(reply, Reply::Woken);
    assert_eq!(reply.status(), 204);
    assert_eq!(rig.push.pushed(), ["fX1-_a:APA91b.tok~en"]);
}

#[tokio::test]
#[allow(non_snake_case)]
async fn handle__should_refuse_a_request_with_a_body_without_pushing() {
    // Given
    let rig = rig();

    // When
    let reply = rig
        .gateway
        .handle(WakeRequest {
            has_body: true,
            ..wake("/fcm/token")
        })
        .await;

    // Then
    assert_eq!(reply, Reply::BodyRefused);
    assert_eq!(reply.status(), 400);
    assert!(rig.push.pushed().is_empty());
}

#[tokio::test]
#[allow(non_snake_case)]
async fn handle__should_not_push_for_paths_that_are_not_a_token() {
    let rig = rig();
    let too_long = format!("/fcm/{}", "a".repeat(4097));
    for path in [
        "/",
        "/fcm",
        "/fcm/",
        "/apns/token",
        "/fcm/a/b",
        "/fcm/a%2Fb",
        "/fcm/a b",
        "/fcm/a\"b",
        "/fcm/tök",
        too_long.as_str(),
    ] {
        assert_eq!(
            rig.gateway.handle(wake(path)).await,
            Reply::NotFound,
            "{path}"
        );
    }
    assert!(rig.push.pushed().is_empty());
}

#[tokio::test]
#[allow(non_snake_case)]
async fn handle__should_refuse_other_methods() {
    // Given
    let rig = rig();

    // When
    let reply = rig
        .gateway
        .handle(WakeRequest {
            is_post: false,
            ..wake("/fcm/token")
        })
        .await;

    // Then
    assert_eq!(reply.status(), 405);
    assert!(rig.push.pushed().is_empty());
}

#[tokio::test]
#[allow(non_snake_case)]
async fn handle__should_report_each_push_outcome_with_its_own_status() {
    let rig = rig();
    for (outcome, status) in [
        (PushOutcome::Sent, 204),
        (PushOutcome::Unregistered, 410),
        (PushOutcome::Rejected("bad credentials".into()), 502),
        (PushOutcome::Unavailable("try later".into()), 503),
    ] {
        rig.push.answer(outcome.clone());
        let reply = rig.gateway.handle(wake("/fcm/token")).await;
        assert_eq!(reply.status(), status, "{outcome:?}");
    }
}

#[tokio::test]
#[allow(non_snake_case)]
async fn handle__should_rate_limit_one_token_without_touching_another() {
    // Given: two wakes per minute
    let rig = rig_with(RateLimit {
        max: 2,
        per: Duration::from_secs(60),
    });
    rig.gateway.handle(wake("/fcm/busy")).await;
    rig.gateway.handle(wake("/fcm/busy")).await;

    // When
    let third = rig.gateway.handle(wake("/fcm/busy")).await;
    let other = rig.gateway.handle(wake("/fcm/quiet")).await;

    // Then
    assert_eq!(third, Reply::RateLimited);
    assert_eq!(third.status(), 429);
    assert_eq!(other, Reply::Woken);
    assert_eq!(rig.push.pushed(), ["busy", "busy", "quiet"]);
}

#[tokio::test]
#[allow(non_snake_case)]
async fn handle__should_admit_a_token_again_once_its_window_has_passed() {
    // Given: a token at its limit
    let rig = rig_with(RateLimit {
        max: 1,
        per: Duration::from_secs(60),
    });
    rig.gateway.handle(wake("/fcm/token")).await;
    rig.clock.advance(Duration::from_secs(59));
    assert_eq!(
        rig.gateway.handle(wake("/fcm/token")).await,
        Reply::RateLimited
    );

    // When
    rig.clock.advance(Duration::from_secs(1));

    // Then
    assert_eq!(rig.gateway.handle(wake("/fcm/token")).await, Reply::Woken);
}
