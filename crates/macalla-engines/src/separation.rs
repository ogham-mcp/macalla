// SPDX-License-Identifier: MIT
//! Speaker separation on transcribe.cpp: Nemotron 3 Diarization, behind the
//! core's [`SpeakerSeparator`] port.
//!
//! The model says who spoke when, as turns; it never hands out a speaker
//! embedding and none crosses this API. It has eight slots.
//!
//! Threading follows `transcribe.rs`: a diarization stream borrows its
//! session, and the core's stream must own everything it needs, so the model
//! and its session live on one thread of their own and each stream talks to it
//! over channels. Every request gets one reply, so `feed` returns the
//! cumulative snapshot as the port wants it. The thread owns the session
//! outright, so no lock is needed (`session_lock.rs` guards a session shared
//! behind `&self`); the separator loads its own model, so it never shares a
//! session with an STT engine.
//!
//! One stream at a time, and a one-shot `separate` cannot run beside it. A
//! `busy` flag is taken when a stream opens and released when it is dropped
//! or finished; `stream` and `separate` while it is held return an error
//! instead of queuing behind a worker that would never get to them. Dropping
//! the separator while a stream is open does not wait: the thread is left to
//! end, and free the model, when the stream goes.
//!
//! The thread is generic over a small [`Diarizer`] trait so the channel
//! protocol and the guard are tested with a fake, without a model.

use crate::transcribe;
use macalla_core::audio::SAMPLE_RATE;
use macalla_core::speakers::{Separation, SeparatorStream, SpeakerSeparator, SpeakerTurn};
use macalla_core::{Error, Result};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender, SyncSender};
use std::sync::Arc;
use transcribe_cpp::{
    DiarizeExtension, DiarizeOptions, DiarizeSessionOptions, Nemotron3DiarDiarizeOptions,
    Nemotron3DiarPreset,
};

const ID: &str = "nemotron-3-diarization";
/// Nemotron 3 Diarization's speaker slots.
const SLOTS: u8 = 8;

/// An engine segment as plain numbers: start ms, end ms, speaker id.
type Raw = (i64, i64, i32);
/// A snapshot as the thread sends it: every segment so far, and processed ms.
type Snapshot = std::result::Result<(Vec<Raw>, i64), String>;

/// Engine segments into the port's snapshot. Negative times clamp to 0;
/// segments that end at or before they start, and speaker ids outside
/// `0..max_speakers`, are dropped. Turns are sorted by (start, slot) because
/// the engine groups its segments by speaker, not by time.
fn to_separation(raw: &[Raw], processed_ms: i64, max_speakers: u8) -> Separation {
    let mut turns: Vec<SpeakerTurn> = raw
        .iter()
        .filter_map(|&(t0, t1, id)| {
            let slot = u8::try_from(id).ok().filter(|&s| s < max_speakers)?;
            let (start, end) = (t0.max(0) as u64, t1.max(0) as u64);
            (end > start).then_some(SpeakerTurn {
                slot,
                start_ms: start,
                end_ms: end,
            })
        })
        .collect();
    turns.sort_by_key(|t| (t.start_ms, t.slot));
    Separation {
        turns,
        processed_ms: processed_ms.max(0) as u64,
    }
}

fn raw(segments: &[transcribe_cpp::SpeakerSegment]) -> Vec<Raw> {
    segments
        .iter()
        .map(|s| (s.t0_ms, s.t1_ms, s.speaker_id))
        .collect()
}

fn failed(message: impl Into<String>) -> Error {
    Error::Stt {
        engine: ID,
        message: message.into(),
    }
}

fn stopped() -> Error {
    failed("the session thread stopped")
}

fn busy() -> Error {
    failed("a stream is already open on this separator")
}

/// The low-latency preset (about a second), which is how a live call runs.
fn live_options() -> DiarizeOptions {
    DiarizeOptions {
        family: Some(DiarizeExtension::Nemotron3Diar(
            Nemotron3DiarDiarizeOptions {
                preset: Some(Nemotron3DiarPreset::LowLatency),
            },
        )),
    }
}

/// An open stream on the session thread.
trait Live {
    fn feed(&mut self, samples: &[f32]) -> Snapshot;
    fn flush(&mut self) -> Snapshot;
}

/// What the session thread drives: the real model, or a fake in tests.
trait Diarizer: Send + 'static {
    fn run(&mut self, samples: &[f32]) -> Snapshot;
    fn open(&mut self) -> std::result::Result<Box<dyn Live + '_>, String>;
}

impl Live for transcribe_cpp::DiarizeStream<'_> {
    fn feed(&mut self, samples: &[f32]) -> Snapshot {
        transcribe_cpp::DiarizeStream::feed(self, samples)
            .map(|u| (raw(&u.segments), u.processed_ms))
            .map_err(|e| e.to_string())
    }
    fn flush(&mut self) -> Snapshot {
        transcribe_cpp::DiarizeStream::flush(self)
            .map(|u| (raw(&u.segments), u.processed_ms))
            .map_err(|e| e.to_string())
    }
}

impl Diarizer for transcribe_cpp::DiarizeSession {
    fn run(&mut self, samples: &[f32]) -> Snapshot {
        transcribe_cpp::DiarizeSession::run(self, samples, &DiarizeOptions::default())
            .map(|segments| (raw(&segments), 0))
            .map_err(|e| e.to_string())
    }
    fn open(&mut self) -> std::result::Result<Box<dyn Live + '_>, String> {
        let stream = self.stream(&live_options()).map_err(|e| e.to_string())?;
        Ok(Box::new(stream))
    }
}

enum Job {
    Stream {
        requests: Receiver<Request>,
        /// The first reply says whether the stream opened; one per request after.
        replies: Sender<Snapshot>,
    },
    Run {
        samples: Vec<f32>,
        reply: Sender<Snapshot>,
    },
}

enum Request {
    Feed(Vec<f32>),
    Flush,
}

/// Nemotron 3 Diarization on a thread of its own.
pub struct NemotronSeparator {
    jobs: Option<SyncSender<Job>>,
    thread: Option<std::thread::JoinHandle<()>>,
    /// Held while a stream is open; see the module docs.
    busy: Arc<AtomicBool>,
    max_speakers: u8,
}

impl NemotronSeparator {
    /// Load the model at `path` (a `Nemotron-3-Diarization` GGUF) once.
    pub fn load(path: &Path) -> Result<Self> {
        // Dropped on an early return model first, then its fence.
        let fenced = transcribe::load_model(path, ID)?;
        let info = fenced
            .model
            .diarize_info()
            .map_err(|e| failed(format!("reading the diarization info: {e}")))?;
        if !info.supports_streaming {
            return Err(failed("this model cannot stream"));
        }
        let max_speakers =
            u8::try_from(info.max_speakers.clamp(1, i32::from(SLOTS))).unwrap_or(SLOTS);
        let session = fenced
            .model
            .diarize_session_with(&DiarizeSessionOptions { n_threads: 0 })
            .map_err(|e| failed(format!("opening a diarization session: {e}")))?;
        // The model goes with the thread, so it is freed there, after the session.
        Self::spawn(session, fenced.model, max_speakers, fenced.fence)
    }

    /// The session's thread, with the model's graphics card fence, ended by
    /// its first run ([`crate::gpu::Fence`]).
    fn spawn<D: Diarizer, K: Send + 'static>(
        session: D,
        keep: K,
        max_speakers: u8,
        fence: crate::gpu::Fence,
    ) -> Result<Self> {
        let (jobs, queue) = mpsc::sync_channel(1);
        let thread = std::thread::Builder::new()
            .name(format!("{ID} session"))
            .spawn(move || {
                serve(session, queue, &fence);
                drop(keep);
            })
            .map_err(|e| failed(format!("starting the session thread: {e}")))?;
        Ok(Self {
            jobs: Some(jobs),
            thread: Some(thread),
            busy: Arc::new(AtomicBool::new(false)),
            max_speakers,
        })
    }

    fn send(&self, job: Job) -> Result<()> {
        self.jobs
            .as_ref()
            .ok_or_else(stopped)?
            .send(job)
            .map_err(|_| stopped())
    }

    fn take(&self) -> Result<()> {
        self.busy
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .map(|_| ())
            .map_err(|_| busy())
    }
}

impl Drop for NemotronSeparator {
    fn drop(&mut self) {
        drop(self.jobs.take());
        // Wait for the model to be freed (ggml aborts at exit on a model
        // freed late), but never behind an open stream: that thread ends when
        // the stream is dropped.
        if let Some(thread) = self.thread.take() {
            if !self.busy.load(Ordering::Acquire) {
                let _ = thread.join();
            }
        }
    }
}

impl SpeakerSeparator for NemotronSeparator {
    fn id(&self) -> &'static str {
        ID
    }

    fn max_speakers(&self) -> u8 {
        self.max_speakers
    }

    fn stream(&self) -> Result<Box<dyn SeparatorStream>> {
        self.take()?;
        // From here the guard releases the flag on every exit.
        let guard = Busy(self.busy.clone());
        let (requests, queued) = mpsc::channel();
        let (results, replies) = mpsc::channel();
        self.send(Job::Stream {
            requests: queued,
            replies: results,
        })?;
        replies
            .recv()
            .map_err(|_| stopped())?
            .map_err(|m| failed(format!("opening a stream: {m}")))?;
        Ok(Box::new(Stream {
            requests,
            replies,
            max_speakers: self.max_speakers,
            _busy: guard,
        }))
    }

    /// The model's one-shot run at its default operating point, which is
    /// more accurate than the live preset.
    fn separate(&self, samples: &[f32]) -> Result<Separation> {
        self.take()?;
        let _guard = Busy(self.busy.clone());
        let (reply, answer) = mpsc::channel();
        // build-less: the port hands out a borrowed slice, so the worker gets
        // a copy; upgrade if the trait ever takes an owned buffer.
        self.send(Job::Run {
            samples: samples.to_vec(),
            reply,
        })?;
        let (segments, _) = answer.recv().map_err(|_| stopped())?.map_err(failed)?;
        // A one-shot run has no stream position: the audio is all processed.
        let audio_ms = samples.len() as u64 * 1000 / u64::from(SAMPLE_RATE);
        Ok(to_separation(&segments, audio_ms as i64, self.max_speakers))
    }
}

/// Releases the busy flag when dropped.
struct Busy(Arc<AtomicBool>);

impl Drop for Busy {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

struct Stream {
    requests: Sender<Request>,
    replies: Receiver<Snapshot>,
    max_speakers: u8,
    _busy: Busy,
}

impl Stream {
    fn ask(&self, request: Request) -> Result<Separation> {
        self.requests.send(request).map_err(|_| stopped())?;
        let (segments, processed_ms) = self
            .replies
            .recv()
            .map_err(|_| stopped())?
            .map_err(failed)?;
        Ok(to_separation(&segments, processed_ms, self.max_speakers))
    }
}

impl SeparatorStream for Stream {
    fn feed(&mut self, samples: &[f32]) -> Result<Separation> {
        self.ask(Request::Feed(samples.to_vec()))
    }

    fn finish(self: Box<Self>) -> Result<Separation> {
        self.ask(Request::Flush)
    }
}

fn panic_text(payload: &(dyn std::any::Any + Send)) -> String {
    let text = payload
        .downcast_ref::<&str>()
        .map(|s| (*s).to_string())
        .or_else(|| payload.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "unknown panic".into());
    format!("panicked: {text}")
}

/// The session's thread: one job at a time until the separator is dropped. A
/// panic in a job is caught and answered, so the caller is not left waiting.
/// The first run that returns ends `fence`, an answer or an error alike.
fn serve<D: Diarizer>(mut session: D, jobs: Receiver<Job>, fence: &crate::gpu::Fence) {
    for job in jobs {
        match job {
            Job::Run { samples, reply } => {
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    session.run(&samples)
                }))
                .unwrap_or_else(|p| Err(panic_text(&*p)));
                fence.ran();
                let _ = reply.send(result);
            }
            Job::Stream { requests, replies } => {
                let caught = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    stream(&mut session, &requests, &replies, fence)
                }));
                if let Err(p) = caught {
                    // Answered, as a one-shot run's panic is.
                    fence.ran();
                    let _ = replies.send(Err(panic_text(&*p)));
                }
            }
        }
    }
}

/// One stream, start to finish, on the session's thread. Requests closing
/// without a flush is an abandoned stream; dropping it resets the session.
/// The flush, a failure, or a stream dropped after two processed pieces
/// ends `fence`: not the first piece, because the
/// second chunk compiles the rest of the model's kernels (macalla-session's
/// `separation::check_on`). A live meeting's stream so keeps its fence until
/// the meeting ends, which a clean quit and the desktop's count of unclean
/// starts cover.
fn stream<D: Diarizer>(
    session: &mut D,
    requests: &Receiver<Request>,
    replies: &Sender<Snapshot>,
    fence: &crate::gpu::Fence,
) {
    let mut stream = match session.open() {
        Ok(stream) => {
            let _ = replies.send(Ok((Vec::new(), 0)));
            stream
        }
        Err(e) => {
            let _ = replies.send(Err(e));
            return;
        }
    };
    // Feeds that moved the stream's processed audio on, and how far.
    let (mut pieces, mut processed) = (0u32, 0i64);
    while let Ok(request) = requests.recv() {
        let (reply, last) = match request {
            Request::Feed(samples) => (stream.feed(&samples), false),
            Request::Flush => (stream.flush(), true),
        };
        let failed = reply.is_err();
        if let Ok((_, now)) = &reply {
            if *now > processed {
                (pieces, processed) = (pieces + 1, *now);
            }
        }
        if last || failed {
            fence.ran();
        }
        let _ = replies.send(reply);
        if last || failed {
            return;
        }
    }
    // Dropped without a flush (a meeting cancelled, or one that heard
    // nothing): by the second processed piece the later kernels were built
    // and run, so the first run is over.
    if pieces >= 2 {
        fence.ran();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn turn(slot: u8, start_ms: u64, end_ms: u64) -> SpeakerTurn {
        SpeakerTurn {
            slot,
            start_ms,
            end_ms,
        }
    }

    #[test]
    fn turns_are_sorted_by_start_then_slot() {
        // Grouped by speaker, as the engine reports them.
        let raw = [(2000, 3000, 1), (4000, 5000, 1), (0, 1000, 3), (0, 500, 2)];
        let got = to_separation(&raw, 5000, 8);
        assert_eq!(
            got.turns,
            vec![
                turn(2, 0, 500),
                turn(3, 0, 1000),
                turn(1, 2000, 3000),
                turn(1, 4000, 5000)
            ]
        );
        assert_eq!(got.processed_ms, 5000);
    }

    #[test]
    fn negative_times_clamp_to_zero() {
        let got = to_separation(&[(-40, 900, 0)], -5, 8);
        assert_eq!(got.turns, vec![turn(0, 0, 900)]);
        assert_eq!(got.processed_ms, 0);
    }

    #[test]
    fn empty_and_inverted_segments_are_dropped() {
        let raw = [(100, 100, 0), (500, 200, 0), (-9, -3, 0), (0, 10, 0)];
        assert_eq!(to_separation(&raw, 10, 8).turns, vec![turn(0, 0, 10)]);
    }

    #[test]
    fn speaker_ids_outside_the_slots_are_dropped() {
        let raw = [(0, 10, -1), (0, 10, 7), (0, 10, 8), (0, 10, 300)];
        assert_eq!(to_separation(&raw, 10, 8).turns, vec![turn(7, 0, 10)]);
    }

    #[test]
    fn an_open_turn_keeps_its_end_at_processed_ms() {
        let got = to_separation(&[(0, 1000, 0), (1000, 1500, 1)], 1500, 8);
        assert_eq!(got.turns.last(), Some(&turn(1, 1000, 1500)));
        assert_eq!(got.processed_ms, 1500);
    }

    #[test]
    fn nothing_in_nothing_out() {
        assert_eq!(to_separation(&[], 0, 8), Separation::default());
    }

    #[test]
    fn overlapping_and_duplicate_segments_are_kept_as_reported() {
        // Two speakers talking over each other, and an exact duplicate.
        let raw = [(0, 1000, 0), (500, 1500, 1), (0, 1000, 0)];
        let got = to_separation(&raw, 1500, 8);
        assert_eq!(
            got.turns,
            vec![turn(0, 0, 1000), turn(0, 0, 1000), turn(1, 500, 1500)]
        );
    }

    #[test]
    fn one_slot_with_two_turns_at_an_equal_start_sorts_stably() {
        let raw = [(100, 900, 2), (100, 400, 2)];
        let got = to_separation(&raw, 900, 8);
        // Equal (start, slot): the engine's order is kept (stable sort).
        assert_eq!(got.turns, vec![turn(2, 100, 900), turn(2, 100, 400)]);
    }

    /// A stand-in session: one-shot returns a canned turn; a stream echoes
    /// how many samples it has been fed as the processed time.
    struct Fake {
        panic_on_feed: bool,
    }

    struct FakeLive {
        fed: i64,
        panic_on_feed: bool,
    }

    impl Live for FakeLive {
        fn feed(&mut self, samples: &[f32]) -> Snapshot {
            if self.panic_on_feed {
                panic!("boom");
            }
            self.fed += samples.len() as i64;
            Ok((vec![(0, self.fed, 0)], self.fed))
        }
        fn flush(&mut self) -> Snapshot {
            Ok((vec![(0, self.fed, 0)], self.fed))
        }
    }

    impl Diarizer for Fake {
        fn run(&mut self, _: &[f32]) -> Snapshot {
            Ok((vec![(0, 1000, 3)], 0))
        }
        fn open(&mut self) -> std::result::Result<Box<dyn Live + '_>, String> {
            Ok(Box::new(FakeLive {
                fed: 0,
                panic_on_feed: self.panic_on_feed,
            }))
        }
    }

    fn fake() -> NemotronSeparator {
        NemotronSeparator::spawn(
            Fake {
                panic_on_feed: false,
            },
            (),
            SLOTS,
            crate::gpu::Fence::none(),
        )
        .unwrap()
    }

    fn is_stt_error(e: &Error) -> bool {
        matches!(e, Error::Stt { engine: ID, .. })
    }

    fn fenced() -> (NemotronSeparator, Arc<crate::gpu::testing::Recorder>) {
        let (r, port) = crate::gpu::testing::recorder(false);
        let (fence, _) = crate::gpu::begin_with(ID, true, Some(port));
        let sep = NemotronSeparator::spawn(
            Fake {
                panic_on_feed: false,
            },
            (),
            SLOTS,
            fence,
        )
        .unwrap();
        (sep, r)
    }

    #[test]
    fn the_separators_first_run_ends_its_graphics_card_fence_once() {
        let (sep, r) = fenced();
        let begun = format!("begin {ID}");
        let ended = format!("end {ID}");
        assert_eq!(crate::gpu::testing::said(&r), std::slice::from_ref(&begun));
        sep.separate(&[0.0; 10]).unwrap();
        sep.separate(&[0.0; 10]).unwrap();
        assert_eq!(crate::gpu::testing::said(&r), [begun, ended]);
    }

    /// The separator's second chunk compiles the rest of its kernels
    /// (macalla-session's `separation::check_on`), so a stream's fence holds
    /// until the stream is flushed or fails, not its first piece.
    #[test]
    fn a_stream_ends_the_fence_at_its_flush_not_its_first_piece() {
        let (sep, r) = fenced();
        let mut stream = sep.stream().unwrap();
        stream.feed(&[0.0; 10]).unwrap();
        stream.feed(&[0.0; 10]).unwrap();
        assert_eq!(
            crate::gpu::testing::said(&r).len(),
            1,
            "open while it streams"
        );
        stream.finish().unwrap();
        assert_eq!(crate::gpu::testing::said(&r).len(), 2, "ended by the flush");
        let mut again = sep.stream().unwrap();
        again.feed(&[0.0; 10]).unwrap();
        again.finish().unwrap();
        assert_eq!(crate::gpu::testing::said(&r).len(), 2, "once");
    }

    /// A stream dropped without a flush (a live meeting cancelled, or one
    /// that heard nothing): two pieces processed means the later kernels
    /// were built and run, so its fence ends; after one it stays open.
    #[test]
    fn an_abandoned_stream_ends_the_fence_after_two_processed_pieces_only() {
        let (sep, r) = fenced();
        let mut stream = sep.stream().unwrap();
        stream.feed(&[]).unwrap();
        stream.feed(&[0.0; 10]).unwrap();
        drop(stream);
        let settled = || {
            // The session thread sees the channel close after the drop.
            let again = sep.stream().unwrap();
            drop(again);
        };
        settled();
        assert_eq!(
            crate::gpu::testing::said(&r).len(),
            1,
            "one piece: still open"
        );
        let mut stream = sep.stream().unwrap();
        stream.feed(&[0.0; 10]).unwrap();
        stream.feed(&[0.0; 10]).unwrap();
        drop(stream);
        settled();
        assert_eq!(crate::gpu::testing::said(&r).len(), 2, "two pieces: ended");
    }

    #[test]
    fn a_panic_in_a_stream_ends_the_fence_as_an_answer() {
        let (r, port) = crate::gpu::testing::recorder(false);
        let (fence, _) = crate::gpu::begin_with(ID, true, Some(port));
        let sep = NemotronSeparator::spawn(
            Fake {
                panic_on_feed: true,
            },
            (),
            SLOTS,
            fence,
        )
        .unwrap();
        let mut stream = sep.stream().unwrap();
        assert!(stream.feed(&[0.0; 4]).is_err());
        assert_eq!(
            crate::gpu::testing::said(&r).len(),
            2,
            "the panic was answered"
        );
    }

    #[test]
    fn a_stream_feeds_and_finishes_and_the_session_is_reusable() {
        let sep = fake();
        let mut stream = sep.stream().unwrap();
        assert_eq!(stream.feed(&[0.0; 10]).unwrap().processed_ms, 10);
        assert_eq!(stream.feed(&[0.0; 5]).unwrap().processed_ms, 15);
        assert_eq!(stream.finish().unwrap().turns, vec![turn(0, 0, 15)]);
        // After finish: one-shot, then a stream, then an abandoned stream.
        assert_eq!(
            sep.separate(&[0.0; 16]).unwrap().turns,
            vec![turn(3, 0, 1000)]
        );
        drop(sep.stream().unwrap());
        let again = sep.stream().unwrap();
        assert_eq!(again.finish().unwrap().processed_ms, 0);
    }

    #[test]
    fn separate_while_a_stream_is_open_is_refused() {
        let sep = fake();
        let stream = sep.stream().unwrap();
        assert!(is_stt_error(&sep.separate(&[0.0; 16]).unwrap_err()));
        drop(stream);
        assert!(sep.separate(&[0.0; 16]).is_ok());
    }

    #[test]
    fn a_second_stream_is_refused_and_a_dropped_one_frees_the_slot() {
        let sep = fake();
        let first = sep.stream().unwrap();
        assert!(is_stt_error(&sep.stream().err().unwrap()));
        drop(first);
        assert!(sep.stream().is_ok());
    }

    #[test]
    fn dropping_the_separator_with_a_stream_open_does_not_hang() {
        let sep = fake();
        let mut stream = sep.stream().unwrap();
        drop(sep);
        // The thread outlives the separator for as long as the stream does.
        assert_eq!(stream.feed(&[0.0; 4]).unwrap().processed_ms, 4);
    }

    #[test]
    fn a_panic_in_the_session_is_answered_not_left_waiting() {
        let sep = NemotronSeparator::spawn(
            Fake {
                panic_on_feed: true,
            },
            (),
            SLOTS,
            crate::gpu::Fence::none(),
        )
        .unwrap();
        let mut stream = sep.stream().unwrap();
        match stream.feed(&[0.0; 4]).unwrap_err() {
            Error::Stt { message, .. } => assert!(message.contains("boom"), "{message}"),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn a_missing_model_is_a_typed_error_not_a_panic() {
        let err = NemotronSeparator::load(Path::new("/nonexistent/model.gguf"))
            .err()
            .expect("loading a missing file fails");
        assert!(matches!(err, Error::Stt { engine: ID, .. }));
    }
}
