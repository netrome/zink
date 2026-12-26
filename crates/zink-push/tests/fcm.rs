//! The FCM adapter against an in-process stand-in for Google: what it
//! signs, what it sends, and how it reads each answer.

mod common;

use std::time::Duration;

use common::{FakeGoogle, Script, T0, TestClock, TestWallClock, unregistered_body};
use data_encoding::BASE64URL_NOPAD;
use ring::signature::{RSA_PKCS1_2048_8192_SHA256, UnparsedPublicKey};
use rustls::pki_types::PrivatePkcs8KeyDer;
use rustls::pki_types::pem::PemObject;
use serde_json::{Value, json};
use zink_push::fcm::{FcmPush, ServiceAccount};
use zink_push::gateway::{FcmToken, Push, PushOutcome};

struct Rig {
    google: FakeGoogle,
    push: FcmPush<TestClock, TestWallClock>,
    clock: TestClock,
}

async fn rig() -> Rig {
    let google = FakeGoogle::spawn().await;
    let clock = TestClock::new();
    let push = FcmPush::with_fcm_origin(
        google.service_account(),
        &google.origin,
        clock.clone(),
        TestWallClock::new(T0),
    )
    .unwrap();
    Rig {
        google,
        push,
        clock,
    }
}

fn token() -> FcmToken {
    FcmToken::parse("device-token").unwrap()
}

/// The fixture key's public half, as the DER `ring` verifies against.
fn fixture_public_key() -> Vec<u8> {
    let fixture: Value =
        serde_json::from_str(include_str!("fixtures/service-account.json")).unwrap();
    let pem = fixture["private_key"].as_str().unwrap();
    let der = PrivatePkcs8KeyDer::from_pem_slice(pem.as_bytes()).unwrap();
    let key = ring::rsa::KeyPair::from_pkcs8(der.secret_pkcs8_der()).unwrap();
    key.public().as_ref().to_vec()
}

#[tokio::test]
#[allow(non_snake_case)]
async fn push__should_buy_an_access_token_with_an_assertion_the_service_account_signed() {
    // Given
    let rig = rig().await;

    // When
    rig.push.push(&token()).await;

    // Then: one form-encoded JWT-bearer grant
    let requests = rig.google.token_requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(
        requests[0].content_type.as_deref(),
        Some("application/x-www-form-urlencoded")
    );
    let assertion = requests[0]
        .body
        .strip_prefix("grant_type=urn%3Aietf%3Aparams%3Aoauth%3Agrant-type%3Ajwt-bearer&assertion=")
        .expect("a jwt-bearer grant");

    // And: its claims name the account, the FCM scope, and an hour from now
    let parts: Vec<&str> = assertion.split('.').collect();
    assert_eq!(parts.len(), 3);
    let decode = |part: &str| -> Value {
        serde_json::from_slice(&BASE64URL_NOPAD.decode(part.as_bytes()).unwrap()).unwrap()
    };
    assert_eq!(decode(parts[0]), json!({ "alg": "RS256", "typ": "JWT" }));
    assert_eq!(
        decode(parts[1]),
        json!({
            "iss": "fixture@zink-test-fixture.iam.gserviceaccount.com",
            "scope": "https://www.googleapis.com/auth/firebase.messaging",
            "aud": rig.google.token_uri(),
            "iat": T0,
            "exp": T0 + 3600,
        })
    );

    // And: the signature is the service-account key's
    let signed = format!("{}.{}", parts[0], parts[1]);
    let signature = BASE64URL_NOPAD.decode(parts[2].as_bytes()).unwrap();
    UnparsedPublicKey::new(&RSA_PKCS1_2048_8192_SHA256, fixture_public_key())
        .verify(signed.as_bytes(), &signature)
        .expect("signature verifies");
}

#[tokio::test]
#[allow(non_snake_case)]
async fn push__should_send_a_fixed_data_only_message_to_the_token() {
    // Given
    let rig = rig().await;

    // When
    let outcome = rig.push.push(&token()).await;

    // Then
    assert_eq!(outcome, PushOutcome::Sent);
    let sends = rig.google.sends();
    assert_eq!(sends.len(), 1);
    assert_eq!(
        sends[0].path,
        "/v1/projects/zink-test-fixture/messages:send"
    );
    assert_eq!(sends[0].authorization.as_deref(), Some("Bearer access-1"));
    assert_eq!(sends[0].content_type.as_deref(), Some("application/json"));
    assert_eq!(
        serde_json::from_str::<Value>(&sends[0].body).unwrap(),
        json!({
            "message": {
                "token": "device-token",
                "data": { "zink": "wake" },
                "android": { "priority": "HIGH", "collapse_key": "zink-wake" },
            }
        })
    );
}

#[tokio::test]
#[allow(non_snake_case)]
async fn push__should_reuse_the_access_token_until_shortly_before_it_expires() {
    // Given: a token bought for an hour
    let rig = rig().await;
    rig.push.push(&token()).await;

    // When: just inside the margin before expiry
    rig.clock.advance(Duration::from_secs(3600 - 61));
    rig.push.push(&token()).await;

    // Then: still the first token
    assert_eq!(rig.google.token_requests().len(), 1);

    // When: the margin is reached
    rig.clock.advance(Duration::from_secs(1));
    rig.push.push(&token()).await;

    // Then: a second one was bought and used
    assert_eq!(rig.google.token_requests().len(), 2);
    assert_eq!(
        rig.google.sends()[2].authorization.as_deref(),
        Some("Bearer access-2")
    );
}

#[tokio::test]
#[allow(non_snake_case)]
async fn push__should_report_unregistered_only_on_fcms_own_error_code() {
    // Given
    let rig = rig().await;

    // When: FCM says the token is unregistered
    rig.google
        .script_sends(Script::Answer(404, unregistered_body()));
    let dead_token = rig.push.push(&token()).await;

    // And when: a 404 without that code (a wrong project id looks like this)
    rig.google.script_sends(Script::Answer(
        404,
        r#"{"error":{"code":404,"status":"NOT_FOUND"}}"#.to_string(),
    ));
    let wrong_project = rig.push.push(&token()).await;

    // Then
    assert_eq!(dead_token, PushOutcome::Unregistered);
    assert!(
        matches!(wrong_project, PushOutcome::Rejected(_)),
        "{wrong_project:?}"
    );
}

#[tokio::test]
#[allow(non_snake_case)]
async fn push__should_tell_a_refusal_from_an_outage() {
    let rig = rig().await;
    for (status, rejected) in [
        (400, true),
        (403, true),
        (429, false),
        (500, false),
        (503, false),
    ] {
        rig.google
            .script_sends(Script::Answer(status, "{}".to_string()));
        let outcome = rig.push.push(&token()).await;
        match outcome {
            PushOutcome::Rejected(_) => assert!(rejected, "{status}"),
            PushOutcome::Unavailable(_) => assert!(!rejected, "{status}"),
            other => panic!("{status}: {other:?}"),
        }
    }
}

#[tokio::test]
#[allow(non_snake_case)]
async fn push__should_report_fcms_reason_for_a_refusal_without_the_token() {
    // Given: FCM refuses the message and quotes the token back
    let rig = rig().await;
    rig.google.script_sends(Script::Answer(
        400,
        r#"{"error":{"code":400,"message":"device-token is not a valid FCM registration token","status":"INVALID_ARGUMENT"}}"#.to_string(),
    ));

    // When
    let outcome = rig.push.push(&token()).await;

    // Then
    assert_eq!(
        outcome,
        PushOutcome::Rejected(
            "fcm: 400 Bad Request (INVALID_ARGUMENT: <token> is not a valid FCM registration token)"
                .to_string()
        )
    );
}

#[tokio::test]
#[allow(non_snake_case)]
async fn push__should_buy_a_fresh_access_token_after_fcm_refuses_the_cached_one() {
    // Given: FCM refuses the first access token
    let rig = rig().await;
    rig.google
        .script_sends(Script::Answer(401, "{}".to_string()));
    let refused = rig.push.push(&token()).await;
    assert!(
        matches!(refused, PushOutcome::Unavailable(_)),
        "{refused:?}"
    );

    // When
    rig.google
        .script_sends(Script::Answer(200, "{}".to_string()));
    let outcome = rig.push.push(&token()).await;

    // Then
    assert_eq!(outcome, PushOutcome::Sent);
    assert_eq!(rig.google.token_requests().len(), 2);
}

#[tokio::test]
#[allow(non_snake_case)]
async fn push__should_report_a_refused_assertion_as_rejected_and_send_nothing() {
    // Given: Google refuses the service account (revoked key, skewed clock)
    let rig = rig().await;
    rig.google.script_token_endpoint(Script::Answer(
        400,
        r#"{"error":"invalid_grant"}"#.to_string(),
    ));

    // When
    let outcome = rig.push.push(&token()).await;

    // Then
    assert!(matches!(outcome, PushOutcome::Rejected(_)), "{outcome:?}");
    assert!(rig.google.sends().is_empty());
}

#[tokio::test]
#[allow(non_snake_case)]
async fn push__should_give_up_as_unavailable_when_fcm_never_answers() {
    // Given
    let rig = rig().await;
    rig.google.script_sends(Script::Hang);

    // When: the deadline passes while the send hangs
    let token = token();
    let push = rig.push.push(&token);
    let mut push = std::pin::pin!(push);
    let outcome = loop {
        tokio::select! {
            biased;
            outcome = &mut push => break outcome,
            () = tokio::task::yield_now() => rig.clock.advance(Duration::from_secs(8)),
        }
    };

    // Then
    assert_eq!(
        outcome,
        PushOutcome::Unavailable("fcm: timed out".to_string())
    );
}

#[test]
#[allow(non_snake_case)]
fn from_json__should_name_what_is_wrong_without_echoing_the_file() {
    let fixture = include_str!("fixtures/service-account.json");
    let without = |field: &str| {
        let mut json: Value = serde_json::from_str(fixture).unwrap();
        json.as_object_mut().unwrap().remove(field);
        json.to_string()
    };

    // Given / When / Then: each broken file, and the error it gets
    for (file, error) in [
        ("not json".to_string(), "not valid JSON"),
        (without("project_id"), "missing field `project_id`"),
        (without("client_email"), "missing field `client_email`"),
        (without("token_uri"), "missing field `token_uri`"),
        (without("private_key"), "missing field `private_key`"),
        (
            fixture.replace("-----BEGIN PRIVATE KEY-----", "-----BEGIN NOTHING-----"),
            "`private_key` is not a PKCS#8 PEM key",
        ),
    ] {
        let Err(message) = ServiceAccount::from_json(file.as_bytes()) else {
            panic!("accepted a file that should fail with: {error}");
        };
        assert_eq!(message, error);
    }
}
