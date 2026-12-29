// SPDX-License-Identifier: MIT
//! How the binary ends once a command is done.
//!
//! A meeting or a transcription may have loaded the speaker separator into
//! the process's cache. A model still alive when the process exits normally
//! is freed by C++'s static destructors after ggml's Metal device, and the
//! process aborts on the device's assert. So the separator is let go of
//! before exit, and when that misses its deadline the process ends without
//! running the static destructors at all.

/// How the process ends: the exit code the command's outcome calls for, and
/// whether to end it at once, skipping the static destructors.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Ending {
    pub code: u8,
    pub immediately: bool,
}

/// The ending for a command that `succeeded` or not, once the separator was
/// or was not `released` in time. The code is what Rust's own `main ->
/// Result` gives: 0 on success, 1 on an error.
pub(crate) fn ending(succeeded: bool, released: bool) -> Ending {
    Ending {
        code: if succeeded { 0 } else { 1 },
        immediately: !released,
    }
}

/// Lets go of the speaker separator when `main` is done, however it ends:
/// [`ReleaseSeparator::release`] on a return, `Drop` on a panic's unwind.
pub(crate) struct ReleaseSeparator {
    armed: bool,
}

impl ReleaseSeparator {
    pub(crate) fn new() -> Self {
        Self { armed: true }
    }

    /// Let go now, up to five seconds. True when every separator was freed.
    pub(crate) fn release(mut self) -> bool {
        self.armed = false;
        release_now()
    }
}

impl Drop for ReleaseSeparator {
    /// Reached only by a panic's unwind: the panic message is already out,
    /// and 101 is the code Rust gives a panic.
    fn drop(&mut self) {
        if self.armed {
            let released = release_now();
            #[cfg(unix)]
            if !released {
                end_now(101);
            }
            #[cfg(not(unix))]
            let _ = released;
        }
    }
}

fn release_now() -> bool {
    let released = macalla_session::separation::release_all_for_quit(
        std::time::Instant::now() + std::time::Duration::from_secs(5),
    );
    if !released {
        tracing::warn!("the speaker separator was still in use at exit");
    }
    released
}

/// Ends the process now with `code`, without C++'s static destructors.
/// `_exit` skips, and why nothing is lost:
///
/// - atexit handlers and C++ static destructors: the point. They are what
///   free ggml's Metal device while a model still uses it.
/// - Rust's stdout buffer, where transcripts and JSON go: flushed here
///   first, with stderr. The log is on stderr, written as each line comes.
/// - SQLite (History, the meetings library): by now the command has
///   returned and closed its connections. Both run in WAL mode besides, so a
///   commit is durable once it returns, and anything a thread still had in
///   flight is rolled back on the next open, which also checkpoints the log.
/// - The keychain: each key is read when needed; nothing is held open.
///
/// Unix only: there `_exit` is the POSIX call that ends the process at once.
/// The abort comes from the Metal device, so a Mac is where this matters;
/// on Windows the CRT's `_exit` still ends through `ExitProcess`, whose
/// handling of a C++ engine's statics has not been checked, so Windows exits
/// the usual way.
#[cfg(unix)]
pub(crate) fn end_now(code: u8) -> ! {
    use std::io::Write;
    let _ = std::io::stdout().flush();
    let _ = std::io::stderr().flush();
    // SAFETY: `_exit` takes a plain status and never returns.
    unsafe { libc::_exit(i32::from(code)) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_success_with_the_separator_released_ends_normally_with_zero() {
        assert_eq!(
            ending(true, true),
            Ending {
                code: 0,
                immediately: false
            }
        );
    }

    #[test]
    fn an_error_with_the_separator_released_ends_normally_with_one() {
        assert_eq!(
            ending(false, true),
            Ending {
                code: 1,
                immediately: false
            }
        );
    }

    #[test]
    fn a_success_with_the_separator_still_held_ends_at_once_with_zero() {
        assert_eq!(
            ending(true, false),
            Ending {
                code: 0,
                immediately: true
            }
        );
    }

    #[test]
    fn an_error_with_the_separator_still_held_ends_at_once_with_one() {
        assert_eq!(
            ending(false, false),
            Ending {
                code: 1,
                immediately: true
            }
        );
    }
}
