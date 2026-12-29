// SPDX-License-Identifier: MIT
//! How quit ends the process once its waits are over.
//!
//! A model still alive when the process exits normally is freed by C++'s
//! static destructors after ggml's Metal device, and the process aborts on
//! the device's assert. Quit waits for every holder to let go; when one of
//! those waits misses its deadline, the process ends without running the
//! static destructors at all.

/// Whether each of quit's waits ended before the shared deadline.
#[derive(Debug, Clone, Copy)]
pub(crate) struct QuitWaits {
    pub dictation: bool,
    pub warm_up: bool,
    pub files: bool,
    pub meeting_copy: bool,
    pub separator: bool,
}

/// How the process should end after quit's waits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum QuitExit {
    /// Every wait finished: let Tauri exit the usual way.
    Normal,
    /// A wait missed: something may still hold a model, so end the process
    /// before the static destructors can free it.
    Immediately,
}

impl QuitWaits {
    pub(crate) fn exit(self) -> QuitExit {
        let Self {
            dictation,
            warm_up,
            files,
            meeting_copy,
            separator,
        } = self;
        if dictation && warm_up && files && meeting_copy && separator {
            QuitExit::Normal
        } else {
            QuitExit::Immediately
        }
    }
}

/// Ends the process now, without C++'s static destructors, after Tauri's own
/// cleanup (`cleanup_before_exit`, which it would otherwise run right after
/// the `Exit` handler returns). `_exit` skips, and why nothing is lost:
///
/// - atexit handlers and C++ static destructors: the point. They are what
///   free ggml's Metal device while a model still uses it.
/// - Rust's stdout buffer: flushed here first; stderr is unbuffered.
/// - The log: `logging.rs` writes each line straight to its file through a
///   `Mutex<File>` and to stderr, with no worker thread or buffer to flush.
/// - SQLite (History, the meetings library): both run in WAL mode, so a
///   commit is durable once it returns and a transaction cut off is rolled
///   back on the next open, which also checkpoints the log. The connections
///   live in Tauri's managed state, which the normal exit does not drop
///   either, so no close-time checkpoint is lost.
/// - The keychain: each key is read when needed; nothing is held open.
/// - Tauri's teardown: `cleanup_before_exit` runs here first (tray icons,
///   the resource tables, among them the single-instance socket). Only the
///   restart hook is skipped, which this app never sets.
/// - The meeting copy writes each file under a temporary name and renames it
///   into place, so a cut-off write leaves no half copy.
///
/// Unix only: there `_exit` is the POSIX call that ends the process at once.
/// The abort comes from the Metal device, so a Mac is where this matters;
/// on Windows the CRT's `_exit` still ends through `ExitProcess`, whose
/// handling of a C++ engine's statics has not been checked, so Windows exits
/// the usual way.
#[cfg(unix)]
pub(crate) fn end_now<R: tauri::Runtime>(app: &tauri::AppHandle<R>) -> ! {
    use std::io::Write;
    app.cleanup_before_exit();
    let _ = std::io::stdout().flush();
    let _ = std::io::stderr().flush();
    // 0 because `RunEvent::Exit` carries no exit code and the app only ever
    // asks to exit with 0 (the tray's Quit).
    // SAFETY: `_exit` takes a plain status and never returns.
    unsafe { libc::_exit(0) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn all_finished() -> QuitWaits {
        QuitWaits {
            dictation: true,
            warm_up: true,
            files: true,
            meeting_copy: true,
            separator: true,
        }
    }

    #[test]
    fn every_wait_finished_exits_normally() {
        assert_eq!(all_finished().exit(), QuitExit::Normal);
    }

    #[test]
    fn any_one_missed_wait_exits_immediately() {
        let misses: [fn(&mut QuitWaits); 5] = [
            |w| w.dictation = false,
            |w| w.warm_up = false,
            |w| w.files = false,
            |w| w.meeting_copy = false,
            |w| w.separator = false,
        ];
        for (i, miss) in misses.iter().enumerate() {
            let mut waits = all_finished();
            miss(&mut waits);
            assert_eq!(waits.exit(), QuitExit::Immediately, "miss number {i}");
        }
    }

    #[test]
    fn every_wait_missed_exits_immediately() {
        let waits = QuitWaits {
            dictation: false,
            warm_up: false,
            files: false,
            meeting_copy: false,
            separator: false,
        };
        assert_eq!(waits.exit(), QuitExit::Immediately);
    }
}
