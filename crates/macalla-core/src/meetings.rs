// SPDX-License-Identifier: MIT
//! A meeting as the library keeps it, and the port it is kept through.
//!
//! Like [`crate::history`], this module owns the MODEL and the PORT and no
//! database: `macalla-core` builds and tests headless, with no database
//! driver to link. The SQLite adapter lives in `macalla-session`, so the CLI
//! and an agent can list and read meetings without the desktop app.
//!
//! The library is not history. History keeps a dictation for days at most
//! and its retention rule erases it; nothing here expires, and nothing here
//! reads History's retention setting. A meeting is gone only when someone
//! deletes it.
//!
//! What is kept is text: the transcript as turns, the person's own notes,
//! the summary, the title and the folder. Audio is not kept here at all.

use crate::meeting_search::MeetingQuery;
use crate::meeting_summary::{PartLists, PartSummary};
use crate::vtt::Turn;
use std::collections::BTreeMap;

/// Where a meeting's words came from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Origin {
    /// Heard live, from the microphone and the call's audio.
    Live,
    /// Read from a recording or a transcript the person opened. `name` is the
    /// file's name as they saw it, without its folder.
    File { name: String },
    /// Read from a transcript another app exported, which the person said
    /// came from `from`. `name` is the file's name, as for [`Origin::File`].
    /// There is no recording.
    Import { name: String, from: ImportSource },
}

/// An app whose transcript export a person can bring in, as they name it: a
/// `.txt` is never taken for one from its shape alone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImportSource {
    /// A transcript exported from Otter.ai: speaker names and start times.
    Otter,
}

/// One part of a meeting's summary as it is kept: the stretch of the meeting
/// it covers and its lists, or `None` when asking for that part failed.
///
/// Why a part failed is not kept. The error is log text from a provider's
/// reply, and a part that failed is asked for again, not explained later.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SummaryPart {
    pub start_ms: u64,
    pub end_ms: u64,
    pub lists: Option<PartLists>,
}

impl SummaryPart {
    /// A part as [`crate::meeting_summary::summarise`] returned it, ready to
    /// keep.
    pub fn from_part(part: &PartSummary) -> Self {
        Self {
            start_ms: part.start_ms,
            end_ms: part.end_ms,
            lists: part.lists.as_ref().ok().cloned(),
        }
    }
}

/// Whether a kept summary no longer matches the person's `current` notes:
/// they differ from the notes its parts were sent (see
/// [`crate::meeting_summary::notes_out_of_date`]). Every part is sent the same
/// notes, so the first part that was summarised says. A summary with no part
/// summarised is never out of date: it has nothing to bring up to date.
pub fn summary_notes_out_of_date(summary: &[SummaryPart], current: &str) -> bool {
    summary
        .iter()
        .find_map(|part| part.lists.as_ref())
        .is_some_and(|lists| crate::meeting_summary::notes_out_of_date(&lists.notes, current))
}

/// The speaker the person is in a live meeting, as a turn's speaker column
/// holds it: a name, as a file's speaker names are, not wording.
pub const YOU_SPEAKER: &str = "You";

/// A meeting before the store has given it an id: what is known when it
/// starts, or when a file is opened.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewMeeting {
    /// Milliseconds since the Unix epoch. The caller's clock reading, so a
    /// test can choose it.
    pub started_ms: u64,
    pub title: String,
    pub origin: Origin,
    pub folder: Option<String>,
    /// Ended without being stopped: Macalla closed while it recorded, and
    /// it was kept from what was saved, so its last part may be missing.
    pub cut_short: bool,
    /// Why its voices were not told apart to the end, when they were not.
    pub voices_lost: Option<VoicesLost>,
}

/// Why a meeting's voices were not told apart to its end, kept with it so its
/// page can say so. Typed, never words: the app words it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VoicesLost {
    /// The separator fell behind the call partway through, on this computer.
    FellBehind,
    /// The separator had not finished when the meeting ended.
    SlowToFinish,
    /// The separator failed, or could not open.
    Failed,
}

/// One meeting, whole.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Meeting {
    /// Assigned by [`MeetingStore::create`] and never given to another
    /// meeting, even after this one is deleted: a summary that comes back
    /// late must not land on a different meeting.
    pub id: i64,
    pub started_ms: u64,
    /// `None` while the meeting is still going.
    pub ended_ms: Option<u64>,
    /// Trimmed. Empty when nobody has named it; the app chooses what to show.
    pub title: String,
    pub origin: Origin,
    pub folder: Option<String>,
    /// In meeting order.
    pub turns: Vec<Turn>,
    /// The voice number of each turn, the same length as `turns`: `None`
    /// where no voice was told apart, and for every turn of a meeting kept
    /// before voices were stored. Numbers only; the app words them.
    pub voices: Vec<Option<u8>>,
    /// The names the person gave voices in this meeting, by voice number.
    /// Only a voice some turn has can be named, and a name goes when its
    /// voice does. A voice with no name is shown by its number.
    pub voice_names: BTreeMap<u8, String>,
    /// What the person typed during or after the meeting, as they typed it.
    pub notes: String,
    /// `None` until a summary has been made.
    pub summary: Option<Vec<SummaryPart>>,
    /// See [`NewMeeting::cut_short`].
    pub cut_short: bool,
    /// See [`NewMeeting::voices_lost`]. `None` for every meeting kept before
    /// the mark was, and once a later pass told the voices apart.
    pub voices_lost: Option<VoicesLost>,
}

impl Meeting {
    /// The people who spoke, each once, in the order they first spoke.
    pub fn people(&self) -> Vec<&str> {
        people(self.turns.iter().filter_map(|t| t.speaker.as_deref()))
    }
}

/// A meeting as the library lists it: everything but its words, so a long
/// library does not read every transcript to draw itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Listing {
    pub id: i64,
    pub started_ms: u64,
    pub ended_ms: Option<u64>,
    pub title: String,
    pub origin: Origin,
    pub folder: Option<String>,
    /// Who spoke, each once, in the order they first spoke (see [`Person`]).
    pub people: Vec<Person>,
    pub has_summary: bool,
    /// See [`NewMeeting::cut_short`].
    pub cut_short: bool,
    /// See [`NewMeeting::voices_lost`].
    pub voices_lost: Option<VoicesLost>,
}

/// Someone who spoke in a listed meeting, as data: the app words it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Person {
    /// A speaker as the turn's speaker column holds it (You, Others, or a
    /// speaker a file names).
    Speaker(String),
    /// A voice told apart in the meeting, with the name it was given, if any.
    /// Voices that share a name are one person and appear once.
    Voice { voice: u8, name: Option<String> },
}

/// What [`MeetingStore::name_voice`] did, with the labels as they were shown,
/// for the app to word.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VoiceNamed {
    /// Given `name`; it was shown as `old`.
    Renamed { old: String, name: String },
    /// The name is gone and the voice is shown as `label`, its own number's.
    Cleared { old: String, label: String },
    /// Another voice was already shown as the name asked for: this voice's
    /// lines went to it, and its own name went. `into` is that voice's label.
    Merged { old: String, into: String },
    /// The name is one a speaker of another kind has (You, Others, or a
    /// speaker a file names): nothing was changed.
    Reserved,
}

/// What [`MeetingStore::set_action_owner`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OwnerChange {
    /// The action item now has the owner given.
    Changed,
    /// The meeting has no summary, or the summary has no such part, the part
    /// was not summarised, or it has no such action item, or the item there
    /// quotes something else than the caller showed: nothing changed.
    NoSuchItem,
    /// The owner is not one of the choices given: nothing changed.
    NotAChoice,
}

/// How long a deleted meeting stays in the Trash before it is erased.
pub const TRASH_DAYS: u64 = 30;

const DAY_MS: u64 = 24 * 60 * 60 * 1000;

/// When a meeting deleted at `deleted_ms` is erased: the cutoff a purge at
/// that moment uses is [`trash_cutoff_ms`].
pub fn trash_expiry_ms(deleted_ms: u64) -> u64 {
    deleted_ms.saturating_add(TRASH_DAYS * DAY_MS)
}

/// A purge at `now_ms` erases meetings deleted at or before this time.
/// `None` when `now_ms` is less than the term after the epoch (a clock set
/// wrong): nothing is due then, and a purge must not read it as everything.
pub fn trash_cutoff_ms(now_ms: u64) -> Option<u64> {
    now_ms.checked_sub(TRASH_DAYS * DAY_MS)
}

/// Whole days a meeting deleted at `deleted_ms` has left at `now_ms`,
/// counting a part of a day as a day: 30 when it was just deleted, 1 until
/// the last moment, 0 once it is due to be erased.
pub fn trash_days_left(deleted_ms: u64, now_ms: u64) -> u32 {
    let left = trash_expiry_ms(deleted_ms).saturating_sub(now_ms);
    (left.div_ceil(DAY_MS) as u32).min(TRASH_DAYS as u32)
}

/// How many launches run a failed pass again, after the run at Finish.
pub const PASS_RETRIES: u32 = 3;

/// How long a live meeting's sound stays once it began waiting for its
/// pass, or once its pass first failed if that was earlier.
pub const PASS_AUDIO_DAYS: u64 = 7;

/// [`PASS_AUDIO_DAYS`] after `from_ms`.
pub fn pass_audio_expiry_ms(from_ms: u64) -> u64 {
    from_ms.saturating_add(PASS_AUDIO_DAYS * DAY_MS)
}

/// Where a live meeting's sound stands with the pass that hears it again
/// once the meeting is in the library, for [`recording_fate`]. Each waiting
/// state carries `waiting_since_ms`, when the sound began waiting for its
/// pass (at its Finish).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PassState {
    /// The pass has not run yet, or every run so far was put off.
    NotRun { waiting_since_ms: u64 },
    /// The pass began `runs` times and never finished; the first began at
    /// `first_failed_ms`. A run is counted as it begins, so one the app did
    /// not live through counts too.
    Failed {
        runs: u32,
        first_failed_ms: u64,
        waiting_since_ms: u64,
    },
    /// The pass finished: its turns went in, or the person's edits kept
    /// theirs.
    Done,
}

/// When a waiting sound is deleted without `keep_on`: [`PASS_AUDIO_DAYS`]
/// after the earlier of when it began waiting and when its pass first
/// failed. `None` for a pass done, whose sound goes at once.
pub fn pass_audio_due_ms(state: PassState) -> Option<u64> {
    match state {
        PassState::NotRun { waiting_since_ms } => Some(pass_audio_expiry_ms(waiting_since_ms)),
        PassState::Failed {
            first_failed_ms,
            waiting_since_ms,
            ..
        } => Some(pass_audio_expiry_ms(first_failed_ms.min(waiting_since_ms))),
        PassState::Done => None,
    }
}

/// What becomes of a live meeting's sound, from [`recording_fate`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecordingFate {
    /// Hear it again for the first time.
    RunPass,
    /// Hear it again after a run that failed.
    RetryPass,
    /// Nothing more is to come of it: delete it.
    DeleteAudio,
    /// Leave it on disk, and run nothing.
    KeepAudio,
}

/// The one rule for a live meeting's sound after the meeting is in the
/// library. `keep_on` is the person's choice to keep recordings, which
/// keeps the sound past its pass and past the week; `now_ms` is the
/// caller's clock.
///
/// - Without `keep_on`, a waiting sound goes at [`pass_audio_due_ms`],
///   whether its pass never ran, failed, or was retried: no state keeps
///   it for ever.
/// - Before that, a pass not run yet runs, and one that failed runs again at
///   each of the next [`PASS_RETRIES`] launches, then the sound waits, run
///   no more.
/// - Without `keep_on`, the sound goes once the pass is done.
///
/// Whether a meeting in the Trash waits with its sound is not this rule's:
/// the app decides that wait, and lets the sound go once the meeting is
/// erased for good.
pub fn recording_fate(state: PassState, keep_on: bool, now_ms: u64) -> RecordingFate {
    if !keep_on && pass_audio_due_ms(state).is_some_and(|due| now_ms >= due) {
        return RecordingFate::DeleteAudio;
    }
    match state {
        PassState::NotRun { .. } => RecordingFate::RunPass,
        PassState::Done if keep_on => RecordingFate::KeepAudio,
        PassState::Done => RecordingFate::DeleteAudio,
        PassState::Failed { runs, .. } if runs <= PASS_RETRIES => RecordingFate::RetryPass,
        PassState::Failed { .. } => RecordingFate::KeepAudio,
    }
}

/// A number that changes whenever the person changes what a pass would
/// replace or what was written from it: any turn's words, speaker or
/// times, a voice or a voice's name, and anything in the summary (whether
/// there is one, each part's span, and everything in its lists: every
/// item's words, quote, owner and where it was said, what was dropped, and
/// the notes it was sent). Notes, the title and the folder are not counted.
///
/// Written beside a meeting's sound and compared later, possibly by a later
/// build, so it is computed here, byte by byte (64-bit FNV-1a over a
/// length-prefixed encoding), and never by the standard library's hasher,
/// whose output may change between Rust releases. A summary part's lists
/// are taken as their `Debug` rendering, so they are counted whole without
/// a second encoding to keep in step with [`PartLists`]; a later build whose
/// lists gained a field, or render differently, reads every summarised
/// meeting as changed. That is the safe way to be wrong: a mark that differs
/// only keeps the person's turns, while one that missed a change would let
/// a pass replace them.
pub fn transcript_mark(meeting: &Meeting) -> u64 {
    let mut mark = Mark::default();
    mark.u64(meeting.turns.len() as u64);
    for turn in &meeting.turns {
        match &turn.speaker {
            Some(speaker) => {
                mark.u64(1);
                mark.text(speaker);
            }
            None => mark.u64(0),
        }
        mark.u64(turn.start_ms);
        mark.u64(turn.end_ms);
        mark.text(&turn.text);
    }
    mark.u64(meeting.voices.len() as u64);
    for voice in &meeting.voices {
        mark.u64(voice.map_or(0, |v| u64::from(v) + 1));
    }
    mark.u64(meeting.voice_names.len() as u64);
    for (voice, name) in &meeting.voice_names {
        mark.u64(u64::from(*voice));
        mark.text(name);
    }
    match &meeting.summary {
        Some(parts) => {
            mark.u64(parts.len() as u64 + 1);
            for part in parts {
                mark.u64(part.start_ms);
                mark.u64(part.end_ms);
                match &part.lists {
                    Some(lists) => mark.text(&format!("{lists:?}")),
                    None => mark.u64(0),
                }
            }
        }
        None => mark.u64(0),
    }
    mark.0
}

/// 64-bit FNV-1a, for [`transcript_mark`].
struct Mark(u64);

impl Default for Mark {
    fn default() -> Self {
        Self(0xcbf2_9ce4_8422_2325)
    }
}

impl Mark {
    fn bytes(&mut self, bytes: &[u8]) {
        for &byte in bytes {
            self.0 ^= u64::from(byte);
            self.0 = self.0.wrapping_mul(0x0100_0000_01b3);
        }
    }

    fn u64(&mut self, n: u64) {
        self.bytes(&n.to_le_bytes());
    }

    /// Length first, so words moved from one turn to the next still change
    /// the mark.
    fn text(&mut self, text: &str) {
        self.u64(text.len() as u64);
        self.bytes(text.as_bytes());
    }
}

/// A meeting in the Trash, as the Trash lists it: no words.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Trashed {
    pub id: i64,
    pub started_ms: u64,
    pub title: String,
    pub origin: Origin,
    pub deleted_ms: u64,
    /// See [`trash_days_left`].
    pub days_left: u32,
}

/// The port the library is kept through. `macalla-session` implements it
/// over SQLite; a test can implement it in memory.
///
/// Edits to a meeting in the Trash are kept and come back with it: a summary
/// that finishes late, notes saved as a page closes, a title saved on blur and
/// a transcript correction all still land, and [`restore`](Self::restore)
/// brings them back with the meeting.
///
/// Every change names its meeting by id and returns whether that meeting was
/// there. One deleted in the meantime is not brought back.
pub trait MeetingStore {
    /// Keep a new meeting, with no turns, notes or summary yet, and return
    /// its id.
    fn create(&mut self, meeting: NewMeeting) -> crate::Result<i64>;

    /// Every meeting, newest first by when it started.
    fn list(&self) -> crate::Result<Vec<Listing>>;

    /// The meetings `query` matches, newest first, as [`list`](Self::list)
    /// gives them. `utc_offset_minutes` is the person's, east of UTC, for the
    /// query's days. An empty query is every meeting.
    fn search(&self, query: &MeetingQuery, utc_offset_minutes: i32) -> crate::Result<Vec<Listing>>;

    /// One meeting by id, or `None` when there is none.
    fn get(&self, id: i64) -> crate::Result<Option<Meeting>>;

    /// Add turns after the ones already kept, as a live meeting commits them.
    /// `voices` is beside `turns`: empty for none, otherwise one entry per
    /// turn. Any other length is not guessed at: no voice is kept for these
    /// turns, so a number never sits beside the wrong words.
    fn append_turns(
        &mut self,
        id: i64,
        turns: &[Turn],
        voices: &[Option<u8>],
    ) -> crate::Result<bool>;

    /// Replace every turn: a tidied transcript, or a file read again. The
    /// voices follow the same rule as in [`MeetingStore::append_turns`]; a
    /// caller that changes the number of turns passes none, and the old
    /// voices are gone with the old turns either way.
    fn replace_turns(
        &mut self,
        id: i64,
        turns: &[Turn],
        voices: &[Option<u8>],
    ) -> crate::Result<bool>;

    /// Name voice `voice` (`None` or a blank name gives it back its number)
    /// as one change: the name is kept as [`voice_name`] gives it, and when
    /// another voice is already shown as that name, in any case, or as the
    /// number this voice goes back to, the two are merged instead
    /// (every turn of this voice goes to the other, and this voice's name is
    /// dropped). `default_label` words a
    /// voice's number, as the app shows an unnamed voice. A name equal, in
    /// any case, to one of `reserved` or to a speaker some turn of the
    /// meeting has is [`VoiceNamed::Reserved`] and changes nothing. `None`
    /// is a meeting that is not there; a voice it has no turn of is an error.
    fn name_voice(
        &mut self,
        id: i64,
        voice: u8,
        name: Option<&str>,
        default_label: &dyn Fn(u8) -> String,
        reserved: &[&str],
    ) -> crate::Result<Option<VoiceNamed>>;

    /// Change who said turn `index` (counted from 0, as `turns` has them):
    /// to a voice some other turn of the meeting has, or to no voice with
    /// `None`. Only a turn that can have a voice, one of Others' or one with
    /// no speaker, can change; any other request is an error that changes
    /// nothing. A voice left with no turns loses its name.
    fn set_turn_voice(&mut self, id: i64, index: usize, voice: Option<u8>) -> crate::Result<bool>;

    /// As [`set_turn_voice`](Self::set_turn_voice), to a voice no turn has
    /// yet: one above the highest the meeting has, or 1 if it has none.
    /// Past the highest number a voice can have it is an error that changes
    /// nothing. Returns the voice the turn now has, `None` for a meeting that
    /// is not there.
    fn set_turn_new_voice(&mut self, id: i64, index: usize) -> crate::Result<Option<u8>>;

    /// Change the words of turn `index` and nothing else of the meeting: not
    /// its speaker, times, voice, or any name. A turn that is not there is an
    /// error that changes nothing; `Ok(false)` is only a meeting that is not.
    fn set_turn_text(&mut self, id: i64, index: usize, text: &str) -> crate::Result<bool>;

    /// Record when the meeting ended.
    fn finish(&mut self, id: i64, ended_ms: u64) -> crate::Result<bool>;

    /// Keep why the meeting's voices were not told apart to its end, in
    /// place of any earlier reason, or clear it with `None`.
    fn set_voices_lost(&mut self, id: i64, why: Option<VoicesLost>) -> crate::Result<bool>;

    fn set_notes(&mut self, id: i64, notes: &str) -> crate::Result<bool>;

    /// Keep a summary in place of any earlier one.
    fn set_summary(&mut self, id: i64, parts: &[SummaryPart]) -> crate::Result<bool>;

    /// Change who will do action item `item` of summary part `part` (both
    /// counted from 0, as [`Meeting::summary`] has them) to `owner`, or to
    /// nobody with `None`, and nothing else of the summary. `quote` is the
    /// item's quote as the caller showed it: a kept item with another quote is
    /// not the one that was shown (the summary was written again), and is
    /// [`OwnerChange::NoSuchItem`]. `choices` are the
    /// owners the caller offers, as a turn's speaker is written out: the
    /// meeting's people and [`YOU_SPEAKER`]. An owner not among them is
    /// [`OwnerChange::NotAChoice`]. The owner is kept as given, so a speaker
    /// renamed later does not change it, and a summary kept again with
    /// [`set_summary`](Self::set_summary) replaces it. `None` is a meeting
    /// that is not there.
    fn set_action_owner(
        &mut self,
        id: i64,
        part: usize,
        item: usize,
        quote: &str,
        owner: Option<&str>,
        choices: &[&str],
    ) -> crate::Result<Option<OwnerChange>>;

    /// Kept trimmed, as [`Meeting::title`] says.
    fn rename(&mut self, id: i64, title: &str) -> crate::Result<bool>;

    /// Move to a folder, or out of every folder with `None`. A folder's name
    /// is kept as [`folder_name`] gives it.
    fn set_folder(&mut self, id: i64, folder: Option<&str>) -> crate::Result<bool>;

    /// The folder of every meeting that has one, with its id, newest first.
    /// Reads nothing else, so it is cheap beside [`MeetingStore::list`].
    fn folders(&self) -> crate::Result<Vec<(i64, String)>>;

    /// Move a meeting to the Trash: it leaves the library, and every list,
    /// search and [`get`](Self::get), but is kept whole for
    /// [`TRASH_DAYS`] days so [`restore`](Self::restore) can bring it back.
    /// `now_ms` is the caller's clock reading. Deleting one that is not there,
    /// or is already in the Trash, is not an error and changes nothing.
    fn delete(&mut self, id: i64, now_ms: u64) -> crate::Result<()>;

    /// Bring a meeting back from the Trash, whole. `false` when there is no
    /// such meeting in the Trash.
    fn restore(&mut self, id: i64) -> crate::Result<bool>;

    /// Erase a meeting for good, in the Trash or not, and everything kept
    /// with it. One that is not there is not an error.
    fn delete_forever(&mut self, id: i64) -> crate::Result<()>;

    /// Erase every meeting in the Trash, and return how many went.
    fn empty_trash(&mut self) -> crate::Result<usize>;

    /// Erase every meeting trashed at or before `cutoff_ms`, and return how
    /// many went. Nothing to erase costs one indexed query and no scrub.
    fn purge_trash(&mut self, cutoff_ms: u64) -> crate::Result<usize>;

    /// The Trash, most recently deleted first, each with the time it has
    /// left as of `now_ms`.
    fn trash(&self, now_ms: u64) -> crate::Result<Vec<Trashed>>;

    /// The id of every meeting that has ended and is not in the Trash, oldest
    /// first, and nothing else of them: for work that visits each meeting one
    /// at a time.
    fn kept_ids(&self) -> crate::Result<Vec<i64>>;

    /// Which library this is: a random 128-bit id made the first time it is
    /// asked for and the same after, kept with the meetings. Meeting ids
    /// repeat from one library to another (after a reset, on another
    /// computer), so anything that names a meeting outside the library names
    /// the library too.
    fn library_id(&mut self) -> crate::Result<String>;
}

/// The longest name a person can give a voice, in characters.
pub const MAX_VOICE_NAME_CHARS: usize = 60;

/// A voice's name as the store keeps it: one line, with no run of spaces,
/// cut at [`MAX_VOICE_NAME_CHARS`], and no name at all when nothing is left.
pub fn voice_name(name: &str) -> Option<String> {
    one_line_name(name, MAX_VOICE_NAME_CHARS)
}

/// The longest name a folder can have, in characters.
pub const MAX_FOLDER_NAME_CHARS: usize = 60;

/// A folder's name as the store keeps it: one line, with no run of spaces,
/// cut at [`MAX_FOLDER_NAME_CHARS`], and no folder at all when nothing is
/// left. Two spellings that differ only in spaces are one folder.
pub fn folder_name(folder: Option<&str>) -> Option<String> {
    one_line_name(folder?, MAX_FOLDER_NAME_CHARS)
}

/// A name on one line, runs of whitespace as one space, cut at `max`
/// characters, or `None` when nothing is left.
fn one_line_name(name: &str, max: usize) -> Option<String> {
    let one_line = name.split_whitespace().collect::<Vec<_>>().join(" ");
    let cut: String = one_line.chars().take(max).collect();
    let cut = cut.trim_end().to_string();
    (!cut.is_empty()).then_some(cut)
}

/// Each name once, in the order first given.
pub fn people<'a>(speakers: impl IntoIterator<Item = &'a str>) -> Vec<&'a str> {
    let mut seen: Vec<&str> = Vec::new();
    for name in speakers {
        if !seen.contains(&name) {
            seen.push(name);
        }
    }
    seen
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::meeting_summary::{PartLists, PartSummary, Point, Said};

    const DAY: u64 = 24 * 60 * 60 * 1000;

    #[test]
    fn days_left_in_the_trash_counts_a_part_of_a_day_as_a_day() {
        let deleted = 5_000;
        let left = |elapsed: u64| trash_days_left(deleted, deleted + elapsed);
        assert_eq!(left(0), 30);
        assert_eq!(left(1), 30);
        assert_eq!(left(DAY), 29);
        assert_eq!(left(29 * DAY + DAY * 9 / 10), 1);
        assert_eq!(left(30 * DAY - 1), 1);
        assert_eq!(left(30 * DAY), 0);
        assert_eq!(left(31 * DAY), 0);
        // A clock set back never reads more than the whole term.
        assert_eq!(trash_days_left(deleted, 0), 30);
    }

    #[test]
    fn the_purge_cutoff_is_the_deletion_that_is_due_exactly_now() {
        let deleted = 5 * DAY;
        let now = trash_expiry_ms(deleted);
        assert_eq!(trash_cutoff_ms(now), Some(deleted));
        assert_eq!(trash_cutoff_ms(DAY), None);
        assert_eq!(trash_cutoff_ms(TRASH_DAYS * DAY), Some(0));
    }

    fn turn(speaker: Option<&str>, text: &str) -> Turn {
        Turn {
            speaker: speaker.map(str::to_string),
            start_ms: 0,
            end_ms: 0,
            text: text.to_string(),
        }
    }

    fn meeting(turns: Vec<Turn>) -> Meeting {
        Meeting {
            id: 1,
            started_ms: 0,
            ended_ms: None,
            title: String::new(),
            origin: Origin::Live,
            folder: None,
            voices: Vec::new(),
            voice_names: Default::default(),
            turns,
            notes: String::new(),
            summary: None,
            cut_short: false,
            voices_lost: None,
        }
    }

    #[test]
    fn a_recordings_fate_follows_its_pass_the_setting_and_the_week() {
        use RecordingFate::*;
        let first = 10 * DAY;
        let due = pass_audio_expiry_ms(first);
        let waiting = PassState::NotRun {
            waiting_since_ms: first,
        };
        let failed = |runs| PassState::Failed {
            runs,
            first_failed_ms: first,
            waiting_since_ms: first,
        };
        // Waiting a day before its first run failed: the week counts from
        // the earlier of the two.
        let failed_late = PassState::Failed {
            runs: 1,
            first_failed_ms: first,
            waiting_since_ms: first - DAY,
        };
        // (state, keep_on, now, fate), each row's fate from the rule.
        let rows = [
            (waiting, false, first, RunPass),
            (waiting, false, due - 1, RunPass),
            (waiting, false, due, DeleteAudio),
            (waiting, true, due + DAY, RunPass),
            (PassState::Done, false, first, DeleteAudio),
            (PassState::Done, true, due, KeepAudio),
            (failed(1), false, first, RetryPass),
            (failed(PASS_RETRIES), false, due - 1, RetryPass),
            (failed(PASS_RETRIES + 1), false, first, KeepAudio),
            (failed(1), false, due, DeleteAudio),
            (failed(PASS_RETRIES + 1), false, due + DAY, DeleteAudio),
            (failed(1), true, due, RetryPass),
            (failed(PASS_RETRIES + 1), true, due + DAY, KeepAudio),
            (failed(PASS_RETRIES + 1), true, first, KeepAudio),
            (failed_late, false, due - DAY - 1, RetryPass),
            (failed_late, false, due - DAY, DeleteAudio),
        ];
        for (state, keep_on, now, fate) in rows {
            assert_eq!(
                recording_fate(state, keep_on, now),
                fate,
                "{state:?}, keep_on {keep_on}, at {now}"
            );
        }
        assert_eq!(due, first + 7 * DAY);
        assert_eq!(pass_audio_due_ms(waiting), Some(due));
        assert_eq!(pass_audio_due_ms(failed_late), Some(due - DAY));
        assert_eq!(pass_audio_due_ms(PassState::Done), None);
    }

    #[test]
    fn a_transcripts_mark_changes_with_what_the_person_changes_and_nothing_else() {
        let kept = || {
            let mut m = meeting(vec![
                turn(Some("You"), "we ship on friday"),
                turn(Some("Others"), "agreed"),
            ]);
            m.voices = vec![None, Some(1)];
            m
        };
        let mark = transcript_mark(&kept());
        assert_eq!(
            transcript_mark(&kept()),
            mark,
            "the same meeting, the same mark"
        );

        type Change = fn(&mut Meeting);
        let changed: [(&str, Change); 6] = [
            ("words", |m| m.turns[0].text = "we ship on monday".into()),
            ("a speaker", |m| m.turns[1].speaker = None),
            ("a time", |m| m.turns[1].start_ms = 5),
            ("a voice", |m| m.voices[1] = Some(2)),
            ("a voice's name", |m| {
                m.voice_names.insert(1, "Ana".into());
            }),
            ("a summary", |m| m.summary = Some(Vec::new())),
        ];
        for (what, change) in changed {
            let mut m = kept();
            change(&mut m);
            assert_ne!(transcript_mark(&m), mark, "{what} changes the mark");
        }
        // Words moved from one turn to the next are a change too.
        let mut moved = kept();
        moved.turns[0].text = "we ship on".into();
        moved.turns[1].text = "friday agreed".into();
        assert_ne!(transcript_mark(&moved), mark);

        let mut other = kept();
        other.notes = "Ask about the budget.".into();
        other.title = "Launch".into();
        other.folder = Some("Clients".into());
        assert_eq!(
            transcript_mark(&other),
            mark,
            "notes, title and folder are not the transcript"
        );
    }

    #[test]
    fn a_transcripts_mark_changes_with_anything_in_its_summary() {
        use crate::meeting_summary::ActionItem;
        let summarised = || {
            let mut m = meeting(vec![turn(Some("You"), "Ana ships the parser")]);
            m.summary = Some(vec![SummaryPart {
                start_ms: 0,
                end_ms: 5_000,
                lists: Some(PartLists {
                    action_items: vec![ActionItem {
                        text: "Ship the parser".into(),
                        quote: "ships the parser".into(),
                        owner: None,
                        said: None,
                    }],
                    ..PartLists::default()
                }),
            }]);
            m
        };
        let mark = transcript_mark(&summarised());
        fn item(m: &mut Meeting) -> &mut ActionItem {
            &mut m.summary.as_mut().unwrap()[0]
                .lists
                .as_mut()
                .unwrap()
                .action_items[0]
        }
        type Change = fn(&mut ActionItem);
        let changed: [(&str, Change); 3] = [
            ("an owner", |i| i.owner = Some("Ana".into())),
            ("a quote", |i| i.quote = "the parser".into()),
            ("an item's words", |i| i.text = "Ship the lexer".into()),
        ];
        for (what, change) in changed {
            let mut m = summarised();
            change(item(&mut m));
            assert_ne!(transcript_mark(&m), mark, "{what} changes the mark");
        }
    }

    #[test]
    fn people_are_listed_once_in_the_order_they_first_spoke() {
        let m = meeting(vec![
            turn(Some("Others"), "hello"),
            turn(Some("You"), "hi"),
            turn(None, "music"),
            turn(Some("Others"), "so"),
        ]);
        assert_eq!(m.people(), vec!["Others", "You"]);
    }

    #[test]
    fn a_meeting_with_no_named_speakers_has_no_people() {
        assert!(meeting(vec![turn(None, "words")]).people().is_empty());
    }

    #[test]
    fn a_folder_name_is_trimmed_and_a_blank_one_is_no_folder() {
        assert_eq!(folder_name(Some("  Clients ")), Some("Clients".into()));
        assert_eq!(folder_name(Some("   ")), None);
        assert_eq!(folder_name(Some("")), None);
        assert_eq!(folder_name(None), None);
    }

    #[test]
    fn a_folder_name_is_one_line_with_no_run_of_spaces_and_is_cut() {
        assert_eq!(
            folder_name(Some(" Team \t  A\nB ")),
            Some("Team A B".into())
        );
        let long = "é".repeat(MAX_FOLDER_NAME_CHARS + 10);
        let cut = folder_name(Some(&long)).unwrap();
        assert_eq!(cut.chars().count(), MAX_FOLDER_NAME_CHARS);
        let spaced = format!("{} tail", "a".repeat(MAX_FOLDER_NAME_CHARS - 1));
        assert_eq!(
            folder_name(Some(&spaced)).unwrap(),
            "a".repeat(MAX_FOLDER_NAME_CHARS - 1),
            "a cut never leaves a trailing space"
        );
    }

    #[test]
    fn a_part_that_failed_is_kept_without_lists() {
        let lists = PartLists {
            key_points: vec![Point {
                text: "Launch moves".into(),
                quote: "we move the launch".into(),
                said: Some(Said {
                    turn: 0,
                    start_ms: 5,
                }),
            }],
            ..PartLists::default()
        };
        let ok = PartSummary {
            start_ms: 0,
            end_ms: 10,
            lists: Ok(lists.clone()),
        };
        let failed = PartSummary {
            start_ms: 10,
            end_ms: 20,
            lists: Err(crate::Error::Enhance {
                backend: "text model",
                message: "timed out".into(),
            }),
        };
        assert_eq!(
            SummaryPart::from_part(&ok),
            SummaryPart {
                start_ms: 0,
                end_ms: 10,
                lists: Some(lists)
            }
        );
        assert_eq!(SummaryPart::from_part(&failed).lists, None);
    }

    #[test]
    fn a_kept_summary_is_out_of_date_by_the_notes_its_first_summarised_part_was_sent() {
        let part = |notes: &str, ok: bool| SummaryPart {
            start_ms: 0,
            end_ms: 1,
            lists: ok.then(|| PartLists {
                notes: crate::meeting_summary::NotesSent {
                    text: notes.to_string(),
                    shortened: false,
                },
                ..PartLists::default()
            }),
        };
        // The failed first part says nothing; the second does.
        let kept = vec![part("", false), part("budget", true)];
        assert!(!summary_notes_out_of_date(&kept, "budget"));
        assert!(summary_notes_out_of_date(&kept, "budget, then dates"));
        assert!(!summary_notes_out_of_date(&[part("", false)], "anything"));
        assert!(!summary_notes_out_of_date(&[], "anything"));
    }

    #[test]
    fn a_voice_name_is_one_trimmed_line_of_bounded_length_or_none() {
        assert_eq!(voice_name("  Priya \n Nair "), Some("Priya Nair".into()));
        assert_eq!(voice_name("   "), None);
        assert_eq!(voice_name(""), None);
        let long = "é".repeat(MAX_VOICE_NAME_CHARS + 20);
        assert_eq!(
            voice_name(&long).unwrap().chars().count(),
            MAX_VOICE_NAME_CHARS
        );
    }
}
