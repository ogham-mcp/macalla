// SPDX-License-Identifier: MIT
//! Bring a transcript another app exported into the meetings library: the
//! use case both apps share. The file is read with the reader the person
//! named ([`crate::summary::read_transcript_as`]), and kept whole, in one
//! write, as a meeting with no recording
//! ([`SqliteMeetings::keep_import`]).
//!
//! The same file twice is one meeting: its bytes are hashed, and a file
//! whose hash a meeting in the library already has is not kept again. A
//! meeting in the Trash does not count, so a file brought back after its
//! meeting was deleted is kept anew.
//!
//! Two steps, so an app can read the file without holding its library:
//! [`prepare`] reads, parses and hashes, touching no store, and [`keep`]
//! checks the hash and keeps. [`import_transcript`] is both.

use crate::meetings::{NewImport, SqliteMeetings};
use crate::summary::{transcript_as, ImportSource};
use crate::{Error, Result};
use macalla_core::vtt::Turn;
use std::path::Path;

/// What [`import_transcript`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Imported {
    /// Kept as the meeting with this id.
    Kept(i64),
    /// The library already has this file as the meeting with this id, and
    /// nothing was written.
    AlreadyThere(i64),
}

/// A transcript file read, parsed and hashed by [`prepare`], ready to
/// [`keep`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Prepared {
    name: String,
    title: String,
    from: ImportSource,
    turns: Vec<Turn>,
    hash: String,
}

/// Read the transcript at `path`, exported from `from`, parse it and hash
/// its bytes. Touches no store. The title is the file's stem as it is.
///
/// Refused: a file that cannot be read ([`Error::TranscriptRead`]) and one
/// not in `from`'s shape ([`Error::NotOtterTxt`]).
pub fn prepare(path: &Path, from: ImportSource) -> Result<Prepared> {
    let read_error = |source| Error::TranscriptRead {
        path: path.to_path_buf(),
        source,
    };
    // Read once: the words kept are the words hashed.
    let bytes = std::fs::read(path).map_err(read_error)?;
    let text = std::str::from_utf8(&bytes)
        .map_err(|e| read_error(std::io::Error::new(std::io::ErrorKind::InvalidData, e)))?;
    let transcript = transcript_as(text, path, from)?;
    let lossy = |part: Option<&std::ffi::OsStr>| {
        part.map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_default()
    };
    Ok(Prepared {
        name: lossy(path.file_name()),
        title: lossy(path.file_stem()),
        from,
        turns: transcript.turns,
        hash: content_hash(&bytes),
    })
}

/// Keep `prepared` in `store`, unless a meeting in the library already has
/// its file. An Otter `.txt` holds no date, so the meeting ends at `now_ms`
/// (milliseconds since the Unix epoch, the caller's clock reading, so a test
/// can choose it) and starts as long before as its last turn starts. Every
/// turn has no voice: a named speaker is already told apart.
pub fn keep(store: &mut SqliteMeetings, prepared: Prepared, now_ms: u64) -> Result<Imported> {
    let length_ms = prepared.turns.iter().map(|t| t.end_ms).max().unwrap_or(0);
    let meeting = NewImport {
        name: prepared.name,
        from: prepared.from,
        started_ms: now_ms.saturating_sub(length_ms),
        title: prepared.title,
    };
    Ok(store.keep_import(meeting, &prepared.turns, now_ms, &prepared.hash)?)
}

/// [`prepare`] then [`keep`].
pub fn import_transcript(
    store: &mut SqliteMeetings,
    path: &Path,
    from: ImportSource,
    now_ms: u64,
) -> Result<Imported> {
    keep(store, prepare(path, from)?, now_ms)
}

/// The SHA-256 of `bytes`, in lower-case hex.
fn content_hash(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use macalla_core::meetings::{MeetingStore, Origin};

    const SAMPLE: &str = include_str!("../../../fixtures/sample-meeting-otter.txt");
    const MESSY: &str = include_str!("../../../fixtures/messy-meeting-otter.txt");

    /// A folder of its own for one test, with `files` written into it.
    fn folder(name: &str, files: &[(&str, &str)]) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "macalla-import-{name}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        for (file, text) in files {
            std::fs::write(dir.join(file), text).unwrap();
        }
        dir
    }

    #[test]
    fn an_otter_file_is_kept_whole_as_a_meeting_named_by_its_stem() {
        let dir = folder("kept", &[("Weekly sync (draft).v2.txt", SAMPLE)]);
        let mut store = SqliteMeetings::in_memory().unwrap();

        let imported = import_transcript(
            &mut store,
            &dir.join("Weekly sync (draft).v2.txt"),
            ImportSource::Otter,
            10_000_000,
        )
        .unwrap();

        let Imported::Kept(id) = imported else {
            panic!("{imported:?}");
        };
        let m = store.get(id).unwrap().unwrap();
        assert_eq!(m.title, "Weekly sync (draft).v2");
        assert_eq!(
            m.origin,
            Origin::Import {
                name: "Weekly sync (draft).v2.txt".into(),
                from: ImportSource::Otter,
            }
        );
        // Ends when it was imported, and starts as long before as the
        // transcript runs: its last turn starts at 1:12:30.
        assert_eq!(m.ended_ms, Some(10_000_000));
        assert_eq!(m.started_ms, 10_000_000 - 4_350_000);
        assert_eq!(m.turns.len(), 5);
        assert_eq!(m.turns[0].speaker.as_deref(), Some("Aoife Byrne"));
        assert_eq!(m.turns[1].start_ms, 7_000);
        assert_eq!(m.voices, vec![None; 5]);
        assert!(m.summary.is_none());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_same_file_twice_is_one_meeting_even_under_another_name() {
        let dir = folder("twice", &[("a.txt", MESSY), ("copy of a.txt", MESSY)]);
        let mut store = SqliteMeetings::in_memory().unwrap();

        let first =
            import_transcript(&mut store, &dir.join("a.txt"), ImportSource::Otter, 1_000).unwrap();
        let Imported::Kept(id) = first else {
            panic!("{first:?}");
        };
        let again = import_transcript(&mut store, &dir.join("a.txt"), ImportSource::Otter, 2_000);
        let copy = import_transcript(
            &mut store,
            &dir.join("copy of a.txt"),
            ImportSource::Otter,
            3_000,
        );

        assert_eq!(again.unwrap(), Imported::AlreadyThere(id));
        assert_eq!(copy.unwrap(), Imported::AlreadyThere(id));
        assert_eq!(store.list().unwrap().len(), 1, "nothing more was written");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_file_whose_meeting_is_in_the_trash_or_erased_is_kept_again() {
        let dir = folder("trashed", &[("a.txt", SAMPLE)]);
        let path = dir.join("a.txt");
        let mut store = SqliteMeetings::in_memory().unwrap();
        let Imported::Kept(first) =
            import_transcript(&mut store, &path, ImportSource::Otter, 1_000).unwrap()
        else {
            panic!("not kept");
        };
        store.delete(first, 5).unwrap();

        let Imported::Kept(second) =
            import_transcript(&mut store, &path, ImportSource::Otter, 2_000).unwrap()
        else {
            panic!("a meeting in the Trash still counted");
        };
        assert_ne!(first, second);
        store.delete_forever(second).unwrap();
        assert!(matches!(
            import_transcript(&mut store, &path, ImportSource::Otter, 3_000).unwrap(),
            Imported::Kept(_)
        ));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_file_that_is_not_otters_or_cannot_be_read_is_refused_and_nothing_is_kept() {
        let dir = folder("refused", &[("notes.txt", "We ship on Friday.\n")]);
        let mut store = SqliteMeetings::in_memory().unwrap();

        let not_otter = import_transcript(
            &mut store,
            &dir.join("notes.txt"),
            ImportSource::Otter,
            1_000,
        );
        let missing = import_transcript(
            &mut store,
            &dir.join("nowhere.txt"),
            ImportSource::Otter,
            1_000,
        );

        assert!(
            matches!(&not_otter, Err(Error::NotOtterTxt { path }) if path == &dir.join("notes.txt")),
            "{not_otter:?}"
        );
        assert!(
            matches!(missing, Err(Error::TranscriptRead { .. })),
            "{missing:?}"
        );
        assert!(store.list().unwrap().is_empty());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_stem_with_spaces_at_its_ends_is_kept_trimmed() {
        let dir = folder("trim", &[(" Weekly sync .txt", SAMPLE)]);
        let mut store = SqliteMeetings::in_memory().unwrap();
        let Imported::Kept(id) = import_transcript(
            &mut store,
            &dir.join(" Weekly sync .txt"),
            ImportSource::Otter,
            10_000_000,
        )
        .unwrap() else {
            panic!("not kept");
        };
        // The library keeps every title trimmed, as `create` does, so the
        // stem "as it is" loses only the spaces at its ends.
        assert_eq!(store.get(id).unwrap().unwrap().title, "Weekly sync");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn two_reads_of_the_same_file_before_either_is_kept_make_one_meeting() {
        let dir = folder("race", &[("a.txt", SAMPLE)]);
        let mut store = SqliteMeetings::in_memory().unwrap();
        // Both read outside the library, as the app reads them.
        let first = prepare(&dir.join("a.txt"), ImportSource::Otter).unwrap();
        let second = prepare(&dir.join("a.txt"), ImportSource::Otter).unwrap();

        let Imported::Kept(id) = keep(&mut store, first, 10_000_000).unwrap() else {
            panic!("not kept");
        };
        assert_eq!(
            keep(&mut store, second, 10_000_000).unwrap(),
            Imported::AlreadyThere(id)
        );
        assert_eq!(store.list().unwrap().len(), 1);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_hash_is_the_sha256_of_the_files_bytes() {
        assert_eq!(
            content_hash(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }
}
