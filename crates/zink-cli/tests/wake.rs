//! REAL-NETWORK SMOKE (project 12, S1): a device registers a wake URL, a
//! deposit for it lands, and the relay POSTs that URL. Relay, both CLIs,
//! and the HTTP wake are all live; the "gateway" is a loopback listener.

mod common;

use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::mpsc;
use std::time::Duration;

use common::{cli, key_path, spawn_relay_waking, stdout_of, temp_dir};
use zink_relay::wake::WakePolicy;

/// A loopback HTTP listener standing in for a push gateway: answers every
/// request `204` and hands its head and any body bytes to the test.
fn spawn_wake_listener() -> (String, mpsc::Receiver<String>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind wake listener");
    let url = format!("http://{}/fcm/b-token", listener.local_addr().unwrap());
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { return };
            let mut request = Vec::new();
            let mut buf = [0u8; 1024];
            while !request.windows(4).any(|w| w == b"\r\n\r\n") {
                match stream.read(&mut buf) {
                    Ok(n) if n > 0 => request.extend_from_slice(&buf[..n]),
                    _ => break,
                }
            }
            let _ = stream.write_all(b"HTTP/1.1 204 No Content\r\ncontent-length: 0\r\n\r\n");
            if tx
                .send(String::from_utf8_lossy(&request).into_owned())
                .is_err()
            {
                return;
            }
        }
    });
    (url, rx)
}

// Multi-threaded runtime: the blocking `Command::output` calls must not
// starve the in-process relay's tasks.
#[tokio::test(flavor = "multi_thread")]
#[allow(non_snake_case)]
async fn wake__should_post_the_registered_url_when_a_deposit_lands_for_an_absent_device() {
    // Given: a relay that honours local wake URLs, and B registered with one
    let (_router, dial) = spawn_relay_waking(
        iroh::SecretKey::generate(),
        0,
        WakePolicy::Dev,
        Duration::ZERO,
    )
    .await;
    let (wake_url, wakes) = spawn_wake_listener();
    let dir = temp_dir("wake");
    let key_a = key_path(&dir, "a.key");
    let key_b = key_path(&dir, "b.key");
    cli(&["keygen", &key_a]);
    let pubkey_b = stdout_of(&cli(&["keygen", &key_b]));
    let registered = stdout_of(&cli(&[
        "recv",
        "--key",
        &key_b,
        "--relay",
        &dial,
        "--wake-url",
        &wake_url,
    ]));
    assert_eq!(registered, "no new messages");

    // When: A deposits for B, who is not connected
    let to_b = format!("{pubkey_b}@{dial}");
    let sent = stdout_of(&cli(&["send", "--key", &key_a, "--to", &to_b, "wake up"]));
    assert!(sent.starts_with("sent "), "got: {sent}");

    // Then: the relay POSTs B's wake URL, with nothing in it
    let request = wakes
        .recv_timeout(Duration::from_secs(10))
        .expect("wake POST within the deadline");
    let lowered = request.to_ascii_lowercase();
    assert!(
        lowered.starts_with("post /fcm/b-token http/1.1\r\n"),
        "{request}"
    );
    assert!(lowered.contains("\r\ncontent-length: 0\r\n"), "{request}");
    assert!(lowered.ends_with("\r\n\r\n"), "{request}");
    assert!(!request.contains("wake up"), "{request}");

    // And: the message is still B's to fetch
    let received = stdout_of(&cli(&[
        "recv",
        "--key",
        &key_b,
        "--relay",
        &dial,
        "--wake-url",
        &wake_url,
    ]));
    assert!(received.contains("wake up"), "got: {received}");

    std::fs::remove_dir_all(&dir).expect("clean up temp dir");
}
