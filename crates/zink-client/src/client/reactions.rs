//! Emoji reactions (project 17): a reaction is an ordinary message whose
//! body follows a text convention, so a client that does not speak it
//! shows a readable line. Client policy riding sealed bodies — the
//! protocol carries opaque bytes, as always.
//!
//! ```text
//! 👍 to "So here's the plan, 1. you enter the rea…" zink:msg:<id>     add
//! 👍 fro "So here's the plan, 1. you enter the rea…" zink:msg:<id>    remove
//! ```
//!
//! `<id>` is the target's message id, base64url without padding. The
//! quote is for human readers and is never read back. The convention and
//! the fold are set out in `docs/design/reactions.md`.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::str::FromStr;

use data_encoding::BASE64URL_NOPAD;
use zink_protocol::{MessageEnvelope, MessageId, PublicKey};

use crate::error::Error;
use crate::ports::clock::{Clock, WallClock};
use crate::ports::rng::{Draw, Mint};
use crate::ports::store::Store;
use crate::ports::transport::Transport;

use super::{Client, StagedSend};

const ID_SCHEME: &str = "zink:msg:";
/// A longer body is plain text: bounds what a hostile body costs to parse.
const MAX_BODY_BYTES: usize = 512;
const MAX_EMOJI_BYTES: usize = 64;
const QUOTE_CHARS: usize = 40;

/// What a reaction is made with: a short symbol run. Not "one emoji" —
/// telling that needs grapheme segmentation, a dependency this does not
/// justify — but never a word: no whitespace, control or alphabetic
/// characters, at most [`MAX_EMOJI_BYTES`] bytes.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Emoji(String);

impl Emoji {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl FromStr for Emoji {
    type Err = Error;

    fn from_str(raw: &str) -> Result<Self, Error> {
        let fits = !raw.is_empty() && raw.len() <= MAX_EMOJI_BYTES;
        let symbols = raw
            .chars()
            .all(|c| !c.is_whitespace() && !c.is_control() && !c.is_alphabetic());
        if fits && symbols {
            Ok(Self(raw.to_string()))
        } else {
            Err(Error::InvalidInput(format!("not an emoji: {raw:?}")))
        }
    }
}

impl fmt::Display for Emoji {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Add or take back.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReactionVerb {
    To,
    Fro,
}

/// What a reaction body says.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReactionOp {
    pub emoji: Emoji,
    pub verb: ReactionVerb,
    pub target: MessageId,
}

impl ReactionOp {
    /// What an opened message reacts with, if it is a reaction: text
    /// alone — with blobs attached it is a caption.
    pub fn of(envelope: &MessageEnvelope, body: &[u8]) -> Option<Self> {
        envelope
            .core
            .blob_refs
            .is_empty()
            .then(|| Self::parse(body))
            .flatten()
    }

    /// A body that is exactly the convention; anything else — including
    /// hostile bytes — is `None`: plain text.
    pub fn parse(body: &[u8]) -> Option<Self> {
        if body.len() > MAX_BODY_BYTES {
            return None;
        }
        let text = std::str::from_utf8(body).ok()?;
        if text.chars().any(char::is_control) {
            return None;
        }
        let (emoji, rest) = text.split_once(' ')?;
        let (verb, tail) = rest.split_once(' ')?;
        let verb = match verb {
            "to" => ReactionVerb::To,
            "fro" => ReactionVerb::Fro,
            _ => return None,
        };
        let id = match tail.rsplit_once(' ') {
            Some((quote, id)) => {
                let quoted = quote.len() >= 2 && quote.starts_with('"') && quote.ends_with('"');
                quoted.then_some(id)?
            }
            None => tail,
        };
        let id = BASE64URL_NOPAD
            .decode(id.strip_prefix(ID_SCHEME)?.as_bytes())
            .ok()?;
        Some(Self {
            emoji: emoji.parse().ok()?,
            verb,
            target: MessageId(id.try_into().ok()?),
        })
    }

    /// The body to send. `quote` is the target's text, cut here.
    fn body(&self, quote: Option<&str>) -> Vec<u8> {
        let verb = match self.verb {
            ReactionVerb::To => "to",
            ReactionVerb::Fro => "fro",
        };
        let id = BASE64URL_NOPAD.encode(&self.target.0);
        match quote.map(cut_quote).filter(|quote| !quote.is_empty()) {
            Some(quote) => format!("{} {verb} \"{quote}\" {ID_SCHEME}{id}", self.emoji),
            None => format!("{} {verb} {ID_SCHEME}{id}", self.emoji),
        }
        .into_bytes()
    }
}

/// The first [`QUOTE_CHARS`] characters on one line, `…` when cut.
fn cut_quote(text: &str) -> String {
    let flat = text
        .split(|c: char| c.is_whitespace() || c.is_control())
        .filter(|word| !word.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    match flat.char_indices().nth(QUOTE_CHARS) {
        Some((cut, _)) => format!("{}…", &flat[..cut]),
        None => flat,
    }
}

/// What to quote for a target: a reaction quotes as its emoji alone (no
/// nested quotes), anything else as its text.
fn quote_of(body: &[u8]) -> String {
    match ReactionOp::parse(body) {
        Some(op) => op.emoji.to_string(),
        None => String::from_utf8_lossy(body).into_owned(),
    }
}

/// A reaction standing on a message.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Reaction {
    pub emoji: Emoji,
    /// A key standing for the reacting person in *this* client's lens:
    /// this device's key for me, a person's lowest key, else the sender's.
    pub by: PublicKey,
    /// The `to` message that put it there — what a reaction to this
    /// reaction targets.
    pub id: MessageId,
}

/// The message a reaction points at, as much as a notice about it needs.
pub struct ReactionTarget {
    pub sender: PublicKey,
    /// Its text, cut as a reaction quotes it; empty when it has none.
    pub quote: String,
    pub has_blobs: bool,
    /// Whether it is itself a reaction.
    pub is_reaction: bool,
}

/// A history message that is itself a reaction.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReactionMessage {
    pub op: ReactionOp,
    /// Whether the target is held in this conversation. An unattached
    /// reaction shows on nothing.
    pub attached: bool,
}

/// One reaction message as the fold reads it.
pub(super) struct SentReaction<'a> {
    pub id: MessageId,
    /// The key standing for the sender's person.
    pub by: PublicKey,
    pub logical: u64,
    pub op: &'a ReactionOp,
}

/// The reactions standing on each held target. Per (person, target,
/// emoji) the op with the highest Lamport `logical` wins, ties by id: a
/// removal that saw the add always outranks it, whichever device sent
/// either, and two that crossed resolve alike wherever both are held.
/// A target's reactions come oldest first.
pub(super) fn fold(
    sent: &[SentReaction<'_>],
    held: &BTreeSet<MessageId>,
) -> BTreeMap<MessageId, Vec<Reaction>> {
    let mut winners: BTreeMap<(MessageId, PublicKey, &Emoji), &SentReaction<'_>> = BTreeMap::new();
    for reaction in sent.iter().filter(|r| held.contains(&r.op.target)) {
        let winner = winners
            .entry((reaction.op.target, reaction.by, &reaction.op.emoji))
            .or_insert(reaction);
        if (reaction.logical, reaction.id) > (winner.logical, winner.id) {
            *winner = reaction;
        }
    }
    let mut standing: Vec<&SentReaction<'_>> = winners
        .into_values()
        .filter(|winner| winner.op.verb == ReactionVerb::To)
        .collect();
    standing.sort_by_key(|winner| (winner.logical, winner.id));
    let mut by_target: BTreeMap<MessageId, Vec<Reaction>> = BTreeMap::new();
    for winner in standing {
        by_target
            .entry(winner.op.target)
            .or_default()
            .push(Reaction {
                emoji: winner.op.emoji.clone(),
                by: winner.by,
                id: winner.id,
            });
    }
    by_target
}

impl<C: Clock, W: WallClock, N: Transport, R: Draw + Mint, S: Store> Client<C, W, N, R, S> {
    /// React to a message in a conversation (`To`) or take a reaction
    /// back (`Fro`) — from whichever of my devices it was made. Addressed
    /// like any reply. The local half: `deliver` sends it (see
    /// `stage_send`).
    pub async fn stage_reaction(
        &self,
        conversation: MessageId,
        target: MessageId,
        emoji: Emoji,
        verb: ReactionVerb,
    ) -> Result<StagedSend, Error> {
        let envelopes = self.state.load_envelopes(conversation).await?;
        let Some(envelope) = envelopes.iter().find(|envelope| envelope.id() == target) else {
            return Err(Error::InvalidInput(
                "no such message in this conversation".into(),
            ));
        };
        let quote = envelope.open(&self.device).ok().map(|body| quote_of(&body));
        let body = ReactionOp {
            emoji,
            verb,
            target,
        }
        .body(quote.as_deref());
        let contacts = self.reply_contacts(conversation).await?.contacts;
        self.stage_send_in(conversation, &contacts, body, vec![])
            .await
    }

    /// The held message a reaction targets; `None` when this conversation
    /// does not hold it.
    pub async fn reaction_target(
        &self,
        conversation: MessageId,
        target: MessageId,
    ) -> Option<ReactionTarget> {
        let envelope = self.state.load_envelope(conversation, target).await.ok()?;
        let body = envelope.open(&self.device).ok();
        let op = body
            .as_ref()
            .and_then(|body| ReactionOp::of(&envelope, body));
        Some(ReactionTarget {
            sender: envelope.core.sender,
            quote: body
                .as_ref()
                .map(|body| cut_quote(&quote_of(body)))
                .unwrap_or_default(),
            has_blobs: !envelope.core.blob_refs.is_empty(),
            is_reaction: op.is_some(),
        })
    }

    /// How many of these messages are reactions — what the unread count
    /// sets aside.
    pub(super) fn reaction_count(&self, envelopes: &[MessageEnvelope]) -> usize {
        envelopes
            .iter()
            .filter(|envelope| self.is_reaction(envelope))
            .count()
    }

    pub(super) fn is_reaction(&self, envelope: &MessageEnvelope) -> bool {
        envelope
            .open(&self.device)
            .is_ok_and(|body| ReactionOp::of(envelope, &body).is_some())
    }

    /// The key standing for each sender's person — what makes a reaction
    /// from my laptop and its removal from my phone one person's.
    pub(super) async fn reactors(
        &self,
        envelopes: &[MessageEnvelope],
    ) -> Result<BTreeMap<PublicKey, PublicKey>, Error> {
        let own = self.own_keys().await;
        let names = self.names().await?;
        Ok(envelopes
            .iter()
            .map(|envelope| envelope.core.sender)
            .map(|sender| {
                let by = if own.contains(&sender) {
                    self.device.public()
                } else {
                    names
                        .person(&sender)
                        .and_then(|person| person.keys().first().copied())
                        .unwrap_or(sender)
                };
                (sender, by)
            })
            .collect())
    }
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::*;
    use crate::client::test_kit::{mailbox_only, signed_record, test_device};
    use crate::client::{ClientConfig, Contact};
    use crate::ports::clock::{TestClock, TestWallClock};
    use crate::ports::store::TestStore;
    use crate::ports::transport::TestTransport;
    use rand_core::OsRng;
    use zink_protocol::{DeviceKey, MessageDraft};

    const T0: u64 = 1_700_000_000_000;

    type TestClient = Client<
        TestClock,
        TestWallClock,
        TestTransport,
        crate::adapters::system_rng::SystemRng,
        TestStore,
    >;

    fn id(n: u8) -> MessageId {
        MessageId([n; 32])
    }

    fn key(n: u8) -> PublicKey {
        DeviceKey::from_seed([n; 32]).public()
    }

    fn emoji(raw: &str) -> Emoji {
        raw.parse().expect("emoji")
    }

    fn op(raw: &str, verb: ReactionVerb, target: MessageId) -> ReactionOp {
        ReactionOp {
            emoji: emoji(raw),
            verb,
            target,
        }
    }

    fn sent(n: u8, by: PublicKey, logical: u64, op: &ReactionOp) -> SentReaction<'_> {
        SentReaction {
            id: id(n),
            by,
            logical,
            op,
        }
    }

    fn text(op: &ReactionOp, quote: Option<&str>) -> String {
        String::from_utf8(op.body(quote)).expect("utf8")
    }

    #[test]
    fn body__should_quote_the_target_and_parse_back() {
        // Given
        let add = op("👍", ReactionVerb::To, id(7));

        // When
        let body = text(&add, Some("see you at 8"));

        // Then
        assert_eq!(
            body,
            "👍 to \"see you at 8\" zink:msg:BwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwc"
        );
        assert_eq!(ReactionOp::parse(body.as_bytes()), Some(add));
    }

    #[test]
    fn body__should_cut_a_long_quote_to_one_line() {
        // Given
        let target = "So here's the plan,\n1. you enter the rear door and wait";

        // When
        let body = text(&op("👍", ReactionVerb::To, id(7)), Some(target));

        // Then
        assert!(
            body.starts_with("👍 to \"So here's the plan, 1. you enter the rea…\" zink:msg:"),
            "got: {body}"
        );
    }

    #[test]
    fn body__should_leave_the_quote_out_for_a_target_without_text() {
        // Given
        let remove = op("🇸🇪", ReactionVerb::Fro, id(7));

        // When
        let body = text(&remove, Some(" \n"));

        // Then
        assert!(body.starts_with("🇸🇪 fro zink:msg:"), "got: {body}");
        assert_eq!(ReactionOp::parse(body.as_bytes()), Some(remove));
    }

    #[test]
    fn body__should_quote_a_reaction_as_its_emoji() {
        // Given: a reaction to react to
        let first = op("👍", ReactionVerb::To, id(7)).body(Some("a \"quoted\" plan"));

        // When
        let body = text(&op("😂", ReactionVerb::To, id(8)), Some(&quote_of(&first)));

        // Then
        assert!(body.starts_with("😂 to \"👍\" zink:msg:"), "got: {body}");
    }

    #[test]
    fn parse__should_ignore_what_the_quote_says() {
        // Given: a quote holding quotes, spaces and another id
        let body = text(
            &op("👍", ReactionVerb::To, id(7)),
            Some("he said \"no\" zink:msg:AAAA"),
        );

        // When
        let parsed = ReactionOp::parse(body.as_bytes());

        // Then
        assert_eq!(parsed.map(|op| op.target), Some(id(7)));
    }

    #[test]
    fn parse__should_read_anything_else_as_plain_text() {
        // Given
        let good = text(&op("👍", ReactionVerb::To, id(7)), Some("hi"));
        let id = good.rsplit_once(' ').expect("id").1;
        let bodies: Vec<Vec<u8>> = [
            String::new(),
            "👍".to_string(),
            format!("👍 to {id} "),
            format!(" 👍 to {id}"),
            format!("👍  to {id}"),
            format!("👍 at {id}"),
            format!("lol to {id}"),
            format!("👍 to hi {id}"),
            format!("👍 to \" {id}"),
            format!("👍 to \"a\nb\" {id}"),
            format!("{} to {id}", "👍".repeat(17)),
            format!("👍 to {}", &id[..id.len() - 1]),
            format!("👍 to {id}A"),
            format!("👍 to {}", id.replace("zink:msg:", "zink:")),
            format!("👍 to \"{}\" {id}", "a".repeat(MAX_BODY_BYTES)),
            format!("thanks! {good}"),
        ]
        .into_iter()
        .map(String::into_bytes)
        .chain([vec![0xff, 0xfe], b"\xf0\x9f to zink:msg:".to_vec()])
        .collect();

        for body in bodies {
            // When
            let parsed = ReactionOp::parse(&body);

            // Then
            assert_eq!(parsed, None, "{:?}", String::from_utf8_lossy(&body));
        }
    }

    #[test]
    fn emoji__should_take_symbols_and_refuse_words() {
        // Given
        let taken = ["👍", "🇸🇪", "👩🏽‍❤️‍💋‍👨🏿", "1️⃣", "+1", "<3"];
        let refused = ["", "lol", "é", "👍 ", "a👍", "\u{7}"];

        // When / Then
        for raw in taken {
            assert!(raw.parse::<Emoji>().is_ok(), "{raw:?}");
        }
        for raw in refused {
            assert!(raw.parse::<Emoji>().is_err(), "{raw:?}");
        }
    }

    #[test]
    fn fold__should_keep_several_emoji_from_one_person() {
        // Given
        let held = BTreeSet::from([id(1)]);
        let (thumb, party) = (
            op("👍", ReactionVerb::To, id(1)),
            op("🎉", ReactionVerb::To, id(1)),
        );

        // When
        let folded = fold(
            &[sent(2, key(1), 1, &thumb), sent(3, key(1), 2, &party)],
            &held,
        );

        // Then
        let emoji: Vec<&str> = folded[&id(1)].iter().map(|r| r.emoji.as_str()).collect();
        assert_eq!(emoji, ["👍", "🎉"]);
    }

    #[test]
    fn fold__should_let_a_later_fro_remove_and_a_later_to_restore() {
        // Given
        let held = BTreeSet::from([id(1)]);
        let (add, remove) = (
            op("👍", ReactionVerb::To, id(1)),
            op("👍", ReactionVerb::Fro, id(1)),
        );
        let removed = [sent(2, key(1), 1, &add), sent(3, key(1), 2, &remove)];
        let restored = [
            sent(2, key(1), 1, &add),
            sent(3, key(1), 2, &remove),
            sent(4, key(1), 3, &add),
        ];

        // When
        let (after_fro, after_to) = (fold(&removed, &held), fold(&restored, &held));

        // Then: the restored reaction is the new message
        assert!(after_fro.is_empty());
        assert_eq!(after_to[&id(1)].len(), 1);
        assert_eq!(after_to[&id(1)][0].id, id(4));
    }

    #[test]
    fn fold__should_resolve_a_crossed_add_and_remove_the_same_in_any_order() {
        // Given: equal Lamport values — neither saw the other
        let held = BTreeSet::from([id(1)]);
        let (add, remove) = (
            op("👍", ReactionVerb::To, id(1)),
            op("👍", ReactionVerb::Fro, id(1)),
        );

        // When
        let one = fold(
            &[sent(2, key(1), 5, &add), sent(3, key(1), 5, &remove)],
            &held,
        );
        let other = fold(
            &[sent(3, key(1), 5, &remove), sent(2, key(1), 5, &add)],
            &held,
        );

        // Then: the higher id wins on both
        assert_eq!(one, other);
        assert!(one.is_empty());
    }

    #[test]
    fn fold__should_keep_two_persons_apart() {
        // Given
        let held = BTreeSet::from([id(1)]);
        let (add, remove) = (
            op("👍", ReactionVerb::To, id(1)),
            op("👍", ReactionVerb::Fro, id(1)),
        );

        // When: one adds, the other removes
        let folded = fold(
            &[sent(2, key(1), 1, &add), sent(3, key(2), 2, &remove)],
            &held,
        );

        // Then
        assert_eq!(folded[&id(1)].len(), 1);
        assert_eq!(folded[&id(1)][0].by, key(1));
    }

    #[test]
    fn fold__should_drop_a_reaction_whose_target_is_not_held() {
        // Given
        let held = BTreeSet::from([id(1)]);
        let stray = op("👍", ReactionVerb::To, id(9));

        // When
        let folded = fold(&[sent(2, key(1), 1, &stray)], &held);

        // Then
        assert!(folded.is_empty());
    }

    #[test]
    fn fold__should_attach_a_reaction_to_a_reaction() {
        // Given
        let held = BTreeSet::from([id(1), id(2), id(3)]);
        let (first, second) = (
            op("👍", ReactionVerb::To, id(1)),
            op("😂", ReactionVerb::To, id(2)),
        );

        // When
        let folded = fold(
            &[sent(2, key(1), 1, &first), sent(3, key(2), 2, &second)],
            &held,
        );

        // Then
        assert_eq!(folded[&id(1)][0].id, id(2));
        assert_eq!(folded[&id(2)][0].emoji.as_str(), "😂");
    }

    async fn client() -> (TestClient, TestTransport) {
        let net = TestTransport::new();
        let client = Client::with_transport(
            test_device(),
            TestStore::new(),
            ClientConfig::default(),
            TestClock::new(),
            TestWallClock::new(T0),
            net.clone(),
        )
        .await;
        (client, net)
    }

    /// A message sealed by `author` onto `client`'s heads and stored
    /// there, as if received.
    async fn receive(
        client: &TestClient,
        conversation: MessageId,
        author: &DeviceKey,
        body: Vec<u8>,
    ) -> MessageId {
        let dag = client.state.load_dag(conversation).await.expect("dag");
        let draft = MessageDraft {
            conversation: Some(conversation),
            parents: dag.heads(),
            recipients: vec![client.public_key()],
            seq: dag.next_seq(&author.public()),
            logical: dag.next_logical(),
            timestamp_ms: T0 + 1,
            plaintext: body,
            blobs: vec![],
        };
        let envelope = MessageEnvelope::seal(draft, author, &mut OsRng)
            .expect("seal")
            .envelope;
        client
            .state
            .store_envelope(conversation, &envelope, T0)
            .await
            .expect("store");
        envelope.id()
    }

    /// `client` in a conversation it opened with `peer`: the conversation
    /// and its genesis.
    async fn conversation_with(client: &TestClient, peer: &DeviceKey) -> MessageId {
        let staged = client
            .stage_send(
                &[Contact {
                    keys: vec![peer.public()],
                    relays: vec![],
                }],
                b"see you at 8".to_vec(),
                vec![],
            )
            .await
            .expect("stage");
        staged.conversation
    }

    #[tokio::test]
    async fn stage_reaction__should_put_my_reaction_on_the_target() {
        // Given
        let (me, _net) = client().await;
        let bob = DeviceKey::from_seed([2; 32]);
        let conversation = conversation_with(&me, &bob).await;

        // When
        let staged = me
            .stage_reaction(conversation, conversation, emoji("👍"), ReactionVerb::To)
            .await
            .expect("react");

        // Then: on the target, by me; the reaction message says what it is
        let history = me.history(conversation).await.expect("history");
        assert_eq!(
            history[0].reactions,
            vec![Reaction {
                emoji: emoji("👍"),
                by: me.public_key(),
                id: staged.id,
            }]
        );
        let reaction = history[1].reaction.as_ref().expect("a reaction");
        assert!(reaction.attached);
        assert_eq!(reaction.op.target, conversation);
        let body = String::from_utf8(history[1].body.clone().expect("body")).expect("utf8");
        assert!(body.starts_with("👍 to \"see you at 8\" "), "got: {body}");
    }

    #[tokio::test]
    async fn stage_reaction__should_refuse_a_target_the_conversation_does_not_hold() {
        // Given
        let (me, _net) = client().await;
        let conversation = conversation_with(&me, &DeviceKey::from_seed([2; 32])).await;

        // When
        let result = me
            .stage_reaction(conversation, id(9), emoji("👍"), ReactionVerb::To)
            .await;

        // Then
        assert!(matches!(result, Err(Error::InvalidInput(_))));
    }

    #[tokio::test]
    async fn history__should_let_a_sibling_device_take_my_reaction_back() {
        // Given: my reaction, and a recognized sibling
        let (me, _net) = client().await;
        let bob = DeviceKey::from_seed([2; 32]);
        let phone = DeviceKey::from_seed([3; 32]);
        me.recognize_device(&signed_record(
            &phone,
            "phone",
            0,
            mailbox_only("pp@203.0.113.5:5"),
        ))
        .await
        .expect("recognize");
        let conversation = conversation_with(&me, &bob).await;
        me.stage_reaction(conversation, conversation, emoji("👍"), ReactionVerb::To)
            .await
            .expect("react");

        // When: the sibling takes it back
        let fro = op("👍", ReactionVerb::Fro, conversation).body(None);
        receive(&me, conversation, &phone, fro).await;

        // Then
        let history = me.history(conversation).await.expect("history");
        assert!(history[0].reactions.is_empty());
    }

    #[tokio::test]
    async fn history__should_count_a_contacts_devices_as_one_person() {
        // Given: bob's reaction from one device
        let (me, _net) = client().await;
        let (laptop, phone) = (DeviceKey::from_seed([2; 32]), DeviceKey::from_seed([3; 32]));
        me.add_contact(
            &signed_record(&laptop, "bob", 0, mailbox_only("ll@203.0.113.5:5")),
            None,
        )
        .await
        .expect("add");
        me.add_contact(
            &signed_record(&phone, "bob phone", 0, mailbox_only("pp@203.0.113.5:5")),
            None,
        )
        .await
        .expect("add");
        let names = me.names().await.expect("names");
        let (into, from) = (
            names.person(&laptop.public()).expect("person").id,
            names.person(&phone.public()).expect("person").id,
        );
        me.merge_persons(into, from).await.expect("merge");
        let conversation = conversation_with(&me, &laptop).await;
        let to = op("👍", ReactionVerb::To, conversation).body(None);
        receive(&me, conversation, &laptop, to).await;

        // When: the same emoji from his other device
        let to = op("👍", ReactionVerb::To, conversation).body(None);
        let latest = receive(&me, conversation, &phone, to).await;

        // Then: one reaction, the latest message
        let history = me.history(conversation).await.expect("history");
        assert_eq!(history[0].reactions.len(), 1);
        assert_eq!(history[0].reactions[0].id, latest);
    }

    #[tokio::test]
    async fn conversations__should_not_count_preview_or_lift_a_reaction() {
        // Given: a conversation I have read
        let (me, _net) = client().await;
        let bob = DeviceKey::from_seed([2; 32]);
        let conversation = conversation_with(&me, &bob).await;
        me.mark_conversation_read(conversation).await.expect("read");

        // When: a reaction arrives
        let to = op("👍", ReactionVerb::To, conversation).body(None);
        receive(&me, conversation, &bob, to).await;

        // Then
        let summary = me.conversations().await.expect("list").remove(0);
        assert_eq!(summary.unread, 0);
        assert_eq!(summary.last_timestamp_ms, T0);
        let last = summary.last.expect("preview");
        assert_eq!(last.body.as_deref(), Some(b"see you at 8".as_slice()));
    }

    #[tokio::test]
    async fn conversations__should_count_a_message_that_follows_a_read_reaction() {
        // Given: a reaction, read
        let (me, _net) = client().await;
        let bob = DeviceKey::from_seed([2; 32]);
        let conversation = conversation_with(&me, &bob).await;
        let to = op("👍", ReactionVerb::To, conversation).body(None);
        receive(&me, conversation, &bob, to).await;
        me.mark_conversation_read(conversation).await.expect("read");

        // When: a message and another reaction arrive
        receive(&me, conversation, &bob, b"ok".to_vec()).await;
        let to = op("🎉", ReactionVerb::To, conversation).body(None);
        receive(&me, conversation, &bob, to).await;

        // Then
        let summary = me.conversations().await.expect("list").remove(0);
        assert_eq!(summary.unread, 1);
    }

    #[tokio::test]
    async fn reaction_target__should_say_whose_message_it_is_and_quote_it() {
        // Given: my message, and bob's reaction to it
        let (me, _net) = client().await;
        let bob = DeviceKey::from_seed([2; 32]);
        let conversation = conversation_with(&me, &bob).await;
        let to = op("👍", ReactionVerb::To, conversation).body(None);
        let reaction = receive(&me, conversation, &bob, to).await;

        // When
        let mine = me.reaction_target(conversation, conversation).await;
        let his = me.reaction_target(conversation, reaction).await;
        let missing = me.reaction_target(conversation, id(9)).await;

        // Then
        let mine = mine.expect("held");
        assert_eq!(mine.sender, me.public_key());
        assert_eq!(mine.quote, "see you at 8");
        assert!(!mine.is_reaction && !mine.has_blobs);
        let his = his.expect("held");
        assert!(his.is_reaction);
        assert_eq!(his.quote, "👍");
        assert!(missing.is_none());
    }

    #[tokio::test]
    async fn history__should_mark_a_reaction_to_a_missing_message_unattached() {
        // Given
        let (me, _net) = client().await;
        let bob = DeviceKey::from_seed([2; 32]);
        let conversation = conversation_with(&me, &bob).await;

        // When
        let stray = op("👍", ReactionVerb::To, id(9)).body(None);
        receive(&me, conversation, &bob, stray).await;

        // Then
        let history = me.history(conversation).await.expect("history");
        assert!(!history[1].reaction.as_ref().expect("a reaction").attached);
        assert!(history.iter().all(|message| message.reactions.is_empty()));
    }
}
