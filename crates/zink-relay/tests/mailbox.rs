//! End-to-end over real iroh connections: one endpoint deposits, another
//! fetches — the A4 done-criterion.

use iroh::endpoint::{Connection, presets};
use iroh::{Endpoint, EndpointAddr, SecretKey};
use zink_protocol::{
    DeviceKey, KeyCommitment, MAILBOX_ALPN, MAX_RESPONSE_BYTES, MailboxOp, MailboxRequest,
    MailboxResponse, MailboxResult, MessageCore, MessageEnvelope, Versioned,
};
use zink_relay::clock::{Clock, SystemClock};
use zink_relay::mailbox::MailboxService;
use zink_relay::net::{home_on_embedded_relay, spawn_relay_router};
use zink_relay::store::InMemoryStore;

async fn spawn_relay() -> (iroh::protocol::Router, EndpointAddr) {
    let endpoint = Endpoint::builder(presets::Minimal)
        .bind()
        .await
        .expect("bind relay endpoint");
    let addr = endpoint.addr();
    let blob_store = iroh_blobs::store::mem::MemStore::new();
    let router = spawn_relay_router(
        endpoint,
        MailboxService::new(InMemoryStore::new()),
        &blob_store,
        SystemClock,
        SystemClock,
    );
    (router, addr)
}

/// A client endpoint whose iroh key matches `DeviceKey::from_seed([seed; 32])` —
/// both derive the same Ed25519 key from the seed. The endpoint is returned
/// alongside the connection: dropping it kills the connection.
async fn client(seed: u8, relay: &EndpointAddr) -> (Endpoint, Connection) {
    let endpoint = Endpoint::builder(presets::Minimal)
        .secret_key(SecretKey::from_bytes(&[seed; 32]))
        .bind()
        .await
        .expect("bind client endpoint");
    let connection = endpoint
        .connect(relay.clone(), MAILBOX_ALPN)
        .await
        .expect("connect to relay");
    (endpoint, connection)
}

async fn request(connection: &Connection, op: MailboxOp) -> MailboxResult {
    let (mut send, mut recv) = connection.open_bi().await.expect("open stream");
    send.write_all(&MailboxRequest::new(op).to_bytes())
        .await
        .expect("send request");
    send.finish().expect("finish stream");
    let bytes = recv
        .read_to_end(MAX_RESPONSE_BYTES)
        .await
        .expect("read response");
    MailboxResponse::try_from_bytes(&bytes)
        .expect("decode response")
        .result
}

fn envelope_from_1_to_2() -> MessageEnvelope {
    let sender = DeviceKey::from_seed([1; 32]);
    let core = MessageCore {
        version: MessageCore::CURRENT,
        conversation: None,
        parents: vec![],
        recipients: vec![DeviceKey::from_seed([2; 32]).public()],
        sender: sender.public(),
        seq: 0,
        logical: 0,
        timestamp_ms: 1_700_000_000_000,
        body: vec![0xC1, 0x9E, 0x27],
        key_commit: KeyCommitment([0; 32]),
        blob_refs: vec![],
    };
    MessageEnvelope::new(core, &sender)
}

#[tokio::test]
#[allow(non_snake_case)]
async fn mailbox__should_deliver_a_deposit_from_one_endpoint_to_another() {
    // Given: a relay, and recipient B registered
    let (_router, relay_addr) = spawn_relay().await;
    let (_b_endpoint, b) = client(2, &relay_addr).await;
    assert_eq!(
        request(&b, MailboxOp::Register).await,
        MailboxResult::Registered
    );

    // When: A deposits an envelope addressed to B
    let (_a_endpoint, a) = client(1, &relay_addr).await;
    let envelope = envelope_from_1_to_2();
    let deposited = request(
        &a,
        MailboxOp::Deposit {
            envelope: Box::new(envelope.clone()),
        },
    )
    .await;
    assert_eq!(deposited, MailboxResult::Deposited { id: envelope.id() });

    // Then: B fetches it, intact and verifiable
    let MailboxResult::Envelopes { items } = request(&b, MailboxOp::Fetch { after: 0 }).await
    else {
        panic!("expected Envelopes");
    };
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].envelope, envelope);
    assert_eq!(items[0].envelope.verify(), Ok(()));

    // And: after ack the mailbox is empty
    let cursor = items[0].cursor;
    assert_eq!(
        request(&b, MailboxOp::Ack { up_to: cursor }).await,
        MailboxResult::Acked
    );
    let MailboxResult::Envelopes { items } = request(&b, MailboxOp::Fetch { after: 0 }).await
    else {
        panic!("expected Envelopes");
    };
    assert!(items.is_empty());
}

#[tokio::test]
#[allow(non_snake_case)]
async fn mailbox__should_dedup_a_retried_deposit_over_the_wire() {
    // Given: a relay with B registered
    let (_router, relay_addr) = spawn_relay().await;
    let (_b_endpoint, b) = client(2, &relay_addr).await;
    request(&b, MailboxOp::Register).await;

    // When: the sender retries the same deposit (e.g. after a lost ack)
    let (_a_endpoint, a) = client(1, &relay_addr).await;
    let envelope = envelope_from_1_to_2();
    for _ in 0..3 {
        let result = request(
            &a,
            MailboxOp::Deposit {
                envelope: Box::new(envelope.clone()),
            },
        )
        .await;
        assert_eq!(result, MailboxResult::Deposited { id: envelope.id() });
    }

    // Then: the mailbox holds it exactly once
    let MailboxResult::Envelopes { items } = request(&b, MailboxOp::Fetch { after: 0 }).await
    else {
        panic!("expected Envelopes");
    };
    assert_eq!(items.len(), 1);
}

#[tokio::test]
#[allow(non_snake_case)]
async fn nudge__should_reach_a_live_registered_recipient_on_deposit() {
    // Given: B registered and holding its connection open (= live)
    let (_router, relay_addr) = spawn_relay().await;
    let (_b_endpoint, b) = client(2, &relay_addr).await;
    request(&b, MailboxOp::Register).await;

    // When: A deposits an envelope addressed to B
    let (_a_endpoint, a) = client(1, &relay_addr).await;
    let envelope = envelope_from_1_to_2();
    request(
        &a,
        MailboxOp::Deposit {
            envelope: Box::new(envelope.clone()),
        },
    )
    .await;

    // Then: the relay nudges B — a zero-length uni stream on B's own
    // connection — and the nudged fetch finds the envelope
    SystemClock
        .timeout(std::time::Duration::from_secs(5), b.accept_uni())
        .await
        .expect("nudged within the timeout")
        .expect("uni stream accepted");
    let MailboxResult::Envelopes { items } = request(&b, MailboxOp::Fetch { after: 0 }).await
    else {
        panic!("expected Envelopes");
    };
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].envelope, envelope);
}

#[tokio::test]
#[allow(non_snake_case)]
async fn nudge__should_go_to_the_newest_connection_when_a_device_reconnects() {
    // Given: B registers, drops that connection, and registers anew
    let (_router, relay_addr) = spawn_relay().await;
    let (b_endpoint, b_old) = client(2, &relay_addr).await;
    request(&b_old, MailboxOp::Register).await;
    b_old.close(0u32.into(), b"reconnect");
    drop(b_old);
    drop(b_endpoint);
    let (_b_endpoint, b) = client(2, &relay_addr).await;
    request(&b, MailboxOp::Register).await;

    // When: A deposits for B
    let (_a_endpoint, a) = client(1, &relay_addr).await;
    request(
        &a,
        MailboxOp::Deposit {
            envelope: Box::new(envelope_from_1_to_2()),
        },
    )
    .await;

    // Then: the live (newest) connection is the one nudged — the stale
    // connection's cleanup must not have evicted it
    SystemClock
        .timeout(std::time::Duration::from_secs(5), b.accept_uni())
        .await
        .expect("nudged within the timeout")
        .expect("uni stream accepted");
}

#[tokio::test]
#[allow(non_snake_case)]
async fn nudge__should_survive_a_second_connection_registering_and_closing() {
    // Given: B's subscription connection (held open = live), plus a second
    // connection from the *same* endpoint acting like a poll: it registers,
    // then closes. This is the real app shape (one endpoint, a long-lived
    // subscription + throwaway poll connections). The poll's close must not
    // evict the subscription from the nudge path.
    let (_router, relay_addr) = spawn_relay().await;
    let (b_endpoint, b_sub) = client(2, &relay_addr).await;
    request(&b_sub, MailboxOp::Register).await;
    let b_poll = b_endpoint
        .connect(relay_addr.clone(), MAILBOX_ALPN)
        .await
        .expect("second connection");
    request(&b_poll, MailboxOp::Register).await;
    b_poll.close(0u32.into(), b"poll done");
    drop(b_poll);

    // When: A deposits for B after the poll connection is gone
    let (_a_endpoint, a) = client(1, &relay_addr).await;
    request(
        &a,
        MailboxOp::Deposit {
            envelope: Box::new(envelope_from_1_to_2()),
        },
    )
    .await;

    // Then: the still-open subscription connection is nudged (before the
    // fix, the poll's register+close evicted B's liveness and this hung)
    SystemClock
        .timeout(std::time::Duration::from_secs(5), b_sub.accept_uni())
        .await
        .expect("subscription nudged despite the poll connection closing")
        .expect("uni stream accepted");
}

#[tokio::test]
#[allow(non_snake_case)]
async fn mailbox__should_return_an_error_response_for_garbage_requests() {
    // Given
    let (_router, relay_addr) = spawn_relay().await;
    let (_a_endpoint, a) = client(1, &relay_addr).await;

    // When: raw garbage instead of a request
    let (mut send, mut recv) = a.open_bi().await.expect("open stream");
    send.write_all(&[0xFF; 40]).await.expect("send garbage");
    send.finish().expect("finish stream");
    let bytes = recv
        .read_to_end(MAX_RESPONSE_BYTES)
        .await
        .expect("read response");

    // Then: a clean protocol-level error, not a dropped connection
    let response = MailboxResponse::try_from_bytes(&bytes).expect("decode response");
    assert!(matches!(response.result, MailboxResult::Error { .. }));
}

/// An in-process iroh relay server on loopback, plain HTTP like the
/// binary's embedded one. Returns the guard and its port.
async fn spawn_iroh_relay() -> (iroh_relay::server::Server, u16) {
    use iroh_relay::server::{RelayConfig, Server, ServerConfig};
    let mut config = ServerConfig::default();
    config.relay = Some(RelayConfig::new((std::net::Ipv4Addr::LOCALHOST, 0)));
    let server = Server::spawn(config).await.expect("spawn iroh relay");
    let port = server.http_addr().expect("relay http addr").port();
    (server, port)
}

#[tokio::test]
#[allow(non_snake_case)]
async fn mailbox__should_answer_a_client_that_knows_only_its_key_and_relay_url() {
    // Given: a relay whose mailbox endpoint is homed on its own relay server
    let (_server, port) = spawn_iroh_relay().await;
    let relay = Endpoint::builder(presets::Minimal)
        .relay_mode(home_on_embedded_relay(port))
        .bind()
        .await
        .expect("bind relay endpoint");
    tokio::time::timeout(std::time::Duration::from_secs(10), relay.online())
        .await
        .expect("relay endpoint homes on its own relay server");
    let relay_id = relay.id();
    let blob_store = iroh_blobs::store::mem::MemStore::new();
    let _router = spawn_relay_router(
        relay,
        MailboxService::new(InMemoryStore::new()),
        &blob_store,
        SystemClock,
        SystemClock,
    );

    // And: a client holding no socket address for it, and naming the relay
    // server by a different URL than the endpoint homed on
    let public_url: iroh::RelayUrl = format!("http://localhost:{port}")
        .parse()
        .expect("relay url");
    let client = Endpoint::builder(presets::Minimal)
        .relay_mode(iroh::RelayMode::Custom(public_url.clone().into()))
        .bind()
        .await
        .expect("bind client endpoint");

    // When
    let connection = client
        .connect(
            EndpointAddr::new(relay_id).with_relay_url(public_url),
            MAILBOX_ALPN,
        )
        .await
        .expect("connect by key through the relay url");

    // Then
    assert_eq!(
        request(&connection, MailboxOp::Register).await,
        MailboxResult::Registered
    );
}
