//! Native dev/test client (not shipped): a thin argument/printing layer
//! over `zink-client`, which owns all the actual client logic.
//!
//! ```text
//! zink-cli keygen <key-file>                 # new key, prints public key
//! zink-cli pubkey <key-file>                 # prints public key
//! zink-cli my-record --key <file> [--name <name>] [--relay <relay> …]
//! zink-cli contact-add --key <file> [--name <petname>] <ZINK:…>
//! zink-cli contacts --key <file>
//! zink-cli send --key <file> --to <petname | pubkey@relay[,relay…]> [--to …]
//!               [--image <file> [--thumb <file>]] <text>
//! zink-cli recv --key <file> [--relay <relay> …] [--blobs-dir <dir>]
//! zink-cli conversations --key <file>
//! zink-cli history --key <file> [--blobs-dir <dir>] <conversation-id | prefix>
//! zink-cli reply --key <file> <conversation-id | prefix> <text>
//! zink-cli listen --key <file> [--relay <relay> …]
//! ```
//!
//! `<relay>` is the spec printed by `zink-relay`:
//! `<endpoint-id>@<ip:port>[#<relay-url>]` — the mailbox dial string, plus
//! (D0b) the same service's iroh relay URL for peer dial-by-key.

use std::path::Path;
use std::process::ExitCode;

use zink_client::{
    Client, ClientConfig, Contact, Emoji, Names, PersonId, Reachable, Reaction, ReactionVerb,
    Received, ResolvedName, SendReceipt, hex, keystore,
};
use zink_protocol::{
    BlobDraft, BlobKind, BlobRef, ContactRecord, MessageId, PublicKey, RelayEntry,
};

#[tokio::main]
async fn main() -> ExitCode {
    let filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("warn"));
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(std::io::stderr)
        .try_init()
        .ok();
    let args: Vec<String> = std::env::args().skip(1).collect();
    let result = match args.first().map(String::as_str) {
        Some("keygen") => keygen(&args[1..]),
        Some("pubkey") => pubkey(&args[1..]),
        Some("my-record") => my_record(&args[1..]).await,
        Some("contact-add") => contact_add(&args[1..]).await,
        Some("contact-update") => contact_update(&args[1..]).await,
        Some("contacts") => contacts(&args[1..]).await,
        Some("persons") => persons(&args[1..]).await,
        Some("person-merge") => person_merge(&args[1..]).await,
        Some("person-split") => person_split(&args[1..]).await,
        Some("person-rename") => person_rename(&args[1..]).await,
        Some("person-delete") => person_delete(&args[1..]).await,
        Some("recognize") => recognize(&args[1..]).await,
        Some("devices") => devices(&args[1..]).await,
        Some("rewrap") => rewrap(&args[1..]).await,
        Some("vouch") => vouch(&args[1..]).await,
        Some("unvouch") => unvouch(&args[1..]).await,
        Some("repudiate") => repudiate(&args[1..]).await,
        Some("send") => send(&args[1..]).await,
        Some("recv") => recv(&args[1..]).await,
        Some("conversations") => conversations(&args[1..]).await,
        Some("history") => history(&args[1..]).await,
        Some("reply") => reply(&args[1..]).await,
        Some("react") => react(&args[1..], ReactionVerb::To).await,
        Some("unreact") => react(&args[1..], ReactionVerb::Fro).await,
        Some("listen") => listen(&args[1..]).await,
        Some("backfill") => backfill(&args[1..]).await,
        Some("who-is") => who_is(&args[1..]).await,
        Some("set-avatar") => set_avatar(&args[1..]).await,
        Some("avatar") => avatar(&args[1..]).await,
        _ => Err(USAGE.to_string()),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("{message}");
            ExitCode::FAILURE
        }
    }
}

const USAGE: &str = "usage:
  zink-cli keygen <key-file>
  zink-cli pubkey <key-file>
  zink-cli my-record --key <file> [--name <name>] [--device <label>]
                     [--relay <relay> ...] [--qr]
  zink-cli contact-add --key <file> [--name <petname>] <ZINK:...>
  zink-cli contact-update --key <file> <ZINK:...>
  zink-cli contacts --key <file>
  zink-cli persons --key <file>
  zink-cli person-merge --key <file> <into-label|id> <from-label|id>
  zink-cli person-split --key <file> <member-petname | pubkey-hex>
  zink-cli person-rename --key <file> <label|id> <new-label>
  zink-cli person-delete --key <file> <label|id>
  zink-cli recognize --key <file> <ZINK:...>
  zink-cli devices --key <file>
  zink-cli rewrap --key <file>
  zink-cli vouch --key <file> <petname | pubkey-hex>
  zink-cli unvouch --key <file> <petname | pubkey-hex>
  zink-cli repudiate --key <file> <petname | pubkey-hex>
  zink-cli send --key <file> --to <name | pubkey@relay[,relay...]> [--to ...]
                [--image <file> [--thumb <file>]] <text>
  zink-cli recv --key <file> [--relay <relay> ...] [--blobs-dir <dir>]
  zink-cli conversations --key <file>
  zink-cli history --key <file> [--blobs-dir <dir>] [--ids]
                   <conversation-id | prefix>
  zink-cli reply --key <file> [--add <name> ...] <conversation-id | prefix> <text>
  zink-cli react --key <file> <conversation-id | prefix> <message-id | prefix>
                 <emoji>
  zink-cli unreact --key <file> <conversation-id | prefix>
                   <message-id | prefix> <emoji>
  zink-cli listen --key <file> [--relay <relay> ...]
  zink-cli backfill --key <file> <conversation-id | prefix>
                    <peer-addr | petname | pubkey-hex>
  zink-cli who-is --key <file> <petname | pubkey-hex>
  zink-cli set-avatar --key <file> <image-file>
  zink-cli avatar --key <file> [--out <file>] <petname | pubkey-hex>
(<relay> = <endpoint-id>@<ip:port>[#<relay-url>] as printed by zink-relay;
 <message-id> = as printed by `history --ids`;
 <name> = a person's label or id as printed by `persons`, or one device's
 petname or key; a name several share is refused, listing what to use instead.
 <peer-addr> = <endpoint-id>@<ip:port> as printed by `listen`. A petname or
 key backfills by key via the relay url in the stored contact record. recv
 and listen default to the home relays set via my-record. Any command that
 opens a client also takes --connect-timeout-ms <ms> and
 --close-deadline-ms <ms> to tighten the network deadlines, and
 --wake-url <url>: registered with each relay the command registers at, for
 the relay to POST, empty, when this device's mail sits undrained)";

fn keygen(args: &[String]) -> Result<(), String> {
    let path = args.first().ok_or(USAGE)?;
    let device = keystore::create(path)?;
    println!("{}", hex::encode(&device.public().0));
    Ok(())
}

fn pubkey(args: &[String]) -> Result<(), String> {
    let path = args.first().ok_or(USAGE)?;
    println!("{}", hex::encode(&keystore::load(path)?.public().0));
    Ok(())
}

/// Set (or reuse) the profile, print the shareable record payload.
async fn my_record(args: &[String]) -> Result<(), String> {
    // `--qr` is a boolean flag: give it a dummy value before pair-parsing.
    let args: Vec<String> = args
        .iter()
        .flat_map(|arg| {
            if arg == "--qr" {
                vec![arg.clone(), "yes".to_string()]
            } else {
                vec![arg.clone()]
            }
        })
        .collect();
    let (flags, _) = parse_flags(&args)?;
    let client = open_client(&flags).await?;
    let name = match optional(&flags, "--name")? {
        Some(name) => Some(name),
        None => client.profile_name().await,
    };
    let relays = {
        let given = values(&flags, "--relay");
        if given.is_empty() {
            // Full specs, not bare dial strings — re-saving the profile must
            // not silently drop the relay URLs (D0b).
            client.home_relay_specs().await
        } else {
            given
        }
    };
    let name = name.ok_or(format!("no profile name yet — pass --name\n{USAGE}"))?;
    if relays.is_empty() {
        return Err(format!("no home relay yet — pass --relay\n{USAGE}"));
    }
    client.set_profile(&name, &relays).await?;
    // The device label (S1): optional, kept when not re-passed, like the
    // name. `Name` is the person, `DeviceLabel` the device (SPEC §3.2).
    if let Some(label) = optional(&flags, "--device")? {
        client.set_device_label(&label).await?;
    }
    match client.device_label().await {
        Some(label) => eprintln!("profile: {name} · {label}"),
        None => eprintln!("profile: {name}"),
    }
    // Print first, register best-effort after (R4, 5-relay-lifecycle §8):
    // a user whose relay just died must still be able to produce the very
    // record/QR that re-homes them — failing before the print walled off
    // the recovery artifact.
    let payload = client.my_record().await?.to_qr_string();
    println!("{payload}");
    if let Err(error) = client.register_at_home_relays().await {
        eprintln!(
            "warning: relay registration failed ({error}) — deposits to you \
             may fail until a relay takes the registration"
        );
    }
    if flags.iter().any(|(flag, _)| flag == "--qr") {
        let code = qrcode::QrCode::new(payload.as_bytes()).map_err(|e| format!("qr: {e}"))?;
        println!(
            "{}",
            code.render::<qrcode::render::unicode::Dense1x2>().build()
        );
    }
    client.close().await;
    Ok(())
}

async fn contact_add(args: &[String]) -> Result<(), String> {
    let (flags, positionals) = parse_flags(args)?;
    let [payload] = positionals.as_slice() else {
        return Err(format!("exactly one ZINK:... payload expected\n{USAGE}"));
    };
    let record = ContactRecord::from_qr_string(payload).map_err(|e| format!("record: {e}"))?;
    let client = open_client(&flags).await?;
    let petname = client
        .add_contact(&record, optional(&flags, "--name")?)
        .await?;
    println!("added contact {petname:?}");
    client.close().await;
    Ok(())
}

/// The explicit update act (R1, 5-relay-lifecycle): a re-scan of someone
/// already stored — replaces their record, keeps the petname. What the
/// app's confirm card runs; here the command name is the confirm.
async fn contact_update(args: &[String]) -> Result<(), String> {
    let (flags, positionals) = parse_flags(args)?;
    let [payload] = positionals.as_slice() else {
        return Err(format!("exactly one ZINK:... payload expected\n{USAGE}"));
    };
    let record = ContactRecord::from_qr_string(payload).map_err(|e| format!("record: {e}"))?;
    let client = open_client(&flags).await?;
    let petname = client.update_contact(&record).await?;
    println!("updated contact {petname:?}");
    client.close().await;
    Ok(())
}

/// List person entries (S2): the local lens over clusters — each label with
/// its member device entries. What send-by-name resolves.
async fn persons(args: &[String]) -> Result<(), String> {
    let (flags, _) = parse_flags(args)?;
    let client = open_client(&flags).await?;
    let persons = client.persons().await?;
    if persons.is_empty() {
        println!("no persons");
    }
    for person in persons {
        println!("{}  [{}]", person.label, person.id);
        for (petname, record) in &person.members {
            let label = record
                .self_device_label()
                .map(|label| format!(" · {label}"))
                .unwrap_or_default();
            let key = record
                .keys
                .first()
                .map(|key| hex::encode(&key.0)[..8].to_string())
                .unwrap_or_default();
            println!("  {petname}{label}  ({key})");
        }
    }
    client.close().await;
    Ok(())
}

/// Resolve a person act's argument at the human boundary: a label first,
/// else an id as `persons` prints them — the acts themselves key on ids
/// (labels rename; ids identify).
async fn person_arg(client: &Client, arg: &str) -> Result<PersonId, String> {
    match client.person_by_label(arg).await {
        Ok(person) => Ok(person.id),
        Err(zink_client::Error::NotAContact(_)) => {
            let id: PersonId = arg
                .parse()
                .map_err(|_| format!("no person labeled (or with id) {arg:?}"))?;
            Ok(client.person_by_id(id).await?.id)
        }
        Err(error) => Err(error.into()),
    }
}

/// Merge one person into another — the explicit clustering act (S2).
async fn person_merge(args: &[String]) -> Result<(), String> {
    let (flags, positionals) = parse_flags(args)?;
    let [into, from] = positionals.as_slice() else {
        return Err(format!("expected <into-label> <from-label>\n{USAGE}"));
    };
    let client = open_client(&flags).await?;
    let merged = client
        .merge_persons(
            person_arg(&client, into).await?,
            person_arg(&client, from).await?,
        )
        .await?;
    println!(
        "{} now spans {} device(s)",
        merged.label,
        merged.members.len()
    );
    client.close().await;
    Ok(())
}

/// Split a member entry back out to its own person (S2).
async fn person_split(args: &[String]) -> Result<(), String> {
    let (flags, positionals) = parse_flags(args)?;
    let [member] = positionals.as_slice() else {
        return Err(format!("expected <member-petname | pubkey-hex>\n{USAGE}"));
    };
    let client = open_client(&flags).await?;
    let split = client
        .split_person(resolve_peer_key(&client, member).await?)
        .await?;
    println!("{} is its own person again", split.label);
    client.close().await;
    Ok(())
}

/// Rename a person's addressing label (S2) — my lens, local only.
async fn person_rename(args: &[String]) -> Result<(), String> {
    let (flags, positionals) = parse_flags(args)?;
    let [current, new] = positionals.as_slice() else {
        return Err(format!("expected <label> <new-label>\n{USAGE}"));
    };
    let client = open_client(&flags).await?;
    client
        .rename_person(person_arg(&client, current).await?, new)
        .await?;
    println!("renamed {current:?} to {new:?}");
    client.close().await;
    Ok(())
}

/// Delete a person: all their entries on this device, never the chats.
async fn person_delete(args: &[String]) -> Result<(), String> {
    let (flags, positionals) = parse_flags(args)?;
    let [person] = positionals.as_slice() else {
        return Err(format!("expected <label|id>\n{USAGE}"));
    };
    let client = open_client(&flags).await?;
    client
        .delete_person(person_arg(&client, person).await?)
        .await?;
    println!("deleted {person:?} — conversations stay, and they can still write to you");
    client.close().await;
    Ok(())
}

/// The recipients a `--to` / `--add` names: a person id, a device key, or
/// a name (a person label reaches the whole cluster, a petname that one
/// device — S2).
async fn recipients_arg(client: &Client, arg: &str) -> Result<Vec<Contact>, String> {
    if let Ok(id) = arg.parse::<PersonId>() {
        return Ok(client.resolve_person(id).await?);
    }
    match client.resolve_named(arg).await {
        Err(zink_client::Error::NotAContact(_)) if zink_client::hex::parse32(arg).is_ok() => {
            let key = zink_protocol::PublicKey(zink_client::hex::parse32(arg)?);
            Ok(vec![client.resolve_entry(key).await?])
        }
        resolved => Ok(resolved?),
    }
}

/// The one-way "recognize this device as me" act (D3b, multi-device.md
/// §3). The dev-tool stand-in for the app's scan + fingerprint confirm:
/// the payload the user pastes IS what they confirm.
async fn recognize(args: &[String]) -> Result<(), String> {
    let (flags, positionals) = parse_flags(args)?;
    let [payload] = positionals.as_slice() else {
        return Err(format!("exactly one ZINK:... payload expected\n{USAGE}"));
    };
    let record = ContactRecord::from_qr_string(payload).map_err(|e| format!("record: {e}"))?;
    let client = open_client(&flags).await?;
    let key = client.recognize_device(&record).await?;
    println!(
        "recognized {} ({}) as this person's device",
        record.self_claimed_name().unwrap_or("<unnamed>"),
        &hex::encode(&key.0)[..8],
    );
    client.close().await;
    Ok(())
}

/// Vouch for a contact (D4a): share your petname for them with anyone who
/// asks you about them. Explicit — nothing vouches on add.
async fn vouch(args: &[String]) -> Result<(), String> {
    let (flags, positionals) = parse_flags(args)?;
    let [petname] = positionals.as_slice() else {
        return Err(format!("exactly one petname expected\n{USAGE}"));
    };
    let client = open_client(&flags).await?;
    client
        .vouch(resolve_peer_key(&client, petname).await?)
        .await?;
    println!("vouching for {petname:?} — served to anyone who asks you about them");
    client.close().await;
    Ok(())
}

/// Repudiate a key (D4b): "I no longer recognize this key" — published in
/// your record, served with answers, and a repudiated sibling is
/// un-recognized on the spot. Advisory: observers decide what it means.
async fn repudiate(args: &[String]) -> Result<(), String> {
    let (flags, positionals) = parse_flags(args)?;
    let [target] = positionals.as_slice() else {
        return Err(format!("exactly one petname or key hex expected\n{USAGE}"));
    };
    let client = open_client(&flags).await?;
    let key = resolve_peer_key(&client, target).await?;
    client.repudiate(key).await?;
    println!(
        "repudiated {} — published in your record; contacts learn it from \
         their next pull",
        &hex::encode(&key.0)[..8],
    );
    client.close().await;
    Ok(())
}

/// Withdraw a vouch: it stops being served; fresh answers replace it away.
async fn unvouch(args: &[String]) -> Result<(), String> {
    let (flags, positionals) = parse_flags(args)?;
    let [petname] = positionals.as_slice() else {
        return Err(format!("exactly one petname expected\n{USAGE}"));
    };
    let client = open_client(&flags).await?;
    client
        .unvouch(resolve_peer_key(&client, petname).await?)
        .await?;
    println!("no longer vouching for {petname:?}");
    client.close().await;
    Ok(())
}

/// Pull re-wraps for unopenable history from paired devices (D3d) — the
/// dev-tool trigger for the opportunistic run the drain path does itself.
async fn rewrap(args: &[String]) -> Result<(), String> {
    let (flags, _) = parse_flags(args)?;
    let client = open_client(&flags).await?;
    let healed = client.rewrap_backlog().await;
    println!("{healed} message(s) became readable");
    client.close().await;
    Ok(())
}

/// List the own-devices store — this device's recognition set.
async fn devices(args: &[String]) -> Result<(), String> {
    let (flags, _) = parse_flags(args)?;
    let client = open_client(&flags).await?;
    let devices = client.recognized_devices().await;
    if devices.is_empty() {
        println!("no recognized devices");
    }
    for (key, record) in devices {
        let label = record
            .self_device_label()
            .map(|label| format!(" · {label}"))
            .unwrap_or_default();
        println!(
            "{}{label}  ({})",
            record.self_claimed_name().unwrap_or("<unnamed>"),
            &hex::encode(&key.0)[..8],
        );
    }
    client.close().await;
    Ok(())
}

async fn contacts(args: &[String]) -> Result<(), String> {
    let (flags, _) = parse_flags(args)?;
    let client = open_client(&flags).await?;
    let contacts = client.contacts().await?;
    if contacts.is_empty() {
        println!("no contacts");
    }
    for (petname, record) in contacts {
        let keys: Vec<String> = record
            .keys
            .iter()
            .map(|k| hex::encode(&k.0)[..8].to_string())
            .collect();
        // Full specs, so "does this record enable dial-by-key?" is visible:
        // an entry without `#<relay-url>` is mailbox-only (D0b).
        let relays: Vec<String> = record.relays.iter().map(RelayEntry::to_spec).collect();
        println!("{petname}  ({})", keys.join(","));
        for spec in relays {
            println!("  relay: {spec}");
        }
    }
    client.close().await;
    Ok(())
}

async fn send(args: &[String]) -> Result<(), String> {
    let (flags, positionals) = parse_flags(args)?;
    let client = open_client(&flags).await?;
    let mut contacts: Vec<Contact> = Vec::new();
    for spec in values(&flags, "--to") {
        // '@' means the raw pubkey@relay escape hatch.
        if spec.contains('@') {
            contacts.push(Contact::parse(&spec)?);
        } else {
            contacts.extend(recipients_arg(&client, &spec).await?);
        }
    }
    if contacts.is_empty() {
        return Err(format!("at least one --to required\n{USAGE}"));
    }
    let [text] = positionals.as_slice() else {
        return Err(format!("exactly one message text expected\n{USAGE}"));
    };
    let blobs = blob_drafts(&flags)?;

    // Note: unlike the app, the CLI does not flush the outbox after a send —
    // a one-shot dev command shouldn't eat a 10s-per-dead-entry backlog
    // retry on every invocation. The backlog is retried by `recv`/`listen`.
    let receipt = client
        .send(&contacts, text.clone().into_bytes(), blobs)
        .await?;
    println!(
        "sent {} (conv {}, seq {}) ({} blob(s)) via {} relay(s){}",
        hex::encode(&receipt.id.0),
        &hex::encode(&receipt.conversation.0)[..8],
        receipt.seq,
        receipt.blob_count,
        receipt.relay_count,
        delivery_note(&receipt)
    );
    client.close().await;
    Ok(())
}

/// Suffix describing how a send landed: peers reached directly (D5), relays
/// that therefore saw nothing, and what the outbox still owes.
fn delivery_note(receipt: &SendReceipt) -> String {
    let mut parts = Vec::new();
    if receipt.direct_recipients > 0 {
        parts.push(format!("{} direct", receipt.direct_recipients));
    }
    if receipt.skipped_relays > 0 {
        parts.push(format!("{} relay(s) skipped", receipt.skipped_relays));
    }
    if receipt.pending_relays > 0 {
        parts.push(format!("{} queued for retry", receipt.pending_relays));
    }
    if parts.is_empty() {
        String::new()
    } else {
        format!(" — {}", parts.join(", "))
    }
}

async fn recv(args: &[String]) -> Result<(), String> {
    let (flags, positionals) = parse_flags(args)?;
    if !positionals.is_empty() {
        return Err(USAGE.to_string());
    }
    let blobs_dir = optional(&flags, "--blobs-dir")?;

    let client = open_client(&flags).await?;
    let relays = {
        let given = values(&flags, "--relay");
        if given.is_empty() {
            client.home_relays().await
        } else {
            given
                .iter()
                .map(|spec| RelayEntry::from_spec(spec))
                .collect()
        }
    };
    if relays.is_empty() {
        return Err(format!(
            "no relays: pass --relay or set home relays via my-record\n{USAGE}"
        ));
    }
    let report = client.recv(&relays).await?;
    // A partial drain is honest about being partial (De6a): these relays
    // still hold whatever they hold, so "no new messages" below would be a
    // claim we can't make.
    for failure in &report.failed {
        eprintln!("warning: {} not drained: {}", failure.relay, failure.error);
    }
    let received = report.received;
    if received.is_empty() {
        println!("no new messages");
        client.close().await;
        return Ok(());
    }
    for message in &received {
        match &message.body {
            Ok(plaintext) => println!(
                "from {}: {}",
                &hex::encode(&message.envelope.core.sender.0)[..8],
                String::from_utf8_lossy(plaintext)
            ),
            Err(e) => println!("undecryptable message ({e})"),
        }
        if !message.envelope.core.blob_refs.is_empty() {
            match &blobs_dir {
                Some(dir) => save_blobs(&client, message, dir).await?,
                None => println!(
                    "  ({} blob(s) attached; pass --blobs-dir to fetch)",
                    message.envelope.core.blob_refs.len()
                ),
            }
        }
    }
    client.close().await;
    Ok(())
}

/// Fetch every referenced blob and write it to `dir`.
async fn save_blobs(client: &Client, message: &Received, dir: &str) -> Result<(), String> {
    for blob_ref in &message.envelope.core.blob_refs {
        let plaintext = client.fetch_blob(message, &blob_ref.hash).await?;
        write_blob(dir, blob_ref, &plaintext)?;
    }
    Ok(())
}

/// List every stored conversation, labelled with the other participants.
async fn conversations(args: &[String]) -> Result<(), String> {
    let (flags, _) = parse_flags(args)?;
    let client = open_client(&flags).await?;
    // Unknown senders are quarantined into a bounded requests queue
    // (groups.md §6) rather than mixed into the main list.
    let inbox = zink_client::triage(client.conversations().await?);
    if inbox.conversations.is_empty() && inbox.requests.is_empty() {
        println!("no conversations");
    }
    // The whole own cluster is "me" (D3c): a conversation is never
    // "with mårten laptop".
    let own = client.own_keys().await;
    let line = async |summary: &zink_client::ConversationSummary| -> Result<(), String> {
        let other_keys: Vec<_> = summary
            .participants
            .iter()
            .copied()
            .filter(|key| !own.contains(key))
            .collect();
        // Deduped per person (multi-device.md §7): a two-device contact
        // labels once.
        let others = client.participant_labels(&other_keys).await?;
        println!(
            "{}  {} message(s)  with {}",
            hex::encode(&summary.id.0),
            summary.message_count,
            if others.is_empty() {
                "only me".to_string()
            } else {
                others.join(", ")
            }
        );
        Ok(())
    };
    for summary in &inbox.conversations {
        line(summary).await?;
    }
    if !inbox.requests.is_empty() {
        println!("\nmessage requests (nobody you know has written here yet):");
        for summary in &inbox.requests {
            line(summary).await?;
        }
        if inbox.dropped > 0 {
            println!("  … and {} more beyond the cap", inbox.dropped);
        }
    }
    client.close().await;
    Ok(())
}

/// Print one conversation's stored history in linearized order.
async fn history(args: &[String]) -> Result<(), String> {
    // `--ids` is a boolean flag: give it a dummy value before pair-parsing.
    let args: Vec<String> = args
        .iter()
        .flat_map(|arg| {
            if arg == "--ids" {
                vec![arg.clone(), "true".to_string()]
            } else {
                vec![arg.clone()]
            }
        })
        .collect();
    let (flags, positionals) = parse_flags(&args)?;
    let ids = flags.iter().any(|(flag, _)| flag == "--ids");
    let [wanted] = positionals.as_slice() else {
        return Err(format!(
            "exactly one conversation id (or unique prefix) expected\n{USAGE}"
        ));
    };
    let blobs_dir = optional(&flags, "--blobs-dir")?;
    let client = open_client(&flags).await?;
    let conversation = resolve_conversation(&client, wanted).await?;
    let names = client.names().await?;
    let me = client.public_key();
    for message in client.history(conversation).await? {
        let from = if message.sender == me {
            "me".to_string()
        } else {
            label(&names, &message.sender)
        };
        // Membership deltas (groups.md §2) — derived, rendered inline.
        for key in &message.joined {
            println!("  [+ {}]", label(&names, key));
        }
        for key in &message.left {
            println!("  [- {}]", label(&names, key));
        }
        // An attached reaction shows on its target, not as a line; one
        // with no target here stays readable text.
        if message.reaction.as_ref().is_some_and(|r| r.attached) {
            continue;
        }
        let from = if ids {
            format!("{} {from}", &hex::encode(&message.id.0)[..8])
        } else {
            from
        };
        let pending = if message.owed_since_ms.is_some() {
            " [pending]"
        } else {
            ""
        };
        // Delivery confirmation (De7): the recipient's *own device* said it
        // stored this — stronger than anything a relay can vouch for.
        // **Positive-only** (tenet 7): nothing is printed for its absence,
        // which means "no confirmation", not "undelivered" — a mailbox-path
        // message is very likely delivered and simply cannot say so.
        // `[pending]` stays the only negative signal, and the two can
        // honestly co-occur (one recipient acked, another relay still owed).
        let confirmed = if message.confirmed.is_empty() {
            String::new()
        } else {
            format!(
                " [✓ delivered to {}]",
                client
                    .participant_labels(&message.confirmed)
                    .await?
                    .join(", ")
            )
        };
        // Concurrency markers (D4d, tenet 7): real data the linear
        // default would otherwise hide; the order is unchanged.
        let crossed = if message.crossed {
            " [⇄ crossed in flight]"
        } else {
            ""
        };
        let merged = if message.merged {
            " [merged branches]"
        } else {
            ""
        };
        match &message.body {
            Ok(plaintext) => println!(
                "{from}: {}{pending}{confirmed}{crossed}{merged}",
                String::from_utf8_lossy(plaintext)
            ),
            Err(e) => println!("{from}: <unopenable: {e}>{pending}{confirmed}{crossed}{merged}"),
        }
        if !message.reactions.is_empty() {
            println!("  {}", reaction_chips(&names, &me, &message.reactions));
        }
        match &blobs_dir {
            Some(dir) => {
                for blob_ref in &message.blob_refs {
                    let plaintext = client
                        .fetch_stored_blob(conversation, message.id, &blob_ref.hash)
                        .await?;
                    write_blob(dir, blob_ref, &plaintext)?;
                }
            }
            None if !message.blob_refs.is_empty() => println!(
                "  ({} blob(s) attached; pass --blobs-dir to fetch)",
                message.blob_refs.len()
            ),
            None => {}
        }
    }
    client.close().await;
    Ok(())
}

/// Reply into a stored conversation: participants resolve back to contact
/// records; unreachable keys are called out, not silently dropped.
async fn reply(args: &[String]) -> Result<(), String> {
    let (flags, positionals) = parse_flags(args)?;
    let [wanted, text] = positionals.as_slice() else {
        return Err(format!(
            "exactly one conversation id (or prefix) and one text expected\n{USAGE}"
        ));
    };
    let client = open_client(&flags).await?;
    let conversation = resolve_conversation(&client, wanted).await?;
    let resolved = client.reply_contacts(conversation).await?;
    for key in &resolved.unknown {
        eprintln!(
            "warning: no route for participant {} — they stay a recipient \
             (membership holds) but receive nothing until a route is learned",
            &hex::encode(&key.0)[..8]
        );
    }
    // --add grows the recipient set (groups.md §2): the signed recipients
    // list is the membership announcement — no other mechanism exists.
    let mut contacts = resolved.contacts;
    for name in values(&flags, "--add") {
        contacts.extend(recipients_arg(&client, &name).await?);
    }
    if contacts.iter().all(|contact| contact.relays.is_empty()) {
        return Err("no routable participants — add or learn their records first".into());
    }
    let receipt = client
        .send_in(conversation, &contacts, text.clone().into_bytes(), vec![])
        .await?;
    println!(
        "replied in {} (seq {}) via {} relay(s){}",
        &hex::encode(&receipt.conversation.0)[..8],
        receipt.seq,
        receipt.relay_count,
        delivery_note(&receipt)
    );
    client.close().await;
    Ok(())
}

/// `[👍 Bob, me] [🎉 Bob]` — one chip per emoji, in first-reacted order.
fn reaction_chips(names: &Names, me: &PublicKey, reactions: &[Reaction]) -> String {
    let mut chips: Vec<(&Emoji, Vec<String>)> = Vec::new();
    for reaction in reactions {
        let who = if reaction.by == *me {
            "me".to_string()
        } else {
            label(names, &reaction.by)
        };
        match chips
            .iter_mut()
            .find(|(emoji, _)| *emoji == &reaction.emoji)
        {
            Some((_, people)) => people.push(who),
            None => chips.push((&reaction.emoji, vec![who])),
        }
    }
    chips
        .iter()
        .map(|(emoji, people)| format!("[{emoji} {}]", people.join(", ")))
        .collect::<Vec<_>>()
        .join(" ")
}

/// React to a stored message, or take a reaction back (project 17).
async fn react(args: &[String], verb: ReactionVerb) -> Result<(), String> {
    let (flags, positionals) = parse_flags(args)?;
    let [wanted, message, emoji] = positionals.as_slice() else {
        return Err(format!(
            "a conversation id, a message id and an emoji expected\n{USAGE}"
        ));
    };
    let emoji: Emoji = emoji.parse()?;
    let client = open_client(&flags).await?;
    let conversation = resolve_conversation(&client, wanted).await?;
    let matching: Vec<MessageId> = client
        .history(conversation)
        .await?
        .into_iter()
        .map(|stored| stored.id)
        .filter(|id| hex::encode(&id.0).starts_with(message.as_str()))
        .collect();
    let target = match matching.as_slice() {
        [one] => *one,
        [] => return Err(format!("no message matches {message:?}")),
        _ => return Err(format!("{message:?} is ambiguous — give more of the id")),
    };
    let staged = client
        .stage_reaction(conversation, target, emoji.clone(), verb)
        .await?;
    let receipt = client.deliver(&staged).await?;
    let did = match verb {
        ReactionVerb::To => "reacted",
        ReactionVerb::Fro => "took back",
    };
    println!(
        "{did} {emoji} in {} via {} relay(s){}",
        &hex::encode(&receipt.conversation.0)[..8],
        receipt.relay_count,
        delivery_note(&receipt)
    );
    client.close().await;
    Ok(())
}

/// Pull a conversation's missing ancestors from a peer (D0 sync), walking back
/// to the genesis so a mid-conversation joiner can build the DAG and reply. The
/// peer must be running to serve (e.g. `listen`, which prints its address).
/// The peer is a dial string `<endpoint-id>@<ip:port>`, or — D0b — a contact
/// petname / device-key hex, reached by key via the relay URL in their stored
/// record (holepunched direct, relayed as fallback).
async fn backfill(args: &[String]) -> Result<(), String> {
    let (flags, positionals) = parse_flags(args)?;
    let [wanted, peer] = positionals.as_slice() else {
        return Err(format!(
            "exactly one conversation id (or prefix) and one peer expected\n{USAGE}"
        ));
    };
    let client = open_client(&flags).await?;
    let conversation = resolve_conversation(&client, wanted).await?;
    let fetched = if peer.contains('@') {
        client.backfill(conversation, peer).await?
    } else {
        let key = resolve_peer_key(&client, peer).await?;
        client.backfill_by_key(conversation, key).await?
    };
    println!("backfilled {fetched} message(s) from {peer}");
    client.close().await;
    Ok(())
}

/// A peer named on the command line: a contact petname, or a device-key hex.
/// A petname several contacts carry is refused, listing their keys.
async fn resolve_peer_key(client: &Client, peer: &str) -> Result<zink_protocol::PublicKey, String> {
    match client.entry_by_petname(peer).await {
        Ok(record) => record
            .keys
            .first()
            .copied()
            .ok_or_else(|| "contact record has no keys".to_string()),
        Err(zink_client::Error::NotAContact(_)) => {
            Ok(zink_protocol::PublicKey(zink_client::hex::parse32(peer)?))
        }
        Err(error) => Err(error.into()),
    }
}

/// Ask every dialable contact "who is this key?" (D1b, who-is-this.md §5).
/// Prints each answer with its provenance and shareable payload (feed it
/// to `contact-add` to promote), then the ranked resolution over
/// everything learned so far. Manual by design — asking reveals your
/// interest in the key to everyone asked.
async fn who_is(args: &[String]) -> Result<(), String> {
    let (flags, positionals) = parse_flags(args)?;
    let [subject] = positionals.as_slice() else {
        return Err(format!(
            "exactly one subject (petname or key hex) expected\n{USAGE}"
        ));
    };
    let client = open_client(&flags).await?;
    let key = resolve_peer_key(&client, subject).await?;
    let outcome = client.who_is(key).await?;
    println!(
        "asked {} contact(s), {} unreachable",
        outcome.asked, outcome.unreachable
    );
    let answers = outcome.answers;
    if answers.is_empty() {
        println!("no answers");
    }
    for answer in &answers {
        let name = answer
            .record
            .self_claimed_name()
            .unwrap_or("(no valid self-claim)");
        let device = answer
            .record
            .self_device_label()
            .map(|label| format!(", their {label:?}"))
            .unwrap_or_default();
        println!(
            "{} holds a record: calls themself {name:?}{device} — {}",
            answer.responder_petname,
            answer.record.to_qr_string()
        );
    }
    // Disavowals (D4b): every valid negative renders with WHO says it;
    // only same-person ones exclude from addressing.
    for disavowal in client.disavowals(key).await? {
        println!(
            "disavowed by {}{}",
            disavowal.attester_label,
            if disavowal.excludes {
                " — excluded from your replies (their own key disavowed it)"
            } else {
                " (third-party claim — a warning, never an exclusion)"
            }
        );
    }
    // Link evidence (D3c, multi-device.md §7): says WHO claims, tiered —
    // the one-way tier is a claim, the mutual one is consent-proof.
    for evidence in client.device_evidence(key).await? {
        match evidence.tier {
            zink_protocol::LinkTier::MutuallyConfirmed => println!(
                "device evidence: {} and this key vouch each other (mutually confirmed)",
                evidence.petname
            ),
            _ => println!(
                "device evidence: {} says this is their device (unconfirmed by the key)",
                evidence.petname
            ),
        }
    }
    match client.resolve_name(key).await? {
        ResolvedName::Petname(petname) => println!("resolved: contact {petname:?}"),
        ResolvedName::Learned(names) => {
            for name in names {
                let confirmed = if name.confirmed_by_subject {
                    ", confirmed by themself"
                } else {
                    ""
                };
                let held = if name.held_by.is_empty() {
                    String::new()
                } else {
                    format!(", records held by {}", name.held_by.join(", "))
                };
                let endorsed = if name.endorsed_by.is_empty() {
                    String::new()
                } else {
                    format!(", vouched by {}", name.endorsed_by.join(", "))
                };
                println!(
                    "resolved: {:?} (revision {}){confirmed}{held}{endorsed}",
                    name.name, name.revision
                );
            }
        }
        ResolvedName::Unknown => println!("resolved: unknown key"),
    }
    client.close().await;
    Ok(())
}

/// Set this device's avatar (D1d): encrypt-once, cache, claim, push to the
/// home relays. Re-run `my-record` afterwards — the printed record now
/// carries the avatar claim, and contacts need a record with the claim to
/// fetch (existing contacts pick it up via `who-is` freshness).
async fn set_avatar(args: &[String]) -> Result<(), String> {
    let (flags, positionals) = parse_flags(args)?;
    let [path] = positionals.as_slice() else {
        return Err(format!("exactly one image file expected\n{USAGE}"));
    };
    let image = std::fs::read(path).map_err(|e| format!("read {path}: {e}"))?;
    let client = open_client(&flags).await?;
    let receipt = client.set_avatar(image).await?;
    println!(
        "avatar set: hash {} revision {} — pushed to {} relay(s)",
        hex::encode(&receipt.hash.0),
        receipt.revision,
        receipt.pushed_relays
    );
    client.close().await;
    Ok(())
}

/// Fetch + decrypt the best-believed avatar for a contact or key (D1d).
async fn avatar(args: &[String]) -> Result<(), String> {
    let (flags, positionals) = parse_flags(args)?;
    let [subject] = positionals.as_slice() else {
        return Err(format!(
            "exactly one subject (petname or key hex) expected\n{USAGE}"
        ));
    };
    let client = open_client(&flags).await?;
    let key = resolve_peer_key(&client, subject).await?;
    match client.avatar(key).await? {
        Some(bytes) => {
            match optional(&flags, "--out")? {
                Some(out) => {
                    std::fs::write(&out, &bytes).map_err(|e| format!("write {out}: {e}"))?;
                    println!("avatar: {} bytes -> {out}", bytes.len());
                }
                None => println!("avatar: {} bytes", bytes.len()),
            };
        }
        None => println!("no avatar"),
    }
    client.close().await;
    Ok(())
}

/// Live delivery: subscribe to every relay and print messages as they are
/// nudged in. Runs until killed — the dev-tool sibling of the app's
/// subscription tasks.
async fn listen(args: &[String]) -> Result<(), String> {
    let (flags, positionals) = parse_flags(args)?;
    if !positionals.is_empty() {
        return Err(USAGE.to_string());
    }
    let client = std::sync::Arc::new(open_client(&flags).await?);
    let relays = {
        let given = values(&flags, "--relay");
        if given.is_empty() {
            client.home_relays().await
        } else {
            given
                .iter()
                .map(|spec| RelayEntry::from_spec(spec))
                .collect()
        }
    };
    if relays.is_empty() {
        return Err(format!(
            "no relays: pass --relay or set home relays via my-record\n{USAGE}"
        ));
    }
    let names = std::sync::Arc::new(client.names().await?);
    if let Ok(addr) = client.sync_address() {
        // What a peer dials to backfill history from this device (D0 sync).
        println!("peer sync address: {addr}");
    }
    // Direct arrivals (D5): peers hand these over with no mailbox and so no
    // nudge — the sink is the only way they surface live. The heal pass runs
    // off-thread because the sink fires on the router's task.
    {
        let (client, names) = (client.clone(), names.clone());
        let sink_client = client.clone();
        client.on_direct_delivery(move |messages| {
            print_arrivals(&names, &messages, true);
            let client = sink_client.clone();
            tokio::spawn(async move { client.after_direct(&messages).await });
        });
    }
    println!("listening on {} relay(s)…", relays.len());
    let mut loops = Vec::new();
    for relay in relays {
        let (client, names) = (client.clone(), names.clone());
        loops.push(tokio::spawn(async move {
            client
                .subscribe(&relay, |messages| print_arrivals(&names, &messages, false))
                .await;
        }));
    }
    // The explicit reachability signal (De6c). Printed *after* the loops are
    // spawned, so registering mailboxes (a direct dial, no homing needed)
    // proceeds while we wait; and printed at all because "listening" is not
    // "reachable" — dial-by-key needs a home relay connection, which lands
    // roughly a second later. Anything waiting to reach this device by key
    // (who-is, backfill, direct delivery — and the e2e suite) can block on
    // this line instead of polling for it.
    match client
        .await_reachable(std::time::Duration::from_secs(15))
        .await
    {
        // One verdict line, always printed, with a stable `reachability:`
        // prefix — so a watcher can wait for *the answer* and then read
        // which answer it was. The negatives deliberately avoid the phrase
        // "reachable by key": matching is by substring, and "not reachable
        // by key" would satisfy a watcher looking for success.
        Reachable::ByKey => println!("reachability: reachable by key"),
        Reachable::NoHomeRelay => println!(
            "reachability: not dialable by key (no relay url in the profile — mailboxes still work)"
        ),
        Reachable::NotYet => {
            println!("reachability: not dialable by key (no home relay connected yet)")
        }
    }
    use std::io::Write;
    let _ = std::io::stdout().flush(); // piped stdout buffers
    for task in loops {
        let _ = task.await;
    }
    Ok(())
}

/// Print a live batch — the mailbox path and the direct path (D5) render the
/// same, with `(direct)` marking the messages no relay ever saw.
fn print_arrivals(names: &Names, messages: &[Received], direct: bool) {
    let how = if direct { " (direct)" } else { "" };
    for message in messages {
        let from = label(names, &message.envelope.core.sender);
        match &message.body {
            Ok(plaintext) => println!("{from}{how}: {}", String::from_utf8_lossy(plaintext)),
            Err(e) => println!("{from}{how}: <unopenable: {e}>"),
        }
        if !message.envelope.core.blob_refs.is_empty() {
            println!(
                "  ({} blob(s) attached; fetch via history --blobs-dir)",
                message.envelope.core.blob_refs.len()
            );
        }
    }
    use std::io::Write;
    let _ = std::io::stdout().flush(); // piped stdout buffers
}

/// A full conversation id, or any unambiguous hex prefix of one.
async fn resolve_conversation(client: &Client, prefix: &str) -> Result<MessageId, String> {
    let matching: Vec<MessageId> = client
        .conversations()
        .await?
        .into_iter()
        .map(|summary| summary.id)
        .filter(|id| hex::encode(&id.0).starts_with(prefix))
        .collect();
    match matching.as_slice() {
        [one] => Ok(*one),
        [] => Err(format!("no conversation matches {prefix:?}")),
        _ => Err(format!("{prefix:?} is ambiguous — give more of the id")),
    }
}

/// What I call the person holding a key, else short hex.
fn label(names: &Names, key: &PublicKey) -> String {
    names
        .of(key)
        .unwrap_or_else(|| hex::encode(&key.0)[..8].to_string())
}

/// Write one decrypted blob to `dir`, named by hash prefix and kind.
fn write_blob(dir: &str, blob_ref: &BlobRef, plaintext: &[u8]) -> Result<(), String> {
    let kind = match blob_ref.kind {
        BlobKind::Thumbnail => "thumbnail",
        BlobKind::Full => "full",
    };
    let path = Path::new(dir).join(format!(
        "{}-{kind}.bin",
        &hex::encode(&blob_ref.hash.0)[..8]
    ));
    std::fs::write(&path, plaintext).map_err(|e| format!("write {}: {e}", path.display()))?;
    println!("  saved {kind} blob to {}", path.display());
    Ok(())
}

/// `--image <file> [--thumb <file>]` → blob drafts (thumbnail first).
fn blob_drafts(flags: &[(String, String)]) -> Result<Vec<BlobDraft>, String> {
    let image = optional(flags, "--image")?;
    let thumb = optional(flags, "--thumb")?;
    let read = |path: &str, kind: BlobKind| -> Result<BlobDraft, String> {
        Ok(BlobDraft {
            kind,
            plaintext: std::fs::read(path).map_err(|e| format!("read {path}: {e}"))?,
        })
    };
    match (image, thumb) {
        (None, None) => Ok(vec![]),
        (None, Some(_)) => Err(format!("--thumb requires --image\n{USAGE}")),
        (Some(image), thumb) => {
            let mut blobs = Vec::new();
            if let Some(thumb) = thumb {
                blobs.push(read(&thumb, BlobKind::Thumbnail)?);
            }
            blobs.push(read(&image, BlobKind::Full)?);
            Ok(blobs)
        }
    }
}

/// Open the client at `--key`, with `ClientConfig`'s edge-injected tuning
/// exposed as real flags (any command that opens a client takes them):
/// `--connect-timeout-ms` shrinks the relay-connect deadline (down-relay
/// paths fail in milliseconds instead of the production 10 s);
/// `--close-deadline-ms` shortens the graceful-shutdown wait — after a
/// direct dial that got nowhere (D5), iroh takes ~3 s to settle, which a
/// one-shot command pays per invocation; shortening trades that for iroh's
/// ungraceful-abort warning on stderr. These replace the `ZINK_*_MS` env
/// back-channel (project 3, P6): tuning is an interface, not a side door.
/// `--wake-url` is the device's wake URL (project 14); a command run without
/// it registers with none, which clears one a relay holds.
async fn open_client(flags: &[(String, String)]) -> Result<Client, String> {
    let mut config = ClientConfig::default();
    if let Some(ms) = optional(flags, "--connect-timeout-ms")? {
        let ms: u64 = ms
            .parse()
            .map_err(|e| format!("--connect-timeout-ms: {e}"))?;
        config.connect_timeout = std::time::Duration::from_millis(ms);
    }
    if let Some(ms) = optional(flags, "--close-deadline-ms")? {
        let ms: u64 = ms
            .parse()
            .map_err(|e| format!("--close-deadline-ms: {e}"))?;
        config.close_deadline = std::time::Duration::from_millis(ms);
    }
    let client = Client::open_with(&single(flags, "--key")?, config).await?;
    if let Some(url) = optional(flags, "--wake-url")? {
        client.set_wake_url(Some(
            zink_protocol::WakeUrl::new(url).map_err(|e| format!("--wake-url: {e}"))?,
        ));
    }
    Ok(client)
}

/// `--flag value` pairs in order, plus positional args.
type ParsedArgs = (Vec<(String, String)>, Vec<String>);

/// Split args into `--flag value` pairs (repeatable) and positionals.
fn parse_flags(args: &[String]) -> Result<ParsedArgs, String> {
    let mut flags = Vec::new();
    let mut positionals = Vec::new();
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        if let Some(name) = arg.strip_prefix("--") {
            let value = iter.next().ok_or(format!("missing value for --{name}"))?;
            flags.push((format!("--{name}"), value.clone()));
        } else {
            positionals.push(arg.clone());
        }
    }
    Ok((flags, positionals))
}

fn values(flags: &[(String, String)], name: &str) -> Vec<String> {
    flags
        .iter()
        .filter(|(flag, _)| flag == name)
        .map(|(_, value)| value.clone())
        .collect()
}

fn single(flags: &[(String, String)], name: &str) -> Result<String, String> {
    match values(flags, name).as_slice() {
        [one] => Ok(one.clone()),
        [] => Err(format!("missing {name}\n{USAGE}")),
        _ => Err(format!("{name} given more than once\n{USAGE}")),
    }
}

fn optional(flags: &[(String, String)], name: &str) -> Result<Option<String>, String> {
    match values(flags, name).as_slice() {
        [] => Ok(None),
        [one] => Ok(Some(one.clone())),
        _ => Err(format!("{name} given more than once\n{USAGE}")),
    }
}
