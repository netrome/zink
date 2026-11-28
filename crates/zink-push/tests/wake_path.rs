//! REAL-NETWORK SMOKE (project 12, S2): the relay's own wake sender POSTs a
//! wake URL at a served gateway, which forwards it to a stand-in FCM. Pins
//! the contract between the two binaries: the relay's empty POST is what
//! the gateway accepts, and the gateway's statuses are what the relay reads.

mod common;

use std::sync::Arc;

use common::{FakeGoogle, Script, T0, TestClock, TestWallClock, unregistered_body};
use tokio::net::TcpListener;
use zink_protocol::WakeUrl;
use zink_push::fcm::FcmPush;
use zink_push::gateway::{Gateway, RateLimit};
use zink_push::http::serve;
use zink_relay::http_wake::HttpWake;
use zink_relay::wake::{Wake, WakeOutcome, WakePolicy};

#[tokio::test]
#[allow(non_snake_case)]
async fn wake_path__should_carry_a_relays_wake_through_the_gateway_to_fcm() {
    // Given: a gateway serving in front of a stand-in FCM
    let google = FakeGoogle::spawn().await;
    let clock = TestClock::new();
    let push = FcmPush::with_fcm_origin(
        google.service_account(),
        &google.origin,
        clock.clone(),
        TestWallClock::new(T0),
    )
    .unwrap();
    let gateway = Arc::new(Gateway::new(push, clock, RateLimit::default()));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let wake_url = format!("http://{}/fcm/device-token", listener.local_addr().unwrap());
    tokio::spawn(serve(listener, gateway));

    // And: a relay's wake sender, holding that URL as a device registered it
    let target = WakePolicy::Dev
        .target(&WakeUrl::new(wake_url).unwrap())
        .unwrap();
    let relay = HttpWake::new(&WakePolicy::Dev).unwrap();

    // When
    let sent = relay.wake(&target).await;

    // Then: FCM got one message for the token in the URL
    assert_eq!(sent, WakeOutcome::Sent);
    let sends = google.sends();
    assert_eq!(sends.len(), 1);
    assert!(
        sends[0].body.contains(r#""token":"device-token""#),
        "{}",
        sends[0].body
    );

    // When: FCM reports the token dead
    google.script_sends(Script::Answer(404, unregistered_body()));
    let gone = relay.wake(&target).await;

    // Then: the relay hears "gone", which is what makes it forget the URL
    assert_eq!(gone, WakeOutcome::Gone);
}
