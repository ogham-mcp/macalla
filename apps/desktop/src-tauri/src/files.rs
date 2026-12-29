// SPDX-License-Identifier: MIT
//! The Files page: a meeting from a file, heard or read, tidied and summarised
//! when the person asks. Humble: the rules are `macalla_session::meeting` and
//! `macalla_session::summary`. This maps them to commands and events, runs the
//! work on a thread of its own, and keeps the one current meeting in memory.
//!
//! - **One job at a time.** A second file, or a summary, while one runs is
//!   refused with a sentence, not queued.
//! - **Kept in memory only**, until it is cleared or the app quits. Nothing is
//!   written to History.
//! - **The engine is borrowed** from the dictation thread
//!   ([`Dictator::meeting_tools`]), so a file shares the model dictation
//!   already loaded. A transcript file needs no engine at all.
//! - **Nothing is sent anywhere the page did not say.** Tidying and a summary
//!   carry the destination the page showed, and are refused, with nothing
//!   sent, when the person's choice has changed since.
//! - **A live meeting is a job too**, heard by `macalla_session::live_meeting`
//!   from the microphone dictation uses, as You, and the call's sound, as
//!   Others, until the person stops or discards it. It holds the microphone
//!   for its whole length ([`Dictator::microphone_for_meeting`]), so no
//!   dictation runs meanwhile, and what it heard becomes the current meeting
//!   exactly as a file's does. Its words are in `meeting_words`.
//! - **A live meeting's sound is kept until the meeting is safe**, in
//!   pieces under the app's data folder (`macalla_session::recording`), with
//!   the notes beside it, so a crash or a kill keeps what was said. It goes
//!   once the meeting is discarded or held by a quit. One a crash left is
//!   heard again at the next launch and kept in the library
//!   ([`Meetings::offer_recovered`]).
//! - **A meeting kept at its Finish is heard again from its sound**, as a
//!   job of its own straight after (the pass, [`Meetings::run_passes`]), and
//!   the pass's turns replace the live ones unless the person changed the
//!   meeting meanwhile; then the sound goes. A pass that fails keeps the
//!   sound and is run again at the next launches, and the sound goes a week
//!   after it began waiting for its pass, run or not
//!   (`macalla_core::meetings::recording_fate`).
//! - **The person may keep that sound** (`meeting_keep_audio_set`, off
//!   until turned on). Then a pass done leaves it, marked so it is never
//!   heard again, the week does not apply, and it goes when the meeting is
//!   erased for good, not when it is moved to the Trash
//!   ([`Meetings::let_go_of_erased`]). Turned off, what was kept goes at
//!   the next check ([`Meetings::expire_pass_audio`]).
//! - **A turn can be corrected by hand** ([`meeting_edit_turn`]): its words
//!   change, its time and speaker do not, and Copy and Save read the corrected
//!   words. A summary written before the correction is kept and
//!   marked out of date, never shown as current. A meeting held from the
//!   last quit has its file written again with the correction, so a second
//!   quit before the person decides on it loses nothing.
//! - **Several files at once are a batch**, one job: each is heard, or read,
//!   in turn with [`run_job`] on the same borrowed engine, and its transcript
//!   written to Downloads as it finishes, then dropped before the next
//!   ([`run_batch`]). A batch never becomes the current meeting, never tidies
//!   and never summarises: those stay one file's actions. One file failing
//!   does not stop the rest; Stop stops the file being heard and every one
//!   still waiting, and what was saved stays saved.

pub mod ask;
pub mod ask_across;
pub mod translation;

use crate::command_error::{CommandError, OrSay};
use crate::dictation::{Dictator, MicrophoneClaim, MicrophoneOwner};
use crate::history::HistoryHandle;
use macalla_core::meetings::VoicesLost;
use macalla_platform::secrets::SystemSecrets;
use macalla_session::live_meeting::{
    self, CallAudio, Committed, LiveMeeting, LiveProgress, Source,
};
use macalla_session::meeting::{self, HeardMeeting, MeetingFile, MeetingTools, MeetingTranscript};
use macalla_session::recording::{self, Recording};
use macalla_session::summary::Summariser;
use serde::Serialize;
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Instant;
use tauri::{AppHandle, Emitter, State, Wry};
use tauri_plugin_dialog::DialogExt;

/// Said when a recording is dropped and no engine is open to hear it.
const NO_ENGINE: &str = "No speech engine is ready to hear this recording. Choose one under \
                          Transcription on the Models page.";

/// Said when tidying is asked for and no session is open to lend the cleanup
/// provider, which it lends with the engine.
const NO_SESSION: &str =
    "Tidying needs a speech engine to be open. Choose one under Transcription on the Models page.";

/// Said when tidying is asked for with cleanup off.
const CLEANUP_OFF: &str =
    "Enhancement is off, so there is nothing to tidy with. Choose an Enhancement provider on the Models page.";

/// Said when a second job is started while one runs.
const BUSY: &str = "A file is already being worked on. Stop it, or wait for it to finish.";

/// Said when a job's thread panicked.
const WENT_WRONG: &str = "Something went wrong working on this file, and nothing was kept.";

/// The Files page's state: the job running, if any, and the meeting it made.
#[derive(Clone, Default)]
pub struct Meetings(Arc<Mutex<Inner>>);

#[derive(Default)]
struct Inner {
    next_job: u64,
    running: Option<Running>,
    current: Option<MeetingView>,
    /// The live meeting that was recording when the app began to quit, by
    /// its job: what [`Meetings::save_on_quit`] holds for the next launch.
    quit_live: Option<u64>,
    /// The live meeting a quit held for the next launch while it was still
    /// running: if it ends after all, it is not kept, since the next launch
    /// keeps it from its held file ([`Meetings::save_on_quit`]).
    held_on_quit: Option<u64>,
    /// The meeting held from the last quit, while it is the current one.
    held: Option<Offered>,
    /// The last batch, running or ended, until the next one starts or the
    /// person clears its list: what a page that opens later shows.
    batch: Option<Batch>,
    /// The current meeting translated, kept beside it until another meeting
    /// or a Clear (`translation`).
    translation: Option<translation::Copy>,
    /// Where a meeting is kept once it is made (`library.rs`).
    library: crate::library::Library,
    /// Where a live meeting's sound is kept in pieces while it runs, so a
    /// crash keeps what was said ([`Meetings::use_recordings`]). `None`
    /// keeps no sound.
    recordings: Option<PathBuf>,
    /// Threads that may hold a model without being the running job's: a
    /// recovery or a pass a live meeting put off, still ending, and a pass
    /// thread waiting to borrow an engine before it takes the job slot
    /// ([`start_passes`]). Quitting waits for every one
    /// ([`Meetings::wait_until`]); finished ones are let go of as more come.
    other_threads: Vec<JoinHandle<()>>,
    /// The folder of the sound a live meeting just kept left waiting for
    /// its pass, for its thread to start the pass ([`Meetings::take_pass_due`]).
    pass_due: Option<PathBuf>,
    /// The folders whose pass could not start in this launch (no engine
    /// came, or other work had the job slot): their pages say the sound
    /// waits ([`Meetings::pass_failed`]), as for one an earlier launch left.
    refused_passes: Vec<PathBuf>,
    /// When this run of the app began keeping live meetings' sound
    /// ([`Meetings::use_recordings`]): a recording waiting for its pass
    /// since before then was left by an earlier launch.
    launched_ms: u64,
    /// The app is quitting ([`Meetings::stop_now`]): no pass starts, so no
    /// model is borrowed while the process exits. The sound waits for the
    /// next launch.
    quitting: bool,
    /// Whether the person keeps live meetings' sound after their pass.
    keep_recordings: KeepRecordings,
    /// Why the last summary of each library meeting was refused, by its id,
    /// for a page that opens after the refusal was sent
    /// ([`Meetings::summary_error`]). Gone when a later summary of it starts
    /// or succeeds, and when it is deleted.
    summary_errors: std::collections::HashMap<i64, String>,
}

/// The person's choice to keep live meetings' sound after their pass, as
/// [`Meetings`] holds it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum KeepRecordings {
    /// Not kept: what a meeting's sound did before there was a choice.
    #[default]
    Off,
    On,
    /// History could not say. Nothing the choice would have kept is let
    /// go of until it can.
    Unknown,
}

impl KeepRecordings {
    /// Whether a decision must keep the sound: kept, or not known.
    fn keeps(self) -> bool {
        self != KeepRecordings::Off
    }
}

impl Inner {
    /// Keep `thread` for quitting to wait for, letting go of any finished.
    fn keep_thread(&mut self, thread: JoinHandle<()>) {
        self.other_threads.retain(|t| !t.is_finished());
        self.other_threads.push(thread);
    }

    /// Bring the current meeting's speakers up to what the library keeps for
    /// it. The Meetings page can name, merge and change speakers in a meeting
    /// the Files page still holds, and the library is where those are kept;
    /// the turns and their words stay as this page has them. Nothing is done
    /// for a meeting not kept, or one whose turns are not the library's in
    /// number (it was changed some other way). The revision rises when
    /// something changed, so the page takes the new view over an older one.
    fn sync_speakers(&mut self) {
        let Some(current) = self.current.as_mut() else {
            return;
        };
        let Some(id) = current.library_id else {
            return;
        };
        let Ok(Some(kept)) = self.library.meeting(id) else {
            return;
        };
        if kept.turns.len() != current.turns.len() {
            return;
        }
        let synced = turn_views(
            current
                .turns
                .iter()
                .map(|t| macalla_core::vtt::Turn {
                    speaker: t.speaker.clone(),
                    start_ms: t.start_ms,
                    end_ms: t.end_ms,
                    text: t.text.clone(),
                })
                .collect(),
            &kept.voices,
            &kept.voice_names,
            current.live,
        );
        let changed = current.voices != kept.voices
            || current
                .turns
                .iter()
                .zip(&synced)
                .any(|(was, now)| was.voice_label != now.voice_label);
        if !changed {
            return;
        }
        for (turn, now) in current.turns.iter_mut().zip(synced) {
            turn.label = now.label;
            turn.voice_label = now.voice_label;
            turn.edit_label = now.edit_label;
        }
        current.voices = kept.voices;
        current.revision += 1;
    }
}

/// The meeting held from the last quit, offered back as the current one:
/// its job, the file it was read from, which goes once the person copies,
/// saves or clears it, and the notes written during it, which a correction
/// writes back into that file with the turns.
struct Offered {
    job: u64,
    path: PathBuf,
    notes: Option<String>,
    /// Whether the library has everything the file holds, so the file can
    /// go once the person decides. Not when keeping it there failed: the
    /// file is then the only place its turns and notes are.
    in_library: bool,
    /// Its id in the library, once it is kept there: how a delete there,
    /// made while another meeting is on the page, still finds its file.
    library_id: Option<i64>,
}

struct Running {
    job: u64,
    stop: Arc<AtomicBool>,
    /// Set only while the job hears on a borrowed engine: not while it
    /// decodes, tidies or summarises.
    holds_model: bool,
    thread: Option<JoinHandle<()>>,
    /// Set only for a summary: what a page that opens while it runs needs.
    summary: Option<SummaryRun>,
    /// Set only for a live meeting: how it is asked to end, and what a page
    /// that opens while it runs needs.
    live: Option<LiveRun>,
    /// Set only for a translation: what a page that opens while it runs
    /// needs.
    translation: Option<translation::TranslationRun>,
    /// Set only for a question about a meeting ([`ask`]): nothing is kept, so
    /// a live meeting may take its place.
    question: bool,
    /// Set only while meetings a crash left are rebuilt at launch
    /// ([`Meetings::begin_recovery`]): a live meeting puts it off and takes
    /// its place.
    recovery: Option<RecoveryRun>,
    /// Set only while kept meetings' sound is heard again
    /// ([`Meetings::begin_pass`]): a live meeting puts it off and takes its
    /// place.
    pass: Option<PassRun>,
}

/// A live meeting running: how to end it, whether it was asked to, and the
/// last progress it sent.
struct LiveRun {
    ending: Arc<live_meeting::Ending>,
    stopping: bool,
    progress: Option<LiveProgressEvent>,
    /// What the meeting has committed so far, once it is ready to record:
    /// what a quit can still keep if the meeting cannot finish in time.
    committed: Option<Committed>,
    /// The committed lines last sent on `live-meeting-lines`, for a pill
    /// that opens mid-meeting and to send them again only when they change.
    lines: Vec<LiveLine>,
    /// Whether the meeting pill's panel is open: the lines are assembled
    /// and sent only while it is, since only the open panel shows them.
    lines_open: bool,
    /// [`Committed::generation`] when the lines were last assembled, so
    /// they are assembled again only once something new is committed.
    lines_generation: Option<u64>,
    /// My notes as written so far during the meeting: kept with the meeting
    /// when it is kept, and held with it when a quit holds it.
    notes: String,
    /// Where the meeting's sound is kept while it runs, once it is ready to
    /// record ([`Meetings::live_ready`]), and the notes beside it.
    recording: Option<Recording>,
    /// Counts the edits to `notes`, so the one written beside the sound is
    /// always the newest.
    notes_generation: u64,
    /// How many times the committed lines were assembled, for the tests.
    #[cfg(test)]
    assembled: usize,
}

/// A summary running: when it started, where it sends the transcript and how
/// long a part can take once its summariser is built, and the last progress
/// it sent.
struct SummaryRun {
    /// The meeting in the library being summarised, where the summary is
    /// kept even if the Files page lets go of it meanwhile.
    library_id: Option<i64>,
    started: Instant,
    destination: Option<String>,
    pace: Option<&'static str>,
    progress: Option<SummaryProgressEvent>,
}

/// What a job's thread tells the page as the job ends.
enum Ending {
    Transcript(MeetingView),
    Summary(MeetingView),
    Error(ErrorEvent),
}

fn emit_ending(app: &AppHandle<Wry>, ending: Ending) {
    let _ = match ending {
        Ending::Transcript(view) => app.emit("meeting-transcript", &view),
        Ending::Summary(view) => app.emit("meeting-summary", &view),
        Ending::Error(event) => app.emit("meeting-error", event),
    };
}

impl Meetings {
    /// Start a job if none is running: its number and its stop flag.
    fn begin(&self) -> Result<(u64, Arc<AtomicBool>), CommandError> {
        let mut inner = self
            .0
            .lock()
            .map_err(|_| crate::meeting_words::STATE_UNREADABLE)?;
        Ok(Self::begin_in(&mut inner)?)
    }

    fn begin_in(inner: &mut Inner) -> Result<(u64, Arc<AtomicBool>), String> {
        if let Some(running) = &inner.running {
            return Err(match running.live {
                Some(_) => crate::meeting_words::LIVE_BUSY,
                None if running.question => crate::meetings_words::ASK_BUSY,
                None if running.recovery.is_some() => crate::meeting_words::RECOVERY_BUSY,
                None if running.pass.is_some() => crate::meeting_words::PASS_BUSY,
                None => BUSY,
            }
            .to_string());
        }
        inner.next_job += 1;
        let job = inner.next_job;
        let stop = Arc::new(AtomicBool::new(false));
        inner.running = Some(Running {
            job,
            stop: Arc::clone(&stop),
            holds_model: false,
            thread: None,
            summary: None,
            live: None,
            translation: None,
            question: false,
            recovery: None,
            pass: None,
        });
        Ok((job, stop))
    }

    /// Start a live meeting if no job is running: its number, and how it is
    /// asked to end.
    fn begin_live(&self) -> Result<(u64, Arc<live_meeting::Ending>), CommandError> {
        let mut inner = self
            .0
            .lock()
            .map_err(|_| crate::meeting_words::STATE_UNREADABLE)?;
        // A question keeps nothing, so a live meeting does not wait for it:
        // it is stopped, and its thread is left to end on its own. Nor for a
        // meeting a crash left, or a pass: it is put off to the next launch,
        // and its thread, which may hold a model a moment more, is waited for
        // at a quit ([`Meetings::wait_until`]).
        if let Some(mut earlier) = inner
            .running
            .take_if(|r| r.question || r.recovery.is_some() || r.pass.is_some())
        {
            earlier.stop.store(true, Ordering::Relaxed);
            if earlier.recovery.is_some() || earlier.pass.is_some() {
                if let Some(thread) = earlier.thread.take() {
                    inner.keep_thread(thread);
                }
            }
        }
        let (job, _) = Self::begin_in(&mut inner)?;
        let ending = Arc::new(live_meeting::Ending::new());
        if let Some(running) = inner.running.as_mut() {
            running.live = Some(LiveRun {
                ending: Arc::clone(&ending),
                stopping: false,
                progress: None,
                committed: None,
                lines: Vec::new(),
                lines_open: false,
                lines_generation: None,
                notes: String::new(),
                recording: None,
                notes_generation: 0,
                #[cfg(test)]
                assembled: 0,
            });
        }
        Ok((job, ending))
    }

    /// Keep live meeting `job`'s committed words within reach, for
    /// [`Meetings::save_on_quit`], and start keeping its sound, with the
    /// call's when it has `others`: the recording it is to write, or `None`
    /// when this app keeps no sound ([`Meetings::use_recordings`]) or `job`
    /// is no longer the live meeting running. The notes written so far go
    /// beside it.
    fn live_ready(&self, job: u64, committed: Committed, others: bool) -> Option<Recording> {
        let root = {
            let mut inner = self.0.lock().ok()?;
            let root = inner.recordings.clone();
            let live = inner
                .running
                .as_mut()
                .filter(|r| r.job == job)
                .and_then(|r| r.live.as_mut())?;
            live.committed = Some(committed);
            root?
        };
        let streams: &[recording::Stream] = if others {
            &[recording::Stream::You, recording::Stream::Others]
        } else {
            &[recording::Stream::You]
        };
        // Started outside the lock: it makes a folder and syncs a file.
        let started = Recording::start(&root, unix_ms(), streams);
        let Ok(mut inner) = self.0.lock() else {
            discard_recording(&started);
            return None;
        };
        match inner
            .running
            .as_mut()
            .filter(|r| r.job == job)
            .and_then(|r| r.live.as_mut())
        {
            Some(live) => {
                live.recording = Some(started.clone());
                // Under the lock, so an edit made meanwhile, which writes
                // its own once it sees the recording, is never overwritten
                // by these older notes.
                if !live.notes.is_empty() {
                    started.write_notes(live.notes_generation, &live.notes);
                }
                Some(started)
            }
            // Discarded or ended meanwhile: nothing is to be kept.
            None => {
                drop(inner);
                discard_recording(&started);
                None
            }
        }
    }

    /// Keep live meetings' sound under `dir` from now on, while each runs.
    /// Called once, at launch: the moment it is called is this launch's.
    pub fn use_recordings(&self, dir: PathBuf) {
        if let Ok(mut inner) = self.0.lock() {
            inner.recordings = Some(dir);
            inner.launched_ms = unix_ms();
        }
    }

    /// Keep live meetings' sound after their pass, or stop keeping it, as
    /// History says; `None` when History could not say.
    pub fn set_keep_recordings(&self, choice: Option<bool>) {
        let mut inner = self.0.lock().unwrap_or_else(|p| p.into_inner());
        inner.keep_recordings = match choice {
            Some(true) => KeepRecordings::On,
            Some(false) => KeepRecordings::Off,
            None => KeepRecordings::Unknown,
        };
    }

    /// Whether a decision about a live meeting's sound must keep it: the
    /// person keeps recordings, or History could not say whether they do,
    /// so nothing that choice would have kept is let go of. A lock poisoned
    /// by a panic cannot say either, and keeps.
    pub(crate) fn keeps_recordings(&self) -> bool {
        self.0
            .lock()
            .map_or(true, |inner| inner.keep_recordings.keeps())
    }

    /// Keep live meeting `job`'s latest progress, for [`Meetings::running_live`].
    fn live_progressed(&self, job: u64, progress: LiveProgressEvent) {
        if let Ok(mut inner) = self.0.lock() {
            if let Some(live) = inner
                .running
                .as_mut()
                .filter(|r| r.job == job)
                .and_then(|r| r.live.as_mut())
            {
                live.progress = Some(progress);
            }
        }
    }

    /// The live meeting running, if any, for a page that opens while it
    /// records.
    fn running_live(&self) -> Option<RunningLiveView> {
        let inner = self.0.lock().ok()?;
        let running = inner.running.as_ref()?;
        let live = running.live.as_ref()?;
        Some(RunningLiveView {
            job: running.job,
            stopping: live.stopping,
            progress: live.progress.clone(),
            lines: live.lines.clone(),
            generation: live.lines_generation.unwrap_or_default(),
            notes: live.notes.clone(),
        })
    }

    /// Live meeting `job`'s committed lines, when the meeting pill's panel
    /// is open and they differ from the ones last sent, which they then
    /// become; `None` when they do not, the panel is collapsed, or `job` is
    /// not the live meeting running. Assembles nothing while the panel is
    /// collapsed or nothing new has been committed since the last time.
    fn live_lines(&self, job: u64) -> Option<LiveLinesEvent> {
        self.assemble_live_lines(Some(job), false)
    }

    /// The meeting pill's panel opened: from now on the live meeting's
    /// lines are sent as they change, and here are all of them so far,
    /// whether or not they changed since they were last sent. `None` when no
    /// live meeting runs or it has committed nothing yet.
    fn open_live_lines(&self) -> Option<LiveLinesEvent> {
        {
            let mut inner = self.0.lock().ok()?;
            inner.running.as_mut()?.live.as_mut()?.lines_open = true;
        }
        self.assemble_live_lines(None, true)
    }

    /// The meeting pill's panel collapsed: no lines are assembled or sent
    /// until it opens again.
    fn close_live_lines(&self) {
        if let Ok(mut inner) = self.0.lock() {
            if let Some(live) = inner.running.as_mut().and_then(|r| r.live.as_mut()) {
                live.lines_open = false;
            }
        }
    }

    /// The lines of the live meeting running, `job` when given, while the
    /// pill's panel is open: when they changed since last sent, or every
    /// time when `all`.
    fn assemble_live_lines(&self, job: Option<u64>, all: bool) -> Option<LiveLinesEvent> {
        let (job, committed, generation) = {
            let inner = self.0.lock().ok()?;
            let running = inner
                .running
                .as_ref()
                .filter(|r| job.is_none_or(|job| r.job == job))?;
            let live = running.live.as_ref()?;
            if !live.lines_open {
                return None;
            }
            let committed = live.committed.clone()?;
            // Read without assembling anything: the same number means the
            // same lines as last time.
            let generation = committed.generation();
            if !all && live.lines_generation == Some(generation) {
                return None;
            }
            (running.job, committed, generation)
        };
        // Outside the lock: the turns are assembled and tidied afresh from
        // everything committed.
        let lines = committed.meeting().map(live_lines).unwrap_or_default();
        let mut inner = self.0.lock().ok()?;
        let live = inner
            .running
            .as_mut()
            .filter(|r| r.job == job)?
            .live
            .as_mut()?;
        #[cfg(test)]
        {
            live.assembled += 1;
        }
        // Lines assembled meanwhile from more than these were sent already.
        if live.lines_generation.is_some_and(|sent| sent > generation) {
            return None;
        }
        live.lines_generation = Some(generation);
        if !all && live.lines == lines {
            return None;
        }
        live.lines.clone_from(&lines);
        Some(LiveLinesEvent {
            job,
            generation,
            lines,
        })
    }

    /// Keep `notes` as live meeting `job`'s My notes so far. Refused, with
    /// `false` and nothing written, when `job` is not the live meeting
    /// running.
    fn set_live_notes(&self, job: u64, notes: &str) -> bool {
        let recording = {
            let Ok(mut inner) = self.0.lock() else {
                return false;
            };
            match inner
                .running
                .as_mut()
                .filter(|r| r.job == job)
                .and_then(|r| r.live.as_mut())
            {
                Some(live) => {
                    notes.clone_into(&mut live.notes);
                    live.notes_generation += 1;
                    live.recording.clone().map(|r| (r, live.notes_generation))
                }
                None => return false,
            }
        };
        // Beside the sound too, outside the lock, so a crash keeps them. The
        // generation, taken under the lock, keeps a late write of older
        // notes from replacing newer ones.
        if let Some((recording, generation)) = recording {
            recording.write_notes(generation, notes);
        }
        true
    }

    /// End the live meeting running, if any, and keep what it heard.
    fn stop_live(&self) {
        if let Ok(mut inner) = self.0.lock() {
            if let Some(live) = inner.running.as_mut().and_then(|r| r.live.as_mut()) {
                live.stopping = true;
                live.ending.stop();
            }
        }
    }

    /// Start a summary of the current meeting, taken under the same lock, so
    /// a file finishing in between cannot change which meeting it is.
    fn begin_summary(&self) -> Result<(u64, Arc<AtomicBool>, MeetingView), CommandError> {
        let mut inner = self
            .0
            .lock()
            .map_err(|_| crate::meeting_words::STATE_UNREADABLE)?;
        inner.sync_speakers();
        let current = inner
            .current
            .clone()
            .ok_or_else(|| "There is no file on the Files page to summarise.".to_string())?;
        let (job, stop) = Self::begin_in(&mut inner)?;
        Self::mark_summary(&mut inner, current.library_id);
        Ok((job, stop, current))
    }

    /// Start summarising meeting `id` in the library: the Files page's
    /// meeting when it is that one, so a summary of it shows there too, and
    /// otherwise the meeting as the library keeps it. Refused, with nothing
    /// started, while a job runs or when the meeting is not there.
    fn begin_library_summary(
        &self,
        id: i64,
    ) -> Result<(u64, Arc<AtomicBool>, MeetingView), CommandError> {
        let library = self
            .0
            .lock()
            .map_err(|_| crate::meeting_words::STATE_UNREADABLE)?
            .library
            .clone();
        let kept = library
            .meeting(id)?
            .ok_or_else(|| CommandError::from(crate::meetings_words::GONE))?;
        let mut inner = self
            .0
            .lock()
            .map_err(|_| crate::meeting_words::STATE_UNREADABLE)?;
        inner.sync_speakers();
        let on_page = inner
            .current
            .clone()
            .filter(|current| current.library_id == Some(id));
        let (job, stop) = Self::begin_in(&mut inner)?;
        Self::mark_summary(&mut inner, Some(id));
        let view = on_page.unwrap_or_else(|| library_view(job, kept));
        Ok((job, stop, view))
    }

    /// Mark the job just begun as a summary of library meeting `library_id`.
    fn mark_summary(inner: &mut Inner, library_id: Option<i64>) {
        if let Some(id) = library_id {
            inner.summary_errors.remove(&id);
        }
        if let Some(running) = inner.running.as_mut() {
            running.summary = Some(SummaryRun {
                library_id,
                started: Instant::now(),
                destination: None,
                pace: None,
                progress: None,
            });
        }
    }

    /// Keep summary `job`'s latest progress, for [`Meetings::running_summary`].
    fn summary_progressed(&self, job: u64, progress: SummaryProgressEvent) {
        if let Ok(mut inner) = self.0.lock() {
            if let Some(summary) = inner
                .running
                .as_mut()
                .filter(|r| r.job == job)
                .and_then(|r| r.summary.as_mut())
            {
                summary.progress = Some(progress);
            }
        }
    }

    /// Keep where summary `job` sends the transcript, and how long a part can
    /// take, once its summariser is built. A page that opens later names what
    /// is running, not what the settings say by then.
    fn summary_built(&self, job: u64, destination: &str, pace: Option<&'static str>) {
        if let Ok(mut inner) = self.0.lock() {
            if let Some(summary) = inner
                .running
                .as_mut()
                .filter(|r| r.job == job)
                .and_then(|r| r.summary.as_mut())
            {
                summary.destination = Some(destination.to_string());
                summary.pace = pace;
            }
        }
    }

    /// The summary running, if any, for a page that opens while it works.
    fn running_summary(&self) -> Option<RunningSummaryView> {
        let inner = self.0.lock().ok()?;
        let running = inner.running.as_ref()?;
        let summary = running.summary.as_ref()?;
        Some(RunningSummaryView {
            job: running.job,
            library_id: summary.library_id,
            elapsed_ms: u64::try_from(summary.started.elapsed().as_millis()).unwrap_or(u64::MAX),
            stopping: running.stop.load(Ordering::Relaxed),
            destination: summary.destination.clone(),
            pace: summary.pace.map(str::to_string),
            progress: summary.progress.clone(),
        })
    }

    /// Why the last summary of library meeting `id` was refused, if it was.
    pub(crate) fn summary_error(&self, id: i64) -> Option<String> {
        self.0.lock().ok()?.summary_errors.get(&id).cloned()
    }

    /// Keep the thread doing job `job`, so quitting can wait for it.
    fn attach(&self, job: u64, thread: JoinHandle<()>) {
        if let Ok(mut inner) = self.0.lock() {
            if let Some(running) = inner.running.as_mut().filter(|r| r.job == job) {
                running.thread = Some(thread);
            }
        }
    }

    /// Mark job `job` as holding a borrowed model, or as no longer holding
    /// one. Refused, with `false`, once the job has been told to stop. Quitting
    /// and this take the same lock, so either quitting sees the job holding a
    /// model and waits for it, or the job sees the stop and borrows nothing.
    fn holding_model(&self, job: u64, holds: bool) -> bool {
        let Ok(mut inner) = self.0.lock() else {
            return false;
        };
        match inner.running.as_mut().filter(|r| r.job == job) {
            Some(running) if holds && running.stop.load(Ordering::Relaxed) => false,
            Some(running) => {
                running.holds_model = holds;
                true
            }
            None => false,
        }
    }

    /// Keep meetings in `library` from now on.
    pub fn use_library(&self, library: crate::library::Library) {
        if let Ok(mut inner) = self.0.lock() {
            inner.library = library;
        }
    }

    /// A file job has ended: forget it, and keep the meeting it made, if any,
    /// as the current one and in the library. Returns the meeting as kept.
    ///
    /// A live meeting's sound goes once the meeting is safe without it: held
    /// by a quit, or not made at all (discarded, or nothing kept). Kept in
    /// the library, it waits for its pass ([`Meetings::take_pass_due`]).
    /// When the library could not keep it, the sound stays, for the next
    /// launch to keep it from ([`Meetings::offer_recovered`]).
    fn end(&self, job: u64, made: Option<MeetingView>) -> Option<MeetingView> {
        // The sound of a live meeting about to be kept says so before the
        // keep, and where it was kept after it: both written outside the
        // lock, in that order around the keep, so a launch after a crash in
        // between finds the meeting instead of keeping it twice.
        let to_keep = made
            .as_ref()
            .and_then(|_| self.0.lock().ok())
            .filter(|inner| inner.held_on_quit != Some(job))
            .and_then(|inner| {
                inner
                    .running
                    .as_ref()
                    .filter(|r| r.job == job)
                    .and_then(|r| r.live.as_ref())
                    .and_then(|live| live.recording.clone())
            });
        if let Some(Err(error)) = to_keep.as_ref().map(|sound| sound.keeping(None)) {
            tracing::warn!(%error, "could not mark a live meeting's sound as being kept");
        }
        let mut recording = None;
        let kept = self.end_job(job, made, &mut recording);
        // Written even when the mark before failed: the id is what a launch
        // looks for first.
        if let (Some(sound), Some(id)) =
            (to_keep.as_ref(), kept.as_ref().and_then(|k| k.library_id))
        {
            if let Err(error) = sound.keeping(Some(id)) {
                tracing::warn!(%error, "could not write down where a live meeting was kept");
            }
        }
        if let Some((recording, after)) = recording {
            if settle_recording(&recording, after) {
                if let (Ok(mut inner), Some(dir)) = (self.0.lock(), recording.dir()) {
                    inner.pass_due = Some(dir.to_path_buf());
                }
            }
        }
        kept
    }

    /// The folder of the sound the live meeting that just ended left
    /// waiting for its pass, once: for the meeting's thread to start the
    /// pass ([`start_passes`]).
    pub(crate) fn take_pass_due(&self) -> Option<PathBuf> {
        self.0.lock().ok()?.pass_due.take()
    }

    /// [`Meetings::end`] under the lock: the live meeting's recording, if it
    /// had one, comes out in `recording` with what is to become of it. No
    /// file is written here.
    fn end_job(
        &self,
        job: u64,
        made: Option<MeetingView>,
        recording: &mut Option<(Recording, AfterMeeting)>,
    ) -> Option<MeetingView> {
        let mut inner = self.0.lock().ok()?;
        // A live meeting's notes, taken before the job is forgotten: kept
        // with the meeting, or gone with it when it made none.
        let live = inner
            .running
            .as_mut()
            .filter(|r| r.job == job)
            .and_then(|r| r.live.as_mut());
        let notes = live
            .as_ref()
            .map(|live| live.notes.clone())
            .unwrap_or_default();
        let taken = live.and_then(|live| live.recording.take());
        let held = inner.held_on_quit == Some(job);
        if let Some(taken) = taken {
            let after = match &made {
                // Marked so by the meeting for a Discard or nothing heard;
                // a panic or a failure leaves it to be rebuilt.
                None if taken.state() == recording::State::Discarded => AfterMeeting::Discarded,
                None => AfterMeeting::Leave,
                Some(_) if held => AfterMeeting::Held,
                // Until the library says it kept it, below.
                Some(_) => AfterMeeting::Leave,
            };
            *recording = Some((taken, after));
        }
        if inner.running.as_ref().is_some_and(|r| r.job == job) {
            inner.running = None;
        }
        let mut view = made?;
        let ended_ms = unix_ms();
        let origin = if view.live {
            macalla_core::meetings::Origin::Live
        } else {
            macalla_core::meetings::Origin::File {
                name: view.name.clone(),
            }
        };
        // The sound of a live meeting about to be kept.
        let sound = recording
            .as_ref()
            .filter(|(_, after)| *after == AfterMeeting::Leave)
            .map(|(sound, _)| sound.clone());
        let (started_ms, ended_ms) = match (sound.as_ref(), view.live, view.audio_ms) {
            // The start its sound was told, which a launch finds it by when
            // a crash comes between the keep and its id being written down,
            // and as long after it as was heard.
            (Some(sound), _, heard) => {
                let started = sound.started_ms();
                (started, heard.map_or(ended_ms, |heard| started + heard))
            }
            (None, true, Some(heard)) => (ended_ms.saturating_sub(heard), ended_ms),
            _ => (ended_ms, ended_ms),
        };
        // Held by a quit before it ended: the next launch keeps it.
        view.library_id = if inner.held_on_quit == Some(job) {
            None
        } else {
            inner.library.keep_noting(
                origin,
                started_ms,
                ended_ms,
                (&vtt_turns(&view), &view.voices),
                view.voices_lost,
            )
        };
        let notes_kept = match view.library_id.filter(|_| !notes.is_empty()) {
            Some(id) => inner.library.set_notes(id, &notes),
            None => true,
        };
        if let Some((sound, after)) = recording.as_mut() {
            if let (Some(id), true, AfterMeeting::Leave) = (view.library_id, notes_kept, *after) {
                *after = after_keeping(&inner.library, sound, id, inner.keep_recordings.keeps());
            }
        }
        inner.current = Some(view.clone());
        inner.translation = None;
        Some(view)
    }

    /// A summary job has ended. Its summary is kept only if the meeting it
    /// summarised is still the current one: not after a Clear, and not after
    /// another file. It goes onto that meeting as it is now, so a turn
    /// corrected while the summary ran keeps its correction, and the summary
    /// is marked out of date when the turns it read are not the turns kept.
    /// Returns the meeting as kept, when it was.
    fn end_summary(&self, job: u64, summarised: Option<MeetingView>) -> Option<MeetingView> {
        let mut inner = self.0.lock().ok()?;
        let library_id = inner
            .running
            .as_ref()
            .filter(|r| r.job == job)
            .and_then(|r| r.summary.as_ref())
            .and_then(|s| s.library_id);
        if inner.running.as_ref().is_some_and(|r| r.job == job) {
            inner.running = None;
        }
        let summarised = summarised?;
        // Notes edited while the summary ran leave it out of date: the notes
        // it was written from are compared with the library's now.
        let library = inner.library.clone();
        let notes_changed = summarised
            .library_id
            .zip(summarised.summary_parts.as_deref())
            .and_then(|(id, parts)| {
                let kept = library.meeting(id).ok().flatten()?;
                Some(macalla_core::meetings::summary_notes_out_of_date(
                    parts,
                    &kept.notes,
                ))
            })
            .unwrap_or(false);
        if let Some(current) = inner.current.as_mut().filter(|c| c.job == summarised.job) {
            current.summary_out_of_date = current.turns != summarised.turns;
            current.summary_notes_changed = notes_changed;
            current.summary = summarised.summary;
            current.summary_by = summarised.summary_by;
            current.revision += 1;
            let kept = current.clone();
            if let (Some(id), Some(parts)) = (kept.library_id, summarised.summary_parts.as_deref())
            {
                inner.library.keep_summary(id, parts);
            }
            return Some(kept);
        }
        // Not, or no longer, the Files page's meeting: the library keeps it.
        let id = library_id?;
        if let Some(parts) = summarised.summary_parts.as_deref() {
            inner.library.keep_summary(id, parts);
        }
        Some(summarised)
    }

    /// Correct turn `index` of meeting `job` by hand, and return the meeting
    /// as kept. The turn's words become `text`, its runs of whitespace, line
    /// breaks included, made single spaces as a WebVTT cue has them; its
    /// time and speaker stay. A summary already written is marked out of
    /// date. The same words again change nothing.
    ///
    /// Refused, with nothing changed: words that are all whitespace (an
    /// empty turn would drop out of a written WebVTT file and move every
    /// summary quote after it onto the wrong turn), a `job` that is not the
    /// current meeting, an `index` it has no turn for, and a turn whose words
    /// are no longer `before`, the words the Edit box opened on (the
    /// meeting was heard again, or changed, meanwhile, so `index` may now be
    /// another line). When the meeting is the one held from the last quit,
    /// its file is written again first, and a write that fails refuses the
    /// correction too.
    fn correct_turn(
        &self,
        job: u64,
        index: usize,
        before: &str,
        text: &str,
    ) -> Result<MeetingView, &'static str> {
        use crate::meeting_words as words;
        let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
        if text.is_empty() {
            return Err(words::EDIT_EMPTY);
        }
        let mut inner = self.0.lock().map_err(|_| words::STATE_UNREADABLE)?;
        // The library keeps who spoke; take its word before a correction
        // writes the turns back, so it never puts back an older speaker.
        inner.sync_speakers();
        let held = inner
            .held
            .as_ref()
            .filter(|held| held.job == job)
            .map(|held| (held.path.clone(), held.notes.clone()));
        let current = inner
            .current
            .as_mut()
            .filter(|c| c.job == job)
            .ok_or(words::EDIT_STALE)?;
        let turn = current.turns.get(index).ok_or(words::EDIT_NO_SUCH_TURN)?;
        if turn.text != before {
            return Err(words::EDIT_TURN_CHANGED);
        }
        if turn.text == text {
            return Ok(current.clone());
        }
        let mut edited = current.clone();
        edited.turns[index].text = text;
        edited.summary_out_of_date |= edited.summary.is_some();
        edited.revision += 1;
        if let Some((path, notes)) = held {
            rewrite_held(&path, &edited, notes.as_deref()).map_err(|error| {
                tracing::warn!(%error, "could not write a correction into the held live meeting");
                words::EDIT_HELD_NOT_WRITTEN
            })?;
        }
        *current = edited.clone();
        if let Some(id) = edited.library_id {
            // Only the words go to the library: who spoke is its to keep, and
            // a merge made on the Meetings page since this view was read
            // must never be written back over.
            inner
                .library
                .set_turn_text(id, index, &edited.turns[index].text);
        }
        Ok(edited)
    }

    /// [`Meetings::correct_turn`] as the turn reads now, for tests that
    /// correct a turn they did not show.
    #[cfg(test)]
    fn edit_turn(&self, job: u64, index: usize, text: &str) -> Result<MeetingView, &'static str> {
        let before = self
            .current()
            .filter(|c| c.job == job)
            .and_then(|c| c.turns.get(index).map(|t| t.text.clone()))
            .unwrap_or_default();
        self.correct_turn(job, index, &before, text)
    }

    /// A file job's thread has its outcome: end the job, then tell the page.
    /// In that order, so a job the page starts on hearing it is not refused as
    /// busy.
    fn finish(&self, job: u64, outcome: Result<MeetingView, String>, tell: impl FnOnce(Ending)) {
        match outcome {
            Ok(view) => {
                let kept = self.end(job, Some(view.clone()));
                tell(Ending::Transcript(kept.unwrap_or(view)));
            }
            Err(message) => {
                self.end(job, None);
                tell(Ending::Error(ErrorEvent { job, message }));
            }
        }
    }

    /// A summary job's thread has its outcome: end the job, then tell the
    /// page, as [`Meetings::finish`] does.
    fn finish_summary(
        &self,
        job: u64,
        outcome: Result<MeetingView, String>,
        tell: impl FnOnce(Ending),
    ) {
        match outcome {
            Ok(view) => {
                let kept = self.end_summary(job, Some(view.clone()));
                tell(Ending::Summary(kept.unwrap_or(view)));
            }
            Err(message) => {
                self.remember_summary_error(job, &message);
                self.end_summary(job, None);
                tell(Ending::Error(ErrorEvent { job, message }));
            }
        }
    }

    /// Keep why summary `job` of a library meeting was refused, for a page
    /// that opens after `meeting-error` was sent. A stop is the person's own
    /// doing, so it is not kept. Read before the job ends, while it still
    /// says which meeting it summarised.
    fn remember_summary_error(&self, job: u64, message: &str) {
        let Ok(mut inner) = self.0.lock() else {
            return;
        };
        let id = inner
            .running
            .as_ref()
            .filter(|r| r.job == job)
            .and_then(|r| r.summary.as_ref())
            .and_then(|s| s.library_id);
        if let Some(id) = id.filter(|_| message != SUMMARY_STOPPED) {
            inner.summary_errors.insert(id, message.to_string());
        }
    }

    /// Stop the job running, if any. A live meeting keeps nothing: this is
    /// its Discard, and what quitting does to it.
    fn stop(&self) {
        self.stop_matching(None);
    }

    /// [`Meetings::stop`], but only the job `job`, so a page stops what it
    /// started and never another job that took its place.
    fn stop_job(&self, job: u64) {
        self.stop_matching(Some(job));
    }

    fn stop_matching(&self, only: Option<u64>) {
        if let Ok(mut inner) = self.0.lock() {
            let Inner { running, batch, .. } = &mut *inner;
            if let Some(running) = running
                .as_mut()
                .filter(|r| only.is_none_or(|job| r.job == job))
            {
                running.stop.store(true, Ordering::Relaxed);
                if let Some(live) = running.live.as_mut() {
                    live.stopping = true;
                    live.ending.cancel();
                }
                if let Some(batch) = batch.as_mut().filter(|b| b.job == running.job) {
                    batch.stopping = true;
                }
            }
        }
    }

    /// Refuse, with the sentence [`Meetings::begin_in`] would give, while a
    /// job runs: asked before a batch takes its paths from [`ChosenFiles`], so
    /// a refusal does not use up a drop's trust. A job that starts in between
    /// is still refused by [`Meetings::begin_batch`].
    fn refuse_if_busy(&self) -> Result<(), CommandError> {
        let inner = self
            .0
            .lock()
            .map_err(|_| crate::meeting_words::STATE_UNREADABLE)?;
        match &inner.running {
            Some(running) if running.live.is_some() => Err(crate::meeting_words::LIVE_BUSY.into()),
            Some(running) if running.question => Err(crate::meetings_words::ASK_BUSY.into()),
            Some(running) if running.recovery.is_some() => {
                Err(crate::meeting_words::RECOVERY_BUSY.into())
            }
            Some(running) if running.pass.is_some() => Err(crate::meeting_words::PASS_BUSY.into()),
            Some(_) => Err(BUSY.into()),
            None => Ok(()),
        }
    }

    /// Start a batch of `names` if no job is running: its number and its stop
    /// flag. The batch replaces the last one's list.
    fn begin_batch(&self, names: Vec<String>) -> Result<(u64, Arc<AtomicBool>), CommandError> {
        let mut inner = self
            .0
            .lock()
            .map_err(|_| crate::meeting_words::STATE_UNREADABLE)?;
        let (job, stop) = Self::begin_in(&mut inner)?;
        inner.batch = Some(Batch::new(job, names));
        Ok((job, stop))
    }

    /// Keep the batch's rows as they are now, for [`Meetings::batch`], and
    /// return it as the page shows it. Its rows are kept whole, as the
    /// batch's thread has them; a Stop pressed since is kept too.
    fn batch_changed(&self, changed: &Batch) -> Option<BatchView> {
        let mut inner = self.0.lock().ok()?;
        let batch = inner.batch.as_mut().filter(|b| b.job == changed.job)?;
        batch.rows.clone_from(&changed.rows);
        Some(batch.view())
    }

    /// Batch `job` has ended: forget the job, and keep its rows, ended.
    fn end_batch(&self, job: u64) -> Option<BatchView> {
        let mut inner = self.0.lock().ok()?;
        if inner.running.as_ref().is_some_and(|r| r.job == job) {
            inner.running = None;
        }
        let batch = inner.batch.as_mut().filter(|b| b.job == job)?;
        batch.running = false;
        // Only a batch whose thread went wrong ends with a file unfinished.
        for row in &mut batch.rows {
            if matches!(
                row.state,
                RowState::Waiting | RowState::Opening | RowState::Hearing { .. }
            ) {
                row.state = RowState::Failed;
                row.why = Some(crate::meeting_words::BATCH_WENT_WRONG.to_string());
            }
        }
        Some(batch.view())
    }

    /// The last batch, running or ended, for a page that opens later.
    fn batch(&self) -> Option<BatchView> {
        let inner = self.0.lock().ok()?;
        inner.batch.as_ref().map(Batch::view)
    }

    /// Take an ended batch's list off the page. A running one stays.
    fn clear_batch(&self) {
        if let Ok(mut inner) = self.0.lock() {
            if inner.batch.as_ref().is_some_and(|b| !b.running) {
                inner.batch = None;
            }
        }
    }

    fn current(&self) -> Option<MeetingView> {
        let mut inner = self.0.lock().ok()?;
        inner.sync_speakers();
        inner.current.clone()
    }

    /// The kept meeting as writing it out needs it: [`Self::current`] with
    /// the person's notes as they are now. A meeting in the library has them
    /// there, where the person can edit them after it is kept. One offered
    /// back from a quit that is not in the library (it was kept in time, or
    /// keeping it failed) has the notes its held file carried. Both are read
    /// under one lock, so the notes are the ones of this meeting. Empty notes
    /// in the library are taken as never written, so the held ones are used:
    /// the rule [`keep_held`] already follows.
    fn current_for_export(&self) -> Option<MeetingView> {
        let mut inner = self.0.lock().ok()?;
        inner.sync_speakers();
        let mut view = inner.current.clone()?;
        let kept = view
            .library_id
            .and_then(|id| inner.library.meeting(id).ok().flatten())
            .map(|kept| kept.notes)
            .filter(|notes| !notes.is_empty());
        view.notes = kept
            .or_else(|| {
                inner
                    .held
                    .as_ref()
                    .filter(|held| held.job == view.job)
                    .and_then(|held| held.notes.clone())
            })
            .unwrap_or_default();
        Some(view)
    }

    /// What the person typed in My notes for library meeting `id`, as the
    /// library keeps it; empty when the meeting is not in the library.
    fn notes_of(&self, id: Option<i64>) -> String {
        let Some(id) = id else {
            return String::new();
        };
        let Ok(inner) = self.0.lock() else {
            return String::new();
        };
        match inner.library.meeting(id) {
            Ok(Some(kept)) => kept.notes,
            _ => String::new(),
        }
    }

    /// The notes of library meeting `id` were kept. When it is the Files
    /// page's meeting, and its summary was written from other notes, the
    /// summary is marked out of date, as a corrected turn marks it, and the mark
    /// goes again when the notes are put back. The
    /// Meetings page works this out from the library each time it reads.
    pub(crate) fn notes_changed(&self, id: i64) {
        let Ok(mut inner) = self.0.lock() else {
            return;
        };
        let library = inner.library.clone();
        let Some(current) = inner
            .current
            .as_mut()
            .filter(|c| c.library_id == Some(id) && c.summary.is_some())
        else {
            return;
        };
        let Ok(Some(kept)) = library.meeting(id) else {
            return;
        };
        let stale = kept.summary.as_deref().is_some_and(|parts| {
            macalla_core::meetings::summary_notes_out_of_date(parts, &kept.notes)
        });
        if current.summary_notes_changed != stale {
            current.summary_notes_changed = stale;
            current.revision += 1;
        }
    }

    /// An action item's owner of library meeting `id` was changed by hand:
    /// when it is the Files page's meeting, its summary takes the owners the
    /// library keeps, so Save as Markdown writes the corrected one.
    /// Only owners are taken, and only into a summary whose parts and action
    /// items line up with the kept one's, each with the same text and quote;
    /// anything else is left as it is.
    pub(crate) fn owners_changed(&self, id: i64) {
        let Ok(mut inner) = self.0.lock() else {
            return;
        };
        let library = inner.library.clone();
        let Some(current) = inner
            .current
            .as_mut()
            .filter(|c| c.library_id == Some(id) && c.summary.is_some())
        else {
            return;
        };
        let Ok(Some(kept)) = library.meeting(id) else {
            return;
        };
        let (Some(shown), Some(kept)) = (current.summary.as_mut(), kept.summary) else {
            return;
        };
        if shown.len() != kept.len() {
            return;
        }
        let mut changed = false;
        for (part, kept) in shown.iter_mut().zip(&kept) {
            let kept_items = kept.lists.as_ref().map_or(&[][..], |l| &l.action_items[..]);
            let same = kept_items.len() == part.action_items.len()
                && part
                    .action_items
                    .iter()
                    .zip(kept_items)
                    .all(|(shown, kept)| shown.text == kept.text && shown.quote == kept.quote);
            if !same {
                continue;
            }
            for (item, kept) in part.action_items.iter_mut().zip(kept_items) {
                if item.owner != kept.owner {
                    item.owner = kept.owner.clone();
                    changed = true;
                }
            }
        }
        if changed {
            current.revision += 1;
        }
    }

    fn clear(&self) {
        if let Ok(mut inner) = self.0.lock() {
            inner.current = None;
            inner.translation = None;
        }
    }

    /// Stop the job running, if any, without waiting. Called first, as the
    /// app exits, before every wait the quit sequence bounds by one shared
    /// deadline ([`Meetings::wait_until`]), so a job starts winding down
    /// before anything waits for it.
    ///
    /// A live meeting is stopped, not discarded: it finishes and keeps what
    /// it heard, for [`Meetings::save_on_quit`] to hold for the next launch.
    pub fn stop_now(&self) {
        let Ok(mut inner) = self.0.lock() else {
            return;
        };
        inner.quitting = true;
        let Some(running) = inner.running.as_mut() else {
            return;
        };
        running.stop.store(true, Ordering::Relaxed);
        let Some(live) = running.live.as_mut() else {
            return;
        };
        live.stopping = true;
        live.ending.stop();
        let job = running.job;
        inner.quit_live = Some(job);
    }

    /// After quitting has waited for the jobs ([`Meetings::wait_until`]),
    /// write the live meeting that was recording, if there was one, into
    /// `dir` for the next launch to offer back ([`Meetings::offer_held`]).
    /// A meeting that finished in time is saved whole. One that did not is
    /// saved as far as it had committed, marked as missing its last part.
    /// Returns where it went.
    ///
    /// Only text, never audio. And it is not kept in the sense History
    /// keeps things: it is held until the person, at the next launch,
    /// copies it, saves it or clears it, and then it goes. A quit is not
    /// the person deciding to throw the meeting away. One cut short is kept
    /// in the library when it is offered, and its file goes only once it is.
    ///
    /// A meeting cut short is written with the lock held, and marked as
    /// held ([`Inner::held_on_quit`]) before it is let go, so a meeting
    /// thread that ends it after all, before the app exits, waits and then
    /// keeps nothing ([`Meetings::end`]): the held file is kept at the next
    /// launch, and only once.
    fn save_on_quit(&self, dir: &Path) -> Option<PathBuf> {
        let mut inner = self.0.lock().ok()?;
        let job = inner.quit_live.take()?;
        let mut recording = None;
        let (turns, last_part_missing, ended_early, notes) = {
            match inner.running.as_ref().filter(|r| r.job == job) {
                Some(running) => {
                    let live = running.live.as_ref()?;
                    let committed = live.committed.as_ref()?;
                    let notes = Some(live.notes.clone()).filter(|n| !n.is_empty());
                    recording.clone_from(&live.recording);
                    (committed.meeting()?.turns, true, None, notes)
                }
                // Finished in time: its notes were kept with it in the
                // library as it ended. The file carries them too, since
                // the next launch offers it with no link to that row, and
                // an export of it would otherwise leave them out.
                None => {
                    let view = inner.current.as_ref().filter(|v| v.job == job)?;
                    let notes = view
                        .library_id
                        .and_then(|id| inner.library.meeting(id).ok().flatten())
                        .map(|kept| kept.notes)
                        .filter(|notes| !notes.is_empty());
                    (vtt_turns(view), false, view.ended_early.clone(), notes)
                }
            }
        };
        let held = Held {
            turns: &turns,
            last_part_missing,
            ended_early: ended_early.as_deref(),
            notes: notes.as_deref(),
        };
        match hold_for_next_launch(dir, &held, unix_ms()) {
            Ok(path) => {
                if last_part_missing {
                    inner.held_on_quit = Some(job);
                }
                tracing::info!(
                    last_part_missing,
                    "held the live meeting for the next launch"
                );
                drop(inner);
                // Its words are held, so the next launch never hears its
                // sound again. Not before: a quit whose file could not be
                // written leaves the sound for the next launch to keep.
                if let Some(recording) = recording {
                    settle_recording(&recording, AfterMeeting::Held);
                }
                Some(path)
            }
            Err(error) => {
                tracing::warn!(%error, "could not hold the live meeting for the next launch");
                None
            }
        }
    }

    /// The Files page's part of quitting, after [`Meetings::stop_now`]:
    /// wait until `deadline` for a job holding a model
    /// ([`Meetings::wait_until`]), then hold a live meeting that was
    /// recording for the next launch, in `dir` when the app has one
    /// ([`Meetings::save_on_quit`]). Logs how long a live meeting's finish
    /// took, and whether it made the deadline: one that did not can still
    /// be freeing its model as the process exits. Returns whether the wait
    /// finished in time.
    pub fn finish_for_quit(&self, deadline: Instant, dir: Option<&Path>) -> bool {
        let started = Instant::now();
        let finished = self.wait_until(deadline);
        let finish_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
        let live = self.0.lock().is_ok_and(|inner| inner.quit_live.is_some());
        let held = dir.and_then(|dir| self.save_on_quit(dir));
        if live {
            tracing::info!(
                finish_ms,
                finished,
                held = held.is_some(),
                "quit: a live meeting was recording"
            );
        }
        finished
    }

    /// At launch, offer back the oldest live meeting a quit held
    /// ([`Meetings::save_on_quit`]) as the current meeting, with a sentence
    /// saying why it is there, and why it stopped early if it did. Any
    /// others wait, each for a later launch, one at a time. A write a quit
    /// left unfinished (`*.partial`) is removed. Nothing to offer, or a file
    /// that will not read, leaves the page as it was; an unreadable one is
    /// logged and left where it is.
    ///
    /// A meeting a quit cut short never reached the library as it ended
    /// ([`Meetings::end`]), so it is kept there now, with its notes, ending
    /// when the quit held it: the time in its file's name. That time is how
    /// it is found again, so a file offered once more after another quit
    /// is not kept twice, and notes written in the library since are not
    /// overwritten. A meeting that finished in time was kept as it ended,
    /// and is not kept again.
    pub fn offer_held(&self, dir: &Path) {
        remove_unfinished_writes(dir);
        let Some(HeldFile {
            at_ms,
            path,
            last_part_missing,
        }) = held_files(dir).into_iter().next()
        else {
            return;
        };
        let text = std::fs::read_to_string(&path).ok();
        let ended_early = text.as_deref().and_then(ended_early_note);
        let notes = text.as_deref().and_then(held_notes);
        let meeting = match meeting::open_file(&path) {
            Ok(MeetingFile::Transcript(meeting)) => meeting,
            Ok(MeetingFile::Recording) => return,
            Err(error) => {
                tracing::warn!(%error, "the live meeting held at the last quit could not be read");
                return;
            }
        };
        let Ok(mut inner) = self.0.lock() else {
            return;
        };
        if inner.current.is_some() {
            return;
        }
        inner.next_job += 1;
        let job = inner.next_job;
        let mut view = live_view(job, meeting);
        view.held = Some(crate::meeting_words::HELD_FROM_QUIT.to_string());
        view.cut_short = last_part_missing;
        view.ended_early = if last_part_missing {
            Some(crate::meeting_words::LAST_PART_MISSING.to_string())
        } else {
            ended_early
        };
        let (library_id, in_library) = if last_part_missing {
            keep_held(&inner.library, at_ms, &view, notes.as_deref())
        } else {
            (None, true)
        };
        view.library_id = library_id;
        inner.current = Some(view);
        inner.held = Some(Offered {
            job,
            path,
            notes,
            in_library,
            library_id,
        });
    }

    /// Start keeping, at launch, the live meetings a crash left
    /// ([`Meetings::offer_recovered`]), if no job is running: its number and
    /// its stop flag. Other work is refused meanwhile with its own sentence,
    /// and a live meeting stops it ([`Meetings::begin_live`]).
    pub(crate) fn begin_recovery(&self) -> Result<(u64, Arc<AtomicBool>), CommandError> {
        let mut inner = self
            .0
            .lock()
            .map_err(|_| crate::meeting_words::STATE_UNREADABLE)?;
        let (job, stop) = Self::begin_in(&mut inner)?;
        if let Some(running) = inner.running.as_mut() {
            running.recovery = Some(RecoveryRun::default());
        }
        Ok((job, stop))
    }

    /// The meeting a crash left being rebuilt now, if one is, for a Files
    /// page that opens meanwhile.
    pub(crate) fn running_recovery(&self) -> Option<RecoveryView> {
        let inner = self.0.lock().ok()?;
        let running = inner.running.as_ref()?;
        let recovery = running.recovery.as_ref()?;
        Some(RecoveryView {
            job: running.job,
            name: crate::meeting_words::RECOVERING,
            done: recovery.done,
            of: recovery.of,
        })
    }

    fn recovery_hearing(&self, job: u64, dir: Option<PathBuf>) {
        if let Ok(mut inner) = self.0.lock() {
            if let Some(recovery) = inner
                .running
                .as_mut()
                .filter(|r| r.job == job)
                .and_then(|r| r.recovery.as_mut())
            {
                recovery.hearing = dir;
            }
        }
    }

    fn recovery_progressed(&self, job: u64, done: u64, of: u64) {
        if let Ok(mut inner) = self.0.lock() {
            if let Some(recovery) = inner
                .running
                .as_mut()
                .filter(|r| r.job == job)
                .and_then(|r| r.recovery.as_mut())
            {
                recovery.done = done;
                recovery.of = of;
            }
        }
    }

    /// The meetings a crash left that three launches could not rebuild, for
    /// the Files page to say until when their sound stays, and to offer to
    /// delete it now.
    pub(crate) fn unrecovered(&self) -> Vec<UnrecoveredView> {
        let Some((root, hearing)) = self.0.lock().ok().and_then(|inner| {
            let hearing = inner
                .running
                .as_ref()
                .and_then(|r| r.recovery.as_ref())
                .and_then(|r| r.hearing.clone());
            Some((inner.recordings.clone()?, hearing))
        }) else {
            return Vec::new();
        };
        let now = unix_ms();
        recording::unfinished(&root)
            .iter()
            // The one being heard has counted its try already: it is not
            // given up, it is being tried.
            .filter(|u| hearing.as_deref() != Some(u.dir()))
            .filter(|u| given_up(u) && !expired(u, now))
            .filter_map(|u| {
                Some(UnrecoveredView {
                    id: u.dir().file_name()?.to_str()?.to_string(),
                    started_ms: u.started_ms(),
                    deletes_on_ms: u.first_failed_ms()? + RECOVERY_KEPT_FOR_MS,
                    sentence: crate::meeting_words::UNRECOVERED,
                    delete: crate::meeting_words::DELETE_UNRECOVERED,
                })
            })
            .collect()
    }

    /// Delete the sound of [`Meetings::unrecovered`]'s meeting `id` now, as
    /// the person asked. Only an id that list gives is taken, so the page
    /// can name no other folder. Says whether it went.
    pub(crate) fn delete_unrecovered(&self, id: &str) -> bool {
        let Some(root) = self.0.lock().ok().and_then(|i| i.recordings.clone()) else {
            return false;
        };
        let shown = self.unrecovered();
        if !shown.iter().any(|u| u.id == id) {
            return false;
        }
        let Some(mut unfinished) = recording::unfinished(&root)
            .into_iter()
            .find(|u| u.dir().file_name().and_then(|n| n.to_str()) == Some(id))
        else {
            return false;
        };
        let_go(&mut unfinished, recording::State::Discarded);
        !unfinished.dir().exists()
    }

    /// Start hearing kept meetings' sound again if no job is running
    /// ([`Meetings::run_passes`]): its number and its stop flag. Other work
    /// is refused meanwhile with its own sentence; a live meeting puts it
    /// off instead. Refused once the app is quitting.
    fn begin_pass(&self) -> Result<(u64, Arc<AtomicBool>), CommandError> {
        let mut inner = self
            .0
            .lock()
            .map_err(|_| crate::meeting_words::STATE_UNREADABLE)?;
        if inner.quitting {
            return Err(crate::meeting_words::PASS_BUSY.into());
        }
        let (job, stop) = Self::begin_in(&mut inner)?;
        if let Some(running) = inner.running.as_mut() {
            running.pass = Some(PassRun::default());
        }
        Ok((job, stop))
    }

    /// The folders pass job `job` will hear, so they are neither offered
    /// for deleting nor expired while it runs.
    fn pass_due(&self, job: u64, due: Vec<PathBuf>) {
        if let Ok(mut inner) = self.0.lock() {
            if let Some(pass) = inner
                .running
                .as_mut()
                .filter(|r| r.job == job)
                .and_then(|r| r.pass.as_mut())
            {
                pass.due = due;
            }
        }
    }

    /// The folders a running pass job is to hear, or is hearing.
    fn passing(&self) -> Vec<PathBuf> {
        self.0
            .lock()
            .ok()
            .and_then(|inner| Some(inner.running.as_ref()?.pass.as_ref()?.due.clone()))
            .unwrap_or_default()
    }

    /// Delete the sound of every kept meeting whose time is up
    /// ([`macalla_core::meetings::recording_fate`], with the person's choice
    /// to keep recordings as it is now), but one a running pass is to hear:
    /// one waiting for its pass past its week, one kept after its pass once
    /// recordings are no longer kept, and one whose meeting was erased for
    /// good ([`Meetings::let_go_of_erased`]). Run at every pass job, and
    /// once an hour while the app runs ([`start_pass_expiry`]), so sound
    /// never outlives its date by more than an hour however long the app
    /// stays open. Returns how many went.
    pub(crate) fn expire_pass_audio(&self) -> usize {
        use macalla_core::meetings::{recording_fate, PassState, RecordingFate};
        let Some(root) = self.0.lock().ok().and_then(|i| i.recordings.clone()) else {
            return 0;
        };
        let keep = self.keeps_recordings();
        let now = unix_ms();
        let mut gone = 0;
        for mut waiting in recording::awaiting_pass(&root) {
            if recording_fate(pass_state(&waiting), keep, now) == RecordingFate::DeleteAudio
                && self.let_go_unless_passing(&mut waiting)
            {
                tracing::info!(
                    "deleted a meeting's sound a week after it began waiting for its pass"
                );
                gone += 1;
            }
        }
        for mut kept in recording::stored(&root) {
            if recording_fate(PassState::Done, keep, now) == RecordingFate::DeleteAudio
                && self.let_go_unless_passing(&mut kept)
            {
                tracing::info!("deleted a meeting's kept sound: recordings are no longer kept");
                gone += 1;
            }
        }
        gone + self.let_go_of_erased()
    }

    /// Delete the sound, waiting for its pass or kept after it, of every
    /// meeting the library has erased for good: deleted from the Trash, the
    /// Trash emptied, or its time there up. A meeting in the Trash keeps its
    /// sound, so a restore keeps it too; one the library cannot answer for
    /// is left for the next check. Never one a running pass is to hear,
    /// which the next check takes. A delete that fails is finished by the
    /// next launch's sweep, as the sound is marked first
    /// ([`Meetings::let_go_unless_passing`]). Returns how many went.
    pub(crate) fn let_go_of_erased(&self) -> usize {
        let Some((root, library)) = self
            .0
            .lock()
            .ok()
            .and_then(|i| Some((i.recordings.clone()?, i.library.clone())))
        else {
            return 0;
        };
        let mut gone = 0;
        for mut found in recording::awaiting_pass(&root)
            .into_iter()
            .chain(recording::stored(&root))
        {
            let erased = where_kept(&library, &found) == WhereKept::Erased;
            if erased && self.let_go_unless_passing(&mut found) {
                tracing::info!("deleted the sound of a meeting erased for good");
                gone += 1;
            }
        }
        gone
    }

    /// Mark `waiting` as finished and remove it, unless a running pass is
    /// to hear it. The check and the mark are made under one hold of this
    /// page's lock, the lock a pass registers what it will hear under
    /// ([`Meetings::pass_due`]): either the pass registers first and this
    /// lets it be, or this marks it first and the pass's run is refused
    /// ([`recording::Unfinished::begin_attempt`]). Says whether it went.
    fn let_go_unless_passing(&self, waiting: &mut recording::Unfinished) -> bool {
        {
            let Ok(inner) = self.0.lock() else {
                return false;
            };
            let passing = inner
                .running
                .as_ref()
                .and_then(|r| r.pass.as_ref())
                .is_some_and(|p| p.due.iter().any(|dir| dir == waiting.dir()));
            if passing {
                return false;
            }
            // Unmarked, it is still waiting: deleted now, a delete that
            // stopped partway would leave it to be heard again. Left whole,
            // the next expiry, delete or sweep tries again.
            if let Err(error) = waiting.mark(recording::State::Kept) {
                tracing::warn!(%error, "could not mark a live meeting's sound as finished; kept");
                return false;
            }
        }
        if let Err(error) = waiting.delete() {
            tracing::warn!(%error, "could not remove a live meeting's sound yet");
        }
        true
    }

    /// The recordings a pass job would hear: every one waiting, or `only`
    /// the one in that folder, whose fate is to run or retry. Expires first,
    /// for every recording waiting, `only` or not.
    fn due_passes(&self, only: Option<&Path>) -> Vec<recording::Unfinished> {
        use macalla_core::meetings::{recording_fate, RecordingFate};
        self.expire_pass_audio();
        let Some(root) = self.0.lock().ok().and_then(|i| i.recordings.clone()) else {
            return Vec::new();
        };
        let keep = self.keeps_recordings();
        let library = self.0.lock().ok().map(|i| i.library.clone());
        let now = unix_ms();
        recording::awaiting_pass(&root)
            .into_iter()
            .filter(|waiting| only.is_none_or(|only| waiting.dir() == only))
            // Kept for a restore, with nothing to hear it for meanwhile: no
            // engine is borrowed for it.
            .filter(|waiting| {
                !keep
                    || library
                        .as_ref()
                        .is_none_or(|l| where_kept(l, waiting) != WhereKept::InTrash)
            })
            .filter(|waiting| {
                matches!(
                    recording_fate(pass_state(waiting), keep, now),
                    RecordingFate::RunPass | RecordingFate::RetryPass
                )
            })
            .collect()
    }

    /// Run `work` on a thread named `name` that quitting waits for
    /// ([`Meetings::wait_until`]), unless the app is quitting, when nothing
    /// starts. The check, the start and the keeping are made under one hold
    /// of this page's lock, the one [`Meetings::stop_now`] marks quitting
    /// under, so a thread that starts is always waited for. The new thread
    /// only waits for the lock if it asks for it first; this never waits for
    /// the thread. Says whether it started.
    fn spawn_kept(&self, name: &str, work: impl FnOnce() + Send + 'static) -> bool {
        let Ok(mut inner) = self.0.lock() else {
            return false;
        };
        if inner.quitting {
            return false;
        }
        match std::thread::Builder::new().name(name.into()).spawn(work) {
            Ok(thread) => {
                inner.keep_thread(thread);
                true
            }
            Err(error) => {
                tracing::warn!(%error, "could not start a thread for a meeting's pass");
                false
            }
        }
    }

    /// Note that the pass of each of `left` did not run in this launch (it
    /// could not start, or was put off), so its meeting's page says its
    /// sound waits ([`Meetings::pass_failed`]).
    fn refuse_passes(&self, left: &[recording::Unfinished]) {
        if let Ok(mut inner) = self.0.lock() {
            for waiting in left {
                if !inner.refused_passes.iter().any(|d| d == waiting.dir()) {
                    inner.refused_passes.push(waiting.dir().to_path_buf());
                }
            }
        }
    }

    /// Whether the app is quitting ([`Meetings::stop_now`]).
    fn is_quitting(&self) -> bool {
        self.0.lock().map_or(true, |inner| inner.quitting)
    }

    /// The pass job, as the app runs it ([`start_passes`]): when anything
    /// is due ([`Meetings::due_passes`], which expires first), borrow an
    /// engine from `lend`, which may wait, and only then take the job slot
    /// ([`Meetings::begin_pass`]), so other work is not refused while
    /// nothing is being heard; run it ([`Meetings::run_passes`]) and end the
    /// job. `None` when nothing was due, no engine came, or the slot was
    /// taken (the sound then waits for the next launch).
    pub(crate) fn pass_when_lent(
        &self,
        only: Option<&Path>,
        lend: &dyn Fn() -> Option<MeetingTools>,
    ) -> Option<PassesRun> {
        // Nothing is borrowed while the process exits.
        if self.is_quitting() {
            return None;
        }
        let due = self.due_passes(only);
        if due.is_empty() {
            return None;
        }
        let refused = |why: &str| {
            tracing::info!(why, "a meeting's pass could not start; its sound waits");
            self.refuse_passes(&due);
        };
        let Some(tools) = lend() else {
            refused("no engine to hear it");
            return None;
        };
        let Ok((job, stop)) = self.begin_pass() else {
            refused("another job runs");
            return None;
        };
        let hold = |holds: bool| self.holding_model(job, holds);
        let lent = || Some(tools.clone());
        let run = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            self.run_passes(job, only, &lent, &hold, &stop)
        }))
        .unwrap_or_else(|_| {
            tracing::warn!("hearing a meeting again went wrong");
            PassesRun::default()
        });
        self.end(job, None);
        // A choice changed while it ran: what the check then skipped,
        // because this pass was to hear it, is decided now.
        self.expire_pass_audio();
        Some(run)
    }

    /// As job `job` ([`Meetings::begin_pass`]): hear again the sound of
    /// every kept meeting waiting for its pass, or `only` the one in that
    /// folder (the meeting just finished), with the engine `lend` gives,
    /// and put each pass's turns in place of the live ones. `hold` is asked
    /// before the engine is used, so a quit waits for it; `stop` ends it.
    ///
    /// - **One rule** decides each recording's fate first
    ///   ([`macalla_core::meetings::recording_fate`]): run or retry it,
    ///   delete its sound (a week after it began waiting or first failed,
    ///   for every recording waiting, `only` or not), or leave it.
    /// - **The person's edits win.** The pass's turns go in, in one write,
    ///   only while the meeting's transcript mark is still the one written
    ///   beside the sound at its Finish
    ///   ([`macalla_core::meetings::transcript_mark`]), checked under the
    ///   library's lock and this page's, so an edit made before or while
    ///   the pass ran keeps the person's turns. A pass done either way lets
    ///   the sound go.
    /// - **A stopped or failed run changes nothing saved.** A stop (a live
    ///   meeting started, or a quit) puts it off, uncounted. A failure is
    ///   counted as the run began, and the sound stays for a later launch.
    ///   A recording changed on disk since it was listed is not run
    ///   ([`recording::Unfinished::begin_attempt`]).
    /// - A pass that heard nothing leaves the live turns: words are never
    ///   replaced with none.
    /// - **A separator that fails is a failed run.** On a meeting with no
    ///   voices its first such run puts the pass's words in, saying the
    ///   voices were lost, and the sound waits for a later run that may tell
    ///   them apart; on one with voices nothing is written. A last run (the
    ///   launches used up, or a separator that cannot open) ends the pass:
    ///   the sound goes, or is stored with the meeting while recordings are
    ///   kept.
    pub(crate) fn run_passes(
        &self,
        job: u64,
        only: Option<&Path>,
        lend: &dyn Fn() -> Option<MeetingTools>,
        hold: &dyn Fn(bool) -> bool,
        stop: &AtomicBool,
    ) -> PassesRun {
        let mut run = PassesRun::default();
        let Some(library) = self.0.lock().ok().map(|inner| inner.library.clone()) else {
            return run;
        };
        let mut due = self.due_passes(only);
        self.pass_due(job, due.iter().map(|w| w.dir().to_path_buf()).collect());
        if due.is_empty() {
            return run;
        }
        let Some(tools) = lend() else {
            tracing::info!(
                "no engine to hear a meeting again; its sound waits for the next launch"
            );
            self.refuse_passes(&due);
            return run;
        };
        if !hold(true) {
            self.refuse_passes(&due);
            return run;
        }
        // From here on, what a stop or a put-off run leaves unheard.
        let mut left_from = None;
        for (at, waiting) in due.iter_mut().enumerate() {
            if stop.load(Ordering::Relaxed) {
                left_from = Some(at);
                break;
            }
            let passed = self.pass_one(&tools, &library, waiting, stop);
            match passed {
                Passed::Applied(id, current) => {
                    run.changed.push(id);
                    if let Some(current) = current {
                        run.current = Some(*current);
                    }
                }
                Passed::Settled => {}
                Passed::PutOff => {
                    left_from = Some(at);
                    break;
                }
            }
        }
        hold(false);
        if let Some(at) = left_from {
            self.refuse_passes(&due[at..]);
        }
        run
    }

    /// One recording's pass; see [`Meetings::run_passes`].
    fn pass_one(
        &self,
        tools: &MeetingTools,
        library: &crate::library::Library,
        waiting: &mut recording::Unfinished,
        stop: &AtomicBool,
    ) -> Passed {
        use crate::library::PassApplied;
        use macalla_core::meetings::transcript_mark;
        let keep = self.keeps_recordings();
        let (Some(id), Some(baseline)) = (waiting.library_id(), waiting.baseline()) else {
            let_go(waiting, recording::State::Kept);
            return Passed::Settled;
        };
        match library.meeting(id) {
            Ok(Some(kept)) if transcript_mark(&kept) == baseline => {}
            // Changed since its Finish: nothing a pass gives would go in,
            // so its pass is done.
            Ok(Some(_)) => {
                pass_done(waiting, keep);
                return Passed::Settled;
            }
            // In the Trash, with recordings kept: left as it is, so a
            // restore brings back its sound and its pass.
            Ok(None) if keep && where_kept(library, waiting) != WhereKept::Erased => {
                return Passed::Settled
            }
            // Erased, or in the Trash: nothing a pass gives would go in.
            Ok(None) => {
                let_go(waiting, recording::State::Kept);
                return Passed::Settled;
            }
            // The library cannot say now: left as it is, for a later launch.
            Err(_) => return Passed::Settled,
        }
        if let Err(error) = waiting.begin_attempt(unix_ms()) {
            // Uncounted, a run could fail at every launch for ever.
            tracing::warn!(%error, "could not count a run of a meeting's pass; not run");
            return Passed::Settled;
        }
        let heard = match meeting::transcribe_streams(tools, waiting, &mut |_| {}, stop) {
            Ok(heard) => heard,
            Err(macalla_session::Error::Stopped) => {
                if let Err(error) = waiting.undo_attempt() {
                    tracing::warn!(%error, "a put-off run of a meeting's pass still counts");
                }
                return Passed::PutOff;
            }
            Err(macalla_session::Error::NothingHeard) => {
                tracing::info!("a meeting's pass heard nothing; its live turns stand");
                pass_done(waiting, keep);
                return Passed::Settled;
            }
            Err(error) => {
                tracing::warn!(
                    %error,
                    runs = waiting.attempts(),
                    "a meeting's pass failed; its sound is kept for a later launch"
                );
                return Passed::Settled;
            }
        };
        // A recording let go of while it was heard (its folder removed reads
        // as silence, so as a shorter meeting) keeps nothing it gave.
        if !waiting.unchanged_on_disk() {
            tracing::info!(
                "a meeting's sound was let go of while it was heard again; nothing kept"
            );
            return Passed::Settled;
        }
        // A pass whose separator failed is a failed run: its sound waits for
        // a later launch to try again, within the same launches and week,
        // unless this is its last run (the launches are up, or the separator
        // could not open, which trying again will not mend). On a meeting
        // with no voices the first such run puts its words in, saying the
        // voices were lost, and the sound waits under the meeting's new mark,
        // so an edit made since is still seen; later failed runs write
        // nothing. A meeting with voices keeps its live turns and voices. A
        // week that runs out first lets the sound go unheard. Should the app
        // stop, or the manifest fail to write, between the words going in
        // and the new mark being written beside the sound, the next run sees
        // the meeting as changed and the pass ends: no words are lost, only
        // the later tries at its voices. Each such run that leaves the sound
        // waiting is noted beside it, so the meeting's page says the voices
        // will be tried again rather than that the pass failed.
        let separator_failed =
            heard.separation_dropped.map(VoicesLost::from) == Some(VoicesLost::Failed);
        let last_run = waiting.attempts() > macalla_core::meetings::PASS_RETRIES
            || heard.separation_dropped
                == Some(macalla_session::live_meeting::SeparationDropped::FailedBeforeAnyVoice);
        let (applied, current) = if separator_failed && waiting.pass_words_kept() {
            // Its words went in on an earlier run: nothing more to write.
            match library.meeting(id) {
                Ok(Some(_)) => (PassApplied::LiveVoicesKept, None),
                Ok(None) => (PassApplied::Gone, None),
                Err(_) => (PassApplied::Failed, None),
            }
        } else {
            self.apply_pass(id, baseline, &heard)
        };
        if applied == PassApplied::Failed {
            // Counted, so the launches and the week hold for it.
            return Passed::Settled;
        }
        if separator_failed && !last_run {
            if matches!(
                applied,
                PassApplied::Applied(_) | PassApplied::LiveVoicesKept
            ) {
                if let Err(error) = waiting.note_separator_failed() {
                    tracing::warn!(%error, "could not note that a meeting's pass failed at its separator");
                }
            }
            match applied {
                PassApplied::Applied(mark) => {
                    if let Err(error) = waiting.kept_pass_words(mark) {
                        tracing::warn!(%error, "could not mark a meeting's sound as holding its pass's words");
                    }
                    tracing::info!(
                        runs = waiting.attempts(),
                        "a meeting's pass could not tell its voices apart; its words went in and its sound is kept for a later launch"
                    );
                    return Passed::Applied(id, current.map(Box::new));
                }
                PassApplied::LiveVoicesKept => {
                    tracing::info!(
                        runs = waiting.attempts(),
                        "a meeting's pass could not tell its voices apart; its sound is kept for a later launch"
                    );
                    return Passed::Settled;
                }
                _ => {}
            }
        }
        let keep = self.keeps_recordings();
        if applied == PassApplied::Gone {
            if where_kept(library, waiting) == WhereKept::Erased {
                // Erased for good while it was heard: nothing to keep it for.
                let_go(waiting, recording::State::Kept);
                return Passed::Settled;
            }
            // Moved to the Trash while it was heard, with recordings kept:
            // left waiting, uncounted, as one found in the Trash before it
            // ran is.
            if keep {
                if let Err(error) = waiting.undo_attempt() {
                    tracing::warn!(%error, "a run of a trashed meeting's pass still counts");
                }
                return Passed::Settled;
            }
        }
        pass_done(waiting, keep);
        match applied {
            PassApplied::Applied(_) => {
                tracing::info!("a meeting heard again took the place of its live turns");
                Passed::Applied(id, current.map(Box::new))
            }
            PassApplied::LiveVoicesKept => {
                tracing::info!(
                    "a meeting heard again told no voices apart; its live turns and voices stand"
                );
                Passed::Settled
            }
            _ => {
                tracing::info!("a meeting was changed while it was heard again; its turns stand");
                Passed::Settled
            }
        }
    }

    /// Put `heard` in place of library meeting `id`'s turns unless the
    /// meeting changed since its mark was `baseline`, and bring the Files
    /// page's meeting up to it when it is that one. Under this page's lock
    /// throughout, the order a correction takes it in ([`Meetings::correct_turn`]),
    /// so a correction lands wholly before the check or wholly after the
    /// write, never on turns it was not made to.
    fn apply_pass(
        &self,
        id: i64,
        baseline: u64,
        heard: &HeardMeeting,
    ) -> (crate::library::PassApplied, Option<MeetingView>) {
        use crate::library::PassApplied;
        let Ok(mut inner) = self.0.lock() else {
            return (PassApplied::Failed, None);
        };
        let applied = inner
            .library
            .replace_turns_unless_changed(id, baseline, heard);
        if !matches!(applied, PassApplied::Applied(_)) {
            return (applied, None);
        }
        let kept = inner.library.meeting(id).ok().flatten();
        let current = match (
            inner.current.as_mut().filter(|c| c.library_id == Some(id)),
            kept,
        ) {
            (Some(current), Some(kept)) => {
                current.turns =
                    turn_views(kept.turns, &kept.voices, &kept.voice_names, current.live);
                current.voices = kept.voices;
                current.voices_lost = kept.voices_lost;
                current.revision += 1;
                Some(current.clone())
            }
            _ => None,
        };
        if current.is_some() {
            inner.translation = None;
        }
        (applied, current)
    }

    /// Library meeting `id`'s pass, for its page to say until when its
    /// sound stays, and to offer to delete it now: one that failed, or one
    /// that has waited since before this launch without running. While the
    /// person keeps recordings, the sentence says it is kept and gives no
    /// date, and a recording kept after its pass done is said too. `None`
    /// when its pass has not failed and began waiting in this launch (it
    /// is about to run), when a running pass is to hear it, or when its
    /// time is up.
    pub(crate) fn pass_failed(&self, id: i64) -> Option<PassFailedView> {
        self.shown_pass(id).map(|(_, view)| view)
    }

    /// [`Meetings::pass_failed`], with the recording it is about.
    fn shown_pass(&self, id: i64) -> Option<(recording::Unfinished, PassFailedView)> {
        use crate::meeting_words as words;
        use macalla_core::meetings::{pass_audio_due_ms, recording_fate, PassState, RecordingFate};
        let (root, launched_ms, refused, keep) = self.0.lock().ok().and_then(|inner| {
            Some((
                inner.recordings.clone()?,
                inner.launched_ms,
                inner.refused_passes.clone(),
                inner.keep_recordings.keeps(),
            ))
        })?;
        let passing = self.passing();
        let library = self.0.lock().ok()?.library.clone();
        let now = unix_ms();
        // Never one kept under the same id by a library made again since.
        let its_own = |w: &recording::Unfinished| {
            w.library_id() == Some(id)
                && !passing.iter().any(|dir| dir == w.dir())
                && where_kept(&library, w) != WhereKept::Erased
        };
        let waiting = recording::awaiting_pass(&root)
            .into_iter()
            .filter(its_own)
            .find_map(|w| {
                let state = pass_state(&w);
                if recording_fate(state, keep, now) == RecordingFate::DeleteAudio {
                    return None;
                }
                let sentence = match (state, keep) {
                    (PassState::Failed { .. }, false) if w.separator_failed() => {
                        words::PASS_SEPARATOR_FAILED
                    }
                    (PassState::Failed { .. }, true) if w.separator_failed() => {
                        words::PASS_SEPARATOR_FAILED_KEPT
                    }
                    (PassState::Failed { .. }, false) => words::PASS_FAILED,
                    (PassState::Failed { .. }, true) => words::PASS_FAILED_KEPT,
                    (PassState::NotRun { waiting_since_ms }, _)
                        if waiting_since_ms < launched_ms
                            || refused.iter().any(|dir| dir == w.dir()) =>
                    {
                        if keep {
                            words::PASS_WAITING_KEPT
                        } else {
                            words::PASS_WAITING
                        }
                    }
                    _ => return None,
                };
                // Kept recordings have no week to be deleted at.
                let deletes_on_ms = if keep {
                    None
                } else {
                    Some(pass_audio_due_ms(state)?)
                };
                let view = PassFailedView {
                    deletes_on_ms,
                    failed: true,
                    sentence,
                    delete: words::DELETE_PASS_RECORDING,
                };
                Some((w, view))
            });
        waiting.or_else(|| {
            let kept = recording_fate(PassState::Done, keep, now) == RecordingFate::KeepAudio;
            let found = recording::stored(&root)
                .into_iter()
                .filter(|_| kept)
                .find(its_own)?;
            let view = PassFailedView {
                deletes_on_ms: None,
                failed: false,
                sentence: words::RECORDING_KEPT,
                delete: words::DELETE_PASS_RECORDING,
            };
            Some((found, view))
        })
    }

    /// Delete the sound of library meeting `id`'s pass now, as the person
    /// asked; the meeting stays as it is. Only one [`Meetings::pass_failed`]
    /// shows is taken, so never one a running pass is to hear. Says whether
    /// it went.
    pub(crate) fn delete_pass_recording(&self, id: i64) -> bool {
        let Some((mut waiting, _)) = self.shown_pass(id) else {
            return false;
        };
        self.let_go_unless_passing(&mut waiting) && !waiting.dir().exists()
    }

    /// At launch, after [`Meetings::offer_held`]: keep every live meeting a
    /// crash or a kill left as sound ([`recording::unfinished`]) in the
    /// library, heard again from its pieces with the engine `lend` gives
    /// ([`meeting::transcribe_streams`]), with the notes written beside
    /// it, marked as cut short, and offer the first one back as the current
    /// meeting, with a sentence saying why it is there, when nothing else
    /// is. Returns that one. Runs as job `job` ([`Meetings::begin_recovery`]),
    /// so quitting waits for it while it holds a model (`hold`); `stop` ends
    /// it, and `on_progress` hears how far each meeting has got.
    ///
    /// - **Kept once.** A recording whose keep began says so, with the
    ///   library's id once there is one. That id, or with none the
    ///   meeting's start, finds it in the library, and it is let go of
    ///   without being kept again; one the person has deleted since is let
    ///   go of too.
    /// - **Tried three times.** Each try is counted before it runs, so one
    ///   the app does not live through counts. After three, it is no longer
    ///   tried and is shown to the person ([`Meetings::unrecovered`]). Seven
    ///   days after its first try, its sound is deleted, tried or not.
    /// - **Put off, not failed**, when no engine can be lent, or a stop
    ///   (a live meeting started, or a quit) ends the try.
    /// - Nothing heard and no notes keeps nothing. A meeting a quit held is
    ///   never here: its words were held instead.
    pub(crate) fn offer_recovered(
        &self,
        job: u64,
        lend: &dyn Fn() -> Option<MeetingTools>,
        hold: &dyn Fn(bool) -> bool,
        on_progress: &mut dyn FnMut(ProgressEvent),
        stop: &AtomicBool,
    ) -> Option<MeetingView> {
        let (root, library) = {
            let inner = self.0.lock().ok()?;
            (inner.recordings.clone()?, inner.library.clone())
        };
        let now = unix_ms();
        let keep = self.keeps_recordings();
        let mut found = recording::unfinished(&root);
        // Past their week, or safe in the library already: no engine needed.
        // A recording the library cannot answer for counts a try, so the
        // three tries and the week hold for it too.
        // The week is for sound not safe anywhere yet: asked after the
        // library, so sound kept under a library meeting is never let go of
        // for it while recordings are kept.
        let past_week = |u: &mut recording::Unfinished| {
            let due = expired(u, now);
            if due {
                tracing::info!("deleted a live meeting's sound a week after it could not be kept");
                let_go(u, recording::State::Discarded);
            }
            due
        };
        found.retain_mut(|u| match settled_in_library(&library, u, keep) {
            Settle::Done => false,
            Settle::Hear => !past_week(u) && !given_up(u),
            Settle::CannotTell if (u.library_id().is_none() || !keep) && past_week(u) => false,
            Settle::CannotTell => {
                if let Err(error) = u.begin_attempt(now) {
                    tracing::warn!(%error, "could not count a try at a live meeting's sound");
                }
                false
            }
        });
        if found.is_empty() {
            return None;
        }
        let Some(tools) = lend() else {
            tracing::info!(
                "no engine to hear a live meeting a crash left; kept for the next launch"
            );
            return None;
        };
        if !hold(true) {
            return None;
        }
        let mut first = None;
        for unfinished in &mut found {
            if stop.load(Ordering::Relaxed) {
                break;
            }
            let mut progress = |p: meeting::MeetingProgress| {
                self.recovery_progressed(job, p.done_ms, p.of_ms);
                on_progress(ProgressEvent {
                    job,
                    phase: "hearing",
                    done: p.done_ms,
                    of: p.of_ms,
                });
            };
            self.recovery_hearing(job, Some(unfinished.dir().to_path_buf()));
            let recovered = recover(&tools, &library, unfinished, &mut progress, stop, keep);
            self.recovery_hearing(job, None);
            match recovered {
                Recovered::Kept(id, meeting) => {
                    first.get_or_insert((id, meeting));
                }
                Recovered::Nothing => {}
                Recovered::PutOff => break,
            }
        }
        hold(false);
        let (id, meeting) = first?;
        let mut inner = self.0.lock().ok()?;
        if inner.current.is_some() {
            return None;
        }
        let mut view = live_view(job, meeting);
        view.library_id = Some(id);
        view.cut_short = true;
        view.held = Some(crate::meeting_words::RECOVERED.to_string());
        inner.current = Some(view.clone());
        inner.translation = None;
        Some(view)
    }

    /// The person copied, saved or cleared the current meeting: if it is the
    /// one held from the last quit, its file goes now, unless the library
    /// could not keep it ([`Meetings::offer_held`]). Then the file stays,
    /// still written again by a correction, for a later launch to offer and
    /// try to keep again.
    fn let_go_of_held(&self) {
        let Ok(mut inner) = self.0.lock() else {
            return;
        };
        let current = inner.current.as_ref().map(|v| v.job);
        if let Some(held) = inner.held.take() {
            if Some(held.job) == current && !held.in_library {
                tracing::warn!("kept the held live meeting's file: the library does not have it");
                inner.held = Some(held);
            } else if Some(held.job) == current {
                if let Err(error) = std::fs::remove_file(&held.path) {
                    tracing::warn!(%error, "could not remove the held live meeting");
                }
            } else {
                inner.held = Some(held);
            }
        }
    }

    /// Library meeting `id` was deleted: if it was kept from the meeting
    /// held from the last quit, its held file goes too, whatever is on the
    /// page now, so the next launch does not keep it again. The person
    /// deleted it.
    pub(crate) fn library_deleted(&self, id: i64) {
        let Ok(mut inner) = self.0.lock() else {
            return;
        };
        inner.summary_errors.remove(&id);
        if inner.held.as_ref().and_then(|h| h.library_id) != Some(id) {
            return;
        }
        if let Some(held) = inner.held.take() {
            if let Err(error) = std::fs::remove_file(&held.path) {
                tracing::warn!(%error, "could not remove the held live meeting");
            }
        }
    }

    /// Wait until `deadline` for the job that was told to stop
    /// ([`Meetings::stop_now`]) to finish, if it holds a borrowed model.
    /// Called as the app exits: a borrowed model freed on another thread
    /// while the process exits runs into ggml's own teardown and aborts
    /// (`macalla-engines/src/transcribe.rs`, `Worker`). A summary holds no
    /// model and can be waiting on a request, so this never waits for one --
    /// `stop_now` already told it to give up. Returns whether the
    /// model-holding job, if there was one, finished in time.
    pub fn wait_until(&self, deadline: Instant) -> bool {
        let threads: Vec<JoinHandle<()>> = match self.0.lock() {
            Ok(mut inner) => {
                let running = inner.running.as_mut().and_then(|running| {
                    running.holds_model.then(|| running.thread.take()).flatten()
                });
                // A recovery or a pass a live meeting put off, or a pass
                // waiting to borrow an engine, may still hold a model.
                running
                    .into_iter()
                    .chain(std::mem::take(&mut inner.other_threads))
                    .collect()
            }
            Err(_) => Vec::new(),
        };
        for thread in threads {
            while !thread.is_finished() {
                if Instant::now() >= deadline {
                    return false;
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            let _ = thread.join();
        }
        true
    }
}

/// How many recent choices [`ChosenFiles`] remembers: a pick in the open
/// panel or a drop, each counted once however many files it brought, so a
/// batch of twenty never pushes its own first files out before they are
/// opened. Old enough that opening several files or drops in a row is never
/// refused, small enough that a page that only ever opened the panel and
/// never opened what it gave cannot grow the record without bound.
const MAX_CHOSEN: usize = 8;

/// The paths the open panel or a drop have given the page, and nothing else:
/// `meeting_open_file` and `meeting_batch_start` refuse any path not recorded
/// here. Canonicalised on the way in and on the way out, so a `..` segment, a
/// symlink or a case difference cannot be used to smuggle a different file
/// past a recorded one. Kept as choices, each the paths one pick or one drop
/// gave ([`MAX_CHOSEN`]). One-shot: [`ChosenFiles::take`] removes what it
/// finds, whether the open that follows succeeds or fails, so a stale record
/// from an old drop cannot be replayed.
#[derive(Clone, Default)]
pub struct ChosenFiles(Arc<Mutex<VecDeque<Vec<PathBuf>>>>);

impl ChosenFiles {
    /// Canonicalise `path` and remember it as a choice of its own. Fails,
    /// recording nothing, if `path` cannot be canonicalised (there is nothing
    /// there to open).
    #[cfg(test)]
    fn record(&self, path: &Path) -> std::io::Result<()> {
        let canonical = path.canonicalize()?;
        self.remember(vec![canonical]);
        Ok(())
    }

    /// Canonicalise each of `paths` and remember them as one choice, dropping
    /// the oldest choice once there are more than [`MAX_CHOSEN`]. A path that
    /// cannot be canonicalised is left out, and so is a folder: a folder
    /// dropped is not opened, and nothing in it is either. Returns the paths
    /// recorded, as given, in their order.
    fn record_all<'a>(&self, paths: &'a [PathBuf]) -> Vec<&'a Path> {
        let (kept, canonical): (Vec<&Path>, Vec<PathBuf>) = paths
            .iter()
            .filter(|path| !path.is_dir())
            .filter_map(|path| Some((path.as_path(), path.canonicalize().ok()?)))
            .unzip();
        if !canonical.is_empty() {
            self.remember(canonical);
        }
        kept
    }

    fn remember(&self, choice: Vec<PathBuf>) {
        if let Ok(mut choices) = self.0.lock() {
            choices.push_back(choice);
            while choices.len() > MAX_CHOSEN {
                choices.pop_front();
            }
        }
    }

    /// Canonicalise `path` and, if it matches a recorded one, remove and
    /// return it. `None` both when `path` cannot be canonicalised and when
    /// the canonical path was never recorded, so a caller cannot tell the two
    /// apart from the answer alone.
    fn take(&self, path: &Path) -> Option<PathBuf> {
        let canonical = path.canonicalize().ok()?;
        let mut choices = self.0.lock().ok()?;
        let (which, index) = choices.iter().enumerate().find_map(|(which, choice)| {
            choice
                .iter()
                .position(|p| *p == canonical)
                .map(|index| (which, index))
        })?;
        let taken = choices[which].remove(index);
        if choices[which].is_empty() {
            choices.remove(which);
        }
        Some(taken)
    }

    /// Forget every recorded path, from `meeting_clear` and from quitting.
    pub(crate) fn clear(&self) {
        if let Ok(mut choices) = self.0.lock() {
            choices.clear();
        }
    }

    /// Record every path of a drop on the main window, as one choice, and
    /// return the ones recorded, as given, for the page. Called from
    /// `lib.rs`'s `on_window_event`, with the window's own native drop event,
    /// which sends what this returns to the page as `files-dropped`. The page
    /// opens exactly those: one opens as the current meeting, several start a
    /// batch (`pages/FilesPage.tsx`'s `dropTargets`). A folder, or a path that cannot be
    /// canonicalised, is left out ([`ChosenFiles::record_all`]), so it is
    /// neither opened nor counted.
    pub(crate) fn record_dropped(&self, paths: &[PathBuf]) -> Vec<String> {
        self.record_all(paths)
            .into_iter()
            .map(|path| path.display().to_string())
            .collect()
    }
}

/// One turn as the page shows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TurnView {
    /// The speaker as data: a file's own name for them, or a live meeting's
    /// "You" and "Others", in English. What Copy and Save as text give.
    pub speaker: Option<String>,
    /// The speaker as the page shows them: a live meeting's through the
    /// catalogue (`meeting_words::speaker`), a file's as they are.
    pub label: Option<String>,
    pub start_ms: u64,
    pub end_ms: u64,
    pub text: String,
    /// The turn's Edit button as a screen reader names it, from the speaker
    /// as data and when the turn starts (`meeting_words::edit_turn`).
    pub edit_label: String,
    /// Whether the person can say who spoke this turn: it is one of Others',
    /// or has no speaker, so it can be given a voice of the meeting
    /// ([`macalla_session::meetings::can_take_voice`]).
    pub can_change_voice: bool,
    /// What a voice told apart in this turn is called, as data: the name the
    /// person gave it, else "Speaker {n}". `None` for a turn with no voice.
    /// The same words as `label` has for it. What Copy, the saved formats and
    /// a summary's transcript say in place of `speaker`: `TurnView::spoken_by`.
    #[serde(skip)]
    pub voice_label: Option<String>,
}

impl TurnView {
    /// Who spoke the turn as anything written out says it: its voice's name
    /// when it has one, else the speaker as data.
    pub(crate) fn spoken_by(&self) -> Option<&str> {
        self.voice_label.as_deref().or(self.speaker.as_deref())
    }
}

/// What tidying did, for the page to say.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TidiedView {
    /// Where the text went, in cleanup's own words.
    pub destination: String,
    pub parts: usize,
    /// Parts whose words came back as they were heard.
    pub unchanged: usize,
}

/// The current meeting, on the `meeting-transcript` and `meeting-summary`
/// events and from `meeting_current`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct MeetingView {
    pub job: u64,
    /// Raised, under the state's lock, each time this meeting changes after
    /// it is made: a correction, or a summary kept onto it. Replies and
    /// events can reach the page in another order than the changes were
    /// made, so the page keeps, of two views of one job, the one with the
    /// higher revision.
    pub revision: u64,
    /// The file's name, without its folder.
    pub name: String,
    pub turns: Vec<TurnView>,
    pub named_speakers: bool,
    /// `None` for a transcript file, which has no audio.
    pub audio_ms: Option<u64>,
    pub tidied: Option<TidiedView>,
    pub summary: Option<Vec<PartView>>,
    /// Where the summary's transcript went, in cleanup's own words.
    pub summary_by: Option<String>,
    /// The transcript was corrected by hand after `summary` was written, so
    /// a quote may no longer be in the turn it points to. The page says so
    /// above the summary (`meeting_words::SUMMARY_OUT_OF_DATE`), and
    /// anything that writes the summary out must too, or leave it out.
    /// Cleared by the next summary of the corrected turns.
    pub summary_out_of_date: bool,
    /// The person's notes changed after `summary` was written, so it does not
    /// include them. The page says so above the summary
    /// (`meetings_words::SUMMARY_NOTES_CHANGED`), and anything that writes the
    /// summary out must too. Cleared by the next summary.
    pub summary_notes_changed: bool,
    /// Why a live meeting stopped early and kept what it heard, a sentence;
    /// `None` for a file, and for a meeting the person stopped.
    pub ended_early: Option<String>,
    /// Why this meeting is here at launch: the app quit while it recorded,
    /// and it was held for the person to keep or let go. A sentence.
    pub held: Option<String>,
    /// Macalla closed while it recorded, so its last part may be missing:
    /// the library keeps the mark ([`macalla_core::meetings::NewMeeting::cut_short`]),
    /// and the page says it in `LiveWordsView::cut_short`.
    pub cut_short: bool,
    /// The meeting in the library, once it is kept there: every change to
    /// this view from then on goes there too.
    pub library_id: Option<i64>,
    /// The person's My notes, for what writes the meeting out. Empty in a
    /// view held in memory, which would go stale when the notes are edited:
    /// [`Meetings::current_for_export`] fills it from where they are kept.
    #[serde(skip)]
    pub(crate) notes: String,
    /// Heard live rather than read from a file.
    #[serde(skip)]
    pub(crate) live: bool,
    /// The summary as the library keeps it, beside `summary`, from the
    /// summary job to the moment the summary is kept.
    #[serde(skip)]
    pub(crate) summary_parts: Option<Vec<macalla_core::meetings::SummaryPart>>,
    /// The voice number of each turn, beside `turns`, or empty when none was
    /// told apart. Numbers only: the page does not show them yet. Kept with
    /// the turns in the library; every change to the turns that keeps their
    /// count (a correction, a translation) leaves them aligned.
    #[serde(skip)]
    pub(crate) voices: Vec<Option<u8>>,
    /// Why the voices were not told apart to the meeting's end, when they
    /// were not: kept with the meeting in the library, and given to the page
    /// as the sentence that says it (`meetings_words::voices_lost`).
    #[serde(serialize_with = "voices_lost_sentence")]
    pub(crate) voices_lost: Option<VoicesLost>,
}

/// [`MeetingView::voices_lost`] as the page reads it: its sentence, or null.
fn voices_lost_sentence<S: serde::Serializer>(
    why: &Option<VoicesLost>,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    why.map(crate::meetings_words::voices_lost)
        .serialize(serializer)
}

/// On `meeting-progress`: `hearing` counts milliseconds of audio, `tidying`
/// counts parts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ProgressEvent {
    pub job: u64,
    pub phase: &'static str,
    pub done: u64,
    pub of: u64,
}

/// On `summary-progress`: part `part` of `of` has `started` or `finished`.
/// `job` is the meeting's, as on `meeting-summary`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SummaryProgressEvent {
    pub job: u64,
    pub stage: &'static str,
    pub part: u64,
    pub of: u64,
}

fn summary_progress(
    job: u64,
    progress: macalla_core::meeting_summary::PartProgress,
) -> SummaryProgressEvent {
    use macalla_core::meeting_summary::PartProgress;
    let (stage, part, of) = match progress {
        PartProgress::Started { part, of } => ("started", part, of),
        PartProgress::Finished { part, of } => ("finished", part, of),
    };
    SummaryProgressEvent {
        job,
        stage,
        part: part as u64,
        of: of as u64,
    }
}

/// A summary still running, from `meeting_running_summary`, for a page that
/// opens while it works.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RunningSummaryView {
    /// The summary's own job, as `meeting_summarise` returned it.
    pub job: u64,
    /// The meeting in the library it summarises, when it is kept there.
    pub library_id: Option<i64>,
    /// Since the summary started.
    pub elapsed_ms: u64,
    /// Whether Stop was pressed.
    pub stopping: bool,
    /// Where it sends the transcript, in cleanup's own words, once its
    /// summariser is built: what is running, whatever the settings say now.
    pub destination: Option<String>,
    /// How long a part can take, when that was measured for its provider.
    pub pace: Option<String>,
    /// The last `summary-progress` sent, once a part has started.
    pub progress: Option<SummaryProgressEvent>,
}

/// Said when a summary is stopped before its last reply came back.
const SUMMARY_STOPPED: &str = "The summary was stopped.";

/// On `meeting-error`: the job ended without a result, and why.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ErrorEvent {
    pub job: u64,
    pub message: String,
}

/// A summary item with its quote, the owner when one was kept, and where the
/// quote was said.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ItemView {
    pub text: String,
    pub quote: String,
    pub owner: Option<String>,
    /// The turn the quote was said in, by its index in the meeting's turns,
    /// for the page to go to.
    pub turn: usize,
    /// Who said it and when, as the page shows it beside the quote; for an
    /// item from the notes, the catalogue's words for that.
    pub said: String,
    /// The quote is in the person's notes and not in the transcript, so
    /// `turn` goes nowhere.
    pub from_notes: bool,
}

/// One part of a summary: its lists, or why it has none.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PartView {
    pub start_ms: u64,
    pub end_ms: u64,
    pub key_points: Vec<ItemView>,
    pub decisions: Vec<ItemView>,
    pub action_items: Vec<ItemView>,
    /// Reply lines the quote check dropped.
    pub dropped: usize,
    /// The notes this part was written with were cut to fit; the page says so
    /// once above the summary (`meetings_words::NOTES_SHORTENED`).
    pub notes_shortened: bool,
    pub error: Option<String>,
}

/// Where the page's buttons would send the text, said before anything is.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DestinationsView {
    /// The engine a recording is heard by, by the name the Engine card uses,
    /// or `None` with no session.
    pub engine: Option<String>,
    /// Where tidying sends the text, or `None` with cleanup off.
    pub tidy: Option<String>,
    /// The cleanup choice tidying uses, for the page to pass back when it
    /// opens a file to tidy.
    pub tidy_choice: Option<String>,
    /// Why tidying is not offered with the cleanup provider, a sentence for the
    /// page to show in place of the Tidy tick; `None` when it is offered.
    pub tidy_unavailable: Option<String>,
    /// Where a summary sends the transcript, or `None` when none can be built.
    pub summary: Option<String>,
    /// The cleanup choice a summary uses, for the page to pass back to
    /// Summarise.
    pub summary_choice: Option<String>,
    /// How long a part of a summary can take, a sentence for the page to show
    /// while it waits, or `None` when that was not measured for the provider.
    pub summary_pace: Option<String>,
    /// Said when the summary choice changed after the page showed it; one
    /// sentence whichever choice writes summaries.
    pub summary_choice_changed: &'static str,
    /// Shown when no summary can be built, worded for that same choice.
    pub summary_needs_provider: &'static str,
}

fn view_of(job: u64, name: String, meeting: MeetingTranscript, live: bool) -> MeetingView {
    MeetingView {
        job,
        revision: 0,
        name,
        turns: turn_views(meeting.turns, &meeting.voices, &Default::default(), live),
        named_speakers: meeting.named_speakers,
        audio_ms: meeting.audio_ms,
        tidied: None,
        summary: None,
        summary_by: None,
        summary_out_of_date: false,
        summary_notes_changed: false,
        ended_early: None,
        held: None,
        cut_short: false,
        library_id: None,
        notes: String::new(),
        live,
        summary_parts: None,
        voices: meeting.voices,
        voices_lost: None,
    }
}

/// Turns as the page shows them. A live meeting's speakers, "You" and
/// "Others", are shown through the catalogue; a file's as they are. A turn
/// that has a voice in `voices` (beside `turns`, or empty for none) is shown
/// by it: the name in `names`, else "Speaker {n}". A voice beside a turn that
/// cannot have one is ignored, so a named speaker is never renamed by one.
pub(crate) fn turn_views(
    turns: Vec<macalla_core::vtt::Turn>,
    voices: &[Option<u8>],
    names: &std::collections::BTreeMap<u8, String>,
    live: bool,
) -> Vec<TurnView> {
    turns
        .into_iter()
        .enumerate()
        .map(|(i, turn)| {
            let can_change_voice =
                macalla_session::meetings::can_take_voice(turn.speaker.as_deref());
            let voice_label = voices
                .get(i)
                .copied()
                .flatten()
                .filter(|_| can_change_voice)
                .map(|voice| {
                    names
                        .get(&voice)
                        .cloned()
                        .unwrap_or_else(|| crate::meeting_words::voice_label(voice))
                });
            let said_by = voice_label.as_deref().or(turn.speaker.as_deref());
            TurnView {
                edit_label: crate::meeting_words::edit_turn(said_by, &clock(turn.start_ms)),
                label: match (&voice_label, live, turn.speaker.as_deref()) {
                    (Some(voice), _, _) => Some(voice.clone()),
                    (None, true, Some(name)) => Some(crate::meeting_words::speaker(name)),
                    _ => turn.speaker.clone(),
                },
                speaker: turn.speaker,
                start_ms: turn.start_ms,
                end_ms: turn.end_ms,
                text: turn.text,
                can_change_voice,
                voice_label,
            }
        })
        .collect()
}

/// A live meeting's committed turns as `live-meeting-lines` carries them:
/// each speaker as data and through the catalogue, as the finished
/// meeting's page shows them.
fn live_lines(meeting: MeetingTranscript) -> Vec<LiveLine> {
    let voices = meeting.voices;
    turn_views(meeting.turns, &voices, &Default::default(), true)
        .into_iter()
        .enumerate()
        .map(|(i, turn)| LiveLine {
            voice: voices
                .get(i)
                .copied()
                .flatten()
                .filter(|_| turn.can_change_voice),
            speaker: turn.speaker,
            label: turn.label,
            start_ms: turn.start_ms,
            text: turn.text,
        })
        .collect()
}

/// A held meeting's file: `live-meeting-held-<unix-ms>.vtt`, with
/// `-last-part-missing` before the extension when the quit's time ran out
/// on its last piece. The time orders them, oldest first, and keeps each
/// quit's meeting apart: a newer one never replaces an older one.
const HELD_PREFIX: &str = "live-meeting-held-";
const LAST_PART_MISSING_SUFFIX: &str = "-last-part-missing";
const HELD_EXTENSION: &str = ".vtt";
const UNFINISHED_EXTENSION: &str = ".partial";

/// The first line of the `NOTE` block that carries why a held meeting
/// stopped early, in the words the page showed it in. A reader of the file
/// skips `NOTE` blocks, so its turns are untouched.
const ENDED_EARLY_NOTE: &str = "NOTE ended early";

/// The first line of the `NOTE` block that carries the notes written
/// during a held meeting, as one JSON string on the line after it
/// ([`notes_line`]). A file without it, as every file held before notes
/// were, has none.
const NOTES_NOTE: &str = "NOTE my notes";

/// What a quit holds: the turns, and what the page said about how the
/// meeting ended.
pub(crate) struct Held<'a> {
    pub turns: &'a [macalla_core::vtt::Turn],
    pub last_part_missing: bool,
    /// The sentence the page showed for why it stopped early, if it did.
    pub ended_early: Option<&'a str>,
    /// My notes as written during the meeting, if any were.
    pub notes: Option<&'a str>,
}

/// A held meeting found in the data directory.
#[derive(Debug, Clone, PartialEq, Eq)]
struct HeldFile {
    at_ms: u64,
    path: PathBuf,
    last_part_missing: bool,
}

/// Milliseconds since the Unix epoch, for a held meeting's name.
pub(crate) fn unix_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| {
            u64::try_from(since.as_millis()).unwrap_or(u64::MAX)
        })
}

/// The folder in the app's data folder where live meetings' sound is kept
/// while they run.
pub(crate) const RECORDINGS_FOLDER: &str = "recordings";

/// How many launches try to rebuild a meeting a crash left before it is
/// left to the person.
pub(crate) const MAX_RECOVERY_ATTEMPTS: u32 = 3;

/// How long a meeting a crash left keeps its sound after the first try to
/// rebuild it: seven days, as a failed pass keeps its sound.
pub(crate) const RECOVERY_KEPT_FOR_MS: u64 = 7 * 24 * 60 * 60 * 1_000;

/// Whether launches have stopped trying to rebuild `unfinished`.
fn given_up(unfinished: &recording::Unfinished) -> bool {
    unfinished.attempts() >= MAX_RECOVERY_ATTEMPTS
}

/// Whether `unfinished`'s week from its first try is over at `now_ms`.
fn expired(unfinished: &recording::Unfinished, now_ms: u64) -> bool {
    unfinished
        .first_failed_ms()
        .is_some_and(|first| now_ms >= first.saturating_add(RECOVERY_KEPT_FOR_MS))
}

/// Mark `unfinished` with what became of its meeting and remove it. A
/// failure is logged; the sweep at the next launch finishes a delete.
fn let_go(unfinished: &mut recording::Unfinished, state: recording::State) {
    if let Err(error) = unfinished.mark(state) {
        tracing::warn!(%error, "could not mark a live meeting's sound as finished");
    }
    if let Err(error) = unfinished.delete() {
        tracing::warn!(%error, "could not remove a live meeting's sound yet");
    }
}

/// A pass is done with `waiting`, its turns in or the person's standing:
/// its sound goes, or, while the person keeps recordings
/// ([`macalla_core::meetings::recording_fate`]), stays, marked as kept
/// after its pass ([`recording::State::Stored`]) so it is never heard
/// again. A mark that fails leaves it waiting, with its run counted, so a
/// later launch finds the meeting changed since and comes here again.
fn pass_done(waiting: &mut recording::Unfinished, keep: bool) {
    use macalla_core::meetings::{recording_fate, PassState, RecordingFate};
    if recording_fate(PassState::Done, keep, unix_ms()) != RecordingFate::KeepAudio {
        let_go(waiting, recording::State::Kept);
    } else if let Err(error) = waiting.mark(recording::State::Stored) {
        tracing::warn!(%error, "could not mark a meeting's sound as kept after its pass");
    }
}

/// A meeting a crash left is safe in the library under `id`, its notes in:
/// its sound goes, or, while the person keeps recordings (`keep`), stays
/// with the meeting ([`recording::State::Stored`]). A mark that fails leaves
/// it being kept, for the next launch to find in the library and try again.
fn kept_in_library(unfinished: &mut recording::Unfinished, id: i64, keep: bool) {
    use macalla_core::meetings::{recording_fate, PassState, RecordingFate};
    if recording_fate(PassState::Done, keep, unix_ms()) != RecordingFate::KeepAudio {
        let_go(unfinished, recording::State::Kept);
    } else if let Err(error) = unfinished.store(id) {
        tracing::warn!(%error, "could not keep a rebuilt meeting's sound with it");
    }
}

/// What the library says about a recording before it is heard.
enum Settle {
    /// It had the meeting, or the person deleted it: the sound is let go of,
    /// or kept until its notes go in.
    Done,
    /// It does not have it: the recording is heard.
    Hear,
    /// It cannot say now.
    CannotTell,
}

/// Whether the library already has `unfinished`'s meeting, kept at its
/// Finish or at an earlier launch: found by the id the keep wrote, or with
/// none by the meeting's start, which a keep of a meeting with sound uses.
/// Then the notes go in if they did not, and the sound goes once they are
/// in, or with `keep` stays with the meeting ([`kept_in_library`]). One
/// whose meeting the person deleted since goes too.
fn settled_in_library(
    library: &crate::library::Library,
    unfinished: &mut recording::Unfinished,
    keep: bool,
) -> Settle {
    let id = match unfinished.library_id() {
        Some(id) => id,
        None => match library.live_started_at(unfinished.started_ms()) {
            Some(Some(id)) => id,
            Some(None) => return Settle::Hear,
            None => return Settle::CannotTell,
        },
    };
    let kept = match library.meeting(id) {
        Ok(Some(kept)) => kept,
        // Not in the library. While recordings are kept, only a meeting
        // erased for good, or another under its id, lets the sound go: one
        // in the Trash, or one the library cannot place, keeps it with the
        // meeting.
        Ok(None) if keep => {
            let erased = match library.whereabouts(id) {
                Some(None) => true,
                Some(Some(at)) => at.started_ms != unfinished.started_ms(),
                None => false,
            };
            if erased {
                let_go(unfinished, recording::State::Discarded);
                return Settle::Done;
            }
            return match unfinished.store(id) {
                Ok(()) => Settle::Done,
                Err(error) => {
                    tracing::warn!(%error, "could not keep a live meeting's sound with it");
                    Settle::CannotTell
                }
            };
        }
        Ok(None) => {
            let_go(unfinished, recording::State::Discarded);
            return Settle::Done;
        }
        Err(_) => return Settle::CannotTell,
    };
    let notes = unfinished.notes().filter(|notes| !notes.is_empty());
    let notes_in = match notes {
        Some(notes) if kept.notes.is_empty() => library.set_notes(id, &notes),
        _ => true,
    };
    if notes_in {
        kept_in_library(unfinished, id, keep);
        Settle::Done
    } else {
        Settle::CannotTell
    }
}

/// What one try to rebuild a meeting came to.
enum Recovered {
    /// In the library, under this id, with these words to offer back.
    Kept(i64, MeetingTranscript),
    /// Kept with no words, let go of, or failed and left for a later try.
    Nothing,
    /// Stopped before it was heard: left as it was, the try not counted.
    PutOff,
}

/// Hear `unfinished` with `tools`, keep it in `library` marked as cut short,
/// and let its sound go once it is kept ([`Meetings::offer_recovered`]).
fn recover(
    tools: &MeetingTools,
    library: &crate::library::Library,
    unfinished: &mut recording::Unfinished,
    on_progress: &mut dyn FnMut(meeting::MeetingProgress),
    stop: &AtomicBool,
    keep: bool,
) -> Recovered {
    if let Err(error) = unfinished.begin_attempt(unix_ms()) {
        // Uncounted, a try could run at every launch for ever.
        tracing::warn!(%error, "could not count a try at a live meeting a crash left; not tried");
        return Recovered::Nothing;
    }
    let started_ms = unfinished.started_ms();
    let ended_ms = started_ms + unfinished.heard_ms();
    let notes = unfinished.notes().filter(|notes| !notes.is_empty());
    let mut voices_lost = None;
    let meeting = match meeting::transcribe_streams(tools, unfinished, on_progress, stop) {
        Ok(heard) => {
            voices_lost = heard.separation_dropped.map(VoicesLost::from);
            Some(heard.meeting)
        }
        Err(macalla_session::Error::NothingHeard) => None,
        Err(macalla_session::Error::Stopped) => {
            if let Err(error) = unfinished.undo_attempt() {
                tracing::warn!(%error, "a put-off try at a live meeting a crash left still counts");
            }
            return Recovered::PutOff;
        }
        Err(error) => {
            tracing::warn!(
                %error,
                attempts = unfinished.attempts(),
                "a live meeting a crash left could not be heard; kept for a later launch"
            );
            return Recovered::Nothing;
        }
    };
    if meeting.is_none() && notes.is_none() {
        let_go(unfinished, recording::State::Discarded);
        return Recovered::Nothing;
    }
    let (turns, voices) = meeting
        .as_ref()
        .map(|m| (m.turns.clone(), m.voices.clone()))
        .unwrap_or_default();
    // Said before the keep, and its id after, so a launch that comes after
    // a crash in between finds it in the library instead of keeping it twice.
    if let Err(error) = unfinished.keeping(None) {
        tracing::warn!(%error, "could not mark a live meeting a crash left as being kept");
        return Recovered::Nothing;
    }
    let Some(id) = library.keep_cut_short(started_ms, ended_ms, (&turns, &voices), voices_lost)
    else {
        return Recovered::Nothing;
    };
    if let Err(error) = unfinished.keeping(Some(id)) {
        tracing::warn!(%error, "could not write down where a live meeting a crash left was kept");
    }
    let notes_in = notes.is_none_or(|notes| library.set_notes(id, &notes));
    if notes_in {
        kept_in_library(unfinished, id, keep);
    }
    tracing::info!("kept a live meeting a crash left, from its sound");
    match meeting {
        Some(meeting) => Recovered::Kept(id, meeting),
        None => Recovered::Nothing,
    }
}

/// How long keeping a live meeting a crash left waits at launch for the
/// session to lend an engine. Past it, the meeting waits for the next
/// launch, and other work is no longer refused meanwhile.
const LEND_AT_LAUNCH_WAIT: std::time::Duration = std::time::Duration::from_secs(60);

/// At launch, on a job of its own: let go of every recording whose meeting
/// is safe elsewhere and whose delete failed before ([`recording::sweep`]),
/// then keep any live meeting a crash left ([`Meetings::offer_recovered`]),
/// and then hear again the kept meetings waiting for their pass
/// ([`start_passes`]),
/// with its progress as `meeting-progress`, the one offered back as
/// `meeting-transcript`, and `meeting-recovery-ended` once it is over, so
/// the Files page stops showing it. Does nothing, and starts nothing, when
/// there is no recording left.
///
/// Called once every state is managed and before any window exists, so no
/// live meeting can be running: the recovery is the only job.
pub(crate) fn recover_at_launch(app: &AppHandle<Wry>) {
    use tauri::Manager;
    let meetings = app.state::<Meetings>().inner().clone();
    let Some(root) = meetings
        .0
        .lock()
        .ok()
        .and_then(|inner| inner.recordings.clone())
    else {
        return;
    };
    recording::sweep(&root);
    if recording::unfinished(&root).is_empty() {
        start_passes(app, &meetings, None);
        return;
    }
    let Ok((job, stop)) = meetings.begin_recovery() else {
        return;
    };
    let dictator = app.state::<Dictator>().inner().clone();
    let app = app.clone();
    let thread_meetings = meetings.clone();
    let spawned = std::thread::Builder::new()
        .name("macalla-meeting-recovery".into())
        .spawn(move || {
            let lend = || lend_waiting(&dictator, &|| stop.load(Ordering::Relaxed));
            let hold = |holds: bool| thread_meetings.holding_model(job, holds);
            let mut progress = |event: ProgressEvent| {
                let _ = app.emit("meeting-progress", event);
            };
            let offered = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                thread_meetings.offer_recovered(job, &lend, &hold, &mut progress, &stop)
            }))
            .unwrap_or_else(|_| {
                tracing::warn!("keeping a live meeting a crash left went wrong");
                None
            });
            thread_meetings.end(job, None);
            if let Some(view) = offered {
                let _ = app.emit("meeting-transcript", &view);
            }
            let _ = app.emit("meeting-recovery-ended", job);
            // Then the passes a Finish or an earlier launch left waiting.
            start_passes(&app, &thread_meetings, None);
        });
    match spawned {
        Ok(thread) => meetings.attach(job, thread),
        Err(error) => {
            tracing::warn!(%error, "could not start keeping a live meeting a crash left");
            meetings.end(job, None);
        }
    }
}

/// How far a recording waiting for its pass has got, for
/// [`macalla_core::meetings::recording_fate`]: its runs are counted as they
/// begin, the first one's time kept, and it began waiting when its manifest
/// says, or with no such date, when its meeting started, which is earlier.
fn pass_state(waiting: &recording::Unfinished) -> macalla_core::meetings::PassState {
    use macalla_core::meetings::PassState;
    let waiting_since_ms = waiting.waiting_since_ms().unwrap_or(waiting.started_ms());
    match (waiting.attempts(), waiting.first_failed_ms()) {
        (0, _) | (_, None) => PassState::NotRun { waiting_since_ms },
        (runs, Some(first_failed_ms)) => PassState::Failed {
            runs,
            first_failed_ms,
            waiting_since_ms,
        },
    }
}

/// What one recording's pass came to.
enum Passed {
    /// Its turns went in to library meeting `id`, and the Files page's
    /// meeting, when it is that one, is this now.
    Applied(i64, Option<Box<MeetingView>>),
    /// Done without its turns going in (the person's edits stand, or it
    /// heard nothing), or failed and left for a later launch.
    Settled,
    /// Stopped: left as it was, the run not counted.
    PutOff,
}

/// What a pass job did, for the pages.
#[derive(Debug, Default)]
pub(crate) struct PassesRun {
    /// The library meetings whose turns the pass replaced.
    pub changed: Vec<i64>,
    /// The Files page's meeting, when the pass replaced its turns.
    pub current: Option<MeetingView>,
}

/// A pass running: the recordings it is to hear, or is hearing, which are
/// neither offered for deleting nor expired meanwhile.
#[derive(Debug, Default)]
struct PassRun {
    due: Vec<PathBuf>,
}

/// A meeting's failed pass, or its recording kept, on its page until its
/// sound is deleted.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PassFailedView {
    /// When its sound is deleted, for the page to write as `{date}`; `None`
    /// for a recording kept, which has no date and no `{date}`.
    pub deletes_on_ms: Option<u64>,
    /// Hearing it again failed or has not run, so the page shows it as a
    /// problem; `false` for a recording kept after its pass done.
    pub failed: bool,
    pub sentence: &'static str,
    /// The button that deletes it now.
    pub delete: &'static str,
}

/// Library meeting `id`'s failed pass, if it has one, for its page.
#[tauri::command]
pub fn meeting_pass_failed(meetings: State<'_, Meetings>, id: i64) -> Option<PassFailedView> {
    meetings.pass_failed(id)
}

/// Delete the sound of library meeting `id`'s failed pass now. Says whether
/// it went.
#[tauri::command]
pub fn meeting_pass_delete(meetings: State<'_, Meetings>, id: i64) -> bool {
    meetings.delete_pass_recording(id)
}

/// The General page's card for keeping meeting recordings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct KeepAudioView {
    pub heading: &'static str,
    pub about: &'static str,
    pub label: &'static str,
    pub on: bool,
    /// What turning it off does, shown while it is on.
    pub off_note: &'static str,
}

/// Whether live meetings' recordings are kept after their pass, for the
/// General page's card. Off until the person turns it on.
#[tauri::command]
pub fn meeting_keep_audio(meetings: State<'_, Meetings>) -> KeepAudioView {
    keep_audio_view(&meetings)
}

/// [`meeting_keep_audio`]'s card, its switch on whenever the app is keeping
/// the sound: the person turned it on, or History could not say at launch
/// and nothing is let go of meanwhile. The switch then says what is
/// happening, and turning it off asks History again.
fn keep_audio_view(meetings: &Meetings) -> KeepAudioView {
    use crate::meeting_words as words;
    KeepAudioView {
        heading: words::KEEP_AUDIO_HEADING,
        about: words::KEEP_AUDIO_ABOUT,
        label: words::KEEP_AUDIO_LABEL,
        on: meetings.keeps_recordings(),
        off_note: words::KEEP_AUDIO_OFF_NOTE,
    }
}

/// Keep live meetings' recordings after their pass, or stop keeping them.
#[tauri::command]
pub fn meeting_keep_audio_set(
    history: State<'_, HistoryHandle>,
    meetings: State<'_, Meetings>,
    on: bool,
) -> Result<(), CommandError> {
    set_keep_audio(&history, &meetings, on)
}

/// [`meeting_keep_audio_set`]: kept in History first, so a choice History
/// refused is not acted on. Turned off, the recordings kept so far go at
/// once ([`Meetings::expire_pass_audio`]), as do any waiting for a pass
/// past their week; one a running pass is hearing goes at the next check.
/// Turned on, sound still waiting for its pass stays past its week.
fn set_keep_audio(
    history: &HistoryHandle,
    meetings: &Meetings,
    on: bool,
) -> Result<(), CommandError> {
    history.set_meeting_keep_audio(on)?;
    meetings.set_keep_recordings(Some(on));
    if !on {
        meetings.expire_pass_audio();
    }
    Ok(())
}

/// The session's engine, waiting a while for it at launch, when the
/// session opens on the dictation thread as the app starts and may not
/// lend one yet. `None` past [`LEND_AT_LAUNCH_WAIT`], or once stopped.
fn lend_waiting(dictator: &Dictator, stopped: &dyn Fn() -> bool) -> Option<MeetingTools> {
    let deadline = Instant::now() + LEND_AT_LAUNCH_WAIT;
    loop {
        // Asked first, so a stopped or quitting caller borrows nothing.
        if stopped() {
            return None;
        }
        if let Some(tools) = dictator.meeting_tools_loaded() {
            return Some(tools);
        }
        if Instant::now() >= deadline {
            return None;
        }
        std::thread::sleep(std::time::Duration::from_millis(200));
    }
}

/// Hear again, on a thread and then a job of their own, the sound of
/// `only` the meeting in that folder (one just finished), or with `None`
/// (at a launch) of every kept meeting waiting for its pass
/// ([`Meetings::pass_when_lent`]). The Files page's meeting, when its turns
/// changed and it is still on the page, arrives as `meeting-transcript`;
/// `meeting-pass-ended` carries the library ids whose turns changed, for
/// the Meetings page. The thread is kept for quitting to wait for, since it
/// borrows an engine before it takes the job slot.
pub(crate) fn start_passes(app: &AppHandle<Wry>, meetings: &Meetings, only: Option<PathBuf>) {
    use tauri::Manager;
    let dictator = app.state::<Dictator>().inner().clone();
    let (app, thread_meetings) = (app.clone(), meetings.clone());
    // No thread at all while the app exits: quitting has already waited.
    meetings.spawn_kept("macalla-meeting-pass", move || {
        let lend = || lend_waiting(&dictator, &|| thread_meetings.is_quitting());
        let Some(run) = thread_meetings.pass_when_lent(only.as_deref(), &lend) else {
            // Nothing ran: an open meeting page reads again whether
            // its sound waits ([`Meetings::pass_failed`]).
            let _ = app.emit("meeting-pass-ended", Vec::<i64>::new());
            return;
        };
        // As the page has it now: a correction made since the pass
        // ended is newer than the view the pass made.
        let current = run
            .current
            .as_ref()
            .and_then(|made| thread_meetings.current().filter(|now| now.job == made.job));
        if let Some(view) = current {
            let _ = app.emit("meeting-transcript", &view);
        }
        let _ = app.emit("meeting-pass-ended", &run.changed);
    });
}

/// How often the sound of kept meetings waiting for their pass is checked
/// for a week that is up, while the app runs ([`start_pass_expiry`]).
const PASS_EXPIRY_EVERY: std::time::Duration = std::time::Duration::from_secs(60 * 60);

/// Delete the sound of kept meetings whose time waiting for their pass is
/// up ([`Meetings::expire_pass_audio`]) now, off the main thread, and again
/// every hour while the app runs, so an app left open for weeks keeps no
/// sound past its date. One folder listing when there is nothing to do.
pub(crate) fn start_pass_expiry(meetings: Meetings) {
    let spawned = std::thread::Builder::new()
        .name("pass-expiry".into())
        .spawn(move || loop {
            meetings.expire_pass_audio();
            std::thread::sleep(PASS_EXPIRY_EVERY);
        });
    if let Err(error) = spawned {
        tracing::warn!(%error, "meetings' sound is not being expired: its thread did not start");
    }
}

/// A meeting a crash left being rebuilt, as the Files page shows it while
/// it runs, the way it shows a file being heard.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RecoveryView {
    pub job: u64,
    /// What is being worked on, a sentence, where a file's name would be.
    pub name: &'static str,
    /// Audio heard so far, and in all, in milliseconds.
    pub done: u64,
    pub of: u64,
}

/// A recovery running: how far it has got, and the recording it is
/// hearing, which is not offered for deleting meanwhile.
#[derive(Debug, Default)]
struct RecoveryRun {
    done: u64,
    of: u64,
    hearing: Option<PathBuf>,
}

/// A meeting a crash left that could not be rebuilt, on the Files page
/// until its sound is deleted.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct UnrecoveredView {
    /// How [`meeting_unrecovered_delete`] names it.
    pub id: String,
    pub started_ms: u64,
    /// When its sound is deleted, for the page to write as `{date}`.
    pub deletes_on_ms: u64,
    pub sentence: &'static str,
    /// The button that deletes it now.
    pub delete: &'static str,
}

/// The meetings a crash left that could not be rebuilt, for the Files page.
#[tauri::command]
pub fn meeting_unrecovered(meetings: State<'_, Meetings>) -> Vec<UnrecoveredView> {
    meetings.unrecovered()
}

/// Delete the sound of the unrebuilt meeting `id` now. Says whether it went.
#[tauri::command]
pub fn meeting_unrecovered_delete(meetings: State<'_, Meetings>, id: String) -> bool {
    meetings.delete_unrecovered(&id)
}

/// The meeting a crash left being rebuilt now, if one is.
#[tauri::command]
pub fn meeting_running_recovery(meetings: State<'_, Meetings>) -> Option<RecoveryView> {
    meetings.running_recovery()
}

/// What becomes of a live meeting's sound once the meeting ends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AfterMeeting {
    /// In the library, with no pass to wait for (its pieces stopped
    /// partway, or the library could not mark the meeting), or its pass
    /// done, and recordings are not kept: the sound goes.
    Kept,
    /// Its words held by a quit for the next launch: the sound goes.
    Held,
    /// Thrown away, or nothing was kept: the sound goes.
    Discarded,
    /// Not safe anywhere else yet: the sound stays, for the next launch.
    Leave,
    /// In the library under `library_id`, its transcript marked `baseline`:
    /// the sound waits for its pass. `keep` when the person keeps
    /// recordings, so a recording that cannot wait for its pass is kept
    /// instead of let go of.
    Pass {
        library_id: i64,
        baseline: u64,
        keep: bool,
    },
    /// In the library under `library_id` with no pass to wait for, and the
    /// person keeps recordings: the sound stays, kept with the meeting.
    Store { library_id: i64 },
}

/// What becomes of a live meeting's sound once the library has kept the
/// meeting, under `id`, at its Finish: it waits for its pass, marked with
/// the turns as kept, unless its pieces stopped partway (a pass over them
/// would lose what came after) or the library cannot read the meeting back
/// to mark it; then it goes, as before there was a pass, or, while the
/// person keeps recordings (`keep`), stays with the meeting.
fn after_keeping(
    library: &crate::library::Library,
    sound: &Recording,
    id: i64,
    keep: bool,
) -> AfterMeeting {
    use macalla_core::meetings::{recording_fate, transcript_mark, PassState, RecordingFate};
    let whole = sound.dir().is_some() && sound.stopped().is_none();
    let now = unix_ms();
    let runs = recording_fate(
        PassState::NotRun {
            waiting_since_ms: now,
        },
        keep,
        now,
    ) == RecordingFate::RunPass;
    match library.meeting(id) {
        Ok(Some(kept)) if whole && runs => AfterMeeting::Pass {
            library_id: id,
            baseline: transcript_mark(&kept),
            keep,
        },
        // No pass for it; while recordings are kept, it stays as it is.
        _ if sound.dir().is_some()
            && recording_fate(PassState::Done, keep, now) == RecordingFate::KeepAudio =>
        {
            AfterMeeting::Store { library_id: id }
        }
        _ => AfterMeeting::Kept,
    }
}

/// Mark `recording` with what became of its meeting and remove it, unless
/// it is to stay. A delete that fails is logged; the recording is marked
/// first, so the next launch's sweep finishes it and never hears it again.
/// Returns whether it now waits for its pass: one whose pieces stopped as
/// it closed, or whose mark could not be written, goes instead.
fn settle_recording(recording: &Recording, after: AfterMeeting) -> bool {
    let state = match after {
        AfterMeeting::Kept => recording::State::Kept,
        AfterMeeting::Held => recording::State::Held,
        AfterMeeting::Discarded => recording::State::Discarded,
        AfterMeeting::Leave => {
            recording.close();
            tracing::warn!("kept a live meeting's sound: the library does not have the meeting");
            return false;
        }
        AfterMeeting::Store { library_id } => {
            store_with_meeting(recording, library_id);
            return false;
        }
        AfterMeeting::Pass {
            library_id,
            baseline,
            keep,
        } => {
            recording.close();
            if recording.stopped().is_none() {
                match recording.wait_for_pass(library_id, baseline, unix_ms()) {
                    Ok(()) => return true,
                    Err(error) => {
                        tracing::warn!(%error, "could not keep a live meeting's sound for its pass");
                    }
                }
            }
            if keep {
                store_with_meeting(recording, library_id);
                return false;
            }
            recording::State::Kept
        }
    };
    recording.close();
    if let Err(error) = recording.mark(state) {
        tracing::warn!(%error, "could not mark a live meeting's sound as finished");
    }
    if let Err(error) = recording.delete() {
        tracing::warn!(%error, "could not remove a live meeting's sound yet");
    }
    false
}

/// Close `recording` and keep it with library meeting `library_id`
/// ([`recording::State::Stored`]). A mark that fails leaves it as it was,
/// being kept under that id, for the next launch to find the meeting in the
/// library and keep it then: never deleted for want of a mark.
fn store_with_meeting(recording: &Recording, library_id: i64) {
    recording.close();
    if let Err(error) = recording.store(library_id) {
        tracing::warn!(%error, "could not keep a live meeting's sound with it; left for the next launch");
    }
}

/// Where the library meeting a recording was kept under is now, matched by
/// its id and its start, which the meeting was kept with
/// ([`Meetings::end`], [`recover`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WhereKept {
    InLibrary,
    InTrash,
    /// Erased for good, or another meeting has its id now (the library's
    /// file was made again), so nothing of it is left to keep the sound for.
    Erased,
    /// The library cannot say, or the recording names no meeting: never
    /// taken as erased.
    CannotTell,
}

fn where_kept(library: &crate::library::Library, found: &recording::Unfinished) -> WhereKept {
    let Some(id) = found.library_id() else {
        return WhereKept::CannotTell;
    };
    match library.whereabouts(id) {
        None => WhereKept::CannotTell,
        Some(None) => WhereKept::Erased,
        Some(Some(at)) if at.started_ms != found.started_ms() => WhereKept::Erased,
        Some(Some(at)) if at.in_trash => WhereKept::InTrash,
        Some(Some(_)) => WhereKept::InLibrary,
    }
}

/// A recording begun for a meeting that is gone: nothing is to be kept.
fn discard_recording(recording: &Recording) {
    settle_recording(recording, AfterMeeting::Discarded);
}

/// Write `held` as WebVTT into `dir`, under a name of its own for `at_ms`
/// (the next free millisecond if that one is taken), and say where.
/// Written to a temporary name, flushed to disk, then renamed, so a quit
/// cut short leaves either the whole file or an unfinished one that the
/// next launch removes, never half of one under the real name.
pub(crate) fn hold_for_next_launch(
    dir: &Path,
    held: &Held<'_>,
    at_ms: u64,
) -> std::io::Result<PathBuf> {
    std::fs::create_dir_all(dir)?;
    let suffix = if held.last_part_missing {
        LAST_PART_MISSING_SUFFIX
    } else {
        ""
    };
    let taken = |ms: u64| held_files(dir).iter().any(|file| file.at_ms == ms);
    let at_ms = (at_ms..).find(|&ms| !taken(ms)).unwrap_or(at_ms);
    let path = dir.join(format!("{HELD_PREFIX}{at_ms}{suffix}{HELD_EXTENSION}"));
    write_held(&path, held)?;
    Ok(path)
}

/// Write `held` as WebVTT to `path`, through a temporary name beside it,
/// flushed and then renamed, as [`hold_for_next_launch`] says: a new held
/// file, or one written again with a correction. A write, flush or rename
/// that fails removes the temporary file, so a failure leaves nothing
/// behind for the next launch to clear.
fn write_held(path: &Path, held: &Held<'_>) -> std::io::Result<()> {
    use std::io::Write;
    let name = path
        .file_name()
        .ok_or_else(|| std::io::Error::other("a held meeting's path has no file name"))?;
    let mut unfinished_name = name.to_os_string();
    unfinished_name.push(UNFINISHED_EXTENSION);
    let unfinished = path.with_file_name(unfinished_name);
    let mut text = macalla_core::vtt::write(held.turns);
    if let Some(notes) = held.notes {
        let note = format!("\n{NOTES_NOTE}\n{}\n", notes_line(notes));
        text.insert_str("WEBVTT\n".len(), &note);
    }
    if let Some(sentence) = held.ended_early {
        let note = format!("\n{ENDED_EARLY_NOTE}\n{}\n", one_line(sentence));
        text.insert_str("WEBVTT\n".len(), &note);
    }
    let written = std::fs::File::create(&unfinished).and_then(|mut file| {
        file.write_all(text.as_bytes())?;
        file.sync_all()?;
        drop(file);
        std::fs::rename(&unfinished, path)
    });
    if written.is_err() {
        let _ = std::fs::remove_file(&unfinished);
    }
    written
}

/// Write the held meeting at `path` again as `view` now has it, after a
/// correction. What the file said about how the meeting ended stays: a last
/// part missing is in its name, and is then the sentence the page shows,
/// never a note; any other reason is the note the page's sentence came from.
fn rewrite_held(path: &Path, view: &MeetingView, notes: Option<&str>) -> std::io::Result<()> {
    let last_part_missing = path
        .file_name()
        .and_then(|name| name.to_str())
        .and_then(|name| name.strip_suffix(HELD_EXTENSION))
        .is_some_and(|stem| stem.ends_with(LAST_PART_MISSING_SUFFIX));
    let turns = vtt_turns(view);
    let held = Held {
        turns: &turns,
        last_part_missing,
        ended_early: if last_part_missing {
            None
        } else {
            view.ended_early.as_deref()
        },
        notes,
    };
    write_held(path, &held)
}

/// Keep held meeting `view`, which a quit cut short at `at_ms`, in
/// `library` with its `notes`, unless a live meeting ending at `at_ms` is
/// there already: it was kept at an earlier launch. Its id there, if it is
/// there, and whether everything the held file holds is there. Empty notes
/// in the library are taken as never written, so held notes go in.
fn keep_held(
    library: &crate::library::Library,
    at_ms: u64,
    view: &MeetingView,
    notes: Option<&str>,
) -> (Option<i64>, bool) {
    match library.live_ended_at(at_ms) {
        None => (None, false),
        // Kept at an earlier launch. Its notes go in now if they did not
        // then; notes the library has are newer, and stay.
        Some(Some(id)) => match notes.filter(|notes| !notes.is_empty()) {
            None => (Some(id), true),
            Some(notes) => match library.meeting(id) {
                Ok(Some(kept)) if kept.notes.is_empty() => (Some(id), library.set_notes(id, notes)),
                Ok(Some(_)) => (Some(id), true),
                Ok(None) | Err(_) => (Some(id), false),
            },
        },
        Some(None) => {
            let turns = vtt_turns(view);
            let heard = turns.last().map_or(0, |turn| turn.end_ms);
            // Its last part was still being heard when the quit's time ran
            // out: cut short, as a meeting a crash left is. Why its voices
            // were lost is not kept: the held file does not carry it, and
            // the Cut short notice shows.
            let Some(id) = library.keep_cut_short(
                at_ms.saturating_sub(heard),
                at_ms,
                (&turns, &view.voices),
                None,
            ) else {
                return (None, false);
            };
            let notes_kept = match notes.filter(|notes| !notes.is_empty()) {
                Some(notes) => library.set_notes(id, notes),
                None => true,
            };
            (Some(id), notes_kept)
        }
    }
}

/// `text` on one line, and never able to end a `NOTE` block or read as a
/// timing line.
fn one_line(text: &str) -> String {
    text.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .replace("-->", "->")
}

/// The notes a held meeting carries, from its `NOTE` block, if it has one.
/// A file held before notes were held has none, and reads as before.
fn held_notes(text: &str) -> Option<String> {
    let mut lines = text.lines();
    lines.find(|line| *line == NOTES_NOTE)?;
    serde_json::from_str(lines.next()?).ok()
}

/// `notes` as one line of a `NOTE` block that reads back exactly: a JSON
/// string, so line breaks and blank lines are escapes, with every `>`
/// escaped too, so no `-->` can end up in it to read as a cue's timing.
fn notes_line(notes: &str) -> String {
    serde_json::to_string(notes)
        .unwrap_or_default()
        .replace('>', "\\u003e")
}

/// Why a held meeting stopped early, from its `NOTE` block, if it has one.
fn ended_early_note(text: &str) -> Option<String> {
    let mut lines = text.lines();
    lines.find(|line| *line == ENDED_EARLY_NOTE)?;
    lines
        .next()
        .map(str::to_string)
        .filter(|line| !line.is_empty())
}

/// Every held meeting in `dir`, oldest first.
fn held_files(dir: &Path) -> Vec<HeldFile> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut found: Vec<HeldFile> = entries
        .filter_map(|entry| {
            let path = entry.ok()?.path();
            let name = path.file_name()?.to_str()?;
            let stem = name
                .strip_prefix(HELD_PREFIX)?
                .strip_suffix(HELD_EXTENSION)?;
            let (at, last_part_missing) = match stem.strip_suffix(LAST_PART_MISSING_SUFFIX) {
                Some(at) => (at, true),
                None => (stem, false),
            };
            Some(HeldFile {
                at_ms: at.parse().ok()?,
                path,
                last_part_missing,
            })
        })
        .collect();
    found.sort_by(|a, b| (a.at_ms, &a.path).cmp(&(b.at_ms, &b.path)));
    found
}

/// Remove held files a quit began and never finished writing.
fn remove_unfinished_writes(dir: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for path in entries.filter_map(|entry| entry.ok().map(|entry| entry.path())) {
        let unfinished = path
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| {
                name.starts_with(HELD_PREFIX) && name.ends_with(UNFINISHED_EXTENSION)
            });
        if unfinished {
            if let Err(error) = std::fs::remove_file(&path) {
                tracing::warn!(%error, "could not remove an unfinished held meeting");
            }
        }
    }
}

/// A view's turns as the VTT file carries them: each speaker as data, the
/// English "You" and "Others", never as the page shows them. What the library
/// keeps and a held meeting is written from, so a voice's name is not in it;
/// what is written out for a person is [`spoken_turns`].
fn vtt_turns(view: &MeetingView) -> Vec<macalla_core::vtt::Turn> {
    view.turns
        .iter()
        .map(|turn| macalla_core::vtt::Turn {
            speaker: turn.speaker.clone(),
            start_ms: turn.start_ms,
            end_ms: turn.end_ms,
            text: turn.text.clone(),
        })
        .collect()
}

/// A view's turns as saving them for a person says them: [`vtt_turns`] with
/// each voice's name, or "Speaker {n}", for the speaker where a turn has one.
/// WebVTT and SRT are written from these, and a summary's transcript is
/// sent from the same names.
fn spoken_turns(view: &MeetingView) -> Vec<macalla_core::vtt::Turn> {
    view.turns
        .iter()
        .map(|turn| macalla_core::vtt::Turn {
            speaker: turn.spoken_by().map(str::to_string),
            start_ms: turn.start_ms,
            end_ms: turn.end_ms,
            text: turn.text.clone(),
        })
        .collect()
}

/// The turns a summary is made from: the transcript with each voice's name,
/// as it is written out.
fn summary_turns(view: &MeetingView) -> Vec<macalla_core::vtt::Turn> {
    spoken_turns(view)
}

/// A live meeting as the page shows it: named as one, with its speakers
/// through the catalogue.
fn live_view(job: u64, meeting: MeetingTranscript) -> MeetingView {
    view_of(job, crate::meeting_words::NAME.to_string(), meeting, true)
}

/// A session error as the page says it: a sentence. `NothingHeard` and
/// `Stopped` keep their own wording, said in terms of a file rather than
/// `crate::say::report`'s more general ones. A decode failure
/// (`macalla_session::decode_file`) wraps `macalla_platform::decode`'s own
/// `Error::Audio`, whose sentence ("The microphone could not be used.") is
/// written for capture, not for a file with nothing microphone-shaped about
/// it, so that gets its own words here too, logged the same way. Every
/// other variant goes through `report`, logged there since nothing has
/// logged it yet.
fn say(error: macalla_session::Error) -> String {
    use macalla_platform::Error::Audio;
    use macalla_session::Error::{NothingHeard, Platform, Stopped};
    match &error {
        NothingHeard => "Nothing was heard in this recording.".to_string(),
        Stopped => "Stopped. Nothing from this file was kept.".to_string(),
        Platform(Audio(_)) => {
            crate::say::report(&error);
            "This recording could not be read as audio.".to_string()
        }
        _ => crate::say::report(&error),
    }
}

/// Said when the cleanup choice is no longer the one the page showed.
const CHOICE_CHANGED: &str = "Your Enhancement choice changed after this page showed where the text would go, so nothing was sent. Check the page, then try again.";

/// Refuse to send anything unless the cleanup choice is still the one the page
/// showed. Compared by fingerprint, not by label: two servers can both read
/// "Your server", a pool's label is cut short, and a changed model keeps it.
pub(crate) fn same_choice(shown: &str, now: &str) -> Result<(), String> {
    if shown == now {
        Ok(())
    } else {
        Err(CHOICE_CHANGED.to_string())
    }
}

/// A file to a meeting, with no Tauri in it: open the file, hear a recording
/// on the lent tools, and tidy it when `tidy_with` is the cleanup choice the
/// page showed ([`MeetingTools::tidy_choice`]). `lend` is asked only when an
/// engine or the cleanup provider is needed, and again for tidying after
/// hearing, so a choice changed while a long file was heard is not missed.
///
/// `hold` marks the job as holding a borrowed model, or no longer, and says
/// `false` once the job has been told to stop. Only hearing holds one: a
/// recording is decoded before the engine is borrowed, and tidying lets the
/// engine go before its first request, so quitting never waits on a decode or
/// on a request.
pub(crate) fn run_job(
    job: u64,
    path: &Path,
    tidy_with: Option<&str>,
    lend: &dyn Fn() -> Option<MeetingTools>,
    hold: &dyn Fn(bool) -> bool,
    on_progress: &mut dyn FnMut(ProgressEvent),
    stop: &AtomicBool,
) -> Result<MeetingView, String> {
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    let heard = match meeting::open_file(path).map_err(say)? {
        MeetingFile::Transcript(meeting) => HeardMeeting {
            meeting,
            separation_dropped: None,
        },
        MeetingFile::Recording => {
            // Said before a long decode, not after it.
            if lend().is_none() {
                return Err(NO_ENGINE.to_string());
            }
            let samples = meeting::decode_recording(path).map_err(say)?;
            if stop.load(Ordering::Relaxed) || !hold(true) {
                return Err(say(macalla_session::Error::Stopped));
            }
            let heard = match lend() {
                Some(lent) => meeting::transcribe_samples(
                    &lent,
                    samples,
                    &mut |p| {
                        on_progress(ProgressEvent {
                            job,
                            phase: "hearing",
                            done: p.done_ms,
                            of: p.of_ms,
                        })
                    },
                    stop,
                )
                .map_err(say),
                None => Err(NO_ENGINE.to_string()),
            };
            hold(false);
            heard?
        }
    };
    let voices_lost = heard.separation_dropped.map(VoicesLost::from);
    let meeting = heard.meeting;
    let Some(shown) = tidy_with else {
        let mut view = view_of(job, name, meeting, false);
        view.voices_lost = voices_lost;
        return Ok(view);
    };
    let lent = lend().ok_or_else(|| NO_SESSION.to_string())?;
    if let Some(reason) = lent.tidy_unavailable() {
        return Err(reason.to_string());
    }
    let tools = lent.into_tidy().ok_or_else(|| CLEANUP_OFF.to_string())?;
    same_choice(shown, tools.fingerprint())?;
    let destination = tools.destination().to_string();
    let tidied = meeting::tidy(
        &tools,
        &meeting,
        &mut |p| {
            on_progress(ProgressEvent {
                job,
                phase: "tidying",
                done: p.done as u64,
                of: p.of as u64,
            })
        },
        stop,
    )
    .map_err(say)?;
    let mut view = view_of(job, name, tidied.meeting, false);
    view.voices_lost = voices_lost;
    view.tidied = Some(TidiedView {
        destination,
        parts: tidied.parts,
        unchanged: tidied.unchanged,
    });
    Ok(view)
}

/// Where a quote was said, as the page shows it: the turn's speaker as the
/// page shows them, from `turns`, and when the turn starts; the time alone for
/// a turn with no speaker.
fn said_view(said: Option<&macalla_core::meeting_summary::Said>, turns: &[TurnView]) -> String {
    let Some(said) = said else {
        return crate::meetings_words::FROM_NOTES.to_string();
    };
    let time = clock(said.start_ms);
    match turns.get(said.turn).and_then(|turn| turn.label.as_deref()) {
        Some(speaker) => crate::meeting_words::quote_said_by(speaker, &time),
        None => crate::meeting_words::quote_said_at(&time),
    }
}

/// A summary's parts as the page shows them. `turns` are the meeting's, the
/// ones that were summarised, which each item's turn indexes.
fn part_views(
    parts: Vec<macalla_core::meeting_summary::PartSummary>,
    turns: &[TurnView],
) -> Vec<PartView> {
    parts
        .into_iter()
        .map(|part| match part.lists {
            Ok(lists) => lists_view(part.start_ms, part.end_ms, lists, turns),
            Err(error) => failed_part(part.start_ms, part.end_ms, crate::say::report_core(&error)),
        })
        .collect()
}

/// A summary as the library kept it, as the page shows it. Why a part
/// failed is not kept, so a failed part says only that it was not
/// summarised.
pub(crate) fn kept_part_views(
    parts: &[macalla_core::meetings::SummaryPart],
    turns: &[TurnView],
) -> Vec<PartView> {
    parts
        .iter()
        .map(|part| match &part.lists {
            Some(lists) => lists_view(part.start_ms, part.end_ms, lists.clone(), turns),
            None => failed_part(
                part.start_ms,
                part.end_ms,
                crate::meeting_words::PART_NOT_SUMMARISED.to_string(),
            ),
        })
        .collect()
}

fn lists_view(
    start_ms: u64,
    end_ms: u64,
    lists: macalla_core::meeting_summary::PartLists,
    turns: &[TurnView],
) -> PartView {
    let points = |points: Vec<macalla_core::meeting_summary::Point>| {
        points
            .into_iter()
            .map(|point| ItemView {
                said: said_view(point.said.as_ref(), turns),
                turn: point.said.as_ref().map_or(0, |said| said.turn),
                from_notes: point.said.is_none(),
                text: point.text,
                quote: point.quote,
                owner: None,
            })
            .collect()
    };
    PartView {
        start_ms,
        end_ms,
        key_points: points(lists.key_points),
        decisions: points(lists.decisions),
        action_items: lists
            .action_items
            .into_iter()
            .map(|item| ItemView {
                said: said_view(item.said.as_ref(), turns),
                turn: item.said.as_ref().map_or(0, |said| said.turn),
                from_notes: item.said.is_none(),
                text: item.text,
                quote: item.quote,
                owner: item.owner,
            })
            .collect(),
        dropped: lists.dropped.len(),
        notes_shortened: lists.notes.shortened,
        error: None,
    }
}

fn failed_part(start_ms: u64, end_ms: u64, error: String) -> PartView {
    PartView {
        start_ms,
        end_ms,
        key_points: Vec::new(),
        decisions: Vec::new(),
        action_items: Vec::new(),
        dropped: 0,
        notes_shortened: false,
        error: Some(error),
    }
}

/// Said when `meeting_open_file` is asked for a path the panel or a drop did
/// not give it. Never repeats the path: see the module doc on
/// [`ChosenFiles`].
const NOT_CHOSEN: &str = "Choose the file again, or drop it on this page.";

/// Open the file at `path` on a thread of its own and hear it, or read it,
/// and tidy it when `tidy_with` is the cleanup choice the page showed.
/// Returns the job's number at once; the result arrives as
/// `meeting-transcript`, a failure or a stop as `meeting-error`, and progress
/// as `meeting-progress`.
///
/// Refused, before anything else, unless `path` is one the open panel
/// ([`meeting_choose_file`]) or a drop on the main window recorded: the page
/// only ever shows what it was given by one of those, so this is the one
/// place a path from the page is trusted. `ChosenFiles::take` is one-shot, so
/// the same path must be chosen or dropped again to be opened twice.
///
/// Not `async`, on purpose: a plain command runs on the main thread, and so
/// does `RunEvent::Exit`, so quitting cannot land between `begin` and
/// `attach` and miss a thread that holds a model.
#[tauri::command]
pub fn meeting_open_file(
    app: AppHandle<Wry>,
    meetings: State<'_, Meetings>,
    dictator: State<'_, Dictator>,
    chosen: State<'_, ChosenFiles>,
    path: String,
    tidy_with: Option<String>,
) -> Result<u64, CommandError> {
    let Some(path) = chosen.take(Path::new(&path)) else {
        tracing::debug!(%path, "refused a path not chosen through the panel or a drop");
        return Err(CommandError::from(NOT_CHOSEN));
    };
    let (job, stop) = meetings.begin()?;
    let meetings_for_thread = meetings.inner().clone();
    let dictator = dictator.inner().clone();
    let spawned = std::thread::Builder::new()
        .name("macalla-meeting".into())
        .spawn(move || {
            let lend = || dictator.meeting_tools_loaded();
            let hold = |holds: bool| meetings_for_thread.holding_model(job, holds);
            let mut progress = |event: ProgressEvent| {
                let _ = app.emit("meeting-progress", event);
            };
            let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                run_job(
                    job,
                    &path,
                    tidy_with.as_deref(),
                    &lend,
                    &hold,
                    &mut progress,
                    &stop,
                )
            }))
            .unwrap_or_else(|_| Err(WENT_WRONG.to_string()));
            meetings_for_thread.finish(job, outcome, |ending| emit_ending(&app, ending));
        });
    match spawned {
        Ok(thread) => {
            meetings.attach(job, thread);
            Ok(job)
        }
        Err(e) => {
            tracing::warn!(error = %e, "could not start a thread for a file job");
            meetings.end(job, None);
            Err("Could not start working on this file. Try again.".into())
        }
    }
}

/// The system's open panel, for one file or several. Empty if the person
/// cancelled; otherwise the chosen paths, recorded in `chosen` as one choice
/// so `meeting_open_file` or `meeting_batch_start` will accept them, and
/// returned to the page to show and to pass back: one opens as the current
/// meeting, several start a batch. No filter: anything but a `.vtt`, `.txt`
/// or `.srt` is tried as a recording, and a filter would hide one that works.
///
/// `async`, so the panel (`pick_files`'s callback runs on the platform's own
/// event loop) never blocks the main thread, which a plain command runs on
/// and which macOS can deadlock if a modal panel blocks it. The callback
/// replies over a channel this command awaits.
#[tauri::command(async)]
pub async fn meeting_choose_file(
    app: AppHandle<Wry>,
    chosen: State<'_, ChosenFiles>,
) -> Result<Vec<String>, CommandError> {
    let (tx, mut rx) = tauri::async_runtime::channel(1);
    app.dialog()
        .file()
        .set_title(crate::meeting_words::CHOOSE_TITLE)
        .pick_files(move |picked| {
            let _ = tx.blocking_send(picked);
        });
    // `recv` gives `None` only if the sender was dropped without sending --
    // the panel's callback never ran -- which is not the same as the person
    // cancelling (`Some(None)`), and worth telling apart in the log.
    let picked = match rx.recv().await {
        Some(picked) => picked,
        None => {
            tracing::debug!("the file panel closed without an answer");
            None
        }
    };
    let Some(picked) = picked else {
        return Ok(Vec::new());
    };
    let paths: Vec<PathBuf> = picked
        .into_iter()
        .filter_map(|file| file.into_path().ok())
        .collect();
    let recorded = chosen.record_all(&paths);
    if recorded.is_empty() {
        return Err("Could not use the chosen file.".into());
    }
    Ok(recorded
        .into_iter()
        .map(|path| path.display().to_string())
        .collect())
}

/// Which choice writes a summary, so a sentence about it names the right one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SummaryChoiceKind {
    /// The optional notes model on the person's own server.
    NotesModel,
    /// The Enhancement choice, also where nothing at all is chosen.
    Enhancement,
}

impl SummaryChoiceKind {
    /// Shown when no summary can be built with this choice.
    pub(crate) fn needs_provider(self) -> &'static str {
        match self {
            Self::NotesModel => crate::meetings_words::SUMMARY_NEEDS_NOTES_MODEL,
            Self::Enhancement => crate::meetings_words::SUMMARY_NEEDS_PROVIDER,
        }
    }
}

/// [`same_choice`] for a summary: refused in words that name neither choice,
/// since the person may have changed only one of them.
pub(crate) fn same_summary_choice(shown: &str, now: &str) -> Result<(), String> {
    if shown == now {
        Ok(())
    } else {
        Err(crate::meetings_words::CHOICE_CHANGED_SUMMARY.to_string())
    }
}

/// What a summary is written with: the notes model when one is chosen
/// ([`HistoryHandle::notes_model_choice`]) and it is still offered, the
/// cleanup choice otherwise.
/// Every summary and every line saying who will write one reads this, so the
/// fingerprint a page shows and the one a summary checks are the same.
pub(crate) fn summary_config(
    history: &HistoryHandle,
) -> Vec<macalla_session::choice::EnhancerChoice> {
    summary_plan(history).1
}

/// Which choice [`summary_config`] reads, for sentences about it.
pub(crate) fn summary_kind(history: &HistoryHandle) -> SummaryChoiceKind {
    summary_plan(history).0
}

/// [`summary_config`] and the kind of choice it came from, read together so
/// the words and the choice cannot disagree.
pub(crate) fn summary_plan(
    history: &HistoryHandle,
) -> (
    SummaryChoiceKind,
    Vec<macalla_session::choice::EnhancerChoice>,
) {
    let notes = history
        .notes_model_choice()
        // A tag the app no longer offers is left behind: summaries fall
        // back to the cleanup choice instead of calling a model nobody
        // can pick any more.
        .filter(|notes| macalla_session::choice::notes_model(&notes.model).is_some())
        .map(|notes| macalla_session::choice::NotesChoice {
            address: notes.address,
            model: notes.model,
        });
    let kind = if notes.is_some() {
        SummaryChoiceKind::NotesModel
    } else {
        SummaryChoiceKind::Enhancement
    };
    let choices = macalla_session::choice::summary_enhancers(
        notes.as_ref(),
        &crate::dictation::cleanup_choice(history),
    );
    (kind, choices)
}

/// The summariser the summary choice builds ([`summary_config`]): what the
/// destinations line shows and the fingerprint a page passes back when it
/// asks for a summary.
pub(crate) fn summary_summariser(
    history: &HistoryHandle,
    keys: &dyn macalla_platform::secrets::SecretStore,
) -> Result<Summariser, macalla_session::Error> {
    Summariser::build(&summary_config(history), keys)
}

/// Summarise the current meeting with the summary choice ([`summary_config`]),
/// on a thread of its own, sending it only while that choice is still
/// `choice`, the one the page showed.
/// The result arrives as `meeting-summary` with the meeting, kept in memory
/// beside it; a failure as `meeting-error`, and progress, each part as it
/// starts and finishes, as `summary-progress`. A stop that lands while a part
/// is out ends it as stopped, even if that reply still arrives; only a stop
/// that lands after the last reply came back keeps the summary.
#[tauri::command]
pub fn meeting_summarise(
    app: AppHandle<Wry>,
    meetings: State<'_, Meetings>,
    history: State<'_, HistoryHandle>,
    choice: String,
) -> Result<u64, CommandError> {
    let plan = summary_plan(&history);
    let (job, stop, current) = meetings.begin_summary()?;
    run_summary(app, &meetings, plan, choice, (job, stop, current))
}

/// Summarise meeting `id` in the library, as `meeting_summarise` does the
/// Files page's meeting, with the same events: the Files page's meeting when
/// it is that one, otherwise the meeting as the library keeps it, where the
/// summary is kept. `meeting-summary` carries the meeting's `library_id`.
#[tauri::command]
pub fn library_summarise(
    app: AppHandle<Wry>,
    meetings: State<'_, Meetings>,
    history: State<'_, HistoryHandle>,
    id: i64,
    choice: String,
) -> Result<u64, CommandError> {
    let plan = summary_plan(&history);
    let begun = meetings.begin_library_summary(id)?;
    run_summary(app, &meetings, plan, choice, begun)
}

/// Run summary job `job` of `current` on a thread of its own.
fn run_summary(
    app: AppHandle<Wry>,
    meetings: &State<'_, Meetings>,
    (kind, choices): (
        SummaryChoiceKind,
        Vec<macalla_session::choice::EnhancerChoice>,
    ),
    choice: String,
    (job, stop, current): (u64, Arc<AtomicBool>, MeetingView),
) -> Result<u64, CommandError> {
    let meetings_for_thread = meetings.inner().clone();
    let spawned = std::thread::Builder::new()
        .name("macalla-summary".into())
        .spawn(move || {
            let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let summariser = Summariser::build(&choices, &SystemSecrets::new())
                    .map_err(|error| crate::say::report_summary(kind, &error))?;
                same_summary_choice(&choice, summariser.fingerprint())?;
                meetings_for_thread.summary_built(job, summariser.destination(), summariser.pace());
                let notes = meetings_for_thread.notes_of(current.library_id);
                let mut progress = |p: macalla_core::meeting_summary::PartProgress| {
                    let event = summary_progress(current.job, p);
                    meetings_for_thread.summary_progressed(job, event.clone());
                    let _ = app.emit("summary-progress", event);
                };
                let view =
                    summarised_view(&summariser, kind, &current, &notes, &mut progress, &stop);
                // Whatever came back, including a stop or a failure: requests
                // were made, and what they taught is worth keeping.
                tauri::Manager::state::<HistoryHandle>(&app).save_learned();
                view
            }))
            .unwrap_or_else(|_| Err(WENT_WRONG.to_string()));
            meetings_for_thread.finish_summary(job, outcome, |ending| emit_ending(&app, ending));
        });
    match spawned {
        Ok(thread) => {
            meetings.attach(job, thread);
            Ok(job)
        }
        Err(e) => {
            tracing::warn!(error = %e, "could not start a thread for a summary job");
            meetings.end_summary(job, None);
            Err("Could not start the summary. Try again.".into())
        }
    }
}

/// `current` summarised by `summariser`, with `notes`, as the meeting it
/// becomes: the summary's thread's work once its summariser is built
/// ([`run_summary`]), apart from the app so a test can run it. A stop after
/// the last reply came back keeps the summary: the session says Stopped
/// for a stop seen while any part was out, and that is [`SUMMARY_STOPPED`],
/// which keeps nothing.
fn summarised_view(
    summariser: &Summariser,
    kind: SummaryChoiceKind,
    current: &MeetingView,
    notes: &str,
    on_progress: &mut dyn FnMut(macalla_core::meeting_summary::PartProgress),
    stop: &AtomicBool,
) -> Result<MeetingView, String> {
    let turns = summary_turns(current);
    let parts = summariser
        .summarise(&turns, notes, on_progress, stop)
        .map_err(|error| match error {
            macalla_session::Error::Stopped => SUMMARY_STOPPED.to_string(),
            other => crate::say::report_summary(kind, &other),
        })?;
    let mut view = current.clone();
    view.summary_parts = Some(
        parts
            .iter()
            .map(macalla_core::meetings::SummaryPart::from_part)
            .collect(),
    );
    view.summary = Some(part_views(parts, &view.turns));
    view.summary_by = Some(summariser.destination().to_string());
    Ok(view)
}

/// Said when Copy, or any of the Save commands, is asked for with no
/// meeting kept.
const NOTHING_KEPT: &str = "There is no file on the Files page.";

/// A meeting in the library as a summary job reads it, numbered `job`
/// because it is on no page under a number of its own.
fn library_view(job: u64, meeting: macalla_core::meetings::Meeting) -> MeetingView {
    let live = meeting.origin == macalla_core::meetings::Origin::Live;
    let named_speakers = meeting.turns.iter().any(|turn| turn.speaker.is_some());
    MeetingView {
        job,
        revision: 0,
        name: meeting.title,
        turns: turn_views(meeting.turns, &meeting.voices, &meeting.voice_names, live),
        named_speakers,
        audio_ms: None,
        tidied: None,
        summary: None,
        summary_by: None,
        summary_out_of_date: false,
        summary_notes_changed: false,
        ended_early: None,
        held: None,
        cut_short: meeting.cut_short,
        library_id: Some(meeting.id),
        notes: String::new(),
        live,
        summary_parts: None,
        voices: meeting.voices,
        voices_lost: meeting.voices_lost,
    }
}

/// The meeting as plain text: the person's notes under their heading when
/// there are any, then one turn per paragraph, with its speaker's name in
/// front when it has one. What Copy and Save as text give.
fn transcript_text(view: &MeetingView) -> String {
    text_with_notes(&view.notes, &view.turns)
}

/// `notes` under [`crate::meeting_words::MY_NOTES`], a blank line, then
/// [`turns_text`]: the library's Copy writes the same. Notes that are empty
/// or only whitespace leave the turns alone.
pub(crate) fn text_with_notes(notes: &str, turns: &[TurnView]) -> String {
    let notes = notes.trim();
    if notes.is_empty() {
        return turns_text(turns);
    }
    let heading = crate::meeting_words::MY_NOTES;
    if turns.is_empty() {
        return format!("{heading}\n\n{notes}");
    }
    format!("{heading}\n\n{notes}\n\n{}", turns_text(turns))
}

/// Turns as plain text, as [`transcript_text`] writes a meeting.
pub(crate) fn turns_text(turns: &[TurnView]) -> String {
    turns
        .iter()
        .map(|turn| match turn.spoken_by() {
            Some(name) => format!("{name}: {}", turn.text),
            None => turn.text.clone(),
        })
        .collect::<Vec<_>>()
        .join("\n\n")
}

/// The meeting as WebVTT: the person's notes in a `NOTE` block, when there
/// are any, then each turn with its times and its speaker as data.
fn vtt_text(view: &MeetingView) -> String {
    macalla_core::vtt::write_with_notes(
        crate::meeting_words::MY_NOTES,
        &view.notes,
        &spoken_turns(view),
    )
}

/// A format a transcript can be saved in: the file's extension, the choice
/// as the page names it, and how the meeting is written in it.
pub(crate) struct Format {
    pub extension: &'static str,
    pub label: &'static str,
    pub render: fn(&MeetingView) -> String,
}

/// The meeting as SRT: each turn with its times, from the same turns as
/// WebVTT. SRT has no place for notes, so they are left out
/// ([`crate::meeting_words::SRT_LEAVES_OUT_NOTES`] tells the person).
fn srt_text(view: &MeetingView) -> String {
    macalla_core::srt::write(&spoken_turns(view))
}

/// Every format a transcript can be saved in, in the order the Files card
/// offers them, the first its default. The card's one choice drives both
/// the current meeting's Save button (`meeting_save`) and a batch
/// (`meeting_batch_start`), so both look a format up here and nowhere else.
pub(crate) const FORMATS: &[Format] = &[
    Format {
        extension: "txt",
        label: crate::meeting_words::FORMAT_TEXT,
        render: transcript_text,
    },
    Format {
        extension: "vtt",
        label: crate::meeting_words::FORMAT_VTT,
        render: vtt_text,
    },
    Format {
        extension: "srt",
        label: crate::meeting_words::FORMAT_SRT,
        render: srt_text,
    },
    Format {
        extension: "md",
        label: crate::meeting_words::FORMAT_MARKDOWN,
        render: meeting_markdown,
    },
];

/// A format by its extension, as the page passes it back.
fn format_by_extension(extension: &str) -> Option<&'static Format> {
    FORMATS.iter().find(|f| f.extension == extension)
}

/// Write `text` to a new `.{extension}` file in `dir`, named for the meeting
/// and the date, with a counter when the day already has one
/// ([`macalla_session::output::write_new`]): nothing is overwritten, and a
/// write that fails part of the way leaves nothing behind. A name starting
/// with a dot is not a hidden file here.
fn save_new(
    dir: &Path,
    name: &str,
    date: &str,
    extension: &str,
    text: &str,
) -> std::io::Result<PathBuf> {
    // "{name} transcript {date}", or just "transcript {date}" when the file
    // gives no usable name, so it never reads "transcript transcript".
    let base = Path::new(name)
        .file_stem()
        .map(|stem| stem.to_string_lossy().trim_start_matches('.').to_string())
        .filter(|stem| !stem.trim().is_empty())
        .map_or_else(
            || format!("transcript {date}"),
            |stem| format!("{stem} transcript {date}"),
        );
    macalla_session::output::write_new(dir, &base, extension, text.as_bytes())
}

/// Correct turn `index` of meeting `job` by hand, and return the meeting as
/// kept, for the page to show. The turn keeps its time and speaker; Copy and
/// Save read the corrected words. A summary already written is kept,
/// marked out of date. Refused with a sentence, and nothing changed, for
/// words that are all whitespace, a meeting no longer on the page, a turn it
/// does not have, a turn whose words are no longer `before` (the words its
/// Edit box opened on), and a held meeting whose file cannot be written
/// again. See [`Meetings::correct_turn`]. Not the person deciding to keep a held meeting:
/// its file stays until they copy, save or clear it.
#[tauri::command]
pub fn meeting_edit_turn(
    meetings: State<'_, Meetings>,
    job: u64,
    index: usize,
    before: String,
    text: String,
) -> Result<MeetingView, CommandError> {
    Ok(meetings.correct_turn(job, index, &before, &text)?)
}

/// Whether the hand correction just saved for one turn looks like a single
/// mishearing worth offering to the dictionary, and if so, what to offer:
/// the core's own rule plus the one check that needs the dictionary itself
/// (`crate::dictionary::correction_offer`). `old` is the turn's text before
/// the correction, as the page held it; `new` is what `meeting_edit_turn`
/// returned for it. Nothing here reads or writes the meeting; only the
/// dictionary file.
#[tauri::command]
pub fn meeting_correction_offer(
    app: AppHandle<Wry>,
    old: String,
    new: String,
) -> Result<Option<macalla_core::dictionary::Offer>, CommandError> {
    crate::dictionary::correction_offer(&crate::commands::dictionary_path(&app)?, &old, &new)
}

/// Put the kept meeting's text on the clipboard.
#[tauri::command]
pub fn meeting_copy(meetings: State<'_, Meetings>) -> Result<(), CommandError> {
    use macalla_platform::paste::{Clipboard, SystemClipboard};
    let (_, text) =
        export_text(&meetings, transcript_text).ok_or_else(|| CommandError::from(NOTHING_KEPT))?;
    SystemClipboard::new().and_then(|mut clipboard| clipboard.write_text(&text))?;
    meetings.let_go_of_held();
    Ok(())
}

/// The kept meeting's name and its text as `render` writes it, with the
/// notes it has now ([`Meetings::current_for_export`]); `None` when no
/// meeting is kept. Copy and Save both come through here, so neither can
/// write a meeting without its notes.
fn export_text(
    meetings: &Meetings,
    render: fn(&MeetingView) -> String,
) -> Option<(String, String)> {
    let view = meetings.current_for_export()?;
    let text = render(&view);
    Some((view.name, text))
}

/// Save the kept meeting: no meeting kept refuses with [`NOTHING_KEPT`];
/// otherwise `format` renders it and [`save_new`] writes it to a new file
/// in Downloads named for the meeting, today's date and the format's
/// extension, and the meeting stops being held for a quit that offered it
/// back. Says where the file went.
fn save_kept(
    app: &AppHandle<Wry>,
    meetings: &State<'_, Meetings>,
    format: &Format,
) -> Result<String, CommandError> {
    use tauri::Manager;
    let (name, text) =
        export_text(meetings, format.render).ok_or_else(|| CommandError::from(NOTHING_KEPT))?;
    let dir = app
        .path()
        .download_dir()
        .or_say(crate::meeting_words::DOWNLOADS_NOT_FOUND)?;
    let saved = save_new(
        &dir,
        &name,
        &crate::dictionary::today(),
        format.extension,
        &text,
    )
    .or_say(crate::meeting_words::COULD_NOT_SAVE_FILE)?;
    meetings.let_go_of_held();
    Ok(saved.display().to_string())
}

/// Where one file of a batch has got.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RowState {
    Waiting,
    /// Opened, or decoded, and not yet heard.
    Opening,
    /// Heard this far, in milliseconds of audio.
    Hearing {
        done: u64,
        of: u64,
    },
    Done,
    Failed,
    /// Stopped while heard, or still waiting when the batch was stopped.
    Stopped,
}

/// One file of a batch: its name, where it has got, where its transcript
/// went, or why it has none. Never the transcript itself.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Row {
    name: String,
    state: RowState,
    saved: Option<PathBuf>,
    /// Why it failed or was stopped, a sentence.
    why: Option<String>,
}

/// A batch: its job and its files, in the order given.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Batch {
    job: u64,
    rows: Vec<Row>,
    running: bool,
    stopping: bool,
}

impl Batch {
    fn new(job: u64, names: Vec<String>) -> Self {
        Self {
            job,
            rows: names
                .into_iter()
                .map(|name| Row {
                    name,
                    state: RowState::Waiting,
                    saved: None,
                    why: None,
                })
                .collect(),
            running: true,
            stopping: false,
        }
    }

    fn set(&mut self, index: usize, state: RowState, why: Option<String>) {
        if let Some(row) = self.rows.get_mut(index) {
            row.state = state;
            row.why = why;
        }
    }

    fn view(&self) -> BatchView {
        use crate::meeting_words as words;
        let count = self.rows.len();
        let finished = self
            .rows
            .iter()
            .filter(|r| {
                matches!(
                    r.state,
                    RowState::Done | RowState::Failed | RowState::Stopped
                )
            })
            .count();
        let saved = self
            .rows
            .iter()
            .filter(|r| r.state == RowState::Done)
            .count();
        let summary = if !self.running {
            words::batch_ended(saved, count)
        } else if self.stopping {
            words::BATCH_STOPPING.to_string()
        } else {
            words::batch_working(finished, count)
        };
        BatchView {
            job: self.job,
            running: self.running,
            stopping: self.stopping,
            summary,
            rows: self.rows.iter().map(Row::view).collect(),
        }
    }
}

impl Row {
    fn view(&self) -> BatchRowView {
        use crate::meeting_words as words;
        let (state, status, done, of) = match self.state {
            RowState::Waiting => ("waiting", words::BATCH_WAITING.to_string(), 0, 0),
            RowState::Opening => ("hearing", words::BATCH_OPENING.to_string(), 0, 0),
            RowState::Hearing { done, of } => (
                "hearing",
                words::batch_hearing(&clock(done), &clock(of)),
                done,
                of,
            ),
            RowState::Done => (
                "done",
                words::batch_saved(
                    &self
                        .saved
                        .as_ref()
                        .map(|p| p.display().to_string())
                        .unwrap_or_default(),
                ),
                0,
                0,
            ),
            RowState::Failed => ("failed", self.why.clone().unwrap_or_default(), 0, 0),
            RowState::Stopped => ("stopped", self.why.clone().unwrap_or_default(), 0, 0),
        };
        BatchRowView {
            name: self.name.clone(),
            state,
            status,
            done,
            of,
            saved: self.saved.as_ref().map(|p| p.display().to_string()),
        }
    }
}

/// A batch as the page shows it: from `meeting_batch_start`, `meeting_batch`
/// and on `batch-changed`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct BatchView {
    pub job: u64,
    pub running: bool,
    /// Whether Stop was pressed.
    pub stopping: bool,
    /// How far the batch has got, or how it ended, a sentence.
    pub summary: String,
    pub rows: Vec<BatchRowView>,
}

/// One file of a batch as the page shows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct BatchRowView {
    /// The file's name, without its folder.
    pub name: String,
    /// `waiting`, `hearing`, `done`, `failed` or `stopped`: data, for the
    /// page to style the row by.
    pub state: &'static str,
    /// Where it has got, where it was saved, or why not, in words.
    pub status: String,
    /// While heard: milliseconds of audio heard, of how many.
    pub done: u64,
    pub of: u64,
    /// Where its transcript was saved, once it was.
    pub saved: Option<String>,
}

/// A file's name, without its folder, as a row shows it.
fn file_name(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string())
}

/// A batch, with no Tauri in it: each of `paths` in turn, heard or read by
/// [`run_job`] on what `lend` lends -- the engine dictation already loaded --
/// never tidied, written by `format` and
/// `save`, and dropped before the next file is opened, so a batch holds one
/// transcript at a time. A path of `None` was never chosen and is refused in
/// its row. One file failing, even panicking, fails its own row and the next
/// carries on. Once `stop` is set the file being heard stops as a single
/// file's does, and every file still waiting is marked as not heard; what
/// was saved stays saved. `on_change` sees the batch after every change,
/// with the index of the row that changed.
///
/// One engine for the whole batch: the instance `lend` lends as the batch
/// starts is pinned ([`MeetingTools::pin`]), and a recording is heard only
/// on that one, or on another instance of the same engine in the same
/// language, which is pinned in its place. If the engine is changed part of
/// the way through, whether the new one has opened yet or not, each
/// recording left fails its row and says so, rather than being heard on
/// another engine without a word. The engine is still borrowed per file,
/// only while the file is heard, never while it is decoded or saved, so
/// quitting waits for a batch only as long as it waits for one file.
#[allow(clippy::too_many_arguments)]
pub(crate) fn run_batch(
    batch: &mut Batch,
    paths: &[Option<PathBuf>],
    format: &Format,
    save: &mut dyn FnMut(&str, &str, &str) -> std::io::Result<PathBuf>,
    lend: &dyn Fn() -> Option<MeetingTools>,
    hold: &dyn Fn(bool) -> bool,
    on_change: &mut dyn FnMut(&Batch, usize),
    stop: &AtomicBool,
) {
    use crate::meeting_words as words;
    let job = batch.job;
    let pinned = std::cell::RefCell::new(lend().map(|tools| tools.pin()));
    let changed = std::cell::Cell::new(false);
    let pinned_lend = || {
        let mut pinned = pinned.borrow_mut();
        let pin = pinned.as_ref()?;
        match lend() {
            Some(tools) if pin.lends(&tools) => Some(tools),
            // The session was reopened on the same engine, as saving a key or
            // choosing the same engine again does: carry on, on the new one.
            Some(tools) if pin.same_kind(&tools) => {
                *pinned = Some(tools.pin());
                Some(tools)
            }
            Some(_) => {
                changed.set(true);
                None
            }
            // Nothing to lend while the engine is being changed: the old
            // session is gone and the new one is still opening.
            None if pin.is_gone() => {
                changed.set(true);
                None
            }
            None => None,
        }
    };
    for (index, path) in paths.iter().enumerate() {
        if stop.load(Ordering::Relaxed) {
            batch.set(
                index,
                RowState::Stopped,
                Some(words::BATCH_NOT_STARTED.to_string()),
            );
            on_change(batch, index);
            continue;
        }
        let Some(path) = path else {
            batch.set(index, RowState::Failed, Some(NOT_CHOSEN.to_string()));
            on_change(batch, index);
            continue;
        };
        batch.set(index, RowState::Opening, None);
        on_change(batch, index);
        changed.set(false);
        let outcome = {
            let mut progress = |p: ProgressEvent| {
                batch.set(
                    index,
                    RowState::Hearing {
                        done: p.done,
                        of: p.of,
                    },
                    None,
                );
                on_change(batch, index);
            };
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                run_job(job, path, None, &pinned_lend, hold, &mut progress, stop)
            }))
            .unwrap_or_else(|_| {
                // A panic while heard never reached the job's own release.
                hold(false);
                Err(words::BATCH_WENT_WRONG.to_string())
            })
        };
        match outcome {
            Ok(view) => {
                let text = (format.render)(&view);
                let name = view.name.clone();
                drop(view);
                match save(&name, format.extension, &text) {
                    Ok(saved) => {
                        if let Some(row) = batch.rows.get_mut(index) {
                            row.saved = Some(saved);
                        }
                        batch.set(index, RowState::Done, None);
                    }
                    Err(error) => {
                        tracing::warn!(%error, "could not save a batch file's transcript");
                        batch.set(
                            index,
                            RowState::Failed,
                            Some(words::BATCH_NOT_SAVED.to_string()),
                        );
                    }
                }
            }
            Err(why) if stop.load(Ordering::Relaxed) => {
                batch.set(index, RowState::Stopped, Some(why));
            }
            Err(_) if changed.get() => batch.set(
                index,
                RowState::Failed,
                Some(words::BATCH_ENGINE_CHANGED.to_string()),
            ),
            Err(why) => batch.set(index, RowState::Failed, Some(why)),
        }
        on_change(batch, index);
    }
}

/// Which of the page's `paths` a batch may open: each one the open panel or a
/// drop recorded, taken from `chosen` so it is opened only once, and `None`
/// for any other, which its row refuses. Refused whole, with
/// [`NOT_CHOSEN`], when not one was recorded.
fn batch_paths(
    chosen: &ChosenFiles,
    paths: &[String],
) -> Result<Vec<Option<PathBuf>>, &'static str> {
    let taken: Vec<Option<PathBuf>> = paths.iter().map(|p| chosen.take(Path::new(p))).collect();
    if taken.iter().all(Option::is_none) {
        tracing::debug!("refused a batch with no path chosen through the panel or a drop");
        return Err(NOT_CHOSEN);
    }
    Ok(taken)
}

/// Run batch `job`'s thread body, `run`, and end the batch however `run`
/// ends, even by panicking, so the Files page is never left busy. A file
/// the panic left unfinished is marked as gone wrong. Returns the batch as
/// it ended, for the page.
fn finish_batch(meetings: &Meetings, job: u64, run: impl FnOnce()) -> Option<BatchView> {
    if std::panic::catch_unwind(std::panic::AssertUnwindSafe(run)).is_err() {
        tracing::warn!("a batch's thread panicked");
    }
    meetings.end_batch(job)
}

/// On `batch-changed`: the batch as it is now, and the row that changed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct BatchChangedEvent {
    pub index: usize,
    pub batch: BatchView,
}

/// Hear, or read, each of `paths` in turn on a thread of its own, and save
/// each transcript to Downloads in `format` (an extension from
/// `meeting_live_words`' `formats`) as it finishes. Returns the batch at once,
/// every file waiting; each change arrives as `batch-changed`, and the end as
/// `batch-ended`. Nothing becomes the current meeting.
///
/// Each path must be one the open panel or a drop recorded, as for
/// `meeting_open_file`: a path that was not is refused in its own row and
/// never opened, and a batch with no recorded path at all is refused whole.
/// Refused, with a sentence, while any other job runs.
///
/// Not `async`, for the reason `meeting_open_file` gives.
#[tauri::command]
pub fn meeting_batch_start(
    app: AppHandle<Wry>,
    meetings: State<'_, Meetings>,
    dictator: State<'_, Dictator>,
    chosen: State<'_, ChosenFiles>,
    paths: Vec<String>,
    format: String,
) -> Result<BatchView, CommandError> {
    use crate::meeting_words as words;
    use tauri::Manager;
    // Looked up once, here, and moved into the batch's thread: the Files
    // card's format choice stays open while a batch runs, and changing it
    // never reaches a batch already started.
    let format = format_by_extension(&format)
        .ok_or_else(|| CommandError::from(words::BATCH_COULD_NOT_START))?;
    let dir = app
        .path()
        .download_dir()
        .map_err(|_| CommandError::from(words::DOWNLOADS_NOT_FOUND))?;
    meetings.refuse_if_busy()?;
    let taken = batch_paths(&chosen, &paths)?;
    let names: Vec<String> = paths.iter().map(|p| file_name(Path::new(p))).collect();
    let (job, stop) = meetings.begin_batch(names.clone())?;
    let meetings_for_thread = meetings.inner().clone();
    let dictator = dictator.inner().clone();
    let date = crate::dictionary::today();
    let spawned = std::thread::Builder::new()
        .name("macalla-batch".into())
        .spawn(move || {
            let ended = finish_batch(&meetings_for_thread, job, || {
                let lend = || dictator.meeting_tools_loaded();
                let hold = |holds: bool| meetings_for_thread.holding_model(job, holds);
                let mut save = |name: &str, extension: &str, text: &str| {
                    save_new(&dir, name, &date, extension, text)
                };
                let mut on_change = |batch: &Batch, index: usize| {
                    if let Some(view) = meetings_for_thread.batch_changed(batch) {
                        let _ = app.emit("batch-changed", BatchChangedEvent { index, batch: view });
                    }
                };
                let mut batch = Batch::new(job, names);
                run_batch(
                    &mut batch,
                    &taken,
                    format,
                    &mut save,
                    &lend,
                    &hold,
                    &mut on_change,
                    &stop,
                );
            });
            if let Some(ended) = ended {
                let _ = app.emit("batch-ended", ended);
            }
        });
    match spawned {
        Ok(thread) => {
            meetings.attach(job, thread);
            meetings
                .batch()
                .ok_or_else(|| CommandError::from(words::STATE_UNREADABLE))
        }
        Err(e) => {
            tracing::warn!(error = %e, "could not start a thread for a batch");
            meetings.end_batch(job);
            meetings.clear_batch();
            Err(words::BATCH_COULD_NOT_START.into())
        }
    }
}

/// The last batch, running or ended, for the page to show again when it
/// opens.
#[tauri::command]
pub fn meeting_batch(meetings: State<'_, Meetings>) -> Option<BatchView> {
    meetings.batch()
}

/// Take an ended batch's list off the page. Its saved files stay.
#[tauri::command]
pub fn meeting_batch_clear(meetings: State<'_, Meetings>) {
    meetings.clear_batch();
}

/// Save the kept meeting to a new file in Downloads in `format`, an
/// extension from `meeting_live_words`' `formats`, and say where. WebVTT is
/// the same [`macalla_core::vtt::write`] a held meeting is written with, so
/// the file [`macalla_core::vtt::parse`] reads back opens here too.
#[tauri::command]
pub fn meeting_save(
    app: AppHandle<Wry>,
    meetings: State<'_, Meetings>,
    format: String,
) -> Result<String, CommandError> {
    let format = format_by_extension(&format).ok_or_else(|| {
        tracing::warn!(%format, "the page asked to save in a format not offered");
        CommandError::from(crate::meeting_words::COULD_NOT_SAVE_FILE)
    })?;
    save_kept(&app, &meetings, format)
}

/// The kept meeting as Markdown, written by [`macalla_core::markdown::write`]
/// with this app's catalogue words. What saving as Markdown gives.
///
/// The meeting is turned into the writer's plain
/// [`macalla_core::markdown::Document`] here. A summary's items are taken
/// from every part in order and flattened: the part split is how a long
/// meeting was sent to a summariser, not something worth showing again
/// here. A part's own error is not shown; the page already said it while
/// the summary ran. A summary written before the transcript was corrected
/// by hand (`MeetingView::summary_out_of_date`) has
/// [`crate::meeting_words::SUMMARY_OUT_OF_DATE`] above it, as the page
/// shows it.
///
/// A turn's name is `TurnView.label` falling back to `speaker`, the same
/// name a summary's `said` already shows beside a quote from that turn.
/// Copy, Save as text, SRT and WebVTT all keep using `TurnView::spoken_by`,
/// never `label`.
fn meeting_markdown(view: &MeetingView) -> String {
    use crate::meeting_words as words;
    use macalla_core::markdown;
    let items = |pick: fn(&PartView) -> &Vec<ItemView>, parts: &[PartView]| {
        parts
            .iter()
            .flat_map(pick)
            .map(|item| markdown::DocItem {
                text: item.text.clone(),
                owner: item.owner.clone(),
                quote: item.quote.clone(),
                said: item.said.clone(),
            })
            .collect()
    };
    let doc = markdown::Document {
        title: view.name.clone(),
        notes: view.notes.clone(),
        turns: view
            .turns
            .iter()
            .map(|turn| markdown::DocTurn {
                speaker: turn.label.clone().or_else(|| turn.speaker.clone()),
                start_ms: turn.start_ms,
                text: turn.text.clone(),
            })
            .collect(),
        summary: view.summary.as_deref().map(|parts| markdown::DocSummary {
            key_points: items(|p| &p.key_points, parts),
            decisions: items(|p| &p.decisions, parts),
            action_items: items(|p| &p.action_items, parts),
        }),
        summary_out_of_date: view.summary_out_of_date || view.summary_notes_changed,
    };
    markdown::write(
        &doc,
        &markdown::Words {
            key_points: words::KEY_POINTS,
            decisions: words::DECISIONS,
            action_items: words::ACTION_ITEMS,
            notes: words::MY_NOTES,
            transcript: words::MARKDOWN_TRANSCRIPT,
            // The transcript's correction is said first when both apply.
            summary_out_of_date: if view.summary_notes_changed && !view.summary_out_of_date {
                crate::meetings_words::SUMMARY_NOTES_CHANGED
            } else {
                words::SUMMARY_OUT_OF_DATE
            },
        },
    )
}

/// Stop the job running, if any. Work it stops ends with `meeting-error` and
/// keeps nothing, but a summary whose last reply had already come back still
/// ends with `meeting-summary`. With `job`, stops only that job: a page that
/// started one and is leaving stops it, and never another that took its place.
#[tauri::command]
pub fn meeting_cancel(meetings: State<'_, Meetings>, job: Option<u64>) {
    match job {
        Some(job) => meetings.stop_job(job),
        None => meetings.stop(),
    }
}

/// The meeting kept in memory, for the page to show again when it opens.
#[tauri::command]
pub fn meeting_current(meetings: State<'_, Meetings>) -> Option<MeetingView> {
    meetings.current()
}

/// The summary running, if any, for the page to show again when it opens:
/// its job, how long it has run, whether Stop was pressed, and its last
/// progress.
#[tauri::command]
pub fn meeting_running_summary(meetings: State<'_, Meetings>) -> Option<RunningSummaryView> {
    meetings.running_summary()
}

/// Why the last summary of library meeting `id` was refused, if it was and
/// none has started since: a refusal is sent once, as `meeting-error`, often
/// before the meeting's page is open to hear it.
#[tauri::command]
pub fn library_summary_error(meetings: State<'_, Meetings>, id: i64) -> Option<String> {
    meetings.summary_error(id)
}

/// Forget the meeting kept in memory, and any path the panel or a drop gave
/// that was never opened.
#[tauri::command]
pub fn meeting_clear(meetings: State<'_, Meetings>, chosen: State<'_, ChosenFiles>) {
    meetings.let_go_of_held();
    meetings.clear();
    chosen.clear();
}

/// After this much of a live meeting heard with no sound at all from the
/// call, the page says so and points at the permission
/// (`meeting_words::NO_CALL_SOUND_YET`). A refused system audio permission
/// gives exact silence and no error, the same as a call where nobody has
/// spoken, so the notice can only be a nudge, and when it comes is a
/// trade: a call normally makes some sound within seconds of joining (a
/// chime, a greeting, someone else talking), so fifteen seconds rarely
/// fires on a call that works, even one started just before it connects,
/// and still catches a refusal while little of the call has been missed.
/// Once any sound has come, later quiet is only quiet, and says nothing.
pub(crate) const NO_CALL_SOUND_AFTER_MS: u64 = 15_000;

/// On `live-meeting-progress`, about once a second while a live meeting
/// records: how much was heard, and each source's line, as sentences.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LiveProgressEvent {
    pub job: u64,
    pub heard_ms: u64,
    /// How much was heard, in words.
    pub heard: String,
    /// The microphone's line.
    pub you: String,
    /// The call's line, or `None` in a microphone-only meeting.
    pub others: Option<String>,
    /// Whether `others` is the no-sound-from-the-call notice, for the page
    /// to show it as one.
    pub others_notice: bool,
    /// Why the meeting hears the microphone alone, when it does because the
    /// call's sound could not be opened.
    pub microphone_only: Option<String>,
    /// That speaker labels stopped, and why, once they have; `None` while
    /// they run, and when there were none.
    pub separation_dropped: Option<String>,
    /// That the call's sound moved to another output and was followed, once
    /// it has; `None` until then, and in a microphone-only meeting.
    pub call_audio_moved: Option<String>,
    /// That the meeting's sound stopped being saved as it goes, and why,
    /// once it has; `None` while it is saved, and when none is.
    pub recording_stopped: Option<String>,
}

/// A live meeting still running, from `meeting_running_live`, for a page
/// that opens while it records.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RunningLiveView {
    pub job: u64,
    /// Whether Stop and keep or Discard was pressed.
    pub stopping: bool,
    /// The last `live-meeting-progress` sent, once there has been one.
    pub progress: Option<LiveProgressEvent>,
    /// The last `live-meeting-lines` sent's lines, for the meeting pill.
    pub lines: Vec<LiveLine>,
    /// Their [`LiveLinesEvent::generation`], or 0 before any were sent.
    pub generation: u64,
    /// My notes as the meeting pill last sent them.
    pub notes: String,
}

/// One committed line of a live meeting, on `live-meeting-lines`: who said
/// it as data and as the page shows them, when, and what.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LiveLine {
    /// [`live_meeting::YOU`], [`live_meeting::OTHERS`], or `None` in a
    /// microphone-only meeting.
    pub speaker: Option<String>,
    /// The voice told apart on the call's side, from 1, when there is one.
    pub voice: Option<u8>,
    /// The speaker as the page shows them, from the catalogue.
    pub label: Option<String>,
    pub start_ms: u64,
    pub text: String,
}

/// On `live-meeting-lines`, to the meeting pill, when a live meeting's
/// committed lines change: all of them so far, as the finished meeting
/// would have them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LiveLinesEvent {
    pub job: u64,
    /// [`Committed::generation`] when these lines were assembled: larger
    /// for lines assembled from more. The lines are sent from more than one
    /// thread, so the pill can hear an older event after a newer one, and
    /// drops any older than the newest it has.
    pub generation: u64,
    pub lines: Vec<LiveLine>,
}

/// The Files page's own words, from `meeting_live_words`: the live meeting
/// card's, the line above a summary, a summary's three list headings, and
/// the Save control's and the batch card's. The page shows these and writes
/// none of its own.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LiveWordsView {
    pub heading: &'static str,
    /// Under a meeting Macalla closed on while it recorded.
    pub cut_short: &'static str,
    pub about: &'static str,
    pub start: &'static str,
    pub stop: &'static str,
    pub discard: &'static str,
    pub starting: &'static str,
    pub stopping: &'static str,
    /// Above a summary: what each quote promises.
    pub summary_quotes: &'static str,
    /// Above a summary's key points list, on the page and in Markdown export.
    pub key_points: &'static str,
    /// Above a summary's decisions list, on the page and in Markdown export.
    pub decisions: &'static str,
    /// Above a summary's action items list, on the page and in Markdown
    /// export.
    pub action_items: &'static str,
    /// The label beside the Files card's one choice of format, which the
    /// current meeting's Save button and a batch both save in.
    pub save_transcripts_as: &'static str,
    /// The current meeting's Save button.
    pub save: &'static str,
    /// Below the current meeting, once it has a summary: which format keeps
    /// it too.
    pub summary_gone_unless_markdown: &'static str,
    /// Beside the format choice when SRT is chosen: SRT leaves the person's
    /// notes out.
    pub srt_leaves_out_notes: &'static str,
    /// Above a summary written before the transcript was corrected.
    pub summary_out_of_date: &'static str,
    /// Above a summary written before the person's notes last changed.
    pub summary_notes_changed: &'static str,
    /// Above a summary written from only the start of notes that were too long.
    pub notes_shortened: &'static str,
    /// Find in the transcript, and correcting a turn.
    pub transcript: TranscriptWordsView,
    /// The batch card's heading, sentence and buttons.
    pub batch_heading: &'static str,
    pub batch_about: &'static str,
    pub batch_stop: &'static str,
    pub batch_clear: &'static str,
    /// The formats a transcript can be saved in, each with its name, the
    /// first the default.
    pub formats: Vec<FormatView>,
}

/// The transcript card's words for find and for correcting a turn, from
/// `meeting_words`. The templates carry named placeholders the page fills
/// with data: `count` has `{current}` and `{total}`. Each turn's Edit label
/// comes with the turn (`TurnView::edit_label`).
///
/// `correction_offer`, `add_to_dictionary`, `added` and `updated` are the
/// dictionary's own catalogue words (`dictionary_words.rs`), read here too
/// so the offer under a corrected turn says the same thing History's own
/// "Add to dictionary" does.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TranscriptWordsView {
    pub find: &'static str,
    pub count: &'static str,
    pub none: &'static str,
    pub previous: &'static str,
    pub next: &'static str,
    pub edit: &'static str,
    pub field: &'static str,
    pub save: &'static str,
    pub cancel: &'static str,
    /// The offer under a turn just corrected by hand: `{heard}`, `{written}`.
    pub correction_offer: &'static str,
    pub add_to_dictionary: &'static str,
    /// After using the offer's button: `{written}`.
    pub added: &'static str,
    /// After using the offer's button: `{written}`.
    pub updated: &'static str,
}

/// A format a transcript can be saved in: its extension, which the page
/// passes back to `meeting_save` and `meeting_batch_start`, and its name.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FormatView {
    pub extension: &'static str,
    pub label: &'static str,
}

/// A time in a meeting as minutes and seconds, with hours once there are
/// any: data for a sentence, not a sentence.
fn clock(ms: u64) -> String {
    let seconds = ms / 1_000;
    let (hours, minutes, seconds) = (seconds / 3_600, seconds / 60 % 60, seconds % 60);
    if hours > 0 {
        format!("{hours}:{minutes:02}:{seconds:02}")
    } else {
        format!("{minutes}:{seconds:02}")
    }
}

/// A live meeting's progress as the page says it. `microphone_only` is why
/// the call's sound is not heard, when it is not.
pub(crate) fn live_progress(
    job: u64,
    progress: LiveProgress,
    microphone_only: Option<&'static str>,
) -> LiveProgressEvent {
    use crate::meeting_words;
    let silent_call = progress
        .others
        .is_some_and(|call| !call.signal && progress.heard_ms >= NO_CALL_SOUND_AFTER_MS);
    LiveProgressEvent {
        job,
        heard_ms: progress.heard_ms,
        heard: meeting_words::heard(&clock(progress.heard_ms)),
        you: meeting_words::microphone_health(progress.you).to_string(),
        others: progress.others.map(|call| {
            if silent_call {
                meeting_words::NO_CALL_SOUND_YET
            } else {
                meeting_words::call_health(call)
            }
            .to_string()
        }),
        others_notice: silent_call,
        microphone_only: microphone_only.map(str::to_string),
        separation_dropped: progress
            .separation_dropped
            .map(|why| meeting_words::separation_dropped(why).to_string()),
        call_audio_moved: progress
            .call_audio_moved
            .then(|| meeting_words::CALL_AUDIO_MOVED.to_string()),
        recording_stopped: progress
            .recording_stopped
            .map(|why| meeting_words::recording_stopped(why).to_string()),
    }
}

/// A live meeting's failure as the page says it, logged once here: nothing
/// was kept, and why.
fn live_say(error: macalla_session::Error) -> String {
    crate::say::report(&error);
    crate::meeting_words::not_kept(&error)
}

/// A live meeting, with no Tauri in it: borrow the engine, open the
/// sources with `open`, get ready, and record until `ending` says to stop
/// or discard. The meeting that results is the page's current meeting, as a
/// file's is, named for a live meeting, its speakers shown through the
/// catalogue, and with why it stopped early when it did.
///
/// `hold` marks the job as holding a borrowed model, as a file's hearing
/// does, and says `false` once the job was told to stop: quitting waits for
/// a meeting that holds one. `on_ready` is given what the meeting commits
/// as it records, once it is ready to: what a quit can still keep; and
/// whether the call's sound is heard too. It answers with where the
/// meeting's sound is to be kept as it is heard, if anywhere. Everything
/// this opens it lets go of before it returns: the sources stop when
/// dropped.
pub(crate) fn run_live(
    job: u64,
    lend: &dyn Fn() -> Option<MeetingTools>,
    open: &mut dyn FnMut() -> macalla_session::Result<(Box<dyn Source>, CallAudio)>,
    hold: &dyn Fn(bool) -> bool,
    on_ready: &mut dyn FnMut(Committed, bool) -> Option<Recording>,
    on_progress: &mut dyn FnMut(LiveProgressEvent),
    ending: &live_meeting::Ending,
) -> Result<MeetingView, String> {
    use crate::meeting_words;
    let tools = lend().ok_or_else(|| meeting_words::NO_ENGINE.to_string())?;
    if !hold(true) {
        return Err(meeting_words::DISCARDED.to_string());
    }
    let mut sound: Option<Recording> = None;
    let heard = (|| {
        let (you, call) = open()?;
        let microphone_only = call
            .unavailable
            .as_ref()
            .map(meeting_words::microphone_only);
        let others = call.others.is_some();
        let prepared = live_meeting::prepare(&tools, you, call.others)?;
        let prepared = match on_ready(prepared.committed(), others) {
            Some(recording) => {
                sound = Some(recording.clone());
                prepared.keeping_pieces(recording)
            }
            None => prepared,
        };
        prepared.record(
            &mut |progress| on_progress(live_progress(job, progress, microphone_only)),
            ending,
        )
    })();
    // Only the person's Discard, or a meeting with nothing heard, lets the
    // sound go with no meeting made. Any other failure leaves it for the
    // next launch to rebuild the meeting from ([`Meetings::end`]).
    use macalla_session::Error::{NothingHeard, Stopped};
    if let (Err(Stopped | NothingHeard), Some(sound)) = (&heard, &sound) {
        if let Err(error) = sound.mark(recording::State::Discarded) {
            tracing::warn!(%error, "could not mark a discarded live meeting's sound");
        }
    }
    hold(false);
    // Why live labels were off from the start (`live_labels_off`) has no
    // wording yet; the meeting is kept without it.
    let LiveMeeting {
        meeting,
        ended_early,
        separation_dropped,
        ..
    } = heard.map_err(live_say)?;
    let mut view = live_view(job, meeting);
    view.ended_early = ended_early.map(|error| {
        crate::say::report(&error);
        meeting_words::ended_early(&error)
    });
    view.voices_lost = separation_dropped.map(VoicesLost::from);
    Ok(view)
}

/// Begin a live meeting and claim the microphone for it, in that order, so
/// a meeting refused as busy never says dictation is off; then hand both to
/// `spawn`, which runs [`live_thread`] on a thread of its own and returns
/// its handle (`None` when it ran the meeting itself, as a test does).
/// Refused, with a sentence and nothing left behind, while another job runs
/// or a dictation has the microphone.
fn start_live(
    meetings: &Meetings,
    microphone: &MicrophoneOwner,
    spawn: impl FnOnce(
        u64,
        Arc<live_meeting::Ending>,
        MicrophoneClaim,
    ) -> std::io::Result<Option<JoinHandle<()>>>,
) -> Result<u64, CommandError> {
    let (job, ending) = meetings.begin_live()?;
    let claim = match microphone.for_meeting() {
        Ok(claim) => claim,
        Err(refused) => {
            meetings.end(job, None);
            return Err(refused.into());
        }
    };
    match spawn(job, ending, claim) {
        Ok(thread) => {
            if let Some(thread) = thread {
                meetings.attach(job, thread);
            }
            Ok(job)
        }
        Err(e) => {
            tracing::warn!(error = %e, "could not start a thread for a live meeting");
            meetings.end(job, None);
            Err(crate::meeting_words::COULD_NOT_START.into())
        }
    }
}

/// A live meeting's thread: `run` the meeting while `microphone` is held,
/// then give the microphone back, whether `run` returned or panicked, and
/// only then end the job and `tell` the page, so a dictation started on
/// hearing it is not refused.
fn live_thread(
    meetings: &Meetings,
    job: u64,
    microphone: MicrophoneClaim,
    run: impl FnOnce() -> Result<MeetingView, String>,
    tell: impl FnOnce(Ending),
) {
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(run))
        .unwrap_or_else(|_| Err(crate::meeting_words::WENT_WRONG.to_string()));
    drop(microphone);
    meetings.finish(job, outcome, tell);
}

/// Start a live meeting on a thread of its own: the microphone dictation
/// uses, as You, and the call's sound, as Others, or the microphone alone
/// when the call's sound cannot be opened. Returns the job's number at once;
/// progress arrives as `live-meeting-progress`, the committed lines, to the
/// meeting pill while its panel is open, as `live-meeting-lines` when they
/// change and all of them as it opens ([`pill_opened`]), the meeting as
/// `meeting-transcript` once it is stopped, and a discard or a failure as
/// `meeting-error`.
///
/// Refused, with a sentence, while a dictation runs, and while any other
/// job runs. The meeting holds the microphone until it ends, and every
/// dictation trigger is refused meanwhile.
///
/// Not `async`, for the reason `meeting_open_file` gives: quitting cannot
/// land between `begin_live` and `attach`.
///
/// Sends `live-meeting-ended` once it is over, however it ended, after the
/// microphone is given back: the page clears a dictation refusal on it.
#[tauri::command]
pub fn meeting_live_start(
    app: AppHandle<Wry>,
    meetings: State<'_, Meetings>,
    dictator: State<'_, Dictator>,
) -> Result<u64, CommandError> {
    let meetings = meetings.inner();
    let dictator = dictator.inner();
    start_live(meetings, dictator.microphone(), |job, ending, claim| {
        let meetings = meetings.clone();
        let dictator = dictator.clone();
        std::thread::Builder::new()
            .name("macalla-live-meeting".into())
            .spawn(move || {
                // The microphone dictation would listen through now.
                let device = dictator.device();
                let lend = || dictator.meeting_tools_loaded();
                let hold = |holds: bool| meetings.holding_model(job, holds);
                let mut ready = |committed: Committed, others: bool| {
                    meetings.live_ready(job, committed, others)
                };
                let mut open = || -> macalla_session::Result<(Box<dyn Source>, CallAudio)> {
                    let you = live_meeting::open_microphone(device.as_deref())?;
                    Ok((you, live_meeting::open_call_audio()))
                };
                let mut progress = |event: LiveProgressEvent| {
                    meetings.live_progressed(job, event.clone());
                    let _ = app.emit("live-meeting-progress", event);
                    // The committed lines, to the meeting pill, only while
                    // its panel is open and only when they have changed.
                    if let Some(lines) = meetings.live_lines(job) {
                        let _ = app.emit_to(crate::pill::LABEL, "live-meeting-lines", lines);
                    }
                };
                live_thread(
                    &meetings,
                    job,
                    claim,
                    || {
                        run_live(
                            job,
                            &lend,
                            &mut open,
                            &hold,
                            &mut ready,
                            &mut progress,
                            &ending,
                        )
                    },
                    |ending| emit_ending(&app, ending),
                );
                let _ = app.emit("live-meeting-ended", job);
                // Kept in the library: hear it again from its sound.
                if let Some(dir) = meetings.take_pass_due() {
                    start_passes(&app, &meetings, Some(dir));
                }
            })
            .map(Some)
    })
}

/// The meeting pill's panel opened: send it every committed line of the
/// live meeting so far, as `live-meeting-lines`, and from now on each change.
/// Assembled on a thread of its own, so the main thread, which opens the
/// panel, does not wait on a long meeting's lines.
pub(crate) fn pill_opened(app: &AppHandle<Wry>, meetings: &Meetings) {
    let app = app.clone();
    let meetings = meetings.clone();
    let spawned = std::thread::Builder::new()
        .name("macalla-pill-lines".into())
        .spawn(move || {
            if let Some(lines) = meetings.open_live_lines() {
                let _ = app.emit_to(crate::pill::LABEL, "live-meeting-lines", lines);
            }
        });
    if let Err(e) = spawned {
        tracing::info!("could not send the meeting pill its lines: {e}");
    }
}

/// The meeting pill's panel collapsed: send it no lines until it opens.
pub(crate) fn pill_collapsed(meetings: &Meetings) {
    meetings.close_live_lines();
}

/// End the live meeting running, if any, and keep what it heard: it
/// arrives as `meeting-transcript`. Discarding it is `meeting_cancel`.
#[tauri::command]
pub fn meeting_live_stop(meetings: State<'_, Meetings>) {
    meetings.stop_live();
}

/// Keep My notes, as the meeting pill has them so far, for live meeting
/// `job`: kept with the meeting when it is kept, held with it when a quit
/// holds it, and gone with it when it is discarded. Says whether they were
/// kept: `false`, and nothing written anywhere, when `job` is not the live
/// meeting running.
#[tauri::command]
pub fn meeting_live_set_notes(meetings: State<'_, Meetings>, job: u64, notes: String) -> bool {
    meetings.set_live_notes(job, &notes)
}

/// The live meeting running, if any, for the page, or the meeting pill, to
/// show again when it opens: with the lines and notes so far.
#[tauri::command]
pub fn meeting_running_live(meetings: State<'_, Meetings>) -> Option<RunningLiveView> {
    meetings.running_live()
}

/// The live meeting card's words, and the Files page's other words that
/// come from the catalogue: the line above a summary, and the transcript's
/// find and correcting.
#[tauri::command]
pub fn meeting_live_words(meetings: State<'_, Meetings>) -> LiveWordsView {
    live_words(meetings.keeps_recordings())
}

/// [`meeting_live_words`], its card saying what becomes of the sound as
/// `keep` decides.
fn live_words(keep: bool) -> LiveWordsView {
    use crate::meeting_words;
    LiveWordsView {
        heading: meeting_words::HEADING,
        cut_short: crate::meetings_words::CUT_SHORT,
        about: if keep {
            meeting_words::ABOUT_KEPT
        } else {
            meeting_words::ABOUT
        },
        start: meeting_words::START,
        stop: meeting_words::STOP,
        discard: meeting_words::DISCARD,
        starting: meeting_words::STARTING,
        stopping: meeting_words::STOPPING,
        summary_quotes: meeting_words::SUMMARY_QUOTES,
        key_points: meeting_words::KEY_POINTS,
        decisions: meeting_words::DECISIONS,
        action_items: meeting_words::ACTION_ITEMS,
        save_transcripts_as: meeting_words::SAVE_TRANSCRIPTS_AS,
        save: meeting_words::SAVE,
        summary_gone_unless_markdown: meeting_words::TRANSCRIPT_AND_SUMMARY_GONE_UNLESS_MARKDOWN,
        srt_leaves_out_notes: meeting_words::SRT_LEAVES_OUT_NOTES,
        summary_out_of_date: meeting_words::SUMMARY_OUT_OF_DATE,
        summary_notes_changed: crate::meetings_words::SUMMARY_NOTES_CHANGED,
        notes_shortened: crate::meetings_words::NOTES_SHORTENED,
        transcript: TranscriptWordsView {
            find: meeting_words::FIND,
            count: meeting_words::FIND_COUNT,
            none: meeting_words::FIND_NONE,
            previous: meeting_words::FIND_PREVIOUS,
            next: meeting_words::FIND_NEXT,
            edit: meeting_words::EDIT,
            field: meeting_words::EDIT_FIELD,
            save: meeting_words::SAVE,
            cancel: meeting_words::EDIT_CANCEL,
            correction_offer: crate::dictionary_words::CORRECTION_OFFER,
            add_to_dictionary: crate::dictionary_words::ADD_TO_DICTIONARY,
            added: crate::dictionary_words::ADDED,
            updated: crate::dictionary_words::UPDATED,
        },
        batch_heading: meeting_words::BATCH_HEADING,
        batch_about: meeting_words::BATCH_ABOUT,
        batch_stop: meeting_words::BATCH_STOP,
        batch_clear: meeting_words::BATCH_CLEAR,
        formats: FORMATS
            .iter()
            .map(|f| FormatView {
                extension: f.extension,
                label: f.label,
            })
            .collect(),
    }
}

/// Where hearing, tidying and a summary would send the words, for the page to
/// say before any button is pressed. Building a summariser sends nothing, but
/// can read a stored key, and a keychain read can wait on the OS access
/// prompt, so this runs off the main thread.
#[tauri::command(async)]
pub fn meeting_destinations(
    dictator: State<'_, Dictator>,
    history: State<'_, HistoryHandle>,
) -> DestinationsView {
    let tools = dictator.meeting_tools();
    let engine = tools
        .as_ref()
        .map(|t| crate::say::engine_name(t.engine_id()));
    let tidy = tools
        .as_ref()
        .and_then(|t| t.tidy_destination())
        .map(str::to_string);
    let tidy_choice = tools
        .as_ref()
        .and_then(|t| t.tidy_choice())
        .map(str::to_string);
    let tidy_unavailable = tools
        .as_ref()
        .and_then(|t| t.tidy_unavailable())
        .map(str::to_string);
    // Read out and dropped before `Summariser::build`, which can wait on the
    // OS keychain prompt: `tools` holds a clone of the engine's `Arc`, and
    // holding that open across an indefinite wait is one more thing that
    // could keep a ggml engine's Metal buffers alive past the quit
    // sequence's deadline if the dictation thread dropped its own session
    // while this command was waiting.
    drop(tools);
    let summariser = summary_summariser(&history, &SystemSecrets::new()).ok();
    let kind = summary_kind(&history);
    DestinationsView {
        engine,
        tidy,
        tidy_choice,
        tidy_unavailable,
        summary: summariser.as_ref().map(|s| s.destination().to_string()),
        summary_choice: summariser.as_ref().map(|s| s.fingerprint().to_string()),
        summary_pace: summariser
            .as_ref()
            .and_then(|s| s.pace())
            .map(str::to_string),
        summary_choice_changed: crate::meetings_words::CHOICE_CHANGED_SUMMARY,
        summary_needs_provider: kind.needs_provider(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn summaries_use_the_notes_model_when_one_is_chosen_and_cleanup_otherwise() {
        use macalla_session::choice::{EnhancerChoice, KeySource};
        // Compared by debug form: `EnhancerChoice` has no `PartialEq`.
        let summary = |h: &HistoryHandle| format!("{:?}", summary_config(h));
        let cleanup = |h: &HistoryHandle| format!("{:?}", crate::dictation::cleanup_config(h));
        let history = HistoryHandle::in_memory_for_test();
        history
            .set_cleanup_choice(&crate::history::CleanupChoice::Server {
                address: "http://localhost:11434".to_string(),
                model: "granite4.1:3b".to_string(),
            })
            .unwrap();
        assert_eq!(summary(&history), cleanup(&history));
        let tag = "hf.co/google/gemma-4-E4B-it-qat-q4_0-gguf:latest";
        history
            .set_notes_model_choice(Some(&crate::history::NotesModelChoice {
                address: "http://192.0.2.10:11434".to_string(),
                model: tag.to_string(),
            }))
            .unwrap();
        let notes = format!(
            "{:?}",
            vec![EnhancerChoice::Endpoint {
                url: "http://192.0.2.10:11434".to_string(),
                model: tag.to_string(),
                key: KeySource::None,
                reasoning: None,
            }]
        );
        assert_eq!(summary(&history), notes);
        // Dictation cleanup is not changed by it: still the granite server.
        let granite = format!(
            "{:?}",
            vec![EnhancerChoice::Endpoint {
                url: "http://localhost:11434".to_string(),
                model: "granite4.1:3b".to_string(),
                key: KeySource::None,
                reasoning: None,
            }]
        );
        assert_eq!(cleanup(&history), granite);
        history.set_notes_model_choice(None).unwrap();
        assert_eq!(summary(&history), cleanup(&history));
    }

    /// What `meeting_destinations` shows and what a summary is checked
    /// against come from one place, so setting a notes model changes the
    /// fingerprint a page holds and clearing it brings the old one back.
    #[test]
    fn the_destination_fingerprint_follows_the_notes_model() {
        let keys = macalla_platform::secrets::MemoryStore::new();
        let history = HistoryHandle::in_memory_for_test();
        history
            .set_cleanup_choice(&crate::history::CleanupChoice::Server {
                address: "http://localhost:11434".to_string(),
                model: "granite4.1:3b".to_string(),
            })
            .unwrap();
        let fingerprint = |h: &HistoryHandle| {
            summary_summariser(h, &keys)
                .expect("a server builds")
                .fingerprint()
                .to_string()
        };
        let before = fingerprint(&history);
        history
            .set_notes_model_choice(Some(&crate::history::NotesModelChoice {
                address: "http://192.0.2.10:11434".to_string(),
                model: "hf.co/google/gemma-4-E4B-it-qat-q4_0-gguf:latest".to_string(),
            }))
            .unwrap();
        let during = fingerprint(&history);
        assert_ne!(before, during);
        history.set_notes_model_choice(None).unwrap();
        assert_eq!(fingerprint(&history), before);
    }

    #[test]
    fn a_stored_notes_model_that_is_no_longer_offered_is_ignored() {
        let cleanup = |h: &HistoryHandle| format!("{:?}", crate::dictation::cleanup_config(h));
        let history = HistoryHandle::in_memory_for_test();
        history
            .set_cleanup_choice(&crate::history::CleanupChoice::Server {
                address: "http://localhost:11434".to_string(),
                model: "granite4.1:3b".to_string(),
            })
            .unwrap();
        history
            .set_notes_model_choice(Some(&crate::history::NotesModelChoice {
                address: "http://192.0.2.10:11434".to_string(),
                model: "retired-model:latest".to_string(),
            }))
            .unwrap();
        assert_eq!(format!("{:?}", summary_config(&history)), cleanup(&history));
    }

    #[test]
    fn the_summary_choice_kind_follows_the_notes_model_and_picks_the_words() {
        let history = HistoryHandle::in_memory_for_test();
        // Neither set: the Enhancement sentences, which is where a person
        // with nothing chosen is sent.
        assert_eq!(summary_kind(&history), SummaryChoiceKind::Enhancement);
        history
            .set_notes_model_choice(Some(&crate::history::NotesModelChoice {
                address: "http://192.0.2.10:11434".to_string(),
                model: "hf.co/google/gemma-4-E4B-it-qat-q4_0-gguf:latest".to_string(),
            }))
            .unwrap();
        let kind = summary_kind(&history);
        assert_eq!(kind, SummaryChoiceKind::NotesModel);
        assert!(kind.needs_provider().contains("notes model"));
        history
            .set_notes_model_choice(Some(&crate::history::NotesModelChoice {
                address: "http://192.0.2.10:11434".to_string(),
                model: "retired-model:latest".to_string(),
            }))
            .unwrap();
        let kind = summary_kind(&history);
        assert_eq!(kind, SummaryChoiceKind::Enhancement);
        assert!(kind.needs_provider().contains("Enhancement provider"));
    }

    #[test]
    fn a_changed_summary_choice_is_refused_without_naming_either_choice() {
        let keys = macalla_platform::secrets::MemoryStore::new();
        let history = HistoryHandle::in_memory_for_test();
        history
            .set_cleanup_choice(&crate::history::CleanupChoice::Server {
                address: "http://localhost:11434".to_string(),
                model: "granite4.1:3b".to_string(),
            })
            .unwrap();
        history
            .set_notes_model_choice(Some(&crate::history::NotesModelChoice {
                address: "http://192.0.2.10:11434".to_string(),
                model: "hf.co/google/gemma-4-E4B-it-qat-q4_0-gguf:latest".to_string(),
            }))
            .unwrap();
        // The page shows with a notes model set, then it is cleared before the
        // press: the person never touched Enhancement.
        let shown = summary_summariser(&history, &keys)
            .unwrap()
            .fingerprint()
            .to_string();
        history.set_notes_model_choice(None).unwrap();
        let now = summary_summariser(&history, &keys)
            .unwrap()
            .fingerprint()
            .to_string();
        assert_eq!(same_summary_choice(&shown, &shown), Ok(()));
        let refused = same_summary_choice(&shown, &now).unwrap_err();
        assert_eq!(refused, crate::meetings_words::CHOICE_CHANGED_SUMMARY);
        assert!(!refused.contains("Enhancement"), "{refused}");
    }

    /// The Files page's `useEffect` blocks: the page has no seam without a
    /// web view, so this reads its source, as `dictation.rs` does for `run`.
    fn files_view_effects() -> &'static str {
        let source = include_str!("../../src/pages/FilesPage.tsx");
        let start = source
            .find("\nexport function FilesView(")
            .expect("the Files page");
        let body = &source[start..];
        let end = body.find("\n  return (").expect("its render");
        &body[..end]
    }

    /// "No speech engine is ready" comes from `meeting_destinations`, which
    /// reads the tools the dictation thread lends. The page asked once, when
    /// it opened: an engine chosen or downloaded while it was open, or still
    /// loading when it opened, never reached it. It must ask again on every
    /// `dictation-state: idle`, which follows each open, successful or not,
    /// after the tools are lent (`open_and_lend`).
    #[test]
    fn the_files_page_asks_where_words_go_again_when_dictation_goes_idle() {
        let effects = files_view_effects();
        let listener = effects
            .find("listen<string>(\"dictation-state\"")
            .expect("the Files page listens for dictation-state");
        let after = &effects[listener..];
        let handler = &after[..after.find("}),").expect("the listener's end")];
        assert!(handler.contains("\"idle\""), "{handler}");
        assert!(handler.contains("meetingDestinations()"), "{handler}");
        assert!(handler.contains("setDestinations"), "{handler}");
    }
    use macalla_core::audio::AudioSegment;
    use macalla_core::dictionary::Dictionary;
    use macalla_core::stt::{EngineCaps, SttContext, SttEngine, SttStream, Transcript};
    use macalla_session::{Config, Session};
    use std::sync::atomic::AtomicUsize;

    /// An engine that segments for itself and hears one line in any
    /// recording, or with `silent`, commits nothing.
    struct OneLine {
        silent: bool,
    }

    struct OneLineStream {
        silent: bool,
    }

    impl SttStream for OneLineStream {
        fn push(&mut self, _samples: &[f32]) -> macalla_core::Result<()> {
            Ok(())
        }
        fn poll(&mut self) -> macalla_core::Result<Vec<Transcript>> {
            Ok(Vec::new())
        }
        fn finish(self: Box<Self>) -> macalla_core::Result<Vec<Transcript>> {
            if self.silent {
                return Ok(Vec::new());
            }
            Ok(vec![Transcript {
                text: "we ship on friday".into(),
                is_final: true,
                start_ms: 0,
                end_ms: 2_000,
            }])
        }
    }

    impl SttEngine for OneLine {
        fn id(&self) -> &'static str {
            "one-line"
        }
        fn caps(&self) -> EngineCaps {
            EngineCaps {
                streaming: true,
                owns_segmentation: true,
                concurrent_streams: true,
                ..EngineCaps::batch()
            }
        }
        fn stream(&self, _ctx: &SttContext) -> macalla_core::Result<Box<dyn SttStream>> {
            Ok(Box::new(OneLineStream {
                silent: self.silent,
            }))
        }
        fn transcribe(
            &self,
            _audio: &AudioSegment,
            _ctx: &SttContext,
        ) -> macalla_core::Result<Transcript> {
            unreachable!("a meeting streams to an engine that segments for itself")
        }
    }

    fn lent_on(silent: bool) -> Option<MeetingTools> {
        Session::with_engine(
            Box::new(OneLine { silent }),
            Dictionary::from_json("{}").unwrap(),
            "none",
            Config::default(),
        )
        .meeting_tools()
        .ok()
    }

    fn lent() -> Option<MeetingTools> {
        lent_on(false)
    }

    /// One session, as the app has: every loan from it is the same engine
    /// instance, which a batch pins. [`lent`] makes a new one each time.
    fn one_session() -> Session {
        Session::with_engine(
            Box::new(OneLine { silent: false }),
            Dictionary::from_json("{}").unwrap(),
            "none",
            Config::default(),
        )
    }

    fn nothing_lent() -> Option<MeetingTools> {
        None
    }

    fn quiet() -> AtomicBool {
        AtomicBool::new(false)
    }

    /// A job that may always hold a model.
    fn holds(_: bool) -> bool {
        true
    }

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "macalla-desktop-files-test-{name}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// Two seconds of 16 kHz mono 16-bit silence.
    fn write_wav(path: &Path) {
        let samples = 32_000u32;
        let data_len = samples * 2;
        let mut bytes = Vec::new();
        bytes.extend_from_slice(b"RIFF");
        bytes.extend_from_slice(&(36 + data_len).to_le_bytes());
        bytes.extend_from_slice(b"WAVEfmt ");
        bytes.extend_from_slice(&16u32.to_le_bytes());
        bytes.extend_from_slice(&1u16.to_le_bytes());
        bytes.extend_from_slice(&1u16.to_le_bytes());
        bytes.extend_from_slice(&16_000u32.to_le_bytes());
        bytes.extend_from_slice(&32_000u32.to_le_bytes());
        bytes.extend_from_slice(&2u16.to_le_bytes());
        bytes.extend_from_slice(&16u16.to_le_bytes());
        bytes.extend_from_slice(b"data");
        bytes.extend_from_slice(&data_len.to_le_bytes());
        bytes.resize(bytes.len() + data_len as usize, 0);
        std::fs::write(path, bytes).unwrap();
    }

    fn vtt(name: &str) -> PathBuf {
        let path = temp_dir(name).join("meeting.vtt");
        std::fs::write(
            &path,
            "WEBVTT\n\n00:00:01.000 --> 00:00:03.000\n<v Aoife Byrne>We ship on Friday.\n",
        )
        .unwrap();
        path
    }

    fn view(job: u64) -> MeetingView {
        MeetingView {
            job,
            revision: 0,
            name: "meeting.vtt".into(),
            turns: Vec::new(),
            named_speakers: false,
            audio_ms: None,
            tidied: None,
            summary: None,
            summary_by: None,
            summary_out_of_date: false,
            summary_notes_changed: false,
            ended_early: None,
            held: None,
            cut_short: false,
            library_id: None,
            notes: String::new(),
            live: false,
            summary_parts: None,
            voices: Vec::new(),
            voices_lost: None,
        }
    }

    #[test]
    fn a_transcript_file_opens_without_borrowing_the_engine() {
        let borrowed = AtomicUsize::new(0);
        let lend = || {
            borrowed.fetch_add(1, Ordering::SeqCst);
            lent()
        };

        let view = run_job(1, &vtt("vtt"), None, &lend, &holds, &mut |_| {}, &quiet()).unwrap();

        assert_eq!(borrowed.load(Ordering::SeqCst), 0);
        assert_eq!(view.name, "meeting.vtt");
        assert!(view.named_speakers);
        assert_eq!(view.turns[0].speaker.as_deref(), Some("Aoife Byrne"));
        assert_eq!(view.audio_ms, None);
        assert_eq!(view.tidied, None);
    }

    #[test]
    fn a_recording_with_no_engine_open_says_so() {
        let path = temp_dir("no-engine").join("meeting.wav");
        write_wav(&path);

        let result = run_job(2, &path, None, &nothing_lent, &holds, &mut |_| {}, &quiet());

        assert_eq!(result, Err(NO_ENGINE.to_string()));
    }

    #[test]
    fn a_recording_is_heard_on_the_lent_engine_with_progress() {
        let path = temp_dir("wav").join("meeting.wav");
        write_wav(&path);
        let mut seen = Vec::new();

        let view = run_job(
            3,
            &path,
            None,
            &lent,
            &holds,
            &mut |p| seen.push(p),
            &quiet(),
        )
        .unwrap();

        assert_eq!(view.job, 3);
        assert_eq!(view.turns.len(), 1);
        assert_eq!(view.audio_ms, Some(2_000));
        assert!(seen.iter().all(|p| p.phase == "hearing" && p.job == 3));
        assert_eq!(seen.last().map(|p| (p.done, p.of)), Some((2_000, 2_000)));
    }

    #[test]
    fn a_recording_with_nothing_in_it_says_so_in_a_sentence() {
        let path = temp_dir("silent").join("meeting.wav");
        write_wav(&path);

        let result = run_job(
            4,
            &path,
            None,
            &|| lent_on(true),
            &holds,
            &mut |_| {},
            &quiet(),
        );

        assert_eq!(
            result,
            Err("Nothing was heard in this recording.".to_string())
        );
    }

    #[test]
    fn tidying_with_cleanup_off_is_refused_with_a_sentence() {
        let path = temp_dir("tidy-off").join("meeting.wav");
        write_wav(&path);

        let result = run_job(
            5,
            &path,
            Some("Your server"),
            &lent,
            &holds,
            &mut |_| {},
            &quiet(),
        );

        assert_eq!(result, Err(CLEANUP_OFF.to_string()));
    }

    #[test]
    fn tidying_a_transcript_with_no_engine_open_names_what_is_missing() {
        let result = run_job(
            6,
            &vtt("tidy-no-session"),
            Some("Your server"),
            &nothing_lent,
            &holds,
            &mut |_| {},
            &quiet(),
        );

        assert_eq!(result, Err(NO_SESSION.to_string()));
    }

    #[test]
    fn nothing_is_sent_unless_the_cleanup_choice_is_still_the_one_shown() {
        assert_eq!(same_choice("a1b2", "a1b2"), Ok(()));
        assert_eq!(same_choice("a1b2", "c3d4"), Err(CHOICE_CHANGED.to_string()));
    }

    #[test]
    fn a_stopped_job_ends_with_a_sentence_and_keeps_nothing() {
        let path = temp_dir("stopped").join("meeting.wav");
        write_wav(&path);

        let result = run_job(
            7,
            &path,
            None,
            &lent,
            &holds,
            &mut |_| {},
            &AtomicBool::new(true),
        );

        assert_eq!(
            result,
            Err("Stopped. Nothing from this file was kept.".to_string())
        );
    }

    #[test]
    fn only_one_job_runs_at_a_time_and_the_next_may_start_after() {
        let meetings = Meetings::default();

        let (first, _) = meetings.begin().unwrap();
        assert_eq!(
            meetings.begin().map(|(job, _)| job),
            Err(CommandError::from(BUSY))
        );

        meetings.end(first, None);
        let (second, _) = meetings.begin().unwrap();
        assert_eq!(second, first + 1);
    }

    #[test]
    fn a_finished_job_keeps_its_meeting_and_a_failed_one_keeps_the_last() {
        let meetings = Meetings::default();

        let (first, _) = meetings.begin().unwrap();
        meetings.end(first, Some(view(first)));
        let (second, _) = meetings.begin().unwrap();
        meetings.end(second, None);

        assert_eq!(meetings.current().map(|v| v.job), Some(first));
    }

    #[test]
    fn a_summary_is_kept_only_while_its_meeting_is_still_the_current_one() {
        let meetings = Meetings::default();
        let (first, _) = meetings.begin().unwrap();
        meetings.end(first, Some(view(first)));

        // Summarised, then cleared before it finished: the clear stands.
        let (job, _, summarising) = meetings.begin_summary().unwrap();
        meetings.clear();
        meetings.end_summary(job, Some(summarising));
        assert_eq!(meetings.current(), None);

        // Summarised, then another file finished first: the newer file stays.
        let (third, _) = meetings.begin().unwrap();
        meetings.end(third, Some(view(third)));
        let (job, _, summarising) = meetings.begin_summary().unwrap();
        let mut summarised = summarising;
        summarised.summary_by = Some("Apple Intelligence".into());
        // A file job cannot start while the summary runs, so the change is
        // made directly, as a later file would leave it.
        if let Ok(mut inner) = meetings.0.lock() {
            inner.current = Some(view(99));
        }
        meetings.end_summary(job, Some(summarised));
        assert_eq!(meetings.current().map(|v| v.job), Some(99));
    }

    #[test]
    fn a_job_has_ended_before_the_page_hears_that_it_has() {
        let meetings = Meetings::default();
        let idle = || meetings.0.lock().unwrap().running.is_none();

        let (file, _) = meetings.begin().unwrap();
        let mut told = 0;
        meetings.finish(file, Ok(view(file)), |ending| {
            assert!(matches!(ending, Ending::Transcript(_)));
            assert!(idle(), "a file's transcript");
            assert_eq!(
                meetings.current().map(|v| v.job),
                Some(file),
                "the file's meeting is kept before the page hears of it"
            );
            told += 1;
        });
        let (failed, _) = meetings.begin().unwrap();
        meetings.finish(failed, Err("no".into()), |ending| {
            assert!(matches!(ending, Ending::Error(ErrorEvent { job, .. }) if job == failed));
            assert!(idle(), "a file's error");
            told += 1;
        });

        let (summary, _, current) = meetings.begin_summary().unwrap();
        let mut summarised = current;
        summarised.summary_by = Some("Local".into());
        meetings.finish_summary(summary, Ok(summarised), |ending| {
            assert!(matches!(ending, Ending::Summary(_)));
            assert!(idle(), "a summary");
            assert_eq!(
                meetings.current().and_then(|v| v.summary_by),
                Some("Local".to_string()),
                "the summary is kept before the page hears of it"
            );
            told += 1;
        });
        let (stopped, _, _) = meetings.begin_summary().unwrap();
        meetings.finish_summary(stopped, Err(SUMMARY_STOPPED.into()), |ending| {
            assert!(matches!(ending, Ending::Error(ErrorEvent { job, .. }) if job == stopped));
            assert!(idle(), "a summary's error");
            told += 1;
        });
        assert_eq!(told, 4);
    }

    #[test]
    fn a_running_summary_can_be_found_again_with_its_stop_and_last_progress() {
        use macalla_core::meeting_summary::PartProgress;
        let meetings = Meetings::default();
        let (file, _) = meetings.begin().unwrap();
        assert_eq!(
            meetings.running_summary(),
            None,
            "a file job is not a summary"
        );
        meetings.end(file, Some(view(file)));

        let (job, _, _) = meetings.begin_summary().unwrap();
        let found = meetings.running_summary().expect("the summary runs");
        assert_eq!(
            (found.job, found.stopping, found.destination, found.progress),
            (job, false, None, None)
        );

        meetings.summary_built(job, "Apple Intelligence", Some("A part takes a while."));
        let found = meetings.running_summary().expect("still running");
        assert_eq!(
            (found.destination.as_deref(), found.pace.as_deref()),
            (Some("Apple Intelligence"), Some("A part takes a while.")),
            "what is running, not what the settings say now"
        );

        let started = summary_progress(file, PartProgress::Started { part: 1, of: 2 });
        meetings.summary_progressed(job, started.clone());
        meetings.summary_progressed(
            job + 1,
            summary_progress(file, PartProgress::Finished { part: 2, of: 2 }),
        );
        meetings.stop();
        let found = meetings.running_summary().expect("still running");
        assert_eq!(
            (found.stopping, found.progress),
            (true, Some(started)),
            "another job's progress is not kept"
        );

        meetings.end_summary(job, None);
        assert_eq!(meetings.running_summary(), None);
    }

    #[test]
    fn summary_progress_names_the_meeting_the_stage_and_the_part() {
        use macalla_core::meeting_summary::PartProgress;
        assert_eq!(
            summary_progress(7, PartProgress::Started { part: 1, of: 3 }),
            SummaryProgressEvent {
                job: 7,
                stage: "started",
                part: 1,
                of: 3
            }
        );
        assert_eq!(
            summary_progress(7, PartProgress::Finished { part: 3, of: 3 }).stage,
            "finished"
        );
    }

    #[test]
    fn with_no_meeting_there_is_nothing_to_summarise() {
        let result = Meetings::default().begin_summary().map(|(job, _, _)| job);

        assert_eq!(
            result,
            Err(CommandError::from(
                "There is no file on the Files page to summarise."
            ))
        );
    }

    #[test]
    fn a_file_that_will_not_decode_as_audio_is_not_blamed_on_the_microphone() {
        let error = macalla_session::Error::Platform(macalla_platform::Error::Audio(
            "cannot open /tmp/meeting.wav: unexpected end of file".to_string(),
        ));
        assert_eq!(say(error), "This recording could not be read as audio.");
    }

    #[test]
    fn quitting_stops_a_job_holding_a_model_and_waits_for_it() {
        let meetings = Meetings::default();
        let (job, stop) = meetings.begin().unwrap();
        assert!(meetings.holding_model(job, true));
        let finished = Arc::new(AtomicBool::new(false));
        let thread = {
            let finished = Arc::clone(&finished);
            std::thread::spawn(move || {
                while !stop.load(Ordering::Relaxed) {
                    std::thread::sleep(std::time::Duration::from_millis(5));
                }
                finished.store(true, Ordering::Relaxed);
            })
        };
        meetings.attach(job, thread);

        meetings.stop_now();
        let bounded = meetings.wait_until(Instant::now() + std::time::Duration::from_secs(1));

        assert!(bounded, "the job finished well inside the deadline");
        assert!(finished.load(Ordering::Relaxed));
    }

    #[test]
    fn quitting_gives_up_at_the_deadline_on_a_job_that_never_stops() {
        let meetings = Meetings::default();
        let (job, _stop) = meetings.begin().unwrap();
        assert!(meetings.holding_model(job, true));
        // Ignores the stop flag entirely, unlike a real job, but still ends
        // on its own so the test does not leak a thread that runs forever.
        // Sleeps far past the 50 ms deadline below, rather than something
        // closer to it, so a scheduling delay on a busy shared machine
        // between spawning this thread and calling `wait_until` cannot let
        // the sleep finish first and pass the test for the wrong reason.
        let thread = std::thread::spawn(|| {
            std::thread::sleep(std::time::Duration::from_secs(5));
        });
        meetings.attach(job, thread);

        meetings.stop_now();
        let bounded = meetings.wait_until(Instant::now() + std::time::Duration::from_millis(50));

        assert!(
            !bounded,
            "a job that ignores stop must not hang the deadline"
        );
    }

    #[test]
    fn quitting_tells_a_summary_to_stop_without_waiting_for_it() {
        let meetings = Meetings::default();
        let (first, _) = meetings.begin().unwrap();
        meetings.end(first, Some(view(first)));
        let (job, stop, _) = meetings.begin_summary().unwrap();
        let gate = Arc::new(AtomicBool::new(false));
        let thread = {
            let gate = Arc::clone(&gate);
            // Held until the test lets it go, as a request still out would be.
            std::thread::spawn(move || {
                while !gate.load(Ordering::Relaxed) {
                    std::thread::sleep(std::time::Duration::from_millis(5));
                }
            })
        };
        meetings.attach(job, thread);

        meetings.stop_now();
        let bounded = meetings.wait_until(Instant::now() + std::time::Duration::from_secs(1));

        assert!(bounded, "a summary holds no model, so nothing waits for it");
        assert!(stop.load(Ordering::Relaxed));
        gate.store(true, Ordering::Relaxed);
    }

    #[test]
    fn the_text_to_copy_names_each_speaker_it_has() {
        let turn = |speaker: Option<&str>, text: &str| TurnView {
            can_change_voice: false,
            voice_label: None,
            speaker: speaker.map(str::to_string),
            label: speaker.map(str::to_string),
            start_ms: 0,
            end_ms: 1_000,
            text: text.into(),
            edit_label: String::new(),
        };
        let mut meeting = view(1);
        meeting.turns = vec![
            turn(Some("Aoife Byrne"), "We ship on Friday."),
            turn(None, "Agreed."),
        ];

        assert_eq!(
            transcript_text(&meeting),
            "Aoife Byrne: We ship on Friday.\n\nAgreed."
        );
    }

    /// The Markdown writer and its own tests live in
    /// `macalla_core::markdown`; this checks the wiring only: the
    /// catalogue's words reach the file, the out-of-date sentence is there
    /// exactly when the view says so, a summary's parts are flattened, and
    /// a turn is named by its label, falling back to its speaker.
    #[test]
    fn saving_as_markdown_uses_the_catalogue_and_the_views_names() {
        let turn =
            |speaker: Option<&str>, label: Option<&str>, start_ms: u64, text: &str| TurnView {
                can_change_voice: false,
                voice_label: None,
                speaker: speaker.map(str::to_string),
                label: label.map(str::to_string),
                start_ms,
                end_ms: start_ms + 1_000,
                text: text.into(),
                edit_label: String::new(),
            };
        let item = |text: &str, quote: &str, owner: Option<&str>, said: &str| ItemView {
            text: text.into(),
            quote: quote.into(),
            owner: owner.map(str::to_string),
            turn: 0,
            said: said.into(),
            from_notes: false,
        };
        let part = |key_points, decisions, action_items| PartView {
            start_ms: 0,
            end_ms: 1_000,
            key_points,
            decisions,
            action_items,
            dropped: 0,
            notes_shortened: false,
            error: Some("not shown".into()),
        };
        let mut meeting = view(1);
        meeting.name = "Team Sync.m4a".into();
        meeting.turns = vec![
            turn(
                Some("aoife-id"),
                Some("Aoife Byrne"),
                0,
                "We ship on Friday.",
            ),
            turn(Some("Others"), None, 65_000, "Agreed."),
            turn(None, None, 3_725_000, "Late words."),
        ];
        meeting.summary = Some(vec![
            part(
                vec![item(
                    "  Ship on Friday. ",
                    "We ship on Friday",
                    None,
                    "Aoife Byrne, 0:00",
                )],
                vec![item(
                    "Friday it is.",
                    "Agreed",
                    Some(" Aoife Byrne "),
                    "Others, 1:05",
                )],
                vec![],
            ),
            part(
                vec![],
                vec![],
                vec![item("Confirm.", "Late words", Some("Ciara"), "1:02:05")],
            ),
        ]);
        let summary_and_turns = "## Key points\n\n\
            - Ship on Friday. \u{201c}We ship on Friday\u{201d} (Aoife Byrne, 0:00)\n\n\
            ## Decisions\n\n\
            - Aoife Byrne: Friday it is. \u{201c}Agreed\u{201d} (Others, 1:05)\n\n\
            ## Action items\n\n\
            - Ciara: Confirm. \u{201c}Late words\u{201d} (1:02:05)\n\n\
            ## Transcript\n\n\
            **Aoife Byrne** (0:00) We ship on Friday.\n\n\
            **Others** (1:05) Agreed.\n\n\
            (1:02:05) Late words.\n";

        assert_eq!(
            meeting_markdown(&meeting),
            format!("# Team Sync.m4a\n\n{summary_and_turns}")
        );
        meeting.summary_out_of_date = true;
        assert_eq!(
            meeting_markdown(&meeting),
            format!(
                "# Team Sync.m4a\n\n{}\n\n{summary_and_turns}",
                crate::meeting_words::SUMMARY_OUT_OF_DATE
            )
        );
    }

    #[test]
    fn the_vtt_export_round_trips_through_the_reader() {
        let mut meeting = view(1);
        meeting.turns = vec![
            TurnView {
                can_change_voice: false,
                voice_label: None,
                speaker: Some("Aoife Byrne".into()),
                label: Some("Aoife Byrne".into()),
                start_ms: 1_200,
                end_ms: 3_450,
                text: "We ship on Friday.".into(),
                edit_label: String::new(),
            },
            TurnView {
                can_change_voice: false,
                voice_label: None,
                speaker: None,
                label: None,
                start_ms: 3_600,
                end_ms: 5_000,
                text: "Agreed.".into(),
                edit_label: String::new(),
            },
        ];

        let written = macalla_core::vtt::write(&vtt_turns(&meeting));
        let read = macalla_core::vtt::parse(&written).unwrap();

        assert_eq!(
            read.turns(),
            vec![
                macalla_core::vtt::Turn {
                    speaker: Some("Aoife Byrne".into()),
                    start_ms: 1_200,
                    end_ms: 3_450,
                    text: "We ship on Friday.".into(),
                },
                macalla_core::vtt::Turn {
                    speaker: None,
                    start_ms: 3_600,
                    end_ms: 5_000,
                    text: "Agreed.".into(),
                },
            ]
        );
    }

    #[test]
    fn saving_never_overwrites_a_file_already_there() {
        let dir = temp_dir("save");

        let first = save_new(&dir, "Weekly call.m4a", "2026-09-14", "txt", "first").unwrap();
        let second = save_new(&dir, "Weekly call.m4a", "2026-09-14", "txt", "second").unwrap();

        assert_eq!(
            first.file_name().unwrap(),
            "Weekly call transcript 2026-09-14.txt"
        );
        assert_eq!(
            second.file_name().unwrap(),
            "Weekly call transcript 2026-09-14-2.txt"
        );
        assert_eq!(std::fs::read_to_string(&first).unwrap(), "first");
        assert_eq!(std::fs::read_to_string(&second).unwrap(), "second");
    }

    #[test]
    fn a_name_starting_with_a_dot_does_not_save_as_a_hidden_file() {
        let dir = temp_dir("dotfile");

        let saved = save_new(&dir, ".vtt", "2026-09-14", "txt", "text").unwrap();

        let name = saved.file_name().unwrap().to_string_lossy().into_owned();
        assert!(!name.starts_with('.'), "{name}");
        assert_eq!(name, "vtt transcript 2026-09-14.txt");
    }

    #[test]
    fn a_file_with_no_usable_name_saves_as_just_transcript() {
        let dir = temp_dir("no-stem");

        let saved = save_new(&dir, "", "2026-09-14", "txt", "text").unwrap();

        let name = saved.file_name().unwrap().to_string_lossy().into_owned();
        assert_eq!(name, "transcript 2026-09-14.txt");
    }

    #[test]
    fn each_extension_gets_its_own_file_and_its_own_never_overwrite_counter() {
        let dir = temp_dir("save-extensions");

        for extension in ["txt", "vtt", "srt", "md"] {
            let first = save_new(&dir, "Weekly call.m4a", "2026-09-14", extension, "one").unwrap();
            let second = save_new(&dir, "Weekly call.m4a", "2026-09-14", extension, "two").unwrap();

            assert_eq!(
                first.file_name().unwrap().to_string_lossy(),
                format!("Weekly call transcript 2026-09-14.{extension}")
            );
            assert_eq!(
                second.file_name().unwrap().to_string_lossy(),
                format!("Weekly call transcript 2026-09-14-2.{extension}")
            );
            assert_eq!(std::fs::read_to_string(&first).unwrap(), "one");
            assert_eq!(std::fs::read_to_string(&second).unwrap(), "two");
        }
    }

    #[test]
    fn a_job_holds_a_model_only_when_marked_and_never_once_told_to_stop() {
        let meetings = Meetings::default();
        let (job, stop) = meetings.begin().unwrap();

        assert!(meetings.holding_model(job, true));
        assert!(meetings.holding_model(job, false));
        assert!(
            !meetings.holding_model(job + 1, true),
            "another job's number changes nothing"
        );
        // Quitting sets the stop first, so the job borrows nothing and there
        // is nothing to wait for.
        stop.store(true, Ordering::Relaxed);
        assert!(!meetings.holding_model(job, true));
    }

    #[test]
    fn a_recording_whose_separator_fails_says_so_and_is_kept_with_it() {
        let path = temp_dir("wav-separator-fails").join("meeting.wav");
        write_wav(&path);
        let (meetings, library) = with_library();
        let (job, _) = meetings.begin().unwrap();

        let view = run_job(
            job,
            &path,
            None,
            &separating(lent, NoVoices),
            &holds,
            &mut |_| {},
            &quiet(),
        )
        .unwrap();
        assert_eq!(view.voices_lost, Some(VoicesLost::Failed));
        meetings.finish(job, Ok(view), |_| {});

        let id = meetings.current().unwrap().library_id.unwrap();
        assert_eq!(
            library.meeting(id).unwrap().unwrap().voices_lost,
            Some(VoicesLost::Failed)
        );
        assert_eq!(
            voices_lost_said(&meetings),
            "Macalla could not tell the voices apart in this meeting. All the words are here."
        );
    }

    #[test]
    fn a_recording_holds_a_model_only_while_heard_and_a_transcript_never_does() {
        let marks = std::sync::Mutex::new(Vec::new());
        let hold = |holds: bool| {
            marks.lock().unwrap().push(holds);
            true
        };
        let path = temp_dir("marks").join("meeting.wav");
        write_wav(&path);

        run_job(8, &path, None, &lent, &hold, &mut |_| {}, &quiet()).unwrap();
        assert_eq!(*marks.lock().unwrap(), [true, false]);

        marks.lock().unwrap().clear();
        run_job(
            9,
            &vtt("marks-vtt"),
            None,
            &lent,
            &hold,
            &mut |_| {},
            &quiet(),
        )
        .unwrap();
        assert!(marks.lock().unwrap().is_empty());
    }

    #[test]
    fn a_stop_that_lands_while_a_recording_is_decoded_hears_nothing() {
        let path = temp_dir("stop-decode").join("meeting.wav");
        write_wav(&path);
        // As quitting leaves it: the job may no longer hold a model.
        let refused = |_: bool| false;

        let result = run_job(10, &path, None, &lent, &refused, &mut |_| {}, &quiet());

        assert_eq!(
            result,
            Err("Stopped. Nothing from this file was kept.".to_string())
        );
    }

    fn touch(dir: &Path, name: &str) -> PathBuf {
        let path = dir.join(name);
        std::fs::write(&path, b"x").unwrap();
        path
    }

    #[test]
    fn a_path_the_panel_or_a_drop_never_gave_is_refused() {
        let dir = temp_dir("chosen-unrecorded");
        let path = touch(&dir, "meeting.wav");

        assert_eq!(ChosenFiles::default().take(&path), None);
    }

    #[test]
    fn a_recorded_path_is_taken_once_then_refused() {
        let dir = temp_dir("chosen-one-shot");
        let path = touch(&dir, "meeting.wav");
        let chosen = ChosenFiles::default();
        chosen.record(&path).unwrap();

        assert_eq!(chosen.take(&path), Some(path.canonicalize().unwrap()));
        assert_eq!(chosen.take(&path), None, "a path is taken only once");
    }

    #[test]
    fn a_dotdot_spelling_of_the_same_recorded_file_is_accepted_by_design() {
        let dir = temp_dir("chosen-dotdot-same");
        let sub = dir.join("sub");
        std::fs::create_dir_all(&sub).unwrap();
        let path = touch(&sub, "meeting.wav");
        let chosen = ChosenFiles::default();
        chosen.record(&path).unwrap();

        // Canonicalising both sides means a `..` spelling of the very same
        // file the panel or a drop gave still compares equal, on purpose.
        let respelled = sub.join("..").join("sub").join("meeting.wav");
        assert_eq!(chosen.take(&respelled), Some(path.canonicalize().unwrap()));
    }

    #[test]
    fn a_dotdot_path_resolving_to_a_different_file_is_refused() {
        let dir = temp_dir("chosen-dotdot-different");
        let a = dir.join("a");
        let b = dir.join("b");
        std::fs::create_dir_all(&a).unwrap();
        std::fs::create_dir_all(&b).unwrap();
        let recorded = touch(&a, "meeting.wav");
        touch(&b, "meeting.wav");
        let chosen = ChosenFiles::default();
        chosen.record(&recorded).unwrap();

        // Spelled from `a`, but `..` walks it back out to the file in `b`,
        // which was never recorded.
        let other_file = a.join("..").join("b").join("meeting.wav");
        assert_eq!(chosen.take(&other_file), None);
    }

    #[test]
    fn a_path_that_cannot_be_canonicalised_is_refused() {
        let dir = temp_dir("chosen-missing");
        let missing = dir.join("nothing-here.wav");

        assert_eq!(ChosenFiles::default().take(&missing), None);
        assert!(ChosenFiles::default().record(&missing).is_err());
    }

    #[test]
    fn recording_keeps_only_the_most_recent_few_paths() {
        let dir = temp_dir("chosen-bounded");
        let chosen = ChosenFiles::default();
        let paths: Vec<PathBuf> = (0..MAX_CHOSEN + 2)
            .map(|n| touch(&dir, &format!("meeting-{n}.wav")))
            .collect();
        for path in &paths {
            chosen.record(path).unwrap();
        }

        assert_eq!(chosen.take(&paths[0]), None, "the oldest was dropped");
        assert!(chosen.take(paths.last().unwrap()).is_some());
    }

    #[test]
    fn clearing_forgets_a_recorded_path() {
        let dir = temp_dir("chosen-cleared");
        let path = touch(&dir, "meeting.wav");
        let chosen = ChosenFiles::default();
        chosen.record(&path).unwrap();

        chosen.clear();

        assert_eq!(chosen.take(&path), None);
    }

    #[cfg(unix)]
    #[test]
    fn a_symlinked_path_and_the_real_path_it_resolves_to_compare_equal() {
        let dir = temp_dir("chosen-symlink");
        let real_dir = dir.join("real");
        std::fs::create_dir_all(&real_dir).unwrap();
        let real_file = touch(&real_dir, "meeting.wav");
        let link_dir = dir.join("link");
        std::os::unix::fs::symlink(&real_dir, &link_dir).unwrap();
        let via_link = link_dir.join("meeting.wav");

        // Recorded through the symlink, taken by the real path.
        let chosen = ChosenFiles::default();
        chosen.record(&via_link).unwrap();
        assert!(chosen.take(&real_file).is_some());

        // And the reverse: recorded by the real path, taken through the
        // symlink.
        chosen.record(&real_file).unwrap();
        assert!(chosen.take(&via_link).is_some());
    }

    #[test]
    fn a_drop_or_a_pick_of_several_is_one_choice_so_a_big_batch_keeps_its_first_files() {
        let dir = temp_dir("chosen-batch");
        let chosen = ChosenFiles::default();
        let batch: Vec<PathBuf> = (0..20)
            .map(|n| touch(&dir, &format!("part-{n}.wav")))
            .collect();
        chosen.record_dropped(&batch);
        // More choices after it, short of pushing the batch out.
        for n in 0..MAX_CHOSEN - 1 {
            chosen
                .record(&touch(&dir, &format!("later-{n}.wav")))
                .unwrap();
        }

        for path in &batch {
            assert!(chosen.take(path).is_some(), "{path:?} was recorded");
        }
        assert_eq!(chosen.take(&batch[0]), None, "and each is taken once");
    }

    #[test]
    fn a_drop_records_every_path_it_can_and_leaves_out_one_that_is_not_there() {
        let dir = temp_dir("chosen-drop-missing");
        let there = touch(&dir, "there.wav");
        let missing = dir.join("gone.wav");
        let chosen = ChosenFiles::default();

        let dropped = [missing.clone(), there.clone()];
        let recorded = chosen.record_all(&dropped);

        assert_eq!(recorded, [there.as_path()]);
        assert_eq!(chosen.take(&missing), None);
        assert!(chosen.take(&there).is_some());
    }

    #[test]
    fn a_path_in_a_batch_that_was_never_chosen_is_refused_while_the_chosen_ones_are_taken() {
        let dir = temp_dir("chosen-batch-mixed");
        let chosen_one = touch(&dir, "chosen.wav");
        let never = touch(&dir, "never.wav");
        let chosen = ChosenFiles::default();
        chosen.record_dropped(std::slice::from_ref(&chosen_one));

        assert_eq!(chosen.take(&never), None);
        assert!(chosen.take(&chosen_one).is_some());
    }

    /// An engine like [`OneLine`] that counts how many of it were made and
    /// how many streams it opened, to show a batch loads no second engine.
    struct Counted {
        streams: Arc<AtomicUsize>,
    }

    impl Counted {
        fn new(instances: &AtomicUsize, streams: &Arc<AtomicUsize>) -> Self {
            instances.fetch_add(1, Ordering::SeqCst);
            Self {
                streams: Arc::clone(streams),
            }
        }
    }

    impl SttEngine for Counted {
        fn id(&self) -> &'static str {
            "counted"
        }
        fn caps(&self) -> EngineCaps {
            OneLine { silent: false }.caps()
        }
        fn stream(&self, ctx: &SttContext) -> macalla_core::Result<Box<dyn SttStream>> {
            self.streams.fetch_add(1, Ordering::SeqCst);
            OneLine { silent: false }.stream(ctx)
        }
        fn transcribe(
            &self,
            _audio: &AudioSegment,
            _ctx: &SttContext,
        ) -> macalla_core::Result<Transcript> {
            unreachable!("a file streams to an engine that segments for itself")
        }
    }

    /// Saves into `dir` as the app saves into Downloads.
    fn saving_into(dir: &Path) -> impl FnMut(&str, &str, &str) -> std::io::Result<PathBuf> + '_ {
        move |name, extension, text| save_new(dir, name, "2026-09-25", extension, text)
    }

    fn states(batch: &Batch) -> Vec<&'static str> {
        batch.view().rows.iter().map(|r| r.state).collect()
    }

    fn batch_of(paths: &[Option<PathBuf>]) -> Batch {
        Batch::new(
            1,
            paths
                .iter()
                .map(|p| p.as_deref().map(file_name).unwrap_or_default())
                .collect(),
        )
    }

    #[test]
    fn a_batch_hears_each_file_on_one_engine_and_saves_each_as_it_finishes() {
        let dir = temp_dir("batch-files");
        let out = temp_dir("batch-out");
        let first = dir.join("standup.wav");
        let second = dir.join("retro.wav");
        write_wav(&first);
        write_wav(&second);
        let paths = [Some(first), Some(vtt("batch-vtt")), Some(second)];
        let (instances, streams) = (AtomicUsize::new(0), Arc::new(AtomicUsize::new(0)));
        let session = Session::with_engine(
            Box::new(Counted::new(&instances, &streams)),
            Dictionary::from_json("{}").unwrap(),
            "none",
            Config::default(),
        );
        // Every loan, to show each file was heard on the one instance.
        let loans = std::sync::Mutex::new(Vec::new());
        let lend = || {
            let tools = session.meeting_tools().ok()?;
            loans.lock().unwrap().push(tools.clone());
            Some(tools)
        };
        let mut batch = batch_of(&paths);
        // What was on disk when each row finished: a file is saved before the
        // next one starts.
        let mut saved_by_then = Vec::new();

        run_batch(
            &mut batch,
            &paths,
            &FORMATS[0],
            &mut saving_into(&out),
            &lend,
            &holds,
            &mut |b, index| {
                if b.rows[index].state == RowState::Done {
                    saved_by_then.push(std::fs::read_dir(&out).unwrap().count());
                }
            },
            &quiet(),
        );

        assert_eq!(states(&batch), ["done", "done", "done"]);
        assert_eq!(saved_by_then, [1, 2, 3]);
        assert_eq!(instances.load(Ordering::SeqCst), 1);
        let loans = loans.into_inner().unwrap();
        assert!(loans.len() >= 3, "pinned, then lent for each recording");
        let pin = loans[0].pin();
        assert!(
            loans.iter().all(|tools| pin.lends(tools)),
            "every file saw the same engine instance"
        );
        assert_eq!(streams.load(Ordering::SeqCst), 2, "one per recording");
        let saved: Vec<String> = batch
            .rows
            .iter()
            .map(|r| std::fs::read_to_string(r.saved.as_ref().unwrap()).unwrap())
            .collect();
        assert_eq!(
            saved,
            [
                "We ship on friday",
                "Aoife Byrne: We ship on Friday.",
                "We ship on friday"
            ]
        );
        assert_eq!(
            batch.rows[0].saved.as_ref().unwrap().file_name().unwrap(),
            "standup transcript 2026-09-25.txt"
        );
        let view = batch.view();
        assert_eq!(
            view.rows[1].status,
            crate::meeting_words::batch_saved(&view.rows[1].saved.clone().unwrap())
        );
    }

    #[test]
    fn a_batch_saves_as_webvtt_that_reads_back_as_the_same_turns() {
        let out = temp_dir("batch-vtt-out");
        let paths = [Some(vtt("batch-vtt-in"))];
        let mut batch = batch_of(&paths);
        let vtt = format_by_extension("vtt").expect("offered");

        run_batch(
            &mut batch,
            &paths,
            vtt,
            &mut saving_into(&out),
            &nothing_lent,
            &holds,
            &mut |_, _| {},
            &quiet(),
        );

        let saved = batch.rows[0].saved.clone().expect("saved");
        assert_eq!(saved.extension().unwrap(), "vtt");
        let Ok(MeetingFile::Transcript(back)) = meeting::open_file(&saved) else {
            panic!("the saved file reads back as a transcript");
        };
        let turns: Vec<(Option<&str>, u64, u64, &str)> = back
            .turns
            .iter()
            .map(|t| (t.speaker.as_deref(), t.start_ms, t.end_ms, t.text.as_str()))
            .collect();
        assert_eq!(
            turns,
            [(Some("Aoife Byrne"), 1_000, 3_000, "We ship on Friday.")]
        );
    }

    #[test]
    fn one_list_offers_text_webvtt_srt_and_markdown_in_that_order() {
        let offered: Vec<(&str, &str)> = FORMATS.iter().map(|f| (f.extension, f.label)).collect();
        assert_eq!(
            offered,
            [
                ("txt", crate::meeting_words::FORMAT_TEXT),
                ("vtt", crate::meeting_words::FORMAT_VTT),
                ("srt", crate::meeting_words::FORMAT_SRT),
                ("md", crate::meeting_words::FORMAT_MARKDOWN),
            ]
        );
        assert!(format_by_extension("markdown").is_none());
        assert!(format_by_extension(".md").is_none());
        // The page's list is this one, labels and all.
        let words = live_words(false);
        let page: Vec<(&str, &str)> = words
            .formats
            .iter()
            .map(|f| (f.extension, f.label))
            .collect();
        assert_eq!(page, offered);
    }

    #[test]
    fn a_batch_can_save_in_every_format_the_card_offers() {
        for format in FORMATS {
            let out = temp_dir(&format!("batch-every-{}-out", format.extension));
            let paths = [Some(vtt(&format!("batch-every-{}-in", format.extension)))];
            let mut batch = batch_of(&paths);

            run_batch(
                &mut batch,
                &paths,
                format_by_extension(format.extension).expect("offered"),
                &mut saving_into(&out),
                &nothing_lent,
                &holds,
                &mut |_, _| {},
                &quiet(),
            );

            let saved = batch.rows[0].saved.clone().expect("saved");
            assert_eq!(saved.extension().unwrap(), format.extension);
            let written = std::fs::read_to_string(&saved).unwrap();
            assert!(
                written.contains("We ship on Friday."),
                "{}: {written:?}",
                format.extension
            );
        }
    }

    #[test]
    fn one_file_failing_fails_its_own_row_and_the_rest_carry_on() {
        let dir = temp_dir("batch-failing");
        let out = temp_dir("batch-failing-out");
        let broken = dir.join("broken.wav");
        std::fs::write(&broken, b"RIFF not really").unwrap();
        let paths = [Some(broken), None, Some(vtt("batch-after-failure"))];
        let mut batch = batch_of(&paths);

        run_batch(
            &mut batch,
            &paths,
            &FORMATS[0],
            &mut saving_into(&out),
            &lent,
            &holds,
            &mut |_, _| {},
            &quiet(),
        );

        assert_eq!(states(&batch), ["failed", "failed", "done"]);
        let view = batch.view();
        assert!(!view.rows[0].status.is_empty(), "says why in a sentence");
        assert_eq!(view.rows[1].status, NOT_CHOSEN);
        batch.running = false;
        assert_eq!(
            batch.view().summary,
            crate::meeting_words::batch_ended(1, 3)
        );
    }

    #[test]
    fn a_file_that_panics_fails_its_row_lets_go_of_the_model_and_the_rest_carry_on() {
        let dir = temp_dir("batch-panic");
        let out = temp_dir("batch-panic-out");
        let (first, second) = (dir.join("first.wav"), dir.join("second.wav"));
        write_wav(&first);
        write_wav(&second);
        let paths = [Some(first), Some(second)];
        let lent_count = AtomicUsize::new(0);
        let session = one_session();
        // The batch's first loan pins the engine; the first file's second
        // loan, the one it hears on, panics.
        let lend = || {
            if lent_count.fetch_add(1, Ordering::SeqCst) == 2 {
                panic!("the engine fell over");
            }
            session.meeting_tools().ok()
        };
        let marks = std::sync::Mutex::new(Vec::new());
        let hold = |holds: bool| {
            marks.lock().unwrap().push(holds);
            true
        };
        let mut batch = batch_of(&paths);

        run_batch(
            &mut batch,
            &paths,
            &FORMATS[0],
            &mut saving_into(&out),
            &lend,
            &hold,
            &mut |_, _| {},
            &quiet(),
        );

        assert_eq!(states(&batch), ["failed", "done"]);
        assert_eq!(
            batch.rows[0].why.as_deref(),
            Some(crate::meeting_words::BATCH_WENT_WRONG)
        );
        assert_eq!(*marks.lock().unwrap(), [true, false, true, false]);
    }

    #[test]
    fn stop_stops_the_file_being_heard_and_every_one_waiting_and_what_was_saved_stays() {
        let dir = temp_dir("batch-stop");
        let out = temp_dir("batch-stop-out");
        let (second, third) = (dir.join("second.wav"), dir.join("third.wav"));
        write_wav(&second);
        write_wav(&third);
        let paths = [Some(vtt("batch-stop-first")), Some(second), Some(third)];
        let session = one_session();
        let mut batch = batch_of(&paths);
        let stop = quiet();

        run_batch(
            &mut batch,
            &paths,
            &FORMATS[0],
            &mut saving_into(&out),
            &|| session.meeting_tools().ok(),
            &holds,
            // Stop is pressed as the second file opens.
            &mut |b, index| {
                if index == 1 && b.rows[1].state == RowState::Opening {
                    stop.store(true, Ordering::Relaxed);
                }
            },
            &stop,
        );

        assert_eq!(states(&batch), ["done", "stopped", "stopped"]);
        assert!(batch.rows[0].saved.as_ref().unwrap().exists());
        assert_eq!(
            batch.rows[1].why.as_deref(),
            Some("Stopped. Nothing from this file was kept.")
        );
        assert_eq!(
            batch.rows[2].why.as_deref(),
            Some(crate::meeting_words::BATCH_NOT_STARTED)
        );
        assert_eq!(std::fs::read_dir(&out).unwrap().count(), 1);
    }

    #[test]
    fn a_batch_never_overwrites_a_file_already_there_nor_one_of_its_own() {
        let a = temp_dir("batch-same-name-a");
        let b = temp_dir("batch-same-name-b");
        let out = temp_dir("batch-same-name-out");
        let existing = out.join("meeting transcript 2026-09-25.txt");
        std::fs::write(&existing, "keep me").unwrap();
        let text = "WEBVTT\n\n00:00:01.000 --> 00:00:02.000\nHello.\n";
        let (first, second) = (a.join("meeting.vtt"), b.join("meeting.vtt"));
        std::fs::write(&first, text).unwrap();
        std::fs::write(&second, text).unwrap();
        let paths = [Some(first), Some(second)];
        let mut batch = batch_of(&paths);

        run_batch(
            &mut batch,
            &paths,
            &FORMATS[0],
            &mut saving_into(&out),
            &nothing_lent,
            &holds,
            &mut |_, _| {},
            &quiet(),
        );

        assert_eq!(std::fs::read_to_string(&existing).unwrap(), "keep me");
        let names: Vec<String> = batch
            .rows
            .iter()
            .map(|r| {
                r.saved
                    .as_ref()
                    .unwrap()
                    .file_name()
                    .unwrap()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        assert_eq!(
            names,
            [
                "meeting transcript 2026-09-25-2.txt",
                "meeting transcript 2026-09-25-3.txt"
            ]
        );
    }

    #[test]
    fn a_transcript_that_cannot_be_saved_fails_its_row_with_a_sentence() {
        let paths = [Some(vtt("batch-unsaved"))];
        let mut batch = batch_of(&paths);

        run_batch(
            &mut batch,
            &paths,
            &FORMATS[0],
            &mut |_, _, _| Err(std::io::Error::other("disk full")),
            &nothing_lent,
            &holds,
            &mut |_, _| {},
            &quiet(),
        );

        assert_eq!(states(&batch), ["failed"]);
        assert_eq!(
            batch.view().rows[0].status,
            crate::meeting_words::BATCH_NOT_SAVED
        );
    }

    #[test]
    fn a_batch_opens_only_the_paths_that_were_chosen_and_each_only_once() {
        let dir = temp_dir("batch-paths");
        let chosen_one = touch(&dir, "chosen.wav");
        let never = touch(&dir, "never.wav");
        let as_given = |path: &Path| path.display().to_string();
        let chosen = ChosenFiles::default();
        chosen.record_dropped(std::slice::from_ref(&chosen_one));

        let taken = batch_paths(&chosen, &[as_given(&chosen_one), as_given(&never)]).unwrap();
        assert_eq!(taken, [Some(chosen_one.canonicalize().unwrap()), None]);

        assert_eq!(
            batch_paths(&chosen, &[as_given(&never)]),
            Err(NOT_CHOSEN),
            "a batch with no chosen path is refused whole"
        );

        chosen.record_dropped(std::slice::from_ref(&chosen_one));
        let twice = batch_paths(&chosen, &[as_given(&chosen_one), as_given(&chosen_one)]).unwrap();
        assert_eq!(
            twice,
            [Some(chosen_one.canonicalize().unwrap()), None],
            "a path chosen once is opened once"
        );
    }

    #[test]
    fn a_dropped_folder_is_not_recorded_nor_handed_to_the_page() {
        let dir = temp_dir("dropped-folder");
        let folder = dir.join("recordings");
        std::fs::create_dir_all(&folder).unwrap();
        let file = touch(&dir, "meeting.wav");
        let chosen = ChosenFiles::default();

        // What the page hears of a drop of the folder and the file: the file
        // alone, so it opens as one file and no batch of two starts.
        let for_page = chosen.record_dropped(&[folder.clone(), file.clone()]);
        assert_eq!(for_page, [file.display().to_string()]);
        assert!(chosen.take(&file).is_some());

        let dropped = [folder.clone(), file.clone()];
        let recorded = chosen.record_all(&dropped);

        assert_eq!(recorded, [file.as_path()]);
        assert_eq!(chosen.take(&folder), None);
    }

    #[test]
    fn a_busy_page_refuses_a_batch_before_it_takes_anything() {
        let meetings = Meetings::default();
        assert!(meetings.refuse_if_busy().is_ok());
        let (job, _) = meetings.begin().unwrap();
        assert_eq!(meetings.refuse_if_busy(), Err(CommandError::from(BUSY)));
        meetings.end(job, None);
        let (live, _) = meetings.begin_live().unwrap();
        assert_eq!(
            meetings.refuse_if_busy(),
            Err(CommandError::from(crate::meeting_words::LIVE_BUSY))
        );
        meetings.end(live, None);
    }

    /// How the engine changes part of the way through a test batch, once
    /// its first file is saved.
    enum Switch {
        /// The old session is closed and the new one has not opened yet:
        /// nothing is lent, as while the app changes engine.
        Opening,
        /// Another engine is open.
        To(Box<Session>),
    }

    /// A batch of two recordings in which the engine changes as `switch`
    /// says once the first is saved.
    fn batch_across_a_switch(name: &str, switch: Switch) -> Batch {
        let dir = temp_dir(name);
        let out = temp_dir(&format!("{name}-out"));
        let (first, second) = (dir.join("first.wav"), dir.join("second.wav"));
        write_wav(&first);
        write_wav(&second);
        let paths = [Some(first), Some(second)];
        let open = std::sync::Mutex::new(Some(one_session()));
        let mut next = Some(switch);
        let lend = || open.lock().unwrap().as_ref()?.meeting_tools().ok();
        let mut batch = batch_of(&paths);

        run_batch(
            &mut batch,
            &paths,
            &FORMATS[0],
            &mut saving_into(&out),
            &lend,
            &holds,
            &mut |b, index| {
                if index == 0 && b.rows[0].state == RowState::Done {
                    // The old session goes, and its engine with it.
                    *open.lock().unwrap() = match next.take() {
                        Some(Switch::To(session)) => Some(*session),
                        _ => None,
                    };
                }
            },
            &quiet(),
        );
        batch
    }

    #[test]
    fn a_recording_left_while_the_new_engine_is_still_opening_says_the_engine_changed() {
        let batch = batch_across_a_switch("batch-engine-opening", Switch::Opening);

        assert_eq!(states(&batch), ["done", "failed"]);
        assert_eq!(
            batch.rows[1].why.as_deref(),
            Some(crate::meeting_words::BATCH_ENGINE_CHANGED),
            "not that no engine is ready"
        );
    }

    #[test]
    fn a_recording_left_when_the_engine_changes_is_not_heard_on_the_new_one() {
        let other = Session::with_engine(
            Box::new(Counted::new(
                &AtomicUsize::new(0),
                &Arc::new(AtomicUsize::new(0)),
            )),
            Dictionary::from_json("{}").unwrap(),
            "none",
            Config::default(),
        );

        let batch = batch_across_a_switch("batch-engine-changed", Switch::To(Box::new(other)));

        assert_eq!(states(&batch), ["done", "failed"]);
        assert_eq!(
            batch.rows[1].why.as_deref(),
            Some(crate::meeting_words::BATCH_ENGINE_CHANGED)
        );
    }

    #[test]
    fn a_session_reopened_on_the_same_engine_carries_the_batch_on() {
        let batch =
            batch_across_a_switch("batch-engine-reopened", Switch::To(Box::new(one_session())));

        assert_eq!(states(&batch), ["done", "done"]);
    }

    #[test]
    fn a_batch_whose_thread_panics_still_ends_and_the_page_is_not_left_busy() {
        let meetings = Meetings::default();
        let names = vec!["a.wav".to_string(), "b.wav".to_string()];
        let (job, _) = meetings.begin_batch(names.clone()).unwrap();
        let mut batch = Batch::new(job, names);
        batch.set(0, RowState::Done, None);
        batch.set(1, RowState::Hearing { done: 1, of: 2 }, None);
        meetings.batch_changed(&batch);

        let ended = finish_batch(&meetings, job, || panic!("saving fell over")).unwrap();

        assert!(!ended.running);
        let states: Vec<&str> = ended.rows.iter().map(|r| r.state).collect();
        assert_eq!(states, ["done", "failed"]);
        assert_eq!(ended.rows[1].status, crate::meeting_words::BATCH_WENT_WRONG);
        assert!(meetings.begin().is_ok(), "the page is not left busy");
    }

    #[test]
    fn a_batch_is_one_job_that_keeps_its_rows_after_it_ends_until_cleared() {
        let meetings = Meetings::default();
        let (first, _) = meetings.begin().unwrap();
        meetings.end(first, Some(view(first)));

        let (job, stop) = meetings
            .begin_batch(vec!["a.wav".into(), "b.wav".into()])
            .unwrap();
        assert_eq!(
            meetings.begin().map(|(job, _)| job),
            Err(CommandError::from(BUSY)),
            "a single file waits for the batch"
        );
        assert!(meetings.begin_summary().is_err(), "so does a summary");
        meetings.clear_batch();
        assert!(meetings.batch().is_some(), "a running batch is not cleared");

        let mut batch = Batch::new(job, vec!["a.wav".into(), "b.wav".into()]);
        batch.set(0, RowState::Done, None);
        let changed = meetings.batch_changed(&batch).unwrap();
        assert_eq!(changed.summary, crate::meeting_words::batch_working(1, 2));

        meetings.stop();
        assert!(stop.load(Ordering::Relaxed));
        let stopping = meetings.batch_changed(&batch).unwrap();
        assert!(stopping.stopping, "a Stop pressed is kept through changes");
        assert_eq!(stopping.summary, crate::meeting_words::BATCH_STOPPING);

        let ended = meetings.end_batch(job).unwrap();
        assert!(!ended.running);
        assert_eq!(ended.summary, crate::meeting_words::batch_ended(1, 2));
        assert_eq!(
            meetings.current().map(|v| v.job),
            Some(first),
            "the current meeting is left as it was"
        );
        assert!(meetings.begin().is_ok(), "and the job is over");
        meetings.clear_batch();
        assert_eq!(meetings.batch(), None);
    }

    /// A live source: nothing when the meeting's clock starts, then
    /// `samples` at once, then `after`: nothing more, or a failure, and
    /// `then` is called once as it runs dry.
    struct Canned {
        samples: Vec<f32>,
        polls: usize,
        after: After,
        then: Option<Box<dyn FnOnce() + Send>>,
    }

    enum After {
        Quiet,
        Lost,
        Panics,
    }

    impl Canned {
        fn new(seconds: usize, after: After) -> Self {
            Self {
                samples: vec![0.1; seconds * 16_000],
                polls: 0,
                after,
                then: None,
            }
        }
        fn then(mut self, then: impl FnOnce() + Send + 'static) -> Self {
            self.then = Some(Box::new(then));
            self
        }
    }

    impl Source for Canned {
        fn start(&mut self) -> macalla_session::Result<()> {
            Ok(())
        }
        fn poll_into(&mut self, out: &mut Vec<f32>) -> macalla_session::Result<usize> {
            self.polls += 1;
            match self.polls {
                1 => Ok(0),
                2 => {
                    let n = self.samples.len();
                    out.append(&mut self.samples);
                    if let Some(then) = self.then.take() {
                        then();
                    }
                    Ok(n)
                }
                _ => match self.after {
                    After::Quiet => Ok(0),
                    After::Lost => {
                        Err(macalla_platform::Error::DeviceLost("USB Microphone".into()).into())
                    }
                    After::Panics => panic!("the tap fell over"),
                },
            }
        }
        fn finish_into(self: Box<Self>, _out: &mut Vec<f32>) -> macalla_session::Result<usize> {
            Ok(0)
        }
    }

    /// Opens `you` and, when there is one, `others` as the call's sound, or
    /// with `unavailable` as why there is none.
    fn opening(
        you: Canned,
        others: Result<Canned, macalla_platform::system_audio::OpenError>,
    ) -> impl FnMut() -> macalla_session::Result<(Box<dyn Source>, CallAudio)> {
        let mut sources = Some((you, others));
        move || {
            let (you, others) = sources.take().expect("opened once");
            Ok((Box::new(you), live_meeting::call_audio(others)))
        }
    }

    #[test]
    fn a_live_meeting_becomes_the_current_meeting_with_its_speakers_shown_through_the_catalogue() {
        let ending = Arc::new(live_meeting::Ending::new());
        let stop = {
            let ending = Arc::clone(&ending);
            move || ending.stop()
        };
        let mut open = opening(
            Canned::new(2, After::Quiet),
            Ok(Canned::new(2, After::Quiet).then(stop)),
        );
        let mut seen = Vec::new();

        let view = run_live(
            11,
            &lent,
            &mut open,
            &holds,
            &mut |_, _| None,
            &mut |p| seen.push(p),
            &ending,
        )
        .unwrap();

        assert_eq!(view.job, 11);
        assert_eq!(view.name, crate::meeting_words::NAME);
        assert!(view.live, "kept in the library as live");
        assert!(view.named_speakers);
        assert_eq!(view.ended_early, None, "stopped by the person");
        let speakers: Vec<(Option<&str>, Option<&str>)> = view
            .turns
            .iter()
            .map(|t| (t.speaker.as_deref(), t.label.as_deref()))
            .collect();
        assert_eq!(
            speakers,
            [
                (Some(live_meeting::YOU), Some("You")),
                (Some(live_meeting::OTHERS), Some("Others")),
            ]
        );
        assert!(seen
            .last()
            .is_some_and(|p| p.job == 11 && p.others.is_some()));
        // Copy and Save as text carry the speakers as data.
        assert!(transcript_text(&view).starts_with("You: "));
    }

    #[test]
    fn a_live_meeting_without_the_calls_sound_hears_the_microphone_alone_and_says_why() {
        let ending = Arc::new(live_meeting::Ending::new());
        let stop = {
            let ending = Arc::clone(&ending);
            move || ending.stop()
        };
        let mut open = opening(
            Canned::new(2, After::Quiet).then(stop),
            Err(macalla_platform::system_audio::OpenError::Unsupported),
        );
        let mut seen = Vec::new();

        let view = run_live(
            12,
            &lent,
            &mut open,
            &holds,
            &mut |_, _| None,
            &mut |p| seen.push(p),
            &ending,
        )
        .unwrap();

        assert!(!view.named_speakers);
        assert_eq!(view.turns.len(), 1);
        assert_eq!(view.turns[0].label, None);
        let last = seen.last().unwrap();
        assert_eq!(last.others, None);
        assert_eq!(
            last.microphone_only.as_deref(),
            Some(crate::meeting_words::microphone_only(
                &macalla_platform::system_audio::OpenError::Unsupported
            ))
        );
    }

    #[test]
    fn a_live_meeting_that_ended_early_keeps_its_words_and_says_why_in_its_own_sentence() {
        // The microphone is lost, in a meeting that hears it alone; and in
        // another, the call's stream panics. Each keeps what it heard, and
        // says why with a sentence of its own that is never the
        // stopped-nothing-kept one. The engine here commits its words as a
        // stream finishes, so the stream that panics has none: the words
        // kept are the microphone's.
        let stopped = crate::say::say(&macalla_session::Error::Stopped);
        for (you, others, expected) in [
            (
                After::Lost,
                None,
                crate::meeting_words::ended_early(&macalla_session::Error::Platform(
                    macalla_platform::Error::DeviceLost("USB Microphone".into()),
                )),
            ),
            (
                After::Quiet,
                Some(After::Panics),
                crate::meeting_words::ended_early(&macalla_session::Error::StreamPanicked(
                    String::new(),
                )),
            ),
        ] {
            let ending = live_meeting::Ending::new();
            let others = others
                .map(|after| Canned::new(2, after))
                .ok_or_else(no_call);
            let mut open = opening(Canned::new(2, you), others);

            let view = run_live(
                13,
                &lent,
                &mut open,
                &holds,
                &mut |_, _| None,
                &mut |_| {},
                &ending,
            )
            .unwrap();

            assert_eq!(view.turns.len(), 1, "the words heard are kept");
            let said = view.ended_early.expect("it ended early");
            assert_eq!(said, expected);
            assert_ne!(said, stopped);
            assert!(
                said.ends_with("What was heard until then is kept."),
                "{said}"
            );
        }
    }

    /// Why a test meeting has no call's sound: it hears the microphone
    /// alone.
    fn no_call() -> macalla_platform::system_audio::OpenError {
        macalla_platform::system_audio::OpenError::Unsupported
    }

    #[test]
    fn a_discarded_live_meeting_keeps_nothing_and_says_so() {
        let ending = Arc::new(live_meeting::Ending::new());
        let discard = {
            let ending = Arc::clone(&ending);
            move || ending.cancel()
        };
        let mut open = opening(Canned::new(2, After::Quiet).then(discard), Err(no_call()));

        let result = run_live(
            14,
            &lent,
            &mut open,
            &holds,
            &mut |_, _| None,
            &mut |_| {},
            &ending,
        );

        assert_eq!(result, Err(crate::meeting_words::DISCARDED.to_string()));
    }

    #[test]
    fn a_live_meeting_with_no_engine_open_says_so_and_opens_nothing() {
        let mut open = || -> macalla_session::Result<(Box<dyn Source>, CallAudio)> {
            unreachable!("nothing is opened without an engine")
        };

        let result = run_live(
            15,
            &nothing_lent,
            &mut open,
            &holds,
            &mut |_, _| None,
            &mut |_| {},
            &live_meeting::Ending::new(),
        );

        assert_eq!(result, Err(crate::meeting_words::NO_ENGINE.to_string()));
    }

    #[test]
    fn a_live_meeting_and_a_file_refuse_each_other_with_a_sentence() {
        let meetings = Meetings::default();

        let (live, _) = meetings.begin_live().unwrap();
        assert_eq!(
            meetings.begin().map(|(job, _)| job),
            Err(CommandError::from(crate::meeting_words::LIVE_BUSY))
        );
        meetings.end(live, Some(view(live)));
        assert_eq!(
            meetings.begin_summary().map(|(job, _, _)| job).err(),
            None,
            "a summary may start once the meeting has ended"
        );

        let meetings = Meetings::default();
        let (file, _) = meetings.begin().unwrap();
        assert_eq!(
            meetings.begin_live().map(|(job, _)| job),
            Err(CommandError::from(BUSY))
        );
        meetings.end(file, None);
        assert!(meetings.begin_live().is_ok());
    }

    #[test]
    fn stop_keeps_a_live_meeting_and_a_quit_before_it_records_keeps_nothing() {
        let meetings = Meetings::default();
        let (job, ending) = meetings.begin_live().unwrap();
        // A stop is a keep: pressed while the meeting records, it still
        // hears its words to the end.
        let stop = {
            let meetings = meetings.clone();
            move || meetings.stop_live()
        };
        let heard = run_live(
            job,
            &lent,
            &mut opening(Canned::new(2, After::Quiet).then(stop), Err(no_call())),
            &holds,
            &mut |_, _| None,
            &mut |_| {},
            &ending,
        );
        assert!(meetings
            .running_live()
            .is_some_and(|r| r.job == job && r.stopping));
        assert!(heard.is_ok(), "{heard:?}");
        meetings.end(job, heard.ok());

        // Pressed before the meeting started, it starts nothing and keeps
        // nothing, as a meeting with no words does.
        let (job, ending) = meetings.begin_live().unwrap();
        meetings.stop_live();
        let early = run_live(
            job,
            &lent,
            &mut opening(Canned::new(2, After::Quiet), Err(no_call())),
            &holds,
            &mut |_, _| None,
            &mut |_| {},
            &ending,
        );
        assert_eq!(early, Err(crate::meeting_words::NOTHING_HEARD.to_string()));
        meetings.end(job, None);

        let (job, ending) = meetings.begin_live().unwrap();
        meetings.stop_now();
        assert!(!meetings.holding_model(job, true), "quitting holds nothing");
        let discarded = run_live(
            job,
            &lent,
            &mut opening(Canned::new(2, After::Quiet), Err(no_call())),
            &|holds| meetings.holding_model(job, holds),
            &mut |_, _| None,
            &mut |_| {},
            &ending,
        );
        assert_eq!(discarded, Err(crate::meeting_words::DISCARDED.to_string()));
    }

    #[test]
    fn the_call_is_said_to_be_silent_only_after_a_while_and_only_before_any_sound() {
        use macalla_session::live_meeting::SignalHealth;
        let quiet = SignalHealth {
            signal: false,
            since_signal_ms: None,
        };
        let heard = SignalHealth {
            signal: true,
            since_signal_ms: Some(60_000),
        };
        let at = |heard_ms, call| {
            live_progress(
                1,
                LiveProgress {
                    heard_ms,
                    you: heard,
                    others: call,
                    separation_dropped: None,
                    live_labels_off: None,
                    recording_stopped: None,
                    call_audio_moved: false,
                },
                None,
            )
        };

        let early = at(NO_CALL_SOUND_AFTER_MS - 1, Some(quiet));
        assert!(!early.others_notice);
        let late = at(NO_CALL_SOUND_AFTER_MS, Some(quiet));
        assert!(late.others_notice);
        assert_eq!(
            late.others.as_deref(),
            Some(crate::meeting_words::NO_CALL_SOUND_YET)
        );
        let sounded = at(10 * NO_CALL_SOUND_AFTER_MS, Some(heard));
        assert!(!sounded.others_notice, "quiet after sound is only quiet");
        assert!(!at(10 * NO_CALL_SOUND_AFTER_MS, None).others_notice);
        assert_eq!(late.heard, "0:15 heard");
    }

    #[test]
    fn a_live_meeting_says_once_speaker_labels_stopped_because_it_fell_behind() {
        use macalla_session::live_meeting::{SeparationDropped, SignalHealth};
        let heard = SignalHealth {
            signal: true,
            since_signal_ms: Some(1_000),
        };
        let with = |dropped| {
            live_progress(
                1,
                LiveProgress {
                    heard_ms: 40_000,
                    you: heard,
                    others: Some(heard),
                    separation_dropped: dropped,
                    live_labels_off: None,
                    recording_stopped: None,
                    call_audio_moved: false,
                },
                None,
            )
            .separation_dropped
        };
        let said = "Speaker labels stopped because this computer could not keep up with telling \
                    the voices apart. Everyone on the call now shows as Others.";
        assert_eq!(with(None), None);
        assert_eq!(
            with(Some(SeparationDropped::FellBehind)).as_deref(),
            Some(said)
        );
        assert_eq!(
            with(Some(SeparationDropped::SlowToFinish)).as_deref(),
            Some(said)
        );
    }

    #[test]
    fn a_live_meeting_whose_labels_never_started_says_they_are_off_not_stopped() {
        use macalla_session::live_meeting::{SeparationDropped, SignalHealth};
        let heard = SignalHealth {
            signal: true,
            since_signal_ms: Some(1_000),
        };
        let event = live_progress(
            1,
            LiveProgress {
                heard_ms: 40_000,
                you: heard,
                others: Some(heard),
                separation_dropped: Some(SeparationDropped::FailedBeforeAnyVoice),
                live_labels_off: None,
                recording_stopped: None,
                call_audio_moved: false,
            },
            None,
        );
        assert_eq!(
            event.separation_dropped.as_deref(),
            Some(
                "Speaker labels are off for this call, because Macalla could not tell the voices \
                 apart."
            )
        );
    }

    #[test]
    fn a_live_meeting_says_when_speaker_labels_failed() {
        use macalla_session::live_meeting::{SeparationDropped, SignalHealth};
        let heard = SignalHealth {
            signal: true,
            since_signal_ms: Some(1_000),
        };
        let event = live_progress(
            1,
            LiveProgress {
                heard_ms: 40_000,
                you: heard,
                others: Some(heard),
                separation_dropped: Some(SeparationDropped::Failed),
                live_labels_off: None,
                recording_stopped: None,
                call_audio_moved: false,
            },
            None,
        );
        assert_eq!(
            event.separation_dropped.as_deref(),
            Some(
                "Speaker labels stopped because Macalla could not tell the voices apart. \
                 Everyone on the call now shows as Others."
            ),
            "not that this computer fell behind"
        );
    }

    #[test]
    fn a_live_meeting_says_once_the_call_audio_moved_and_was_followed() {
        use macalla_session::live_meeting::SignalHealth;
        let heard = SignalHealth {
            signal: true,
            since_signal_ms: Some(1_000),
        };
        let with = |moved| {
            live_progress(
                1,
                LiveProgress {
                    heard_ms: 40_000,
                    you: heard,
                    others: Some(heard),
                    separation_dropped: None,
                    live_labels_off: None,
                    recording_stopped: None,
                    call_audio_moved: moved,
                },
                None,
            )
            .call_audio_moved
        };
        assert_eq!(with(false), None);
        assert_eq!(
            with(true).as_deref(),
            Some("The call's sound moved to another output, and Macalla followed it.")
        );
    }

    fn turn_view(speaker: Option<&str>, label: Option<&str>, start_ms: u64) -> TurnView {
        TurnView {
            can_change_voice: false,
            voice_label: None,
            speaker: speaker.map(str::to_string),
            label: label.map(str::to_string),
            start_ms,
            end_ms: start_ms + 1_000,
            text: "We ship the parser on Friday.".to_string(),
            edit_label: String::new(),
        }
    }

    #[test]
    fn each_quote_says_who_said_it_and_when_and_names_its_turn() {
        use macalla_core::meeting_summary::{ActionItem, PartLists, PartSummary, Point, Said};
        let said = |turn: usize, start_ms: u64| Said { turn, start_ms };
        let turns = [
            turn_view(Some("Aoife Byrne"), Some("Aoife Byrne"), 1_000),
            // A live meeting's speaker, shown through the catalogue.
            turn_view(
                Some(macalla_session::live_meeting::YOU),
                Some(&crate::meeting_words::speaker(
                    macalla_session::live_meeting::YOU,
                )),
                158_000,
            ),
            // A recording heard here: no speaker.
            turn_view(None, None, 3_725_000),
        ];
        let parts = vec![PartSummary {
            start_ms: 0,
            end_ms: 3_726_000,
            lists: Ok(PartLists {
                key_points: vec![Point {
                    text: "Friday".to_string(),
                    quote: "We ship the parser on Friday".to_string(),
                    said: Some(said(0, 1_000)),
                }],
                decisions: vec![Point {
                    text: "Friday".to_string(),
                    quote: "We ship the parser on Friday".to_string(),
                    said: Some(said(2, 3_725_000)),
                }],
                action_items: vec![ActionItem {
                    text: "Ship it".to_string(),
                    quote: "We ship the parser on Friday".to_string(),
                    owner: Some("You".to_string()),
                    said: Some(said(1, 158_000)),
                }],
                dropped: Vec::new(),
                assumed_empty: 0,
                notes: Default::default(),
            }),
        }];

        let views = part_views(parts, &turns);

        let part = &views[0];
        assert_eq!(
            (part.key_points[0].turn, part.key_points[0].said.as_str()),
            (
                0,
                crate::meeting_words::quote_said_by("Aoife Byrne", "0:01").as_str()
            )
        );
        assert_eq!(
            (
                part.action_items[0].turn,
                part.action_items[0].said.as_str()
            ),
            (
                1,
                crate::meeting_words::quote_said_by("You", "2:38").as_str()
            )
        );
        assert_eq!(
            (part.decisions[0].turn, part.decisions[0].said.as_str()),
            (2, crate::meeting_words::quote_said_at("1:02:05").as_str())
        );
    }

    #[test]
    fn a_meeting_clock_counts_hours_once_there_are_any() {
        assert_eq!(clock(59_999), "0:59");
        assert_eq!(clock(3_725_000), "1:02:05");
    }

    /// What a live meeting's thread saw of the microphone while it ran.
    fn refused_while_running(microphone: &MicrophoneOwner) -> bool {
        microphone.for_dictation().err() == Some(crate::meeting_words::DICTATION_DURING_MEETING)
    }

    #[test]
    fn a_live_meeting_holds_the_microphone_while_it_runs_and_gives_it_back_however_it_ends() {
        let outcomes: [fn() -> Result<MeetingView, String>; 3] = [
            || Ok(view(0)),
            || Err("no".to_string()),
            || panic!("the meeting fell over"),
        ];
        for outcome in outcomes {
            let meetings = Meetings::default();
            let microphone = MicrophoneOwner::default();
            let mut held = None;
            let mut told = None;

            let job = start_live(&meetings, &microphone, |job, _ending, claim| {
                let (meetings, microphone) = (meetings.clone(), microphone.clone());
                let held = &mut held;
                let told = &mut told;
                live_thread(
                    &meetings,
                    job,
                    claim,
                    || {
                        *held = Some(refused_while_running(&microphone));
                        outcome()
                    },
                    |ending| *told = Some(matches!(ending, Ending::Error(_))),
                );
                Ok(None)
            })
            .unwrap();

            assert_eq!(held, Some(true), "dictation is refused while it records");
            assert!(told.is_some(), "the page heard it end");
            assert!(
                microphone.for_dictation().is_ok(),
                "given back after job {job}"
            );
            assert!(meetings.begin().is_ok(), "and the job is over");
        }
    }

    #[test]
    fn a_live_meeting_that_cannot_begin_or_is_refused_takes_nothing_and_leaves_no_job() {
        // Another job runs: nothing is claimed, and nothing is spawned.
        let meetings = Meetings::default();
        let microphone = MicrophoneOwner::default();
        let (file, _) = meetings.begin().unwrap();
        let refused = start_live(&meetings, &microphone, |_, _, _| {
            unreachable!("nothing starts while a file is worked on")
        });
        assert_eq!(refused, Err(CommandError::from(BUSY)));
        assert!(
            microphone.for_dictation().is_ok(),
            "the microphone was never taken"
        );
        meetings.end(file, None);

        // A dictation has the microphone: the job it began is ended again.
        let dictation = microphone.for_dictation().unwrap();
        let refused = start_live(&meetings, &microphone, |_, _, _| {
            unreachable!("nothing starts under a dictation")
        });
        assert_eq!(
            refused,
            Err(CommandError::from(
                crate::meeting_words::MEETING_DURING_DICTATION
            ))
        );
        assert!(meetings.begin().is_ok(), "no job was left running");
        drop(dictation);
    }

    #[test]
    fn a_live_meeting_whose_thread_cannot_start_gives_everything_back() {
        let meetings = Meetings::default();
        let microphone = MicrophoneOwner::default();

        let result = start_live(&meetings, &microphone, |_, _, claim| {
            drop(claim);
            Err(std::io::Error::other("no threads left"))
        });

        assert_eq!(
            result,
            Err(CommandError::from(crate::meeting_words::COULD_NOT_START))
        );
        assert!(microphone.for_dictation().is_ok());
        assert!(meetings.begin().is_ok());
    }

    /// Streams that commit "we ship on friday" at their first poll, and
    /// "the last words" at their finish, which takes `finish_takes`: the
    /// last piece of a meeting, still being heard when the app quits.
    #[derive(Clone, Copy)]
    struct LastWords {
        finish_takes: std::time::Duration,
    }

    struct LastWordsStream {
        finish_takes: std::time::Duration,
        polled: bool,
    }

    impl SttStream for LastWordsStream {
        fn push(&mut self, _samples: &[f32]) -> macalla_core::Result<()> {
            Ok(())
        }
        fn poll(&mut self) -> macalla_core::Result<Vec<Transcript>> {
            if std::mem::replace(&mut self.polled, true) {
                return Ok(Vec::new());
            }
            Ok(vec![Transcript {
                text: "we ship on friday".into(),
                is_final: true,
                start_ms: 0,
                end_ms: 1_000,
            }])
        }
        fn finish(self: Box<Self>) -> macalla_core::Result<Vec<Transcript>> {
            std::thread::sleep(self.finish_takes);
            Ok(vec![Transcript {
                text: "the last words".into(),
                is_final: true,
                start_ms: 1_000,
                end_ms: 2_000,
            }])
        }
    }

    impl SttEngine for LastWords {
        fn id(&self) -> &'static str {
            "last-words"
        }
        fn caps(&self) -> EngineCaps {
            EngineCaps {
                streaming: true,
                owns_segmentation: true,
                concurrent_streams: true,
                ..EngineCaps::batch()
            }
        }
        fn stream(&self, _ctx: &SttContext) -> macalla_core::Result<Box<dyn SttStream>> {
            Ok(Box::new(LastWordsStream {
                finish_takes: self.finish_takes,
                polled: false,
            }))
        }
        fn transcribe(
            &self,
            _audio: &AudioSegment,
            _ctx: &SttContext,
        ) -> macalla_core::Result<Transcript> {
            unreachable!("a live meeting streams to an engine that segments for itself")
        }
    }

    /// A live meeting recording on its own thread, as the app runs one, on
    /// `engine`, from a microphone that never runs dry: only a stop ends
    /// it. Returns once it has recorded for a moment.
    fn recording(meetings: &Meetings, engine: LastWords) -> u64 {
        recording_on(meetings, engine, false)
    }

    /// [`recording`] on any `engine`, with the call's sound as Others too
    /// when `call`, from a source that never runs dry either.
    fn recording_on(
        meetings: &Meetings,
        engine: impl SttEngine + Clone + 'static,
        call: bool,
    ) -> u64 {
        let microphone = MicrophoneOwner::default();
        let job = start_live(meetings, &microphone, |job, ending, claim| {
            let meetings = meetings.clone();
            std::thread::Builder::new()
                .spawn(move || {
                    let lend = || {
                        Session::with_engine(
                            Box::new(engine.clone()),
                            Dictionary::from_json("{}").unwrap(),
                            "none",
                            Config::default(),
                        )
                        .meeting_tools()
                        .ok()
                    };
                    let others = if call {
                        Ok(Canned::new(2, After::Quiet))
                    } else {
                        Err(no_call())
                    };
                    let mut open = opening(Canned::new(2, After::Quiet), others);
                    live_thread(
                        &meetings,
                        job,
                        claim,
                        || {
                            run_live(
                                job,
                                &lend,
                                &mut open,
                                &|holds| meetings.holding_model(job, holds),
                                &mut |committed, others| {
                                    meetings.live_ready(job, committed, others)
                                },
                                &mut |event| meetings.live_progressed(job, event),
                                &ending,
                            )
                        },
                        |_| {},
                    );
                })
                .map(Some)
        })
        .unwrap();
        // The first progress comes once the meeting has started and heard
        // for a second.
        let deadline = Instant::now() + std::time::Duration::from_secs(5);
        while meetings.running_live().and_then(|r| r.progress).is_none() {
            assert!(Instant::now() < deadline, "the meeting never started");
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        job
    }

    #[test]
    fn quitting_during_a_live_meeting_holds_its_words_and_offers_them_back_until_cleared() {
        let dir = temp_dir("quit-held");
        let meetings = Meetings::default();
        recording(
            &meetings,
            LastWords {
                finish_takes: std::time::Duration::ZERO,
            },
        );

        meetings.stop_now();
        assert!(meetings.finish_for_quit(
            Instant::now() + std::time::Duration::from_secs(5),
            Some(&dir)
        ));
        let held = held_files(&dir);
        assert_eq!(held.len(), 1, "{held:?}");
        let path = held[0].path.clone();
        assert!(!held[0].last_part_missing);
        let written = std::fs::read_to_string(&path).unwrap();
        assert!(written.starts_with("WEBVTT"), "{written}");
        assert!(written.contains("We ship on friday") && written.contains("The last words"));

        // The next launch offers it back as the current meeting.
        let next = Meetings::default();
        next.offer_held(&dir);
        let offered = next.current().expect("offered back");
        assert_eq!(offered.name, crate::meeting_words::NAME);
        assert_eq!(
            offered.held.as_deref(),
            Some(crate::meeting_words::HELD_FROM_QUIT)
        );
        assert_eq!(offered.ended_early, None, "it finished in time");
        let texts: Vec<&str> = offered.turns.iter().map(|t| t.text.as_str()).collect();
        assert_eq!(texts, ["We ship on friday The last words"]);

        // Cleared, as the page's Clear does: the file goes, and so does the
        // offer.
        next.let_go_of_held();
        next.clear();
        assert!(!path.exists(), "let go once the person decided");
        let after = Meetings::default();
        after.offer_held(&dir);
        assert_eq!(after.current(), None);
    }

    #[test]
    fn a_quit_whose_last_piece_does_not_finish_in_time_holds_what_was_committed_and_says_so() {
        let dir = temp_dir("quit-last-part");
        let meetings = Meetings::default();
        recording(
            &meetings,
            LastWords {
                finish_takes: std::time::Duration::from_secs(2),
            },
        );

        meetings.stop_now();
        assert!(
            !meetings.finish_for_quit(
                Instant::now() + std::time::Duration::from_millis(200),
                Some(&dir)
            ),
            "the last piece is still being heard"
        );
        let held = held_files(&dir);
        assert_eq!(held.len(), 1, "{held:?}");
        let path = held[0].path.clone();
        assert!(held[0].last_part_missing, "{path:?}");
        let written = std::fs::read_to_string(&path).unwrap();
        assert!(written.contains("We ship on friday"), "{written}");
        assert!(!written.contains("The last words"), "{written}");

        // Offered with a library to keep it in: one that could not keep it
        // holds on to its file (a_held_meeting_the_library_could_not_keep_stays_held).
        let (next, _library) = with_library();
        next.offer_held(&dir);
        let offered = next.current().expect("offered back");
        assert_eq!(
            offered.ended_early.as_deref(),
            Some(crate::meeting_words::LAST_PART_MISSING)
        );
        // Copying lets it go too.
        next.let_go_of_held();
        assert!(!path.exists());
    }

    /// Commits "we ship on friday" on each stream at once, and "then we
    /// test" once `more` is set: a meeting whose committed lines change
    /// when a test says.
    #[derive(Clone)]
    struct TwoCommits {
        more: Arc<AtomicBool>,
    }

    struct TwoCommitsStream {
        more: Arc<AtomicBool>,
        given: usize,
    }

    impl SttStream for TwoCommitsStream {
        fn push(&mut self, _samples: &[f32]) -> macalla_core::Result<()> {
            Ok(())
        }
        fn poll(&mut self) -> macalla_core::Result<Vec<Transcript>> {
            let (text, start_ms) = match self.given {
                0 => ("we ship on friday", 0),
                1 if self.more.load(Ordering::Relaxed) => ("then we test", 1_000),
                _ => return Ok(Vec::new()),
            };
            self.given += 1;
            Ok(vec![Transcript {
                text: text.into(),
                is_final: true,
                start_ms,
                end_ms: start_ms + 1_000,
            }])
        }
        fn finish(self: Box<Self>) -> macalla_core::Result<Vec<Transcript>> {
            Ok(Vec::new())
        }
    }

    impl SttEngine for TwoCommits {
        fn id(&self) -> &'static str {
            "two-commits"
        }
        fn caps(&self) -> EngineCaps {
            EngineCaps {
                streaming: true,
                owns_segmentation: true,
                concurrent_streams: true,
                ..EngineCaps::batch()
            }
        }
        fn stream(&self, _ctx: &SttContext) -> macalla_core::Result<Box<dyn SttStream>> {
            Ok(Box::new(TwoCommitsStream {
                more: Arc::clone(&self.more),
                given: 0,
            }))
        }
        fn transcribe(
            &self,
            _audio: &AudioSegment,
            _ctx: &SttContext,
        ) -> macalla_core::Result<Transcript> {
            unreachable!("a live meeting streams to an engine that segments for itself")
        }
    }

    /// What `f` gives, once it gives something, within five seconds.
    fn within_five_seconds<T>(what: &str, mut f: impl FnMut() -> Option<T>) -> T {
        let deadline = Instant::now() + std::time::Duration::from_secs(5);
        loop {
            if let Some(found) = f() {
                return found;
            }
            assert!(Instant::now() < deadline, "{what} never came");
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }

    /// Finish live meeting `job` and wait until it has ended.
    fn finished(meetings: &Meetings, job: u64) {
        meetings.stop_live();
        within_five_seconds("the end of the meeting", || {
            meetings
                .running_live()
                .filter(|running| running.job == job)
                .is_none()
                .then_some(())
        });
    }

    fn line_texts(event: &LiveLinesEvent) -> Vec<String> {
        event.lines.iter().map(|line| line.text.clone()).collect()
    }

    #[test]
    fn a_live_meetings_lines_are_sent_when_they_change_and_not_again_when_they_do_not() {
        let meetings = Meetings::default();
        let more = Arc::new(AtomicBool::new(false));
        let job = recording_on(
            &meetings,
            TwoCommits {
                more: Arc::clone(&more),
            },
            true,
        );

        // Sent only while the pill's panel is open.
        let first = within_five_seconds("the first lines", || {
            meetings
                .open_live_lines()
                .filter(|event| event.lines.len() == 2)
        });
        assert_eq!(first.job, job);
        assert_eq!(
            line_texts(&first),
            ["We ship on friday", "We ship on friday"]
        );
        let who: Vec<(Option<&str>, Option<&str>)> = first
            .lines
            .iter()
            .map(|line| (line.speaker.as_deref(), line.label.as_deref()))
            .collect();
        assert_eq!(
            who,
            [
                (Some(live_meeting::YOU), Some("You")),
                (Some(live_meeting::OTHERS), Some("Others")),
            ],
            "speakers as data, and as the catalogue shows them"
        );
        assert_eq!(first.lines[0].start_ms, 0);
        assert_eq!(meetings.live_lines(job), None, "nothing changed");
        assert_eq!(
            meetings.live_lines(job + 1),
            None,
            "not the meeting running"
        );

        more.store(true, Ordering::Relaxed);
        let second = within_five_seconds("the changed lines", || {
            meetings
                .live_lines(job)
                .filter(|event| event.lines.iter().any(|l| l.text.contains("test")))
        });
        assert_eq!(second.job, job);
        assert!(second.lines.len() >= first.lines.len(), "{second:?}");
        assert!(
            second.generation > first.generation,
            "later lines, a later generation: {} after {}",
            second.generation,
            first.generation
        );
        finished(&meetings, job);
        assert_eq!(meetings.live_lines(job), None, "the meeting has ended");
    }

    /// How many turns live meeting `job` has committed, read straight from
    /// what it committed, and how many times its lines were assembled.
    fn committed_and_assembled(meetings: &Meetings, job: u64) -> (usize, usize) {
        let inner = meetings.0.lock().unwrap();
        let live = inner
            .running
            .as_ref()
            .filter(|r| r.job == job)
            .and_then(|r| r.live.as_ref())
            .expect("the live meeting");
        let turns = live
            .committed
            .as_ref()
            .and_then(Committed::meeting)
            .map_or(0, |m| m.turns.len());
        (turns, live.assembled)
    }

    /// Live meeting `job`'s [`Committed::generation`] now.
    fn committed_generation(meetings: &Meetings, job: u64) -> u64 {
        let inner = meetings.0.lock().unwrap();
        inner
            .running
            .as_ref()
            .filter(|r| r.job == job)
            .and_then(|r| r.live.as_ref())
            .and_then(|live| live.committed.as_ref())
            .map(Committed::generation)
            .expect("the live meeting's commits")
    }

    #[test]
    fn a_collapsed_pill_is_sent_no_lines_an_opened_one_all_and_nothing_unchanged_is_assembled() {
        let meetings = Meetings::default();
        let job = recording_on(
            &meetings,
            TwoCommits {
                more: Arc::new(AtomicBool::new(false)),
            },
            true,
        );
        within_five_seconds("both sides' commits", || {
            (committed_and_assembled(&meetings, job).0 == 2).then_some(())
        });

        assert_eq!(meetings.live_lines(job), None, "collapsed");
        assert_eq!(
            committed_and_assembled(&meetings, job).1,
            0,
            "nothing assembled for a collapsed pill"
        );

        let opened = meetings.open_live_lines().expect("every line on opening");
        assert_eq!(opened.job, job);
        assert_eq!(
            opened.generation,
            committed_generation(&meetings, job),
            "the lines carry the generation they were assembled at"
        );
        assert_eq!(
            line_texts(&opened),
            ["We ship on friday", "We ship on friday"]
        );
        assert_eq!(committed_and_assembled(&meetings, job).1, 1);
        for _ in 0..3 {
            assert_eq!(meetings.live_lines(job), None, "nothing changed");
        }
        assert_eq!(
            committed_and_assembled(&meetings, job).1,
            1,
            "nothing changed, so nothing assembled"
        );

        // Opened again with nothing changed: every line all the same.
        meetings.close_live_lines();
        assert_eq!(meetings.live_lines(job), None, "collapsed again");
        let again = meetings.open_live_lines().expect("every line again");
        assert_eq!(again.lines, opened.lines);
        assert_eq!(again.generation, opened.generation, "nothing new committed");
        assert_eq!(
            meetings.running_live().map(|running| running.generation),
            Some(opened.generation),
            "read back with the lines' generation"
        );
        finished(&meetings, job);
        assert_eq!(meetings.open_live_lines(), None, "the meeting has ended");
    }

    #[test]
    fn a_pill_opened_mid_meeting_reads_the_lines_and_the_notes_so_far() {
        let meetings = Meetings::default();
        let job = recording(
            &meetings,
            LastWords {
                finish_takes: std::time::Duration::ZERO,
            },
        );
        let sent = within_five_seconds("the lines", || meetings.open_live_lines());
        assert!(meetings.set_live_notes(job, "Ask about the budget."));

        let running = meetings.running_live().expect("still recording");
        assert_eq!(running.job, job);
        assert_eq!(running.lines, sent.lines);
        assert_eq!(running.notes, "Ask about the budget.");
        finished(&meetings, job);
    }

    #[test]
    fn notes_written_during_a_live_meeting_are_kept_with_it_and_never_with_another() {
        let library = crate::library::Library::in_memory_for_test();
        let meetings = Meetings::default();
        meetings.use_library(library.clone());
        let no_wait = || LastWords {
            finish_takes: std::time::Duration::ZERO,
        };

        let first = recording(&meetings, no_wait());
        assert!(!meetings.set_live_notes(first + 1, "Not this meeting."));
        let notes = "Ask about the budget.\n\nAnd the date.";
        assert!(meetings.set_live_notes(first, notes));
        finished(&meetings, first);
        assert!(
            !meetings.set_live_notes(first, "Too late."),
            "the meeting has ended"
        );

        // The next meeting is not written to by the first one's page.
        let second = recording(&meetings, no_wait());
        assert!(!meetings.set_live_notes(first, "Stale."));
        finished(&meetings, second);

        let kept: Vec<String> = library
            .kept_for_test()
            .into_iter()
            .map(|m| m.notes)
            .collect();
        assert_eq!(kept, [notes.to_string(), String::new()]);
    }

    #[test]
    fn a_discarded_live_meeting_keeps_nothing_notes_included() {
        let library = crate::library::Library::in_memory_for_test();
        let meetings = Meetings::default();
        meetings.use_library(library.clone());
        let job = recording(
            &meetings,
            LastWords {
                finish_takes: std::time::Duration::ZERO,
            },
        );
        assert!(meetings.set_live_notes(job, "Ask about the budget."));

        meetings.stop();
        within_five_seconds("the end of the meeting", || {
            meetings.running_live().is_none().then_some(())
        });
        assert!(library.kept_for_test().is_empty());
        assert_eq!(meetings.current(), None);

        // The next meeting, kept, starts with no notes and is kept with
        // none: nothing of the discarded one's is left anywhere to reach it.
        let next = recording(
            &meetings,
            LastWords {
                finish_takes: std::time::Duration::ZERO,
            },
        );
        assert_eq!(
            meetings.running_live().map(|running| running.notes),
            Some(String::new())
        );
        finished(&meetings, next);
        let kept: Vec<String> = library
            .kept_for_test()
            .into_iter()
            .map(|m| m.notes)
            .collect();
        assert_eq!(kept, [String::new()]);
    }

    #[test]
    fn notes_written_before_a_quit_the_meeting_finishes_in_are_kept_with_it() {
        let dir = temp_dir("quit-notes-finished");
        let library = crate::library::Library::in_memory_for_test();
        let meetings = Meetings::default();
        meetings.use_library(library.clone());
        let job = recording(
            &meetings,
            LastWords {
                finish_takes: std::time::Duration::ZERO,
            },
        );
        assert!(meetings.set_live_notes(job, "Ask about the budget."));

        meetings.stop_now();
        assert!(meetings.finish_for_quit(
            Instant::now() + std::time::Duration::from_secs(5),
            Some(&dir)
        ));
        let kept = library.kept_for_test();
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].notes, "Ask about the budget.");
    }

    #[test]
    fn notes_of_a_meeting_a_quit_cut_short_are_held_and_written_back_by_a_correction() {
        let dir = temp_dir("quit-notes-held");
        let meetings = Meetings::default();
        let job = recording(
            &meetings,
            LastWords {
                finish_takes: std::time::Duration::from_secs(2),
            },
        );
        // Blank lines and an arrow, which would end a NOTE block or read as
        // a cue's timing if written as they are.
        let notes = "Ask about the budget.\n\nThen: 00:01 --> 00:02, and the date.";
        assert!(meetings.set_live_notes(job, notes));

        meetings.stop_now();
        assert!(!meetings.finish_for_quit(
            Instant::now() + std::time::Duration::from_millis(200),
            Some(&dir)
        ));
        let held = held_files(&dir);
        assert_eq!(held.len(), 1, "{held:?}");
        assert!(held[0].last_part_missing);
        let written = std::fs::read_to_string(&held[0].path).unwrap();
        assert_eq!(held_notes(&written).as_deref(), Some(notes), "{written}");

        // The next launch offers the meeting with its turns untouched by
        // the notes, and a correction writes the notes back with them.
        let next = Meetings::default();
        next.offer_held(&dir);
        assert_eq!(offered_texts(&next), ["We ship on friday"]);
        let offered = next.current().unwrap().job;
        next.edit_turn(offered, 0, "We ship on Friday.").unwrap();
        let rewritten = std::fs::read_to_string(&held[0].path).unwrap();
        assert_eq!(
            held_notes(&rewritten).as_deref(),
            Some(notes),
            "{rewritten}"
        );
        let after = Meetings::default();
        after.offer_held(&dir);
        assert_eq!(offered_texts(&after), ["We ship on Friday."]);
    }

    #[test]
    fn a_held_file_from_before_notes_were_held_still_offers_its_meeting() {
        let dir = temp_dir("held-no-notes");
        let path = dir.join(format!("{HELD_PREFIX}1000{HELD_EXTENSION}"));
        std::fs::write(
            &path,
            macalla_core::vtt::write(&[said("We ship on Friday.")]),
        )
        .unwrap();

        let launch = Meetings::default();
        launch.offer_held(&dir);
        assert_eq!(offered_texts(&launch), ["We ship on Friday."]);
        let job = launch.current().unwrap().job;
        launch.edit_turn(job, 0, "We ship on Monday.").unwrap();
        let rewritten = std::fs::read_to_string(&path).unwrap();
        assert_eq!(held_notes(&rewritten), None, "{rewritten}");
    }

    fn said(text: &str) -> macalla_core::vtt::Turn {
        macalla_core::vtt::Turn {
            speaker: Some(live_meeting::YOU.into()),
            start_ms: 0,
            end_ms: 1_000,
            text: text.into(),
        }
    }

    fn held<'a>(turns: &'a [macalla_core::vtt::Turn]) -> Held<'a> {
        Held {
            turns,
            last_part_missing: false,
            ended_early: None,
            notes: None,
        }
    }

    fn offered_texts(meetings: &Meetings) -> Vec<String> {
        meetings
            .current()
            .map(|view| view.turns.into_iter().map(|t| t.text).collect())
            .unwrap_or_default()
    }

    #[test]
    fn two_held_meetings_are_both_offered_one_per_launch_oldest_first() {
        let dir = temp_dir("held-two");
        let (first, second) = ([said("First.")], [said("Second.")]);
        // The newer one is written first, to show order comes from the time
        // in the name, not the order they were written in.
        let newer = hold_for_next_launch(&dir, &held(&second), 2_000).unwrap();
        let older = hold_for_next_launch(&dir, &held(&first), 1_000).unwrap();
        assert!(
            older.exists() && newer.exists(),
            "neither replaced the other"
        );

        let launch = Meetings::default();
        launch.offer_held(&dir);
        assert_eq!(offered_texts(&launch), ["First."]);
        launch.let_go_of_held();
        launch.clear();
        assert!(!older.exists(), "the one it read is let go");
        assert!(newer.exists(), "and only that one");

        let next = Meetings::default();
        next.offer_held(&dir);
        assert_eq!(offered_texts(&next), ["Second."]);
        next.let_go_of_held();
        assert!(!newer.exists());

        let after = Meetings::default();
        after.offer_held(&dir);
        assert_eq!(after.current(), None);
    }

    #[test]
    fn two_quits_in_the_same_millisecond_still_hold_two_files() {
        let dir = temp_dir("held-same-ms");
        let a = hold_for_next_launch(&dir, &held(&[said("A.")]), 5_000).unwrap();
        let b = hold_for_next_launch(&dir, &held(&[said("B.")]), 5_000).unwrap();
        assert_ne!(a, b);
        assert_eq!(held_files(&dir).len(), 2);
    }

    #[test]
    fn a_held_meeting_that_stopped_early_says_why_again_when_offered() {
        let dir = temp_dir("held-ended-early");
        let why = crate::meeting_words::ended_early(&macalla_session::Error::Platform(
            macalla_platform::Error::DeviceLost("USB Microphone".into()),
        ));
        let turns = [said("We ship on Friday.")];
        hold_for_next_launch(
            &dir,
            &Held {
                turns: &turns,
                last_part_missing: false,
                ended_early: Some(&why),
                notes: None,
            },
            1_000,
        )
        .unwrap();

        let launch = Meetings::default();
        launch.offer_held(&dir);
        let offered = launch.current().expect("offered");
        assert_eq!(offered.ended_early.as_deref(), Some(why.as_str()));
        assert_eq!(
            offered_texts(&launch),
            ["We ship on Friday."],
            "the note is not a turn"
        );
    }

    #[test]
    fn a_quit_that_finished_a_meeting_which_had_ended_early_carries_why_into_the_file() {
        let dir = temp_dir("quit-ended-early");
        let meetings = Meetings::default();
        let (job, _) = meetings.begin_live().unwrap();
        let mut ended = view(job);
        ended.turns = vec![TurnView {
            can_change_voice: false,
            voice_label: None,
            speaker: Some(live_meeting::YOU.into()),
            label: Some("You".into()),
            start_ms: 0,
            end_ms: 1_000,
            text: "We ship on Friday.".into(),
            edit_label: String::new(),
        }];
        ended.ended_early = Some("The meeting stopped early.".into());
        meetings.stop_now();
        meetings.end(job, Some(ended));

        assert!(meetings.finish_for_quit(Instant::now(), Some(&dir)));

        let launch = Meetings::default();
        launch.offer_held(&dir);
        assert_eq!(
            launch.current().and_then(|v| v.ended_early).as_deref(),
            Some("The meeting stopped early.")
        );
    }

    #[test]
    fn an_unfinished_write_is_removed_and_never_offered() {
        let dir = temp_dir("held-partial");
        let unfinished = dir.join(format!(
            "{HELD_PREFIX}1000{HELD_EXTENSION}{UNFINISHED_EXTENSION}"
        ));
        std::fs::write(&unfinished, "WEBVTT\n\n00:00:00.000 --> 00:00:01.000\nHalf").unwrap();

        let launch = Meetings::default();
        launch.offer_held(&dir);

        assert_eq!(launch.current(), None);
        assert!(!unfinished.exists());
    }

    #[test]
    fn a_held_meeting_stays_until_the_person_decides_on_it() {
        let dir = temp_dir("held-stays");
        let path = hold_for_next_launch(&dir, &held(&[said("First.")]), 1_000).unwrap();

        // Offered, but another meeting became the current one before the
        // person decided: the file stays for the next launch.
        let meetings = Meetings::default();
        meetings.offer_held(&dir);
        let (job, _) = meetings.begin().unwrap();
        meetings.end(job, Some(view(job)));
        meetings.let_go_of_held();
        assert!(path.exists());
        assert_eq!(
            meetings.current().map(|v| v.job),
            Some(job),
            "the held one is not current any more"
        );
    }

    /// A meeting a quit cut short, held at `at_ms` with `notes`.
    fn hold_cut_short(dir: &Path, at_ms: u64, notes: Option<&str>) -> PathBuf {
        let turns = [said("We ship on Friday.")];
        hold_for_next_launch(
            dir,
            &Held {
                turns: &turns,
                last_part_missing: true,
                ended_early: None,
                notes,
            },
            at_ms,
        )
        .unwrap()
    }

    #[test]
    fn a_meeting_a_quit_cut_short_is_kept_in_the_library_with_its_notes_when_offered() {
        let dir = temp_dir("held-kept");
        hold_cut_short(&dir, 1_000_000, Some("Ask about the budget."));
        let (launch, library) = with_library();

        launch.offer_held(&dir);

        let kept = library.kept_for_test();
        assert_eq!(kept.len(), 1, "{kept:?}");
        assert_eq!(kept[0].notes, "Ask about the budget.");
        assert_eq!(kept[0].origin, macalla_core::meetings::Origin::Live);
        assert_eq!(
            kept[0].ended_ms,
            Some(1_000_000),
            "it ends when the quit held it"
        );
        assert_eq!(kept[0].started_ms, 1_000_000 - 1_000, "its last cue's end");
        assert_eq!(kept[0].turns, [said("We ship on Friday.")]);
        let offered = launch.current().expect("still offered on the page");
        assert_eq!(offered.library_id, Some(kept[0].id));
        assert_eq!(
            offered.held.as_deref(),
            Some(crate::meeting_words::HELD_FROM_QUIT)
        );
    }

    #[test]
    fn a_held_meeting_offered_again_is_not_kept_twice_and_keeps_later_notes() {
        let dir = temp_dir("held-kept-once");
        hold_cut_short(&dir, 1_000_000, Some("Ask about the budget."));
        let (launch, library) = with_library();
        launch.offer_held(&dir);
        let id = library.kept_for_test()[0].id;
        // Written on the Meetings page, then a second quit before the
        // person decided on the held one.
        keep_notes(&library, id, "Budget agreed.");

        let next = Meetings::default();
        next.use_library(library.clone());
        next.offer_held(&dir);

        let kept = library.kept_for_test();
        assert_eq!(kept.len(), 1, "{kept:?}");
        assert_eq!(kept[0].notes, "Budget agreed.", "the held notes are older");
        assert_eq!(next.current().and_then(|v| v.library_id), Some(id));
    }

    #[test]
    fn a_meeting_that_finished_before_the_quit_is_not_kept_again_when_offered() {
        // Finished in time: it was kept as it ended, so its held file has
        // no last part missing and nothing more to keep.
        let dir = temp_dir("held-finished");
        hold_for_next_launch(&dir, &held(&[said("First.")]), 1_000).unwrap();
        let (launch, library) = with_library();

        launch.offer_held(&dir);

        assert_eq!(offered_texts(&launch), ["First."]);
        assert!(library.kept_for_test().is_empty());
    }

    #[test]
    fn letting_go_of_a_held_meeting_once_kept_loses_nothing() {
        let dir = temp_dir("held-kept-let-go");
        let path = hold_cut_short(&dir, 1_000_000, Some("Ask about the budget."));
        let (launch, library) = with_library();
        launch.offer_held(&dir);

        launch.let_go_of_held();
        launch.clear();

        assert!(!path.exists(), "the library has it now");
        let kept = library.kept_for_test();
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].notes, "Ask about the budget.");
        assert_eq!(kept[0].turns, [said("We ship on Friday.")]);
    }

    #[test]
    fn a_held_meeting_the_library_could_not_keep_stays_held() {
        let dir = temp_dir("held-keep-failed");
        let path = hold_cut_short(&dir, 1_000_000, Some("Ask about the budget."));
        // No library store: keeping fails.
        let launch = Meetings::default();
        launch.offer_held(&dir);
        assert_eq!(launch.current().and_then(|v| v.library_id), None);

        launch.let_go_of_held();
        launch.clear();

        assert!(path.exists(), "its file is the only place the notes are");
        let next = Meetings::default();
        next.offer_held(&dir);
        assert_eq!(offered_texts(&next), ["We ship on Friday."]);
    }

    #[test]
    fn a_held_meeting_with_no_notes_is_offered_as_before_and_kept_without_notes() {
        let dir = temp_dir("held-kept-no-notes");
        let path = hold_cut_short(&dir, 1_000_000, None);
        let (launch, library) = with_library();

        launch.offer_held(&dir);

        let offered = launch.current().expect("offered");
        assert_eq!(
            offered.ended_early.as_deref(),
            Some(crate::meeting_words::LAST_PART_MISSING)
        );
        assert_eq!(offered_texts(&launch), ["We ship on Friday."]);
        let kept = library.kept_for_test();
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].notes, "");
        launch.let_go_of_held();
        assert!(!path.exists());
    }

    #[test]
    fn a_held_meeting_kept_without_its_notes_gets_them_when_offered_again() {
        let dir = temp_dir("held-notes-retried");
        let path = hold_cut_short(&dir, 1_000_000, Some("Ask about the budget."));
        let (launch, library) = with_library();
        // An earlier launch kept the meeting, and its notes did not go in.
        library
            .keep(
                macalla_core::meetings::Origin::Live,
                999_000,
                1_000_000,
                &[said("We ship on Friday.")],
                &[],
            )
            .unwrap();

        launch.offer_held(&dir);

        let kept = library.kept_for_test();
        assert_eq!(kept.len(), 1, "{kept:?}");
        assert_eq!(kept[0].notes, "Ask about the budget.");
        launch.let_go_of_held();
        assert!(!path.exists(), "the library has the notes now");
    }

    #[test]
    fn a_meeting_that_ends_after_its_quit_held_it_is_not_kept_as_well() {
        let dir = temp_dir("quit-late-end");
        let (meetings, library) = with_library();
        recording(
            &meetings,
            LastWords {
                finish_takes: std::time::Duration::from_secs(3),
            },
        );
        meetings.stop_now();
        assert!(!meetings.finish_for_quit(
            Instant::now() + std::time::Duration::from_millis(100),
            Some(&dir)
        ));
        let held = held_files(&dir);
        assert_eq!(held.len(), 1);
        assert!(
            held[0].last_part_missing,
            "the quit must hold it before it ends: {held:?}"
        );

        // The meeting's thread goes on to end it before the app exits.
        let deadline = Instant::now() + std::time::Duration::from_secs(10);
        while meetings.0.lock().unwrap().running.is_some() {
            assert!(Instant::now() < deadline, "the meeting never ended");
            std::thread::sleep(std::time::Duration::from_millis(10));
        }

        assert!(
            library.kept_for_test().is_empty(),
            "the held file is kept at the next launch"
        );
    }

    #[test]
    fn deleting_a_held_meeting_from_the_library_lets_go_of_its_file() {
        let dir = temp_dir("held-deleted");
        let path = hold_cut_short(&dir, 1_000_000, Some("Ask about the budget."));
        let (launch, library) = with_library();
        launch.offer_held(&dir);
        let id = library.kept_for_test()[0].id;

        library
            .store_for_test(|store| {
                use macalla_core::meetings::MeetingStore as _;
                store.delete(id, 0)
            })
            .unwrap();
        launch.library_deleted(id);

        assert!(!path.exists(), "the person deleted it");
        let next = Meetings::default();
        next.use_library(library.clone());
        next.offer_held(&dir);
        assert_eq!(next.current(), None);
        assert!(library.kept_for_test().is_empty());
    }

    #[test]
    fn deleting_a_held_meeting_lets_go_of_its_file_once_another_meeting_is_on_the_page() {
        let dir = temp_dir("held-deleted-replaced");
        let path = hold_cut_short(&dir, 1_000_000, Some("Ask about the budget."));
        let (launch, library) = with_library();
        launch.offer_held(&dir);
        let id = library.kept_for_test()[0].id;
        // A file transcribed since: the held meeting is not current now.
        let (job, _) = launch.begin().unwrap();
        launch.end(job, Some(view(job)));
        assert_ne!(launch.current().and_then(|v| v.library_id), Some(id));

        library
            .store_for_test(|store| {
                use macalla_core::meetings::MeetingStore as _;
                store.delete(id, 0)
            })
            .unwrap();
        launch.library_deleted(id);

        assert!(!path.exists(), "the person deleted it");
        let (next, later) = with_library();
        next.offer_held(&dir);
        assert_eq!(next.current(), None);
        assert!(later.kept_for_test().is_empty());
    }

    fn said_turn(speaker: Option<&str>, start_ms: u64, text: &str) -> TurnView {
        TurnView {
            can_change_voice: false,
            voice_label: None,
            speaker: speaker.map(str::to_string),
            label: speaker.map(str::to_string),
            start_ms,
            end_ms: start_ms + 500,
            text: text.to_string(),
            edit_label: String::new(),
        }
    }

    fn with_library() -> (Meetings, crate::library::Library) {
        let meetings = Meetings::default();
        let library = crate::library::Library::in_memory_for_test();
        meetings.use_library(library.clone());
        (meetings, library)
    }

    /// Library meeting `id`'s notes, kept as the Meetings page keeps them.
    fn keep_notes(library: &crate::library::Library, id: i64, notes: &str) {
        library
            .store_for_test(|store| store.set_notes(id, notes))
            .expect("the library is open");
    }

    /// A summary part written from `notes`, as the library keeps it.
    fn part_written_from(notes: &str) -> macalla_core::meetings::SummaryPart {
        macalla_core::meetings::SummaryPart {
            start_ms: 0,
            end_ms: 500,
            lists: Some(macalla_core::meeting_summary::PartLists {
                notes: macalla_core::meeting_summary::NotesSent {
                    text: notes.to_string(),
                    shortened: false,
                },
                ..Default::default()
            }),
        }
    }

    /// The Files page's meeting, kept in the library with a summary written
    /// from `notes`.
    fn kept_summary_from(
        meetings: &Meetings,
        library: &crate::library::Library,
        notes: &str,
    ) -> (u64, i64) {
        let (job, _) = meetings.begin().unwrap();
        let mut made = view(job);
        made.turns = vec![said_turn(None, 0, "we move the launch to May")];
        meetings.finish(job, Ok(made), |_| {});
        let current = meetings.current().unwrap();
        let id = current.library_id.expect("kept in the library");
        // The summary is written from the notes the library keeps.
        keep_notes(library, id, notes);
        let (summary_job, _) = meetings.begin().unwrap();
        let mut summarised = current.clone();
        summarised.summary = Some(Vec::new());
        summarised.summary_parts = Some(vec![part_written_from(notes)]);
        meetings.end_summary(summary_job, Some(summarised));
        (current.job, id)
    }

    #[test]
    fn a_summary_is_written_from_the_notes_the_library_keeps() {
        let (meetings, library) = with_library();
        let (_, id) = kept_summary_from(&meetings, &library, "");
        keep_notes(&library, id, "Ask about the budget\n");

        assert_eq!(meetings.notes_of(Some(id)), "Ask about the budget\n");
        assert_eq!(meetings.notes_of(Some(id + 100)), "");
        assert_eq!(meetings.notes_of(None), "");
    }

    #[test]
    fn editing_notes_after_a_summary_marks_the_files_pages_summary_out_of_date() {
        let (meetings, library) = with_library();
        let (_, id) = kept_summary_from(&meetings, &library, "Ask about the budget");
        let before = meetings.current().unwrap();
        assert!(!before.summary_notes_changed);

        // The same notes again change nothing.
        keep_notes(&library, id, "Ask about the budget\n");
        meetings.notes_changed(id);
        assert!(!meetings.current().unwrap().summary_notes_changed);

        keep_notes(&library, id, "Ask about the budget and dates");
        meetings.notes_changed(id);
        let after = meetings.current().unwrap();
        assert!(after.summary_notes_changed);
        assert!(!after.summary_out_of_date, "the transcript is as it was");
        assert!(after.revision > before.revision);
    }

    #[test]
    fn another_meetings_notes_do_not_mark_the_files_pages_summary() {
        let (meetings, library) = with_library();
        let (_, id) = kept_summary_from(&meetings, &library, "Ask about the budget");
        keep_notes(&library, id, "Changed");
        meetings.notes_changed(id + 100);
        assert!(!meetings.current().unwrap().summary_notes_changed);
    }

    #[test]
    fn restoring_the_notes_takes_the_files_pages_warning_away_and_moves_the_revision_only_on_a_change(
    ) {
        let (meetings, library) = with_library();
        let (_, id) = kept_summary_from(&meetings, &library, "Ask about the budget");
        let start = meetings.current().unwrap().revision;

        keep_notes(&library, id, "Ask about the budget and dates");
        meetings.notes_changed(id);
        let edited = meetings.current().unwrap();
        assert!(edited.summary_notes_changed);
        assert_eq!(edited.revision, start + 1);

        // Told again with nothing new: nothing moves.
        meetings.notes_changed(id);
        assert_eq!(meetings.current().unwrap().revision, start + 1);

        keep_notes(&library, id, "Ask about the budget");
        meetings.notes_changed(id);
        let restored = meetings.current().unwrap();
        assert!(!restored.summary_notes_changed);
        assert_eq!(restored.revision, start + 2);

        meetings.notes_changed(id);
        assert_eq!(meetings.current().unwrap().revision, start + 2);
    }

    #[test]
    fn notes_edited_while_a_summary_runs_leave_it_marked_out_of_date() {
        let (meetings, library) = with_library();
        let (_, id) = kept_summary_from(&meetings, &library, "Ask about the budget");

        let (summary, _, mut reading) = meetings.begin_summary().unwrap();
        // The summary read the notes as they were; the person edits them while
        // it runs.
        reading.summary_parts = Some(vec![part_written_from("Ask about the budget")]);
        keep_notes(&library, id, "Ask about the budget and dates");
        meetings.end_summary(summary, Some(reading));

        let kept = meetings.current().unwrap();
        assert!(kept.summary_notes_changed);

        // Notes as they were when it read them: up to date.
        let (summary, _, mut reading) = meetings.begin_summary().unwrap();
        reading.summary_parts = Some(vec![part_written_from("Ask about the budget and dates")]);
        meetings.end_summary(summary, Some(reading));
        assert!(!meetings.current().unwrap().summary_notes_changed);
    }

    #[test]
    fn a_new_summary_written_from_the_new_notes_is_up_to_date_again() {
        let (meetings, library) = with_library();
        let (_, id) = kept_summary_from(&meetings, &library, "");
        keep_notes(&library, id, "A new note");
        meetings.notes_changed(id);
        assert!(meetings.current().unwrap().summary_notes_changed);

        let (summary, _, reading) = meetings.begin_summary().unwrap();
        meetings.end_summary(summary, Some(reading));
        assert!(!meetings.current().unwrap().summary_notes_changed);
    }

    #[test]
    fn notes_edited_before_any_summary_mark_nothing() {
        let (meetings, library) = with_library();
        let (job, _) = meetings.begin().unwrap();
        meetings.finish(job, Ok(view(job)), |_| {});
        let id = meetings.current().unwrap().library_id.unwrap();
        keep_notes(&library, id, "A note");
        meetings.notes_changed(id);
        assert!(!meetings.current().unwrap().summary_notes_changed);
    }

    #[test]
    fn an_item_from_the_notes_says_so_and_goes_to_no_turn() {
        use macalla_core::meeting_summary::{NotesSent, PartLists, Point, Said};
        let turns = [turn_view(Some("Aoife"), Some("Aoife"), 1_000)];
        let lists = PartLists {
            key_points: vec![
                Point {
                    text: "Friday".into(),
                    quote: "We ship the parser on Friday".into(),
                    said: Some(Said {
                        turn: 0,
                        start_ms: 1_000,
                    }),
                },
                Point {
                    text: "Budget".into(),
                    quote: "Budget is capped at ten thousand".into(),
                    said: None,
                },
            ],
            notes: NotesSent {
                text: "Budget is capped at ten thousand".into(),
                shortened: true,
            },
            ..PartLists::default()
        };

        let part = lists_view(0, 1_000, lists, &turns);

        assert!(!part.key_points[0].from_notes);
        assert!(part.key_points[1].from_notes);
        assert_eq!(part.key_points[1].said, crate::meetings_words::FROM_NOTES);
        assert!(part.notes_shortened);
    }

    #[test]
    fn an_owner_changed_in_the_library_reaches_the_files_pages_markdown() {
        let (meetings, library) = with_library();
        let (job, _) = meetings.begin().unwrap();
        let mut made = view(job);
        made.turns = vec![said_turn(Some("Aoife"), 0, "I will send the draft today")];
        meetings.finish(job, Ok(made), |_| {});
        let current = meetings.current().unwrap();
        let id = current.library_id.expect("kept in the library");
        let item = macalla_core::meeting_summary::ActionItem {
            text: "Send the draft".into(),
            quote: "I will send the draft".into(),
            owner: None,
            said: Some(macalla_core::meeting_summary::Said {
                turn: 0,
                start_ms: 0,
            }),
        };
        let parts = vec![macalla_core::meetings::SummaryPart {
            start_ms: 0,
            end_ms: 500,
            lists: Some(macalla_core::meeting_summary::PartLists {
                action_items: vec![item],
                ..Default::default()
            }),
        }];
        let (summary_job, _) = meetings.begin().unwrap();
        let mut summarised = current.clone();
        summarised.summary = Some(kept_part_views(&parts, &current.turns));
        summarised.summary_parts = Some(parts);
        meetings.end_summary(summary_job, Some(summarised));
        let before = meetings.current().unwrap();
        assert!(!meeting_markdown(&before).contains("Aoife: Send the draft"));

        let changed = crate::library::owner_changed(
            &library,
            &meetings,
            id,
            0,
            0,
            "I will send the draft",
            Some("Aoife"),
        );
        assert_eq!(changed, Ok(true));
        let after = meetings.current().unwrap();
        let written = meeting_markdown(&after);
        assert!(written.contains("Aoife: Send the draft"), "{written}");
        assert!(after.revision > before.revision);

        // Another meeting's change leaves the page's as it is.
        meetings.owners_changed(id + 100);
        assert_eq!(meetings.current().unwrap().revision, after.revision);
    }

    #[test]
    fn an_owner_is_not_copied_into_a_summary_whose_items_are_other_ones() {
        let (meetings, library) = with_library();
        let (job, _) = meetings.begin().unwrap();
        let mut made = view(job);
        made.turns = vec![said_turn(Some("Aoife"), 0, "I will send the draft today")];
        meetings.finish(job, Ok(made), |_| {});
        let current = meetings.current().unwrap();
        let id = current.library_id.expect("kept in the library");
        let part = |text: &str, quote: &str| {
            vec![macalla_core::meetings::SummaryPart {
                start_ms: 0,
                end_ms: 500,
                lists: Some(macalla_core::meeting_summary::PartLists {
                    action_items: vec![macalla_core::meeting_summary::ActionItem {
                        text: text.into(),
                        quote: quote.into(),
                        owner: None,
                        said: None,
                    }],
                    ..Default::default()
                }),
            }]
        };
        let shown = part("Send the draft", "I will send the draft");
        let (summary_job, _) = meetings.begin().unwrap();
        let mut summarised = current.clone();
        summarised.summary = Some(kept_part_views(&shown, &current.turns));
        summarised.summary_parts = Some(shown);
        meetings.end_summary(summary_job, Some(summarised));
        let before = meetings.current().unwrap();

        // The library's summary was written again: the same counts, another
        // item, and an owner on it.
        let mut other = part("Book the room", "I will book the room");
        other[0].lists.as_mut().unwrap().action_items[0].owner = Some("Aoife".into());
        library
            .store_for_test(|s| macalla_core::meetings::MeetingStore::set_summary(s, id, &other))
            .expect("the library is open");
        meetings.owners_changed(id);

        let after = meetings.current().unwrap();
        assert_eq!(
            after.summary.as_ref().unwrap()[0].action_items[0].owner,
            None
        );
        assert_eq!(after.revision, before.revision);
    }

    #[test]
    fn a_summary_out_of_date_for_the_notes_is_exported_with_the_notes_sentence() {
        let mut meeting = view(1);
        meeting.summary = Some(vec![PartView {
            start_ms: 0,
            end_ms: 1_000,
            key_points: vec![ItemView {
                text: "Budget".into(),
                quote: "Budget is capped at ten thousand".into(),
                owner: None,
                turn: 0,
                said: crate::meetings_words::FROM_NOTES.into(),
                from_notes: true,
            }],
            decisions: Vec::new(),
            action_items: Vec::new(),
            dropped: 0,
            notes_shortened: false,
            error: None,
        }]);
        meeting.summary_notes_changed = true;
        let written = meeting_markdown(&meeting);
        assert!(
            written.contains(crate::meetings_words::SUMMARY_NOTES_CHANGED),
            "{written}"
        );
        assert!(!written.contains(crate::meeting_words::SUMMARY_OUT_OF_DATE));

        meeting.summary_out_of_date = true;
        assert!(meeting_markdown(&meeting).contains(crate::meeting_words::SUMMARY_OUT_OF_DATE));
    }

    #[test]
    fn a_finished_file_job_keeps_its_meeting_in_the_library() {
        let (meetings, library) = with_library();
        let (job, _) = meetings.begin().unwrap();
        let mut made = view(job);
        made.turns = vec![said_turn(Some("Aoife Byrne"), 1_000, "We ship on Friday.")];
        let mut told = None;
        meetings.finish(job, Ok(made), |ending| told = Some(ending));

        let kept = library.kept_for_test();
        assert_eq!(kept.len(), 1);
        assert_eq!(
            kept[0].origin,
            macalla_core::meetings::Origin::File {
                name: "meeting.vtt".into()
            }
        );
        assert_eq!(kept[0].turns[0].text, "We ship on Friday.");
        assert!(kept[0].ended_ms.is_some());
        let current = meetings.current().unwrap();
        assert_eq!(current.library_id, Some(kept[0].id));
        match told {
            Some(Ending::Transcript(v)) => assert_eq!(v.library_id, Some(kept[0].id)),
            _ => panic!("the page is told the meeting as kept"),
        }
    }

    #[test]
    fn a_finished_live_meeting_is_kept_as_live_and_untitled_from_when_it_began() {
        let (meetings, library) = with_library();
        let (job, _) = meetings.begin().unwrap();
        let mut made = view(job);
        made.live = true;
        made.audio_ms = Some(60_000);
        made.turns = vec![said_turn(Some(live_meeting::YOU), 0, "Hello.")];
        meetings.finish(job, Ok(made), |_| {});

        let kept = &library.kept_for_test()[0];
        assert_eq!(kept.origin, macalla_core::meetings::Origin::Live);
        assert_eq!(kept.title, "");
        assert_eq!(kept.ended_ms.unwrap() - kept.started_ms, 60_000);
    }

    #[test]
    fn a_job_that_failed_keeps_nothing_in_the_library() {
        let (meetings, library) = with_library();
        let (job, _) = meetings.begin().unwrap();
        meetings.finish(job, Err("no".into()), |_| {});
        assert!(library.kept_for_test().is_empty());
    }

    #[test]
    fn a_summary_and_a_correction_reach_the_library_meeting() {
        let (meetings, library) = with_library();
        let (job, _) = meetings.begin().unwrap();
        let mut made = view(job);
        made.turns = vec![said_turn(None, 0, "we move the launch to May")];
        meetings.finish(job, Ok(made), |_| {});
        let current = meetings.current().unwrap();

        let (summary_job, _) = meetings.begin().unwrap();
        let mut summarised = current.clone();
        summarised.summary = Some(Vec::new());
        summarised.summary_parts = Some(vec![macalla_core::meetings::SummaryPart {
            start_ms: 0,
            end_ms: 500,
            lists: None,
        }]);
        meetings.end_summary(summary_job, Some(summarised));
        assert_eq!(
            library.kept_for_test()[0].summary.as_ref().map(Vec::len),
            Some(1)
        );

        meetings
            .edit_turn(current.job, 0, "We move the launch to May.")
            .unwrap();
        assert_eq!(
            library.kept_for_test()[0].turns[0].text,
            "We move the launch to May."
        );
    }

    /// A summary of one part, as the summary job hands it back.
    fn with_one_part(mut view: MeetingView) -> MeetingView {
        view.summary = Some(Vec::new());
        view.summary_parts = Some(vec![macalla_core::meetings::SummaryPart {
            start_ms: 0,
            end_ms: 5_000,
            lists: None,
        }]);
        view
    }

    #[test]
    fn a_library_meeting_off_the_files_page_is_summarised_into_the_library() {
        let (meetings, library) = with_library();
        let said = macalla_core::vtt::Turn {
            speaker: Some(live_meeting::YOU.into()),
            start_ms: 0,
            end_ms: 2_000,
            text: "We ship on Friday.".into(),
        };
        let id = library
            .keep(macalla_core::meetings::Origin::Live, 0, 5_000, &[said], &[])
            .unwrap();

        let (job, _, summarising) = meetings.begin_library_summary(id).unwrap();
        assert_eq!(summarising.library_id, Some(id));
        assert_eq!(summarising.turns[0].text, "We ship on Friday.");
        assert_eq!(
            meetings.running_summary().and_then(|r| r.library_id),
            Some(id),
            "a page that opens later finds the meeting being summarised"
        );

        let told = meetings.end_summary(job, Some(with_one_part(summarising)));
        assert_eq!(told.and_then(|v| v.library_id), Some(id));
        assert_eq!(
            library.kept_for_test()[0].summary.as_ref().map(Vec::len),
            Some(1)
        );
        assert_eq!(meetings.current(), None, "the Files page is left alone");
    }

    #[test]
    fn a_refused_library_summary_can_be_read_back_until_another_starts() {
        let (meetings, library) = with_library();
        let said = macalla_core::vtt::Turn {
            speaker: Some(live_meeting::YOU.into()),
            start_ms: 0,
            end_ms: 2_000,
            text: "We ship on Friday.".into(),
        };
        let id = library
            .keep(macalla_core::meetings::Origin::Live, 0, 5_000, &[said], &[])
            .unwrap();
        assert_eq!(meetings.summary_error(id), None);

        // Refused on its thread, before any page was listening.
        let (job, _, _) = meetings.begin_library_summary(id).unwrap();
        meetings.finish_summary(job, Err("No provider could start.".into()), |_| {});
        assert_eq!(
            meetings.summary_error(id).as_deref(),
            Some("No provider could start.")
        );
        // A stop is the person's own doing, not a refusal to report.
        let (job, _, _) = meetings.begin_library_summary(id).unwrap();
        assert_eq!(meetings.summary_error(id), None, "a later start clears it");
        meetings.finish_summary(job, Err(SUMMARY_STOPPED.into()), |_| {});
        assert_eq!(meetings.summary_error(id), None);

        // Refused again, then summarised: nothing to say.
        let (job, _, _) = meetings.begin_library_summary(id).unwrap();
        meetings.finish_summary(job, Err("No provider could start.".into()), |_| {});
        let (job, _, summarising) = meetings.begin_library_summary(id).unwrap();
        meetings.finish_summary(job, Ok(with_one_part(summarising)), |_| {});
        assert_eq!(meetings.summary_error(id), None);

        // Refused, then deleted: gone with it.
        let (job, _, _) = meetings.begin_library_summary(id).unwrap();
        meetings.finish_summary(job, Err("No provider could start.".into()), |_| {});
        meetings.library_deleted(id);
        assert_eq!(meetings.summary_error(id), None);
    }

    #[test]
    fn a_library_meeting_that_is_not_there_is_not_summarised() {
        let (meetings, _) = with_library();
        assert!(meetings.begin_library_summary(41).is_err());
        assert_eq!(meetings.running_summary(), None);
    }

    #[test]
    fn summarising_the_files_pages_meeting_from_the_library_summarises_the_current_one() {
        let (meetings, _) = with_library();
        let (job, _) = meetings.begin().unwrap();
        let mut made = view(job);
        made.turns = vec![said_turn(None, 0, "we move the launch to May")];
        meetings.finish(job, Ok(made), |_| {});
        let current = meetings.current().unwrap();
        let id = current.library_id.unwrap();

        let (summary_job, _, summarising) = meetings.begin_library_summary(id).unwrap();
        assert_eq!(summarising.job, current.job);
        let mut summarised = with_one_part(summarising);
        summarised.summary_by = Some("Apple Intelligence".into());
        meetings.end_summary(summary_job, Some(summarised));
        assert_eq!(
            meetings.current().and_then(|v| v.summary_by),
            Some("Apple Intelligence".into())
        );
    }

    #[test]
    fn a_summary_still_reaches_the_library_when_the_files_page_was_cleared() {
        let (meetings, library) = with_library();
        let (job, _) = meetings.begin().unwrap();
        let mut made = view(job);
        made.turns = vec![said_turn(None, 0, "we move the launch to May")];
        meetings.finish(job, Ok(made), |_| {});

        let (summary_job, _, summarising) = meetings.begin_summary().unwrap();
        meetings.clear();
        meetings.end_summary(summary_job, Some(with_one_part(summarising)));
        assert_eq!(meetings.current(), None, "the clear stands");
        assert_eq!(
            library.kept_for_test()[0].summary.as_ref().map(Vec::len),
            Some(1)
        );
    }

    /// A kept meeting of two turns, the first with a speaker, the second
    /// without, and a summary whose one point quotes the first.
    fn summarised(meetings: &Meetings) -> u64 {
        let (job, _) = meetings.begin().unwrap();
        let mut kept = view(job);
        kept.turns = vec![
            TurnView {
                can_change_voice: false,
                voice_label: None,
                speaker: Some(live_meeting::YOU.into()),
                label: Some("You".into()),
                start_ms: 1_000,
                end_ms: 3_000,
                text: "We ship on Friday.".into(),
                edit_label: String::new(),
            },
            TurnView {
                can_change_voice: false,
                voice_label: None,
                speaker: None,
                label: None,
                start_ms: 3_500,
                end_ms: 5_000,
                text: "Agreed.".into(),
                edit_label: String::new(),
            },
        ];
        kept.summary = Some(vec![PartView {
            start_ms: 0,
            end_ms: 5_000,
            key_points: vec![ItemView {
                text: "The release is on Friday.".into(),
                quote: "ship on Friday".into(),
                owner: None,
                turn: 0,
                said: "You, 0:01".into(),
                from_notes: false,
            }],
            decisions: Vec::new(),
            action_items: Vec::new(),
            dropped: 0,
            notes_shortened: false,
            error: None,
        }]);
        kept.summary_by = Some("Apple Intelligence".into());
        meetings.end(job, Some(kept));
        job
    }

    #[test]
    fn a_live_meetings_edit_buttons_are_named_for_you_and_the_other_side() {
        let turn = |speaker: &str, start_ms: u64| macalla_core::vtt::Turn {
            speaker: Some(speaker.into()),
            start_ms,
            end_ms: start_ms + 1_000,
            text: "Words.".into(),
        };
        let meeting = MeetingTranscript {
            voices: Vec::new(),
            turns: vec![
                turn(live_meeting::YOU, 1_000),
                turn(live_meeting::OTHERS, 5_000),
            ],
            named_speakers: true,
            audio_ms: None,
        };
        let labels: Vec<String> = live_view(1, meeting)
            .turns
            .into_iter()
            .map(|t| t.edit_label)
            .collect();
        assert_eq!(
            labels,
            [
                "Edit what you said at 0:01",
                "Edit what others said at 0:05"
            ]
        );
    }

    #[test]
    fn a_corrected_turn_keeps_its_time_and_speaker_and_marks_the_summary_out_of_date() {
        let meetings = Meetings::default();
        let job = summarised(&meetings);
        let before = meetings.current().unwrap();
        assert!(!before.summary_out_of_date);

        let after = meetings
            .edit_turn(job, 0, "  We ship on\nThursday.  ")
            .unwrap();

        assert_eq!(
            after,
            meetings.current().unwrap(),
            "what it returns is kept"
        );
        assert_eq!(
            after.turns[0].text, "We ship on Thursday.",
            "whitespace made single spaces"
        );
        assert_eq!(after.turns[0].speaker, before.turns[0].speaker);
        assert_eq!(after.turns[0].label, before.turns[0].label);
        assert_eq!(after.turns[0].start_ms, before.turns[0].start_ms);
        assert_eq!(after.turns[0].end_ms, before.turns[0].end_ms);
        assert_eq!(
            after.turns[1], before.turns[1],
            "the other turn is untouched"
        );
        assert!(
            after.summary_out_of_date,
            "the summary is marked, not hidden"
        );
        assert_eq!(
            after.summary, before.summary,
            "and kept, quotes and turns as they were"
        );
        assert_eq!(after.summary_by, before.summary_by);
    }

    #[test]
    fn copy_and_save_as_text_read_the_corrected_words() {
        let meetings = Meetings::default();
        let job = summarised(&meetings);
        meetings.edit_turn(job, 1, "Agreed, Thursday.").unwrap();
        let text = transcript_text(&meetings.current().unwrap());
        assert_eq!(text, "You: We ship on Friday.\n\nAgreed, Thursday.");

        let dir = temp_dir("edit-save");
        let saved = save_new(&dir, "meeting.vtt", "2026-09-25", "txt", &text).unwrap();
        assert_eq!(std::fs::read_to_string(saved).unwrap(), text);
    }

    #[test]
    fn a_correction_with_no_summary_marks_nothing_and_the_same_words_change_nothing() {
        let meetings = Meetings::default();
        let (job, _) = meetings.begin().unwrap();
        let mut kept = view(job);
        kept.turns = vec![TurnView {
            can_change_voice: false,
            voice_label: None,
            speaker: None,
            label: None,
            start_ms: 0,
            end_ms: 1_000,
            text: "Hello there.".into(),
            edit_label: String::new(),
        }];
        meetings.end(job, Some(kept));
        let after = meetings.edit_turn(job, 0, "Hello, there.").unwrap();
        assert!(
            !after.summary_out_of_date,
            "there is no summary to be out of date"
        );

        let with_summary = Meetings::default();
        let job = summarised(&with_summary);
        let same = with_summary
            .edit_turn(job, 0, "We ship on Friday.")
            .unwrap();
        assert!(!same.summary_out_of_date, "nothing was corrected");
    }

    #[test]
    fn a_correction_to_nothing_a_stale_meeting_or_a_missing_turn_is_refused_and_changes_nothing() {
        use crate::meeting_words as words;
        let meetings = Meetings::default();
        let job = summarised(&meetings);
        let before = meetings.current();

        assert_eq!(meetings.edit_turn(job, 0, " \n\t "), Err(words::EDIT_EMPTY));
        assert_eq!(
            meetings.edit_turn(job, 2, "Words."),
            Err(words::EDIT_NO_SUCH_TURN)
        );
        assert_eq!(
            meetings.edit_turn(job + 1, 0, "Words."),
            Err(words::EDIT_STALE)
        );
        assert_eq!(meetings.current(), before, "nothing changed");

        meetings.clear();
        assert_eq!(meetings.edit_turn(job, 0, "Words."), Err(words::EDIT_STALE));
    }

    #[test]
    fn a_summary_that_ends_after_a_correction_keeps_it_and_is_out_of_date() {
        let meetings = Meetings::default();
        let job = summarised(&meetings);
        let (summary, _, reading) = meetings.begin_summary().unwrap();
        // Corrected while the summary runs.
        meetings.edit_turn(job, 1, "Agreed, Thursday.").unwrap();
        let mut written = reading;
        written.summary_by = Some("Local".into());
        let mut told = None;
        meetings.finish_summary(summary, Ok(written), |ending| {
            if let Ending::Summary(view) = ending {
                told = Some(view);
            }
        });

        let kept = meetings.current().unwrap();
        assert_eq!(
            kept.turns[1].text, "Agreed, Thursday.",
            "the correction stands"
        );
        assert_eq!(
            kept.summary_by.as_deref(),
            Some("Local"),
            "the new summary is kept"
        );
        assert!(
            kept.summary_out_of_date,
            "it read the turns before the correction"
        );
        assert_eq!(told, Some(kept), "the page is told what is kept");
    }

    #[test]
    fn a_summary_of_the_corrected_turns_is_up_to_date_again() {
        let meetings = Meetings::default();
        let job = summarised(&meetings);
        meetings.edit_turn(job, 0, "We ship on Thursday.").unwrap();
        assert!(meetings.current().unwrap().summary_out_of_date);

        let (summary, _, reading) = meetings.begin_summary().unwrap();
        meetings.end_summary(summary, Some(reading));
        assert!(!meetings.current().unwrap().summary_out_of_date);
    }

    #[test]
    fn a_correction_to_a_held_meeting_is_written_into_its_file() {
        let dir = temp_dir("held-edit");
        let why = "The meeting stopped early because USB Microphone went away.";
        let others = macalla_core::vtt::Turn {
            speaker: Some(live_meeting::OTHERS.into()),
            start_ms: 1_000,
            end_ms: 2_000,
            text: "Agreed.".into(),
        };
        let turns = [said("We ship on friday."), others];
        let path = hold_for_next_launch(
            &dir,
            &Held {
                turns: &turns,
                last_part_missing: false,
                ended_early: Some(why),
                notes: None,
            },
            1_000,
        )
        .unwrap();
        let launch = Meetings::default();
        launch.offer_held(&dir);
        let job = launch.current().unwrap().job;

        launch.edit_turn(job, 0, "We ship on Friday.").unwrap();

        // Quit again before deciding: the next launch offers the correction,
        // and still says why the meeting stopped early.
        assert!(path.exists(), "a correction is not deciding to keep it");
        assert_eq!(
            held_files(&dir).len(),
            1,
            "written again, not a second file"
        );
        let next = Meetings::default();
        next.offer_held(&dir);
        assert_eq!(offered_texts(&next), ["We ship on Friday.", "Agreed."]);
        assert_eq!(next.current().unwrap().ended_early.as_deref(), Some(why));
    }

    #[test]
    fn a_held_meeting_missing_its_last_part_keeps_that_in_its_name_when_corrected() {
        let dir = temp_dir("held-edit-last-part");
        let turns = [said("We ship on friday.")];
        let path = hold_for_next_launch(
            &dir,
            &Held {
                turns: &turns,
                last_part_missing: true,
                ended_early: None,
                notes: None,
            },
            1_000,
        )
        .unwrap();
        let launch = Meetings::default();
        launch.offer_held(&dir);
        let job = launch.current().unwrap().job;
        launch.edit_turn(job, 0, "We ship on Friday.").unwrap();

        let written = std::fs::read_to_string(&path).unwrap();
        assert!(!written.contains(ENDED_EARLY_NOTE), "{written}");
        let next = Meetings::default();
        next.offer_held(&dir);
        let offered = next.current().unwrap();
        assert_eq!(
            offered.ended_early.as_deref(),
            Some(crate::meeting_words::LAST_PART_MISSING)
        );
        assert_eq!(offered_texts(&next), ["We ship on Friday."]);
    }

    #[test]
    fn a_held_meeting_whose_file_cannot_be_written_again_refuses_the_correction() {
        let dir = temp_dir("held-edit-unwritable");
        hold_for_next_launch(&dir, &held(&[said("First.")]), 1_000).unwrap();
        let launch = Meetings::default();
        launch.offer_held(&dir);
        let job = launch.current().unwrap().job;
        std::fs::remove_dir_all(&dir).unwrap();

        assert_eq!(
            launch.edit_turn(job, 0, "Second."),
            Err(crate::meeting_words::EDIT_HELD_NOT_WRITTEN)
        );
        assert_eq!(
            offered_texts(&launch),
            ["First."],
            "not made on the page either"
        );
    }

    #[test]
    fn a_summary_told_after_a_correction_has_the_lower_revision() {
        let meetings = Meetings::default();
        let job = summarised(&meetings);
        let (summary, _, reading) = meetings.begin_summary().unwrap();
        let mut told = None;
        let mut corrected = None;
        // The correction lands between the summary being kept, under the
        // lock, and the page being told of it, after the lock is released.
        meetings.finish_summary(summary, Ok(reading), |ending| {
            corrected = Some(meetings.edit_turn(job, 0, "We ship on Thursday.").unwrap());
            if let Ending::Summary(view) = ending {
                told = Some(view);
            }
        });
        let (told, corrected) = (told.unwrap(), corrected.unwrap());
        assert!(
            told.revision < corrected.revision,
            "the page keeps the correction, whichever reaches it first"
        );
        assert_eq!(meetings.current().unwrap(), corrected);
        assert!(corrected.summary_out_of_date);
    }

    #[test]
    fn a_held_write_that_fails_leaves_no_unfinished_file() {
        let dir = temp_dir("held-write-fails");
        // A directory with something in it where the file would go: the
        // write succeeds and the rename onto it fails.
        let path = dir.join(format!("{HELD_PREFIX}1000{HELD_EXTENSION}"));
        std::fs::create_dir_all(path.join("in-the-way")).unwrap();
        assert!(write_held(&path, &held(&[said("First.")])).is_err());
        let left: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .map(|e| e.file_name())
            .collect();
        assert_eq!(left.len(), 1, "only what was in the way: {left:?}");
    }

    #[test]
    fn a_correction_after_the_held_meeting_is_let_go_or_replaced_never_writes_its_file() {
        // Let go (copied, as the page's Copy does): its file is gone, and a
        // correction afterwards does not bring it back.
        let dir = temp_dir("held-edit-let-go");
        let path = hold_for_next_launch(&dir, &held(&[said("First.")]), 1_000).unwrap();
        let launch = Meetings::default();
        launch.offer_held(&dir);
        let job = launch.current().unwrap().job;
        launch.let_go_of_held();
        assert!(!path.exists());
        launch.edit_turn(job, 0, "Second.").unwrap();
        assert!(!path.exists(), "not written back");
        assert!(held_files(&dir).is_empty());

        // Replaced by another meeting: the held file stays as it was, for
        // the next launch, whatever is corrected in the new one.
        let dir = temp_dir("held-edit-replaced");
        let path = hold_for_next_launch(&dir, &held(&[said("First.")]), 1_000).unwrap();
        let before = std::fs::read_to_string(&path).unwrap();
        let launch = Meetings::default();
        launch.offer_held(&dir);
        let (other, _) = launch.begin().unwrap();
        let mut replacing = view(other);
        replacing.turns = vec![TurnView {
            can_change_voice: false,
            voice_label: None,
            speaker: None,
            label: None,
            start_ms: 0,
            end_ms: 1_000,
            text: "Another meeting.".into(),
            edit_label: String::new(),
        }];
        launch.end(other, Some(replacing));
        launch
            .edit_turn(other, 0, "Another meeting, corrected.")
            .unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), before);
    }

    #[test]
    fn a_summary_kept_after_a_correction_has_the_higher_revision() {
        let meetings = Meetings::default();
        let job = summarised(&meetings);
        let (summary, _, reading) = meetings.begin_summary().unwrap();
        let corrected = meetings.edit_turn(job, 0, "We ship on Thursday.").unwrap();
        let mut written = reading;
        written.summary_by = Some("Local".into());
        let mut told = None;
        meetings.finish_summary(summary, Ok(written), |ending| {
            if let Ending::Summary(view) = ending {
                told = Some(view);
            }
        });
        let told = told.expect("the page is told of the summary");
        assert!(
            told.revision > corrected.revision,
            "the page takes the summary over the correction's reply"
        );
        assert_eq!(told.summary_by.as_deref(), Some("Local"), "the new summary");
        assert_eq!(told.turns[0].text, "We ship on Thursday.");
    }

    use macalla_core::meetings::MeetingStore as _;

    fn voiced_live_meeting() -> MeetingTranscript {
        let turn = |speaker: &str, start_ms: u64, text: &str| macalla_core::vtt::Turn {
            speaker: Some(speaker.into()),
            start_ms,
            end_ms: start_ms + 500,
            text: text.into(),
        };
        MeetingTranscript {
            turns: vec![
                turn(live_meeting::YOU, 0, "Hello."),
                turn(live_meeting::OTHERS, 1_000, "Hi there."),
                turn(live_meeting::OTHERS, 2_000, "So."),
                turn(live_meeting::OTHERS, 3_000, "Right."),
            ],
            named_speakers: true,
            audio_ms: Some(4_000),
            voices: vec![None, Some(1), Some(2), None],
        }
    }

    #[test]
    fn a_live_meeting_shows_each_voice_by_number_and_the_rest_as_before() {
        let view = live_view(1, voiced_live_meeting());
        let labels: Vec<_> = view.turns.iter().map(|t| t.label.as_deref()).collect();
        assert_eq!(
            labels,
            [
                Some("You"),
                Some("Speaker 1"),
                Some("Speaker 2"),
                Some("Others")
            ]
        );
        // The data is what it was: the library keeps Others, not a number.
        let kept: Vec<_> = vtt_turns(&view).into_iter().map(|t| t.speaker).collect();
        assert_eq!(kept[1].as_deref(), Some("Others"));
        assert_eq!(view.voices, [None, Some(1), Some(2), None]);
    }

    /// The kept meeting 1 of a library, with voice 2 named Priya, as a view
    /// that anything is written out from.
    fn named_view() -> MeetingView {
        let (meetings, library) = with_library();
        let (job, _) = meetings.begin().unwrap();
        meetings.finish(job, Ok(live_view(job, voiced_live_meeting())), |_| {});
        let id = library.kept_for_test()[0].id;
        library
            .store_for_test(|s| crate::library::name_for_test(s, id, 2, Some("Priya")))
            .unwrap();
        meetings.current().unwrap()
    }

    #[test]
    fn a_summary_is_made_from_the_voices_names_not_from_others() {
        let speakers: Vec<_> = summary_turns(&named_view())
            .into_iter()
            .map(|t| t.speaker)
            .collect();
        assert_eq!(
            speakers,
            [
                Some("You".to_string()),
                Some("Speaker 1".to_string()),
                Some("Priya".to_string()),
                Some("Others".to_string())
            ]
        );
    }

    #[test]
    fn what_is_written_out_names_the_voices_but_the_library_keeps_the_data() {
        let view = named_view();
        assert_eq!(
            transcript_text(&view),
            "You: Hello.\n\nSpeaker 1: Hi there.\n\nPriya: So.\n\nOthers: Right."
        );
        let vtt = vtt_text(&view);
        assert!(vtt.contains("<v Priya>So."), "{vtt}");
        assert!(vtt.contains("<v Speaker 1>Hi there."), "{vtt}");
        assert!(vtt.contains("<v Others>Right."), "{vtt}");
        let srt = srt_text(&view);
        assert!(srt.contains("Priya"), "{srt}");
        let spoken: Vec<_> = spoken_turns(&view).into_iter().map(|t| t.speaker).collect();
        assert_eq!(spoken[2].as_deref(), Some("Priya"));
        assert_eq!(vtt_turns(&view)[2].speaker.as_deref(), Some("Others"));
    }

    /// `named_view` with the person's notes, as the library keeps them.
    fn noted_view(notes: &str) -> MeetingView {
        MeetingView {
            notes: notes.into(),
            ..named_view()
        }
    }

    const NOTES: &str = "Ask about budget\nCall Ciara\n";

    #[test]
    fn plain_text_has_my_notes_before_the_transcript() {
        let text = transcript_text(&noted_view(NOTES));
        assert_eq!(
            text,
            "My notes\n\nAsk about budget\nCall Ciara\n\n\
             You: Hello.\n\nSpeaker 1: Hi there.\n\nPriya: So.\n\nOthers: Right."
        );
    }

    #[test]
    fn a_vtt_has_the_notes_as_a_note_block_before_the_first_cue() {
        let vtt = vtt_text(&noted_view("a --> b\n\nc"));
        assert!(
            vtt.starts_with("WEBVTT\n\nNOTE\nMy notes\na -- > b\nc\n\n"),
            "{vtt}"
        );
        assert_eq!(macalla_core::vtt::parse(&vtt).unwrap().skipped_blocks, 0);
    }

    #[test]
    fn markdown_has_a_my_notes_section_before_the_transcript() {
        let md = meeting_markdown(&noted_view(NOTES));
        let notes = md.find("## My notes\n\nAsk about budget").expect(&md);
        assert!(notes < md.find("## Transcript").unwrap(), "{md}");
    }

    #[test]
    fn srt_leaves_the_notes_out() {
        let with = srt_text(&noted_view(NOTES));
        assert_eq!(with, srt_text(&named_view()));
        assert!(!with.contains("budget"), "{with}");
    }

    #[test]
    fn a_meeting_with_empty_notes_is_written_as_it_was_in_every_format() {
        for notes in ["", " \n\t\n"] {
            let (bare, blank) = (named_view(), noted_view(notes));
            for format in FORMATS {
                assert_eq!(
                    (format.render)(&blank),
                    (format.render)(&bare),
                    "{}",
                    format.extension
                );
            }
        }
        assert!(!transcript_text(&named_view()).contains("My notes"));
        assert!(!vtt_text(&named_view()).contains("NOTE"));
        assert!(!meeting_markdown(&named_view()).contains("My notes"));
    }

    #[test]
    fn the_kept_meeting_is_exported_with_the_notes_the_library_keeps_now() {
        let (meetings, library) = with_library();
        let (job, _) = meetings.begin().unwrap();
        meetings.finish(job, Ok(live_view(job, voiced_live_meeting())), |_| {});
        let id = library.kept_for_test()[0].id;
        assert_eq!(meetings.current_for_export().unwrap().notes, "");
        keep_notes(&library, id, NOTES);
        assert_eq!(meetings.current_for_export().unwrap().notes, NOTES);
    }

    #[test]
    fn a_held_meeting_with_no_library_row_is_exported_with_the_notes_it_was_held_with() {
        // As a quit writes a meeting cut short, offered where no library
        // could keep it.
        let dir = temp_dir("held-export-notes");
        hold_for_next_launch(
            &dir,
            &Held {
                turns: &[said("We ship on Friday.")],
                last_part_missing: true,
                ended_early: None,
                notes: Some("Ask about budget"),
            },
            1_000,
        )
        .unwrap();
        let launch = Meetings::default();
        launch.offer_held(&dir);
        let current = launch.current().unwrap();
        assert_eq!(current.library_id, None);
        let (_, text) = export_text(&launch, transcript_text).unwrap();
        assert!(
            text.starts_with("My notes\n\nAsk about budget\n\n"),
            "{text}"
        );
    }

    #[test]
    fn a_meeting_that_finished_in_time_during_a_quit_is_exported_with_its_notes_at_the_next_launch()
    {
        let dir = temp_dir("quit-finished-notes");
        let (meetings, _library) = with_library();
        let job = recording(
            &meetings,
            LastWords {
                finish_takes: std::time::Duration::ZERO,
            },
        );
        assert!(meetings.set_live_notes(job, "Ask about budget"));
        meetings.stop_now();
        assert!(meetings.finish_for_quit(
            Instant::now() + std::time::Duration::from_secs(5),
            Some(&dir)
        ));
        let held = held_files(&dir);
        assert_eq!(held.len(), 1, "{held:?}");
        assert!(!held[0].last_part_missing);

        let next = Meetings::default();
        next.offer_held(&dir);
        let (_, text) = export_text(&next, transcript_text).unwrap();
        assert!(
            text.starts_with("My notes\n\nAsk about budget\n\n"),
            "{text}"
        );
    }

    #[test]
    fn copy_and_save_both_export_the_notes_the_library_keeps() {
        let (meetings, library) = with_library();
        let (job, _) = meetings.begin().unwrap();
        meetings.finish(job, Ok(live_view(job, voiced_live_meeting())), |_| {});
        let id = library.kept_for_test()[0].id;
        keep_notes(&library, id, NOTES);
        for format in FORMATS {
            let (name, text) = export_text(&meetings, format.render).unwrap();
            assert_eq!(name, meetings.current().unwrap().name);
            assert_eq!(
                text.contains("Ask about budget"),
                format.extension != "srt",
                "{}: {text}",
                format.extension
            );
        }
        assert!(export_text(&Meetings::default(), transcript_text).is_none());
    }

    #[test]
    fn the_markdown_names_the_voices_too() {
        let md = meeting_markdown(&named_view());
        assert!(md.contains("Priya"), "{md}");
        assert!(md.contains("Speaker 1"), "{md}");
    }

    #[test]
    fn a_meeting_read_from_the_library_for_a_summary_sends_the_names() {
        let (_, library) = with_library();
        let id = library
            .keep(
                macalla_core::meetings::Origin::Live,
                0,
                1,
                &[said_vtt("Others", "So.")],
                &[Some(2)],
            )
            .unwrap();
        library
            .store_for_test(|s| crate::library::name_for_test(s, id, 2, Some("Priya")))
            .unwrap();
        let view = library_view(9, library.meeting(id).unwrap().unwrap());
        assert_eq!(view.turns[0].spoken_by(), Some("Priya"));
    }

    fn said_vtt(speaker: &str, text: &str) -> macalla_core::vtt::Turn {
        macalla_core::vtt::Turn {
            speaker: Some(speaker.into()),
            start_ms: 0,
            end_ms: 500,
            text: text.into(),
        }
    }

    #[test]
    fn a_speaker_changed_on_the_meetings_page_reaches_the_meeting_the_files_page_holds() {
        let (meetings, library) = with_library();
        let (job, _) = meetings.begin().unwrap();
        meetings.finish(job, Ok(live_view(job, voiced_live_meeting())), |_| {});
        let before = meetings.current().unwrap();
        let id = before.library_id.unwrap();
        assert_eq!(
            meetings.current().unwrap().revision,
            before.revision,
            "no change yet"
        );

        library
            .store_for_test(|s| crate::library::name_for_test(s, id, 1, Some("Aoife")))
            .unwrap();
        let after = meetings.current().unwrap();
        assert_eq!(after.turns[1].label.as_deref(), Some("Aoife"));
        assert!(after.revision > before.revision);

        // A correction made here keeps what the library says of who spoke:
        // a merge made there is not put back by it.
        library
            .store_for_test(|s| crate::library::name_for_test(s, id, 2, Some("Priya")))
            .unwrap();
        library
            .store_for_test(|s| crate::library::name_for_test(s, id, 1, Some("Priya")))
            .unwrap();
        meetings.edit_turn(job, 3, "Right, then.").unwrap();
        let kept = &library.kept_for_test()[0];
        assert_eq!(kept.voices, [None, Some(2), Some(2), None]);
        assert_eq!(kept.turns[3].text, "Right, then.");
        assert_eq!(meetings.current().unwrap().voices, kept.voices);
    }

    #[test]
    fn a_correction_keeps_names_and_merges_made_since_the_view_was_read() {
        let (meetings, library) = with_library();
        let (job, _) = meetings.begin().unwrap();
        meetings.finish(job, Ok(live_view(job, voiced_live_meeting())), |_| {});
        let id = library.kept_for_test()[0].id;
        library
            .store_for_test(|s| crate::library::name_for_test(s, id, 2, Some("Priya")))
            .unwrap();
        library
            .store_for_test(|s| crate::library::name_for_test(s, id, 1, Some("Priya")))
            .unwrap();
        // A line moved too, after the Files page last looked.
        library
            .store_for_test(|s| s.set_turn_voice(id, 3, Some(2)))
            .unwrap();
        meetings.edit_turn(job, 1, "Hi there, all.").unwrap();
        let kept = &library.kept_for_test()[0];
        assert_eq!(kept.turns[1].text, "Hi there, all.");
        assert_eq!(kept.voices, [None, Some(2), Some(2), Some(2)]);
        assert_eq!(kept.voice_names[&2], "Priya");
    }

    /// The recordings' folders under `root`, the sound of live meetings.
    fn recordings_in(root: &Path) -> Vec<PathBuf> {
        std::fs::read_dir(root)
            .map(|entries| entries.filter_map(|e| Some(e.ok()?.path())).collect())
            .unwrap_or_default()
    }

    /// A live meeting on `meetings`, keeping its sound, run to its end as
    /// the app runs one: `end` ends it as it runs dry, after `during`. Returns
    /// what the recording's folder held then, and the meeting as it ended.
    fn live_with_sound(
        meetings: &Meetings,
        root: &Path,
        end: fn(&live_meeting::Ending),
        during: impl FnOnce(u64) + Send + 'static,
    ) -> (Vec<String>, Result<MeetingView, String>) {
        let (job, ending) = meetings.begin_live().unwrap();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let then = {
            let (ending, root, seen) = (Arc::clone(&ending), root.to_path_buf(), Arc::clone(&seen));
            move || {
                during(job);
                for dir in recordings_in(&root) {
                    let mut names: Vec<String> = std::fs::read_dir(&dir)
                        .unwrap()
                        .filter_map(|e| e.ok()?.file_name().into_string().ok())
                        .collect();
                    names.sort();
                    seen.lock().unwrap().extend(names);
                }
                end(&ending);
            }
        };
        let mut open = opening(Canned::new(2, After::Quiet).then(then), Err(no_call()));
        let outcome = run_live(
            job,
            &lent,
            &mut open,
            &holds,
            &mut |committed, others| meetings.live_ready(job, committed, others),
            &mut |_| {},
            &ending,
        );
        meetings.finish(job, outcome.clone(), |_| {});
        let seen = seen.lock().unwrap().clone();
        (seen, outcome)
    }

    #[test]
    fn a_meeting_kept_at_finish_keeps_its_sound_for_the_pass_marked_with_its_turns() {
        let root = temp_dir("sound-kept");
        let (meetings, library) = with_library();
        meetings.use_recordings(root.clone());

        let (during, outcome) =
            live_with_sound(&meetings, &root, live_meeting::Ending::stop, |_| {});

        assert!(outcome.is_ok(), "{outcome:?}");
        assert!(during.contains(&"meeting.json".to_string()), "{during:?}");
        let id = meetings.current().and_then(|c| c.library_id).unwrap();
        let due = meetings.take_pass_due().expect("a pass is due");
        let waiting = recording::awaiting_pass(&root);
        assert_eq!(waiting.len(), 1, "{:?}", recordings_in(&root));
        assert_eq!(waiting[0].dir(), due);
        assert_eq!(waiting[0].library_id(), Some(id));
        let kept = library.meeting(id).unwrap().unwrap();
        assert_eq!(
            waiting[0].baseline(),
            Some(macalla_core::meetings::transcript_mark(&kept))
        );
        assert!(
            recording::unfinished(&root).is_empty(),
            "never heard as a crash"
        );
        assert_eq!(meetings.take_pass_due(), None, "taken once");
    }

    #[test]
    fn a_cancelled_meeting_leaves_no_recording() {
        let root = temp_dir("sound-cancelled");
        let (meetings, _library) = with_library();
        meetings.use_recordings(root.clone());

        let (during, outcome) =
            live_with_sound(&meetings, &root, live_meeting::Ending::cancel, |_| {});

        assert_eq!(outcome, Err(crate::meeting_words::DISCARDED.to_string()));
        assert!(during.contains(&"meeting.json".to_string()), "{during:?}");
        assert!(
            recordings_in(&root).is_empty(),
            "{:?}",
            recordings_in(&root)
        );
    }

    #[test]
    fn notes_written_during_a_meeting_are_kept_beside_its_sound() {
        let root = temp_dir("sound-notes");
        let (meetings, library) = with_library();
        meetings.use_recordings(root.clone());
        let on_thread = meetings.clone();
        let written = Arc::new(Mutex::new(None));
        let read = Arc::clone(&written);
        let root_for = root.clone();
        let during = move |job| {
            assert!(on_thread.set_live_notes(job, "Ask about the budget."));
            let dir = recordings_in(&root_for).pop().expect("a recording");
            // Written on the notes thread, a moment later.
            let deadline = Instant::now() + std::time::Duration::from_secs(5);
            while !dir.join("notes.txt").exists() && Instant::now() < deadline {
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            *read.lock().unwrap() = std::fs::read_to_string(dir.join("notes.txt")).ok();
        };

        let (_, outcome) = live_with_sound(&meetings, &root, live_meeting::Ending::stop, during);

        assert_eq!(
            written.lock().unwrap().as_deref(),
            Some("Ask about the budget.")
        );
        let id = outcome
            .unwrap()
            .library_id
            .or(meetings.current().unwrap().library_id);
        let kept = library.meeting(id.unwrap()).unwrap().unwrap();
        assert_eq!(kept.notes, "Ask about the budget.");
        assert!(recording::unfinished(&root).is_empty());
        assert_eq!(recording::awaiting_pass(&root).len(), 1, "until its pass");
    }

    #[test]
    fn a_meeting_the_library_could_not_keep_leaves_its_sound_for_the_next_launch() {
        let root = temp_dir("sound-not-kept");
        // No library: keeping fails.
        let meetings = Meetings::default();
        meetings.use_recordings(root.clone());

        let (_, outcome) = live_with_sound(&meetings, &root, live_meeting::Ending::stop, |_| {});

        assert!(outcome.is_ok());
        assert_eq!(recordings_in(&root).len(), 1);
        assert_eq!(
            recording::unfinished(&root).len(),
            1,
            "heard again at launch"
        );
    }

    /// A recording as a crash leaves one: both streams' sound, two seconds
    /// and three, notes beside it, never marked as finished.
    fn left_by_a_crash(root: &Path, started_ms: u64, notes: Option<&str>) -> Recording {
        let left = Recording::start(
            root,
            started_ms,
            &[recording::Stream::You, recording::Stream::Others],
        );
        left.tap(recording::Stream::You).write(&vec![0.1; 32_000]);
        left.tap(recording::Stream::Others)
            .write(&vec![0.1; 48_000]);
        if let Some(notes) = notes {
            left.write_notes(1, notes);
        }
        left.close();
        left
    }

    #[test]
    fn a_recording_left_by_a_crash_is_kept_at_launch_with_its_notes() {
        let root = temp_dir("sound-crash");
        left_by_a_crash(&root, 1_000_000, Some("Ask about the budget."));
        let (meetings, library) = with_library();
        meetings.use_recordings(root.clone());

        let (job, stop) = meetings.begin_recovery().unwrap();
        let offered = meetings.offer_recovered(job, &lent, &holds, &mut |_| {}, &stop);
        meetings.end(job, None);

        let offered = offered.expect("offered back");
        assert_eq!(
            offered.held.as_deref(),
            Some(crate::meeting_words::RECOVERED)
        );
        assert!(offered.live && offered.named_speakers);
        let speakers: Vec<Option<&str>> =
            offered.turns.iter().map(|t| t.speaker.as_deref()).collect();
        assert_eq!(
            speakers,
            [Some(live_meeting::YOU), Some(live_meeting::OTHERS)]
        );
        assert_eq!(meetings.current().map(|c| c.job), Some(job));
        let kept = library
            .meeting(offered.library_id.unwrap())
            .unwrap()
            .unwrap();
        assert_eq!(kept.origin, macalla_core::meetings::Origin::Live);
        assert_eq!(kept.started_ms, 1_000_000);
        assert_eq!(kept.ended_ms, Some(1_003_000), "as long as its sound");
        assert_eq!(kept.notes, "Ask about the budget.");
        assert_eq!(kept.turns.len(), 2);
        assert!(kept.cut_short, "marked for good");
        assert!(recordings_in(&root).is_empty(), "let go once kept");

        // The next launch has nothing to keep again.
        let next = Meetings::default();
        next.use_library(library.clone());
        next.use_recordings(root.clone());
        let (job, stop) = next.begin_recovery().unwrap();
        assert_eq!(
            next.offer_recovered(job, &lent, &holds, &mut |_| {}, &stop),
            None
        );
        let listed = library.store_for_test(|store| store.list()).unwrap();
        assert_eq!(listed.len(), 1);
    }

    #[test]
    fn a_recording_left_by_a_crash_whose_separator_fails_keeps_that_its_voices_were_lost() {
        let root = temp_dir("sound-crash-separator-fails");
        left_by_a_crash(&root, 1_000_000, None);
        let (meetings, library) = with_library();
        meetings.use_recordings(root.clone());

        let (job, stop) = meetings.begin_recovery().unwrap();
        let offered =
            meetings.offer_recovered(job, &separating(lent, NoVoices), &holds, &mut |_| {}, &stop);
        meetings.end(job, None);

        let kept = library
            .meeting(offered.expect("offered back").library_id.unwrap())
            .unwrap()
            .unwrap();
        assert!(kept.cut_short);
        assert_eq!(kept.voices_lost, Some(VoicesLost::Failed));
    }

    #[test]
    fn a_recording_kept_once_whose_delete_failed_is_not_kept_twice() {
        let root = temp_dir("sound-kept-before");
        left_by_a_crash(&root, 2_000_000, None);
        let (meetings, library) = with_library();
        meetings.use_recordings(root.clone());
        let (job, stop) = meetings.begin_recovery().unwrap();
        let id = meetings
            .offer_recovered(job, &lent, &holds, &mut |_| {}, &stop)
            .unwrap()
            .library_id
            .unwrap();
        meetings.end(job, None);
        // As if the app had stopped once the library gave its id, before
        // the notes went in and the sound went.
        let left = left_by_a_crash(&root, 2_000_000, Some("Written later."));
        left.keeping(Some(id)).unwrap();

        let next = Meetings::default();
        next.use_library(library.clone());
        next.use_recordings(root.clone());
        let (job, stop) = next.begin_recovery().unwrap();
        assert_eq!(
            next.offer_recovered(job, &lent, &holds, &mut |_| {}, &stop),
            None
        );

        let listed = library.store_for_test(|store| store.list()).unwrap();
        assert_eq!(listed.len(), 1, "kept once");
        let kept = library.meeting(listed[0].id).unwrap().unwrap();
        assert_eq!(kept.notes, "Written later.", "notes it did not have go in");
        assert!(recordings_in(&root).is_empty());
    }

    #[test]
    fn a_crash_with_no_engine_to_hear_it_keeps_its_sound_for_the_next_launch() {
        let root = temp_dir("sound-no-engine");
        left_by_a_crash(&root, 3_000_000, None);
        let (meetings, library) = with_library();
        meetings.use_recordings(root.clone());
        let (job, stop) = meetings.begin_recovery().unwrap();

        assert_eq!(
            meetings.offer_recovered(job, &nothing_lent, &holds, &mut |_| {}, &stop),
            None
        );
        assert_eq!(recording::unfinished(&root).len(), 1);
        let listed = library.store_for_test(|store| store.list()).unwrap();
        assert!(listed.is_empty());
    }

    #[test]
    fn a_crash_with_nothing_heard_and_no_notes_keeps_nothing() {
        let root = temp_dir("sound-silent");
        left_by_a_crash(&root, 4_000_000, None);
        let (meetings, library) = with_library();
        meetings.use_recordings(root.clone());
        let (job, stop) = meetings.begin_recovery().unwrap();
        let silent = || lent_on(true);

        assert_eq!(
            meetings.offer_recovered(job, &silent, &holds, &mut |_| {}, &stop),
            None
        );
        assert!(recordings_in(&root).is_empty());
        let listed = library.store_for_test(|store| store.list()).unwrap();
        assert!(listed.is_empty());
    }

    #[test]
    fn a_held_quit_meeting_is_not_recovered_twice() {
        let dir = temp_dir("sound-held");
        let root = dir.join(RECORDINGS_FOLDER);
        let (meetings, _library) = with_library();
        meetings.use_recordings(root.clone());
        recording(
            &meetings,
            LastWords {
                finish_takes: std::time::Duration::from_secs(2),
            },
        );
        assert_eq!(recordings_in(&root).len(), 1, "its sound is being kept");

        meetings.stop_now();
        assert!(!meetings.finish_for_quit(
            Instant::now() + std::time::Duration::from_millis(200),
            Some(&dir)
        ));
        assert!(held_files(&dir)[0].last_part_missing);
        assert!(
            recording::unfinished(&root).is_empty(),
            "held, so not heard again"
        );
        // The meeting thread ends after all, and keeps nothing.
        let deadline = Instant::now() + std::time::Duration::from_secs(10);
        while meetings.running_live().is_some() {
            assert!(Instant::now() < deadline);
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(
            recordings_in(&root).is_empty(),
            "{:?}",
            recordings_in(&root)
        );

        // One a quit held whose delete failed is never heard either.
        let stuck = Recording::start(&root, 5_000_000, &[recording::Stream::You]);
        stuck.tap(recording::Stream::You).write(&vec![0.1; 32_000]);
        stuck.close();
        stuck.mark(recording::State::Held).unwrap();

        let (next, library) = with_library();
        next.use_recordings(root.clone());
        next.offer_held(&dir);
        let (job, stop) = next.begin_recovery().unwrap();
        assert_eq!(
            next.offer_recovered(job, &lent, &holds, &mut |_| {}, &stop),
            None
        );
        let listed = library.store_for_test(|store| store.list()).unwrap();
        assert_eq!(listed.len(), 1, "kept once, from its held words");
        recording::sweep(&root);
        assert!(recordings_in(&root).is_empty());
    }

    #[test]
    fn a_live_meeting_says_why_its_sound_stopped_being_saved() {
        use macalla_session::live_meeting::SignalHealth;
        use macalla_session::recording::RecordingStopped;
        let heard = SignalHealth {
            signal: true,
            since_signal_ms: Some(1_000),
        };
        let with = |stopped| {
            live_progress(
                1,
                LiveProgress {
                    heard_ms: 40_000,
                    you: heard,
                    others: None,
                    separation_dropped: None,
                    live_labels_off: None,
                    recording_stopped: stopped,
                    call_audio_moved: false,
                },
                None,
            )
            .recording_stopped
        };
        assert_eq!(with(None), None);
        for why in [
            RecordingStopped::DiskFull,
            RecordingStopped::Refused,
            RecordingStopped::Failed,
        ] {
            assert_eq!(
                with(Some(why)).as_deref(),
                Some(crate::meeting_words::recording_stopped(why))
            );
        }
    }

    /// An engine whose stream will not open, and counts the tries.
    #[derive(Clone, Default)]
    struct WontOpen {
        tries: Arc<AtomicUsize>,
    }

    impl SttEngine for WontOpen {
        fn id(&self) -> &'static str {
            "wont-open"
        }
        fn caps(&self) -> EngineCaps {
            EngineCaps {
                streaming: true,
                owns_segmentation: true,
                concurrent_streams: true,
                ..EngineCaps::batch()
            }
        }
        fn stream(&self, _ctx: &SttContext) -> macalla_core::Result<Box<dyn SttStream>> {
            self.tries.fetch_add(1, Ordering::SeqCst);
            Err(macalla_core::Error::Stt {
                engine: "wont-open",
                message: "the model broke".into(),
            })
        }
        fn transcribe(
            &self,
            _audio: &AudioSegment,
            _ctx: &SttContext,
        ) -> macalla_core::Result<Transcript> {
            unreachable!()
        }
    }

    fn lent_engine(engine: impl SttEngine + 'static) -> Option<MeetingTools> {
        Session::with_engine(
            Box::new(engine),
            Dictionary::from_json("{}").unwrap(),
            "none",
            Config::default(),
        )
        .meeting_tools()
        .ok()
    }

    #[test]
    fn an_in_process_crash_keeps_the_sound_for_the_next_launch() {
        let root = temp_dir("sound-panic");
        let (meetings, _library) = with_library();
        meetings.use_recordings(root.clone());
        let microphone = MicrophoneOwner::default();
        let mut told = None;

        start_live(&meetings, &microphone, |job, ending, claim| {
            let stop = {
                let ending = Arc::clone(&ending);
                move || ending.stop()
            };
            let mut open = opening(Canned::new(2, After::Quiet).then(stop), Err(no_call()));
            live_thread(
                &meetings,
                job,
                claim,
                || {
                    run_live(
                        job,
                        &lent,
                        &mut open,
                        &holds,
                        &mut |committed, others| meetings.live_ready(job, committed, others),
                        &mut |_| panic!("the page fell over"),
                        &ending,
                    )
                },
                |ending| told = Some(matches!(ending, Ending::Error(_))),
            );
            Ok(None)
        })
        .unwrap();

        assert_eq!(told, Some(true), "the meeting went wrong");
        assert_eq!(
            recording::unfinished(&root).len(),
            1,
            "rebuilt at the next launch"
        );
    }

    #[test]
    fn a_failure_before_any_words_keeps_the_sound_for_the_next_launch() {
        let root = temp_dir("sound-failed-early");
        let (meetings, _library) = with_library();
        meetings.use_recordings(root.clone());
        let (job, ending) = meetings.begin_live().unwrap();
        let mut open = opening(Canned::new(2, After::Lost), Err(no_call()));
        let silent = || lent_on(true);

        let outcome = run_live(
            job,
            &silent,
            &mut open,
            &holds,
            &mut |committed, others| meetings.live_ready(job, committed, others),
            &mut |_| {},
            &ending,
        );
        assert!(outcome.is_err(), "{outcome:?}");
        meetings.finish(job, outcome, |_| {});

        assert_eq!(recording::unfinished(&root).len(), 1);
    }

    #[test]
    fn a_meeting_with_nothing_heard_lets_its_sound_go() {
        let root = temp_dir("sound-nothing-heard");
        let (meetings, _library) = with_library();
        meetings.use_recordings(root.clone());
        let (job, ending) = meetings.begin_live().unwrap();
        let stop = {
            let ending = Arc::clone(&ending);
            move || ending.stop()
        };
        let mut open = opening(Canned::new(2, After::Quiet).then(stop), Err(no_call()));
        let silent = || lent_on(true);

        let outcome = run_live(
            job,
            &silent,
            &mut open,
            &holds,
            &mut |committed, others| meetings.live_ready(job, committed, others),
            &mut |_| {},
            &ending,
        );
        assert_eq!(
            outcome,
            Err(crate::meeting_words::NOTHING_HEARD.to_string())
        );
        meetings.finish(job, outcome, |_| {});

        assert!(recordings_in(&root).is_empty());
    }

    #[test]
    fn a_meeting_kept_at_finish_whose_marks_were_lost_is_not_kept_again() {
        let root = temp_dir("sound-finish-lost");
        let (meetings, library) = with_library();
        meetings.use_recordings(root.clone());
        let (job, ending) = meetings.begin_live().unwrap();
        let stop = {
            let ending = Arc::clone(&ending);
            move || ending.stop()
        };
        let mut open = opening(Canned::new(2, After::Quiet).then(stop), Err(no_call()));
        let view = run_live(
            job,
            &lent,
            &mut open,
            &holds,
            &mut |committed, others| meetings.live_ready(job, committed, others),
            &mut |_| {},
            &ending,
        )
        .unwrap();
        // Kept, and then the app stopped before the sound was settled.
        let mut left = None;
        let kept = meetings.end_job(job, Some(view), &mut left);
        assert!(kept.and_then(|k| k.library_id).is_some());
        drop(left);
        assert_eq!(recording::unfinished(&root).len(), 1);

        let next = Meetings::default();
        next.use_library(library.clone());
        next.use_recordings(root.clone());
        let (job, stop) = next.begin_recovery().unwrap();
        assert_eq!(
            next.offer_recovered(job, &lent, &holds, &mut |_| {}, &stop),
            None
        );

        let listed = library.store_for_test(|store| store.list()).unwrap();
        assert_eq!(listed.len(), 1, "kept once");
        assert!(!listed[0].cut_short, "it was stopped by the person");
        assert!(recordings_in(&root).is_empty());
    }

    #[test]
    fn a_keep_stopped_before_its_id_was_written_is_found_by_its_start() {
        let root = temp_dir("sound-keeping-no-id");
        let (meetings, library) = with_library();
        meetings.use_recordings(root.clone());
        let left = left_by_a_crash(&root, 6_000_000, None);
        left.keeping(None).unwrap();
        library
            .keep(
                macalla_core::meetings::Origin::Live,
                6_000_000,
                6_009_000,
                &[],
                &[],
            )
            .unwrap();

        let (job, stop) = meetings.begin_recovery().unwrap();
        assert_eq!(
            meetings.offer_recovered(job, &lent, &holds, &mut |_| {}, &stop),
            None
        );
        let listed = library.store_for_test(|store| store.list()).unwrap();
        assert_eq!(listed.len(), 1);
        assert!(recordings_in(&root).is_empty());
    }

    #[test]
    fn a_recording_whose_kept_meeting_the_person_deleted_is_let_go() {
        let root = temp_dir("sound-kept-deleted");
        let (meetings, library) = with_library();
        meetings.use_recordings(root.clone());
        let left = left_by_a_crash(&root, 7_000_000, None);
        left.keeping(Some(9_999)).unwrap();

        let (job, stop) = meetings.begin_recovery().unwrap();
        assert_eq!(
            meetings.offer_recovered(job, &lent, &holds, &mut |_| {}, &stop),
            None
        );
        assert!(library
            .store_for_test(|store| store.list())
            .unwrap()
            .is_empty());
        assert!(recordings_in(&root).is_empty());
    }

    #[test]
    fn recovery_gives_up_after_three_launches_and_says_until_when_its_sound_stays() {
        let root = temp_dir("sound-gives-up");
        left_by_a_crash(&root, 8_000_000, None);
        let engine = WontOpen::default();
        let tries = Arc::clone(&engine.tries);
        let failing = move || lent_engine(engine.clone());
        let launch = |meetings: &Meetings| {
            let (job, stop) = meetings.begin_recovery().unwrap();
            let offered = meetings.offer_recovered(job, &failing, &holds, &mut |_| {}, &stop);
            meetings.end(job, None);
            offered
        };
        let (meetings, _library) = with_library();
        meetings.use_recordings(root.clone());

        for _ in 0..4 {
            assert_eq!(launch(&meetings), None);
        }

        assert_eq!(
            tries.load(Ordering::SeqCst),
            3,
            "three launches, then no more"
        );
        let shown = meetings.unrecovered();
        assert_eq!(shown.len(), 1, "{shown:?}");
        let first_failed = recording::unfinished(&root)[0].first_failed_ms().unwrap();
        assert_eq!(shown[0].deletes_on_ms, first_failed + RECOVERY_KEPT_FOR_MS);
        assert_eq!(shown[0].sentence, crate::meeting_words::UNRECOVERED);
        assert!(shown[0].sentence.contains("{date}"));

        assert!(!meetings.delete_unrecovered("../elsewhere"));
        assert!(!meetings.delete_unrecovered("12345"), "not one of them");
        assert!(meetings.delete_unrecovered(&shown[0].id));
        assert!(recordings_in(&root).is_empty());
        assert!(meetings.unrecovered().is_empty());
    }

    #[test]
    fn a_recording_a_week_past_its_first_failure_is_deleted() {
        let root = temp_dir("sound-expired");
        left_by_a_crash(&root, 9_000_000, None);
        let mut found = recording::unfinished(&root).remove(0);
        found
            .begin_attempt(unix_ms() - RECOVERY_KEPT_FOR_MS - 1)
            .unwrap();
        let (meetings, library) = with_library();
        meetings.use_recordings(root.clone());

        let (job, stop) = meetings.begin_recovery().unwrap();
        assert_eq!(
            meetings.offer_recovered(job, &lent, &holds, &mut |_| {}, &stop),
            None
        );
        assert!(recordings_in(&root).is_empty());
        assert!(library
            .store_for_test(|store| store.list())
            .unwrap()
            .is_empty());
    }

    #[test]
    fn a_live_meeting_started_during_recovery_puts_it_off_to_the_next_launch() {
        let root = temp_dir("sound-put-off");
        left_by_a_crash(&root, 10_000_000, None);
        let (meetings, library) = with_library();
        meetings.use_recordings(root.clone());
        let (job, stop) = meetings.begin_recovery().unwrap();

        let (live, _) = meetings.begin_live().expect("not refused as busy");
        assert!(stop.load(Ordering::SeqCst), "the recovery was told to stop");
        assert_eq!(
            meetings.offer_recovered(job, &lent, &holds, &mut |_| {}, &stop),
            None
        );
        meetings.end(job, None);
        assert_eq!(meetings.running_live().map(|r| r.job), Some(live));

        let left = recording::unfinished(&root);
        assert_eq!(left.len(), 1);
        assert_eq!(left[0].attempts(), 0, "put off, not failed");
        assert!(library
            .store_for_test(|store| store.list())
            .unwrap()
            .is_empty());
    }

    #[test]
    fn other_work_during_recovery_is_refused_with_its_own_sentence() {
        let (meetings, _library) = with_library();
        meetings.use_recordings(temp_dir("sound-busy"));
        meetings.begin_recovery().unwrap();
        let refused = meetings.begin().map(|_| ()).unwrap_err();
        assert_eq!(
            refused,
            CommandError::from(crate::meeting_words::RECOVERY_BUSY)
        );
        assert!(meetings.refuse_if_busy().is_err());
    }

    #[test]
    fn recovery_shows_on_the_files_page_with_its_progress() {
        let root = temp_dir("sound-progress");
        left_by_a_crash(&root, 11_000_000, None);
        let (meetings, _library) = with_library();
        meetings.use_recordings(root.clone());
        let (job, stop) = meetings.begin_recovery().unwrap();
        let running = meetings.running_recovery().expect("shown while it runs");
        assert_eq!(running.job, job);
        assert_eq!(running.name, crate::meeting_words::RECOVERING);
        let mut seen = Vec::new();

        meetings.offer_recovered(job, &lent, &holds, &mut |p| seen.push(p), &stop);

        assert!(!seen.is_empty());
        assert!(seen.iter().all(|p| p.job == job && p.phase == "hearing"));
        let last = seen.last().unwrap();
        assert_eq!((last.done, last.of), (5_000, 5_000));
        meetings.end(job, None);
        assert_eq!(meetings.running_recovery(), None);
    }

    #[test]
    fn a_meeting_a_quit_cut_short_is_marked_in_the_library() {
        let dir = temp_dir("held-cut-short-mark");
        hold_cut_short(&dir, 1_000_000, None);
        let (next, library) = with_library();
        next.offer_held(&dir);
        let id = next.current().and_then(|c| c.library_id).unwrap();
        assert!(library.meeting(id).unwrap().unwrap().cut_short);
    }

    /// An engine whose stream holds its first push until the test opens the
    /// gate, and says when it is held there.
    #[derive(Clone, Default)]
    struct HeldInFeed {
        gate: Arc<(Mutex<bool>, std::sync::Condvar)>,
        entered: Arc<AtomicBool>,
    }

    impl HeldInFeed {
        fn wait_until_held(&self) {
            let deadline = Instant::now() + std::time::Duration::from_secs(10);
            while !self.entered.load(Ordering::SeqCst) {
                assert!(Instant::now() < deadline, "never reached the engine");
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
        }
        fn open(&self) {
            *self.gate.0.lock().unwrap() = true;
            self.gate.1.notify_all();
        }
    }

    struct HeldStream(HeldInFeed);

    impl SttStream for HeldStream {
        fn push(&mut self, _samples: &[f32]) -> macalla_core::Result<()> {
            self.0.entered.store(true, Ordering::SeqCst);
            let (open, changed) = &*self.0.gate;
            let guard = open.lock().unwrap();
            let _ = changed
                .wait_timeout_while(guard, std::time::Duration::from_secs(10), |open| !*open)
                .unwrap();
            Ok(())
        }
        fn poll(&mut self) -> macalla_core::Result<Vec<Transcript>> {
            Ok(Vec::new())
        }
        fn finish(self: Box<Self>) -> macalla_core::Result<Vec<Transcript>> {
            Ok(vec![Transcript {
                text: "we ship on friday".into(),
                is_final: true,
                start_ms: 0,
                end_ms: 1_000,
            }])
        }
    }

    impl SttEngine for HeldInFeed {
        fn id(&self) -> &'static str {
            "held-in-feed"
        }
        fn caps(&self) -> EngineCaps {
            EngineCaps {
                streaming: true,
                owns_segmentation: true,
                concurrent_streams: true,
                ..EngineCaps::batch()
            }
        }
        fn stream(&self, _ctx: &SttContext) -> macalla_core::Result<Box<dyn SttStream>> {
            Ok(Box::new(HeldStream(self.clone())))
        }
        fn transcribe(
            &self,
            _audio: &AudioSegment,
            _ctx: &SttContext,
        ) -> macalla_core::Result<Transcript> {
            unreachable!()
        }
    }

    /// A recovery of what `root` holds, running on its own thread as the
    /// app runs one, held in the engine until `engine` is opened. Returns
    /// when it is held there, and a flag it sets as its thread ends.
    fn recovery_held_in_feed(meetings: &Meetings, engine: &HeldInFeed) -> (u64, Arc<AtomicBool>) {
        let (job, stop) = meetings.begin_recovery().unwrap();
        let ended = Arc::new(AtomicBool::new(false));
        let thread = {
            let (meetings, engine, ended) = (meetings.clone(), engine.clone(), Arc::clone(&ended));
            std::thread::spawn(move || {
                let lend = move || lent_engine(engine.clone());
                let hold = |holds: bool| meetings.holding_model(job, holds);
                meetings.offer_recovered(job, &lend, &hold, &mut |_| {}, &stop);
                meetings.end(job, None);
                ended.store(true, Ordering::SeqCst);
            })
        };
        meetings.attach(job, thread);
        meetings.holding_model(job, true);
        engine.wait_until_held();
        (job, ended)
    }

    #[test]
    fn a_live_meeting_started_while_recovery_hears_puts_it_off_uncounted() {
        let root = temp_dir("sound-put-off-in-feed");
        left_by_a_crash(&root, 12_000_000, None);
        let (meetings, library) = with_library();
        meetings.use_recordings(root.clone());
        let engine = HeldInFeed::default();
        let (_, ended) = recovery_held_in_feed(&meetings, &engine);

        let (live, _) = meetings.begin_live().expect("not refused as busy");
        engine.open();
        let deadline = Instant::now() + std::time::Duration::from_secs(10);
        while !ended.load(Ordering::SeqCst) {
            assert!(Instant::now() < deadline, "the recovery never ended");
            std::thread::sleep(std::time::Duration::from_millis(5));
        }

        let left = recording::unfinished(&root);
        assert_eq!(left.len(), 1);
        assert_eq!(left[0].attempts(), 0, "put off, not failed");
        assert_eq!(left[0].state(), recording::State::Recording);
        assert_eq!(meetings.running_live().map(|r| r.job), Some(live));
        assert!(library
            .store_for_test(|store| store.list())
            .unwrap()
            .is_empty());
    }

    #[test]
    fn a_quit_waits_for_a_put_off_recovery_to_end() {
        let root = temp_dir("sound-put-off-quit");
        left_by_a_crash(&root, 13_000_000, None);
        let (meetings, _library) = with_library();
        meetings.use_recordings(root.clone());
        let engine = HeldInFeed::default();
        let (_, ended) = recovery_held_in_feed(&meetings, &engine);
        meetings.begin_live().unwrap();
        let opener = {
            let engine = engine.clone();
            std::thread::spawn(move || {
                std::thread::sleep(std::time::Duration::from_millis(300));
                engine.open();
            })
        };

        meetings.stop_now();
        let began = Instant::now();
        assert!(meetings.wait_until(Instant::now() + std::time::Duration::from_secs(10)));

        assert!(
            ended.load(Ordering::SeqCst),
            "returned before the thread ended"
        );
        assert!(began.elapsed() >= std::time::Duration::from_millis(250));
        opener.join().unwrap();
    }

    #[test]
    fn the_recording_being_rebuilt_is_not_offered_for_deleting() {
        let root = temp_dir("sound-third-try");
        left_by_a_crash(&root, 14_000_000, None);
        let mut left = recording::unfinished(&root).remove(0);
        left.begin_attempt(unix_ms()).unwrap();
        left.begin_attempt(unix_ms()).unwrap();
        let (meetings, _library) = with_library();
        meetings.use_recordings(root.clone());
        let engine = HeldInFeed::default();
        let (_, ended) = recovery_held_in_feed(&meetings, &engine);

        let shown = meetings.unrecovered();
        let id = left
            .dir()
            .file_name()
            .unwrap()
            .to_str()
            .unwrap()
            .to_string();
        let refused = !meetings.delete_unrecovered(&id);
        engine.open();
        let deadline = Instant::now() + std::time::Duration::from_secs(10);
        while !ended.load(Ordering::SeqCst) {
            assert!(Instant::now() < deadline);
            std::thread::sleep(std::time::Duration::from_millis(5));
        }

        assert!(shown.is_empty(), "{shown:?}");
        assert!(refused, "not deleted while it is heard");
        assert!(recordings_in(&root).is_empty(), "kept on its third try");
    }

    #[test]
    fn a_keep_the_library_cannot_answer_for_still_counts_its_tries_and_expires() {
        let root = temp_dir("sound-keeping-unanswered");
        let left = left_by_a_crash(&root, 15_000_000, None);
        left.keeping(Some(4)).unwrap();
        // No library: it cannot say whether meeting 4 is there.
        let meetings = Meetings::default();
        meetings.use_recordings(root.clone());
        for _ in 0..3 {
            let (job, stop) = meetings.begin_recovery().unwrap();
            meetings.offer_recovered(job, &lent, &holds, &mut |_| {}, &stop);
            meetings.end(job, None);
        }
        let found = recording::unfinished(&root);
        assert_eq!(found[0].attempts(), 3);
        assert_eq!(meetings.unrecovered().len(), 1);

        let mut found = recording::unfinished(&root).remove(0);
        found.undo_attempt().unwrap();
        let expired = Recording::start(&root, 16_000_000, &[recording::Stream::You]);
        expired.close();
        expired.keeping(Some(5)).unwrap();
        let mut expired = recording::unfinished(&root)
            .into_iter()
            .find(|u| u.started_ms() == 16_000_000)
            .unwrap();
        expired
            .begin_attempt(unix_ms() - RECOVERY_KEPT_FOR_MS - 1)
            .unwrap();
        let (job, stop) = meetings.begin_recovery().unwrap();
        meetings.offer_recovered(job, &lent, &holds, &mut |_| {}, &stop);
        meetings.end(job, None);
        assert!(recording::unfinished(&root)
            .iter()
            .all(|u| u.started_ms() != 16_000_000));
    }

    #[test]
    fn a_meeting_kept_with_its_sound_lasts_as_long_as_was_heard() {
        let root = temp_dir("sound-duration");
        let (meetings, library) = with_library();
        meetings.use_recordings(root.clone());

        let (_, outcome) = live_with_sound(&meetings, &root, live_meeting::Ending::stop, |_| {});

        let view = outcome.unwrap();
        let id = meetings.current().and_then(|c| c.library_id).unwrap();
        let kept = library.meeting(id).unwrap().unwrap();
        assert_eq!(
            kept.ended_ms.unwrap() - kept.started_ms,
            view.audio_ms.unwrap(),
            "its length is what was heard"
        );
    }

    #[test]
    fn a_recording_whose_meeting_the_library_has_by_its_start_is_not_kept_twice() {
        let root = temp_dir("sound-recording-by-start");
        left_by_a_crash(&root, 17_000_000, None);
        let (meetings, library) = with_library();
        meetings.use_recordings(root.clone());
        // Kept at its Finish, and both its marks were lost.
        library
            .keep(
                macalla_core::meetings::Origin::Live,
                17_000_000,
                17_003_000,
                &[],
                &[],
            )
            .unwrap();

        let (job, stop) = meetings.begin_recovery().unwrap();
        assert_eq!(
            meetings.offer_recovered(job, &lent, &holds, &mut |_| {}, &stop),
            None
        );
        assert_eq!(
            library.store_for_test(|store| store.list()).unwrap().len(),
            1
        );
        assert!(recordings_in(&root).is_empty());
    }

    /// An engine for the pass: it segments for itself and hears `text` from
    /// 0 to 2 s, runs `at_first_push` as it is first given sound, and with
    /// `fails` fails as it finishes. Counts the streams opened.
    /// Run once, by whichever stream of a [`HearsAgain`] is first given sound.
    type FirstPush = Arc<Mutex<Option<Box<dyn FnOnce() + Send>>>>;

    #[derive(Clone)]
    struct HearsAgain {
        text: &'static str,
        fails: bool,
        at_first_push: FirstPush,
        streams: Arc<AtomicUsize>,
    }

    impl HearsAgain {
        fn new(text: &'static str) -> Self {
            Self {
                text,
                fails: false,
                at_first_push: Arc::default(),
                streams: Arc::default(),
            }
        }
        fn failing(mut self) -> Self {
            self.fails = true;
            self
        }
        fn at_first_push(self, then: impl FnOnce() + Send + 'static) -> Self {
            *self.at_first_push.lock().unwrap() = Some(Box::new(then));
            self
        }
        fn streams(&self) -> usize {
            self.streams.load(Ordering::SeqCst)
        }
        /// Lends a session on this engine, as the dictation thread lends one.
        fn lend(&self) -> impl Fn() -> Option<MeetingTools> {
            let engine = self.clone();
            move || lent_engine(engine.clone())
        }
    }

    struct HearsAgainStream(HearsAgain);

    impl SttStream for HearsAgainStream {
        fn push(&mut self, _samples: &[f32]) -> macalla_core::Result<()> {
            let then = self.0.at_first_push.lock().unwrap().take();
            if let Some(then) = then {
                then();
            }
            Ok(())
        }
        fn poll(&mut self) -> macalla_core::Result<Vec<Transcript>> {
            Ok(Vec::new())
        }
        fn finish(self: Box<Self>) -> macalla_core::Result<Vec<Transcript>> {
            if self.0.fails {
                return Err(macalla_core::Error::Stt {
                    engine: "hears-again",
                    message: "the model broke".into(),
                });
            }
            Ok(vec![Transcript {
                text: self.0.text.into(),
                is_final: true,
                start_ms: 0,
                end_ms: 2_000,
            }])
        }
    }

    impl SttEngine for HearsAgain {
        fn id(&self) -> &'static str {
            "hears-again"
        }
        fn caps(&self) -> EngineCaps {
            EngineCaps {
                streaming: true,
                owns_segmentation: true,
                concurrent_streams: true,
                ..EngineCaps::batch()
            }
        }
        fn stream(&self, _ctx: &SttContext) -> macalla_core::Result<Box<dyn SttStream>> {
            self.streams.fetch_add(1, Ordering::SeqCst);
            Ok(Box::new(HearsAgainStream(self.clone())))
        }
        fn transcribe(
            &self,
            _audio: &AudioSegment,
            _ctx: &SttContext,
        ) -> macalla_core::Result<Transcript> {
            unreachable!("the pass streams to an engine that segments for itself")
        }
    }

    /// A live meeting finished with its sound, as the app finishes one: its
    /// id in the library, and the folder its sound waits in for the pass.
    fn finished_with_sound(meetings: &Meetings, root: &Path) -> (i64, PathBuf) {
        let (_, outcome) = live_with_sound(meetings, root, live_meeting::Ending::stop, |_| {});
        outcome.unwrap();
        let id = meetings.current().and_then(|c| c.library_id).unwrap();
        (id, meetings.take_pass_due().expect("a pass is due"))
    }

    /// One pass job, as the app runs one: of `only`, after a Finish, or of
    /// every recording waiting, at a launch.
    fn pass(
        meetings: &Meetings,
        only: Option<&Path>,
        lend: &dyn Fn() -> Option<MeetingTools>,
    ) -> PassesRun {
        let (job, stop) = meetings.begin_pass().unwrap();
        let run = meetings.run_passes(job, only, lend, &holds, &stop);
        meetings.end(job, None);
        run
    }

    /// Tells every turn of the call apart as one voice.
    #[derive(Clone)]
    struct OneVoice;

    struct OneVoiceStream {
        fed: u64,
    }

    impl OneVoiceStream {
        fn snapshot(&self) -> macalla_core::speakers::Separation {
            macalla_core::speakers::Separation {
                turns: vec![macalla_core::speakers::SpeakerTurn {
                    slot: 0,
                    start_ms: 0,
                    end_ms: 600_000,
                }],
                processed_ms: self.fed * 1_000 / 16_000,
            }
        }
    }

    impl macalla_core::speakers::SeparatorStream for OneVoiceStream {
        fn feed(
            &mut self,
            samples: &[f32],
        ) -> macalla_core::Result<macalla_core::speakers::Separation> {
            self.fed += samples.len() as u64;
            Ok(self.snapshot())
        }
        fn finish(self: Box<Self>) -> macalla_core::Result<macalla_core::speakers::Separation> {
            Ok(self.snapshot())
        }
    }

    impl macalla_core::speakers::SpeakerSeparator for OneVoice {
        fn id(&self) -> &'static str {
            "one-voice"
        }
        fn max_speakers(&self) -> u8 {
            2
        }
        fn stream(&self) -> macalla_core::Result<Box<dyn macalla_core::speakers::SeparatorStream>> {
            Ok(Box::new(OneVoiceStream { fed: 0 }))
        }
    }

    /// A separator that runs and places no turn: it hears no voice.
    #[derive(Clone)]
    struct PlacesNone;

    struct PlacesNoneStream;

    impl macalla_core::speakers::SeparatorStream for PlacesNoneStream {
        fn feed(
            &mut self,
            _samples: &[f32],
        ) -> macalla_core::Result<macalla_core::speakers::Separation> {
            Ok(macalla_core::speakers::Separation::default())
        }
        fn finish(self: Box<Self>) -> macalla_core::Result<macalla_core::speakers::Separation> {
            Ok(macalla_core::speakers::Separation::default())
        }
    }

    impl macalla_core::speakers::SpeakerSeparator for PlacesNone {
        fn id(&self) -> &'static str {
            "places-none"
        }
        fn max_speakers(&self) -> u8 {
            2
        }
        fn stream(&self) -> macalla_core::Result<Box<dyn macalla_core::speakers::SeparatorStream>> {
            Ok(Box::new(PlacesNoneStream))
        }
    }

    /// A separator that opens, then fails on its first feed.
    #[derive(Clone)]
    struct BreaksOnTheWay;

    struct BreaksOnTheWayStream;

    impl macalla_core::speakers::SeparatorStream for BreaksOnTheWayStream {
        fn feed(
            &mut self,
            _samples: &[f32],
        ) -> macalla_core::Result<macalla_core::speakers::Separation> {
            Err(macalla_core::Error::Unsupported {
                engine: "breaks-on-the-way",
                what: "separating",
            })
        }
        fn finish(self: Box<Self>) -> macalla_core::Result<macalla_core::speakers::Separation> {
            Err(macalla_core::Error::Unsupported {
                engine: "breaks-on-the-way",
                what: "separating",
            })
        }
    }

    impl macalla_core::speakers::SpeakerSeparator for BreaksOnTheWay {
        fn id(&self) -> &'static str {
            "breaks-on-the-way"
        }
        fn max_speakers(&self) -> u8 {
            2
        }
        fn stream(&self) -> macalla_core::Result<Box<dyn macalla_core::speakers::SeparatorStream>> {
            Ok(Box::new(BreaksOnTheWayStream))
        }
    }

    /// A separator that never opens.
    #[derive(Clone)]
    struct NoVoices;

    impl macalla_core::speakers::SpeakerSeparator for NoVoices {
        fn id(&self) -> &'static str {
            "no-voices"
        }
        fn max_speakers(&self) -> u8 {
            2
        }
        fn stream(&self) -> macalla_core::Result<Box<dyn macalla_core::speakers::SeparatorStream>> {
            Err(macalla_core::Error::Unsupported {
                engine: "no-voices",
                what: "a stream",
            })
        }
    }

    /// `lend`'s tools, telling voices apart with `separator`.
    fn separating(
        lend: impl Fn() -> Option<MeetingTools>,
        separator: impl macalla_core::speakers::SpeakerSeparator + Clone + 'static,
    ) -> impl Fn() -> Option<MeetingTools> {
        move || lend().map(|tools| tools.with_separator(Arc::new(separator.clone())))
    }

    /// A live meeting of both streams on `meetings`, keeping its sound, run
    /// on `lend`'s tools to its end and finished as the app finishes one:
    /// its id in the library, and the folder its sound waits in for the pass.
    fn finished_call_with_sound(
        meetings: &Meetings,
        lend: &dyn Fn() -> Option<MeetingTools>,
    ) -> (i64, PathBuf) {
        let (job, ending) = meetings.begin_live().unwrap();
        let stop = {
            let ending = Arc::clone(&ending);
            move || ending.stop()
        };
        let mut open = opening(
            Canned::new(2, After::Quiet),
            Ok(Canned::new(2, After::Quiet).then(stop)),
        );
        let outcome = run_live(
            job,
            lend,
            &mut open,
            &holds,
            &mut |committed, others| meetings.live_ready(job, committed, others),
            &mut |_| {},
            &ending,
        );
        meetings.finish(job, outcome.clone(), |_| {});
        outcome.unwrap();
        let id = meetings.current().and_then(|c| c.library_id).unwrap();
        (id, meetings.take_pass_due().expect("a pass is due"))
    }

    /// The meeting the Files page holds, as the page reads it.
    fn voices_lost_said(meetings: &Meetings) -> serde_json::Value {
        serde_json::to_value(meetings.current().unwrap()).unwrap()["voices_lost"].clone()
    }

    #[test]
    fn a_live_meeting_whose_separator_fails_says_so_when_it_ends() {
        let (meetings, library) = with_library();
        meetings.use_recordings(temp_dir("live-separator-fails"));

        let (id, _) = finished_call_with_sound(&meetings, &separating(lent, NoVoices));

        let current = meetings.current().unwrap();
        assert!(
            current.voices.iter().all(Option::is_none),
            "{:?}",
            current.voices
        );
        assert_eq!(current.voices_lost, Some(VoicesLost::Failed));
        assert_eq!(
            voices_lost_said(&meetings),
            "Macalla could not tell the voices apart in this meeting. All the words are here."
        );
        assert_eq!(
            library.meeting(id).unwrap().unwrap().voices_lost,
            Some(VoicesLost::Failed),
            "kept with the meeting"
        );
    }

    #[test]
    fn a_finished_live_meeting_keeps_the_speaker_labels_notice() {
        let (meetings, library) = with_library();
        let (job, _) = meetings.begin().unwrap();
        let mut view = live_view(job, voiced_live_meeting());
        view.voices_lost = Some(VoicesLost::SlowToFinish);

        meetings.finish(job, Ok(view), |_| {});

        let id = meetings.current().unwrap().library_id.unwrap();
        assert_eq!(
            library.meeting(id).unwrap().unwrap().voices_lost,
            Some(VoicesLost::SlowToFinish)
        );
        assert_eq!(
            voices_lost_said(&meetings),
            "Macalla could not tell the voices apart in this meeting, because this computer could \
             not keep up. Everyone on the call shows as Others."
        );
    }

    #[test]
    fn a_meeting_whose_voices_were_told_apart_says_nothing_of_them() {
        let (meetings, library) = with_library();
        meetings.use_recordings(temp_dir("live-separator-works"));

        let (id, _) = finished_call_with_sound(&meetings, &separating(lent, OneVoice));

        let kept = library.meeting(id).unwrap().unwrap();
        assert!(kept.voices.contains(&Some(1)), "{:?}", kept.voices);
        assert_eq!(kept.voices_lost, None);
        assert_eq!(voices_lost_said(&meetings), serde_json::Value::Null);
    }

    #[test]
    fn a_pass_whose_separator_fails_keeps_the_live_voices() {
        let root = temp_dir("pass-separator-fails");
        let (meetings, library) = with_library();
        meetings.use_recordings(root.clone());
        let (id, dir) = finished_call_with_sound(&meetings, &separating(lent, OneVoice));
        let live = library.meeting(id).unwrap().unwrap();
        assert!(live.voices.contains(&Some(1)), "{:?}", live.voices);
        let again = HearsAgain::new("we ship on monday");

        let run = pass(
            &meetings,
            Some(&dir),
            &separating(again.lend(), BreaksOnTheWay),
        );

        let kept = library.meeting(id).unwrap().unwrap();
        assert_eq!(
            (&kept.turns, &kept.voices),
            (&live.turns, &live.voices),
            "the live turns and their voices stand"
        );
        assert_eq!(kept.voices_lost, None, "the live voices are all there");
        assert!(run.changed.is_empty(), "{:?}", run.changed);
        assert_eq!(
            recording::awaiting_pass(&root).len(),
            1,
            "the sound stays for a later try"
        );
        assert!(meetings.pass_failed(id).is_some(), "said as a failed pass");
        assert_eq!(meetings.current().unwrap().voices, live.voices);
    }

    /// A pass waiting to try again because only its separator failed says
    /// so, with or without the meeting's voices and with recordings kept or
    /// not; a later run that fails some other way says the pass failed.
    #[test]
    fn a_pass_waiting_to_retry_after_its_separator_failed_says_so_until_a_run_fails_otherwise() {
        use crate::meeting_words::{
            PASS_FAILED, PASS_SEPARATOR_FAILED, PASS_SEPARATOR_FAILED_KEPT,
        };
        for (voices, keep) in [(true, false), (false, false), (true, true), (false, true)] {
            let root = temp_dir("pass-separator-says");
            let (meetings, _library) = with_library();
            meetings.use_recordings(root.clone());
            meetings.set_keep_recordings(Some(keep));
            let (id, dir) = if voices {
                finished_call_with_sound(&meetings, &separating(lent, OneVoice))
            } else {
                finished_call_with_sound(&meetings, &separating(lent, NoVoices))
            };
            let again = HearsAgain::new("we ship on monday");
            pass(
                &meetings,
                Some(&dir),
                &separating(again.lend(), BreaksOnTheWay),
            );
            let shown = meetings
                .pass_failed(id)
                .expect("said on the meeting's page");
            let expected = if keep {
                PASS_SEPARATOR_FAILED_KEPT
            } else {
                PASS_SEPARATOR_FAILED
            };
            assert_eq!(shown.sentence, expected, "voices {voices}, keep {keep}");
            assert!(shown.failed, "still a problem");
            assert_eq!(shown.deletes_on_ms.is_none(), keep);

            if !keep {
                let failing = HearsAgain::new("x").failing();
                pass(&meetings, None, &separating(failing.lend(), OneVoice));
                assert_eq!(failing.streams(), 1, "run again");
                let shown = meetings.pass_failed(id).expect("still waiting");
                assert_eq!(shown.sentence, PASS_FAILED, "voices {voices}");
            }
        }
    }

    #[test]
    fn a_pass_whose_separator_failed_is_tried_again_at_a_later_launch() {
        let root = temp_dir("pass-separator-retried");
        let (meetings, library) = with_library();
        meetings.use_recordings(root.clone());
        let (id, dir) = finished_call_with_sound(&meetings, &separating(lent, OneVoice));
        let again = HearsAgain::new("we ship on monday");
        pass(
            &meetings,
            Some(&dir),
            &separating(again.lend(), BreaksOnTheWay),
        );

        let run = pass(&meetings, None, &separating(again.lend(), OneVoice));

        // No notice is kept at any point: a meeting with live voices has none
        // to keep, and the failed run left it as it was.
        let kept = library.meeting(id).unwrap().unwrap();
        assert!(
            kept.turns.iter().all(|t| t.text.contains("monday")),
            "{:?}",
            kept.turns
        );
        assert!(kept.voices.contains(&Some(1)), "{:?}", kept.voices);
        assert_eq!(kept.voices_lost, None);
        assert_eq!(run.changed, [id]);
        assert!(recordings_in(&root).is_empty(), "its pass is done");
        assert_eq!(meetings.pass_failed(id), None);
    }

    #[test]
    fn a_correction_made_while_a_separator_failed_pass_waits_stands_and_the_sound_goes() {
        let root = temp_dir("pass-separator-edited");
        let (meetings, library) = with_library();
        meetings.use_recordings(root.clone());
        let (id, dir) = finished_call_with_sound(&meetings, &separating(lent, OneVoice));
        let again = HearsAgain::new("we ship on monday");
        pass(
            &meetings,
            Some(&dir),
            &separating(again.lend(), BreaksOnTheWay),
        );
        library.set_turn_text(id, 0, "We ship on Tuesday.");
        let edited = library.meeting(id).unwrap().unwrap();
        let heard_before = again.streams();

        let run = pass(&meetings, None, &separating(again.lend(), OneVoice));

        let kept = library.meeting(id).unwrap().unwrap();
        assert_eq!(
            (&kept.turns, &kept.voices),
            (&edited.turns, &edited.voices),
            "the person's words stand"
        );
        assert!(run.changed.is_empty(), "{:?}", run.changed);
        assert_eq!(again.streams(), heard_before, "not heard again");
        assert!(recordings_in(&root).is_empty(), "its pass is done");
    }

    #[test]
    fn a_pass_whose_separator_keeps_failing_keeps_the_live_meeting_and_its_sound_goes_after_the_last_run(
    ) {
        let root = temp_dir("pass-separator-gives-up");
        let (meetings, library) = with_library();
        meetings.use_recordings(root.clone());
        let (id, dir) = finished_call_with_sound(&meetings, &separating(lent, OneVoice));
        let live = library.meeting(id).unwrap().unwrap();
        let again = HearsAgain::new("we ship on monday");
        let failing = separating(again.lend(), BreaksOnTheWay);

        pass(&meetings, Some(&dir), &failing);
        pass(&meetings, None, &failing);
        pass(&meetings, None, &failing);
        assert_eq!(
            recording::awaiting_pass(&root).len(),
            1,
            "waits for its last run"
        );
        pass(&meetings, None, &failing);

        assert_eq!(
            again.streams(),
            8,
            "two streams at Finish, then at three launches"
        );
        assert!(
            recordings_in(&root).is_empty(),
            "the sound goes now, not in a week"
        );
        assert_eq!(
            library.meeting(id).unwrap().unwrap(),
            live,
            "the live words and voices stand"
        );
    }

    #[test]
    fn a_pass_without_a_separator_keeps_the_live_voices() {
        let root = temp_dir("pass-no-separator");
        let (meetings, library) = with_library();
        meetings.use_recordings(root.clone());
        let (id, dir) = finished_call_with_sound(&meetings, &separating(lent, OneVoice));
        let live = library.meeting(id).unwrap().unwrap();
        assert!(live.voices.contains(&Some(1)), "{:?}", live.voices);
        let again = HearsAgain::new("we ship on monday");

        // The model went between the Finish and the pass: none to tell
        // the voices apart.
        let run = pass(&meetings, Some(&dir), &again.lend());

        let kept = library.meeting(id).unwrap().unwrap();
        assert_eq!(
            (&kept.turns, &kept.voices),
            (&live.turns, &live.voices),
            "the live turns and their voices stand"
        );
        assert_eq!(kept.voices_lost, live.voices_lost, "as it was");
        assert!(run.changed.is_empty(), "{:?}", run.changed);
        assert!(recordings_in(&root).is_empty(), "its pass is done");
    }

    #[test]
    fn a_pass_that_places_no_voice_keeps_the_live_voices() {
        let root = temp_dir("pass-places-none");
        let (meetings, library) = with_library();
        meetings.use_recordings(root.clone());
        let (id, dir) = finished_call_with_sound(&meetings, &separating(lent, OneVoice));
        let live = library.meeting(id).unwrap().unwrap();
        assert!(live.voices.contains(&Some(1)), "{:?}", live.voices);
        let again = HearsAgain::new("we ship on monday");

        let run = pass(&meetings, Some(&dir), &separating(again.lend(), PlacesNone));

        let kept = library.meeting(id).unwrap().unwrap();
        assert_eq!(
            (&kept.turns, &kept.voices),
            (&live.turns, &live.voices),
            "the live turns and their voices stand"
        );
        assert_eq!(kept.voices_lost, live.voices_lost, "as it was");
        assert!(run.changed.is_empty(), "{:?}", run.changed);
    }

    /// The first failed run of the one recording waiting under `root`,
    /// moved a week back: its week is up.
    fn a_week_since_the_first_failed_run(root: &Path) {
        let manifest = recording::awaiting_pass(root)[0].dir().join("meeting.json");
        let mut read: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&manifest).unwrap()).unwrap();
        read["first_failed_ms"] = (unix_ms() - 7 * 24 * 60 * 60 * 1_000 - 1).into();
        std::fs::write(&manifest, read.to_string()).unwrap();
    }

    #[test]
    fn a_pass_whose_separator_fails_on_a_meeting_without_voices_takes_its_words_and_keeps_its_sound(
    ) {
        let root = temp_dir("pass-separator-fails-no-voices");
        let (meetings, library) = with_library();
        meetings.use_recordings(root.clone());
        let (id, dir) = finished_call_with_sound(&meetings, &separating(lent, NoVoices));
        let again = HearsAgain::new("we ship on monday");

        let run = pass(
            &meetings,
            Some(&dir),
            &separating(again.lend(), BreaksOnTheWay),
        );

        let kept = library.meeting(id).unwrap().unwrap();
        assert!(
            kept.turns.iter().all(|t| t.text.contains("monday")),
            "{:?}",
            kept.turns
        );
        assert_eq!(kept.voices_lost, Some(VoicesLost::Failed));
        assert_eq!(run.changed, [id]);
        let waiting = recording::awaiting_pass(&root);
        assert_eq!(waiting.len(), 1, "the sound stays for a later try");
        assert!(waiting[0].pass_words_kept());
        assert_eq!(
            waiting[0].baseline(),
            Some(macalla_core::meetings::transcript_mark(&kept)),
            "waits under the meeting's mark now"
        );
        assert!(meetings.pass_failed(id).is_some(), "said as a failed pass");
    }

    #[test]
    fn a_retry_that_tells_the_voices_apart_takes_the_place_of_a_meeting_without_voices() {
        let root = temp_dir("pass-separator-retried-no-voices");
        let (meetings, library) = with_library();
        meetings.use_recordings(root.clone());
        let (id, dir) = finished_call_with_sound(&meetings, &separating(lent, NoVoices));
        let again = HearsAgain::new("we ship on monday");
        pass(
            &meetings,
            Some(&dir),
            &separating(again.lend(), BreaksOnTheWay),
        );

        let run = pass(&meetings, None, &separating(again.lend(), OneVoice));

        let kept = library.meeting(id).unwrap().unwrap();
        assert!(
            kept.turns.iter().all(|t| t.text.contains("monday")),
            "{:?}",
            kept.turns
        );
        assert!(kept.voices.contains(&Some(1)), "{:?}", kept.voices);
        assert_eq!(kept.voices_lost, None, "told apart now");
        assert_eq!(run.changed, [id]);
        assert!(recordings_in(&root).is_empty(), "its pass is done");
    }

    #[test]
    fn later_failed_runs_on_a_meeting_without_voices_write_nothing_and_the_last_lets_the_sound_go()
    {
        let root = temp_dir("pass-separator-last-run");
        let (meetings, library) = with_library();
        meetings.use_recordings(root.clone());
        let (id, dir) = finished_call_with_sound(&meetings, &lent);
        let again = HearsAgain::new("we ship on monday");
        let failing = separating(again.lend(), BreaksOnTheWay);
        pass(&meetings, Some(&dir), &failing);
        let after = library.meeting(id).unwrap().unwrap();
        assert_eq!(after.voices_lost, Some(VoicesLost::Failed));

        for _launch in 0..2 {
            let run = pass(&meetings, None, &failing);
            assert!(run.changed.is_empty(), "{:?}", run.changed);
        }
        assert_eq!(
            library.meeting(id).unwrap().unwrap(),
            after,
            "nothing more written"
        );
        assert_eq!(recording::awaiting_pass(&root).len(), 1);
        let run = pass(&meetings, None, &failing);

        assert_eq!(
            again.streams(),
            8,
            "two streams at Finish, then at three launches"
        );
        assert!(run.changed.is_empty(), "{:?}", run.changed);
        assert_eq!(library.meeting(id).unwrap().unwrap(), after);
        assert!(
            recordings_in(&root).is_empty(),
            "the sound goes after the last run"
        );
        assert_eq!(meetings.pass_failed(id), None);
    }

    #[test]
    fn with_recordings_kept_a_meeting_without_voices_whose_separator_keeps_failing_is_stored() {
        let root = temp_dir("keep-separator-last-run");
        let (meetings, _library) = with_library();
        meetings.use_recordings(root.clone());
        meetings.set_keep_recordings(Some(true));
        let (_id, dir) = finished_call_with_sound(&meetings, &lent);
        let again = HearsAgain::new("we ship on monday");
        let failing = separating(again.lend(), BreaksOnTheWay);

        pass(&meetings, Some(&dir), &failing);
        for _launch in 0..3 {
            pass(&meetings, None, &failing);
        }

        assert!(
            recording::awaiting_pass(&root).is_empty(),
            "not still waiting"
        );
        assert_eq!(recording::stored(&root).len(), 1, "kept with its meeting");
    }

    #[test]
    fn a_week_up_before_the_last_run_lets_the_sound_go_and_the_words_stand() {
        let root = temp_dir("pass-separator-week-up");
        let (meetings, library) = with_library();
        meetings.use_recordings(root.clone());
        let (id, dir) = finished_call_with_sound(&meetings, &separating(lent, NoVoices));
        let again = HearsAgain::new("we ship on monday");
        pass(
            &meetings,
            Some(&dir),
            &separating(again.lend(), BreaksOnTheWay),
        );
        let after = library.meeting(id).unwrap().unwrap();
        a_week_since_the_first_failed_run(&root);

        assert_eq!(meetings.expire_pass_audio(), 1);

        assert!(recordings_in(&root).is_empty(), "the sound goes");
        assert_eq!(
            library.meeting(id).unwrap().unwrap(),
            after,
            "nothing heard at expiry: the words and notice stand"
        );
    }

    #[test]
    fn a_correction_between_failed_runs_on_a_meeting_without_voices_stands() {
        let root = temp_dir("pass-separator-edited-no-voices");
        let (meetings, library) = with_library();
        meetings.use_recordings(root.clone());
        let (id, dir) = finished_call_with_sound(&meetings, &lent);
        let again = HearsAgain::new("we ship on monday");
        pass(
            &meetings,
            Some(&dir),
            &separating(again.lend(), BreaksOnTheWay),
        );
        library.set_turn_text(id, 0, "We ship on Tuesday.");
        let edited = library.meeting(id).unwrap().unwrap();

        let run = pass(&meetings, None, &separating(again.lend(), OneVoice));

        assert_eq!(
            library.meeting(id).unwrap().unwrap(),
            edited,
            "the person's words stand"
        );
        assert!(run.changed.is_empty(), "{:?}", run.changed);
        assert!(recordings_in(&root).is_empty(), "its pass is done");
    }

    #[test]
    fn a_meeting_without_voices_trashed_and_restored_between_failed_runs_is_untouched_and_retried()
    {
        let root = temp_dir("keep-separator-trashed");
        let (meetings, library) = with_library();
        meetings.use_recordings(root.clone());
        meetings.set_keep_recordings(Some(true));
        let (id, dir) = finished_call_with_sound(&meetings, &lent);
        let again = HearsAgain::new("we ship on monday");
        let failing = separating(again.lend(), BreaksOnTheWay);
        pass(&meetings, Some(&dir), &failing);
        let after = library.meeting(id).unwrap().unwrap();
        library.store_for_test(|store| store.delete(id, 5)).unwrap();
        let heard_before = again.streams();

        pass(&meetings, None, &failing);
        assert_eq!(
            again.streams(),
            heard_before,
            "not heard while in the Trash"
        );
        assert!(library.store_for_test(|store| store.restore(id)).unwrap());
        assert_eq!(library.meeting(id).unwrap().unwrap(), after, "untouched");
        assert_eq!(recording::awaiting_pass(&root)[0].attempts(), 1);

        let run = pass(&meetings, None, &separating(again.lend(), OneVoice));

        let kept = library.meeting(id).unwrap().unwrap();
        assert!(kept.voices.contains(&Some(1)), "{:?}", kept.voices);
        assert_eq!(kept.voices_lost, None);
        assert_eq!(run.changed, [id]);
    }

    #[test]
    fn with_recordings_kept_a_meeting_trashed_during_a_failed_run_waits_uncounted() {
        let root = temp_dir("keep-separator-trashed-during");
        let (meetings, library) = with_library();
        meetings.use_recordings(root.clone());
        meetings.set_keep_recordings(Some(true));
        let (id, dir) = finished_call_with_sound(&meetings, &lent);
        let again = HearsAgain::new("we ship on monday");
        pass(
            &meetings,
            Some(&dir),
            &separating(again.lend(), BreaksOnTheWay),
        );
        let trasher = library.clone();
        let trashing = HearsAgain::new("we ship on monday").at_first_push(move || {
            trasher.store_for_test(|store| store.delete(id, 5)).unwrap();
        });

        pass(
            &meetings,
            None,
            &separating(trashing.lend(), BreaksOnTheWay),
        );

        assert!(trashing.streams() > 0, "it ran");
        assert!(
            recording::stored(&root).is_empty(),
            "not kept as a pass done"
        );
        let waiting = recording::awaiting_pass(&root);
        assert_eq!(waiting.len(), 1);
        assert_eq!(waiting[0].attempts(), 1, "that run put off, not failed");
        assert!(
            waiting[0].separator_failed(),
            "the first run's separator failure still stands"
        );
        assert_eq!(
            meetings.pass_failed(id).map(|shown| shown.sentence),
            Some(crate::meeting_words::PASS_SEPARATOR_FAILED_KEPT),
            "it still says the voices will be tried again"
        );
    }

    #[test]
    fn a_pass_whose_separator_cannot_open_is_heard_once_and_takes_its_words() {
        let root = temp_dir("pass-separator-cannot-open");
        let (meetings, library) = with_library();
        meetings.use_recordings(root.clone());
        let (id, dir) = finished_call_with_sound(&meetings, &lent);
        let again = HearsAgain::new("we ship on monday");

        let run = pass(&meetings, Some(&dir), &separating(again.lend(), NoVoices));

        assert_eq!(again.streams(), 2, "one run: trying again will not mend it");
        let kept = library.meeting(id).unwrap().unwrap();
        assert!(
            kept.turns.iter().all(|t| t.text.contains("monday")),
            "{:?}",
            kept.turns
        );
        assert_eq!(kept.voices_lost, Some(VoicesLost::Failed));
        assert_eq!(run.changed, [id]);
        assert!(recordings_in(&root).is_empty(), "the sound goes");
    }

    #[test]
    fn a_pass_whose_separator_cannot_open_lets_the_sound_go_and_the_live_voices_stand() {
        let root = temp_dir("pass-separator-cannot-open-voices");
        let (meetings, library) = with_library();
        meetings.use_recordings(root.clone());
        let (id, dir) = finished_call_with_sound(&meetings, &separating(lent, OneVoice));
        let live = library.meeting(id).unwrap().unwrap();
        let again = HearsAgain::new("we ship on monday");

        let run = pass(&meetings, Some(&dir), &separating(again.lend(), NoVoices));

        assert_eq!(library.meeting(id).unwrap().unwrap(), live);
        assert!(run.changed.is_empty(), "{:?}", run.changed);
        assert!(recordings_in(&root).is_empty(), "the sound goes");
    }

    #[test]
    fn a_pass_that_brings_voices_back_clears_the_notice() {
        let root = temp_dir("pass-voices-back");
        let (meetings, library) = with_library();
        meetings.use_recordings(root.clone());
        let (id, dir) = finished_call_with_sound(&meetings, &separating(lent, NoVoices));
        assert_eq!(
            library.meeting(id).unwrap().unwrap().voices_lost,
            Some(VoicesLost::Failed)
        );
        let again = HearsAgain::new("we ship on monday");

        let run = pass(&meetings, Some(&dir), &separating(again.lend(), OneVoice));

        let kept = library.meeting(id).unwrap().unwrap();
        assert!(kept.voices.contains(&Some(1)), "{:?}", kept.voices);
        assert_eq!(kept.voices_lost, None);
        assert_eq!(run.changed, [id]);
        assert_eq!(meetings.current().unwrap().voices_lost, None);
        assert_eq!(voices_lost_said(&meetings), serde_json::Value::Null);
    }

    #[test]
    fn the_pass_replaces_the_live_turns_and_lets_the_sound_go() {
        let root = temp_dir("pass-applied");
        let (meetings, library) = with_library();
        meetings.use_recordings(root.clone());
        let (id, dir) = finished_with_sound(&meetings, &root);
        let live = library.meeting(id).unwrap().unwrap();
        assert!(live.turns[0].text.contains("friday"), "{:?}", live.turns);
        let again = HearsAgain::new("we ship on monday");

        let run = pass(&meetings, Some(&dir), &again.lend());

        let kept = library.meeting(id).unwrap().unwrap();
        assert_eq!(kept.turns.len(), 1);
        assert!(kept.turns[0].text.contains("monday"), "{:?}", kept.turns);
        assert_eq!(
            (kept.started_ms, kept.ended_ms, &kept.notes),
            (live.started_ms, live.ended_ms, &live.notes),
            "only the turns change"
        );
        assert_eq!(run.changed, [id]);
        assert!(
            recordings_in(&root).is_empty(),
            "{:?}",
            recordings_in(&root)
        );
        let current = meetings.current().unwrap();
        assert!(
            current.turns[0].text.contains("monday"),
            "the Files page too"
        );
        assert_eq!(run.current, Some(current));
    }

    #[test]
    fn an_edit_made_while_the_pass_ran_keeps_the_persons_words_and_lets_the_sound_go() {
        let root = temp_dir("pass-edited-during");
        let (meetings, library) = with_library();
        meetings.use_recordings(root.clone());
        let (id, dir) = finished_with_sound(&meetings, &root);
        let editor = meetings.clone();
        let job = meetings.current().unwrap().job;
        let again = HearsAgain::new("we ship on monday").at_first_push(move || {
            editor.edit_turn(job, 0, "We ship on Thursday.").unwrap();
        });

        let run = pass(&meetings, Some(&dir), &again.lend());

        assert_eq!(again.streams(), 1, "it ran");
        let kept = library.meeting(id).unwrap().unwrap();
        assert_eq!(kept.turns[0].text, "We ship on Thursday.");
        assert_eq!(
            meetings.current().unwrap().turns[0].text,
            "We ship on Thursday."
        );
        assert!(run.changed.is_empty());
        assert!(recordings_in(&root).is_empty(), "the pass is done");
    }

    #[test]
    fn an_edit_made_before_a_later_launchs_pass_keeps_the_persons_words_unheard() {
        let root = temp_dir("pass-edited-before");
        let (meetings, library) = with_library();
        meetings.use_recordings(root.clone());
        let (id, _dir) = finished_with_sound(&meetings, &root);
        library.set_turn_text(id, 0, "We ship on Thursday.");
        let again = HearsAgain::new("we ship on monday");

        pass(&meetings, None, &again.lend());

        assert_eq!(again.streams(), 0, "nothing to hear for");
        let kept = library.meeting(id).unwrap().unwrap();
        assert_eq!(kept.turns[0].text, "We ship on Thursday.");
        assert!(recordings_in(&root).is_empty());
    }

    #[test]
    fn a_pass_stopped_part_way_leaves_the_saved_transcript_byte_for_byte() {
        let root = temp_dir("pass-stopped");
        let (meetings, library) = with_library();
        meetings.use_recordings(root.clone());
        let (id, dir) = finished_with_sound(&meetings, &root);
        let before = library.meeting(id).unwrap().unwrap();
        let stopper = meetings.clone();
        let again = HearsAgain::new("we ship on monday").at_first_push(move || stopper.stop());

        let run = pass(&meetings, Some(&dir), &again.lend());

        assert_eq!(again.streams(), 1, "stopped part-way, not before it began");
        let after = library.meeting(id).unwrap().unwrap();
        assert_eq!(
            format!("{after:?}").as_bytes(),
            format!("{before:?}").as_bytes()
        );
        assert_eq!(
            macalla_core::vtt::write(&after.turns).as_bytes(),
            macalla_core::vtt::write(&before.turns).as_bytes()
        );
        assert!(run.changed.is_empty() && run.current.is_none());
        let waiting = recording::awaiting_pass(&root);
        assert_eq!(waiting.len(), 1, "the sound waits for the next launch");
        assert_eq!(waiting[0].attempts(), 0, "put off, not failed");
    }

    #[test]
    fn a_failed_pass_keeps_the_sound_and_runs_again_at_the_next_three_launches_only() {
        let root = temp_dir("pass-failed");
        let (meetings, library) = with_library();
        meetings.use_recordings(root.clone());
        let (id, dir) = finished_with_sound(&meetings, &root);
        let before = library.meeting(id).unwrap().unwrap();
        let failing = HearsAgain::new("we ship on monday").failing();

        pass(&meetings, Some(&dir), &failing.lend());
        for _launch in 0..3 {
            pass(&meetings, None, &failing.lend());
        }
        assert_eq!(failing.streams(), 4, "at Finish, then three launches");
        pass(&meetings, None, &failing.lend());
        assert_eq!(failing.streams(), 4, "not at a fourth");

        assert_eq!(library.meeting(id).unwrap().unwrap(), before);
        let waiting = recording::awaiting_pass(&root);
        assert_eq!(waiting.len(), 1, "the sound stays");
        let first = waiting[0].first_failed_ms().unwrap();
        let since = waiting[0].waiting_since_ms().expect("written at Finish");
        assert!(since <= first, "it waited before its first run");
        let shown = meetings
            .pass_failed(id)
            .expect("said on the meeting's page");
        assert_eq!(
            shown.deletes_on_ms,
            Some(macalla_core::meetings::pass_audio_expiry_ms(since))
        );
        assert_eq!(shown.deletes_on_ms, Some(since + 7 * 24 * 60 * 60 * 1_000));
        assert_eq!(shown.sentence, crate::meeting_words::PASS_FAILED);
        assert!(shown.failed, "shown as a problem");
        assert_eq!(shown.delete, crate::meeting_words::DELETE_PASS_RECORDING);
    }

    #[test]
    fn a_failed_passes_sound_goes_a_week_after_its_first_failure() {
        let root = temp_dir("pass-week");
        let (meetings, library) = with_library();
        meetings.use_recordings(root.clone());
        let (id, _dir) = finished_with_sound(&meetings, &root);
        let before = library.meeting(id).unwrap().unwrap();
        recording::awaiting_pass(&root)
            .remove(0)
            .begin_attempt(unix_ms() - 7 * 24 * 60 * 60 * 1_000 - 1)
            .unwrap();
        let again = HearsAgain::new("we ship on monday");

        pass(&meetings, None, &again.lend());

        assert_eq!(again.streams(), 0);
        assert!(recordings_in(&root).is_empty());
        assert_eq!(library.meeting(id).unwrap().unwrap(), before);
        assert_eq!(meetings.pass_failed(id), None);
    }

    #[test]
    fn a_failed_passes_sound_can_be_deleted_now_and_only_its_own() {
        let root = temp_dir("pass-delete-now");
        let (meetings, library) = with_library();
        meetings.use_recordings(root.clone());
        let (id, dir) = finished_with_sound(&meetings, &root);
        assert_eq!(meetings.pass_failed(id), None, "nothing failed yet");
        pass(
            &meetings,
            Some(&dir),
            &HearsAgain::new("x").failing().lend(),
        );
        assert!(meetings.pass_failed(id).is_some());

        assert!(!meetings.delete_pass_recording(id + 1), "no such meeting's");
        assert_eq!(recordings_in(&root).len(), 1);
        assert!(meetings.delete_pass_recording(id));

        assert!(recordings_in(&root).is_empty());
        assert_eq!(meetings.pass_failed(id), None);
        assert!(library.meeting(id).unwrap().is_some(), "the meeting stays");
    }

    #[test]
    fn a_summary_asked_for_during_a_pass_is_refused_and_the_pass_runs_on() {
        let root = temp_dir("pass-summary-refused");
        let (meetings, library) = with_library();
        meetings.use_recordings(root.clone());
        let (id, dir) = finished_with_sound(&meetings, &root);
        let again = HearsAgain::new("we ship on monday");
        let (job, stop) = meetings.begin_pass().unwrap();

        let on_page = meetings.begin_summary().map(|_| ()).unwrap_err();
        let in_library = meetings.begin_library_summary(id).map(|_| ()).unwrap_err();

        let busy = CommandError::from(crate::meeting_words::PASS_BUSY);
        assert_eq!(on_page, busy);
        assert_eq!(in_library, busy);
        assert!(!stop.load(Ordering::SeqCst), "the pass was not put off");
        let run = meetings.run_passes(job, Some(&dir), &again.lend(), &holds, &stop);
        meetings.end(job, None);
        assert_eq!(run.changed, vec![id], "{run:?}");
        let kept = library.meeting(id).unwrap().unwrap();
        assert!(kept.turns[0].text.contains("monday"), "{:?}", kept.turns);
    }

    #[test]
    fn other_work_waits_for_a_pass_and_a_live_meeting_puts_it_off() {
        let (meetings, _library) = with_library();
        let (pass_job, stop) = meetings.begin_pass().unwrap();
        let refused = meetings.begin().map(|_| ()).unwrap_err();
        assert_eq!(refused, CommandError::from(crate::meeting_words::PASS_BUSY));
        assert!(meetings.refuse_if_busy().is_err());

        let (live_job, _) = meetings.begin_live().unwrap();

        assert!(stop.load(Ordering::SeqCst), "the pass was told to stop");
        assert_ne!(live_job, pass_job);
    }

    #[test]
    fn a_recordings_week_runs_out_during_another_meetings_pass_too() {
        let root = temp_dir("pass-week-other");
        let (meetings, library) = with_library();
        meetings.use_recordings(root.clone());
        let (old_id, old_dir) = finished_with_sound(&meetings, &root);
        let before = library.meeting(old_id).unwrap().unwrap();
        recording::awaiting_pass(&root)
            .remove(0)
            .begin_attempt(unix_ms() - 7 * 24 * 60 * 60 * 1_000 - 1)
            .unwrap();
        let (_new_id, new_dir) = finished_with_sound(&meetings, &root);

        pass(
            &meetings,
            Some(&new_dir),
            &HearsAgain::new("we ship on monday").lend(),
        );

        assert!(
            !old_dir.exists(),
            "its week was up: deleted, if only one other ran"
        );
        assert_eq!(library.meeting(old_id).unwrap().unwrap(), before);
    }

    #[test]
    fn a_recording_due_in_a_running_pass_is_not_offered_for_deleting() {
        let root = temp_dir("pass-due-not-offered");
        let (meetings, _library) = with_library();
        meetings.use_recordings(root.clone());
        let (first_id, first_dir) = finished_with_sound(&meetings, &root);
        pass(
            &meetings,
            Some(&first_dir),
            &HearsAgain::new("x").failing().lend(),
        );
        let (second_id, second_dir) = finished_with_sound(&meetings, &root);
        pass(
            &meetings,
            Some(&second_dir),
            &HearsAgain::new("x").failing().lend(),
        );
        assert!(meetings.pass_failed(second_id).is_some());
        let seen = Arc::new(Mutex::new(None));
        let (asker, kept) = (meetings.clone(), Arc::clone(&seen));
        // Heard oldest first: the hook runs while the first is heard, and
        // the second is due in the same job.
        let again = HearsAgain::new("x").failing().at_first_push(move || {
            *kept.lock().unwrap() = Some((
                asker.pass_failed(second_id).is_some(),
                asker.delete_pass_recording(second_id),
            ));
        });

        pass(&meetings, None, &again.lend());

        assert_eq!(*seen.lock().unwrap(), Some((false, false)));
        assert!(second_dir.exists());
        assert!(
            meetings.pass_failed(first_id).is_some(),
            "shown again once it ends"
        );
    }

    #[test]
    fn quitting_waits_for_every_pass_a_live_meeting_put_off() {
        let meetings = Meetings::default();
        let done = [
            Arc::new(AtomicBool::new(false)),
            Arc::new(AtomicBool::new(false)),
        ];
        for (flag, ms) in done.iter().zip([400, 50]) {
            let (pass_job, _) = meetings.begin_pass().unwrap();
            let flag = Arc::clone(flag);
            meetings.attach(
                pass_job,
                std::thread::spawn(move || {
                    std::thread::sleep(std::time::Duration::from_millis(ms));
                    flag.store(true, Ordering::SeqCst);
                }),
            );
            let (live_job, _) = meetings.begin_live().unwrap();
            meetings.end(live_job, None);
        }

        assert!(meetings.wait_until(Instant::now() + std::time::Duration::from_secs(5)));

        assert!(
            done[0].load(Ordering::SeqCst),
            "the first one put off was waited for"
        );
        assert!(done[1].load(Ordering::SeqCst));
    }

    #[test]
    fn a_late_transcript_event_never_undoes_a_newer_view_of_the_same_meeting() {
        let effects = files_view_effects();
        let listener = effects
            .find("listen<MeetingView>(\"meeting-transcript\"")
            .expect("the Files page listens for meeting-transcript");
        let after = &effects[listener..];
        let handler = &after[..after.find("}),").expect("the listener's end")];
        assert!(!handler.contains("setMeeting(e.payload)"), "{handler}");
        assert!(handler.contains("newer("), "{handler}");
    }

    #[test]
    fn the_files_pages_editor_closes_when_the_turns_are_replaced() {
        let source = include_str!("../../src/pages/FilesPage.tsx");
        let reset = source
            .find("  // Another meeting, or its turns replaced")
            .expect("the editor's reset");
        let effect = &source[reset..];
        let deps = &effect[effect.find("}, [").expect("its dependencies")..];
        let deps = &deps[..deps.find("]);").expect("their end")];
        assert!(
            deps.contains("meeting.job") && deps.contains("turnSpans"),
            "{deps}"
        );
    }

    #[test]
    fn the_meetings_pages_line_editor_closes_when_the_pass_ends() {
        let source = include_str!("../../src/pages/MeetingsPage.tsx");
        let listener = source
            .find("listen<number[]>(\"meeting-pass-ended\"")
            .expect("the meeting's page listens for the pass");
        let handler = &source[listener..listener + 300];
        assert!(handler.contains("setEditing(null)"), "{handler}");
    }

    #[test]
    fn a_pass_whose_sound_was_let_go_of_while_it_ran_writes_nothing() {
        let root = temp_dir("pass-let-go-during");
        let (meetings, library) = with_library();
        meetings.use_recordings(root.clone());
        let (id, dir) = finished_with_sound(&meetings, &root);
        let before = library.meeting(id).unwrap().unwrap();
        let (gone_root, gone_dir) = (root.clone(), dir.clone());
        // As a delete or an expiry that raced the pass would: marked as
        // finished, then removed, while the pass still hears it.
        let again = HearsAgain::new("we ship on monday").at_first_push(move || {
            let mut raced = recording::awaiting_pass(&gone_root).remove(0);
            raced.mark(recording::State::Kept).unwrap();
            std::fs::remove_dir_all(&gone_dir).unwrap();
        });

        let run = pass(&meetings, Some(&dir), &again.lend());

        assert_eq!(again.streams(), 1, "it was heard");
        let after = library.meeting(id).unwrap().unwrap();
        assert_eq!(
            format!("{after:?}").as_bytes(),
            format!("{before:?}").as_bytes()
        );
        assert!(run.changed.is_empty() && run.current.is_none());
    }

    #[test]
    fn a_pass_never_borrows_an_engine_once_the_app_is_quitting() {
        let root = temp_dir("pass-quitting-lend");
        let (meetings, _library) = with_library();
        meetings.use_recordings(root.clone());
        let (_id, dir) = finished_with_sound(&meetings, &root);
        meetings.stop_now();
        let lends = Arc::new(AtomicUsize::new(0));
        let counted = Arc::clone(&lends);
        let engine = HearsAgain::new("x").lend();
        let lend = move || {
            counted.fetch_add(1, Ordering::SeqCst);
            engine()
        };

        assert!(meetings.pass_when_lent(Some(&dir), &lend).is_none());

        assert_eq!(
            lends.load(Ordering::SeqCst),
            0,
            "no model borrowed while quitting"
        );
        assert!(dir.exists(), "the next launch runs it");
    }

    #[test]
    fn a_finish_pass_that_could_not_start_says_its_sound_waits() {
        let root = temp_dir("pass-refused-shown");
        let (meetings, _library) = with_library();
        meetings.use_recordings(root.clone());

        // No engine came within the wait.
        let (no_engine, dir) = finished_with_sound(&meetings, &root);
        assert!(meetings.pass_when_lent(Some(&dir), &nothing_lent).is_none());
        let shown = meetings.pass_failed(no_engine).expect("said on its page");
        assert_eq!(shown.sentence, crate::meeting_words::PASS_WAITING);

        // Another job had the slot.
        let (slot_taken, dir) = finished_with_sound(&meetings, &root);
        let (other, _) = meetings.begin().unwrap();
        assert!(meetings
            .pass_when_lent(Some(&dir), &HearsAgain::new("x").lend())
            .is_none());
        meetings.end(other, None);
        let shown = meetings.pass_failed(slot_taken).expect("said on its page");
        assert_eq!(shown.sentence, crate::meeting_words::PASS_WAITING);
    }

    #[test]
    fn a_recording_that_cannot_be_marked_finished_is_not_deleted() {
        let root = temp_dir("pass-mark-fails");
        let (meetings, _library) = with_library();
        meetings.use_recordings(root.clone());
        let (id, dir) = finished_with_sound(&meetings, &root);
        pass(
            &meetings,
            Some(&dir),
            &HearsAgain::new("x").failing().lend(),
        );
        assert!(meetings.pass_failed(id).is_some());
        // The manifest is written through `meeting.json.partial`: a folder
        // in its place fails the mark, and nothing stops the delete.
        let blocker = dir.join("meeting.json.partial");
        std::fs::create_dir(&blocker).unwrap();

        let went = meetings.delete_pass_recording(id);

        assert!(!went, "not said to have gone");
        assert!(dir.join("meeting.json").exists(), "nothing deleted");
        std::fs::remove_dir(&blocker).unwrap();
        let waiting = recording::awaiting_pass(&root);
        assert_eq!(waiting.len(), 1, "still waiting, for the next try");
        assert!(meetings.pass_failed(id).is_some());
    }

    #[test]
    fn a_pass_put_off_or_refused_its_model_says_its_sound_waits() {
        let root = temp_dir("pass-put-off-shown");
        let (meetings, _library) = with_library();
        meetings.use_recordings(root.clone());

        // Stopped part-way, as a live meeting starting puts it off.
        let (stopped, dir) = finished_with_sound(&meetings, &root);
        let stopper = meetings.clone();
        let again = HearsAgain::new("x").at_first_push(move || stopper.stop());
        pass(&meetings, Some(&dir), &again.lend());
        let shown = meetings.pass_failed(stopped).expect("said on its page");
        assert_eq!(shown.sentence, crate::meeting_words::PASS_WAITING);

        // Refused the model, as quitting refuses it.
        let (refused, dir) = finished_with_sound(&meetings, &root);
        let (job, stop) = meetings.begin_pass().unwrap();
        meetings.run_passes(
            job,
            Some(&dir),
            &HearsAgain::new("x").lend(),
            &|_| false,
            &stop,
        );
        meetings.end(job, None);
        let shown = meetings.pass_failed(refused).expect("said on its page");
        assert_eq!(shown.sentence, crate::meeting_words::PASS_WAITING);
    }

    #[test]
    fn a_pass_thread_is_kept_for_quitting_or_not_started_at_all() {
        let meetings = Meetings::default();
        let ran = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&ran);

        assert!(meetings.spawn_kept("test-pass", move || {
            std::thread::sleep(std::time::Duration::from_millis(200));
            flag.store(true, Ordering::SeqCst);
        }));
        assert!(meetings.wait_until(Instant::now() + std::time::Duration::from_secs(5)));
        assert!(ran.load(Ordering::SeqCst), "quitting waited for it");

        meetings.stop_now();
        let late = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&late);
        assert!(!meetings.spawn_kept("test-pass", move || flag.store(true, Ordering::SeqCst)));
        std::thread::sleep(std::time::Duration::from_millis(100));
        assert!(
            !late.load(Ordering::SeqCst),
            "nothing started while quitting"
        );
    }

    #[test]
    fn no_pass_starts_once_the_app_is_quitting() {
        let root = temp_dir("pass-quitting");
        let (meetings, _library) = with_library();
        meetings.use_recordings(root.clone());
        let (_id, _dir) = finished_with_sound(&meetings, &root);

        // A live meeting that finishes inside the quit's wait ends after
        // this, and its thread then asks for the pass.
        meetings.stop_now();

        assert!(
            meetings.begin_pass().is_err(),
            "nothing borrows a model now"
        );
        assert_eq!(
            recording::awaiting_pass(&root)[0].attempts(),
            0,
            "the next launch runs it"
        );
    }

    /// A summary model that, asked for a part, sees a stop pressed while it
    /// works, and still answers.
    struct StoppedWhileAsked(Arc<AtomicBool>);

    impl macalla_core::text_model::TextModel for StoppedWhileAsked {
        fn ready(&self) -> bool {
            true
        }
        fn complete(&self, _instructions: &str, _text: &str) -> macalla_core::Result<String> {
            self.0.store(true, Ordering::SeqCst);
            Ok("KEY POINTS:\n- The release moves. \"We ship on Friday\"\nDECISIONS:\nNone.\nACTION ITEMS:\nNone.".into())
        }
    }

    #[test]
    fn a_summary_stopped_part_way_leaves_the_saved_summary_byte_for_byte() {
        let (meetings, library) = with_library();
        let said = macalla_core::vtt::Turn {
            speaker: Some(live_meeting::YOU.into()),
            start_ms: 0,
            end_ms: 2_000,
            text: "We ship on Friday.".into(),
        };
        let id = library
            .keep(macalla_core::meetings::Origin::Live, 0, 5_000, &[said], &[])
            .unwrap();
        library.keep_summary(
            id,
            &[macalla_core::meetings::SummaryPart {
                start_ms: 0,
                end_ms: 5_000,
                lists: None,
            }],
        );
        let before = library.meeting(id).unwrap().unwrap();
        let (job, stop, current) = meetings.begin_library_summary(id).unwrap();
        let summariser =
            Summariser::asking_only(Box::new(StoppedWhileAsked(Arc::clone(&stop))), "Local");
        let mut parts_seen = 0;

        let outcome = summarised_view(
            &summariser,
            SummaryChoiceKind::Enhancement,
            &current,
            "",
            &mut |_| parts_seen += 1,
            &stop,
        );

        assert!(
            stop.load(Ordering::SeqCst),
            "stopped while the part was out"
        );
        assert_eq!(outcome, Err(SUMMARY_STOPPED.to_string()));
        meetings.finish_summary(job, outcome, |_| {});
        let after = library.meeting(id).unwrap().unwrap();
        assert_eq!(
            format!("{after:?}").as_bytes(),
            format!("{before:?}").as_bytes()
        );
    }

    #[test]
    fn a_correction_to_a_line_the_pass_replaced_is_refused() {
        let root = temp_dir("pass-stale-edit");
        let (meetings, library) = with_library();
        meetings.use_recordings(root.clone());
        let (id, dir) = finished_with_sound(&meetings, &root);
        let live_text = library.meeting(id).unwrap().unwrap().turns[0].text.clone();
        pass(
            &meetings,
            Some(&dir),
            &HearsAgain::new("we ship on monday").lend(),
        );
        let job = meetings.current().unwrap().job;
        let replaced = library.meeting(id).unwrap().unwrap();

        assert_eq!(
            meetings.correct_turn(job, 0, &live_text, "We ship on Thursday."),
            Err(crate::meeting_words::EDIT_TURN_CHANGED)
        );

        assert_eq!(library.meeting(id).unwrap().unwrap(), replaced);
        assert_eq!(
            meetings.current().unwrap().turns[0].text,
            replaced.turns[0].text
        );
        let shown = replaced.turns[0].text.clone();
        let corrected = meetings
            .correct_turn(job, 0, &shown, "We ship on Thursday.")
            .unwrap();
        assert_eq!(corrected.turns[0].text, "We ship on Thursday.");
    }

    #[test]
    fn the_expiry_check_deletes_only_sound_whose_week_is_up() {
        let root = temp_dir("pass-expiry");
        let (meetings, library) = with_library();
        meetings.use_recordings(root.clone());
        let (old_id, old_dir) = finished_with_sound(&meetings, &root);
        recording::awaiting_pass(&root)
            .remove(0)
            .begin_attempt(unix_ms() - 7 * 24 * 60 * 60 * 1_000 - 1)
            .unwrap();
        let (_new_id, new_dir) = finished_with_sound(&meetings, &root);

        assert_eq!(meetings.expire_pass_audio(), 1);

        assert!(!old_dir.exists());
        assert!(new_dir.exists(), "its week is not up");
        assert!(
            library.meeting(old_id).unwrap().is_some(),
            "the meeting stays"
        );
    }

    /// A kept live meeting's sound, waiting for its pass since `since_ms`,
    /// as a Finish before this launch left it: its library id and folder.
    fn waiting_since(meetings: &Meetings, root: &Path, since_ms: u64) -> (i64, PathBuf) {
        let (id, dir) = finished_with_sound(meetings, root);
        let mark = recording::awaiting_pass(root)
            .into_iter()
            .find(|w| w.dir() == dir)
            .and_then(|w| w.baseline())
            .unwrap();
        let started_ms = recording::awaiting_pass(root)
            .into_iter()
            .find(|w| w.dir() == dir)
            .map(|w| w.started_ms())
            .unwrap();
        // Written again as it would have been at that time, for the same
        // meeting, which the library knows by its start.
        let left = Recording::start(root, started_ms, &[recording::Stream::You]);
        left.tap(recording::Stream::You).write(&vec![0.1; 32_000]);
        left.close();
        left.wait_for_pass(id, mark, since_ms).unwrap();
        recording::awaiting_pass(root)
            .remove(
                recording::awaiting_pass(root)
                    .iter()
                    .position(|w| w.dir() == dir)
                    .unwrap(),
            )
            .mark(recording::State::Kept)
            .unwrap();
        recording::sweep(root);
        (id, left.dir().unwrap().to_path_buf())
    }

    #[test]
    fn a_pass_that_never_ran_still_loses_its_sound_a_week_after_it_began_waiting() {
        let root = temp_dir("pass-never-ran");
        let (meetings, library) = with_library();
        meetings.use_recordings(root.clone());
        let week = 7 * 24 * 60 * 60 * 1_000;
        let (id, dir) = waiting_since(&meetings, &root, unix_ms() - week - 1);
        let before = library.meeting(id).unwrap().unwrap();
        let again = HearsAgain::new("we ship on monday");

        pass(&meetings, None, &again.lend());

        assert_eq!(again.streams(), 0, "never heard: its week was up");
        assert!(!dir.exists());
        assert_eq!(library.meeting(id).unwrap().unwrap(), before);
    }

    #[test]
    fn a_pass_left_waiting_from_an_earlier_launch_says_until_when_its_sound_stays() {
        let root = temp_dir("pass-waiting-shown");
        let (meetings, library) = with_library();
        meetings.use_recordings(root.clone());
        let day = 24 * 60 * 60 * 1_000;
        let since = unix_ms() - day;
        let (id, _dir) = waiting_since(&meetings, &root, since);
        // The next launch.
        let next = Meetings::default();
        next.use_library(library.clone());
        next.use_recordings(root.clone());

        let shown = next.pass_failed(id).expect("said on the meeting's page");

        assert_eq!(shown.sentence, crate::meeting_words::PASS_WAITING);
        assert_eq!(shown.deletes_on_ms, Some(since + 7 * day));
        assert!(next.delete_pass_recording(id));
        assert!(recording::awaiting_pass(&root).is_empty());
    }

    #[test]
    fn a_pass_borrows_its_engine_before_it_takes_the_job_slot() {
        let root = temp_dir("pass-lend-first");
        let (meetings, library) = with_library();
        meetings.use_recordings(root.clone());
        let (id, dir) = finished_with_sound(&meetings, &root);
        let again = HearsAgain::new("we ship on monday");
        let engine = again.lend();
        let free_while_lent = Arc::new(AtomicBool::new(false));
        let (asker, seen) = (meetings.clone(), Arc::clone(&free_while_lent));
        let lend = move || {
            seen.store(asker.refuse_if_busy().is_ok(), Ordering::SeqCst);
            engine()
        };

        let run = meetings.pass_when_lent(Some(&dir), &lend).expect("it ran");

        assert!(
            free_while_lent.load(Ordering::SeqCst),
            "no job claimed while it waited"
        );
        assert_eq!(run.changed, [id]);
        assert!(library.meeting(id).unwrap().unwrap().turns[0]
            .text
            .contains("monday"));
        assert!(meetings.refuse_if_busy().is_ok(), "its job is over");
        assert!(
            meetings.pass_when_lent(None, &lend).is_none(),
            "nothing waits now"
        );
    }

    /// A live meeting finished with its sound and its pass run, with
    /// recordings kept: its id, and the folder its sound stays in.
    fn finished_and_heard_kept(meetings: &Meetings, root: &Path) -> (i64, PathBuf) {
        meetings.set_keep_recordings(Some(true));
        let (id, dir) = finished_with_sound(meetings, root);
        let run = pass(
            meetings,
            Some(&dir),
            &HearsAgain::new("we ship on monday").lend(),
        );
        assert_eq!(run.changed, [id], "the pass went in");
        (id, dir)
    }

    #[test]
    fn with_recordings_kept_a_meetings_sound_outlives_its_pass_and_is_not_heard_again() {
        let root = temp_dir("keep-after-pass");
        let (meetings, library) = with_library();
        meetings.use_recordings(root.clone());
        let (id, dir) = finished_and_heard_kept(&meetings, &root);

        assert!(dir.exists(), "{:?}", recordings_in(&root));
        assert!(
            recording::awaiting_pass(&root).is_empty(),
            "its pass is done"
        );
        assert_eq!(recording::stored(&root).len(), 1);
        assert!(library.meeting(id).unwrap().unwrap().turns[0]
            .text
            .contains("monday"));

        // The next launch: nothing is heard again, expired or swept.
        let next = Meetings::default();
        next.use_library(library.clone());
        next.use_recordings(root.clone());
        next.set_keep_recordings(Some(true));
        recording::sweep(&root);
        let again = HearsAgain::new("we ship on tuesday");
        assert!(next.pass_when_lent(None, &again.lend()).is_none());
        assert_eq!(again.streams(), 0, "a pass done is never run again");
        assert_eq!(next.expire_pass_audio(), 0);
        assert!(dir.exists());
        assert!(library.meeting(id).unwrap().unwrap().turns[0]
            .text
            .contains("monday"));

        let shown = next.pass_failed(id).expect("its page says it is kept");
        assert_eq!(shown.sentence, crate::meeting_words::RECORDING_KEPT);
        assert_eq!(shown.deletes_on_ms, None);
        assert!(!shown.failed, "a kept recording is no problem");
        assert!(next.delete_pass_recording(id), "and it can be deleted now");
        assert!(!dir.exists());
        assert!(library.meeting(id).unwrap().is_some(), "the meeting stays");
    }

    #[test]
    fn with_recordings_kept_an_edited_meetings_sound_stays_too() {
        let root = temp_dir("keep-edited");
        let (meetings, library) = with_library();
        meetings.use_recordings(root.clone());
        meetings.set_keep_recordings(Some(true));
        let (id, _dir) = finished_with_sound(&meetings, &root);
        library.set_turn_text(id, 0, "We ship on Thursday.");

        pass(
            &meetings,
            None,
            &HearsAgain::new("we ship on monday").lend(),
        );

        assert_eq!(
            library.meeting(id).unwrap().unwrap().turns[0].text,
            "We ship on Thursday."
        );
        assert_eq!(
            recording::stored(&root).len(),
            1,
            "{:?}",
            recordings_in(&root)
        );
    }

    #[test]
    fn with_recordings_kept_a_failed_passes_sound_outlives_its_week_and_says_so() {
        let root = temp_dir("keep-failed");
        let (meetings, _library) = with_library();
        meetings.use_recordings(root.clone());
        meetings.set_keep_recordings(Some(true));
        let week = 7 * 24 * 60 * 60 * 1_000;
        let (id, dir) = waiting_since(&meetings, &root, unix_ms() - week - 1);
        let failing = HearsAgain::new("x").failing();
        pass(&meetings, None, &failing.lend());
        assert_eq!(failing.streams(), 1, "run, though its week is up");

        assert_eq!(meetings.expire_pass_audio(), 0);
        assert!(dir.exists(), "its week does not apply");
        let shown = meetings.pass_failed(id).expect("said on its page");
        assert_eq!(shown.sentence, crate::meeting_words::PASS_FAILED_KEPT);
        assert_eq!(shown.deletes_on_ms, None, "no date to give");
        assert!(shown.failed, "still a problem, with no date");
    }

    #[test]
    fn turning_kept_recordings_off_lets_the_kept_sound_go_at_the_next_check() {
        let root = temp_dir("keep-turned-off");
        let (meetings, _library) = with_library();
        meetings.use_recordings(root.clone());
        let (id, dir) = finished_and_heard_kept(&meetings, &root);

        meetings.set_keep_recordings(Some(false));

        assert_eq!(meetings.pass_failed(id), None, "no longer said to be kept");
        assert!(dir.exists(), "not until the check");
        assert_eq!(meetings.expire_pass_audio(), 1);
        assert!(recordings_in(&root).is_empty());
    }

    #[test]
    fn turning_kept_recordings_on_keeps_sound_still_waiting_past_its_week() {
        let root = temp_dir("keep-turned-on");
        let (meetings, _library) = with_library();
        meetings.use_recordings(root.clone());
        let week = 7 * 24 * 60 * 60 * 1_000;
        let (_id, dir) = waiting_since(&meetings, &root, unix_ms() - week - 1);

        meetings.set_keep_recordings(Some(true));

        assert_eq!(meetings.expire_pass_audio(), 0);
        assert!(dir.exists());
    }

    #[test]
    fn a_meeting_in_the_trash_keeps_its_sound_and_one_erased_for_good_takes_it() {
        let root = temp_dir("keep-erased");
        let (meetings, library) = with_library();
        meetings.use_recordings(root.clone());
        let (id, dir) = finished_and_heard_kept(&meetings, &root);
        let (other, other_dir) = finished_and_heard_kept(&meetings, &root);

        library.store_for_test(|store| store.delete(id, 5)).unwrap();
        assert_eq!(meetings.let_go_of_erased(), 0);
        assert!(
            dir.exists(),
            "the Trash keeps it, so a restore keeps its sound"
        );

        crate::library::erase_forever(&library, &meetings, id).unwrap();

        assert!(!dir.exists(), "erased for good, its sound goes with it");
        assert!(other_dir.exists(), "only its own");
        assert!(library.meeting(other).unwrap().is_some());
    }

    #[test]
    fn emptying_the_trash_and_its_expiry_take_the_kept_sound_too() {
        let root = temp_dir("keep-emptied");
        let (meetings, library) = with_library();
        meetings.use_recordings(root.clone());
        let (emptied, emptied_dir) = finished_and_heard_kept(&meetings, &root);
        library
            .store_for_test(|store| store.delete(emptied, 5))
            .unwrap();
        crate::library::empty_trash(&library, &meetings).unwrap();
        assert!(!emptied_dir.exists());

        let (expired, expired_dir) = finished_and_heard_kept(&meetings, &root);
        library
            .store_for_test(|store| store.delete(expired, 5))
            .unwrap();
        let day = 24 * 60 * 60 * 1_000;
        let term = macalla_core::meetings::TRASH_DAYS * day;
        assert_eq!(
            crate::library::purge_expired(&library, &meetings, &|| 5 + term - 1),
            0
        );
        assert!(expired_dir.exists(), "still in the Trash");
        assert_eq!(
            crate::library::purge_expired(&library, &meetings, &|| 5 + term),
            1
        );
        assert!(!expired_dir.exists());
    }

    #[cfg(unix)]
    #[test]
    fn a_kept_sound_that_will_not_go_when_its_meeting_is_erased_goes_at_the_next_sweep() {
        use std::os::unix::fs::PermissionsExt;
        let root = temp_dir("keep-erased-retry");
        let (meetings, library) = with_library();
        meetings.use_recordings(root.clone());
        let (id, dir) = finished_and_heard_kept(&meetings, &root);
        // A file in it that will not go, as Windows refuses one still in
        // use; the manifest beside it can still be written.
        let stuck = dir.join("stuck");
        std::fs::create_dir(&stuck).unwrap();
        std::fs::write(stuck.join("in-use"), b"").unwrap();
        std::fs::set_permissions(&stuck, std::fs::Permissions::from_mode(0o500)).unwrap();

        crate::library::erase_forever(&library, &meetings, id).unwrap();

        std::fs::set_permissions(&stuck, std::fs::Permissions::from_mode(0o700)).unwrap();
        assert!(dir.exists(), "the delete was refused");
        assert!(
            recording::stored(&root).is_empty(),
            "but it is no longer kept"
        );
        assert_eq!(meetings.pass_failed(id), None);
        recording::sweep(&root);
        assert!(!dir.exists(), "the next launch's sweep finishes it");
    }

    #[test]
    fn with_recordings_kept_a_waiting_meeting_in_the_trash_keeps_its_sound_for_a_restore() {
        let root = temp_dir("keep-waiting-trashed");
        let (meetings, library) = with_library();
        meetings.use_recordings(root.clone());
        meetings.set_keep_recordings(Some(true));
        let (id, dir) = finished_with_sound(&meetings, &root);
        library.store_for_test(|store| store.delete(id, 5)).unwrap();
        let again = HearsAgain::new("we ship on monday");

        pass(&meetings, None, &again.lend());

        assert!(dir.exists(), "kept while it is in the Trash");
        library.store_for_test(|store| store.restore(id)).unwrap();
        pass(&meetings, None, &again.lend());
        assert!(library.meeting(id).unwrap().unwrap().turns[0]
            .text
            .contains("monday"));
        assert_eq!(recording::stored(&root).len(), 1);
    }

    #[test]
    fn the_live_meeting_card_says_the_sound_stays_only_while_recordings_are_kept() {
        assert_eq!(live_words(false).about, crate::meeting_words::ABOUT);
        assert_eq!(live_words(true).about, crate::meeting_words::ABOUT_KEPT);
    }

    #[test]
    fn the_keep_setting_is_kept_in_history_first_and_a_refused_one_changes_nothing() {
        let (meetings, _library) = with_library();
        let history = HistoryHandle::in_memory_for_test();
        set_keep_audio(&history, &meetings, true).unwrap();
        assert!(history.meeting_keep_audio() == Some(true) && meetings.keeps_recordings());
        set_keep_audio(&history, &meetings, false).unwrap();
        assert!(history.meeting_keep_audio() == Some(false) && !meetings.keeps_recordings());

        assert!(set_keep_audio(&HistoryHandle::unopened_for_test(), &meetings, true).is_err());
        assert!(!meetings.keeps_recordings());
    }

    #[test]
    fn recordings_are_not_kept_until_the_person_turns_it_on() {
        let root = temp_dir("keep-off");
        let (meetings, _library) = with_library();
        meetings.use_recordings(root.clone());
        assert!(!meetings.keeps_recordings());
        let (_id, dir) = finished_with_sound(&meetings, &root);

        pass(
            &meetings,
            Some(&dir),
            &HearsAgain::new("we ship on monday").lend(),
        );

        assert!(recordings_in(&root).is_empty());
    }

    #[test]
    fn while_history_cannot_say_whether_recordings_are_kept_none_is_let_go_of() {
        let root = temp_dir("keep-unknown");
        let (meetings, _library) = with_library();
        meetings.use_recordings(root.clone());
        let (_id, kept_dir) = finished_and_heard_kept(&meetings, &root);
        let week = 7 * 24 * 60 * 60 * 1_000;
        let (_old, old_dir) = waiting_since(&meetings, &root, unix_ms() - week - 1);

        meetings.set_keep_recordings(HistoryHandle::unopened_for_test().meeting_keep_audio());

        assert_eq!(meetings.expire_pass_audio(), 0);
        assert!(kept_dir.exists(), "a kept recording is not let go of");
        assert!(old_dir.exists(), "nor one past its week");
        let (_fresh, fresh_dir) = finished_with_sound(&meetings, &root);
        pass(&meetings, Some(&fresh_dir), &HearsAgain::new("x").lend());
        assert!(fresh_dir.exists(), "a pass done keeps its sound");
        assert!(recording::stored(&root)
            .iter()
            .any(|k| k.dir() == fresh_dir));
    }

    #[test]
    fn with_recordings_kept_a_sound_that_cannot_wait_for_a_pass_is_kept_with_its_meeting() {
        let root = temp_dir("keep-no-pass");
        let (_meetings, library) = with_library();
        let whole = Recording::start(&root, 40_000, &[recording::Stream::You]);
        whole.close();
        // The library cannot read the meeting back.
        let unreadable = crate::library::Library::default();
        assert_eq!(
            after_keeping(&unreadable, &whole, 7, true),
            AfterMeeting::Store { library_id: 7 }
        );
        assert_eq!(
            after_keeping(&unreadable, &whole, 7, false),
            AfterMeeting::Kept
        );

        // Its pieces stopped partway.
        let part = Recording::start(&root, 41_000, &[recording::Stream::You]);
        part.stop_for_test();
        part.close();
        let id = library
            .keep(
                macalla_core::meetings::Origin::Live,
                41_000,
                42_000,
                &[],
                &[],
            )
            .unwrap();
        assert_eq!(
            after_keeping(&library, &part, id, true),
            AfterMeeting::Store { library_id: id }
        );
        assert_eq!(
            after_keeping(&library, &part, id, false),
            AfterMeeting::Kept
        );

        assert!(!settle_recording(
            &part,
            AfterMeeting::Store { library_id: id }
        ));
        let kept = recording::stored(&root);
        assert_eq!(kept.len(), 1, "{:?}", recordings_in(&root));
        assert_eq!(kept[0].library_id(), Some(id));

        // Its pieces stopped as it closed, on the way to its pass.
        let late = Recording::start(&root, 43_000, &[recording::Stream::You]);
        late.stop_for_test();
        let waits = settle_recording(
            &late,
            AfterMeeting::Pass {
                library_id: id,
                baseline: 1,
                keep: true,
            },
        );
        assert!(!waits, "no pass over pieces that stopped");
        assert_eq!(recording::stored(&root).len(), 2);
    }

    #[test]
    fn with_recordings_kept_a_meeting_a_crash_left_keeps_its_sound_once_rebuilt() {
        let root = temp_dir("keep-crash");
        left_by_a_crash(&root, 5_000_000, Some("Ask about the budget."));
        let (meetings, library) = with_library();
        meetings.use_recordings(root.clone());
        meetings.set_keep_recordings(Some(true));

        let (job, stop) = meetings.begin_recovery().unwrap();
        let id = meetings
            .offer_recovered(job, &lent, &holds, &mut |_| {}, &stop)
            .and_then(|offered| offered.library_id)
            .expect("rebuilt and kept");
        meetings.end(job, None);

        assert!(recording::unfinished(&root).is_empty(), "not rebuilt again");
        let kept = recording::stored(&root);
        assert_eq!(kept.len(), 1, "{:?}", recordings_in(&root));
        assert_eq!(kept[0].library_id(), Some(id));
        assert_eq!(
            library.meeting(id).unwrap().unwrap().notes,
            "Ask about the budget."
        );

        // One the library already had, the notes going in at this launch.
        let left = left_by_a_crash(&root, 5_000_000, Some("Written later."));
        left.keeping(Some(id)).unwrap();
        let (job, stop) = meetings.begin_recovery().unwrap();
        assert_eq!(
            meetings.offer_recovered(job, &lent, &holds, &mut |_| {}, &stop),
            None
        );
        meetings.end(job, None);
        assert!(recording::unfinished(&root).is_empty());
        assert_eq!(recording::stored(&root).len(), 2);
    }

    #[test]
    fn with_recordings_kept_a_meeting_trashed_while_its_pass_runs_waits_uncounted() {
        let root = temp_dir("keep-trashed-during");
        let (meetings, library) = with_library();
        meetings.use_recordings(root.clone());
        meetings.set_keep_recordings(Some(true));
        let (id, dir) = finished_with_sound(&meetings, &root);
        let trasher = library.clone();
        let again = HearsAgain::new("we ship on monday").at_first_push(move || {
            trasher.store_for_test(|store| store.delete(id, 5)).unwrap();
        });

        pass(&meetings, Some(&dir), &again.lend());

        assert_eq!(again.streams(), 1, "it ran");
        assert!(
            recording::stored(&root).is_empty(),
            "not kept as a pass done"
        );
        let waiting = recording::awaiting_pass(&root);
        assert_eq!(waiting.len(), 1);
        assert_eq!(waiting[0].attempts(), 0, "put off, not failed");
    }

    #[test]
    fn with_recordings_kept_no_engine_is_borrowed_for_a_meeting_in_the_trash() {
        let root = temp_dir("keep-trashed-due");
        let (meetings, library) = with_library();
        meetings.use_recordings(root.clone());
        meetings.set_keep_recordings(Some(true));
        let (id, dir) = finished_with_sound(&meetings, &root);
        library.store_for_test(|store| store.delete(id, 5)).unwrap();
        let asked = Arc::new(AtomicUsize::new(0));
        let counted = Arc::clone(&asked);
        let engine = HearsAgain::new("x").lend();
        let lend = move || {
            counted.fetch_add(1, Ordering::SeqCst);
            engine()
        };

        assert!(meetings.pass_when_lent(None, &lend).is_none());

        assert_eq!(asked.load(Ordering::SeqCst), 0);
        assert!(dir.exists());
    }

    #[test]
    fn kept_sound_under_an_id_another_meeting_now_has_is_let_go_of() {
        let root = temp_dir("keep-recreated");
        let (meetings, _library) = with_library();
        meetings.use_recordings(root.clone());
        let (id, dir) = finished_and_heard_kept(&meetings, &root);
        // The library's file was made again, and its first meeting has the
        // same id at another time.
        let next = Meetings::default();
        let recreated = crate::library::Library::in_memory_for_test();
        let other = recreated
            .keep(macalla_core::meetings::Origin::Live, 1, 2, &[], &[])
            .unwrap();
        assert_eq!(other, id, "the same id");
        next.use_library(recreated);
        next.use_recordings(root.clone());
        next.set_keep_recordings(Some(true));

        assert_eq!(next.pass_failed(id), None, "not the meeting it belongs to");
        assert_eq!(next.let_go_of_erased(), 1);
        assert!(!dir.exists());
    }

    #[test]
    fn the_erased_check_lets_nothing_go_that_it_cannot_tie_to_an_erased_meeting() {
        let root = temp_dir("keep-backstop");
        let unreadable = Meetings::default();
        unreadable.use_library(crate::library::Library::default());
        unreadable.use_recordings(root.clone());
        let kept = Recording::start(&root, 50_000, &[recording::Stream::You]);
        kept.close();
        kept.store(5).unwrap();
        assert_eq!(
            unreadable.let_go_of_erased(),
            0,
            "a library that cannot say"
        );
        assert!(kept.dir().unwrap().exists());

        let (meetings, _library) = with_library();
        meetings.use_recordings(root.clone());
        let unnamed = Recording::start(&root, 51_000, &[recording::Stream::You]);
        unnamed.close();
        unnamed.mark(recording::State::Stored).unwrap();
        assert_eq!(meetings.let_go_of_erased(), 1, "only the one under id 5");
        assert!(unnamed.dir().unwrap().exists(), "one with no library id");
    }

    #[test]
    fn turning_kept_recordings_off_deletes_the_recordings_kept_so_far_at_once() {
        let root = temp_dir("keep-off-at-once");
        let (meetings, _library) = with_library();
        meetings.use_recordings(root.clone());
        let (_id, dir) = finished_and_heard_kept(&meetings, &root);
        let history = HistoryHandle::in_memory_for_test();
        history.set_meeting_keep_audio(true).unwrap();

        set_keep_audio(&history, &meetings, false).unwrap();

        assert!(!dir.exists());
    }

    #[test]
    fn with_recordings_kept_a_crash_left_sound_whose_meeting_is_in_the_trash_is_kept() {
        let root = temp_dir("keep-crash-trashed");
        let (meetings, library) = with_library();
        meetings.use_recordings(root.clone());
        meetings.set_keep_recordings(Some(true));
        let id = library
            .keep(
                macalla_core::meetings::Origin::Live,
                6_000_000,
                6_003_000,
                &[],
                &[],
            )
            .unwrap();
        // Being kept under it when the store could not be written, a week
        // and more ago, and the meeting trashed since.
        let left = left_by_a_crash(&root, 6_000_000, None);
        left.keeping(Some(id)).unwrap();
        let week = 7 * 24 * 60 * 60 * 1_000;
        recording::unfinished(&root)
            .remove(0)
            .begin_attempt(unix_ms() - week - 1)
            .unwrap();
        library.store_for_test(|store| store.delete(id, 5)).unwrap();

        let (job, stop) = meetings.begin_recovery().unwrap();
        assert_eq!(
            meetings.offer_recovered(job, &lent, &holds, &mut |_| {}, &stop),
            None
        );
        meetings.end(job, None);

        assert!(left.dir().unwrap().exists(), "{:?}", recordings_in(&root));
        let kept = recording::stored(&root);
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].library_id(), Some(id));
    }

    #[test]
    fn with_recordings_kept_a_crash_left_sound_whose_meeting_is_erased_goes() {
        let root = temp_dir("keep-crash-erased");
        let (meetings, library) = with_library();
        meetings.use_recordings(root.clone());
        meetings.set_keep_recordings(Some(true));
        let id = library
            .keep(
                macalla_core::meetings::Origin::Live,
                7_000_000,
                7_003_000,
                &[],
                &[],
            )
            .unwrap();
        let left = left_by_a_crash(&root, 7_000_000, None);
        left.keeping(Some(id)).unwrap();
        library
            .store_for_test(|store| store.delete_forever(id))
            .unwrap();

        let (job, stop) = meetings.begin_recovery().unwrap();
        meetings.offer_recovered(job, &lent, &holds, &mut |_| {}, &stop);
        meetings.end(job, None);

        assert!(recordings_in(&root).is_empty());
    }

    #[test]
    fn with_recordings_kept_a_meeting_erased_while_its_pass_runs_takes_its_sound() {
        let root = temp_dir("keep-erased-during");
        let (meetings, library) = with_library();
        meetings.use_recordings(root.clone());
        meetings.set_keep_recordings(Some(true));
        let (id, dir) = finished_with_sound(&meetings, &root);
        let eraser = library.clone();
        let again = HearsAgain::new("we ship on monday").at_first_push(move || {
            eraser
                .store_for_test(|store| store.delete_forever(id))
                .unwrap();
        });

        pass(&meetings, Some(&dir), &again.lend());

        assert!(
            recording::stored(&root).is_empty(),
            "not kept for no meeting"
        );
        assert!(!dir.exists());
    }

    #[test]
    fn recordings_turned_off_during_a_pass_lose_their_kept_sound_as_it_ends() {
        let root = temp_dir("keep-off-during");
        let (meetings, _library) = with_library();
        meetings.use_recordings(root.clone());
        meetings.set_keep_recordings(Some(true));
        let week = 7 * 24 * 60 * 60 * 1_000;
        let (_id, dir) = waiting_since(&meetings, &root, unix_ms() - week - 1);
        let switcher = meetings.clone();
        // Turned off as set_keep_audio does, while the pass hears it, so
        // that check skips it; then the pass fails.
        let failing = HearsAgain::new("x").failing().at_first_push(move || {
            switcher.set_keep_recordings(Some(false));
            switcher.expire_pass_audio();
        });

        assert!(meetings.pass_when_lent(None, &failing.lend()).is_some());

        assert_eq!(failing.streams(), 1);
        assert!(!dir.exists(), "past its week once recordings are not kept");
    }

    #[test]
    fn a_poisoned_page_lock_keeps_sound_rather_than_lets_it_go() {
        let meetings = Meetings::default();
        let poisoner = meetings.clone();
        let _ = std::thread::spawn(move || {
            let _held = poisoner.0.lock().unwrap();
            panic!("poison the lock on purpose");
        })
        .join();
        assert!(meetings.0.is_poisoned());

        assert!(meetings.keeps_recordings(), "unknown, so kept");
        meetings.set_keep_recordings(Some(true));
        let held = meetings.0.lock().unwrap_or_else(|p| p.into_inner());
        assert_eq!(
            held.keep_recordings,
            KeepRecordings::On,
            "the choice still lands"
        );
    }

    #[test]
    fn the_cards_switch_says_what_meetings_does_with_the_sound() {
        let meetings = Meetings::default();
        assert!(!keep_audio_view(&meetings).on);
        meetings.set_keep_recordings(HistoryHandle::unopened_for_test().meeting_keep_audio());
        assert!(
            keep_audio_view(&meetings).on,
            "kept while History cannot say"
        );
        meetings.set_keep_recordings(Some(false));
        assert!(!keep_audio_view(&meetings).on);
    }

    #[test]
    fn listing_the_trash_checks_for_erased_sound_only_when_it_erased_something() {
        let root = temp_dir("keep-trash-listing");
        let (meetings, library) = with_library();
        meetings.use_recordings(root.clone());
        let (gone, gone_dir) = finished_and_heard_kept(&meetings, &root);
        let (trashed, _dir) = finished_and_heard_kept(&meetings, &root);
        library
            .store_for_test(|store| store.delete(trashed, 5))
            .unwrap();
        // Erased behind the page's back, so only a check finds it.
        library
            .store_for_test(|store| store.delete_forever(gone))
            .unwrap();

        crate::library::trash_listing(&library, &meetings, &|| 10).unwrap();
        assert!(gone_dir.exists(), "nothing purged, nothing checked");

        let term = macalla_core::meetings::TRASH_DAYS * 24 * 60 * 60 * 1_000;
        assert!(
            crate::library::trash_listing(&library, &meetings, &|| 5 + term)
                .unwrap()
                .is_empty()
        );
        assert!(!gone_dir.exists(), "a purge checks");
    }
}
