//! Embeds `git describe`, so the Diagnostics page can say which build is
//! running (as crates/zink-relay/build.rs does for the relay).

use std::process::Command;

fn main() {
    // Re-run when the checkout moves — an approximation (HEAD + index
    // cover commits, branch switches, and staged changes), good enough
    // for dev; release builds are fresh anyway.
    println!("cargo:rerun-if-changed=../../.git/HEAD");
    println!("cargo:rerun-if-changed=../../.git/index");
    let describe = Command::new("git")
        .args(["describe", "--tags", "--always", "--dirty"])
        .output()
        .ok()
        .filter(|output| output.status.success())
        .map(|output| String::from_utf8_lossy(&output.stdout).trim().to_string())
        .unwrap_or_else(|| "unknown".to_string());
    println!("cargo:rustc-env=ZINK_BUILD_INFO={describe}");
}
