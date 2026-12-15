//! Presence, as the edge sees it (project 13, `docs/design/presence.md`):
//! who is online now, and the events that change it. The tables and the
//! policy live in `crate::presence`; hearing a `Here` is the serving side's
//! job (`crate::sync`).

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use zink_protocol::{PublicKey, SYNC_ALPN, SyncOp, SyncResult};

use crate::error::Error;
use crate::net;
use crate::ports::clock::{Clock, WallClock};
use crate::ports::rng::{Draw, Mint};
use crate::ports::store::Store;
use crate::ports::transport::{Dial, Peer, Transport};
use crate::presence::{
    ANSWER_DEADLINE, GONE_DEADLINE, HERE_TTL_SECS, PING_INTERVAL, PresenceEvent,
};

use super::Client;

/// What the ping loop keeps between rounds. Lives as long as one stay in
/// the foreground.
struct Links<Conn> {
    /// The connection to each contact key that took the last ping — reused,
    /// so a tick costs one request, not a dial (presence.md §5).
    held: BTreeMap<PublicKey, Conn>,
    /// Keys that answered a ping with something other than `Noted`: a
    /// client that predates the op. Reachable, just not asked again.
    silent: BTreeSet<PublicKey>,
}

/// How one ping reaches its key.
enum Route<Conn> {
    Held(Conn),
    Dial(Peer, Duration),
}

/// How one ping ended.
enum Pinged<Conn> {
    Noted(Conn),
    /// Answered, but not `Noted`.
    Silent,
    /// A held connection stopped answering; the next round redials.
    Lost,
    /// A fresh dial got nowhere.
    Unreachable,
}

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

    /// The edge's statement that the user is at the app, or has left it.
    /// Presence is this and nothing else: a device that is merely running —
    /// a phone's foreground service — is reachable, not here.
    pub fn set_foreground(&self, foreground: bool) {
        self.foreground.set(foreground);
    }

    /// Whether this device volunteers presence at all. On by default. Off
    /// sends nothing; what others volunteer is still shown.
    pub async fn presence_enabled(&self) -> bool {
        self.state.presence_enabled().await
    }

    pub async fn set_presence_enabled(&self, enabled: bool) -> Result<(), Error> {
        self.state.set_presence_enabled(enabled).await?;
        self.foreground.nudge();
        Ok(())
    }

    /// The sending side of presence: while the edge says the user is here
    /// (`set_foreground`) and presence is enabled, say `Here` to every
    /// stored contact's dialable keys every `PING_INTERVAL`; on leaving,
    /// say "gone" and hang up. Runs until the edge drops the future — one
    /// per client, spawned by the edge like `subscribe`.
    ///
    /// A ping is never queued, retried or deposited: one that does not get
    /// through is simply not said (presence.md §3).
    pub async fn presence_loop(&self) {
        let mut links = Links {
            held: BTreeMap::new(),
            silent: BTreeSet::new(),
        };
        loop {
            if self.foreground.is_on() && self.state.presence_enabled().await {
                self.say_here(&mut links).await;
                // The tick, cut short by anything worth acting on at once:
                // leaving, the setting, a contact just added.
                let _ = self
                    .clock
                    .timeout(PING_INTERVAL, self.foreground.nudged())
                    .await;
            } else {
                self.say_gone(std::mem::take(&mut links.held)).await;
                links.silent.clear();
                self.foreground.nudged().await;
            }
        }
    }

    /// One round: ping every contact key, all at once. Dials spend the
    /// reach ledger as sends do, so a contact that is offline costs one
    /// bounded dial per cooldown, not one per tick.
    async fn say_here(&self, links: &mut Links<<N as Dial>::Conn>) {
        let now = self.wall_clock.now_ms();
        let me = self.device.public();
        let mut held = std::mem::take(&mut links.held);
        let mut pings = Vec::new();
        for (_, record) in self.state.contacts().await.unwrap_or_default() {
            for &key in &record.keys {
                if key == me || links.silent.contains(&key) {
                    continue;
                }
                let route = match held.remove(&key) {
                    Some(connection) => Route::Held(connection),
                    None => {
                        let Some(budget) =
                            self.reach
                                .dial_budget(&key, now, self.config.connect_timeout)
                        else {
                            continue;
                        };
                        let Ok(peer) = self.peer_addr_for(key, Some(&record)).await else {
                            continue;
                        };
                        Route::Dial(peer, budget)
                    }
                };
                pings.push(self.ping(key, route, now));
            }
        }
        // Whatever is left in `held` belongs to a key that is no longer a
        // contact's: dropped with the round.
        drop(held);
        let mut learned_unreachable = false;
        for (key, pinged) in n0_future::join_all(pings).await {
            match pinged {
                Pinged::Noted(connection) => {
                    links.held.insert(key, connection);
                }
                Pinged::Silent => {
                    links.silent.insert(key);
                }
                Pinged::Lost => {}
                Pinged::Unreachable => learned_unreachable = true,
            }
        }
        if learned_unreachable {
            self.persist_unreachable(now).await;
        }
    }

    async fn ping(
        &self,
        key: PublicKey,
        route: Route<<N as Dial>::Conn>,
        now: u64,
    ) -> (PublicKey, Pinged<<N as Dial>::Conn>) {
        let (connection, fresh) = match route {
            Route::Held(connection) => (connection, false),
            Route::Dial(peer, budget) => {
                match net::connect_peer(&self.transport, &peer, SYNC_ALPN, budget, &self.clock)
                    .await
                {
                    Ok(connection) => (connection, true),
                    Err(error) => {
                        tracing::debug!(%error, "presence: contact unreachable");
                        self.reach.note_failed(&key, now);
                        return (key, Pinged::Unreachable);
                    }
                }
            }
        };
        let here = SyncOp::Here {
            ttl_secs: HERE_TTL_SECS,
        };
        let deadline = self.config.connect_timeout.min(ANSWER_DEADLINE);
        let answer = self
            .clock
            .timeout(deadline, net::sync_request(&connection, here))
            .await;
        let pinged = match answer {
            Ok(Ok(SyncResult::Noted)) => {
                self.reach.note_seen(&key, now);
                Pinged::Noted(connection)
            }
            // It answered, so it is reachable; it just does not speak
            // presence (an older client says `Error { Malformed }`). Not a
            // failure, and not worth asking again this stay.
            Ok(Ok(other)) => {
                tracing::debug!(?other, "presence: peer does not answer `Here`");
                self.reach.note_seen(&key, now);
                Pinged::Silent
            }
            Ok(Err(_)) | Err(_) if fresh => {
                self.reach.note_failed(&key, now);
                Pinged::Unreachable
            }
            Ok(Err(_)) | Err(_) => Pinged::Lost,
        };
        (key, pinged)
    }

    /// Tell every key we were pinging that we left. Best-effort and
    /// bounded; then the connections drop.
    async fn say_gone(&self, held: BTreeMap<PublicKey, <N as Dial>::Conn>) {
        let farewells = held.into_values().map(|connection| async move {
            let gone = SyncOp::Here { ttl_secs: 0 };
            let _ = self
                .clock
                .timeout(GONE_DEADLINE, net::sync_request(&connection, gone))
                .await;
        });
        n0_future::join_all(farewells).await;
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

    use zink_protocol::{ContactRecord, DeviceKey, SyncRequest};

    use crate::adapters::system_clock::SystemClock;
    use crate::client::test_kit::{
        LoopClient, befriend, loop_client, loop_peer, routed_record, test_device,
    };
    use crate::net;
    use crate::ports::transport::{Loopback, Request, ScriptedConn};
    use crate::presence::{HERE_TTL_SECS, MAX_TTL, PING_INTERVAL, PresenceEvent};

    /// Run `client`'s ping loop for as long as `scenario` takes. The loop is
    /// polled first every time, so whatever it can do without waiting — and
    /// against a scripted connection that is a whole round — is done before
    /// the scenario's next line runs.
    async fn while_pinging(client: &LoopClient, scenario: impl Future<Output = ()>) {
        tokio::select! {
            biased;
            () = client.presence_loop() => unreachable!("the ping loop never ends"),
            () = scenario => {}
        }
    }

    /// Store `key` as a contact `client` can dial by key.
    async fn add_dialable(client: &LoopClient, name: &str, key: zink_protocol::PublicKey) {
        client
            .state
            .save_contact(name, &dialable(key))
            .await
            .expect("save contact");
    }

    fn dialable(key: zink_protocol::PublicKey) -> ContactRecord {
        routed_record(key, &DeviceKey::from_seed([9; 32]).public())
    }

    fn answer(result: SyncResult) -> Vec<u8> {
        SyncResponse::new(result).to_bytes()
    }

    /// Resolve once `conn` has been sent `n` requests: the premise that the
    /// loop got that far, whatever it had to wait on along the way. A loop
    /// that never sends them hangs here — that is the assertion.
    async fn sent(conn: &ScriptedConn, n: usize) {
        while conn.requests().len() < n {
            tokio::task::yield_now().await;
        }
    }

    /// The TTLs of the `Here`s `conn` was sent, in order.
    fn heres(conn: &ScriptedConn) -> Vec<u32> {
        conn.requests()
            .iter()
            .map(|frame| match SyncRequest::try_from_bytes(frame) {
                Ok(SyncRequest {
                    op: SyncOp::Here { ttl_secs },
                    ..
                }) => ttl_secs,
                other => panic!("expected a Here, got {other:?}"),
            })
            .collect()
    }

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

    #[tokio::test]
    async fn presence_loop__should_light_us_at_a_contact_and_clear_on_leaving() {
        // Given
        let wire = Loopback::new();
        let alice = loop_client(&wire).await.0;
        let bob = loop_client(&wire).await.0;
        add_dialable(&alice, "bob", bob.public_key()).await;
        befriend(&bob.state, alice.public_key()).await;
        let mut seen_by_bob = presence_events(&bob);

        while_pinging(&alice, async {
            // When
            alice.set_foreground(true);
            let arrived = seen_by_bob.recv().await;
            let online_while_here = bob.online();
            alice.set_foreground(false);
            let left = seen_by_bob.recv().await;

            // Then
            assert_eq!(arrived, Some(PresenceEvent::Online(alice.public_key())));
            assert_eq!(online_while_here, vec![alice.public_key()]);
            assert_eq!(left, Some(PresenceEvent::Offline(alice.public_key())));
            assert_eq!(bob.online(), vec![]);
        })
        .await;
    }

    #[tokio::test]
    async fn presence_loop__should_renew_on_the_held_connection_each_interval() {
        // Given
        let wire = Loopback::new();
        let (alice, net, clock) = loop_client(&wire).await;
        let bob = test_device().public();
        add_dialable(&alice, "bob", bob).await;
        let conn = net.dial.connect(&bob);
        conn.reply(answer(SyncResult::Noted))
            .reply(answer(SyncResult::Noted))
            .reply(answer(SyncResult::Noted));

        while_pinging(&alice, async {
            // When
            alice.set_foreground(true);
            clock.wait_for_sleepers(1).await;
            clock.advance(PING_INTERVAL);
            clock.wait_for_sleepers(1).await;
            alice.set_foreground(false);
            sent(&conn, 3).await;

            // Then
            assert_eq!(heres(&conn), vec![HERE_TTL_SECS, HERE_TTL_SECS, 0]);
            assert_eq!(net.dial.dialed(&bob), 1);
        })
        .await;
    }

    #[tokio::test]
    async fn presence_loop__should_ping_a_contact_added_while_foregrounded_at_once() {
        // Given
        let wire = Loopback::new();
        let (alice, net, clock) = loop_client(&wire).await;
        let bob = test_device().public();
        let conn = net.dial.connect(&bob);
        conn.reply(answer(SyncResult::Noted));

        while_pinging(&alice, async {
            alice.set_foreground(true);
            clock.wait_for_sleepers(1).await;

            // When
            alice
                .add_contact(&dialable(bob), Some("bob".to_string()))
                .await
                .expect("add contact");

            // Then: with no tick passing
            sent(&conn, 1).await;
            assert_eq!(heres(&conn), vec![HERE_TTL_SECS]);
        })
        .await;
    }

    #[tokio::test]
    async fn presence_loop__should_say_gone_and_stop_when_presence_is_turned_off() {
        // Given
        let wire = Loopback::new();
        let (alice, net, _clock) = loop_client(&wire).await;
        let bob = test_device().public();
        add_dialable(&alice, "bob", bob).await;
        let conn = net.dial.connect(&bob);
        conn.reply(answer(SyncResult::Noted))
            .reply(answer(SyncResult::Noted));

        while_pinging(&alice, async {
            alice.set_foreground(true);
            sent(&conn, 1).await;

            // When
            alice.set_presence_enabled(false).await.expect("setting");
            sent(&conn, 2).await;

            // Then
            assert_eq!(heres(&conn), vec![HERE_TTL_SECS, 0]);
            assert_eq!(net.dial.dialed(&bob), 1);
            assert!(!alice.presence_enabled().await);
        })
        .await;
    }

    #[tokio::test]
    async fn presence_loop__should_ask_a_peer_that_does_not_know_the_op_only_once() {
        // Given
        let wire = Loopback::new();
        let (alice, net, clock) = loop_client(&wire).await;
        let bob = test_device().public();
        add_dialable(&alice, "bob", bob).await;
        let conn = net.dial.connect(&bob);
        conn.reply(answer(SyncResult::Error {
            code: SyncErrorCode::Malformed,
        }));

        while_pinging(&alice, async {
            // When
            alice.set_foreground(true);
            clock.wait_for_sleepers(1).await;
            clock.advance(PING_INTERVAL);
            clock.wait_for_sleepers(1).await;

            // Then: asked once, never redialed, and not held to be
            // unreachable — a message may still go to it directly
            assert_eq!(conn.requests().len(), 1);
            assert_eq!(net.dial.dialed(&bob), 1);
            assert!(alice.state.unreachable().await.is_empty());
        })
        .await;
    }

    #[tokio::test]
    async fn presence_loop__should_leave_nothing_owed_to_an_unreachable_contact() {
        // Given
        let wire = Loopback::new();
        let (alice, net, clock) = loop_client(&wire).await;
        let bob = test_device().public();
        add_dialable(&alice, "bob", bob).await;
        net.dial.hold(&bob);

        while_pinging(&alice, async {
            // When: the dial runs out its budget, then a tick passes
            alice.set_foreground(true);
            clock.wait_for_sleepers(1).await;
            clock.advance(Duration::from_secs(1));
            clock.wait_for_sleepers(1).await;
            clock.advance(PING_INTERVAL);
            clock.wait_for_sleepers(1).await;

            // Then: nothing queued for later, and the cooldown spared the
            // second tick a dial
            assert!(alice.state.outbox().await.is_empty());
            assert_eq!(net.dial.dialed(&bob), 1);
        })
        .await;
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
