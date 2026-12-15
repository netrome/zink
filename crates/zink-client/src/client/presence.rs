//! Presence, as the edge sees it (project 13, `docs/design/presence.md`):
//! who is online now, and the events that change it. The tables and the
//! policy live in `crate::presence`; hearing a `Here` is the serving side's
//! job (`crate::sync`).

use zink_protocol::PublicKey;

use crate::ports::clock::{Clock, WallClock};
use crate::ports::rng::{Draw, Mint};
use crate::ports::store::Store;
use crate::ports::transport::Transport;
use crate::presence::PresenceEvent;

use super::Client;

impl<C: Clock + Clone, W: WallClock, N: Transport, R: Draw + Mint, S: Store> Client<C, W, N, R, S> {
    /// Register the edge's sink for presence: a contact's key coming online
    /// or going, and a non-contact key saying "here" (which the library
    /// keeps nothing about — whether that is worth anything is the edge's
    /// call). Fires on the serving task, so it must not block; an edge that
    /// needs async work spawns it. First registration wins.
    ///
    /// Without a sink nothing is lost but the liveness: `online` still
    /// answers.
    pub fn on_presence(&self, sink: impl Fn(PresenceEvent) + Send + Sync + 'static) {
        if !self.presence.register(Box::new(sink)) {
            tracing::warn!("presence sink already registered; ignoring");
        }
    }

    /// The contact device keys that said "here" within their TTL. Positive
    /// evidence only: a key missing from this is not known to be offline.
    /// Folding keys into people is the edge's clustering, as everywhere.
    pub fn online(&self) -> Vec<PublicKey> {
        self.presence.online()
    }
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use std::time::Duration;

    use tokio::sync::mpsc::{UnboundedReceiver, error::TryRecvError, unbounded_channel};
    use zink_protocol::{
        MAX_SYNC_RESPONSE_BYTES, SYNC_ALPN, SyncErrorCode, SyncOp, SyncResponse, SyncResult,
    };

    use crate::adapters::system_clock::SystemClock;
    use crate::client::test_kit::{LoopClient, befriend, loop_client, loop_peer};
    use crate::net;
    use crate::ports::transport::{Loopback, Request};
    use crate::presence::{MAX_TTL, PING_INTERVAL, PresenceEvent};

    fn presence_events(client: &LoopClient) -> UnboundedReceiver<PresenceEvent> {
        let (tx, rx) = unbounded_channel();
        client.on_presence(move |event| {
            let _ = tx.send(event);
        });
        rx
    }

    async fn connect(from: &LoopClient, to: &LoopClient) -> impl Request {
        net::connect_peer(
            &from.transport,
            &loop_peer(to),
            SYNC_ALPN,
            from.config.connect_timeout,
            &SystemClock,
        )
        .await
        .expect("connect")
    }

    async fn say_here(from: &LoopClient, to: &LoopClient, ttl_secs: u32) -> SyncResult {
        net::sync_request(&connect(from, to).await, SyncOp::Here { ttl_secs })
            .await
            .expect("round-trip")
    }

    #[tokio::test]
    async fn here__should_light_a_contact_and_tell_the_edge() {
        // Given
        let wire = Loopback::new();
        let phone = loop_client(&wire).await.0;
        let alice = loop_client(&wire).await.0;
        befriend(&phone.state, alice.public_key()).await;
        let mut events = presence_events(&phone);

        // When
        let answer = say_here(&alice, &phone, 75).await;

        // Then
        assert_eq!(answer, SyncResult::Noted);
        assert_eq!(phone.online(), vec![alice.public_key()]);
        assert_eq!(
            events.try_recv(),
            Ok(PresenceEvent::Online(alice.public_key()))
        );
    }

    #[tokio::test]
    async fn here__should_be_believed_no_longer_than_the_clamp() {
        // Given
        let wire = Loopback::new();
        let (phone, _, clock) = loop_client(&wire).await;
        let alice = loop_client(&wire).await.0;
        befriend(&phone.state, alice.public_key()).await;
        let mut events = presence_events(&phone);

        // When
        say_here(&alice, &phone, u32::MAX).await;
        assert_eq!(
            events.recv().await,
            Some(PresenceEvent::Online(alice.public_key()))
        );
        clock.wait_for_sleepers(1).await;
        clock.advance(MAX_TTL - Duration::from_secs(1));
        let just_before = phone.online();
        clock.advance(Duration::from_secs(1));
        let expired = events.recv().await;

        // Then
        assert_eq!(just_before, vec![alice.public_key()]);
        assert_eq!(expired, Some(PresenceEvent::Offline(alice.public_key())));
        assert_eq!(phone.online(), vec![]);
    }

    #[tokio::test]
    async fn here__with_a_zero_ttl_should_clear_the_contact_at_once() {
        // Given
        let wire = Loopback::new();
        let phone = loop_client(&wire).await.0;
        let alice = loop_client(&wire).await.0;
        befriend(&phone.state, alice.public_key()).await;
        let mut events = presence_events(&phone);
        say_here(&alice, &phone, 75).await;

        // When
        let answer = say_here(&alice, &phone, 0).await;

        // Then
        assert_eq!(answer, SyncResult::Noted);
        assert_eq!(phone.online(), vec![]);
        assert_eq!(
            events.try_recv(),
            Ok(PresenceEvent::Online(alice.public_key()))
        );
        assert_eq!(
            events.try_recv(),
            Ok(PresenceEvent::Offline(alice.public_key()))
        );
    }

    #[tokio::test]
    async fn here__from_a_stranger_should_light_nothing_and_report_once_per_interval() {
        // Given
        let wire = Loopback::new();
        let (bot, _, clock) = loop_client(&wire).await;
        let newcomer = loop_client(&wire).await.0;
        let mut events = presence_events(&bot);

        // When
        let first = say_here(&newcomer, &bot, 75).await;
        let second = say_here(&newcomer, &bot, 75).await;
        let gone = say_here(&newcomer, &bot, 0).await;
        let reports_within_interval = drain(&mut events);
        clock.advance(PING_INTERVAL);
        say_here(&newcomer, &bot, 75).await;
        let reports_next_interval = drain(&mut events);

        // Then
        assert_eq!([first, second, gone], [const { SyncResult::Noted }; 3]);
        assert_eq!(bot.online(), vec![]);
        let report = PresenceEvent::Stranger(newcomer.public_key());
        assert_eq!(reports_within_interval, vec![report]);
        assert_eq!(reports_next_interval, vec![report]);
    }

    #[tokio::test]
    async fn serve__should_answer_an_op_it_does_not_know_as_malformed() {
        // Given: a well-versioned request whose op tag no client defines —
        // what `Here` looks like to a client that predates it
        let wire = Loopback::new();
        let old = loop_client(&wire).await.0;
        let new = loop_client(&wire).await.0;
        let mut frame = 1u16.to_le_bytes().to_vec();
        frame.push(250);

        // When
        let bytes = connect(&new, &old)
            .await
            .request(&frame, MAX_SYNC_RESPONSE_BYTES)
            .await
            .expect("round-trip");

        // Then
        assert_eq!(
            SyncResponse::try_from_bytes(&bytes).expect("decode").result,
            SyncResult::Error {
                code: SyncErrorCode::Malformed
            }
        );
    }

    fn drain(events: &mut UnboundedReceiver<PresenceEvent>) -> Vec<PresenceEvent> {
        let mut seen = Vec::new();
        loop {
            match events.try_recv() {
                Ok(event) => seen.push(event),
                Err(TryRecvError::Empty | TryRecvError::Disconnected) => return seen,
            }
        }
    }
}
