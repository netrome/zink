//! The app's command layer, shared by every shell (project 11 S5): one
//! long-lived client and the structured DTO commands (`zink-app-dto`) the
//! UI renders from the *stored DAG*. A shell owns only what genuinely
//! differs between platforms — the three edge traits below — and forwards
//! each command here: Tauri through `#[tauri::command]` functions, the web
//! shell by name, in-process.
//!
//! Builds for native and for wasm32. Nothing here names a runtime, a
//! window, or a filesystem.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::sync::{Arc, Mutex};

use data_encoding::BASE64;
use zink_app_dto::{
    AddPreview, AppState, BlobInfo, ContactRow, Conversation, ConversationMembers, DeviceCard,
    DeviceRow, FriendLens, Inbox, Key, LabelConflict, MailboxAnswers, MemberRow, Message,
    OutgoingImage, PersonInfo, PersonPage, PersonRef, QrPayload, Reaction, RecordPreview,
    RelayOffer, RelayRow, SiblingOffer, StrangerInfo, SubjectAsk, UnknownMember, WhoIsCandidate,
    WhoIsReport,
};
use zink_client::{
    Client, Error, Names, PersonEntry, PersonId, PresenceEvent, ReactionOp, ReactionVerb,
    RecordMatch, RecordUpdate, RelaySource, ResolvedName, hex,
};
use zink_protocol::{
    BlobDraft, BlobHash, BlobKind, ContactRecord, MessageId, PublicKey, RelayEntry, WakeUrl,
};

/// Everything a shell provides, as one bound. Blanket-implemented.
pub trait Edge: Emit + Notify + Locate + Clone {}
impl<T: Emit + Notify + Locate + Clone> Edge for T {}

/// Tell the UI that stored messages changed, so it re-renders from the
/// store.
pub trait Emit: Send + Sync + 'static {
    /// `count` messages arrived or changed state. A hint, not a payload.
    fn new_messages(&self, count: usize);
    /// A contact came online or went: the `online` command answers
    /// differently now. A hint, not a payload.
    fn presence_changed(&self);
}

/// Show a local notification — composed here from locally decrypted
/// content, never from anything a push carried.
pub trait Notify: Send + Sync + 'static {
    /// Whether the user is already looking at the app, so a notification
    /// would only be noise.
    fn watching(&self) -> bool;
    /// Best-effort: a notification that cannot be shown is dropped.
    fn notify(&self, notice: Notice);
}

/// A local notification about one message.
#[derive(Clone, Debug)]
pub struct Notice {
    pub title: String,
    pub body: String,
    /// The conversation it is in, hex: what a tap opens.
    pub conversation: String,
}

/// Where this install keeps its device key: what `Client::open_or_create`
/// takes — a key-file path natively, a database name in a browser. Asked
/// once, on first use; an error surfaces on the command that needed the
/// client.
pub trait Locate: Send + Sync + 'static {
    fn key_location(&self) -> Result<String, String>;
}

/// The one `Client` for the app's lifetime, created on first use, and the
/// commands over it. A single instance means a single endpoint and no two
/// commands racing first-run key creation or the state. `subscribed`
/// tracks which home relays already have a live-delivery task; `notified`
/// dedups notifications by message id (with several home relays, more
/// than one loop can deliver the same message).
pub struct Commands<E> {
    edge: E,
    client: tokio::sync::OnceCell<Arc<Client>>,
    subscribed: Mutex<HashSet<String>>,
    notified: Arc<Mutex<HashSet<[u8; 32]>>>,
    /// The device's wake URL as the shell last gave it (`set_wake_url`),
    /// kept here so a client opened later starts with it.
    wake_url: Mutex<Option<WakeUrl>>,
    /// What `wake` drained and `settle` has not yet healed.
    unsettled: Mutex<Vec<zink_client::Received>>,
}

impl<E: Edge> Commands<E> {
    pub fn new(edge: E) -> Self {
        Commands {
            edge,
            client: tokio::sync::OnceCell::new(),
            subscribed: Mutex::default(),
            notified: Arc::default(),
            wake_url: Mutex::default(),
            unsettled: Mutex::default(),
        }
    }

    /// The client with its live-delivery loops running: what every command
    /// the UI issues works on.
    async fn client(&self) -> Result<Arc<Client>, String> {
        let client = self.opened().await?;
        self.spawn_subscriptions(&client).await;
        Ok(client)
    }

    /// The client, opened on first use, without starting live delivery.
    async fn opened(&self) -> Result<Arc<Client>, String> {
        let client = self
            .client
            .get_or_try_init(|| async {
                let key = self.edge.key_location()?;
                // Rendered via the De1 edge shim, keeping the closure's error
                // type `String` like the rest of this layer.
                let client = Client::open_or_create(&key)
                    .await
                    .map(Arc::new)
                    .map_err(String::from)?;
                // Before anything registers: a register without the wake
                // URL would clear the one the relays hold.
                client.set_wake_url(self.wake_url.lock().expect("wake url lock").clone());
                // Direct delivery (D5): a peer hands the message straight to
                // this device, so there is no mailbox and no nudge — this sink
                // is the only live signal. Treated exactly like a nudge drain:
                // render + notify at once, then heal (auto-sync/who-is/re-wrap)
                // and render again, since healing may pull in the ancestors that
                // make the conversation whole.
                let sink_edge = self.edge.clone();
                let sink_notified = self.notified.clone();
                let sink_client = client.clone();
                client.on_direct_delivery(move |messages| {
                    sink_edge.new_messages(messages.len());
                    let (edge, client) = (sink_edge.clone(), sink_client.clone());
                    let notified = sink_notified.clone();
                    n0_future::task::spawn(async move {
                        notify_arrivals(&edge, &client, &notified, &messages).await;
                        client.after_direct(&messages).await;
                        edge.new_messages(messages.len());
                    });
                });
                // Presence (project 13). Receiving: a contact's dot changed —
                // the UI re-asks who is online. A stranger's ping is nothing
                // to this app (presence.md §4). Sending: the loop runs for
                // the app's lifetime and does nothing until the UI says the
                // user is here (`set_foreground`).
                let presence_edge = self.edge.clone();
                client.on_presence(move |event| match event {
                    PresenceEvent::Online(_) | PresenceEvent::Offline(_) => {
                        presence_edge.presence_changed();
                    }
                    PresenceEvent::Stranger(_) => {}
                });
                let pinging = client.clone();
                n0_future::task::spawn(async move {
                    pinging.presence_loop().await;
                });
                // Re-push the avatar ciphertext once per app run (D1d): relay
                // caches expire (30-day TTL) and the publisher is the only
                // source. Best-effort, off the first command's path.
                let push = client.clone();
                n0_future::task::spawn(async move {
                    push.push_avatar().await;
                });
                Ok::<_, String>(client)
            })
            .await?
            .clone();
        Ok(client)
    }

    /// One live-delivery task per home relay (C4b): the subscription loop
    /// drains on nudges and reconnects forever; each non-empty drain tells
    /// the UI (which re-renders from the store) and posts local
    /// notifications (C4c). Called on every command — the `subscribed`
    /// set makes it spawn-once, and relays added later (set_profile) get
    /// picked up on the next call.
    async fn spawn_subscriptions(&self, client: &Arc<Client>) {
        for relay in client.home_relays().await {
            let mut subscribed = self.subscribed.lock().expect("subscribed lock");
            if !subscribed.insert(relay.mailbox.clone()) {
                continue;
            }
            drop(subscribed);
            let (edge, client) = (self.edge.clone(), client.clone());
            let notified = self.notified.clone();
            n0_future::task::spawn(async move {
                let on_new_client = client.clone();
                client
                    .subscribe(&relay, move |messages| {
                        edge.new_messages(messages.len());
                        // Notifying reads the store (async since project 9), so
                        // it runs on its own task; `notified` dedupes.
                        let (edge, client) = (edge.clone(), on_new_client.clone());
                        let notified = notified.clone();
                        n0_future::task::spawn(async move {
                            notify_arrivals(&edge, &client, &notified, &messages).await;
                        });
                    })
                    .await;
            });
        }
    }

    pub async fn app_state(&self) -> Result<AppState, String> {
        let client = self.client().await?;
        let record = match client.my_record().await {
            Ok(record) => Some(qr_payload(&record)?),
            Err(_) => None, // no profile yet — the UI shows the setup form
        };
        Ok(AppState {
            my_key: key_dto(&client.public_key()),
            name: client.profile_name().await,
            device_label: client.device_label().await,
            // The full specs (`dial[#relay-url]`): these round-trip through the
            // profile form back into set_profile — a bare dial string would
            // silently drop the relay URL on a re-save (D0b). All of them now
            // (U5 multi-relay), not just the first.
            relays: client.home_relay_specs().await,
            // One row per PERSON (S2/S3, cluster-first): the people list and
            // the picker render the lens, never the per-device entries.
            contacts: {
                let mut rows = Vec::new();
                let names = client.names().await?;
                for person in names.persons() {
                    let keys: Vec<PublicKey> = person.keys().into_iter().collect();
                    let first = person
                        .members
                        .first()
                        .and_then(|(_, record)| record.keys.first().copied());
                    let mut vouched = false;
                    for key in &keys {
                        vouched |= client.vouches(key).await;
                    }
                    let mut disavowals = Vec::new();
                    for &key in &keys {
                        disavowals.extend(disavowal_lines(&client, key).await?);
                    }
                    let mut self_name = None;
                    for (_, record) in &person.members {
                        if self_name.is_none() {
                            self_name = client.self_claims(record).await.name;
                        }
                    }
                    rows.push(ContactRow {
                        id: person.id.to_string(),
                        petname: person.label.clone(),
                        hint: names.hint(person),
                        self_name,
                        key: first.map(|key| key_dto(&key)).unwrap_or_default(),
                        keys: keys.iter().map(key_dto).collect(),
                        members: person.members.len(),
                        vouched,
                        disavowals,
                    });
                }
                rows
            },
            record,
            devices: client
                .recognized_devices()
                .await
                .into_iter()
                .map(|(key, record)| DeviceRow {
                    name: record
                        .self_claimed_name()
                        .map(str::to_string)
                        .unwrap_or_else(|| hex::encode(&key.0)[..8].to_string()),
                    key: key_dto(&key),
                })
                .collect(),
            presence: client.presence_enabled().await,
        })
    }

    /// The contact device keys that said "here" within their TTL — what the
    /// UI draws online markers from. Positive evidence only: a key missing
    /// here is not known to be offline.
    pub async fn online(&self) -> Result<Vec<Key>, String> {
        let client = self.client().await?;
        Ok(client.online().iter().map(key_dto).collect())
    }

    /// The UI's statement that the user is looking at the app, or stopped.
    /// The UI is the one place every shell shares that can see it.
    pub async fn set_foreground(&self, foreground: bool) -> Result<(), String> {
        self.client().await?.set_foreground(foreground);
        Ok(())
    }

    /// Turn telling contacts "I'm here" on or off, for this device.
    pub async fn set_presence(&self, enabled: bool) -> Result<(), String> {
        Ok(self.client().await?.set_presence_enabled(enabled).await?)
    }

    /// Vouch for a contact entry, by its device key (D4c): share your name
    /// for them with anyone who
    /// asks you about them. Explicit — nothing vouches on add.
    pub async fn vouch(&self, key: String) -> Result<(), String> {
        let client = self.client().await?;
        client.vouch(parse_key(&key)?).await?;
        Ok(())
    }

    /// Withdraw a vouch: it stops being served; fresh answers replace it away.
    pub async fn unvouch(&self, key: String) -> Result<(), String> {
        let client = self.client().await?;
        client.unvouch(parse_key(&key)?).await?;
        Ok(())
    }

    /// Repudiate a key (D4c): published in your record and served with your
    /// answers — the friend-assisted recovery's second act, and the
    /// lost-device act on your own devices. Advisory: observers decide.
    pub async fn repudiate_key(&self, key: String) -> Result<(), String> {
        let client = self.client().await?;
        client.repudiate(PublicKey(hex::parse32(&key)?)).await?;
        Ok(())
    }

    /// Un-recognize a device, locally only (D4c): losing interest is not the
    /// same as declaring it compromised — that is `repudiate_key`.
    pub async fn unrecognize_device(&self, key: String) -> Result<(), String> {
        let client = self.client().await?;
        client
            .unrecognize_device(&PublicKey(hex::parse32(&key)?))
            .await;
        Ok(())
    }

    /// Decode a `ZINK:` payload for the pair-mode confirm (D3e) — nothing is
    /// stored or signed here; this is what the fingerprint check renders.
    pub async fn inspect_record(&self, payload: String) -> Result<RecordPreview, String> {
        let record = ContactRecord::from_qr_string(&payload).map_err(|e| format!("record: {e}"))?;
        let key = record
            .keys
            .first()
            .ok_or("record has no keys".to_string())?;
        Ok(RecordPreview {
            name: record.self_claimed_name().map(str::to_string),
            key: key_dto(key),
        })
    }

    /// The one-way "recognize this device as me" act (D3e, multi-device.md §3)
    /// — called only after the UI's explicit fingerprint confirm. Fires an
    /// opportunistic re-wrap pull afterward (D3d): if the sibling has already
    /// recognized this device back, pre-pairing history becomes readable now;
    /// if not, it declines harmlessly.
    pub async fn recognize_device(&self, payload: String) -> Result<String, String> {
        let record = ContactRecord::from_qr_string(&payload).map_err(|e| format!("record: {e}"))?;
        let client = self.client().await?;
        client.recognize_device(&record).await?;
        let name = record
            .self_claimed_name()
            .unwrap_or("your device")
            .to_string();
        let rewrapper = client.clone();
        let edge = self.edge.clone();
        n0_future::task::spawn(async move {
            let healed = rewrapper.rewrap_backlog().await;
            if healed > 0 {
                edge.new_messages(healed);
            }
        });
        Ok(name)
    }

    /// Introduce this device's siblings to a conversation now (D3c sugar): an
    /// empty-body message — send-to-self appends the devices, and the signed
    /// recipients list is the announcement. Purely optional; the next organic
    /// message would do the same.
    pub async fn introduce_devices(&self, conversation: String) -> Result<(), String> {
        let client = self.client().await?;
        if client.recognized_devices().await.is_empty() {
            return Err("no recognized devices — pair one first".into());
        }
        let conversation = parse_id(&conversation)?;
        let resolved = client.reply_contacts(conversation).await?;
        if resolved
            .contacts
            .iter()
            .all(|contact| contact.relays.is_empty())
        {
            return Err("no routable participants".into());
        }
        client
            .send_in(conversation, &resolved.contacts, Vec::new(), vec![])
            .await?;
        Ok(())
    }

    /// Save name + home relays (U5 multi-relay: the full set replaces the old),
    /// register the mailboxes there, return the QR. `device_label` is the
    /// optional qualifier beside the name ("phone", "laptop" — SPEC §3.2,
    /// S1's two calm questions); empty keeps the current one.
    /// (`rename_all`: tauri v2 expects camelCase invoke keys by default, and
    /// the webview sends this arg as `device_label` — without the attribute
    /// the Option silently arrives `None`.)
    pub async fn set_profile(
        &self,
        name: String,
        relays: Vec<String>,
        device_label: Option<String>,
    ) -> Result<QrPayload, String> {
        let client = self.client().await?;
        client.set_profile(&name, &relays).await?;
        if let Some(label) = device_label.filter(|label| !label.trim().is_empty()) {
            client.set_device_label(&label).await?;
        }
        // Best-effort (R4, 5-relay-lifecycle §8): the profile is saved and the
        // QR must render even when the relay is unreachable — that QR is the
        // recovery artifact. An unreachable own relay surfaces through the
        // send/recv paths (R3), not by walling off the save.
        if let Err(error) = client.register_at_home_relays().await {
            tracing::warn!(%error, "relay registration failed; profile saved anyway");
        }
        // The relay may be new — give it its live-delivery task right away.
        self.spawn_subscriptions(&client).await;
        qr_payload(&client.my_record().await?)
    }

    /// Add a contact from a scanned or pasted `ZINK:` payload, as someone
    /// new or — with `device_of`, a person id — as another device of
    /// someone already here. Returns the person it became.
    pub async fn add_contact(
        &self,
        payload: String,
        petname: Option<String>,
        device_of: Option<String>,
    ) -> Result<PersonRef, String> {
        let record = ContactRecord::from_qr_string(&payload).map_err(|e| format!("record: {e}"))?;
        let client = self.client().await?;
        let owner = owner(&client, device_of).await?;
        client.add_contact(&record, given(petname)).await?;
        placed(&client, &record, owner).await
    }

    /// Triage a scanned/pasted payload before storing (R1): the UI routes on
    /// `updates` — `Some(name)` opens the update-confirm card, `None` flows
    /// to the plain add, by way of a question when `same_name` finds the name
    /// taken. `petname` is the name the user typed for them, if any. An ambiguous record (spans two contacts) errors here
    /// with the same message storing it would produce.
    pub async fn preview_contact(
        &self,
        payload: String,
        petname: Option<String>,
    ) -> Result<AddPreview, String> {
        let record = ContactRecord::from_qr_string(&payload).map_err(|e| format!("record: {e}"))?;
        let client = self.client().await?;
        let names = client.names().await?;
        match client.preview_contact(&record).await? {
            RecordMatch::New { suggested_petname } => {
                // A device with no home relay is offered the new person's
                // (S9): theirs is the one relay we know lets them be
                // reached, and often the only one a newcomer has heard of.
                let adoptable_relays = if client.home_relays().await.is_empty() {
                    record.relays.iter().map(relay_offer).collect()
                } else {
                    vec![]
                };
                let name = given(petname).or(suggested_petname);
                Ok(AddPreview {
                    updates: None,
                    changes: vec![],
                    same_name: same_name(&names, name.as_deref()),
                    name,
                    adoptable_relays,
                })
            }
            RecordMatch::Update(update) => Ok(AddPreview {
                name: update.new_name.clone(),
                changes: change_lines(&update),
                updates: Some(
                    record
                        .keys
                        .iter()
                        .find_map(|key| names.of(key))
                        .unwrap_or(update.petname),
                ),
                same_name: vec![],
                adoptable_relays: vec![],
            }),
            RecordMatch::Ambiguous { petnames } => Err(format!(
                "record shares keys with multiple contacts ({}) — not stored",
                petnames.join(", ")
            )),
        }
    }

    /// Ask the relays a contact's record names for a mailbox of our own
    /// (S9) — the confirmed half of adopting them. Saves nothing: the
    /// relays that said yes come back as specs for `set_profile`, the rest
    /// as lines saying which and why. A relay decides for itself who it
    /// serves, so a refusal is an answer, not a failure of this call.
    pub async fn request_mailboxes(&self, payload: String) -> Result<MailboxAnswers, String> {
        let record = ContactRecord::from_qr_string(&payload).map_err(|e| format!("record: {e}"))?;
        let client = self.client().await?;
        let outcomes = client.register_at(&record.relays).await;
        let mut answers = MailboxAnswers {
            granted: vec![],
            declined: vec![],
        };
        for (relay, outcome) in record.relays.iter().zip(outcomes) {
            let label = relay_offer(relay).label;
            match outcome {
                Ok(()) => answers.granted.push(relay.to_spec()),
                Err(Error::MailboxRefused(_)) => answers.declined.push(format!(
                    "{label} refused: its operator decides who gets a mailbox there"
                )),
                Err(error) => answers.declined.push(format!(
                    "{label} could not be reached from this device ({error})"
                )),
            }
        }
        Ok(answers)
    }

    /// The confirmed update act (R1): replace the overlapped contact's stored
    /// record with the scanned one. The petname is untouched — renaming lives
    /// on the person page.
    pub async fn update_contact(&self, payload: String) -> Result<String, String> {
        let record = ContactRecord::from_qr_string(&payload).map_err(|e| format!("record: {e}"))?;
        let client = self.client().await?;
        client.update_contact(&record).await?;
        Ok(placed(&client, &record, None).await?.label)
    }

    /// Rename a contact entry, by its device key — set my petname for that
    /// device (my lens, U4). Local only; sharing a name with friends is the
    /// separate, explicit `vouch`.
    pub async fn rename_contact(&self, key: String, new: String) -> Result<(), String> {
        let client = self.client().await?;
        client.rename(parse_key(&key)?, &new).await?;
        Ok(())
    }

    /// Set a local photo for a contact (U6, my lens): a webview-downscaled
    /// image, stored plaintext on this device only — never published, never a
    /// claim. It overrides the resolved self-claim everywhere `avatar` is shown.
    pub async fn set_local_avatar(&self, key: String, image: String) -> Result<(), String> {
        let image = BASE64
            .decode(image.as_bytes())
            .map_err(|e| format!("decode avatar: {e}"))?;
        if !looks_like_image(&image) {
            return Err("that file does not look like an image".into());
        }
        let client = self.client().await?;
        client
            .set_local_avatar(PublicKey(hex::parse32(&key)?), image)
            .await?;
        Ok(())
    }

    /// Drop the local photo for a contact — their self-claimed avatar shows
    /// again. A standing share is withdrawn with it.
    pub async fn clear_local_avatar(&self, key: String) -> Result<(), String> {
        let client = self.client().await?;
        client
            .clear_local_avatar(PublicKey(hex::parse32(&key)?))
            .await;
        Ok(())
    }

    /// Share my photo of a contact with friends who ask about them (project 7
    /// S5) — the explicit act beside the vouch; the toggle copy owns what it
    /// publishes.
    pub async fn share_avatar(&self, key: String) -> Result<(), String> {
        let client = self.client().await?;
        client.share_avatar(PublicKey(hex::parse32(&key)?)).await?;
        Ok(())
    }

    /// Stop sharing my photo of a contact — observers replace it away on
    /// their next freshness pull, like a withdrawn vouch.
    pub async fn unshare_avatar(&self, key: String) -> Result<(), String> {
        let client = self.client().await?;
        client.unshare_avatar(PublicKey(hex::parse32(&key)?)).await;
        Ok(())
    }

    /// A friend's shared photo of a subject (S5), base64 — the friends-lens
    /// row face ("as they tell you"). `None` while unfetchable: display data
    /// is best-effort, and it never replaces my override or their self-claim.
    pub async fn friend_avatar(
        &self,
        subject: String,
        friend: String,
    ) -> Result<Option<String>, String> {
        let client = self.client().await?;
        let bytes = client
            .shared_avatar(
                PublicKey(hex::parse32(&subject)?),
                PublicKey(hex::parse32(&friend)?),
            )
            .await?;
        Ok(bytes.map(|bytes| BASE64.encode(&bytes)))
    }

    /// The person page for a contact person, by opaque person id (project 7
    /// S3; ids identify, labels display). Renders **local stores only** —
    /// opening a page never queries anyone; the page's network acts
    /// (`page_refresh`, `ask_friend`, `who_is`) are separate, explicit
    /// commands.
    pub async fn person_page(&self, id: String) -> Result<PersonPage, String> {
        let client = self.client().await?;
        let person = client.person_by_id(id.parse()?).await?;
        person_page_dto(&client, person).await
    }

    /// The page for a bare key (S3): a key belonging to a person lands on that
    /// person's page; anything else renders the stranger variant — everything
    /// this device already believes, plus the acts. Own keys live in Me.
    pub async fn key_page(&self, key: String) -> Result<PersonPage, String> {
        let client = self.client().await?;
        let subject = PublicKey(hex::parse32(&key)?);
        if client.own_keys().await.contains(&subject) {
            return Err("this key is you — see the Me tab".into());
        }
        if let Some(person) = client.names().await?.person(&subject) {
            return person_page_dto(&client, person.clone()).await;
        }
        stranger_page_dto(&client, subject).await
    }

    /// The page-open subject-refresh (S3): rate-limited, and it only ever asks
    /// the subject about themself — no third party learns the page was opened;
    /// a stranger's keys are a no-op. Returns whether fresh data landed (the
    /// UI re-fetches the page when true).
    pub async fn page_refresh(&self, keys: Vec<String>) -> Result<bool, String> {
        let client = self.client().await?;
        let mut healed = false;
        for key in keys {
            healed |= client.refresh_contact(PublicKey(hex::parse32(&key)?)).await;
        }
        Ok(healed)
    }

    /// The per-friend lens ask (S3): `who_is_among` scoped to exactly one
    /// friend (by key), about each of the person's keys. The friend learns you asked —
    /// the UI copy says so plainly; nobody else is dialed.
    pub async fn ask_friend(
        &self,
        keys: Vec<String>,
        friend: String,
    ) -> Result<WhoIsReport, String> {
        let client = self.client().await?;
        let responder = parse_key(&friend)?;
        if client.names().await?.person(&responder).is_none() {
            return Err("only a contact can be asked".into());
        }
        let (mut answers, mut asked, mut unreachable) = (0, 0, 0);
        for key in keys {
            let subject = PublicKey(hex::parse32(&key)?);
            let outcome = client.who_is_among(subject, &[responder]).await?;
            answers += outcome.answers.len();
            asked = asked.max(outcome.asked);
            unreachable = unreachable.max(outcome.unreachable);
        }
        Ok(WhoIsReport {
            answers,
            asked,
            unreachable,
            contact: None,
            candidates: vec![],
            disavowals: vec![],
        })
    }

    /// Delete a person from this device: their entries and what I made of
    /// them. Chats stay; it blocks nobody and publishes nothing.
    pub async fn delete_person(&self, id: String) -> Result<(), String> {
        let client = self.client().await?;
        Ok(client.delete_person(id.parse()?).await?)
    }

    /// Rename a person — my lens (S2). Local only.
    pub async fn rename_person(&self, id: String, new: String) -> Result<(), String> {
        let client = self.client().await?;
        Ok(client.rename_person(id.parse()?, &new).await?)
    }

    /// Merge one person into another — the explicit clustering act (S2):
    /// evidence offers, this act decides. `into` / `from` are opaque person
    /// ids (ids identify; labels display).
    pub async fn merge_persons(&self, into: String, from: String) -> Result<(), String> {
        let client = self.client().await?;
        client.merge_persons(into.parse()?, from.parse()?).await?;
        Ok(())
    }

    /// Split a member device, by its key, back out to its own person (S2) —
    /// the undo of a merge. Returns the split-off person's label.
    pub async fn split_person(&self, member: String) -> Result<String, String> {
        let client = self.client().await?;
        Ok(client.split_person(parse_key(&member)?).await?.label)
    }

    /// Set (or clear, with an empty list) the manual relay override for a
    /// contact entry, by its device key (R5) — the person page's escape hatch when their record is
    /// stale and a rescan isn't at hand.
    pub async fn set_relay_override(&self, key: String, relays: Vec<String>) -> Result<(), String> {
        let client = self.client().await?;
        Ok(client.set_relay_override(parse_key(&key)?, &relays).await?)
    }

    /// The conversation list, rendered from the stored DAG (not from a recv).
    pub async fn conversations(&self) -> Result<Inbox, String> {
        let client = self.client().await?;
        // The whole own cluster is "me" (D3c): a conversation is never
        // "with mårten laptop".
        let own = client.own_keys().await;
        // Unknown senders are quarantined into a bounded requests queue by the
        // client core (groups.md §6), so CLI and app cannot drift on the rule.
        let inbox = zink_client::triage(client.conversations().await?);
        let dropped = inbox.dropped;
        let mut conversations = Vec::new();
        let mut requests = Vec::new();
        for summary in inbox.conversations.iter().chain(inbox.requests.iter()) {
            let row = conversation_row(&client, &own, summary).await?;
            if row.request {
                requests.push(row);
            } else {
                conversations.push(row);
            }
        }
        Ok(Inbox {
            conversations,
            requests,
            dropped,
        })
    }

    /// The members panel (project 6 S2): every current member labelled, the
    /// header label re-derived, and the ids of the people among the members —
    /// what the add-picker excludes. Membership is heads-based (groups.md §2);
    /// unknown keys label as short hex (the wild-key panel owns their flow).
    pub async fn conversation_members(
        &self,
        conversation: String,
    ) -> Result<ConversationMembers, String> {
        let client = self.client().await?;
        let id = parse_id(&conversation)?;
        let membership: Vec<PublicKey> = client.membership(id).await?.into_iter().collect();
        let own = client.own_keys().await;
        let other_keys: Vec<PublicKey> = membership
            .iter()
            .copied()
            .filter(|key| !own.contains(key))
            .collect();
        // Rows navigate to the person page by key (S4); the merged "you" row
        // is an own cluster, not one identifier — Me is its page.
        let mut members = vec![MemberRow {
            label: "you".to_string(),
            key: None,
        }];
        members.extend(client.participant_rows(&other_keys).await?.into_iter().map(
            |(key, label)| MemberRow {
                label,
                key: Some(key_dto(&key)),
            },
        ));
        let persons = client
            .persons()
            .await?
            .into_iter()
            .filter(|person| person.keys().iter().any(|key| membership.contains(key)))
            .map(|person| person.id.to_string())
            .collect();
        // Label precedence (S6): my local name outranks the participant
        // default, here exactly as in the rows — one rule, or headers and
        // lists would disagree.
        let local_name = client.conversation_name(id).await;
        let others: Vec<String> = members
            .iter()
            .filter(|row| row.key.is_some())
            .map(|row| row.label.clone())
            .collect();
        Ok(ConversationMembers {
            label: local_name
                .clone()
                .unwrap_or_else(|| conversation_label(&others)),
            local_name,
            members,
            persons,
        })
    }

    /// Set or clear my local name for a conversation (project 6 S6) — my
    /// lens, this device only, never transmitted. Blank clears.
    pub async fn name_conversation(
        &self,
        conversation: String,
        name: String,
    ) -> Result<(), String> {
        let client = self.client().await?;
        let id = parse_id(&conversation)?;
        let name = name.trim();
        client
            .set_conversation_name(id, (!name.is_empty()).then_some(name))
            .await?;
        Ok(())
    }

    /// The conversations a person is in (project 6 S2): membership intersects
    /// their key cluster. Newest-first, like `conversations`.
    pub async fn person_conversations(&self, id: String) -> Result<Vec<Conversation>, String> {
        let client = self.client().await?;
        let own = client.own_keys().await;
        // The whole person (S2): any member device's key counts.
        let keys: Vec<PublicKey> = client
            .person_by_id(id.parse()?)
            .await?
            .keys()
            .into_iter()
            .collect();
        let mut rows = Vec::new();
        for summary in client.conversations().await? {
            if summary.participants.iter().any(|key| keys.contains(key)) {
                rows.push(conversation_row(&client, &own, &summary).await?);
            }
        }
        Ok(rows)
    }

    /// The stored conversations whose people-set is exactly the given person ids —
    /// the draft view's discovery list ("you already have N with these people").
    /// People, not keys: the own cluster counts as "me", a contact matches
    /// through any key of their cluster, and a conversation holding a key that
    /// is neither is not a match. Newest-first, like `conversations`.
    pub async fn conversations_with(&self, to: Vec<String>) -> Result<Vec<Conversation>, String> {
        let client = self.client().await?;
        let picked = parse_persons(&to)?;
        if picked.is_empty() {
            return Ok(vec![]);
        }
        let own = client.own_keys().await;
        let mut allowed = own.clone();
        let mut clusters = Vec::new();
        for id in picked {
            let keys = client.person_by_id(id).await?.keys();
            allowed.extend(keys.iter().copied());
            clusters.push(keys);
        }
        let mut rows = Vec::new();
        for summary in client.conversations().await? {
            let every_member_picked = summary.participants.iter().all(|key| allowed.contains(key));
            let every_pick_member = clusters
                .iter()
                .all(|keys| keys.iter().any(|key| summary.participants.contains(key)));
            if every_member_picked && every_pick_member {
                rows.push(conversation_row(&client, &own, &summary).await?);
            }
        }
        Ok(rows)
    }

    /// One conversation's messages, linearized, petname-labelled. With
    /// `unattached`, a reaction whose target is not held here is a row of
    /// text like any other (project 17); otherwise it shows nowhere.
    pub async fn messages(
        &self,
        conversation: String,
        unattached: bool,
    ) -> Result<Vec<Message>, String> {
        // A message owed longer than this is rendered "can't reach their
        // relay" instead of "sending…" (R3) — long enough that a relay restart
        // or a slow flush never alarms, short enough to be actionable. Edge
        // policy, deliberately not in the client.
        const STUCK_AFTER_MS: u64 = 10 * 60 * 1000;
        let now_ms = now_ms();
        let client = self.client().await?;
        let conversation = parse_id(&conversation)?;
        // Rendering is reading (S7): this command runs on open and on every
        // arrival while the chat is showing, which is exactly the unread
        // marker's truth. The side effect is this layer's policy — the client
        // API stays an explicit `mark_conversation_read`. Best-effort: a
        // failed marker never blocks the render.
        let _ = client.mark_conversation_read(conversation).await;
        let names = client.names().await?;
        let me = client.public_key();
        // Own sibling devices (D3c): label by their self-claimed name, and
        // never flag them as unknown senders — they are this person.
        let devices = client.recognized_devices().await;
        let device_name = |key: &PublicKey| {
            devices.iter().find(|(k, _)| k == key).map(|(_, record)| {
                record
                    .self_claimed_name()
                    .map(str::to_string)
                    .unwrap_or_else(|| hex::encode(&key.0)[..8].to_string())
            })
        };
        let history = client.history(conversation).await?;
        // What stands on each reaction, for the reactions to reactions.
        let on_reactions: BTreeMap<MessageId, Vec<zink_client::Reaction>> = history
            .iter()
            .filter(|message| message.reaction.is_some() && !message.reactions.is_empty())
            .map(|message| (message.id, message.reactions.clone()))
            .collect();
        let by = |key: &PublicKey| {
            if *key == me {
                "me".to_string()
            } else {
                label(&names, key)
            }
        };
        Ok(history
            .into_iter()
            // Op frames render as nothing in the chat (lens-sync.md §2) —
            // whatever the author; effects are gated elsewhere.
            .filter(|message| {
                !message
                    .body
                    .as_ref()
                    .is_ok_and(|body| zink_client::is_op_frame(body))
            })
            // A reaction is not a row (project 17): it shows on its target.
            .filter(|message| match &message.reaction {
                None => true,
                Some(reaction) => unattached && !reaction.attached,
            })
            .map(|message| Message {
                id: hex::encode(&message.id.0),
                conversation: hex::encode(&conversation.0),
                sender: if message.sender == me {
                    "me".to_string()
                } else if let Some(name) = device_name(&message.sender) {
                    format!("me ({name})")
                } else {
                    label(&names, &message.sender)
                },
                unknown_sender: (message.sender != me
                    && device_name(&message.sender).is_none()
                    && names.person(&message.sender).is_none())
                .then(|| key_dto(&message.sender)),
                sender_key: key_dto(&message.sender),
                joined: message
                    .joined
                    .iter()
                    .map(|key| label(&names, key))
                    .collect(),
                left: message.left.iter().map(|key| label(&names, key)).collect(),
                // De7, positive-only: labelled off the already-loaded names
                // and devices rather than `participant_labels`, which re-reads
                // both stores per call — this runs inside a per-message map.
                confirmed: message
                    .confirmed
                    .iter()
                    .map(|key| device_name(key).unwrap_or_else(|| label(&names, key)))
                    .collect(),
                mine: message.sender == me,
                text: message
                    .body
                    .ok()
                    .map(|body| String::from_utf8_lossy(&body).into_owned()),
                timestamp_ms: message.timestamp_ms,
                pending: message.owed_since_ms.is_some(),
                stuck: message
                    .owed_since_ms
                    .is_some_and(|since| now_ms.saturating_sub(since) > STUCK_AFTER_MS),
                undelivered: message.owed_since_ms.is_some_and(|since| {
                    now_ms.saturating_sub(since) > zink_client::OUTBOX_GIVE_UP_MS
                }),
                crossed: message.crossed,
                merged: message.merged,
                reactions: reaction_tree(
                    &message.reactions,
                    &on_reactions,
                    &me,
                    &by,
                    REACTION_DEPTH,
                ),
                blobs: message
                    .blob_refs
                    .iter()
                    .map(|blob_ref| BlobInfo {
                        hash: hex::encode(&blob_ref.hash.0),
                        kind: match blob_ref.kind {
                            BlobKind::Thumbnail => "thumbnail".to_string(),
                            BlobKind::Full => "full".to_string(),
                        },
                    })
                    .collect(),
            })
            .collect())
    }

    /// Fetch + verify + decrypt one blob of a stored message (local cache
    /// first, then the home relays); returned base64 for the JSON IPC.
    pub async fn fetch_blob(
        &self,
        conversation: String,
        message: String,
        hash: String,
    ) -> Result<String, String> {
        let client = self.client().await?;
        let bytes = client
            .fetch_stored_blob(
                parse_id(&conversation)?,
                parse_id(&message)?,
                &BlobHash(hex::parse32(&hash)?),
            )
            .await?;
        Ok(BASE64.encode(&bytes))
    }

    /// Send text — into an existing conversation (reply: participants resolve
    /// back to contact records, unreachable keys skipped best-effort), or to a
    /// person by id. `add` holds person ids too. Returns the
    /// conversation id to show.
    pub async fn send_message(
        &self,
        conversation: Option<String>,
        to: Option<Vec<String>>,
        add: Option<Vec<String>>,
        text: String,
        image: Option<OutgoingImage>,
    ) -> Result<String, String> {
        let adding = add.unwrap_or_default();
        if text.trim().is_empty() && image.is_none() && adding.is_empty() {
            return Err("nothing to send".into());
        }
        let blobs = match image {
            Some(image) => blob_drafts(&image)?,
            None => vec![],
        };
        let client = self.client().await?;
        // Stage only: seal, store, ledger — no network. The message is in the
        // store when this returns, so the view can render it immediately (flagged
        // "sending…" by its outbox entries) instead of waiting out delivery.
        // Delivery is honestly slow sometimes — an unreachable relay costs its
        // whole deadline — and none of that needs to be in front of the user.
        let staged = match (conversation, to) {
            (Some(conversation), _) => {
                let conversation = parse_id(&conversation)?;
                let resolved = client.reply_contacts(conversation).await?;
                // --add grows the recipient set (groups.md §2): the signed
                // recipients list is the membership announcement.
                let mut contacts = resolved.contacts;
                // A person adds the whole cluster, one Contact per member
                // device (S2/S3).
                for id in parse_persons(&adding)? {
                    contacts.extend(client.resolve_person(id).await?);
                }
                // Unroutable members stay recipients (groups.md §2 — membership
                // is not deliverability); only an all-unroutable set is an error.
                if contacts.iter().all(|contact| contact.relays.is_empty()) {
                    return Err("no routable participants — add their contacts first".into());
                }
                client
                    .stage_send_in(conversation, &contacts, text.into_bytes(), blobs)
                    .await?
            }
            (None, Some(people)) if !people.is_empty() => {
                // Persons: "message Alice", never "message Alice's phone"
                // — every member device rides its own entry's relays (S2/S3).
                let mut contacts: Vec<zink_client::Contact> = Vec::new();
                for id in parse_persons(&people)? {
                    contacts.extend(client.resolve_person(id).await?);
                }
                // The app's "new chat" is always a fresh genesis (project 6 §7):
                // conversations are genesis-identified, several per participant
                // set is a feature — the draft view already offered the existing
                // ones. Replies go through the `conversation` arm above.
                client
                    .stage_send_new(&contacts, text.into_bytes(), blobs)
                    .await?
            }
            _ => return Err("no conversation or contact given".into()),
        };
        let conversation = hex::encode(&staged.conversation.0);
        // Deliver off the command's path. Losing this task loses nothing: the
        // outbox entry is already written, and every flush trigger (recv,
        // reconnect, the next send) pays it. `new-messages` on completion is what
        // clears the "sending…" flag — or leaves it honestly in place.
        let deliver_client = client.clone();
        let edge = self.edge.clone();
        n0_future::task::spawn(async move {
            let receipt = deliver_client.deliver(&staged).await;
            edge.new_messages(1);
            match receipt {
                // A fully delivered send proves the network is up: retry the
                // backlog too.
                Ok(receipt) if receipt.pending_relays == 0 => {
                    let _ = deliver_client.flush_outbox().await;
                }
                Ok(_) => {}
                // Not lost — queued, and the message renders as such.
                Err(error) => tracing::warn!(%error, "send delivery queued for retry"),
            }
        });
        Ok(conversation)
    }

    /// React to a message, or with `remove` take a reaction back (project
    /// 17). Staged like a send: stored when this returns, delivered off the
    /// command's path.
    pub async fn react(
        &self,
        conversation: String,
        message: String,
        emoji: String,
        remove: bool,
    ) -> Result<(), String> {
        let client = self.client().await?;
        let verb = if remove {
            ReactionVerb::Fro
        } else {
            ReactionVerb::To
        };
        let staged = client
            .stage_reaction(
                parse_id(&conversation)?,
                parse_id(&message)?,
                emoji.trim().parse()?,
                verb,
            )
            .await?;
        let edge = self.edge.clone();
        n0_future::task::spawn(async move {
            if let Err(error) = client.deliver(&staged).await {
                tracing::warn!(%error, "reaction delivery queued for retry");
            }
            edge.new_messages(1);
        });
        Ok(())
    }

    /// Set this device's avatar from a webview-downscaled image (D1d):
    /// encrypt-once, cache, claim at the next revision, push to the home
    /// relays. Returns how many relays took the push.
    pub async fn set_avatar(&self, image: String) -> Result<usize, String> {
        let image = BASE64
            .decode(image.as_bytes())
            .map_err(|e| format!("decode avatar: {e}"))?;
        if !looks_like_image(&image) {
            return Err("that file does not look like an image".into());
        }
        let client = self.client().await?;
        let receipt = client.set_avatar(image).await?;
        Ok(receipt.pushed_relays)
    }

    /// The best-believed avatar for a key, base64 (D1d) — `None` when no
    /// avatar is claimed or its blob is currently unfetchable. Decrypted bytes
    /// are sniffed before they reach the webview: a claim can name any bytes,
    /// but only an image gets rendered.
    pub async fn avatar(&self, subject: String) -> Result<Option<String>, String> {
        let client = self.client().await?;
        let key = PublicKey(hex::parse32(&subject)?);
        Ok(client
            .avatar(key)
            .await?
            .filter(|bytes| looks_like_image(bytes))
            .map(|bytes| BASE64.encode(&bytes)))
    }

    /// The unknown members of a conversation — the "a wild key appeared"
    /// surface (D2c, groups.md §5). Since S4 each row is a link to the person
    /// page, which owns the acts and evidence; this only says who's unknown.
    pub async fn unknown_members(
        &self,
        conversation: String,
    ) -> Result<Vec<UnknownMember>, String> {
        let client = self.client().await?;
        let conversation = parse_id(&conversation)?;
        // Own sibling devices are never "unknown members" (D3c).
        let own = client.own_keys().await;
        let contacts = client.contacts().await?;
        let dismissed = client.dismissed().await;
        let mut members = Vec::new();
        for key in client.membership(conversation).await? {
            if own.contains(&key)
                || contacts
                    .iter()
                    .any(|(_, record)| record.keys.contains(&key))
            {
                continue;
            }
            members.push(UnknownMember {
                key: key_dto(&key),
                dismissed: dismissed.contains(&key),
            });
        }
        Ok(members)
    }

    /// Ignore an unknown key (D2c): collapses its popup; the key keeps
    /// rendering as hex, and manual who-is stays available.
    pub async fn dismiss(&self, subject: String) -> Result<(), String> {
        let client = self.client().await?;
        Ok(client.dismiss(PublicKey(hex::parse32(&subject)?)).await?)
    }

    /// Ask contacts "who is this key?" (D1c, who-is-this.md §5) and return a
    /// render-ready report: name candidates with provenance for an unknown
    /// key, or just the answer count for a contact (the refresh flow — fresh
    /// answers sharpen relay resolution by themselves). Manual trigger only —
    /// asking reveals the interest to everyone asked.
    pub async fn who_is(&self, subject: String) -> Result<WhoIsReport, String> {
        let client = self.client().await?;
        let key = PublicKey(hex::parse32(&subject)?);
        let outcome = client.who_is(key).await?;
        let answers = outcome.answers;
        let (contact, candidates) = match client.resolve_name(key).await? {
            ResolvedName::Petname(petname) => (Some(petname), vec![]),
            ResolvedName::Learned(names) => {
                let candidates = names
                    .into_iter()
                    .map(|learned| {
                        // The freshest served record claiming this name — what
                        // add_contact promotes. Answers from earlier queries
                        // whose responder is now offline have no payload.
                        let payload = answers
                            .iter()
                            .find(|answer| {
                                answer.record.self_claimed_name() == Some(learned.name.as_str())
                            })
                            .map(|answer| answer.record.to_qr_string());
                        candidate_dto(learned, payload)
                    })
                    .collect();
                (None, candidates)
            }
            ResolvedName::Unknown => (None, vec![]),
        };
        Ok(WhoIsReport {
            answers: answers.len(),
            asked: outcome.asked,
            unreachable: outcome.unreachable,
            contact,
            candidates,
            disavowals: disavowal_lines(&client, key).await?,
        })
    }

    /// The stranger bootstrap's direct rung (project 7): ask the subject about
    /// themself — the only query that works when no mutual contact exists.
    /// Manual trigger only; the dial is a liveness receipt to the subject, and
    /// the button copy owns that. An answer lands in the learned store; the
    /// page re-reads and its candidate rows offer the add.
    pub async fn ask_subject(&self, subject: String) -> Result<SubjectAsk, String> {
        let client = self.client().await?;
        Ok(
            match client.ask_subject(PublicKey(hex::parse32(&subject)?)).await {
                zink_client::SubjectAsk::Answered => SubjectAsk::Answered,
                zink_client::SubjectAsk::Nothing => SubjectAsk::Nothing,
                zink_client::SubjectAsk::Unreachable => SubjectAsk::Unreachable,
            },
        )
    }

    /// Pending contact-add offers from sibling devices (project 7 S6):
    /// provenance rendered, nothing auto-adopted.
    pub async fn lens_offers(&self) -> Result<Vec<SiblingOffer>, String> {
        let client = self.client().await?;
        let mut rows = Vec::new();
        let names = client.names().await?;
        for offer in client.lens_offers().await? {
            rows.push(SiblingOffer {
                subject: key_dto(&offer.subject),
                same_name: same_name(&names, Some(&offer.petname)),
                petname: offer.petname,
                from: client
                    .participant_labels(&[offer.author])
                    .await?
                    .pop()
                    .unwrap_or_else(|| "another device".to_string()),
            });
        }
        Ok(rows)
    }

    /// The explicit accept (lens-sync.md §6) — the ordinary add, the only
    /// write the contact store takes from this path. `device_of` and the
    /// answer are `add_contact`'s.
    pub async fn accept_offer(
        &self,
        subject: String,
        device_of: Option<String>,
    ) -> Result<PersonRef, String> {
        let client = self.client().await?;
        let subject = parse_key(&subject)?;
        let owner = owner(&client, device_of).await?;
        client.accept_offer(&subject).await?;
        placed_key(&client, subject, owner).await
    }

    /// Decline an offer — dropped, never a stance.
    pub async fn decline_offer(&self, subject: String) -> Result<(), String> {
        let client = self.client().await?;
        client
            .decline_offer(&PublicKey(hex::parse32(&subject)?))
            .await;
        Ok(())
    }

    /// Drain the home relays into the store; the UI re-renders from the stored
    /// DAG afterwards. Returns how many messages arrived.
    pub async fn refresh(&self) -> Result<usize, String> {
        let client = self.client().await?;
        let relays = client.home_relays().await;
        if relays.is_empty() {
            return Err("set up your profile first".into());
        }
        let report = client.recv(&relays).await?;
        // A relay that didn't answer keeps its mail; the drain no longer fails
        // over it (De6a). Logged rather than surfaced: only a multi-relay profile
        // can see a *partial* drain at all (with one relay, `recv` still errors),
        // and giving the UI a "your view may be incomplete" line is its own
        // slice. Until then the diag log is where this shows up.
        for failure in &report.failed {
            tracing::warn!(relay = %failure.relay, error = %failure.error, "relay not drained");
        }
        Ok(report.received.len())
    }

    /// The shell's statement of where this device's relays may send a
    /// content-free wake (project 14): a push gateway URL carrying the
    /// device's push token on a phone, `None` where nothing can be woken.
    /// Every registration carries it from here on. If the client is
    /// already open and this changed the URL, the home relays are told
    /// now; a relay that cannot be reached learns it at the next register.
    pub async fn set_wake_url(&self, wake: Option<String>) -> Result<(), String> {
        let wake = wake
            .map(WakeUrl::new)
            .transpose()
            .map_err(|e| format!("wake url: {e}"))?;
        *self.wake_url.lock().expect("wake url lock") = wake.clone();
        let Some(client) = self.client.get() else {
            return Ok(());
        };
        if client.set_wake_url(wake)
            && let Err(error) = client.register_at_home_relays().await
        {
            tracing::warn!(%error, "wake url not registered at every home relay yet");
        }
        Ok(())
    }

    /// What a push wake does first (project 14): drain every home relay
    /// once and notify for what arrived, returning how many messages that
    /// was. The notifications are composed here, after local decrypt; the
    /// push carried nothing.
    ///
    /// Nothing slower happens here. Healing what arrived can wait out a
    /// peer's connect deadline, and a wake that ran out of time before
    /// notifying would have stored the messages and shown none of them;
    /// the shell calls `settle` for that once the notifications are up.
    ///
    /// Starts no live-delivery loops: a loop's own drain would notify
    /// after this call had returned.
    pub async fn wake(&self) -> Result<usize, String> {
        let client = self.opened().await?;
        let relays = client.home_relays().await;
        if relays.is_empty() {
            return Ok(0);
        }
        let report = client.drain(&relays).await?;
        for failure in &report.failed {
            tracing::warn!(relay = %failure.relay, error = %failure.error, "relay not drained");
        }
        let count = report.received.len();
        if count > 0 {
            self.edge.new_messages(count);
            notify_arrivals(&self.edge, &client, &self.notified, &report.received).await;
        }
        self.unsettled
            .lock()
            .expect("unsettled lock")
            .extend(report.received);
        Ok(count)
    }

    /// What a push wake does with the time it has left: heal what `wake`
    /// drained (missing history, unknown members, stale records) and retry
    /// the outbox. Best-effort; the shell bounds it.
    pub async fn settle(&self) {
        let received = std::mem::take(&mut *self.unsettled.lock().expect("unsettled lock"));
        let Some(client) = self.client.get() else {
            return;
        };
        client.after_drain(&received).await;
        if !received.is_empty() {
            // Healing may have pulled in the ancestors that make a
            // conversation whole.
            self.edge.new_messages(received.len());
        }
    }
}

/// Commands by name, for a shell with no IPC of its own (the web shell
/// calls these in-process): arguments arrive as one JSON object keyed by
/// parameter name, the result leaves as JSON — the same shapes Tauri's IPC
/// carries, so a UI cannot tell the two apart.
impl<E: Edge> Commands<E> {
    pub async fn dispatch(
        &self,
        command: &str,
        args: serde_json::Value,
    ) -> Result<serde_json::Value, String> {
        /// One named argument. Absent reads as `null`, so an `Option`
        /// parameter may be left out, as over Tauri's IPC.
        fn arg<T: serde::de::DeserializeOwned>(
            command: &str,
            args: &serde_json::Value,
            name: &str,
        ) -> Result<T, String> {
            let value = args.get(name).cloned().unwrap_or(serde_json::Value::Null);
            serde_json::from_value(value)
                .map_err(|e| format!("invalid args `{name}` for command `{command}`: {e}"))
        }
        macro_rules! route {
            ($($name:ident($($param:ident),*)),* $(,)?) => {
                match command {
                    $(
                        stringify!($name) => {
                            let result = self
                                .$name($(arg(command, &args, stringify!($param))?),*)
                                .await?;
                            serde_json::to_value(result).map_err(|e| e.to_string())
                        }
                    )*
                    unknown => Err(format!("unknown command `{unknown}`")),
                }
            };
        }
        route!(
            app_state(),
            online(),
            set_foreground(foreground),
            set_presence(enabled),
            vouch(key),
            unvouch(key),
            repudiate_key(key),
            unrecognize_device(key),
            inspect_record(payload),
            recognize_device(payload),
            introduce_devices(conversation),
            set_profile(name, relays, device_label),
            add_contact(payload, petname, device_of),
            preview_contact(payload, petname),
            request_mailboxes(payload),
            update_contact(payload),
            rename_contact(key, new),
            set_local_avatar(key, image),
            clear_local_avatar(key),
            share_avatar(key),
            unshare_avatar(key),
            friend_avatar(subject, friend),
            person_page(id),
            key_page(key),
            page_refresh(keys),
            ask_friend(keys, friend),
            delete_person(id),
            rename_person(id, new),
            merge_persons(into, from),
            split_person(member),
            set_relay_override(key, relays),
            conversations(),
            conversation_members(conversation),
            name_conversation(conversation, name),
            person_conversations(id),
            conversations_with(to),
            messages(conversation, unattached),
            fetch_blob(conversation, message, hash),
            send_message(conversation, to, add, text, image),
            react(conversation, message, emoji, remove),
            set_avatar(image),
            avatar(subject),
            unknown_members(conversation),
            dismiss(subject),
            who_is(subject),
            ask_subject(subject),
            lens_offers(),
            accept_offer(subject, device_of),
            decline_offer(subject),
            refresh(),
        )
    }
}

/// Wall time in unix milliseconds — for presentation only ("2 h ago",
/// "stuck since"). Read through `n0_future`, whose clock exists in a
/// browser too.
fn now_ms() -> u64 {
    use n0_future::time::SystemTime;
    SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .ok()
        .and_then(|elapsed| u64::try_from(elapsed.as_millis()).ok())
        .unwrap_or(0)
}

/// Petname + text-preview local notifications, posted after local decrypt
/// (live-delivery.md §5 — resolved: the content never leaves the device;
/// there is no third party anywhere in this path). Skipped while the
/// window is focused (the live view is already updating); deduped by
/// message id.
async fn notify_arrivals(
    edge: &impl Notify,
    client: &Client,
    notified: &Mutex<HashSet<[u8; 32]>>,
    messages: &[zink_client::Received],
) {
    if edge.watching() {
        return;
    }
    let names = client.names().await.unwrap_or_default();
    // Own devices don't notify (De8 sweep): send-to-self (D3c) deposits every
    // message to your other devices, so typing on the laptop used to buzz the
    // phone — labelled as raw hex, since `label` doesn't read the devices
    // store. You know what you just sent; the chat view still updates.
    //
    // **Receiver-side on purpose.** This device already holds
    // `recognized_devices`, so it can tell a sibling from a contact without
    // being told: a sender-set "don't notify" flag would put UX policy on the
    // wire to carry a fact the receiver already has — and would enforce
    // nothing anyway (tenet 3). A *silent-send* feature, where the sender
    // genuinely knows something we don't, is a different question and belongs
    // in the encrypted body as an advisory convention.
    let own = client.own_keys().await;
    for message in messages {
        let Ok(body) = &message.body else {
            continue; // nothing readable to preview
        };
        // Op frames render as nothing anywhere (lens-sync.md §2) — own
        // devices are already silent below; this covers hostile frames.
        if zink_client::is_op_frame(body) {
            continue;
        }
        if own.contains(&message.envelope.core.sender) {
            continue;
        }
        let conversation = message
            .envelope
            .core
            .conversation
            .unwrap_or_else(|| message.envelope.id());
        // A reaction notifies only when it is added to an ordinary message
        // of mine (project 17): never a removal, never a reaction to a
        // reaction, never one to somebody else's message.
        let reaction = ReactionOp::of(&message.envelope, body);
        let reacted = match &reaction {
            None => None,
            Some(op) if op.verb == ReactionVerb::Fro => continue,
            Some(op) => match client.reaction_target(conversation, op.target).await {
                Some(target) if own.contains(&target.sender) && !target.is_reaction => {
                    Some((op, target))
                }
                _ => continue,
            },
        };
        if !notified
            .lock()
            .expect("notified lock")
            .insert(message.envelope.id().0)
        {
            continue;
        }
        let text = String::from_utf8_lossy(body);
        let preview: String = if let Some((op, target)) = reacted {
            if !target.quote.is_empty() {
                format!("reacted {} to \"{}\"", op.emoji, target.quote)
            } else if target.has_blobs {
                format!("reacted {} to your image", op.emoji)
            } else {
                format!("reacted {}", op.emoji)
            }
        } else if text.trim().is_empty() {
            format!("📎 {} attachment(s)", message.envelope.core.blob_refs.len())
        } else {
            text.chars().take(120).collect()
        };
        // Title precedence (S6): a locally named conversation names the
        // notification too — still local data only, nothing from a push.
        let sender = label(&names, &message.envelope.core.sender);
        let title = match client.conversation_name(conversation).await {
            Some(name) => format!("{name} — {sender}"),
            None => sender,
        };
        edge.notify(Notice {
            title,
            body: preview,
            conversation: hex::encode(&conversation.0),
        });
    }
}

/// Render-ready disavowal warnings for a key (D4c): every valid negative
/// says WHO; only same-person ones exclude from replies.
async fn disavowal_lines(client: &Client, key: PublicKey) -> Result<Vec<String>, String> {
    let me = client.public_key();
    Ok(client
        .disavowals(key)
        .await?
        .into_iter()
        .map(|disavowal| {
            if disavowal.attester == me {
                "⚠ disavowed by you — excluded from your replies".to_string()
            } else if disavowal.excludes {
                format!(
                    "⚠ disavowed by {} — excluded from your replies",
                    disavowal.attester_label
                )
            } else {
                format!(
                    "⚠ {} disavows this key (third-party claim — a warning, not an exclusion)",
                    disavowal.attester_label
                )
            }
        })
        .collect())
}

/// The update card's change list, render-ready (petnames stay untouched —
/// the card only shows what *their* record changes).
/// A relay as an offer: its spec, and the short form a person can read —
/// the URL when it has one, else the address part of the dial string.
fn relay_offer(relay: &RelayEntry) -> RelayOffer {
    let address = relay
        .mailbox
        .split_once('@')
        .map_or(relay.mailbox.as_str(), |(_, address)| address);
    RelayOffer {
        spec: relay.to_spec(),
        label: relay
            .relay_url
            .clone()
            .unwrap_or_else(|| address.to_string()),
    }
}

fn change_lines(update: &RecordUpdate) -> Vec<String> {
    let claim = |name: &Option<String>| name.clone().unwrap_or_else(|| "(none)".to_string());
    let mut lines = Vec::new();
    if update.old_name != update.new_name {
        lines.push(format!(
            "name: {} → {}",
            claim(&update.old_name),
            claim(&update.new_name)
        ));
    }
    for relay in &update.relays_added {
        lines.push(format!("+ relay {relay}"));
    }
    for relay in &update.relays_removed {
        lines.push(format!("− relay {relay}"));
    }
    if update.keys_added > 0 {
        lines.push(format!("+ {} device key(s)", update.keys_added));
    }
    if update.keys_removed > 0 {
        lines.push(format!("− {} device key(s)", update.keys_removed));
    }
    lines
}

async fn person_page_dto(
    client: &Client,
    person: zink_client::PersonEntry,
) -> Result<PersonPage, String> {
    let can_split = person.members.len() > 1;
    let mut devices = Vec::new();
    for (petname, record) in &person.members {
        devices.push(device_card(client, petname, record, can_split).await?);
    }
    let first = person
        .members
        .first()
        .and_then(|(_, record)| record.keys.first().copied());
    // The through-friends lens, merged across member keys: one row per
    // friend, whatever they've told us about any of the person's devices.
    let mut friends = BTreeMap::new();
    for key in person.keys() {
        merge_friend_views(client, key, &mut friends).await?;
    }
    // Sibling rename conflicts for this person (S6): provenance
    // rendered; "use theirs" is just a rename.
    let mut conflicts = Vec::new();
    for conflict in client.lens_conflicts().await {
        if conflict.person != person.id {
            continue;
        }
        conflicts.push(LabelConflict {
            theirs: conflict.theirs,
            from: client
                .participant_labels(&[conflict.author])
                .await?
                .pop()
                .unwrap_or_else(|| "another device".to_string()),
        });
    }
    let names = client.names().await?;
    let merge_candidates = names
        .persons()
        .iter()
        .filter(|other| other.id != person.id)
        .map(|other| person_ref(&names, other))
        .collect();
    Ok(PersonPage {
        label: person.label.clone(),
        person: Some(PersonInfo {
            id: person.id.to_string(),
            merge_candidates,
        }),
        stranger: None,
        avatar_key: first.map(|key| key_dto(&key)).unwrap_or_default(),
        has_local_avatar: match first {
            Some(key) => client.has_local_avatar(&key).await,
            None => false,
        },
        shares_my_avatar: match first {
            Some(key) => client.shares_avatar(&key).await,
            None => false,
        },
        devices,
        friends: friend_rows(friends),
        conflicts,
    })
}

/// The stranger variant: a one-card degenerate cluster from the learned
/// store — candidates, evidence, claims, route, and the pair-back offer.
async fn stranger_page_dto(client: &Client, subject: PublicKey) -> Result<PersonPage, String> {
    let learned = client.learned_candidates(subject).await?;
    let best_record = learned.first().map(|(_, record)| record.clone());
    let label = learned
        .first()
        .map(|(name, _)| name.name.clone())
        .unwrap_or_else(|| hex::encode(&subject.0)[..8].to_string());
    let candidates = learned
        .into_iter()
        .map(|(name, record)| candidate_dto(name, Some(record.to_qr_string())))
        .collect();
    // Route + provenance, per the same read-time resolution sends use;
    // strangers get no debt lines (nothing is owed to an unadded key).
    let (relay_source, relays, relay_override) = match client.relay_resolution(subject).await {
        Some(resolution) => (
            relay_source_line(&resolution.source),
            resolution
                .relays
                .iter()
                .map(|entry| RelayRow {
                    spec: entry.to_spec(),
                    owed: None,
                })
                .collect(),
            resolution.source == RelaySource::Override,
        ),
        None => (
            "no route known — ask a friend, or scan their code".to_string(),
            vec![],
            false,
        ),
    };
    let mut friends = BTreeMap::new();
    merge_friend_views(client, subject, &mut friends).await?;
    Ok(PersonPage {
        label,
        person: None,
        stranger: Some(StrangerInfo {
            key: key_dto(&subject),
            candidates,
            dismissed: client.dismissed().await.contains(&subject),
            pair_back: client
                .claims_to_be_my_device(subject)
                .await
                .map(|record| record.to_qr_string()),
        }),
        avatar_key: key_dto(&subject),
        has_local_avatar: client.has_local_avatar(&subject).await,
        // Shares are contacts-only; a stranger page never offers the toggle.
        shares_my_avatar: false,
        devices: vec![DeviceCard {
            petname: hex::encode(&subject.0)[..8].to_string(),
            device_label: best_record
                .as_ref()
                .and_then(|record| record.self_device_label())
                .map(str::to_string),
            self_name: best_record
                .as_ref()
                .and_then(|record| record.self_claimed_name())
                .map(str::to_string),
            key: key_dto(&subject),
            link: evidence_lines(client, subject).await?,
            disavowals: disavowal_lines(client, subject).await?,
            relay_source,
            relays,
            relay_override,
            vouched: false,
            can_split: false,
        }],
        friends: friend_rows(friends),
        conflicts: vec![], // labels are person acts; a stranger has none
    })
}

/// One member device, my belief per key: labels, claims, evidence,
/// warnings, and **that device's** relays (they bind to the publishing
/// device — SPEC §3.6).
async fn device_card(
    client: &Client,
    petname: &str,
    record: &ContactRecord,
    can_split: bool,
) -> Result<DeviceCard, String> {
    let key = record
        .keys
        .first()
        .copied()
        .ok_or("stored record has no keys")?;
    let status = client.relay_status(key).await?;
    let claims = client.self_claims(record).await;
    Ok(DeviceCard {
        petname: petname.to_string(),
        device_label: claims.device_label,
        self_name: claims.name,
        key: key_dto(&key),
        link: evidence_lines(client, key).await?,
        disavowals: disavowal_lines(client, key).await?,
        relay_source: relay_source_line(&status.source),
        relay_override: status.source == RelaySource::Override,
        relays: relay_rows(status.relays),
        vouched: client.vouches(&key).await,
        can_split,
    })
}

/// Verified link evidence, render-ready (D3c): WHO claims, tiered — the
/// one-way tier is a claim, the mutual one is consent-proof.
async fn evidence_lines(client: &Client, key: PublicKey) -> Result<Vec<String>, String> {
    Ok(client
        .device_evidence(key)
        .await?
        .into_iter()
        .map(|evidence| match evidence.tier {
            zink_protocol::LinkTier::MutuallyConfirmed => format!(
                "{} and this key vouch each other (mutually confirmed)",
                evidence.petname
            ),
            _ => format!(
                "{} says this is their device (unconfirmed by the key)",
                evidence.petname
            ),
        })
        .collect())
}

/// Fold one subject's friend views into the page's per-friend lens rows —
/// one per responding device: two friends of one name stay two rows.
async fn merge_friend_views(
    client: &Client,
    subject: PublicKey,
    into: &mut BTreeMap<PublicKey, FriendLens>,
) -> Result<(), String> {
    for view in client.friend_views(subject).await? {
        let lens = into.entry(view.responder).or_insert_with(|| FriendLens {
            petname: view.petname.clone(),
            key: key_dto(&view.responder),
            vouched_name: None,
            avatar_of: None,
            held: Vec::new(),
        });
        if lens.vouched_name.is_none() {
            lens.vouched_name = view.vouched_name.clone();
        }
        if lens.avatar_of.is_none() && view.shares_avatar {
            lens.avatar_of = Some(key_dto(&subject));
        }
        let friend = &view.petname;
        let claimed = match (
            view.record.self_claimed_name(),
            view.record.self_device_label(),
        ) {
            (Some(name), Some(label)) => {
                format!("to {friend} they call themself \u{201c}{name} · {label}\u{201d}")
            }
            (Some(name), None) => format!("to {friend} they call themself \u{201c}{name}\u{201d}"),
            (None, Some(label)) => format!("to {friend} they are a \u{201c}{label}\u{201d}"),
            (None, None) => format!("to {friend} they give no name"),
        };
        lens.held
            .push(format!("{claimed}, as of {}", ago(view.received_ms)));
    }
    Ok(())
}

/// The folded rows in display order.
fn friend_rows(friends: BTreeMap<PublicKey, FriendLens>) -> Vec<FriendLens> {
    let mut rows: Vec<FriendLens> = friends.into_values().collect();
    rows.sort_by(|a, b| a.petname.cmp(&b.petname));
    rows
}

/// Render-ready provenance for a relay resolution (R5).
fn relay_source_line(source: &RelaySource) -> String {
    match source {
        RelaySource::Override => "you set these by hand — their record is not in use".to_string(),
        RelaySource::SubjectServed { received_ms } => {
            format!("served by them · {}", ago(*received_ms))
        }
        RelaySource::Scanned => "from the record you scanned".to_string(),
        RelaySource::Hearsay { received_ms } => {
            format!("heard from a contact · {}", ago(*received_ms))
        }
    }
}

/// Relay rows with per-relay debt lines (R5).
fn relay_rows(relays: Vec<zink_client::RelayHealth>) -> Vec<RelayRow> {
    relays
        .into_iter()
        .map(|relay| RelayRow {
            spec: relay.spec,
            owed: (relay.owed > 0).then(|| {
                let since = relay
                    .owed_since_ms
                    .map(|ms| format!(" · oldest {}", ago(ms)))
                    .unwrap_or_default();
                format!("⚠ {} message(s) queued for this relay{since}", relay.owed)
            }),
        })
        .collect()
}

/// Relative wall time for provenance lines ("2 h ago") — presentation at
/// the edge, deliberately coarse.
fn ago(then_ms: u64) -> String {
    let now_ms = now_ms();
    let elapsed = now_ms.saturating_sub(then_ms);
    match elapsed {
        ms if ms < 60_000 => "just now".to_string(),
        ms if ms < 60 * 60_000 => format!("{} min ago", ms / 60_000),
        ms if ms < 24 * 60 * 60_000 => format!("{} h ago", ms / (60 * 60_000)),
        ms => format!("{} d ago", ms / (24 * 60 * 60_000)),
    }
}

/// The conversation-label rule — "only me" when nobody else is there.
/// Shared by list rows and the members panel, so the two can't drift.
fn conversation_label(others: &[String]) -> String {
    if others.is_empty() {
        "only me".to_string()
    } else {
        others.join(", ")
    }
}

/// Display labels for the participants outside the own cluster, deduped per
/// person (multi-device.md §7): a two-device contact labels once.
async fn other_labels(
    client: &Client,
    own: &std::collections::BTreeSet<PublicKey>,
    participants: &[PublicKey],
) -> Result<Vec<String>, String> {
    let other_keys: Vec<_> = participants
        .iter()
        .copied()
        .filter(|key| !own.contains(key))
        .collect();
    Ok(client.participant_labels(&other_keys).await?)
}

/// One dto row from a summary: participants labelled minus the own cluster,
/// "only me" when alone.
async fn conversation_row(
    client: &Client,
    own: &std::collections::BTreeSet<PublicKey>,
    summary: &zink_client::ConversationSummary,
) -> Result<Conversation, String> {
    let others = other_labels(client, own, &summary.participants).await?;
    // Label precedence (S6): my local name, else the participant default —
    // one conversation with a name of its own is what tells three same-set
    // chats apart.
    let label = summary
        .local_name
        .clone()
        .unwrap_or_else(|| conversation_label(&others));
    // The row preview (S5): "who: what" — client-side policy over the
    // local plaintext store; nothing new transits a relay.
    let snippet = match &summary.last {
        None => String::new(),
        Some(last) => {
            let what = match &last.body {
                None => "🔒 can't read this yet".to_string(),
                // An op frame renders as nothing (lens-sync.md §2) —
                // like a bare membership change.
                Some(bytes) if zink_client::is_op_frame(bytes) => String::new(),
                Some(bytes) => {
                    let text = String::from_utf8_lossy(bytes);
                    let text = text.trim();
                    if !text.is_empty() {
                        text.chars().take(120).collect()
                    } else if last.has_blobs {
                        "📎 image".to_string()
                    } else {
                        String::new() // a bare membership change — no preview
                    }
                }
            };
            if what.is_empty() {
                String::new()
            } else if own.contains(&last.sender) {
                format!("you: {what}")
            } else if others.len() > 1 {
                // A group names the speaker; a 1:1's label already does.
                let who = client
                    .participant_labels(&[last.sender])
                    .await?
                    .pop()
                    .unwrap_or_default();
                format!("{who}: {what}")
            } else {
                what
            }
        }
    };
    // A request row's preview handle (S3): the unknown sender's key —
    // the newest message's sender when unknown, else the first unknown
    // participant. Opens the person page without opening the chat.
    let contacts = match summary.known {
        true => Vec::new(),
        false => client.contacts().await.unwrap_or_default(),
    };
    let stranger_key = (!summary.known)
        .then(|| {
            let unknown = |key: &PublicKey| {
                !own.contains(key) && !contacts.iter().any(|(_, record)| record.keys.contains(key))
            };
            summary
                .last
                .as_ref()
                .map(|last| last.sender)
                .filter(unknown)
                .or_else(|| {
                    summary
                        .participants
                        .iter()
                        .copied()
                        .find(|key| unknown(key))
                })
                .map(|key| key_dto(&key))
        })
        .flatten();
    Ok(Conversation {
        id: hex::encode(&summary.id.0),
        label,
        message_count: summary.message_count,
        last_timestamp_ms: summary.last_timestamp_ms,
        snippet,
        unread: summary.unread,
        request: !summary.known,
        stranger_key,
        others: summary
            .participants
            .iter()
            .filter(|key| !own.contains(key))
            .map(key_dto)
            .collect(),
    })
}

/// Decode a webview-prepared image into the thumbnail + full-res blob pair.
fn blob_drafts(image: &OutgoingImage) -> Result<Vec<BlobDraft>, String> {
    let decode = |b64: &str, what: &str| {
        BASE64
            .decode(b64.as_bytes())
            .map_err(|e| format!("decode {what}: {e}"))
    };
    Ok(vec![
        BlobDraft {
            kind: BlobKind::Thumbnail,
            plaintext: decode(&image.thumb_b64, "thumbnail")?,
        },
        BlobDraft {
            kind: BlobKind::Full,
            plaintext: decode(&image.full_b64, "full image")?,
        },
    ])
}

/// One render-ready candidate row (provenance preformatted — the webview
/// never re-implements naming policy).
fn candidate_dto(learned: zink_client::LearnedName, payload: Option<String>) -> WhoIsCandidate {
    let mut provenance = Vec::new();
    if learned.confirmed_by_subject {
        provenance.push("confirmed by themself".to_string());
    }
    if !learned.held_by.is_empty() {
        provenance.push(format!("records held by {}", learned.held_by.join(", ")));
    }
    // "your friends call them…" (D4a) — the voucher's own claim, named.
    if !learned.endorsed_by.is_empty() {
        provenance.push(format!("vouched by {}", learned.endorsed_by.join(", ")));
    }
    WhoIsCandidate {
        name: learned.name,
        provenance: provenance.join("; "),
        payload,
    }
}

/// JPEG / PNG / WebP magic bytes — the formats the webview canvas emits.
fn looks_like_image(bytes: &[u8]) -> bool {
    bytes.starts_with(&[0xFF, 0xD8, 0xFF])
        || bytes.starts_with(&[0x89, b'P', b'N', b'G'])
        || (bytes.len() > 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP")
}

/// A key in its IPC form — the one place the nominal wrapper is built.
fn key_dto(key: &PublicKey) -> Key {
    Key(hex::encode(&key.0))
}

fn parse_id(id_hex: &str) -> Result<MessageId, String> {
    Ok(MessageId(hex::parse32(id_hex)?))
}

/// Petname if the key belongs to a stored contact, else short hex.
/// How many levels of reactions to reactions one message carries. A peer
/// can chain them without end; the UI reads them as nested JSON.
const REACTION_DEPTH: usize = 8;

/// `reactions` with what stands on each of them, `depth` levels down.
fn reaction_tree(
    reactions: &[zink_client::Reaction],
    on_reactions: &BTreeMap<MessageId, Vec<zink_client::Reaction>>,
    me: &PublicKey,
    by: &impl Fn(&PublicKey) -> String,
    depth: usize,
) -> Vec<Reaction> {
    reactions
        .iter()
        .map(|reaction| Reaction {
            emoji: reaction.emoji.to_string(),
            by: by(&reaction.by),
            mine: reaction.by == *me,
            id: hex::encode(&reaction.id.0),
            reactions: match (depth.checked_sub(1), on_reactions.get(&reaction.id)) {
                (Some(depth), Some(nested)) => reaction_tree(nested, on_reactions, me, by, depth),
                _ => Vec::new(),
            },
        })
        .collect()
}

fn label(names: &Names, key: &PublicKey) -> String {
    names
        .of(key)
        .unwrap_or_else(|| hex::encode(&key.0)[..8].to_string())
}

fn parse_key(key: &str) -> Result<PublicKey, String> {
    Ok(PublicKey(hex::parse32(key)?))
}

fn parse_persons(ids: &[String]) -> Result<BTreeSet<PersonId>, String> {
    ids.iter().map(|id| Ok(id.parse()?)).collect()
}

/// A name the user typed; blank counts as none.
fn given(name: Option<String>) -> Option<String> {
    name.map(|name| name.trim().to_string())
        .filter(|name| !name.is_empty())
}

fn person_ref(names: &Names, person: &PersonEntry) -> PersonRef {
    PersonRef {
        id: person.id.to_string(),
        label: names.display(person),
    }
}

/// The people already going by `name`.
fn same_name(names: &Names, name: Option<&str>) -> Vec<PersonRef> {
    name.into_iter()
        .flat_map(|name| names.named(name))
        .map(|person| person_ref(names, person))
        .collect()
}

/// The person an add is to become a device of, checked before anything is
/// stored.
async fn owner(client: &Client, device_of: Option<String>) -> Result<Option<PersonId>, String> {
    match device_of {
        Some(id) => Ok(Some(client.person_by_id(id.parse()?).await?.id)),
        None => Ok(None),
    }
}

/// Where a just-stored record landed, after making it a device of `owner`.
async fn placed(
    client: &Client,
    record: &ContactRecord,
    owner: Option<PersonId>,
) -> Result<PersonRef, String> {
    let key = record.keys.first().ok_or("record has no keys")?;
    placed_key(client, *key, owner).await
}

async fn placed_key(
    client: &Client,
    key: PublicKey,
    owner: Option<PersonId>,
) -> Result<PersonRef, String> {
    let gone = || "the contact is no longer stored".to_string();
    let mut names = client.names().await?;
    let added = names.person(&key).ok_or_else(gone)?.id;
    if let Some(owner) = owner.filter(|owner| *owner != added) {
        client.merge_persons(owner, added).await?;
        names = client.names().await?;
    }
    names
        .person(&key)
        .map(|person| person_ref(&names, person))
        .ok_or_else(gone)
}

fn qr_payload(record: &ContactRecord) -> Result<QrPayload, String> {
    let text = record.to_qr_string();
    let code = qrcode::QrCode::new(text.as_bytes()).map_err(|e| format!("qr: {e}"))?;
    let svg = code
        .render::<qrcode::render::svg::Color>()
        .min_dimensions(240, 240)
        .build();
    Ok(QrPayload { svg, text })
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use zink_protocol::{Attestation, Claim, SignedAttestation, Versioned};

    use super::*;

    /// A shell with nothing behind it: events and notifications go nowhere,
    /// the key lives in a per-test temp dir removed on drop.
    #[derive(Clone)]
    struct TestEdge(Arc<TempDir>);

    struct TempDir(std::path::PathBuf);

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    impl Emit for TestEdge {
        fn new_messages(&self, _count: usize) {}
        fn presence_changed(&self) {}
    }

    impl Notify for TestEdge {
        fn watching(&self) -> bool {
            true
        }
        fn notify(&self, _notice: Notice) {}
    }

    impl Locate for TestEdge {
        fn key_location(&self) -> Result<String, String> {
            Ok(self.0.0.join("device.key").to_string_lossy().into_owned())
        }
    }

    fn commands(test: &str) -> Commands<TestEdge> {
        let dir =
            std::env::temp_dir().join(format!("zink-app-commands-{}-{test}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("create temp dir");
        Commands::new(TestEdge(Arc::new(TempDir(dir))))
    }

    #[tokio::test]
    async fn dispatch__should_refuse_an_unknown_command() {
        // Given
        let commands = commands("unknown");

        // When
        let result = commands
            .dispatch("no_such_command", serde_json::json!({}))
            .await;

        // Then
        assert_eq!(result, Err("unknown command `no_such_command`".to_string()));
    }

    #[tokio::test]
    async fn dispatch__should_name_the_argument_it_could_not_read() {
        // Given
        let commands = commands("missing-arg");

        // When: `vouch` needs a `key`
        let result = commands.dispatch("vouch", serde_json::json!({})).await;

        // Then
        let error = result.expect_err("a missing argument is refused");
        assert!(
            error.starts_with("invalid args `key` for command `vouch`"),
            "{error}"
        );
    }

    #[tokio::test]
    async fn dispatch__should_answer_a_command_that_takes_no_arguments() {
        // Given
        let commands = commands("no-args");

        // When
        let result = commands.dispatch("app_state", serde_json::json!({})).await;

        // Then: the DTO the UI deserializes — a fresh install with a key
        // and no profile yet
        let state: AppState =
            serde_json::from_value(result.expect("app_state")).expect("an AppState");
        assert_eq!(state.name, None);
        assert!(state.relays.is_empty());
    }

    #[tokio::test]
    async fn dispatch__should_hand_a_named_argument_to_its_command() {
        // Given
        let commands = commands("named-arg");

        // When: `inspect_record` is handed something that is no record
        let result = commands
            .dispatch(
                "inspect_record",
                serde_json::json!({ "payload": "not a record" }),
            )
            .await;

        // Then: the command itself answered — it got the payload
        let error = result.expect_err("no record to inspect");
        assert!(error.starts_with("record: "), "{error}");
    }

    /// A stranger's code, naming one relay by address and one by URL.
    fn code_naming_two_relays() -> (String, Vec<RelayEntry>) {
        let key = zink_protocol::DeviceKey::from_seed([7; 32]).public();
        let dial = |port: u16| format!("{}@203.0.113.9:{port}", hex::encode(&key.0));
        let relays = vec![
            RelayEntry {
                mailbox: dial(4400),
                relay_url: None,
            },
            RelayEntry {
                mailbox: dial(4500),
                relay_url: Some("https://relay.example".to_string()),
            },
        ];
        let record = ContactRecord::new(vec![key], vec![], relays.clone());
        (record.to_qr_string(), relays)
    }

    #[tokio::test]
    async fn preview_contact__should_offer_a_new_persons_relays_to_a_device_with_none() {
        // Given
        let commands = commands("offer-relays");
        let (payload, relays) = code_naming_two_relays();

        // When
        let preview = commands
            .preview_contact(payload, None)
            .await
            .expect("preview");

        // Then
        assert_eq!(
            preview.adoptable_relays,
            vec![
                RelayOffer {
                    spec: relays[0].to_spec(),
                    label: "203.0.113.9:4400".to_string(),
                },
                RelayOffer {
                    spec: relays[1].to_spec(),
                    label: "https://relay.example".to_string(),
                },
            ]
        );
    }

    /// Collects what would have been shown, for a user who is not looking.
    #[derive(Default)]
    struct Notices(Mutex<Vec<Notice>>);

    impl Notify for Notices {
        fn watching(&self) -> bool {
            false
        }
        fn notify(&self, notice: Notice) {
            self.0.lock().expect("notices lock").push(notice);
        }
    }

    /// The bodies notified for `body` arriving from the device of `seed`
    /// in `conversation`.
    async fn notified_for(
        client: &Client,
        conversation: MessageId,
        seed: u8,
        body: String,
    ) -> Vec<String> {
        let draft = zink_protocol::MessageDraft {
            conversation: Some(conversation),
            parents: vec![conversation],
            recipients: vec![client.public_key()],
            seq: 0,
            logical: 1,
            timestamp_ms: 0,
            plaintext: body.clone().into_bytes(),
            blobs: vec![],
        };
        let sender = zink_protocol::DeviceKey::from_seed([seed; 32]);
        let envelope = zink_protocol::MessageEnvelope::seal(draft, &sender, &mut rand_core::OsRng)
            .expect("seal")
            .envelope;
        let received = zink_client::Received {
            envelope,
            relay: None,
            body: Ok(body.into_bytes()),
        };
        let notices = Notices::default();
        notify_arrivals(&notices, client, &Mutex::new(HashSet::new()), &[received]).await;
        let shown = notices.0.lock().expect("notices lock");
        shown.iter().map(|notice| notice.body.clone()).collect()
    }

    fn reaction_body(emoji: &str, verb: &str, target: MessageId) -> String {
        let id = data_encoding::BASE64URL_NOPAD.encode(&target.0);
        format!("{emoji} {verb} zink:msg:{id}")
    }

    #[tokio::test]
    async fn notify_arrivals__should_announce_only_a_reaction_added_to_my_own_message() {
        // Given: my message to bob, and my own reaction to it
        let commands = commands("reaction-notice");
        let bob = add(&commands, 21, "Bob").await;
        let sent = commands
            .send_message(
                None,
                Some(vec![bob.id]),
                None,
                "see you at 8".to_string(),
                None,
            )
            .await
            .expect("send");
        let conversation = parse_id(&sent).expect("conversation id");
        let client = commands.opened().await.expect("client");
        let mine = client
            .stage_reaction(
                conversation,
                conversation,
                "🎉".parse().expect("emoji"),
                ReactionVerb::To,
            )
            .await
            .expect("react")
            .id;

        // When: bob adds one, takes one back, reacts to my reaction, and
        // reacts to a message I do not hold
        let from_bob = async |emoji: &str, verb: &str, target: MessageId| {
            notified_for(
                &client,
                conversation,
                21,
                reaction_body(emoji, verb, target),
            )
            .await
        };
        let added = from_bob("👍", "to", conversation).await;
        let removed = from_bob("👍", "fro", conversation).await;
        let nested = from_bob("😂", "to", mine).await;
        let stray = from_bob("👍", "to", MessageId([9; 32])).await;

        // Then
        assert_eq!(added, ["reacted 👍 to \"see you at 8\""]);
        assert_eq!(removed, [""; 0]);
        assert_eq!(nested, [""; 0]);
        assert_eq!(stray, [""; 0]);
    }

    #[tokio::test]
    async fn react__should_put_my_reaction_on_the_message_and_take_it_back() {
        // Given: my message to bob
        let commands = commands("react");
        let bob = add(&commands, 23, "Bob").await;
        let sent = commands
            .send_message(None, Some(vec![bob.id]), None, "hi".to_string(), None)
            .await
            .expect("send");
        let reactions = async || {
            let mut rows = commands
                .messages(sent.clone(), false)
                .await
                .expect("messages");
            rows.remove(0).reactions
        };

        // When
        commands
            .react(sent.clone(), sent.clone(), " 👍 ".to_string(), false)
            .await
            .expect("react");
        let added = reactions().await;
        commands
            .react(sent.clone(), sent.clone(), "👍".to_string(), true)
            .await
            .expect("unreact");
        let removed = reactions().await;

        // Then
        assert_eq!(added.len(), 1);
        assert_eq!(
            (added[0].emoji.as_str(), added[0].by.as_str(), added[0].mine),
            ("👍", "me", true)
        );
        assert!(removed.is_empty());
    }

    #[tokio::test]
    async fn react__should_refuse_a_word() {
        // Given
        let commands = commands("react-word");
        let bob = add(&commands, 24, "Bob").await;
        let sent = commands
            .send_message(None, Some(vec![bob.id]), None, "hi".to_string(), None)
            .await
            .expect("send");

        // When
        let result = commands
            .react(sent.clone(), sent, "lol".to_string(), false)
            .await;

        // Then
        assert!(result.is_err_and(|error| error.contains("not an emoji")));
    }

    #[tokio::test]
    async fn messages__should_give_a_reaction_no_row() {
        // Given: my message to bob
        let commands = commands("reaction-row");
        let bob = add(&commands, 22, "Bob").await;
        let sent = commands
            .send_message(None, Some(vec![bob.id]), None, "hi".to_string(), None)
            .await
            .expect("send");
        let conversation = parse_id(&sent).expect("conversation id");
        let client = commands.opened().await.expect("client");

        // When
        client
            .stage_reaction(
                conversation,
                conversation,
                "👍".parse().expect("emoji"),
                ReactionVerb::To,
            )
            .await
            .expect("react");

        // Then
        let rows = commands.messages(sent, true).await.expect("messages");
        let texts: Vec<Option<String>> = rows.into_iter().map(|row| row.text).collect();
        assert_eq!(texts, [Some("hi".to_string())]);
    }

    #[tokio::test]
    async fn messages__should_give_an_unattached_reaction_a_row_only_when_asked() {
        // Given: a reaction to a message this conversation does not hold
        let commands = commands("reaction-unattached");
        let bob = add(&commands, 25, "Bob").await;
        let sent = commands
            .send_message(None, Some(vec![bob.id]), None, "hi".to_string(), None)
            .await
            .expect("send");
        let stray = reaction_body("👍", "to", MessageId([9; 32]));
        commands
            .send_message(Some(sent.clone()), None, None, stray.clone(), None)
            .await
            .expect("send");
        let texts = async |unattached| {
            let rows = commands.messages(sent.clone(), unattached).await;
            let rows = rows.expect("messages").into_iter();
            rows.filter_map(|row| row.text).collect::<Vec<_>>()
        };

        // When
        let hidden = texts(false).await;
        let shown = texts(true).await;

        // Then
        assert_eq!(hidden, ["hi"]);
        assert_eq!(shown, ["hi".to_string(), stray]);
    }

    #[tokio::test]
    async fn messages__should_nest_a_reaction_to_a_reaction_and_stop_at_the_depth() {
        // Given: my message to bob, and a chain of reactions, each to the last
        let commands = commands("reaction-nested");
        let bob = add(&commands, 26, "Bob").await;
        let sent = commands
            .send_message(None, Some(vec![bob.id]), None, "hi".to_string(), None)
            .await
            .expect("send");
        let chain = async || {
            let mut rows = commands.messages(sent.clone(), false).await.expect("rows");
            let mut level = rows.remove(0).reactions;
            let mut ids = Vec::new();
            while let Some(reaction) = level.pop() {
                ids.push(reaction.id);
                level = reaction.reactions;
            }
            ids
        };

        // When
        let mut target = sent.clone();
        for _ in 0..REACTION_DEPTH + 3 {
            commands
                .react(sent.clone(), target, "👍".to_string(), false)
                .await
                .expect("react");
            let next = chain().await.pop().expect("a reaction");
            target = next;
        }

        // Then
        assert_eq!(chain().await.len(), REACTION_DEPTH + 1);
    }

    /// The code of a device calling itself `name`, reachable nowhere real.
    fn code(seed: u8, name: &str) -> String {
        let device = zink_protocol::DeviceKey::from_seed([seed; 32]);
        let claim = SignedAttestation::new(
            Attestation {
                version: Attestation::CURRENT,
                attester: device.public(),
                subject: device.public(),
                claim: Claim::Name(name.to_string()),
                revision: 0,
            },
            &device,
        );
        let relay = RelayEntry {
            mailbox: format!("{}@203.0.113.9:1", hex::encode(&device.public().0)),
            relay_url: None,
        };
        ContactRecord::new(vec![device.public()], vec![claim], vec![relay]).to_qr_string()
    }

    async fn add(commands: &Commands<TestEdge>, seed: u8, name: &str) -> PersonRef {
        commands
            .add_contact(code(seed, name), None, None)
            .await
            .expect("add")
    }

    #[tokio::test]
    async fn preview_contact__should_name_those_who_already_go_by_the_name() {
        // Given
        let commands = commands("same-name");
        let first = add(&commands, 11, "Mårten").await;

        // When
        let claimed = commands
            .preview_contact(code(12, "mårten"), None)
            .await
            .expect("preview");
        let renamed = commands
            .preview_contact(code(12, "mårten"), Some("Marre".to_string()))
            .await
            .expect("preview");

        // Then: a name I give them instead settles it
        assert_eq!(claimed.same_name, vec![first]);
        assert!(renamed.same_name.is_empty());
    }

    #[tokio::test]
    async fn add_contact__should_keep_a_namesake_apart_and_mark_both() {
        // Given
        let commands = commands("namesake");
        let first = add(&commands, 13, "Mårten").await;

        // When
        let second = add(&commands, 14, "Mårten").await;

        // Then
        assert_ne!(first.id, second.id);
        let contacts = commands.app_state().await.expect("state").contacts;
        assert_eq!(contacts.len(), 2);
        assert!(contacts.iter().all(|row| row.hint.is_some()));
        assert_ne!(contacts[0].hint, contacts[1].hint);
    }

    #[tokio::test]
    async fn add_contact__should_make_it_a_device_of_the_person_given() {
        // Given
        let commands = commands("device-of");
        let first = add(&commands, 15, "Mårten").await;

        // When
        let added = commands
            .add_contact(code(16, "Mårten"), None, Some(first.id.clone()))
            .await
            .expect("add");

        // Then
        assert_eq!(added, first);
        let contacts = commands.app_state().await.expect("state").contacts;
        assert_eq!(contacts.len(), 1);
        assert_eq!(contacts[0].members, 2);
        assert_eq!(contacts[0].hint, None);
    }

    #[tokio::test]
    async fn send_message__should_reach_only_the_namesake_picked() {
        // Given
        let commands = commands("pick-namesake");
        let first = add(&commands, 17, "Mårten").await;
        let second = add(&commands, 18, "Mårten").await;

        // When
        commands
            .send_message(
                None,
                Some(vec![second.id.clone()]),
                None,
                "hi".to_string(),
                None,
            )
            .await
            .expect("send");

        // Then
        let with = async |id: String| {
            commands
                .conversations_with(vec![id])
                .await
                .expect("conversations")
                .len()
        };
        assert_eq!(with(first.id).await, 0);
        assert_eq!(with(second.id).await, 1);
    }

    #[tokio::test]
    async fn person_page__should_say_that_a_disavowal_is_the_users_own() {
        // Given
        let commands = commands("own-disavowal");
        let person = add(&commands, 20, "Mårten").await;
        let page = commands.person_page(person.id.clone()).await.expect("page");
        let key = page.devices[0].key.0.clone();

        // When
        commands.repudiate_key(key).await.expect("repudiate");

        // Then
        let page = commands.person_page(person.id).await.expect("page");
        assert_eq!(
            page.devices[0].disavowals,
            ["⚠ disavowed by you — excluded from your replies"]
        );
    }

    #[tokio::test]
    async fn rename_person__should_reach_the_chat_and_the_discovery_list() {
        // Given
        let commands = commands("rename-reaches");
        let person = add(&commands, 19, "Mårten").await;
        let conversation = commands
            .send_message(
                None,
                Some(vec![person.id.clone()]),
                None,
                "hi".to_string(),
                None,
            )
            .await
            .expect("send");

        // When
        commands
            .rename_person(person.id.clone(), "Marre".to_string())
            .await
            .expect("rename");

        // Then
        let found = commands
            .conversations_with(vec![person.id])
            .await
            .expect("conversations");
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].id, conversation);
        assert_eq!(found[0].label, "Marre");
        let names = commands
            .client()
            .await
            .expect("client")
            .names()
            .await
            .expect("names");
        let key = zink_protocol::DeviceKey::from_seed([19; 32]).public();
        assert_eq!(label(&names, &key), "Marre");
    }

    #[tokio::test]
    async fn delete_person__should_leave_the_chat_under_a_short_key() {
        // Given
        let commands = commands("delete");
        let person = add(&commands, 20, "Mårten").await;
        commands
            .send_message(
                None,
                Some(vec![person.id.clone()]),
                None,
                "hi".to_string(),
                None,
            )
            .await
            .expect("send");

        // When
        commands.delete_person(person.id).await.expect("delete");

        // Then
        assert!(
            commands
                .app_state()
                .await
                .expect("state")
                .contacts
                .is_empty()
        );
        let inbox = commands.conversations().await.expect("inbox");
        assert_eq!(inbox.conversations.len(), 1);
        let key = zink_protocol::DeviceKey::from_seed([20; 32]).public();
        assert_eq!(
            inbox.conversations[0].label,
            hex::encode(&key.0)[..8].to_string()
        );
    }
}
