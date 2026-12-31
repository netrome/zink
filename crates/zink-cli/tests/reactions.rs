//! Project 17 S1 end to end: a reaction is an ordinary message, so it
//! travels like one and lands on its target on both devices.

mod common;

use common::{cli, key_path, spawn_relay, stdout_of, temp_dir};

fn record_payload(key: &str, name: &str, relay: &str) -> String {
    stdout_of(&cli(&[
        "my-record",
        "--key",
        key,
        "--name",
        name,
        "--relay",
        relay,
    ]))
    .lines()
    .next()
    .expect("record payload line")
    .to_string()
}

fn history(key: &str, conversation: &str) -> Vec<String> {
    stdout_of(&cli(&["history", "--key", key, conversation]))
        .lines()
        .map(str::to_string)
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
#[allow(non_snake_case)]
async fn react__should_land_on_the_target_on_both_devices_and_come_off_again() {
    // Given: alice and bob in a conversation
    let (_router, dial) = spawn_relay().await;
    let dir = temp_dir("reactions");
    let key_a = key_path(&dir, "alice.key");
    let key_b = key_path(&dir, "bob.key");
    cli(&["keygen", &key_a]);
    cli(&["keygen", &key_b]);
    let record_a = record_payload(&key_a, "Alice", &dial);
    let record_b = record_payload(&key_b, "Bob", &dial);
    cli(&["contact-add", "--key", &key_a, &record_b]);
    cli(&["contact-add", "--key", &key_b, &record_a]);
    stdout_of(&cli(&[
        "send",
        "--key",
        &key_a,
        "--to",
        "Bob",
        "see you at 8",
    ]));
    stdout_of(&cli(&["recv", "--key", &key_b]));
    let conversation = stdout_of(&cli(&["conversations", "--key", &key_b]))
        .split_whitespace()
        .next()
        .expect("conversation id")
        .to_string();
    let listed = stdout_of(&cli(&["history", "--key", &key_b, "--ids", &conversation]));
    let message = listed.split_whitespace().next().expect("message id");

    // When: bob reacts twice, alice once
    for emoji in ["👍", "🎉"] {
        stdout_of(&cli(&[
            "react",
            "--key",
            &key_b,
            &conversation,
            message,
            emoji,
        ]));
    }
    stdout_of(&cli(&["recv", "--key", &key_a]));
    stdout_of(&cli(&[
        "react",
        "--key",
        &key_a,
        &conversation,
        message,
        "👍",
    ]));
    stdout_of(&cli(&["recv", "--key", &key_b]));

    // Then: chips under the one message, no extra lines
    assert_eq!(
        history(&key_a, &conversation),
        ["me: see you at 8", "  [👍 Bob, me] [🎉 Bob]"],
    );
    assert_eq!(
        history(&key_b, &conversation),
        ["Alice: see you at 8", "  [👍 me, Alice] [🎉 me]"],
    );

    // When: bob takes one back
    stdout_of(&cli(&[
        "unreact",
        "--key",
        &key_b,
        &conversation,
        message,
        "👍",
    ]));
    stdout_of(&cli(&["recv", "--key", &key_a]));

    // Then: what stands, oldest first
    assert_eq!(
        history(&key_a, &conversation),
        ["me: see you at 8", "  [🎉 Bob] [👍 me]"],
    );

    std::fs::remove_dir_all(&dir).expect("clean up temp dir");
}

#[tokio::test(flavor = "multi_thread")]
#[allow(non_snake_case)]
async fn react__should_refuse_a_word() {
    // Given
    let dir = temp_dir("reactions-word");
    let key = key_path(&dir, "alice.key");
    cli(&["keygen", &key]);

    // When
    let output = cli(&["react", "--key", &key, "00", "00", "lol"]);

    // Then
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("not an emoji"), "got: {stderr}");

    std::fs::remove_dir_all(&dir).expect("clean up temp dir");
}
