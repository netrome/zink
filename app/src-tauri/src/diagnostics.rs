//! Reading back what this device recorded about itself: the end of the log
//! (`install_diagnostics` writes it) and the push wakes, which Kotlin
//! records in a file of its own (`Diag.kt`).

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

use zink_app_dto::{Diagnostics, Wake};

/// The log's file, in the app data dir.
pub(crate) const LOG_FILE: &str = "diag.log";

/// Kotlin's, one `<epoch ms> <summary>` line per wake.
const WAKES_FILE: &str = "files/kotlin-diag.log";

/// How much of a file's end is read.
const TAIL_BYTES: u64 = 64 * 1024;

const WAKES_SHOWN: usize = 20;

pub(crate) fn read(data_dir: &Path) -> Diagnostics {
    let wakes = || {
        let lines = tail(&data_dir.join(WAKES_FILE), TAIL_BYTES).unwrap_or_default();
        recent_wakes(&lines)
    };
    Diagnostics {
        wakes: cfg!(target_os = "android").then(wakes),
        log: tail(&data_dir.join(LOG_FILE), TAIL_BYTES),
    }
}

/// The last whole lines of a file, `max` bytes of them at most.
fn tail(path: &Path, max: u64) -> Option<String> {
    let mut file = File::open(path).ok()?;
    let skipped = file.metadata().ok()?.len().saturating_sub(max);
    file.seek(SeekFrom::Start(skipped)).ok()?;
    let mut bytes = Vec::new();
    // Bounded, because the log may grow meanwhile.
    file.take(max).read_to_end(&mut bytes).ok()?;
    let text = String::from_utf8_lossy(&bytes);
    let whole = match text.split_once('\n') {
        Some((_cut, rest)) if skipped > 0 => rest,
        _ => &text,
    };
    Some(whole.to_string())
}

/// The latest wakes in Kotlin's file, newest first.
fn recent_wakes(lines: &str) -> Vec<Wake> {
    lines
        .lines()
        .rev()
        .filter_map(|line| {
            let (at_ms, summary) = line.split_once(' ')?;
            Some(Wake {
                at_ms: at_ms.parse().ok()?,
                summary: summary.to_string(),
            })
        })
        .take(WAKES_SHOWN)
        .collect()
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::{recent_wakes, tail};
    use zink_app_dto::Wake;

    #[test]
    fn tail__should_return_only_whole_lines_from_the_end() {
        // Given
        let name = format!("zink-tail-test-{}", std::process::id());
        let path = std::env::temp_dir().join(name);
        std::fs::write(&path, "first\nsecond\nthird\n").expect("write");

        // When
        let cut = tail(&path, 10);
        let all = tail(&path, 1000);
        std::fs::remove_file(&path).expect("remove");
        let missing = tail(&path, 1000);

        // Then
        assert_eq!(cut.as_deref(), Some("third\n"));
        assert_eq!(all.as_deref(), Some("first\nsecond\nthird\n"));
        assert_eq!(missing, None);
    }

    #[test]
    fn recent_wakes__should_be_newest_first_and_skip_what_is_no_wake() {
        // Given
        let lines = "1000 wake: 1 msgs\n  a stray line\n2000 wake: FAILED: x\n";

        // When
        let wakes = recent_wakes(lines);

        // Then
        let wake = |at_ms, summary: &str| Wake {
            at_ms,
            summary: summary.to_string(),
        };
        assert_eq!(
            wakes,
            vec![wake(2000, "wake: FAILED: x"), wake(1000, "wake: 1 msgs")]
        );
    }
}
