//! The HTTP edge over real loopback sockets: the gateway as a relay's wake
//! sender, or a stranger, reaches it.

mod common;

use std::sync::Arc;

use common::{RecordingPush, TestClock};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use zink_push::gateway::{Gateway, RateLimit};
use zink_push::http::serve;

/// A served gateway on loopback: its address, and the push double behind it.
async fn spawn_gateway() -> (std::net::SocketAddr, RecordingPush) {
    let push = RecordingPush::new();
    let gateway = Arc::new(Gateway::new(
        push.clone(),
        TestClock::new(),
        RateLimit::default(),
    ));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(serve(listener, gateway));
    (addr, push)
}

/// Send raw request bytes; the response's status line.
async fn status_of(addr: std::net::SocketAddr, request: &str) -> String {
    let mut stream = TcpStream::connect(addr).await.unwrap();
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut response = String::new();
    stream.read_to_string(&mut response).await.unwrap();
    response.lines().next().unwrap_or_default().to_string()
}

#[tokio::test]
#[allow(non_snake_case)]
async fn serve__should_answer_204_to_an_empty_post_and_push_its_token() {
    // Given
    let (addr, push) = spawn_gateway().await;

    // When
    let status = status_of(
        addr,
        "POST /fcm/device-token HTTP/1.1\r\nhost: push\r\ncontent-length: 0\r\nconnection: close\r\n\r\n",
    )
    .await;

    // Then
    assert_eq!(status, "HTTP/1.1 204 No Content");
    assert_eq!(push.pushed(), ["device-token"]);
}

#[tokio::test]
#[allow(non_snake_case)]
async fn serve__should_refuse_a_body_however_it_is_framed() {
    let (addr, push) = spawn_gateway().await;
    for request in [
        // Given: a body with a declared length
        "POST /fcm/device-token HTTP/1.1\r\nhost: push\r\ncontent-length: 5\r\nconnection: close\r\n\r\nhello",
        // Given: a chunked body, which declares none
        "POST /fcm/device-token HTTP/1.1\r\nhost: push\r\ntransfer-encoding: chunked\r\nconnection: close\r\n\r\n5\r\nhello\r\n0\r\n\r\n",
        // Given: a body far past what the gateway reads
        &format!(
            "POST /fcm/device-token HTTP/1.1\r\nhost: push\r\ncontent-length: 4096\r\nconnection: close\r\n\r\n{}",
            "x".repeat(4096)
        ),
    ] {
        // When / Then
        assert_eq!(status_of(addr, request).await, "HTTP/1.1 400 Bad Request");
    }
    assert!(push.pushed().is_empty());
}

#[tokio::test]
#[allow(non_snake_case)]
async fn serve__should_refuse_a_get_without_pushing() {
    // Given
    let (addr, push) = spawn_gateway().await;

    // When
    let status = status_of(
        addr,
        "GET /fcm/device-token HTTP/1.1\r\nhost: push\r\nconnection: close\r\n\r\n",
    )
    .await;

    // Then
    assert_eq!(status, "HTTP/1.1 405 Method Not Allowed");
    assert!(push.pushed().is_empty());
}
