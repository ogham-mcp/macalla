// SPDX-License-Identifier: MIT
//! A live meeting's sound, kept on disk in short pieces while it runs, so a
//! crash or a kill keeps what was said, and read back at the next launch.
//!
//! The caller chooses the folder (the core never works one out). Under it,
//! one folder per meeting, named for the millisecond it started:
//!
//! ```text
//! <root>/<start-ms>/meeting.json
//! <root>/<start-ms>/notes.txt
//! <root>/<start-ms>/you-<first-sample:012>.wav
//! <root>/<start-ms>/others-<first-sample:012>.wav
//! ```
//!
//! Names are short and have no `:`, so Windows takes them.
//!
//! - **Pieces.** 16-bit PCM WAV, 16 kHz mono, [`PIECE_SAMPLES`] long, each
//!   named for the meeting's sample it starts at. A piece's header is
//!   written first with its sizes at `u32::MAX`, and the sizes are put right
//!   when it closes; its data is put on disk every five seconds of audio. A
//!   crash leaves the last piece with its sizes unset, and it reads up to
//!   its last whole sample.
//! - **Timed by samples alone.** A piece ends after a count of samples,
//!   never by the wall clock, and nothing here fills a gap: a
//!   [`crate::live_meeting::Source`] already fills its own with zeros, so a
//!   stream's sample count is the meeting's clock.
//! - **Never in the way.** Pieces are written on a thread of their own,
//!   behind a bounded channel, so a slow disk never holds a stream's poll.
//!   A full channel, or a write that fails, stops the pieces for the rest of
//!   the meeting, with a typed reason ([`RecordingStopped`]); the meeting
//!   itself goes on.
//! - **The manifest** (`meeting.json`) holds the format's version, the start,
//!   the streams and the [`State`]; once the meeting is being kept, the
//!   library id it was kept under; and how many runs have begun to hear it
//!   again, with when the first did: launches rebuilding a meeting a crash
//!   left, or the pass. It and `notes.txt` are written through a temporary
//!   file, a sync and a rename, so a crash leaves the old one or the new
//!   one, never half of one.
//! - **After a normal Finish the sound is not deleted.** The meeting is
//!   kept in the library, and the recording waits for its pass
//!   ([`State::Pass`], [`Recording::wait_for_pass`]), its manifest holding
//!   the transcript mark the meeting had as kept (`baseline`) and when it
//!   began waiting. The app hears it again ([`awaiting_pass`]), then marks
//!   it [`State::Kept`] and deletes it, whether the pass's turns went in or
//!   the person's edits kept theirs, or, when the person keeps recordings,
//!   marks it [`State::Stored`] and leaves it ([`stored`]). A pass that
//!   fails leaves it waiting; what then becomes of it is
//!   [`macalla_core::meetings::recording_fate`]'s to say.
//! - **Extending the manifest.** A field added later is read with
//!   `#[serde(default)]`, so a recording an older build left still reads,
//!   and [`VERSION`] stays as it is. Raise [`VERSION`] only for a change an
//!   older build must not read: an older build leaves a recording whose
//!   version is newer than its own alone, neither hearing nor sweeping it.
//!   [`State::Pass`] was added without raising it, on purpose: an older
//!   build cannot read that state, takes the manifest as unreadable, and
//!   its sweep deletes the recording. Only the pass is lost, since the
//!   meeting is already in the library. [`State::Stored`] raised it, and
//!   only for itself: an older build sweeping it would delete sound the
//!   person chose to keep, so a stored manifest alone is written at
//!   [`VERSION`] and every other at the first version, which every build
//!   reads and sweeps as before.
//! - **What survives.** Data is put on disk every five seconds, and on Unix
//!   the folder is synced after each piece is made and each manifest is
//!   renamed, so a crash or a kill of the app loses nothing put on disk. A
//!   power loss can still lose the last few seconds, which the disk had not
//!   written yet.
//! - **Reading back** ([`Unfinished::read`]) gives a stream as one sequence
//!   on the meeting's clock, a piece at a time, so a three-hour meeting is
//!   never all in memory. A missing piece, or one shorter than the next
//!   piece's start, reads as zeros up to it: a lost stretch is never closed
//!   up, so the two streams' times still agree.

use macalla_core::audio::SAMPLE_RATE;
use serde::{Deserialize, Serialize};
use std::fs::File;
use std::io::{BufWriter, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{sync_channel, Receiver, SyncSender, TrySendError};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

/// How long one piece is, in samples: thirty seconds.
pub const PIECE_SAMPLES: u64 = 30 * SAMPLE_RATE as u64;

/// How often a piece's data is put on disk, in samples: five seconds.
const SYNC_SAMPLES: u64 = 5 * SAMPLE_RATE as u64;

/// How many polls' worth of audio may wait for the writer. A poll brings a
/// tenth of a second or so, so this is well over a minute of both streams
/// at the usual pace, and about 3 MB; a disk further behind than that stops
/// the pieces rather than let the queue grow without end.
const BACKLOG: usize = 1_024;

/// The newest manifest version this build reads. See the module note on
/// extending it. Only a [`State::Stored`] manifest is written at it; every
/// other is written at [`FIRST_VERSION`], which every build reads.
pub const VERSION: u32 = 2;

/// The version every manifest but a [`State::Stored`] one is written at.
const FIRST_VERSION: u32 = 1;

/// The version a manifest in `state` is written at: [`State::Stored`] was
/// added after [`State::Pass`] and, unlike it, raises the version, since a
/// build older than it would take it as unreadable and its sweep would
/// delete the sound the person chose to keep. An older build leaves a newer
/// version alone. Marked as anything else to be let go of, it goes back to
/// [`FIRST_VERSION`], so any build's sweep may finish the delete.
fn written_version(state: State) -> u32 {
    match state {
        State::Stored => VERSION,
        _ => FIRST_VERSION,
    }
}

/// How long [`Recording::close`] waits for the writer before leaving the
/// last pieces torn, which read back to their last whole sample.
const CLOSE_WAIT: std::time::Duration = std::time::Duration::from_secs(5);

const MANIFEST: &str = "meeting.json";
const NOTES: &str = "notes.txt";
const PIECE_EXTENSION: &str = ".wav";
const UNFINISHED_EXTENSION: &str = ".partial";

/// A piece's header: RIFF, fmt and the data chunk's own header.
const HEADER_LEN: usize = 44;

/// Which of a meeting's two streams a piece belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Stream {
    You,
    Others,
}

impl Stream {
    fn prefix(self) -> &'static str {
        match self {
            Stream::You => "you-",
            Stream::Others => "others-",
        }
    }
}

/// Where a recording stands. One in [`State::Recording`] or
/// [`State::Keeping`] is read back at a launch as a meeting a crash left
/// ([`unfinished`]); one in [`State::Pass`] waits for its pass
/// ([`awaiting_pass`]); every other is let go of by [`sweep`], whose delete
/// may have failed the first time.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum State {
    /// The meeting is running, or ended without saying how: a crash.
    Recording,
    /// A quit held the meeting's words for the next launch.
    Held,
    /// The meeting is in the library.
    Kept,
    /// The person threw the meeting away, or it kept nothing.
    Discarded,
    /// The meeting is being kept in the library, under the manifest's
    /// library id once the library has given one. Still heard at a launch,
    /// which first looks for it in the library by that id.
    Keeping,
    /// The meeting is in the library, under the manifest's library id, and
    /// its sound waits for the pass that hears it again ([`awaiting_pass`]).
    /// Never heard as a crash, and never swept. Added without raising
    /// [`VERSION`], deliberately: a build older than this state cannot read
    /// it, takes the manifest as unreadable, and its sweep deletes the
    /// recording. Only the pass is lost, since the meeting is already in the
    /// library.
    Pass,
    /// The meeting is in the library, under the manifest's library id, its
    /// pass is done, and the person chose to keep its sound
    /// ([`stored`]). Never heard again, never waited for and never swept:
    /// let go of only by marking it as anything else first. Written at
    /// [`VERSION`], the only state that is, so a build older than it leaves
    /// it alone instead of sweeping the sound the person chose to keep.
    Stored,
}

/// Why a recording stopped keeping pieces while its meeting went on. Typed,
/// never words: an app puts it into its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecordingStopped {
    /// The disk is full.
    DiskFull,
    /// The folder may not be written: its permissions, or a read-only disk.
    Refused,
    /// Anything else: the folder went, the disk fell behind, or a write
    /// failed some other way.
    Failed,
}

impl RecordingStopped {
    fn from_io(error: &std::io::Error) -> Self {
        use std::io::ErrorKind;
        match error.kind() {
            ErrorKind::StorageFull | ErrorKind::QuotaExceeded => Self::DiskFull,
            ErrorKind::PermissionDenied | ErrorKind::ReadOnlyFilesystem => Self::Refused,
            _ => Self::Failed,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Manifest {
    version: u32,
    started_ms: u64,
    streams: Vec<Stream>,
    state: State,
    /// The library's id for the meeting, once a keep has returned one.
    #[serde(default)]
    library_id: Option<i64>,
    /// How many runs have begun to hear it again: launches rebuilding a
    /// meeting a crash left, or runs of its pass. Counted as each begins,
    /// and taken back for one put off ([`Unfinished::undo_attempt`]).
    #[serde(default)]
    attempts: u32,
    /// When the first of them began, counted as a failure until the
    /// meeting is kept, or its pass done.
    #[serde(default)]
    first_failed_ms: Option<u64>,
    /// While it waits for its pass: the meeting's transcript mark as the
    /// library kept it ([`macalla_core::meetings::transcript_mark`]), so a
    /// pass can tell whether the person changed it since.
    #[serde(default)]
    baseline: Option<u64>,
    /// When it began waiting for its pass ([`Recording::wait_for_pass`]).
    #[serde(default)]
    waiting_since_ms: Option<u64>,
    /// A run of its pass put its words in while it still waits for a later
    /// run ([`Unfinished::kept_pass_words`]).
    #[serde(default)]
    pass_words_kept: bool,
    /// The last run of its pass failed because the speaker separator did,
    /// and the sound waits for a later run ([`Unfinished::note_separator_failed`]).
    /// Cleared as each run begins, so a run that fails some other way, or
    /// that the app did not live through, never reads as one.
    #[serde(default)]
    separator_failed: bool,
}

/// Why the pieces stopped, once they have: shared by the recording, its
/// taps and its writer. The first reason stands.
#[derive(Clone, Default)]
struct Stop(Arc<Mutex<Option<RecordingStopped>>>);

impl Stop {
    fn set(&self, why: RecordingStopped) {
        self.0
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get_or_insert(why);
    }

    fn get(&self) -> Option<RecordingStopped> {
        *self.0.lock().unwrap_or_else(|p| p.into_inner())
    }
}

#[cfg(test)]
thread_local! {
    /// Fails the next manifest written on this thread, as a full disk would.
    static FAIL_NEXT_MANIFEST: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// The person's notes beside the sound, written on a thread of their own,
/// so an edit, which comes with each key pressed, never waits on the disk.
/// Only the newest notes are kept waiting: an edit queued while another is
/// written replaces any still waiting, and one older than what is written
/// or waiting is dropped.
/// How the notes are put on disk: `notes.txt`, or a test's fake.
type WriteNotes = dyn Fn(&str) -> std::io::Result<()> + Send + Sync;

struct NotesWriter {
    shared: Arc<(Mutex<NotesState>, std::sync::Condvar)>,
    write: Arc<WriteNotes>,
    thread: Mutex<Option<JoinHandle<()>>>,
}

#[derive(Default)]
struct NotesState {
    waiting: Option<(u64, String)>,
    /// The newest generation written, or being written.
    newest: u64,
    writing: bool,
    closed: bool,
}

impl NotesWriter {
    fn new(write: Box<WriteNotes>) -> Self {
        Self {
            shared: Arc::default(),
            write: Arc::from(write),
            thread: Mutex::new(None),
        }
    }

    /// Keep `notes`, edit `generation`, unless a later one is written or
    /// waiting. Returns at once.
    fn queue(&self, generation: u64, notes: &str) {
        let (state, changed) = &*self.shared;
        {
            let mut state = state.lock().unwrap_or_else(|p| p.into_inner());
            let waiting = state.waiting.as_ref().map_or(0, |(g, _)| *g);
            let latest = state.newest.max(waiting);
            if state.closed || (latest > 0 && generation <= latest) {
                return;
            }
            state.waiting = Some((generation, notes.to_string()));
        }
        changed.notify_all();
        self.start();
    }

    fn start(&self) {
        let mut thread = self.thread.lock().unwrap_or_else(|p| p.into_inner());
        if thread.is_some() {
            return;
        }
        let (shared, write) = (Arc::clone(&self.shared), Arc::clone(&self.write));
        match std::thread::Builder::new()
            .name("macalla-meeting-notes".into())
            .spawn(move || write_notes_until_closed(&shared, &*write))
        {
            Ok(handle) => *thread = Some(handle),
            Err(error) => {
                tracing::warn!(%error, "could not start keeping notes beside a meeting's sound")
            }
        }
    }

    /// Wait, at most `wait`, for every queued edit to be written.
    fn flush(&self, wait: std::time::Duration) {
        let (state, changed) = &*self.shared;
        let state = state.lock().unwrap_or_else(|p| p.into_inner());
        let _ = changed
            .wait_timeout_while(state, wait, |s| s.waiting.is_some() || s.writing)
            .unwrap_or_else(|p| p.into_inner());
    }

    /// Write what waits, then let the thread end. Nothing queued later is
    /// written.
    fn close(&self, wait: std::time::Duration) {
        self.flush(wait);
        let (state, changed) = &*self.shared;
        state.lock().unwrap_or_else(|p| p.into_inner()).closed = true;
        changed.notify_all();
    }
}

impl Drop for NotesWriter {
    fn drop(&mut self) {
        let (state, changed) = &*self.shared;
        state.lock().unwrap_or_else(|p| p.into_inner()).closed = true;
        changed.notify_all();
    }
}

fn write_notes_until_closed(shared: &(Mutex<NotesState>, std::sync::Condvar), write: &WriteNotes) {
    let (state, changed) = shared;
    loop {
        let (generation, notes) = {
            let guard = state.lock().unwrap_or_else(|p| p.into_inner());
            let mut guard = changed
                .wait_while(guard, |s| s.waiting.is_none() && !s.closed)
                .unwrap_or_else(|p| p.into_inner());
            let Some(next) = guard.waiting.take() else {
                return;
            };
            guard.writing = true;
            guard.newest = guard.newest.max(next.0);
            next
        };
        if let Err(error) = write(&notes) {
            tracing::warn!(%error, generation, "could not keep the notes beside a meeting's sound");
        }
        state.lock().unwrap_or_else(|p| p.into_inner()).writing = false;
        changed.notify_all();
    }
}

/// What the writer is asked to do.
enum Job {
    Samples(Stream, Vec<i16>),
    Close,
}

/// A live meeting's recording, from [`Recording::start`]: cheap to clone,
/// and every clone is the same recording.
#[derive(Clone)]
pub struct Recording(Arc<Shared>);

struct Shared {
    /// The folder made for it; `None` when none could be, and then nothing
    /// is written anywhere.
    dir: Option<PathBuf>,
    manifest: Mutex<Manifest>,
    /// `None` with no folder.
    notes: Option<NotesWriter>,
    stop: Stop,
    writer: Mutex<Option<(SyncSender<Job>, JoinHandle<()>)>>,
}

impl Recording {
    /// Start recording a meeting that started at `started_ms`, with
    /// `streams`, in a folder of its own under `root` (the next free
    /// millisecond's, when that one is taken).
    ///
    /// Never fails: a recording whose folder or manifest cannot be written
    /// is born stopped, says why ([`Recording::stopped`]), and keeps
    /// nothing, and the meeting goes on without it.
    pub fn start(root: &Path, started_ms: u64, streams: &[Stream]) -> Recording {
        let manifest = Manifest {
            version: FIRST_VERSION,
            started_ms,
            streams: streams.to_vec(),
            state: State::Recording,
            library_id: None,
            attempts: 0,
            first_failed_ms: None,
            baseline: None,
            waiting_since_ms: None,
            pass_words_kept: false,
            separator_failed: false,
        };
        let stop = Stop::default();
        let cannot = |error: &std::io::Error| {
            tracing::warn!(%error, "a live meeting's sound cannot be kept on disk");
            stop.set(RecordingStopped::from_io(error));
        };
        // Only the folder actually made is ever named: when the next free
        // millisecond was taken, another recording's folder is beside it.
        let dir = match make_folder(root, started_ms) {
            Ok(dir) => Some(dir),
            Err(error) => {
                cannot(&error);
                None
            }
        };
        let writer = match &dir {
            Some(dir) => match write_manifest(dir, &manifest) {
                Ok(()) => spawn_writer(dir, &stop),
                Err(error) => {
                    cannot(&error);
                    None
                }
            },
            None => None,
        };
        let notes = dir.as_ref().map(|dir| {
            let path = dir.join(NOTES);
            NotesWriter::new(Box::new(move |notes: &str| {
                replace(&path, notes.as_bytes())
            }))
        });
        Recording(Arc::new(Shared {
            dir,
            manifest: Mutex::new(manifest),
            notes,
            stop,
            writer: Mutex::new(writer),
        }))
    }

    /// The recording's own folder.
    pub fn dir(&self) -> Option<&Path> {
        self.0.dir.as_deref()
    }

    /// Where `stream`'s samples are written from: one for each stream's
    /// poll thread. Writing through it never blocks.
    pub fn tap(&self, stream: Stream) -> Tap {
        let tx = self
            .0
            .writer
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .as_ref()
            .map(|(tx, _)| tx.clone());
        Tap {
            stream,
            tx,
            stop: self.0.stop.clone(),
        }
    }

    /// Why the pieces stopped while the meeting went on, once they have.
    pub fn stopped(&self) -> Option<RecordingStopped> {
        self.0.stop.get()
    }

    /// Keep `notes`, the person's notes as of `generation`, in place of any,
    /// unless notes of a later generation are already written: writes from
    /// two threads can arrive in either order. The caller numbers the edits.
    pub fn write_notes(&self, generation: u64, notes: &str) {
        if let Some(writer) = &self.0.notes {
            writer.queue(generation, notes);
        }
    }

    /// When the meeting started, as the recording was told.
    pub fn started_ms(&self) -> u64 {
        self.lock_manifest().started_ms
    }

    /// Where the recording stands.
    pub fn state(&self) -> State {
        self.lock_manifest().state
    }

    /// Say the meeting is being kept in the library: before the keep, with
    /// no id, and again once the library gives one.
    pub fn keeping(&self, library_id: Option<i64>) -> std::io::Result<()> {
        self.change(|m| {
            m.state = State::Keeping;
            m.library_id = library_id;
        })
    }

    /// Say where the recording stands, in its manifest.
    pub fn mark(&self, state: State) -> std::io::Result<()> {
        self.change(|m| m.state = state)
    }

    /// Stop keeping pieces, as a full disk would, for a caller's tests.
    #[cfg(any(test, feature = "test-support"))]
    pub fn stop_for_test(&self) {
        self.0.stop.set(RecordingStopped::Failed);
    }

    /// Say the meeting is in the library under `library_id` and the person
    /// keeps its sound ([`State::Stored`]), with no pass to wait for.
    pub fn store(&self, library_id: i64) -> std::io::Result<()> {
        self.change(|m| {
            m.state = State::Stored;
            m.library_id = Some(library_id);
        })
    }

    /// Say the meeting is in the library under `library_id`, its transcript
    /// as kept marked `baseline`, and that its sound waits for its pass
    /// ([`State::Pass`]) from `now_ms`. Called once the recording is closed.
    pub fn wait_for_pass(
        &self,
        library_id: i64,
        baseline: u64,
        now_ms: u64,
    ) -> std::io::Result<()> {
        self.change(|m| {
            m.state = State::Pass;
            m.library_id = Some(library_id);
            m.baseline = Some(baseline);
            m.waiting_since_ms = Some(now_ms);
        })
    }

    fn lock_manifest(&self) -> std::sync::MutexGuard<'_, Manifest> {
        self.0.manifest.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn change(&self, f: impl FnOnce(&mut Manifest)) -> std::io::Result<()> {
        let mut manifest = self.lock_manifest();
        let mut changed = manifest.clone();
        f(&mut changed);
        if let Some(dir) = &self.0.dir {
            write_manifest(dir, &changed)?;
        }
        *manifest = changed;
        Ok(())
    }

    /// Close every piece, its sizes put right, and wait for the writer to
    /// end. Anything written through a tap after this is let go of. Called
    /// once the meeting's streams have ended; calling it again does nothing.
    pub fn close(&self) {
        if let Some(notes) = &self.0.notes {
            notes.flush(CLOSE_WAIT);
        }
        let writer = self
            .0
            .writer
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .take();
        if let Some((tx, thread)) = writer {
            // Never blocks: a full queue means the writer is stuck, and the
            // close below gives up on it.
            let _ = tx.try_send(Job::Close);
            drop(tx);
            let deadline = std::time::Instant::now() + CLOSE_WAIT;
            while !thread.is_finished() {
                if std::time::Instant::now() >= deadline {
                    // Let go of, not waited for: its pieces stay torn,
                    // which read back to their last whole sample.
                    tracing::warn!("the disk is too slow to close a live meeting's sound");
                    self.0.stop.set(RecordingStopped::Failed);
                    return;
                }
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            if thread.join().is_err() {
                tracing::warn!("the writer of a live meeting's sound stopped unexpectedly");
                self.0.stop.set(RecordingStopped::Failed);
            }
        }
    }

    /// Close the recording and remove its folder, sound, notes and all. A
    /// folder already gone is no error. One that will not go (Windows
    /// refuses while a file is in use) is left for [`sweep`], once it is
    /// marked as anything but [`State::Recording`].
    pub fn delete(&self) -> std::io::Result<()> {
        self.close();
        if let Some(notes) = &self.0.notes {
            notes.close(CLOSE_WAIT);
        }
        self.0.dir.as_deref().map_or(Ok(()), remove)
    }
}

/// Where one stream's samples go to be kept, held by the thread that polls
/// that stream. Never blocks: a full queue stops the pieces instead.
pub struct Tap {
    stream: Stream,
    tx: Option<SyncSender<Job>>,
    stop: Stop,
}

impl Tap {
    /// Keep `samples`, the next of this stream's on the meeting's clock.
    pub fn write(&mut self, samples: &[f32]) {
        if samples.is_empty() {
            return;
        }
        let Some(tx) = self.tx.as_ref() else {
            return;
        };
        if self.stop.get().is_some() {
            self.tx = None;
            return;
        }
        match tx.try_send(Job::Samples(self.stream, pcm(samples))) {
            Ok(()) => {}
            Err(TrySendError::Full(_)) => {
                tracing::warn!("the disk fell behind a live meeting's sound; no more is kept");
                self.stop.set(RecordingStopped::Failed);
                self.tx = None;
            }
            // The writer ended: closed, or on a failure it kept.
            Err(TrySendError::Disconnected(_)) => self.tx = None,
        }
    }
}

/// A sample as a 16-bit piece holds it. Whole steps of 1/32768 come back
/// exactly ([`read_piece`]).
fn pcm(samples: &[f32]) -> Vec<i16> {
    samples
        .iter()
        .map(|&s| (s * 32_768.0).round().clamp(-32_768.0, 32_767.0) as i16)
        .collect()
}

/// `root/<ms>` for the first free millisecond from `started_ms` on, made.
fn make_folder(root: &Path, started_ms: u64) -> std::io::Result<PathBuf> {
    std::fs::create_dir_all(root)?;
    let mut ms = started_ms;
    loop {
        let dir = root.join(ms.to_string());
        match std::fs::create_dir(&dir) {
            Ok(()) => {
                sync_folder(root)?;
                return Ok(dir);
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => ms += 1,
            Err(error) => return Err(error),
        }
    }
}

fn spawn_writer(dir: &Path, stop: &Stop) -> Option<(SyncSender<Job>, JoinHandle<()>)> {
    let (tx, rx) = sync_channel(BACKLOG);
    let (dir, thread_stop) = (dir.to_path_buf(), stop.clone());
    match std::thread::Builder::new()
        .name("macalla-meeting-pieces".into())
        .spawn(move || write_pieces(&dir, &rx, &thread_stop))
    {
        Ok(thread) => Some((tx, thread)),
        Err(error) => {
            tracing::warn!(%error, "could not start writing a live meeting's sound");
            stop.set(RecordingStopped::Failed);
            None
        }
    }
}

/// The writer thread: every stream's samples into its pieces, until asked
/// to close or every sender is gone, then each open piece closed. A failure
/// is kept as the reason, and ends the writing.
fn write_pieces(dir: &Path, jobs: &Receiver<Job>, stop: &Stop) {
    let mut you = Pieces::new(dir, Stream::You);
    let mut others = Pieces::new(dir, Stream::Others);
    for job in jobs {
        let written = match job {
            Job::Samples(Stream::You, samples) => you.write(&samples),
            Job::Samples(Stream::Others, samples) => others.write(&samples),
            Job::Close => break,
        };
        if let Err(error) = written {
            tracing::warn!(%error, "a live meeting's sound stopped being kept");
            stop.set(RecordingStopped::from_io(&error));
            break;
        }
    }
    for pieces in [you, others] {
        if let Err(error) = pieces.close() {
            tracing::warn!(%error, "a live meeting's last piece could not be closed");
            stop.set(RecordingStopped::from_io(&error));
        }
    }
}

/// One stream's pieces as they are written.
struct Pieces {
    dir: PathBuf,
    stream: Stream,
    /// The meeting's sample the next one written is.
    next: u64,
    open: Option<Piece>,
}

impl Pieces {
    fn new(dir: &Path, stream: Stream) -> Self {
        Self {
            dir: dir.to_path_buf(),
            stream,
            next: 0,
            open: None,
        }
    }

    fn write(&mut self, mut samples: &[i16]) -> std::io::Result<()> {
        while !samples.is_empty() {
            let piece = match self.open.as_mut() {
                Some(piece) => piece,
                None => self.open.insert(Piece::create(
                    &self.dir.join(piece_name(self.stream, self.next)),
                )?),
            };
            let room = usize::try_from(PIECE_SAMPLES - piece.samples).unwrap_or(usize::MAX);
            let (now, later) = samples.split_at(room.min(samples.len()));
            piece.push(now)?;
            self.next += now.len() as u64;
            samples = later;
            if piece.samples == PIECE_SAMPLES {
                if let Some(full) = self.open.take() {
                    full.close()?;
                }
            }
        }
        Ok(())
    }

    fn close(mut self) -> std::io::Result<()> {
        self.open.take().map_or(Ok(()), Piece::close)
    }
}

/// One piece being written.
struct Piece {
    file: BufWriter<File>,
    samples: u64,
    unsynced: u64,
}

impl Piece {
    /// A new piece at `path`, its header written with both sizes at
    /// `u32::MAX`: what a crash leaves, and what reads to the end.
    fn create(path: &Path) -> std::io::Result<Self> {
        let mut file = BufWriter::new(File::create(path)?);
        if let Some(folder) = path.parent() {
            sync_folder(folder)?;
        }
        file.write_all(&header(u32::MAX, u32::MAX))?;
        Ok(Self {
            file,
            samples: 0,
            unsynced: 0,
        })
    }

    fn push(&mut self, samples: &[i16]) -> std::io::Result<()> {
        let bytes: Vec<u8> = samples.iter().flat_map(|s| s.to_le_bytes()).collect();
        self.file.write_all(&bytes)?;
        self.samples += samples.len() as u64;
        self.unsynced += samples.len() as u64;
        if self.unsynced >= SYNC_SAMPLES {
            self.file.flush()?;
            self.file.get_ref().sync_data()?;
            self.unsynced = 0;
        }
        Ok(())
    }

    /// Put the sizes right and the whole piece on disk.
    fn close(self) -> std::io::Result<()> {
        let mut file = self.file.into_inner().map_err(|e| e.into_error())?;
        let data = u32::try_from(self.samples * 2).unwrap_or(u32::MAX);
        file.seek(SeekFrom::Start(4))?;
        file.write_all(&data.saturating_add(36).to_le_bytes())?;
        file.seek(SeekFrom::Start(40))?;
        file.write_all(&data.to_le_bytes())?;
        file.sync_data()
    }
}

/// A 16 kHz mono 16-bit PCM WAV header with these sizes.
fn header(riff: u32, data: u32) -> [u8; HEADER_LEN] {
    let mut h = [0u8; HEADER_LEN];
    h[0..4].copy_from_slice(b"RIFF");
    h[4..8].copy_from_slice(&riff.to_le_bytes());
    h[8..16].copy_from_slice(b"WAVEfmt ");
    h[16..20].copy_from_slice(&16u32.to_le_bytes());
    h[20..22].copy_from_slice(&1u16.to_le_bytes()); // PCM
    h[22..24].copy_from_slice(&1u16.to_le_bytes()); // mono
    h[24..28].copy_from_slice(&SAMPLE_RATE.to_le_bytes());
    h[28..32].copy_from_slice(&(SAMPLE_RATE * 2).to_le_bytes());
    h[32..34].copy_from_slice(&2u16.to_le_bytes());
    h[34..36].copy_from_slice(&16u16.to_le_bytes());
    h[36..40].copy_from_slice(b"data");
    h[40..44].copy_from_slice(&data.to_le_bytes());
    h
}

fn piece_name(stream: Stream, first: u64) -> String {
    format!("{}{first:012}{PIECE_EXTENSION}", stream.prefix())
}

/// The meeting's sample a piece starts at, from its name, if it is one of
/// `stream`'s.
fn piece_first(name: &str, stream: Stream) -> Option<u64> {
    let digits = name
        .strip_prefix(stream.prefix())?
        .strip_suffix(PIECE_EXTENSION)?;
    (digits.len() == 12 && digits.bytes().all(|b| b.is_ascii_digit()))
        .then(|| digits.parse().ok())
        .flatten()
}

/// A piece's samples, up to its last whole one: as many as its header
/// says, or as the file holds when that is fewer. A piece too short to
/// have a header, or that is not one of ours, holds none.
fn read_piece(path: &Path) -> Vec<f32> {
    let Ok(bytes) = std::fs::read(path) else {
        return Vec::new();
    };
    let ours = bytes.len() >= HEADER_LEN
        && bytes[0..4] == *b"RIFF"
        && bytes[8..16] == *b"WAVEfmt "
        && bytes[20..24] == header(0, 0)[20..24]
        && bytes[24..28] == SAMPLE_RATE.to_le_bytes()
        && bytes[34..40] == header(0, 0)[34..40];
    if !ours {
        return Vec::new();
    }
    let declared = u32::from_le_bytes([bytes[40], bytes[41], bytes[42], bytes[43]]) as usize;
    let data = &bytes[HEADER_LEN..];
    let whole = data.len().min(declared) / 2;
    data[..whole * 2]
        .as_chunks::<2>()
        .0
        .iter()
        .map(|&b| f32::from(i16::from_le_bytes(b)) / 32_768.0)
        .collect()
}

/// How many samples a piece holds, from its size alone, as [`read_piece`]
/// would read them from a piece whose header says no fewer.
fn piece_len(path: &Path) -> u64 {
    std::fs::metadata(path).map_or(0, |m| m.len().saturating_sub(HEADER_LEN as u64) / 2)
}

/// Write `bytes` to `path` through a temporary name beside it, synced and
/// renamed, so a crash leaves the old file or the new one. A failure
/// removes the temporary file.
fn replace(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let mut name = path
        .file_name()
        .ok_or_else(|| std::io::Error::other("no file name"))?
        .to_os_string();
    name.push(UNFINISHED_EXTENSION);
    let unfinished = path.with_file_name(name);
    let written = File::create(&unfinished).and_then(|mut file| {
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        std::fs::rename(&unfinished, path)?;
        path.parent().map_or(Ok(()), sync_folder)
    });
    if written.is_err() {
        let _ = std::fs::remove_file(&unfinished);
    }
    written
}

fn write_manifest(dir: &Path, manifest: &Manifest) -> std::io::Result<()> {
    #[cfg(test)]
    if FAIL_NEXT_MANIFEST.with(|fail| fail.replace(false)) {
        return Err(std::io::Error::other("failed on purpose"));
    }
    let manifest = Manifest {
        version: written_version(manifest.state),
        ..manifest.clone()
    };
    let json = serde_json::to_vec_pretty(&manifest).map_err(std::io::Error::other)?;
    replace(&dir.join(MANIFEST), &json)
}

/// Put a folder's entries on disk, so a new or renamed file in it is still
/// there after a crash of the whole machine. Only Unix needs it asked.
#[cfg(unix)]
fn sync_folder(folder: &Path) -> std::io::Result<()> {
    File::open(folder)?.sync_all()
}

#[cfg(not(unix))]
fn sync_folder(_folder: &Path) -> std::io::Result<()> {
    Ok(())
}

/// What a recording's folder says about itself.
enum Read {
    Ours(Manifest),
    /// Written by a newer build: left alone.
    Newer,
    /// None, or not one that reads: only a delete that stopped partway
    /// leaves that, since the manifest is written before any piece.
    Unreadable,
}

fn read_manifest(dir: &Path) -> Read {
    let Ok(bytes) = std::fs::read(dir.join(MANIFEST)) else {
        return Read::Unreadable;
    };
    #[derive(Deserialize)]
    struct Version {
        version: u32,
    }
    match serde_json::from_slice::<Version>(&bytes) {
        Ok(v) if v.version > VERSION => Read::Newer,
        Ok(_) => serde_json::from_slice(&bytes).map_or(Read::Unreadable, Read::Ours),
        Err(_) => Read::Unreadable,
    }
}

/// Remove `dir` and everything in it; one already gone is no error.
fn remove(dir: &Path) -> std::io::Result<()> {
    match std::fs::remove_dir_all(dir) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        other => other,
    }
}

/// Every folder under `root` named as a recording's is: a millisecond.
/// Nothing else there is ever read or removed.
fn recording_dirs(root: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(root) else {
        return Vec::new();
    };
    entries
        .filter_map(|entry| {
            let entry = entry.ok()?;
            let name = entry.file_name().into_string().ok()?;
            let ours = !name.is_empty() && name.bytes().all(|b| b.is_ascii_digit());
            (ours && entry.file_type().ok()?.is_dir()).then(|| entry.path())
        })
        .collect()
}

/// A recording read back at a launch: one a meeting left in
/// [`State::Recording`] or [`State::Keeping`], because its app ended
/// without saying how the meeting did, so a crash or a kill ([`unfinished`]);
/// or one whose meeting is in the library and whose sound waits for its
/// pass ([`awaiting_pass`]).
#[derive(Debug, Clone)]
pub struct Unfinished {
    dir: PathBuf,
    manifest: Manifest,
    /// The manifest before the try [`Unfinished::begin_attempt`] counted.
    before_attempt: Option<Manifest>,
}

impl Unfinished {
    /// When the meeting started, as the recording was told.
    pub fn started_ms(&self) -> u64 {
        self.manifest.started_ms
    }

    /// The meeting's streams: [`Stream::You`] alone in a microphone-only
    /// meeting.
    pub fn streams(&self) -> &[Stream] {
        &self.manifest.streams
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// The person's notes as last written, if any were.
    pub fn notes(&self) -> Option<String> {
        std::fs::read_to_string(self.dir.join(NOTES)).ok()
    }

    /// How much was kept, in milliseconds: the longer stream, to the end of
    /// its last piece. Read from the pieces' sizes, so it is the same at
    /// every launch while the pieces are.
    pub fn heard_ms(&self) -> u64 {
        Stream::all()
            .map(|stream| self.stream_ms(stream))
            .max()
            .unwrap_or(0)
    }

    /// `stream`'s samples on the meeting's clock, from sample 0, a piece (or
    /// at most a piece's worth of silence) at a time.
    pub fn read(&self, stream: Stream) -> StreamReader {
        StreamReader {
            pieces: self.pieces(stream).into(),
            at: 0,
        }
    }

    /// Say where the recording stands, in its manifest.
    pub fn mark(&mut self, state: State) -> std::io::Result<()> {
        let mut marked = self.manifest.clone();
        marked.state = state;
        write_manifest(&self.dir, &marked)?;
        self.manifest = marked;
        Ok(())
    }

    /// How many launches have begun to hear it again.
    pub fn attempts(&self) -> u32 {
        self.manifest.attempts
    }

    /// When the first launch began to hear it again, if one has.
    pub fn first_failed_ms(&self) -> Option<u64> {
        self.manifest.first_failed_ms
    }

    /// The library's id for the meeting, once a keep has returned one.
    pub fn library_id(&self) -> Option<i64> {
        self.manifest.library_id
    }

    /// [`State::Recording`], or [`State::Keeping`] when a keep began;
    /// [`State::Pass`] for one waiting for its pass.
    pub fn state(&self) -> State {
        self.manifest.state
    }

    /// The transcript mark [`Recording::wait_for_pass`] wrote, for one
    /// waiting for its pass.
    pub fn baseline(&self) -> Option<u64> {
        self.manifest.baseline
    }

    /// When it began waiting for its pass, as [`Recording::wait_for_pass`]
    /// wrote it.
    pub fn waiting_since_ms(&self) -> Option<u64> {
        self.manifest.waiting_since_ms
    }

    /// How much of `stream` was kept, in milliseconds, from the pieces'
    /// sizes.
    pub fn stream_ms(&self, stream: Stream) -> u64 {
        let samples = self.pieces(stream).pop().map_or(0, |(first, path)| {
            first + piece_len(&path).min(PIECE_SAMPLES)
        });
        samples * 1_000 / u64::from(SAMPLE_RATE)
    }

    /// Count a try at hearing it, before it runs, so a try the app does not
    /// live through counts too; the first try's time, `now_ms`, is kept as
    /// when it first failed.
    ///
    /// Counted on the manifest as it is on disk now, and refused, with
    /// nothing written, when that is gone or no longer in the state this was
    /// read in: the recording was let go of, or changed, since it was found,
    /// and a stale manifest written back would bring it back.
    pub fn begin_attempt(&mut self, now_ms: u64) -> std::io::Result<()> {
        let before = match read_manifest(&self.dir) {
            Read::Ours(on_disk) if on_disk.state == self.manifest.state => on_disk,
            _ => {
                return Err(std::io::Error::other(
                    "the recording changed since it was read",
                ))
            }
        };
        let mut counted = before.clone();
        counted.attempts += 1;
        counted.first_failed_ms.get_or_insert(now_ms);
        counted.separator_failed = false;
        write_manifest(&self.dir, &counted)?;
        self.manifest = counted;
        self.before_attempt = Some(before);
        Ok(())
    }

    /// Whether the manifest on disk is still the one this holds, in its
    /// state and its library id: `false` when the recording was let go of,
    /// or changed, since. A run that heard it checks this before anything
    /// it heard is kept, since a folder removed while it was read reads as
    /// silence, and so as a shorter meeting.
    pub fn unchanged_on_disk(&self) -> bool {
        matches!(
            read_manifest(&self.dir),
            Read::Ours(on_disk) if on_disk.state == self.manifest.state
                && on_disk.library_id == self.manifest.library_id
        )
    }

    /// Take back the try [`Unfinished::begin_attempt`] counted: it was put
    /// off, not failed.
    pub fn undo_attempt(&mut self) -> std::io::Result<()> {
        let Some(before) = self.before_attempt.take() else {
            return Ok(());
        };
        // As it is on disk now: only the count (and the note of the last
        // run's separator failing) goes back, and only while
        // the recording still waits for a run, rebuilding a meeting a crash
        // left or its pass; whatever else changed meanwhile stands.
        let Read::Ours(mut now) = read_manifest(&self.dir) else {
            return Ok(());
        };
        if !unsettled(now.state) && now.state != State::Pass {
            self.manifest = now;
            return Ok(());
        }
        now.attempts = before.attempts;
        now.first_failed_ms = before.first_failed_ms;
        // The run that cleared it never ran, so the last one's note stands.
        now.separator_failed = before.separator_failed;
        write_manifest(&self.dir, &now)?;
        self.manifest = now;
        Ok(())
    }

    /// A run of its pass put its words in and the sound still waits for a
    /// later run: `baseline` is the meeting's transcript mark now, which the
    /// next run compares, so an edit made since is still seen. Not written
    /// with the words: if this is never reached (the app stops first, or the
    /// write fails), the next run finds the mark moved, takes it for an edit,
    /// and ends the pass. The words stay; only the later tries are lost.
    pub fn kept_pass_words(&mut self, baseline: u64) -> std::io::Result<()> {
        let mut changed = self.manifest.clone();
        changed.baseline = Some(baseline);
        changed.pass_words_kept = true;
        write_manifest(&self.dir, &changed)?;
        self.manifest = changed;
        Ok(())
    }

    /// Whether a run of its pass has put its words in already
    /// ([`Unfinished::kept_pass_words`]).
    pub fn pass_words_kept(&self) -> bool {
        self.manifest.pass_words_kept
    }

    /// The run of its pass that began last failed only because the speaker
    /// separator did, and the sound waits for a later run to try again.
    /// Holds until the next run begins ([`Unfinished::begin_attempt`]).
    pub fn note_separator_failed(&mut self) -> std::io::Result<()> {
        let mut changed = self.manifest.clone();
        changed.separator_failed = true;
        write_manifest(&self.dir, &changed)?;
        self.manifest = changed;
        Ok(())
    }

    /// Whether the run that began last failed only because the separator
    /// did ([`Unfinished::note_separator_failed`]).
    pub fn separator_failed(&self) -> bool {
        self.manifest.separator_failed
    }

    /// See [`Recording::store`].
    pub fn store(&mut self, library_id: i64) -> std::io::Result<()> {
        let mut changed = self.manifest.clone();
        changed.state = State::Stored;
        changed.library_id = Some(library_id);
        write_manifest(&self.dir, &changed)?;
        self.manifest = changed;
        Ok(())
    }

    /// See [`Recording::keeping`].
    pub fn keeping(&mut self, library_id: Option<i64>) -> std::io::Result<()> {
        let mut changed = self.manifest.clone();
        changed.state = State::Keeping;
        changed.library_id = library_id;
        write_manifest(&self.dir, &changed)?;
        self.manifest = changed;
        Ok(())
    }

    /// Remove the recording's folder; see [`Recording::delete`].
    pub fn delete(&self) -> std::io::Result<()> {
        remove(&self.dir)
    }

    /// `stream`'s pieces, by the sample each starts at.
    fn pieces(&self, stream: Stream) -> Vec<(u64, PathBuf)> {
        let Ok(entries) = std::fs::read_dir(&self.dir) else {
            return Vec::new();
        };
        let mut pieces: Vec<(u64, PathBuf)> = entries
            .filter_map(|entry| {
                let path = entry.ok()?.path();
                let first = piece_first(path.file_name()?.to_str()?, stream)?;
                Some((first, path))
            })
            .collect();
        pieces.sort();
        pieces
    }
}

impl Stream {
    fn all() -> impl Iterator<Item = Stream> {
        [Stream::You, Stream::Others].into_iter()
    }
}

/// Every recording under `root` still in [`State::Recording`] or
/// [`State::Keeping`], oldest first. Read only at a launch, before any
/// meeting starts: a meeting running now is in that state too.
pub fn unfinished(root: &Path) -> Vec<Unfinished> {
    read_back(root, unsettled)
}

/// Every recording under `root` waiting for its pass ([`State::Pass`]),
/// oldest first.
pub fn awaiting_pass(root: &Path) -> Vec<Unfinished> {
    read_back(root, |state| state == State::Pass)
}

/// Every recording under `root` kept after its pass ([`State::Stored`]),
/// oldest first.
pub fn stored(root: &Path) -> Vec<Unfinished> {
    read_back(root, |state| state == State::Stored)
}

fn read_back(root: &Path, wanted: impl Fn(State) -> bool) -> Vec<Unfinished> {
    let mut found: Vec<Unfinished> = recording_dirs(root)
        .into_iter()
        .filter_map(|dir| match read_manifest(&dir) {
            Read::Ours(manifest) if wanted(manifest.state) => Some(Unfinished {
                dir,
                manifest,
                before_attempt: None,
            }),
            _ => None,
        })
        .collect();
    found.sort_by(|a, b| (a.manifest.started_ms, &a.dir).cmp(&(b.manifest.started_ms, &b.dir)));
    found
}

/// Whether a recording's meeting is not yet safe anywhere else.
fn unsettled(state: State) -> bool {
    matches!(state, State::Recording | State::Keeping)
}

/// Remove every recording under `root` that is not still
/// [`State::Recording`], [`State::Keeping`], [`State::Pass`] or
/// [`State::Stored`]: one kept,
/// held or discarded whose delete failed
/// (Windows refuses while a file is in use), and one with no manifest
/// left, which only a delete that stopped partway leaves, since the
/// manifest is written before the first piece. Only at a launch, before
/// any meeting starts. A delete that fails again is tried at the next.
pub fn sweep(root: &Path) {
    for dir in recording_dirs(root) {
        let finished = match read_manifest(&dir) {
            Read::Ours(manifest) => {
                !unsettled(manifest.state) && !matches!(manifest.state, State::Pass | State::Stored)
            }
            Read::Newer => false,
            Read::Unreadable => true,
        };
        if finished {
            if let Err(error) = remove(&dir) {
                tracing::info!(%error, "a finished live meeting's sound could not be removed yet");
            }
        }
    }
}

/// One stream of an [`Unfinished`] recording, read a piece at a time on
/// the meeting's clock ([`Unfinished::read`]).
pub struct StreamReader {
    pieces: std::collections::VecDeque<(u64, PathBuf)>,
    /// The meeting's sample the next one given is.
    at: u64,
}

impl Iterator for StreamReader {
    type Item = Vec<f32>;

    fn next(&mut self) -> Option<Vec<f32>> {
        loop {
            let &(first, _) = self.pieces.front()?;
            // A stretch with no piece: silence up to the next, a piece's
            // worth at a time, so the clock holds.
            if first > self.at {
                let gap = (first - self.at).min(PIECE_SAMPLES);
                self.at += gap;
                return Some(vec![0.0; usize::try_from(gap).unwrap_or(usize::MAX)]);
            }
            let (first, path) = self.pieces.pop_front()?;
            let mut samples = read_piece(&path);
            // Never written, but a piece that overlaps the last gives only
            // what comes after it.
            let overlap = usize::try_from(self.at - first).unwrap_or(usize::MAX);
            samples.drain(..overlap.min(samples.len()));
            self.at += samples.len() as u64;
            if !samples.is_empty() {
                return Some(samples);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_root(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "macalla-session-recording-test-{name}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// Samples a 16-bit piece holds exactly: whole steps of 1/32768, from a
    /// fixed sequence that covers the range, both ends included.
    fn exact(count: usize) -> Vec<f32> {
        let mut x: u32 = 12_345;
        (0..count)
            .map(|i| {
                let step = match i % 1_000 {
                    0 => -32_768,
                    1 => 32_767,
                    _ => {
                        x = x.wrapping_mul(1_103_515_245).wrapping_add(12_345);
                        ((x >> 16) as i32 & 0xFFFF) - 32_768
                    }
                };
                step as f32 / 32_768.0
            })
            .collect()
    }

    /// Everything `stream` of the one unfinished recording in `root` reads.
    fn read_back(root: &Path, stream: Stream) -> Vec<f32> {
        let found = unfinished(root);
        assert_eq!(found.len(), 1, "one recording in {root:?}");
        found[0].read(stream).flatten().collect()
    }

    /// A piece at `first` in `dir` holding `samples`, its sizes fixed when
    /// `closed`, else left as a crash leaves them.
    fn write_piece(
        dir: &Path,
        stream: Stream,
        first: u64,
        samples: &[f32],
        closed: bool,
    ) -> PathBuf {
        let path = dir.join(piece_name(stream, first));
        let mut piece = Piece::create(&path).unwrap();
        piece.push(&pcm(samples)).unwrap();
        if closed {
            piece.close().unwrap();
        } else {
            piece.file.flush().unwrap();
        }
        path
    }

    /// Write `samples` through a tap in uneven runs, as polls come.
    fn write_in_runs(tap: &mut Tap, samples: &[f32]) {
        let mut at = 0;
        let mut run = 1;
        while at < samples.len() {
            let end = (at + run).min(samples.len());
            tap.write(&samples[at..end]);
            at = end;
            run = run * 7 % 4_001 + 1;
        }
    }

    fn pieces_of(dir: &Path, prefix: &str) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(dir)
            .unwrap()
            .filter_map(|e| e.ok()?.file_name().into_string().ok())
            .filter(|n| n.starts_with(prefix) && n.ends_with(".wav"))
            .collect();
        names.sort();
        names
    }

    #[test]
    fn pieces_keep_every_sample_across_piece_boundaries() {
        let root = temp_root("boundaries");
        let recording = Recording::start(&root, 1_000, &[Stream::You, Stream::Others]);
        let you = exact(PIECE_SAMPLES as usize * 2 + 12_345);
        let others = exact(PIECE_SAMPLES as usize + 1);
        let mut tap = recording.tap(Stream::You);
        write_in_runs(&mut tap, &you);
        recording.tap(Stream::Others).write(&others);
        recording.close();

        assert_eq!(
            pieces_of(recording.dir().unwrap(), "you-"),
            [
                "you-000000000000.wav",
                "you-000000480000.wav",
                "you-000000960000.wav"
            ]
        );
        assert_eq!(
            pieces_of(recording.dir().unwrap(), "others-"),
            ["others-000000000000.wav", "others-000000480000.wav"]
        );
        assert!(
            read_back(&root, Stream::You) == you,
            "You read back changed"
        );
        assert!(
            read_back(&root, Stream::Others) == others,
            "Others read back changed"
        );
        assert_eq!(recording.stopped(), None);
    }

    #[test]
    fn what_is_written_is_what_is_read_with_no_normalising() {
        let root = temp_root("inverse");
        let recording = Recording::start(&root, 2_000, &[Stream::You]);
        let samples = exact(40_000);
        recording.tap(Stream::You).write(&samples);
        recording.close();

        let read = read_back(&root, Stream::You);
        assert_eq!(read.len(), samples.len());
        let first_wrong = read.iter().zip(&samples).position(|(a, b)| a != b);
        assert_eq!(first_wrong, None);
        // The app's own file reader hears a closed piece the same way.
        let piece = recording.dir().unwrap().join("you-000000000000.wav");
        let decoded = macalla_platform::decode::decode_file(&piece).unwrap();
        assert!(decoded == samples, "the production reader disagrees");
    }

    #[test]
    fn a_piece_cut_at_any_byte_reads_to_its_last_whole_sample() {
        let first = exact(100);
        let second = exact(150)[100..].to_vec();
        // Closed (sizes fixed) and torn (sizes still u32::MAX), cut at every
        // byte from nothing to whole.
        for closed in [true, false] {
            let root = temp_root(&format!("cut-{closed}"));
            let recording = Recording::start(&root, 3_000, &[Stream::You]);
            recording.close();
            let dir = recording.dir().unwrap().to_path_buf();
            let whole = write_piece(&dir, Stream::You, 0, &first, closed);
            write_piece(&dir, Stream::You, 100, &second, true);
            let bytes = std::fs::read(&whole).unwrap();
            for cut in 0..=bytes.len() {
                std::fs::write(&whole, &bytes[..cut]).unwrap();
                let kept = cut.saturating_sub(HEADER_LEN) / 2;
                let kept = if cut < HEADER_LEN { 0 } else { kept };
                let mut expected = first[..kept].to_vec();
                expected.resize(100, 0.0);
                expected.extend_from_slice(&second);
                let read = read_back(&root, Stream::You);
                assert!(
                    read == expected,
                    "closed {closed}, cut at {cut}: {} samples read",
                    read.len()
                );
            }
        }
    }

    #[test]
    fn a_missing_piece_reads_as_silence_so_the_clock_holds() {
        let root = temp_root("missing");
        let recording = Recording::start(&root, 4_000, &[Stream::You]);
        let samples = exact(PIECE_SAMPLES as usize * 3);
        recording.tap(Stream::You).write(&samples);
        recording.close();
        std::fs::remove_file(recording.dir().unwrap().join("you-000000480000.wav")).unwrap();

        let read = read_back(&root, Stream::You);
        let piece = PIECE_SAMPLES as usize;
        assert_eq!(
            read.len(),
            samples.len(),
            "a lost stretch is never closed up"
        );
        assert!(read[..piece] == samples[..piece]);
        assert!(read[piece..2 * piece].iter().all(|&s| s == 0.0));
        assert!(read[2 * piece..] == samples[2 * piece..]);
    }

    #[test]
    fn a_folder_that_cannot_be_made_stops_the_pieces_and_says_why() {
        let root = temp_root("refused");
        let blocked = root.join("not-a-folder");
        std::fs::write(&blocked, b"a file where the folder would go").unwrap();
        let recording = Recording::start(&blocked, 5_000, &[Stream::You]);

        recording.tap(Stream::You).write(&exact(1_000));
        recording.close();

        assert!(recording.stopped().is_some());
        assert!(unfinished(&root).is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn a_read_only_folder_stops_the_pieces_as_refused() {
        use std::os::unix::fs::PermissionsExt;
        let root = temp_root("read-only");
        std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o500)).unwrap();
        let recording = Recording::start(&root, 6_000, &[Stream::You]);
        recording.tap(Stream::You).write(&exact(1_000));
        recording.close();
        std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o700)).unwrap();

        assert_eq!(recording.stopped(), Some(RecordingStopped::Refused));
    }

    #[test]
    fn a_folder_lost_mid_meeting_stops_the_pieces_without_a_panic() {
        let root = temp_root("lost");
        let recording = Recording::start(&root, 7_000, &[Stream::You]);
        let mut tap = recording.tap(Stream::You);
        tap.write(&exact(1_000));
        // Wait for the writer to have opened the first piece.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while pieces_of(recording.dir().unwrap(), "you-").is_empty() {
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        std::fs::remove_dir_all(recording.dir().unwrap()).unwrap();
        tap.write(&exact(PIECE_SAMPLES as usize * 2));
        recording.close();

        assert_eq!(recording.stopped(), Some(RecordingStopped::Failed));
        tap.write(&exact(10));
    }

    #[test]
    fn notes_and_state_are_kept_beside_the_pieces() {
        let root = temp_root("notes");
        let recording = Recording::start(&root, 8_000, &[Stream::You, Stream::Others]);
        recording.write_notes(1, "Ask about the budget.");
        recording.write_notes(2, "Ask about the budget.\nAnd the date.");
        recording.close();

        let found = unfinished(&root);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].started_ms(), 8_000);
        assert_eq!(found[0].streams(), [Stream::You, Stream::Others]);
        assert_eq!(
            found[0].notes().as_deref(),
            Some("Ask about the budget.\nAnd the date.")
        );
        for state in [State::Held, State::Kept, State::Discarded] {
            recording.mark(state).unwrap();
            assert!(unfinished(&root).is_empty(), "{state:?} is not unfinished");
        }
    }

    #[test]
    fn unfinished_recordings_are_listed_oldest_first_and_say_how_long_they_are() {
        let root = temp_root("listed");
        let later = Recording::start(&root, 20_000, &[Stream::You]);
        let earlier = Recording::start(&root, 10_000, &[Stream::You, Stream::Others]);
        earlier.tap(Stream::Others).write(&exact(48_000));
        earlier.tap(Stream::You).write(&exact(16_000));
        earlier.close();
        later.close();

        let found = unfinished(&root);
        let starts: Vec<u64> = found.iter().map(Unfinished::started_ms).collect();
        assert_eq!(starts, [10_000, 20_000]);
        assert_eq!(found[0].heard_ms(), 3_000, "the longer stream");
        assert_eq!(found[1].heard_ms(), 0);
    }

    #[test]
    fn two_recordings_started_in_the_same_millisecond_keep_apart() {
        let root = temp_root("same-ms");
        let one = Recording::start(&root, 9_000, &[Stream::You]);
        let two = Recording::start(&root, 9_000, &[Stream::You]);
        one.close();
        two.close();
        assert_ne!(one.dir().unwrap(), two.dir().unwrap());
        assert_eq!(unfinished(&root).len(), 2);
    }

    #[test]
    fn a_deleted_recording_is_gone_and_a_second_delete_is_no_error() {
        let root = temp_root("deleted");
        let recording = Recording::start(&root, 11_000, &[Stream::You]);
        recording.tap(Stream::You).write(&exact(1_000));
        recording.delete().unwrap();
        assert!(!recording.dir().unwrap().exists());
        recording.delete().unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_delete_that_fails_is_retried_by_the_sweep() {
        use std::os::unix::fs::PermissionsExt;
        let root = temp_root("sweep");
        let recording = Recording::start(&root, 12_000, &[Stream::You]);
        recording.tap(Stream::You).write(&exact(1_000));
        recording.close();
        recording.mark(State::Kept).unwrap();
        let dir = recording.dir().unwrap().to_path_buf();
        // Refused, as Windows refuses a file still in use.
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o500)).unwrap();
        assert!(recording.delete().is_err());
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).unwrap();
        assert!(dir.exists());
        // Still in state recording: the sweep leaves it alone.
        let unswept = Recording::start(&root, 13_000, &[Stream::You]);
        unswept.close();
        // Not a recording's folder at all: never touched.
        std::fs::create_dir_all(root.join("something-else")).unwrap();

        sweep(&root);

        assert!(!dir.exists(), "the sweep finished the delete");
        assert!(unswept.dir().unwrap().exists());
        assert!(root.join("something-else").exists());
    }

    #[test]
    fn the_sweep_removes_a_folder_a_delete_left_without_its_manifest() {
        let root = temp_root("no-manifest");
        let recording = Recording::start(&root, 14_000, &[Stream::You]);
        recording.tap(Stream::You).write(&exact(1_000));
        recording.close();
        std::fs::remove_file(recording.dir().unwrap().join(MANIFEST)).unwrap();

        assert!(unfinished(&root).is_empty());
        sweep(&root);
        assert!(!recording.dir().unwrap().exists());
    }

    #[test]
    fn notes_written_out_of_order_keep_the_newest() {
        let root = temp_root("notes-order");
        let recording = Recording::start(&root, 15_000, &[Stream::You]);
        recording.write_notes(2, "the newer notes");
        // An older edit whose write comes late, from another thread.
        recording.write_notes(1, "the older notes");
        recording.close();
        assert_eq!(
            unfinished(&root)[0].notes().as_deref(),
            Some("the newer notes")
        );
    }

    #[test]
    fn a_manifest_without_the_added_fields_still_reads() {
        let root = temp_root("old-manifest");
        let dir = root.join("16000");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join(MANIFEST),
            br#"{"version":1,"started_ms":16000,"streams":["you"],"state":"recording"}"#,
        )
        .unwrap();

        let found = unfinished(&root);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].attempts(), 0);
        assert_eq!(found[0].first_failed_ms(), None);
        assert_eq!(found[0].library_id(), None);
    }

    #[test]
    fn a_recording_from_a_newer_build_is_left_alone() {
        let root = temp_root("newer-manifest");
        let dir = root.join("17000");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join(MANIFEST),
            br#"{"version":99,"started_ms":17000,"streams":["you"],"state":"kept"}"#,
        )
        .unwrap();

        assert!(unfinished(&root).is_empty(), "not ours to hear");
        sweep(&root);
        assert!(dir.exists(), "not ours to delete either");
    }

    #[test]
    fn each_try_is_counted_before_it_runs_and_a_put_off_one_is_not() {
        let root = temp_root("attempts");
        Recording::start(&root, 18_000, &[Stream::You]).close();
        let mut found = unfinished(&root).remove(0);

        found.begin_attempt(1_000).unwrap();
        found.begin_attempt(2_000).unwrap();
        let again = unfinished(&root).remove(0);
        assert_eq!(again.attempts(), 2);
        assert_eq!(again.first_failed_ms(), Some(1_000), "the first stands");

        found.begin_attempt(3_000).unwrap();
        found.undo_attempt().unwrap();
        let again = unfinished(&root).remove(0);
        assert_eq!(again.attempts(), 2, "a stopped try does not count");
        assert_eq!(again.first_failed_ms(), Some(1_000));
    }

    #[test]
    fn a_recording_being_kept_is_still_unfinished_and_carries_its_library_id() {
        let root = temp_root("keeping");
        let recording = Recording::start(&root, 19_000, &[Stream::You]);
        recording.close();
        recording.keeping(None).unwrap();
        assert_eq!(unfinished(&root)[0].library_id(), None);
        assert_eq!(unfinished(&root)[0].state(), State::Keeping);

        recording.keeping(Some(42)).unwrap();
        assert_eq!(unfinished(&root)[0].library_id(), Some(42));
        assert_eq!(recording.started_ms(), 19_000);
        sweep(&root);
        assert_eq!(unfinished(&root).len(), 1, "the sweep leaves it");

        let mut found = unfinished(&root).remove(0);
        found.keeping(Some(43)).unwrap();
        assert_eq!(unfinished(&root)[0].library_id(), Some(43));
    }

    #[test]
    fn each_stream_says_how_long_it_is() {
        let root = temp_root("stream-ms");
        let recording = Recording::start(&root, 20_000, &[Stream::You, Stream::Others]);
        recording.tap(Stream::You).write(&exact(8_000));
        recording
            .tap(Stream::Others)
            .write(&exact(PIECE_SAMPLES as usize + 16_000));
        recording.close();
        let found = unfinished(&root);
        assert_eq!(found[0].stream_ms(Stream::You), 500);
        assert_eq!(found[0].stream_ms(Stream::Others), 31_000);
    }

    #[test]
    fn notes_are_written_off_the_callers_thread_and_the_newest_wins() {
        let (release, gate) = std::sync::mpsc::channel::<()>();
        let gate = Mutex::new(gate);
        let written = Arc::new(Mutex::new(Vec::new()));
        let seen = Arc::clone(&written);
        let notes = NotesWriter::new(Box::new(move |text: &str| {
            // The first write waits for the test, as a slow disk would.
            if seen.lock().unwrap().is_empty() {
                let _ = gate.lock().unwrap().recv();
            }
            seen.lock().unwrap().push(text.to_string());
            Ok(())
        }));

        let began = std::time::Instant::now();
        notes.queue(1, "first");
        std::thread::sleep(std::time::Duration::from_millis(50));
        notes.queue(2, "second");
        notes.queue(3, "third");
        notes.queue(2, "an older edit, late");
        assert!(
            began.elapsed() < std::time::Duration::from_millis(500),
            "queued without waiting on the disk"
        );
        release.send(()).unwrap();
        notes.flush(std::time::Duration::from_secs(5));

        assert_eq!(*written.lock().unwrap(), ["first", "third"]);
    }

    #[test]
    fn a_recording_stopped_after_a_collision_never_touches_the_other_folder() {
        let root = temp_root("collision");
        let other = Recording::start(&root, 21_000, &[Stream::You]);
        other.close();
        FAIL_NEXT_MANIFEST.with(|fail| fail.set(true));

        let stopped = Recording::start(&root, 21_000, &[Stream::You]);
        assert!(stopped.stopped().is_some());
        assert_ne!(stopped.dir(), other.dir());
        stopped.write_notes(1, "not for the other meeting");
        stopped.close();
        let _ = stopped.mark(State::Discarded);
        stopped.delete().unwrap();

        let found = unfinished(&root);
        assert_eq!(found.len(), 1, "the other recording is still there");
        assert_eq!(found[0].dir(), other.dir().unwrap());
        assert_eq!(found[0].notes(), None);
    }

    #[test]
    fn a_folder_that_was_never_made_is_never_named() {
        let root = temp_root("never-made");
        let blocked = root.join("a-file");
        std::fs::write(&blocked, b"where the folder would go").unwrap();
        let recording = Recording::start(&blocked, 22_000, &[Stream::You]);
        assert_eq!(recording.dir(), None);
        recording.delete().unwrap();
        assert!(blocked.is_file());
    }

    #[test]
    fn a_recording_waiting_for_its_pass_is_not_a_crash_and_outlives_the_sweep() {
        let root = temp_root("pass-waits");
        let recording = Recording::start(&root, 24_000, &[Stream::You, Stream::Others]);
        let you = exact(8_000);
        recording.tap(Stream::You).write(&you);
        recording.close();
        recording.wait_for_pass(42, 0xA5A5, 777).unwrap();

        assert!(unfinished(&root).is_empty(), "not heard again as a crash");
        sweep(&root);
        let waiting = awaiting_pass(&root);
        assert_eq!(waiting.len(), 1, "the sweep leaves it");
        assert_eq!(waiting[0].state(), State::Pass);
        assert_eq!(waiting[0].library_id(), Some(42));
        assert_eq!(waiting[0].baseline(), Some(0xA5A5));
        assert_eq!(waiting[0].waiting_since_ms(), Some(777));
        assert_eq!(waiting[0].streams(), [Stream::You, Stream::Others]);
        assert_eq!(
            waiting[0].read(Stream::You).flatten().collect::<Vec<_>>(),
            you
        );

        let mut done = awaiting_pass(&root).remove(0);
        done.mark(State::Kept).unwrap();
        assert!(
            awaiting_pass(&root).is_empty(),
            "a pass done is not waited for"
        );
        sweep(&root);
        assert!(!recording.dir().unwrap().exists());
    }

    #[test]
    fn a_pass_that_kept_its_words_waits_on_under_the_new_mark() {
        let root = temp_root("pass-words-kept");
        let recording = Recording::start(&root, 24_000, &[Stream::You, Stream::Others]);
        recording.tap(Stream::You).write(&exact(8_000));
        recording.close();
        recording.wait_for_pass(42, 0xA5A5, 777).unwrap();
        let mut waiting = awaiting_pass(&root).remove(0);
        assert!(!waiting.pass_words_kept(), "none kept yet");

        waiting.kept_pass_words(0xB6B6).unwrap();

        assert!(waiting.pass_words_kept());
        let read = awaiting_pass(&root).remove(0);
        assert_eq!(read.state(), State::Pass, "still waiting");
        assert_eq!(read.baseline(), Some(0xB6B6), "the meeting's mark now");
        assert!(read.pass_words_kept());
        assert_eq!(read.waiting_since_ms(), Some(777), "its week unchanged");
    }

    #[test]
    fn a_run_whose_separator_failed_is_noted_until_the_next_run_begins() {
        let root = temp_root("pass-separator-failed");
        let recording = Recording::start(&root, 24_000, &[Stream::You, Stream::Others]);
        recording.tap(Stream::You).write(&exact(8_000));
        recording.close();
        recording.wait_for_pass(42, 0xA5A5, 777).unwrap();
        let mut waiting = awaiting_pass(&root).remove(0);
        assert!(!waiting.separator_failed(), "no run yet");
        waiting.begin_attempt(1_000).unwrap();

        waiting.note_separator_failed().unwrap();

        assert!(waiting.separator_failed());
        let mut read = awaiting_pass(&root).remove(0);
        assert!(read.separator_failed(), "kept on disk");
        assert_eq!(read.attempts(), 1, "the run still counts");
        read.begin_attempt(2_000).unwrap();
        assert!(!read.separator_failed(), "a new run has not failed yet");
        assert!(!awaiting_pass(&root).remove(0).separator_failed());
    }

    #[test]
    fn a_put_off_run_keeps_the_note_that_the_last_one_failed_at_its_separator() {
        let root = temp_root("pass-separator-put-off");
        let recording = Recording::start(&root, 24_000, &[Stream::You, Stream::Others]);
        recording.tap(Stream::You).write(&exact(8_000));
        recording.close();
        recording.wait_for_pass(42, 0xA5A5, 777).unwrap();
        let mut waiting = awaiting_pass(&root).remove(0);
        waiting.begin_attempt(1_000).unwrap();
        waiting.note_separator_failed().unwrap();

        let mut next = awaiting_pass(&root).remove(0);
        next.begin_attempt(2_000).unwrap();
        assert!(!next.separator_failed(), "cleared as the run begins");
        next.undo_attempt().unwrap();

        assert!(
            next.separator_failed(),
            "put off, so the last run's note stands"
        );
        let read = awaiting_pass(&root).remove(0);
        assert!(read.separator_failed(), "on disk too");
        assert_eq!(read.attempts(), 1, "only the first run counts");
    }

    #[test]
    fn a_pass_counts_its_runs_and_a_put_off_one_is_not() {
        let root = temp_root("pass-runs");
        let recording = Recording::start(&root, 25_000, &[Stream::You]);
        recording.close();
        recording.wait_for_pass(7, 1, 0).unwrap();
        let mut waiting = awaiting_pass(&root).remove(0);

        waiting.begin_attempt(1_000).unwrap();
        waiting.begin_attempt(2_000).unwrap();
        let again = awaiting_pass(&root).remove(0);
        assert_eq!(again.attempts(), 2);
        assert_eq!(again.first_failed_ms(), Some(1_000));

        waiting.begin_attempt(3_000).unwrap();
        waiting.undo_attempt().unwrap();
        let again = awaiting_pass(&root).remove(0);
        assert_eq!(again.attempts(), 2, "a stopped run does not count");
        assert_eq!(again.state(), State::Pass);
        assert_eq!(again.baseline(), Some(1));
    }

    #[test]
    fn a_run_is_refused_on_a_recording_changed_since_it_was_read() {
        let root = temp_root("stale-run");
        let recording = Recording::start(&root, 26_000, &[Stream::You]);
        recording.close();
        recording.wait_for_pass(9, 1, 0).unwrap();
        let mut stale = awaiting_pass(&root).remove(0);
        // Meanwhile it was let go of, as a delete the person asked for does
        // before its folder goes.
        awaiting_pass(&root).remove(0).mark(State::Kept).unwrap();

        assert!(stale.begin_attempt(1_000).is_err());

        let Read::Ours(on_disk) = read_manifest(stale.dir()) else {
            panic!("the manifest reads");
        };
        assert_eq!(on_disk.state, State::Kept, "never written back as waiting");
        assert_eq!(on_disk.attempts, 0);

        // Gone altogether: refused too.
        std::fs::remove_dir_all(stale.dir()).unwrap();
        assert!(stale.begin_attempt(2_000).is_err());
        assert!(!stale.dir().exists(), "nothing made again");
    }

    #[test]
    fn a_recording_stored_after_its_pass_is_never_heard_waited_for_or_swept() {
        let root = temp_root("stored");
        let recording = Recording::start(&root, 27_000, &[Stream::You]);
        let you = exact(8_000);
        recording.tap(Stream::You).write(&you);
        recording.close();
        recording.wait_for_pass(5, 1, 0).unwrap();
        awaiting_pass(&root).remove(0).mark(State::Stored).unwrap();

        assert!(unfinished(&root).is_empty(), "not heard again as a crash");
        assert!(awaiting_pass(&root).is_empty(), "its pass is done");
        sweep(&root);
        let kept = stored(&root);
        assert_eq!(kept.len(), 1, "the sweep leaves it");
        assert_eq!(kept[0].state(), State::Stored);
        assert_eq!(kept[0].library_id(), Some(5));
        assert_eq!(kept[0].read(Stream::You).flatten().collect::<Vec<_>>(), you);

        // Let go of as any finished one is: marked, then removed, and a
        // removal that failed is finished by the next sweep.
        stored(&root).remove(0).mark(State::Discarded).unwrap();
        assert!(stored(&root).is_empty());
        sweep(&root);
        assert!(!recording.dir().unwrap().exists());
    }

    #[test]
    fn a_recording_can_be_stored_under_its_meeting_without_a_pass() {
        let root = temp_root("stored-direct");
        let recording = Recording::start(&root, 29_000, &[Stream::You]);
        recording.close();
        recording.store(11).unwrap();
        assert_eq!(stored(&root)[0].library_id(), Some(11));

        let other = Recording::start(&root, 30_000, &[Stream::You]);
        other.close();
        let mut crash_left = unfinished(&root).remove(0);
        crash_left.store(12).unwrap();
        assert!(unfinished(&root).is_empty());
        let kept: Vec<_> = stored(&root).iter().map(Unfinished::library_id).collect();
        assert_eq!(kept, [Some(11), Some(12)]);
    }

    #[test]
    fn only_a_stored_recording_is_written_at_the_newer_version() {
        let root = temp_root("stored-version");
        let recording = Recording::start(&root, 28_000, &[Stream::You]);
        recording.close();
        let version = |dir: &Path| {
            let bytes = std::fs::read(dir.join(MANIFEST)).unwrap();
            serde_json::from_slice::<serde_json::Value>(&bytes).unwrap()["version"].clone()
        };
        let dir = recording.dir().unwrap().to_path_buf();
        assert_eq!(version(&dir), 1, "every build reads it");
        recording.wait_for_pass(6, 1, 0).unwrap();
        assert_eq!(version(&dir), 1);

        // A build older than this state would take it as unreadable, and its
        // sweep would delete the sound the person chose to keep; one that
        // sees a newer version leaves it alone.
        awaiting_pass(&root).remove(0).mark(State::Stored).unwrap();
        assert_eq!(version(&dir), VERSION);
        assert_ne!(version(&dir), 1, "newer than every build before it");
        assert_eq!(stored(&root).len(), 1, "this build still reads it");

        stored(&root).remove(0).mark(State::Kept).unwrap();
        assert_eq!(version(&dir), 1);
    }

    #[test]
    fn an_undone_try_restores_only_the_count_and_only_while_unsettled() {
        let root = temp_root("undo");
        Recording::start(&root, 23_000, &[Stream::You]).close();
        let mut found = unfinished(&root).remove(0);
        found.begin_attempt(1_000).unwrap();
        // Meanwhile the recording was kept, by id, elsewhere.
        let mut elsewhere = unfinished(&root).remove(0);
        elsewhere.keeping(Some(7)).unwrap();

        found.undo_attempt().unwrap();
        let again = unfinished(&root).remove(0);
        assert_eq!(again.attempts(), 0);
        assert_eq!(again.first_failed_ms(), None);
        assert_eq!(again.library_id(), Some(7), "the keep it learned of stands");

        found.begin_attempt(2_000).unwrap();
        let mut elsewhere = unfinished(&root).remove(0);
        elsewhere.mark(State::Kept).unwrap();
        found.undo_attempt().unwrap();
        assert!(unfinished(&root).is_empty(), "a settled one stays settled");
    }
}
