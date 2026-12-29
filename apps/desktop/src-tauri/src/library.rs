// SPDX-License-Identifier: MIT
//! The meetings library in the desktop app: the store, opened once in the
//! app data folder, and the commands the Meetings page reads it through.
//!
//! The store and its rules are `macalla_session::meetings`; this module only
//! opens it, says what it holds in the page's terms, and logs what fails. The
//! Files page keeps a meeting here as it makes one (`files.rs`), so a meeting
//! outlives the page and the app.

use std::sync::{Arc, Mutex};

use macalla_core::meeting_search::MeetingQuery;
use macalla_core::meetings::{
    Listing, Meeting, MeetingStore, NewMeeting, Origin, OwnerChange, Person, SummaryPart,
    VoicesLost,
};
use macalla_core::vtt::Turn;
use macalla_session::meeting::HeardMeeting;
use macalla_session::meetings::SqliteMeetings;
use serde::Serialize;
use tauri::{AppHandle, Manager, State, Wry};

use crate::command_error::CommandError;
use crate::files::{kept_part_views, turn_views, PartView, TurnView};

/// The library's file, beside History's in the app data folder.
pub const FILE_NAME: &str = "meetings.sqlite";

/// The library, or nothing when its file could not be opened: meetings are
/// then not kept, and the page says so when it asks.
#[derive(Clone, Default)]
pub struct Library(Arc<Mutex<Option<SqliteMeetings>>>);

impl Library {
    pub fn open(app: &AppHandle<Wry>) -> Self {
        let store = app
            .path()
            .app_data_dir()
            .map_err(|e| e.to_string())
            .and_then(|dir| SqliteMeetings::open(&dir.join(FILE_NAME)).map_err(|e| e.to_string()));
        match store {
            Ok(store) => Self(Arc::new(Mutex::new(Some(store)))),
            Err(e) => {
                tracing::error!(error = %e, "the meetings library is off: its store could not be opened");
                Self::default()
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn in_memory_for_test() -> Self {
        Self(Arc::new(Mutex::new(Some(
            SqliteMeetings::in_memory().unwrap(),
        ))))
    }

    /// Run `f` on the store, for other modules' tests.
    #[cfg(test)]
    pub(crate) fn store_for_test<T>(
        &self,
        f: impl FnOnce(&mut SqliteMeetings) -> macalla_core::Result<T>,
    ) -> Option<T> {
        self.with("test", f)
    }

    /// Every meeting kept, whole, oldest first: for other modules' tests.
    #[cfg(test)]
    pub(crate) fn kept_for_test(&self) -> Vec<Meeting> {
        let mut ids: Vec<i64> = self
            .with("list", |s| s.list())
            .unwrap_or_default()
            .into_iter()
            .map(|l| l.id)
            .collect();
        ids.reverse();
        ids.into_iter()
            .filter_map(|id| self.with("read", |s| s.get(id)).flatten())
            .collect()
    }

    /// Run `f` on the store. `None` when there is no store, its lock is
    /// poisoned, or `f` failed, which is logged as `doing`.
    fn with<T>(
        &self,
        doing: &str,
        f: impl FnOnce(&mut SqliteMeetings) -> macalla_core::Result<T>,
    ) -> Option<T> {
        let mut guard = self.0.lock().ok()?;
        let store = guard.as_mut()?;
        match f(store) {
            Ok(value) => Some(value),
            Err(error) => {
                tracing::warn!(%error, "the meetings library could not {doing}");
                None
            }
        }
    }

    /// Like [`Library::with`], for a command: a sentence when it fails.
    fn command<T>(
        &self,
        doing: &str,
        f: impl FnOnce(&mut SqliteMeetings) -> macalla_core::Result<T>,
    ) -> Result<T, CommandError> {
        self.with(doing, f)
            .ok_or_else(|| crate::meeting_words::LIBRARY_UNAVAILABLE.into())
    }

    /// Like [`Library::command`], for a change to who spoke: a refused
    /// request (a speaker or line the meeting no longer has) and a library
    /// that is off both say [`crate::meeting_words::SPEAKER_NOT_CHANGED`].
    fn speakers<T>(
        &self,
        doing: &str,
        f: impl FnOnce(&mut SqliteMeetings) -> macalla_core::Result<T>,
    ) -> Result<T, CommandError> {
        self.with(doing, f)
            .ok_or_else(|| crate::meeting_words::SPEAKER_NOT_CHANGED.into())
    }

    /// Keep a meeting whole, with nothing to say of its voices, and return
    /// its id: [`Library::keep_noting`] for a test's meeting.
    #[cfg(test)]
    pub(crate) fn keep(
        &self,
        origin: Origin,
        started_ms: u64,
        ended_ms: u64,
        turns: &[Turn],
        voices: &[Option<u8>],
    ) -> Option<i64> {
        self.keep_noting(origin, started_ms, ended_ms, (turns, voices), None)
    }

    /// [`Library::keep`], with why its voices were not told apart to its end
    /// when they were not ([`macalla_core::meetings::NewMeeting::voices_lost`]).
    pub(crate) fn keep_noting(
        &self,
        origin: Origin,
        started_ms: u64,
        ended_ms: u64,
        heard: (&[Turn], &[Option<u8>]),
        voices_lost: Option<VoicesLost>,
    ) -> Option<i64> {
        self.keep_whole(origin, started_ms, ended_ms, heard, (false, voices_lost))
    }

    /// [`Library::keep_noting`] for a live meeting Macalla closed on while it
    /// recorded, kept from what was saved: marked as cut short, for good.
    pub(crate) fn keep_cut_short(
        &self,
        started_ms: u64,
        ended_ms: u64,
        heard: (&[Turn], &[Option<u8>]),
        voices_lost: Option<VoicesLost>,
    ) -> Option<i64> {
        self.keep_whole(
            Origin::Live,
            started_ms,
            ended_ms,
            heard,
            (true, voices_lost),
        )
    }

    fn keep_whole(
        &self,
        origin: Origin,
        started_ms: u64,
        ended_ms: u64,
        (turns, voices): (&[Turn], &[Option<u8>]),
        (cut_short, voices_lost): (bool, Option<VoicesLost>),
    ) -> Option<i64> {
        let title = match &origin {
            Origin::Live => String::new(),
            Origin::File { name } | Origin::Import { name, .. } => name.clone(),
        };
        self.with("keep a meeting", |store| {
            macalla_session::meetings::keep_whole(
                store,
                NewMeeting {
                    started_ms,
                    title,
                    origin,
                    folder: None,
                    cut_short,
                    voices_lost,
                },
                turns,
                voices,
                ended_ms,
            )
        })
        .inspect(|id| crate::meeting_copy::changed(*id))
    }

    /// Import the Otter transcript at `path` as a meeting ending at `now_ms`
    /// ([`macalla_session::import`]). A file the library has already is not
    /// kept again, and the view says so.
    pub(crate) fn import_transcript(
        &self,
        path: &std::path::Path,
        now_ms: u64,
    ) -> Result<ImportView, CommandError> {
        use macalla_session::import::{keep, prepare, Imported};
        use macalla_session::summary::ImportSource;
        let unavailable = || CommandError::from(crate::meeting_words::LIBRARY_UNAVAILABLE);
        // Read, parsed and hashed before the library is locked: only the
        // check and the keep hold it.
        let prepared = prepare(path, ImportSource::Otter)?;
        let mut guard = self.0.lock().map_err(|_| unavailable())?;
        let store = guard.as_mut().ok_or_else(unavailable)?;
        let imported = keep(store, prepared, now_ms)?;
        drop(guard);
        Ok(match imported {
            Imported::Kept(id) => {
                crate::meeting_copy::changed(id);
                ImportView {
                    id,
                    kept: true,
                    notice: None,
                }
            }
            Imported::AlreadyThere(id) => ImportView {
                id,
                kept: false,
                notice: Some(crate::meetings_words::ALREADY_IMPORTED),
            },
        })
    }

    /// Keep the notes written during a meeting just kept, in place of any.
    /// Whether they were kept.
    pub(crate) fn set_notes(&self, id: i64, notes: &str) -> bool {
        let kept = self
            .with("keep notes", |store| store.set_notes(id, notes))
            .unwrap_or(false);
        if kept {
            crate::meeting_copy::changed(id);
        }
        kept
    }

    /// The live meeting that ended at exactly `ended_ms`, if one did:
    /// `Some(None)` when none did, `None` when the library cannot say.
    pub(crate) fn live_ended_at(&self, ended_ms: u64) -> Option<Option<i64>> {
        self.with("list meetings", |store| store.list())
            .map(|listings| {
                listings
                    .into_iter()
                    .find(|l| l.origin == Origin::Live && l.ended_ms == Some(ended_ms))
                    .map(|l| l.id)
            })
    }

    /// The live meeting that started at exactly `started_ms`, if one did:
    /// `Some(None)` when none did, `None` when the library cannot say.
    pub(crate) fn live_started_at(&self, started_ms: u64) -> Option<Option<i64>> {
        self.with("list meetings", |store| store.list())
            .map(|listings| {
                listings
                    .into_iter()
                    .find(|l| l.origin == Origin::Live && l.started_ms == started_ms)
                    .map(|l| l.id)
            })
    }

    /// Keep one corrected turn's words, and nothing else of the meeting.
    pub(crate) fn set_turn_text(&self, id: i64, index: usize, text: &str) {
        self.with("keep a correction", |store| {
            store.set_turn_text(id, index, text)
        });
        crate::meeting_copy::changed(id);
    }

    /// Where meeting `id` is: `Some(None)` once it is erased for good (or
    /// never was), and `None` when the library cannot say (it is off, or
    /// the read failed), which a caller must never take as erased.
    pub(crate) fn whereabouts(
        &self,
        id: i64,
    ) -> Option<Option<macalla_session::meetings::Whereabouts>> {
        self.with("look for a meeting", |store| store.whereabouts(id))
    }

    /// Meeting `id`, or `None` when it is not there.
    pub(crate) fn meeting(&self, id: i64) -> Result<Option<Meeting>, CommandError> {
        self.command("read a meeting", |store| store.get(id))
    }

    /// Whether the library's store is open.
    pub(crate) fn is_open(&self) -> bool {
        self.0.lock().is_ok_and(|store| store.is_some())
    }

    /// The meetings a question across `folder`, or every meeting, is sent,
    /// with their lines ([`macalla_session::library_ask::pick`]). The lock is
    /// taken for each search and each meeting read, not for the whole pick,
    /// so the library's other commands are not held up behind it.
    pub(crate) fn pick_for_question(
        &self,
        folder: Option<&str>,
        question: &macalla_core::meeting_ask::Question,
        utc_offset_minutes: i32,
    ) -> Result<macalla_session::library_ask::Pick, CommandError> {
        let unreadable = || macalla_core::Error::Meetings("the library could not be read".into());
        macalla_session::library_ask::pick(
            &mut |query| {
                self.with("search meetings for a question", |store| {
                    store.transcript_search_ids(query, utc_offset_minutes)
                })
                .ok_or_else(unreadable)
            },
            &mut |id| {
                self.with("read a meeting for a question", |store| store.get(id))
                    .ok_or_else(unreadable)
            },
            folder,
            question,
        )
        .map_err(|_| crate::meeting_words::LIBRARY_UNAVAILABLE.into())
    }

    /// [`library_follow_up`]: the draft for meeting `id`, if it has one.
    pub(crate) fn follow_up(&self, id: i64) -> Result<Option<String>, CommandError> {
        Ok(self
            .meeting(id)?
            .and_then(|meeting| meeting.summary)
            .and_then(|parts| follow_up_text(&parts)))
    }

    /// Put a pass's turns and voices in place of meeting `id`'s, only while
    /// the meeting's transcript still has the mark `baseline` it had when
    /// the pass was due ([`macalla_core::meetings::transcript_mark`]): read
    /// and written under the one lock, so an edit cannot land between the
    /// check and the write.
    ///
    /// A pass that heard no voices, because its separator failed, it had
    /// none, or it placed no turn, does not take the place of a meeting that
    /// has some: the voices
    /// are beside the live turns, one each, and the pass's turns are not
    /// those, so neither goes in ([`PassApplied::LiveVoicesKept`]), and any
    /// reason the meeting kept stands. On a meeting with no voice it goes
    /// in, and when its separator failed the meeting keeps why its voices
    /// were lost. A pass that told the voices apart clears any reason the
    /// meeting kept. The turns and the reason are one write.
    pub(crate) fn replace_turns_unless_changed(
        &self,
        id: i64,
        baseline: u64,
        heard: &HeardMeeting,
    ) -> PassApplied {
        let (turns, voices) = (&heard.meeting.turns, &heard.meeting.voices);
        let voices_lost = heard.separation_dropped.map(VoicesLost::from);
        let applied = self
            .with("put a meeting heard again in place", |store| {
                let Some(kept) = store.get(id)? else {
                    return Ok(PassApplied::Gone);
                };
                if macalla_core::meetings::transcript_mark(&kept) != baseline {
                    return Ok(PassApplied::Changed);
                }
                let heard_voices = voices.iter().any(Option::is_some);
                if !heard_voices && kept.voices.iter().any(Option::is_some) {
                    return Ok(PassApplied::LiveVoicesKept);
                }
                // Told apart: any reason kept is no longer true. Not heard:
                // why. Neither (no separator ran, or none placed): as it was.
                if voices_lost.is_some() || heard_voices {
                    store.replace_turns_noting(id, turns, voices, voices_lost)?;
                } else {
                    store.replace_turns(id, turns, voices)?;
                }
                // Read under the same lock, so no edit lands in between.
                Ok(match store.get(id)? {
                    Some(now) => {
                        PassApplied::Applied(macalla_core::meetings::transcript_mark(&now))
                    }
                    None => PassApplied::Gone,
                })
            })
            .unwrap_or(PassApplied::Failed);
        if matches!(applied, PassApplied::Applied(_)) {
            crate::meeting_copy::changed(id);
        }
        applied
    }

    /// Keep a summary in place of any earlier one.
    pub(crate) fn keep_summary(&self, id: i64, parts: &[SummaryPart]) {
        self.with("keep a summary", |store| store.set_summary(id, parts));
        crate::meeting_copy::changed(id);
    }

    /// The id of every meeting that has ended, for the Markdown copy.
    pub(crate) fn kept_ids(&self) -> Vec<i64> {
        self.with("list kept meetings", |store| store.kept_ids())
            .unwrap_or_default()
    }

    /// Which library this is, for the Markdown copy's files.
    pub(crate) fn library_id(&self) -> Option<String> {
        self.with("read the library's id", |store| store.library_id())
    }
}

/// What importing a transcript came to ([`library_import_transcript`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ImportView {
    /// The meeting: the one just kept, or the one that already had the file.
    pub id: i64,
    /// Kept just now, so the page starts its summary; `false` when the
    /// library had it already, which is not summarised again.
    pub kept: bool,
    /// What the page says under the button, when it says anything.
    pub notice: Option<&'static str>,
}

/// What [`Library::replace_turns_unless_changed`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PassApplied {
    /// The pass's turns are the meeting's now, and this is its transcript
    /// mark after they went in.
    Applied(u64),
    /// The pass heard no voices (its separator failed, it had none, or it
    /// placed no turn) and the meeting has some: its live turns and voices
    /// stand.
    LiveVoicesKept,
    /// The person changed the meeting since: its turns stand.
    Changed,
    /// The meeting is not there.
    Gone,
    /// The library could not say, or could not write; logged.
    Failed,
}

/// A meeting as the library lists it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ListingView {
    pub id: i64,
    pub started_ms: u64,
    pub ended_ms: Option<u64>,
    /// As the page shows it: the meeting's own, or the catalogue's name for
    /// an untitled live meeting.
    pub title: String,
    pub live: bool,
    pub folder: Option<String>,
    /// As the page shows them, through the catalogue.
    pub people: Vec<String>,
    pub has_summary: bool,
    /// Macalla closed while it recorded, so its last part may be missing.
    pub cut_short: bool,
    /// Its voices were not told apart to its end, for whatever reason: the
    /// list marks it, and its page says why.
    pub voices_lost: bool,
}

/// One meeting, whole, as its page shows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LibraryMeetingView {
    pub id: i64,
    pub started_ms: u64,
    pub ended_ms: Option<u64>,
    pub title: String,
    pub live: bool,
    pub folder: Option<String>,
    pub people: Vec<String>,
    pub turns: Vec<TurnView>,
    /// The voice number of each turn, beside `turns`, `None` where none was
    /// told apart. Numbers only: the page words them in a later change.
    pub voices: Vec<Option<u8>>,
    /// The meeting's speakers by voice number, as the page offers them to
    /// rename, merge and give to a line: each with what it is shown as.
    pub speakers: Vec<SpeakerView>,
    pub notes: String,
    pub summary: Option<Vec<PartView>>,
    /// The notes now are not the notes the summary was written from. The page
    /// says so above the summary (`LibraryWordsView::summary_notes_changed`)
    /// and offers Summarise again.
    pub summary_out_of_date: bool,
    /// Who an action item can be given to, besides nobody: the meeting's
    /// people as their lines are written out, and the person, never Others.
    pub owner_choices: Vec<OwnerChoiceView>,
    /// Macalla closed while it recorded, so its last part may be missing.
    pub cut_short: bool,
    /// Why its voices were not told apart to its end, a sentence; `None`
    /// when they were, or there were none to tell apart.
    pub voices_lost: Option<&'static str>,
    /// Where an imported meeting came from, a sentence; `None` for every
    /// other meeting.
    pub imported: Option<&'static str>,
    /// The meeting's transcript mark as this view was read
    /// ([`macalla_core::meetings::transcript_mark`]), as text because a page
    /// number cannot hold every `u64`. The page sends it back with each
    /// change to who spoke, and a meeting changed since (heard again, which
    /// renumbers voices and lines, or edited elsewhere) refuses the change.
    pub mark: String,
}

/// One owner an action item can be given.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct OwnerChoiceView {
    /// As the summary keeps it, and as the page passes it back.
    pub owner: String,
    /// As the page shows it.
    pub label: String,
}

/// The owners an action item of a meeting with these `turns` can be given:
/// each speaker once as a turn is written out (a voice by its name, else its
/// number's label), in the order they first spoke, then the person if they
/// did not speak. Others is never one: it is not one person.
fn owner_choices(turns: &[TurnView]) -> Vec<String> {
    let mut choices: Vec<String> =
        macalla_core::meetings::people(turns.iter().filter_map(TurnView::spoken_by))
            .into_iter()
            .filter(|name| *name != macalla_session::live_meeting::OTHERS)
            .map(str::to_string)
            .collect();
    let you = macalla_core::meetings::YOU_SPEAKER;
    if !choices.iter().any(|c| c == you) {
        choices.push(you.to_string());
    }
    choices
}

/// One voice of a meeting.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SpeakerView {
    pub voice: u8,
    /// Its name, else "Speaker {n}", as the page shows it.
    pub label: String,
    /// The person has named it: the box to rename it starts with the name,
    /// not empty.
    pub named: bool,
}

pub(crate) fn title(title: &str, origin: &Origin) -> String {
    match (title.is_empty(), origin) {
        (false, _) => title.to_string(),
        (true, Origin::Live) => crate::meeting_words::NAME.to_string(),
        (true, Origin::File { name } | Origin::Import { name, .. }) => name.clone(),
    }
}

/// A voice as the page shows it: its name, else "Speaker {n}".
fn voice_shown(voice: u8, name: Option<&str>) -> String {
    name.map_or_else(|| crate::meeting_words::voice_label(voice), str::to_string)
}

/// The people of a listed meeting as the lines of its page show them, each
/// once, in the order they first spoke.
fn listed_people(people: &[Person]) -> Vec<String> {
    let mut shown: Vec<String> = Vec::new();
    for person in people {
        let label = match person {
            Person::Speaker(name) => crate::meeting_words::speaker(name),
            Person::Voice { voice, name } => voice_shown(*voice, name.as_deref()),
        };
        if !shown.contains(&label) {
            shown.push(label);
        }
    }
    shown
}

fn listing_view(listing: Listing) -> ListingView {
    ListingView {
        id: listing.id,
        started_ms: listing.started_ms,
        ended_ms: listing.ended_ms,
        title: title(&listing.title, &listing.origin),
        live: listing.origin == Origin::Live,
        folder: listing.folder,
        people: listed_people(&listing.people),
        has_summary: listing.has_summary,
        cut_short: listing.cut_short,
        voices_lost: listing.voices_lost.is_some(),
    }
}

fn meeting_view(meeting: Meeting) -> LibraryMeetingView {
    let mark = macalla_core::meetings::transcript_mark(&meeting).to_string();
    let live = meeting.origin == Origin::Live;
    let turns = turn_views(meeting.turns, &meeting.voices, &meeting.voice_names, live);
    // Who spoke, each once, as the lines show them: a voice by its name.
    let people =
        macalla_core::meetings::people(turns.iter().filter_map(|turn| turn.label.as_deref()))
            .into_iter()
            .map(str::to_string)
            .collect();
    let mut voices: Vec<u8> = meeting.voices.iter().flatten().copied().collect();
    voices.sort_unstable();
    voices.dedup();
    let speakers = voices
        .into_iter()
        .map(|voice| SpeakerView {
            voice,
            label: meeting
                .voice_names
                .get(&voice)
                .cloned()
                .unwrap_or_else(|| crate::meeting_words::voice_label(voice)),
            named: meeting.voice_names.contains_key(&voice),
        })
        .collect();
    let summary = meeting
        .summary
        .as_deref()
        .map(|parts| kept_part_views(parts, &turns));
    let summary_out_of_date = meeting.summary.as_deref().is_some_and(|parts| {
        macalla_core::meetings::summary_notes_out_of_date(parts, &meeting.notes)
    });
    let owner_choices = owner_choices(&turns)
        .into_iter()
        .map(|owner| OwnerChoiceView {
            label: crate::meeting_words::speaker(&owner),
            owner,
        })
        .collect();
    LibraryMeetingView {
        id: meeting.id,
        started_ms: meeting.started_ms,
        ended_ms: meeting.ended_ms,
        title: title(&meeting.title, &meeting.origin),
        live,
        folder: meeting.folder,
        people,
        turns,
        voices: meeting.voices,
        speakers,
        summary_out_of_date,
        notes: meeting.notes,
        summary,
        owner_choices,
        cut_short: meeting.cut_short,
        voices_lost: meeting.voices_lost.map(crate::meetings_words::voices_lost),
        imported: match meeting.origin {
            Origin::Import { from, .. } => Some(crate::meetings_words::imported(from)),
            Origin::Live | Origin::File { .. } => None,
        },
        mark,
    }
}

/// The Meetings page's words, and the sidebar's Start meeting button's, from
/// `library_words`. The page shows these and writes none of its own.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LibraryWordsView {
    /// The speakers a live meeting's people are shown as, so the page can
    /// tell the person from the others.
    pub you: String,
    pub others: String,
    /// Beside a meeting cut short in the list, and on its page.
    pub cut_short_mark: &'static str,
    pub cut_short: &'static str,
    /// Beside a meeting in the list whose voices were not told apart.
    pub voices_lost_mark: &'static str,
    pub start: &'static str,
    pub recording: &'static str,
    pub today: &'static str,
    pub yesterday: &'static str,
    pub empty: &'static str,
    pub search_field: &'static str,
    pub search_hint: &'static str,
    pub search_none: &'static str,
    pub folder_add: &'static str,
    pub folder_field: &'static str,
    pub folder_none: &'static str,
    pub folder_new: &'static str,
    pub folder_name_field: &'static str,
    pub folder_save: &'static str,
    pub folder_cancel: &'static str,
    pub folder_lede: &'static str,
    /// `{count}`, whole minutes.
    pub minutes: &'static str,
    pub loading: &'static str,
    pub gone: &'static str,
    pub back: &'static str,
    pub title_field: &'static str,
    pub tab_transcript: &'static str,
    pub tab_notes: &'static str,
    pub tab_summary: &'static str,
    pub tab_ask: &'static str,
    pub ask_lede: &'static str,
    pub ask_field: &'static str,
    /// The most characters a question holds, as the data for the box's limit.
    pub ask_max_chars: String,
    /// `{provider}`.
    pub ask_with: &'static str,
    pub ask_needs_provider: &'static str,
    pub ask_suggest_decided: &'static str,
    pub ask_suggest_agreed: &'static str,
    pub ask_suggest_open: &'static str,
    pub ask_suggest_dates: &'static str,
    pub asking: &'static str,
    pub ask_quotes: &'static str,
    /// `{provider}`, `{part}` and `{of}`.
    pub asking_part: &'static str,
    /// The card that asks across meetings: its heading, and its sentence for
    /// every meeting and, with `{folder}`, for one folder.
    pub ask_library_heading: &'static str,
    pub ask_library_lede: &'static str,
    /// `{folder}` and `{count}`; the library's lede has `{count}` too.
    pub ask_folder_lede: &'static str,
    /// The most meetings a question across them is sent, as the data for
    /// `{count}` in the ledes.
    pub ask_max_meetings: String,
    /// `{meeting}`, `{quote}` and `{said}`.
    pub ask_library_point_source: &'static str,
    /// `{provider}`, `{meeting}` and `{of}`.
    pub asking_meeting: &'static str,
    /// `{question}`: a question waiting for the one being answered.
    pub ask_next: &'static str,
    /// `{meeting}`.
    pub ask_read_one: &'static str,
    pub no_transcript: &'static str,
    pub notes_field: &'static str,
    pub no_summary: &'static str,
    pub summarise: &'static str,
    /// `{provider}`.
    pub summarise_with: &'static str,
    pub summarising: &'static str,
    pub summarising_part: &'static str,
    pub summary_stop: &'static str,
    pub follow_up: &'static str,
    pub follow_up_lede: &'static str,
    pub follow_up_none: &'static str,
    pub follow_up_field: &'static str,
    pub none: &'static str,
    /// Above a summary written before the person's notes last changed.
    pub summary_notes_changed: &'static str,
    /// Above a summary written from only the start of notes that were too long.
    pub notes_shortened: &'static str,
    /// Above a summary: what each quote promises.
    pub summary_quotes: &'static str,
    pub key_points: &'static str,
    pub decisions: &'static str,
    pub action_items: &'static str,
    pub copy: &'static str,
    pub copied: &'static str,
    pub delete: &'static str,
    pub delete_ask: &'static str,
    pub delete_confirm: &'static str,
    pub delete_keep: &'static str,
    /// Whole days a meeting stays in the Trash, as the data for `{days}`.
    pub trash_days: String,
    pub trash: &'static str,
    /// `{days}`.
    pub trash_lede: &'static str,
    pub trash_empty: &'static str,
    pub trash_left_one: &'static str,
    /// `{days}`.
    pub trash_left_many: &'static str,
    pub trash_left_none: &'static str,
    pub trash_restore: &'static str,
    pub trash_delete_now: &'static str,
    pub trash_delete_ask: &'static str,
    pub trash_delete_confirm: &'static str,
    pub trash_empty_button: &'static str,
    pub trash_empty_ask: &'static str,
    pub trash_empty_confirm: &'static str,
    pub finish: &'static str,
    pub discard: &'static str,
    pub starting: &'static str,
    pub stopping: &'static str,
    pub speaker_edit: &'static str,
    pub speaker_name_field: &'static str,
    pub speaker_rename: &'static str,
    pub speaker_cancel: &'static str,
    pub speakers_hint: &'static str,
    pub speaker_editing_hint: &'static str,
    pub line_speaker: &'static str,
    pub line_speaker_field: &'static str,
    pub new_speaker: &'static str,
    pub owner_field: &'static str,
    pub owner_none: &'static str,
    pub import_heading: &'static str,
    pub import_lede: &'static str,
    pub import_button: &'static str,
    /// `{provider}`.
    pub import_summary_with: &'static str,
    pub import_no_summary: &'static str,
}

/// The Meetings page's words.
#[tauri::command]
pub fn library_words() -> LibraryWordsView {
    use crate::meeting_words as shared;
    use crate::meetings_words as w;
    LibraryWordsView {
        you: shared::speaker(macalla_session::live_meeting::YOU),
        others: shared::speaker(macalla_session::live_meeting::OTHERS),
        cut_short_mark: w::CUT_SHORT_MARK,
        cut_short: w::CUT_SHORT,
        voices_lost_mark: w::VOICES_LOST_MARK,
        start: w::START,
        recording: w::RECORDING,
        today: w::TODAY,
        yesterday: w::YESTERDAY,
        empty: w::EMPTY,
        search_field: w::SEARCH_FIELD,
        search_hint: w::SEARCH_HINT,
        search_none: w::SEARCH_NONE,
        folder_add: w::FOLDER_ADD,
        folder_field: w::FOLDER_FIELD,
        folder_none: w::FOLDER_NONE,
        folder_new: w::FOLDER_NEW,
        folder_name_field: w::FOLDER_NAME_FIELD,
        folder_save: w::FOLDER_SAVE,
        folder_cancel: w::FOLDER_CANCEL,
        folder_lede: w::FOLDER_LEDE,
        minutes: w::MINUTES,
        loading: w::LOADING,
        gone: w::GONE,
        back: w::BACK,
        title_field: w::TITLE_FIELD,
        tab_transcript: w::TAB_TRANSCRIPT,
        tab_notes: w::TAB_NOTES,
        tab_summary: w::TAB_SUMMARY,
        tab_ask: w::TAB_ASK,
        ask_lede: w::ASK_LEDE,
        ask_field: w::ASK_FIELD,
        ask_max_chars: macalla_core::meeting_ask::QUESTION_MAX_CHARS.to_string(),
        ask_with: w::ASK_WITH,
        ask_needs_provider: w::ASK_NEEDS_PROVIDER,
        ask_suggest_decided: w::ASK_SUGGEST_DECIDED,
        ask_suggest_agreed: w::ASK_SUGGEST_AGREED,
        ask_suggest_open: w::ASK_SUGGEST_OPEN,
        ask_suggest_dates: w::ASK_SUGGEST_DATES,
        asking: w::ASKING,
        ask_quotes: w::ASK_QUOTES,
        asking_part: w::ASKING_PART,
        ask_library_heading: w::ASK_LIBRARY_HEADING,
        ask_library_lede: w::ASK_LIBRARY_LEDE,
        ask_folder_lede: w::ASK_FOLDER_LEDE,
        ask_max_meetings: macalla_core::meeting_ask_across::MAX_MEETINGS.to_string(),
        ask_library_point_source: w::ASK_LIBRARY_POINT_SOURCE,
        asking_meeting: w::ASKING_MEETING,
        ask_next: w::ASK_NEXT,
        ask_read_one: w::ASK_READ_ONE,
        no_transcript: w::NO_TRANSCRIPT,
        notes_field: w::NOTES_FIELD,
        no_summary: w::NO_SUMMARY,
        summarise: w::SUMMARISE,
        summarise_with: w::SUMMARISE_WITH,
        summarising: w::SUMMARISING,
        summarising_part: w::SUMMARISING_PART,
        summary_stop: w::SUMMARY_STOP,
        follow_up: w::FOLLOW_UP,
        follow_up_lede: w::FOLLOW_UP_LEDE,
        follow_up_none: w::FOLLOW_UP_NONE,
        follow_up_field: w::FOLLOW_UP_FIELD,
        none: w::NONE,
        summary_notes_changed: w::SUMMARY_NOTES_CHANGED,
        notes_shortened: w::NOTES_SHORTENED,
        summary_quotes: shared::SUMMARY_QUOTES,
        key_points: shared::KEY_POINTS,
        decisions: shared::DECISIONS,
        action_items: shared::ACTION_ITEMS,
        copy: w::COPY,
        copied: w::COPIED,
        delete: w::DELETE,
        delete_ask: w::DELETE_ASK,
        delete_confirm: w::DELETE_CONFIRM,
        delete_keep: w::DELETE_KEEP,
        trash_days: macalla_core::meetings::TRASH_DAYS.to_string(),
        trash: w::TRASH,
        trash_lede: w::TRASH_LEDE,
        trash_empty: w::TRASH_EMPTY,
        trash_left_one: w::TRASH_LEFT_ONE,
        trash_left_many: w::TRASH_LEFT_MANY,
        trash_left_none: w::TRASH_LEFT_NONE,
        trash_restore: w::TRASH_RESTORE,
        trash_delete_now: w::TRASH_DELETE_NOW,
        trash_delete_ask: w::TRASH_DELETE_ASK,
        trash_delete_confirm: w::TRASH_DELETE_CONFIRM,
        trash_empty_button: w::TRASH_EMPTY_BUTTON,
        trash_empty_ask: w::TRASH_EMPTY_ASK,
        trash_empty_confirm: w::TRASH_EMPTY_CONFIRM,
        finish: w::FINISH,
        discard: w::DISCARD,
        starting: w::STARTING,
        stopping: w::STOPPING,
        speaker_edit: w::SPEAKER_EDIT,
        speaker_name_field: w::SPEAKER_NAME_FIELD,
        speaker_rename: w::SPEAKER_RENAME,
        speaker_cancel: w::SPEAKER_CANCEL,
        speakers_hint: w::SPEAKERS_HINT,
        speaker_editing_hint: w::SPEAKER_EDITING_HINT,
        line_speaker: w::LINE_SPEAKER,
        line_speaker_field: w::LINE_SPEAKER_FIELD,
        new_speaker: w::NEW_SPEAKER,
        owner_field: w::OWNER_FIELD,
        owner_none: w::OWNER_NONE,
        import_heading: w::IMPORT_HEADING,
        import_lede: w::IMPORT_LEDE,
        import_button: w::IMPORT_BUTTON,
        import_summary_with: w::IMPORT_SUMMARY_WITH,
        import_no_summary: w::IMPORT_NO_SUMMARY,
    }
}

/// The draft follow-up for a kept meeting, or `None` when it is not there (in
/// the Trash too) or its summary kept no decision and no action. Made from
/// the stored summary each time and kept nowhere.
#[tauri::command]
pub fn library_follow_up(
    library: State<'_, Library>,
    id: i64,
) -> Result<Option<String>, CommandError> {
    library.follow_up(id)
}

/// Put a kept meeting's follow-up draft on the clipboard.
#[tauri::command]
pub fn library_copy_follow_up(library: State<'_, Library>, id: i64) -> Result<(), CommandError> {
    use macalla_platform::paste::{Clipboard, SystemClipboard};
    let text = library
        .follow_up(id)?
        .ok_or_else(|| CommandError::from(crate::meetings_words::GONE))?;
    SystemClipboard::new().and_then(|mut clipboard| clipboard.write_text(&text))?;
    Ok(())
}

/// [`crate::meetings_words::FOLLOW_UP_ACTION_OWNED`] with its owner and text
/// put in one pass, so a name or an action that contains a placeholder is
/// data and is never filled in a second time.
fn owned_action(owner: &str, text: &str) -> String {
    fill_once(
        crate::meetings_words::FOLLOW_UP_ACTION_OWNED,
        &[("owner", owner), ("text", text)],
    )
}

/// The follow-up as text: its opening, then Decided and Actions, each only
/// when it has items, with every sentence from the meetings catalogue. `None`
/// when there is nothing to say.
fn follow_up_text(parts: &[SummaryPart]) -> Option<String> {
    use crate::meetings_words as w;
    let follow_up = macalla_core::meeting_follow_up::follow_up(parts);
    if follow_up.is_empty() {
        return None;
    }
    let mut blocks = vec![w::FOLLOW_UP_OPENING.to_string()];
    if !follow_up.decisions.is_empty() {
        let items = follow_up.decisions.iter().map(|d| format!("- {d}"));
        blocks.push(format!(
            "{}\n{}",
            w::FOLLOW_UP_DECIDED,
            items.collect::<Vec<_>>().join("\n")
        ));
    }
    if !follow_up.actions.is_empty() {
        let items = follow_up.actions.iter().map(|a| match &a.owner {
            Some(owner) => format!("- {}", owned_action(owner, &a.text)),
            None => format!("- {}", a.text),
        });
        blocks.push(format!(
            "{}\n{}",
            w::FOLLOW_UP_ACTIONS,
            items.collect::<Vec<_>>().join("\n")
        ));
    }
    Some(blocks.join("\n\n") + "\n")
}

/// Put a kept meeting's transcript on the clipboard.
#[tauri::command]
pub fn library_copy(library: State<'_, Library>, id: i64) -> Result<(), CommandError> {
    use macalla_platform::paste::{Clipboard, SystemClipboard};
    let meeting = library
        .command("read a meeting", |store| store.get(id))?
        .ok_or_else(|| CommandError::from(crate::meetings_words::GONE))?;
    SystemClipboard::new().and_then(|mut clipboard| clipboard.write_text(&copy_text(meeting)))?;
    Ok(())
}

/// What Copy puts on the clipboard for `meeting`: its notes under their
/// heading when it has any, then its turns, as the Files page's Copy does.
fn copy_text(meeting: macalla_core::meetings::Meeting) -> String {
    let live = meeting.origin == Origin::Live;
    crate::files::text_with_notes(
        &meeting.notes,
        &turn_views(meeting.turns, &meeting.voices, &meeting.voice_names, live),
    )
}

/// Choose an Otter transcript in the system's file panel, limited to `.txt`,
/// and import it as a meeting ([`Library::import_transcript`]). `None` when
/// the person cancelled. The panel is opened here, not given a path by the
/// page, so only a file the person chose is read. The page starts the
/// summary of a meeting just kept, through `library_summarise`, so it goes
/// only where the person's Enhancement choice sends it.
#[tauri::command]
pub async fn library_import_transcript(
    app: AppHandle<Wry>,
    library: State<'_, Library>,
) -> Result<Option<ImportView>, CommandError> {
    use tauri_plugin_dialog::DialogExt;
    let (tx, mut rx) = tauri::async_runtime::channel(1);
    app.dialog()
        .file()
        .set_title(crate::meetings_words::IMPORT_CHOOSE_TITLE)
        .add_filter("Otter", &["txt"])
        .pick_file(move |picked| {
            let _ = tx.blocking_send(picked);
        });
    let Some(Some(picked)) = rx.recv().await else {
        return Ok(None);
    };
    // Only a panel that hands back a URL, not a file, gets here; on the
    // desktop it never does.
    let Ok(path) = picked.into_path() else {
        tracing::warn!("the file panel gave a choice that is not a file path");
        return Ok(None);
    };
    library
        .import_transcript(&path, crate::files::unix_ms())
        .map(Some)
}

/// Every meeting kept, newest first.
#[tauri::command]
pub fn library_list(library: State<'_, Library>) -> Result<Vec<ListingView>, CommandError> {
    library
        .command("list meetings", |store| store.list())
        .map(|listings| listings.into_iter().map(listing_view).collect())
}

/// The meetings `query` finds, newest first, as [`library_list`] gives them.
/// `utc_offset_minutes` is the page's own (east of UTC), so `before:` and
/// `after:` mean the person's days. A blank query is every meeting. Async so
/// reading a long library never holds up the main thread.
#[tauri::command(async)]
pub fn library_search(
    library: State<'_, Library>,
    query: String,
    utc_offset_minutes: i32,
) -> Result<Vec<ListingView>, CommandError> {
    let query = MeetingQuery::parse(&query);
    library
        .command("search meetings", |store| {
            store.search(&query, utc_offset_minutes)
        })
        .map(|listings| listings.into_iter().map(listing_view).collect())
}

/// The folders there are, given each meeting's folder newest first: each once
/// however it was spelled (the first spelling stands), sorted without regard
/// to case. A folder is only a value on its meetings, so one with none is not
/// here.
fn folders_of(names: &[String]) -> Vec<String> {
    let mut folders: Vec<String> = Vec::new();
    for name in names {
        if !folders
            .iter()
            .any(|f| f.to_lowercase() == name.to_lowercase())
        {
            folders.push(name.to_string());
        }
    }
    folders.sort_by_key(|f| f.to_lowercase());
    folders
}

/// What a typed folder name means given the folders that exist: the existing
/// spelling when it differs only in case or in spacing, else the name as the
/// store keeps it, and no folder when nothing is left.
fn resolve_folder(existing: &[String], typed: Option<&str>) -> Option<String> {
    let name = macalla_core::meetings::folder_name(typed)?;
    let same = existing
        .iter()
        .find(|f| f.to_lowercase() == name.to_lowercase());
    Some(same.cloned().unwrap_or(name))
}

/// Move a meeting into the folder `typed` names, or out of its folder.
pub(crate) fn move_to_folder(
    library: &Library,
    id: i64,
    typed: Option<&str>,
) -> Result<bool, CommandError> {
    library
        .command("move a meeting", |store| {
            // The other meetings' folders: a meeting alone in its folder may
            // respell it.
            let others: Vec<String> = store
                .folders()?
                .into_iter()
                .filter(|(other, _)| *other != id)
                .map(|(_, name)| name)
                .collect();
            let existing = folders_of(&others);
            store.set_folder(id, resolve_folder(&existing, typed).as_deref())
        })
        .inspect(|moved| {
            if *moved {
                crate::meeting_copy::changed(id);
            }
        })
}

/// The folders there are, sorted without regard to case.
#[tauri::command]
pub fn library_folders(library: State<'_, Library>) -> Result<Vec<String>, CommandError> {
    library
        .command("list folders", |store| store.folders())
        .map(|found| folders_of(&found.into_iter().map(|(_, name)| name).collect::<Vec<_>>()))
}

/// Move a meeting into a folder, or out of every folder with `None` or a
/// blank name. A name that matches an existing folder in any case joins it.
#[tauri::command]
pub fn library_set_folder(
    library: State<'_, Library>,
    id: i64,
    folder: Option<String>,
) -> Result<bool, CommandError> {
    move_to_folder(&library, id, folder.as_deref())
}

/// One meeting, or `None` when it is not there (deleted meanwhile).
#[tauri::command]
pub fn library_meeting(
    library: State<'_, Library>,
    id: i64,
) -> Result<Option<LibraryMeetingView>, CommandError> {
    library.meeting(id).map(|meeting| meeting.map(meeting_view))
}

/// Rename a meeting. A blank name gives it back its default one.
#[tauri::command]
pub fn library_rename(
    library: State<'_, Library>,
    id: i64,
    title: String,
) -> Result<bool, CommandError> {
    let renamed = library.command("rename a meeting", |store| store.rename(id, &title))?;
    if renamed {
        crate::meeting_copy::changed(id);
    }
    Ok(renamed)
}

/// The Meetings page's offer to download the speaker separation model.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SeparationOfferView {
    /// The catalogue id: the download, its progress and whether it is
    /// installed are the models list's, as on the Models page.
    pub model: String,
    pub text: String,
    pub download: &'static str,
}

/// The offer, or `None` where it makes no sense: a build that cannot run the
/// model, and Linux, which has no call audio to tell apart yet.
fn separation_offer(
    compiled_in: bool,
    linux: bool,
    hears_call: bool,
) -> Option<SeparationOfferView> {
    if !compiled_in || linux {
        return None;
    }
    let model = macalla_engines::models::NEMOTRON_DIARIZATION;
    Some(SeparationOfferView {
        model: model.id.to_string(),
        text: if hears_call {
            crate::meetings_words::SPEAKER_LABELS_OFFER
        } else {
            crate::meetings_words::SPEAKER_LABELS_OFFER_FILES
        }
        .replace("{size}", &model.megabytes().to_string()),
        download: crate::meetings_words::SPEAKER_LABELS_DOWNLOAD,
    })
}

/// The offer to download the model that gives a meeting its speaker labels.
/// The page hides it once the model is installed.
#[tauri::command]
pub fn library_separation_offer() -> Option<SeparationOfferView> {
    separation_offer(
        macalla_engines::models::separation_compiled_in(),
        cfg!(target_os = "linux"),
        macalla_session::live_meeting::HEARS_CALL_AUDIO,
    )
}

/// `template` with each `{key}` of `values` replaced, in one pass: a value
/// that itself holds `{key}` is left as it is, never filled in again.
fn fill_once(template: &str, values: &[(&str, &str)]) -> String {
    let mut out = String::with_capacity(template.len());
    let mut rest = template;
    while let Some(open) = rest.find('{') {
        out.push_str(&rest[..open]);
        let after = &rest[open..];
        match values
            .iter()
            .find(|(key, _)| after.starts_with(&format!("{{{key}}}")))
        {
            Some((key, value)) => {
                out.push_str(value);
                rest = &after[key.len() + 2..];
            }
            None => {
                out.push('{');
                rest = &after[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

/// Name speaker `voice` of meeting `id`, and say what happened as a sentence
/// for the page: `None` when the meeting is not there. A blank name gives
/// back the number, and a name another speaker is already shown as merges the
/// two, both decided with the store's one change
/// ([`MeetingStore::name_voice`]). A name that is another kind of speaker's,
/// You or Others or a person a file names, is refused with a sentence.
fn name_speaker(
    store: &mut SqliteMeetings,
    id: i64,
    voice: u8,
    name: &str,
    mark: &str,
) -> macalla_core::Result<Option<Result<String, &'static str>>> {
    as_rendered(store, id, mark)?;
    use crate::meetings_words as w;
    use macalla_core::meetings::VoiceNamed;
    let kinds = [
        crate::meeting_words::speaker(macalla_session::live_meeting::YOU),
        crate::meeting_words::speaker(macalla_session::live_meeting::OTHERS),
    ];
    let reserved: Vec<&str> = kinds.iter().map(String::as_str).collect();
    let named = store.name_voice(
        id,
        voice,
        Some(name),
        &crate::meeting_words::voice_label,
        &reserved,
    )?;
    Ok(named.map(|named| match named {
        VoiceNamed::Renamed { old, name } => Ok(fill_once(
            w::SPEAKER_RENAMED,
            &[("old", &old), ("name", &name)],
        )),
        VoiceNamed::Merged { old, into } => Ok(fill_once(
            w::SPEAKER_MERGED,
            &[("old", &old), ("name", &into)],
        )),
        VoiceNamed::Cleared { label, .. } => {
            Ok(fill_once(w::SPEAKER_CLEARED, &[("label", &label)]))
        }
        VoiceNamed::Reserved => Err(w::SPEAKER_NAME_TAKEN),
    }))
}

/// Name speaker `voice` of a meeting; a blank name gives back "Speaker {n}",
/// and a name another speaker has merges the two. Returns what happened, as
/// a sentence. `mark` is the meeting's mark as the page rendered it
/// ([`LibraryMeetingView::mark`]); a meeting changed since is refused, as a
/// voice number names another voice once a pass has renumbered them.
#[tauri::command]
pub fn library_name_speaker(
    library: State<'_, Library>,
    id: i64,
    voice: u8,
    name: String,
    mark: String,
) -> Result<Option<String>, CommandError> {
    match library.speakers("name a speaker", |store| {
        name_speaker(store, id, voice, &name, &mark)
    })? {
        None => Ok(None),
        Some(Ok(said)) => {
            crate::meeting_copy::changed(id);
            Ok(Some(said))
        }
        Some(Err(refused)) => Err(refused.into()),
    }
}

/// Change who said line `line` of a meeting, the one whose words the page
/// showed as `before`: speaker `voice`, or Others with `None`. A line no
/// longer saying `before` (the meeting was heard again since) is refused,
/// as any change to who spoke that is no longer as shown is, and so is a
/// meeting whose mark is no longer `mark`, the one the page rendered.
#[tauri::command]
pub fn library_set_line_speaker(
    library: State<'_, Library>,
    id: i64,
    line: usize,
    before: String,
    voice: Option<u8>,
    mark: String,
) -> Result<bool, CommandError> {
    let changed = library.speakers("change a line's speaker", |store| {
        set_line_speaker(store, id, line, &before, voice, &mark)
    })?;
    if changed {
        crate::meeting_copy::changed(id);
    }
    Ok(changed)
}

/// Name a voice as the page does (merging into a voice that already has the
/// name), for other modules' tests.
#[cfg(test)]
pub(crate) fn name_for_test(
    store: &mut SqliteMeetings,
    id: i64,
    voice: u8,
    name: Option<&str>,
) -> macalla_core::Result<Option<macalla_core::meetings::VoiceNamed>> {
    store.name_voice(
        id,
        voice,
        name,
        &crate::meeting_words::voice_label,
        &["You", "Others"],
    )
}

/// Refuse a change to who spoke in meeting `id` unless its transcript mark
/// is still `mark`, the one the page rendered: a voice number, a line
/// number, and a short line's words ("Yeah.") can all name something else
/// once the meeting was heard again or changed. Checked in the same store
/// call, under the library's lock, as the change it guards. A meeting that
/// is not there is left to the change itself to say.
fn as_rendered(store: &mut SqliteMeetings, id: i64, mark: &str) -> macalla_core::Result<()> {
    let Some(meeting) = store.get(id)? else {
        return Ok(());
    };
    if macalla_core::meetings::transcript_mark(&meeting).to_string() == mark {
        Ok(())
    } else {
        Err(macalla_core::Error::Meetings(
            "changing who spoke: the meeting is no longer as the page showed it".into(),
        ))
    }
}

/// Refuse a change to line `line` of meeting `id` unless its words are
/// still `before`, the words the page showed: an index alone can name
/// another line once the meeting's lines were replaced. A meeting that is
/// not there is left to the change itself to say.
fn line_as_shown(
    store: &mut SqliteMeetings,
    id: i64,
    line: usize,
    before: &str,
) -> macalla_core::Result<()> {
    let Some(meeting) = store.get(id)? else {
        return Ok(());
    };
    match meeting.turns.get(line) {
        Some(turn) if turn.text == before => Ok(()),
        _ => Err(macalla_core::Error::Meetings(
            "changing a line's speaker: the line is no longer as the page showed it".into(),
        )),
    }
}

/// [`library_set_line_speaker`] on `store`.
fn set_line_speaker(
    store: &mut SqliteMeetings,
    id: i64,
    line: usize,
    before: &str,
    voice: Option<u8>,
    mark: &str,
) -> macalla_core::Result<bool> {
    as_rendered(store, id, mark)?;
    line_as_shown(store, id, line, before)?;
    store.set_turn_voice(id, line, voice)
}

/// Give line `line` of meeting `id`, still saying `before`, a speaker no
/// other line has, the next number after the meeting's highest.
fn new_line_speaker(
    store: &mut SqliteMeetings,
    id: i64,
    line: usize,
    before: &str,
    mark: &str,
) -> macalla_core::Result<bool> {
    as_rendered(store, id, mark)?;
    line_as_shown(store, id, line, before)?;
    Ok(store.set_turn_new_voice(id, line)?.is_some())
}

/// Give a line of a meeting, the one whose words the page showed as
/// `before`, a new speaker of its own.
#[tauri::command]
pub fn library_set_line_new_speaker(
    library: State<'_, Library>,
    id: i64,
    line: usize,
    before: String,
    mark: String,
) -> Result<bool, CommandError> {
    let changed = library.speakers("give a line a new speaker", |store| {
        new_line_speaker(store, id, line, &before, &mark)
    })?;
    if changed {
        crate::meeting_copy::changed(id);
    }
    Ok(changed)
}

/// Keep what the person typed in My notes. A summary of the meeting on the
/// Files page that was written from other notes is marked out of date, as a
/// corrected turn marks it.
#[tauri::command]
pub fn library_set_notes(
    library: State<'_, Library>,
    meetings: State<'_, crate::files::Meetings>,
    id: i64,
    notes: String,
) -> Result<bool, CommandError> {
    let kept = library.command("keep notes", |store| store.set_notes(id, &notes))?;
    if kept {
        meetings.notes_changed(id);
        crate::meeting_copy::changed(id);
    }
    Ok(kept)
}

/// Give action item `item` of summary part `part` of meeting `id`, the one
/// that quotes `quote`, the owner `owner`, one of [`owner_choices`] for the
/// meeting as it is now, or nobody with `None`.
fn set_owner(
    store: &mut SqliteMeetings,
    id: i64,
    part: usize,
    item: usize,
    quote: &str,
    owner: Option<&str>,
) -> macalla_core::Result<Option<OwnerChange>> {
    let Some(meeting) = store.get(id)? else {
        return Ok(None);
    };
    let live = meeting.origin == Origin::Live;
    let turns = turn_views(meeting.turns, &meeting.voices, &meeting.voice_names, live);
    let choices = owner_choices(&turns);
    let choices: Vec<&str> = choices.iter().map(String::as_str).collect();
    store.set_action_owner(id, part, item, quote, owner, &choices)
}

/// Change who will do an action item of a meeting's summary: a speaker of
/// the meeting, the person, or nobody with `None`. `quote` is the item's
/// quote as the page showed it. `false` when the meeting is not there; a
/// part, item or owner it does not have, or an item that now quotes
/// something else, is refused with one sentence. The Files page's summary of the same meeting takes the change,
/// so Save as Markdown writes it.
#[tauri::command]
pub fn library_set_action_owner(
    library: State<'_, Library>,
    meetings: State<'_, crate::files::Meetings>,
    id: i64,
    part: usize,
    item: usize,
    quote: String,
    owner: Option<String>,
) -> Result<bool, CommandError> {
    owner_changed(
        &library,
        &meetings,
        id,
        part,
        item,
        &quote,
        owner.as_deref(),
    )
}

/// What [`library_set_action_owner`] does: change the owner in the library,
/// and when it changed, let the Files page's summary of the same meeting take
/// it, as [`library_set_notes`] does for notes.
pub(crate) fn owner_changed(
    library: &Library,
    meetings: &crate::files::Meetings,
    id: i64,
    part: usize,
    item: usize,
    quote: &str,
    owner: Option<&str>,
) -> Result<bool, CommandError> {
    let changed = change_owner(library, id, part, item, quote, owner)?;
    if changed {
        meetings.owners_changed(id);
        crate::meeting_copy::changed(id);
    }
    Ok(changed)
}

/// [`library_set_action_owner`] without the Files page.
fn change_owner(
    library: &Library,
    id: i64,
    part: usize,
    item: usize,
    quote: &str,
    owner: Option<&str>,
) -> Result<bool, CommandError> {
    match library
        .with("change an owner", |store| {
            set_owner(store, id, part, item, quote, owner)
        })
        .ok_or_else(|| CommandError::from(crate::meetings_words::OWNER_NOT_CHANGED))?
    {
        None => Ok(false),
        Some(OwnerChange::Changed) => Ok(true),
        Some(OwnerChange::NoSuchItem | OwnerChange::NotAChoice) => {
            Err(crate::meetings_words::OWNER_NOT_CHANGED.into())
        }
    }
}

/// Move a meeting to the Trash, and delete the file of a held meeting it
/// was kept from, if the Files page still offers it.
#[tauri::command]
pub fn library_delete(
    library: State<'_, Library>,
    meetings: State<'_, crate::files::Meetings>,
    id: i64,
) -> Result<(), CommandError> {
    library.delete(id, &wall_ms)?;
    meetings.library_deleted(id);
    Ok(())
}

/// Milliseconds since the Unix epoch by the wall clock.
fn wall_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

/// A meeting in the Trash, as the Trash shows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TrashedView {
    pub id: i64,
    pub started_ms: u64,
    /// As the page shows it, as [`ListingView::title`].
    pub title: String,
    /// Whole days left before it is erased; the page picks the sentence.
    pub days_left: u32,
}

/// The Trash, most recently deleted first.
#[tauri::command]
pub fn library_trash(
    library: State<'_, Library>,
    meetings: State<'_, crate::files::Meetings>,
) -> Result<Vec<TrashedView>, CommandError> {
    trash_listing(&library, &meetings, &wall_ms).map(|trashed| {
        trashed
            .into_iter()
            .map(|t| TrashedView {
                id: t.id,
                started_ms: t.started_ms,
                title: title(&t.title, &t.origin),
                days_left: t.days_left,
            })
            .collect()
    })
}

/// [`library_trash`]'s list, as of `clock()`.
pub(crate) fn trash_listing(
    library: &Library,
    meetings: &crate::files::Meetings,
    clock: &dyn Fn() -> u64,
) -> Result<Vec<macalla_core::meetings::Trashed>, CommandError> {
    let (purged, listed) = library.trash_purging(clock)?;
    // The listing erases what is overdue first: their sound goes too, and
    // is looked for only then.
    if purged > 0 {
        meetings.let_go_of_erased();
    }
    Ok(listed)
}

/// Bring a meeting back from the Trash. `false` when it is not there. A
/// held meeting's file went with the delete, so the Files page has nothing
/// to be told.
#[tauri::command]
pub fn library_restore(library: State<'_, Library>, id: i64) -> Result<bool, CommandError> {
    library
        .command("restore a meeting", |store| store.restore(id))
        // An edit that landed while it was in the Trash was not copied then.
        .inspect(|restored| {
            if *restored {
                crate::meeting_copy::changed(id);
            }
        })
}

/// Erase one meeting for good, and its sound with it.
#[tauri::command]
pub fn library_delete_forever(
    library: State<'_, Library>,
    meetings: State<'_, crate::files::Meetings>,
    id: i64,
) -> Result<(), CommandError> {
    erase_forever(&library, &meetings, id)
}

/// Erase everything in the Trash for good, and their sound with them.
#[tauri::command]
pub fn library_empty_trash(
    library: State<'_, Library>,
    meetings: State<'_, crate::files::Meetings>,
) -> Result<(), CommandError> {
    empty_trash(&library, &meetings)
}

/// Erase meeting `id` for good, in the library or its Trash, then any
/// sound its live meeting left, kept or waiting for its pass
/// ([`crate::files::Meetings::let_go_of_erased`]). A meeting only moved to
/// the Trash keeps its sound, so a restore keeps it too.
pub(crate) fn erase_forever(
    library: &Library,
    meetings: &crate::files::Meetings,
    id: i64,
) -> Result<(), CommandError> {
    library.command("erase a meeting", |store| store.delete_forever(id))?;
    meetings.let_go_of_erased();
    Ok(())
}

/// Erase everything in the Trash for good, then the sound of each, as
/// [`erase_forever`] does.
pub(crate) fn empty_trash(
    library: &Library,
    meetings: &crate::files::Meetings,
) -> Result<(), CommandError> {
    library.command("empty the Trash", |store| store.empty_trash())?;
    meetings.let_go_of_erased();
    Ok(())
}

/// [`Library::purge_expired`], then the sound of each meeting erased, as
/// [`erase_forever`] does. Returns how many meetings went.
pub(crate) fn purge_expired(
    library: &Library,
    meetings: &crate::files::Meetings,
    clock: &dyn Fn() -> u64,
) -> usize {
    let erased = library.purge_expired(clock);
    if erased > 0 {
        meetings.let_go_of_erased();
    }
    erased
}

/// How often the app erases what has been in the Trash too long while it
/// runs. Hourly, because a sleep does not count time the computer itself
/// sleeps, and a check with nothing due is one indexed query.
const PURGE_EVERY: std::time::Duration = std::time::Duration::from_secs(60 * 60);

impl Library {
    /// Erase every meeting that has been in the Trash for the full term as of
    /// `clock()`, and return how many went. The clock is the caller's, so a
    /// test can choose it. A clock too early for any meeting to be due
    /// erases nothing.
    pub(crate) fn purge_expired(&self, clock: &dyn Fn() -> u64) -> usize {
        let Some(cutoff) = macalla_core::meetings::trash_cutoff_ms(clock()) else {
            return 0;
        };
        self.with("purge the Trash", |store| store.purge_trash(cutoff))
            .unwrap_or(0)
    }

    /// Move a meeting to the Trash as of `clock()`.
    fn delete(&self, id: i64, clock: &dyn Fn() -> u64) -> Result<(), CommandError> {
        self.command("delete a meeting", |store| store.delete(id, clock()))
    }

    /// The Trash as of `clock()`, after erasing what is overdue in the same
    /// step, so it never lists a meeting past its term (a laptop asleep past
    /// the hourly purge).
    #[cfg(test)]
    fn trash_now(
        &self,
        clock: &dyn Fn() -> u64,
    ) -> Result<Vec<macalla_core::meetings::Trashed>, CommandError> {
        self.trash_purging(clock).map(|(_, listed)| listed)
    }

    /// [`Library::trash_now`], with how many meetings its purge erased.
    fn trash_purging(
        &self,
        clock: &dyn Fn() -> u64,
    ) -> Result<(usize, Vec<macalla_core::meetings::Trashed>), CommandError> {
        self.command("list the Trash", |store| {
            let now = clock();
            let purged = match macalla_core::meetings::trash_cutoff_ms(now) {
                Some(cutoff) => store.purge_trash(cutoff)?,
                None => 0,
            };
            Ok((purged, store.trash(now)?))
        })
    }
}

/// Purge the Trash now, off the main thread, and again every hour while the
/// app runs, with the sound of each meeting erased. One cheap query when
/// there is nothing to erase.
pub fn start_trash_purge(library: Library, meetings: crate::files::Meetings) {
    let spawned = std::thread::Builder::new()
        .name("trash-purge".into())
        .spawn(move || loop {
            let erased = purge_expired(&library, &meetings, &wall_ms);
            if erased > 0 {
                tracing::info!(
                    erased,
                    "erased meetings that had been in the Trash too long"
                );
            }
            std::thread::sleep(PURGE_EVERY);
        });
    if let Err(error) = spawned {
        tracing::warn!(%error, "the Trash is not being purged: its thread did not start");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use macalla_core::meeting_summary::{PartLists, Point, Said};

    fn turn(speaker: &str, start_ms: u64, text: &str) -> Turn {
        Turn {
            speaker: Some(speaker.to_string()),
            start_ms,
            end_ms: start_ms + 500,
            text: text.to_string(),
        }
    }

    fn get(library: &Library, id: i64) -> LibraryMeetingView {
        library
            .with("read", |s| s.get(id))
            .flatten()
            .map(meeting_view)
            .unwrap()
    }

    /// A part written from `notes`, as the library keeps it.
    fn part_from(notes: &str) -> SummaryPart {
        SummaryPart {
            start_ms: 0,
            end_ms: 500,
            lists: Some(PartLists {
                notes: macalla_core::meeting_summary::NotesSent {
                    text: notes.to_string(),
                    shortened: false,
                },
                ..PartLists::default()
            }),
        }
    }

    #[test]
    fn a_summary_written_from_other_notes_is_out_of_date_on_the_meetings_page() {
        let library = Library::in_memory_for_test();
        let id = library
            .keep(
                Origin::Live,
                0,
                1,
                &[turn("you", 0, "we move the launch")],
                &[],
            )
            .unwrap();
        assert!(!get(&library, id).summary_out_of_date, "no summary yet");

        library.keep_summary(id, &[part_from("Ask about the budget")]);
        library
            .store_for_test(|s| s.set_notes(id, "Ask about the budget\n"))
            .unwrap();
        assert!(!get(&library, id).summary_out_of_date, "the same notes");

        library
            .store_for_test(|s| s.set_notes(id, "Ask about the budget and dates"))
            .unwrap();
        let view = get(&library, id);
        assert!(view.summary_out_of_date);
        assert_eq!(view.summary.as_ref().map(Vec::len), Some(1));

        library.keep_summary(id, &[part_from("Ask about the budget and dates")]);
        assert!(!get(&library, id).summary_out_of_date, "summarised again");
    }

    #[test]
    fn the_page_has_words_for_a_summary_that_misses_the_notes_and_for_cut_notes() {
        let words = library_words();
        assert_eq!(
            words.summary_notes_changed,
            crate::meetings_words::SUMMARY_NOTES_CHANGED
        );
        assert_eq!(
            words.notes_shortened,
            crate::meetings_words::NOTES_SHORTENED
        );
        assert_eq!(words.search_field, crate::meetings_words::SEARCH_FIELD);
        assert_eq!(words.search_hint, crate::meetings_words::SEARCH_HINT);
        assert_eq!(words.search_none, crate::meetings_words::SEARCH_NONE);
    }

    #[test]
    fn a_kept_live_meeting_is_listed_untitled_with_its_speakers_through_the_catalogue() {
        let library = Library::in_memory_for_test();
        let turns = [
            turn(macalla_session::live_meeting::YOU, 0, "Hello"),
            turn(macalla_session::live_meeting::OTHERS, 600, "Hi there"),
        ];
        let id = library
            .keep(Origin::Live, 1_000, 61_000, &turns, &[])
            .unwrap();

        let list: Vec<ListingView> = library
            .with("list", |s| s.list())
            .unwrap()
            .into_iter()
            .map(listing_view)
            .collect();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].id, id);
        assert_eq!(list[0].title, crate::meeting_words::NAME);
        assert!(list[0].live);
        assert_eq!(list[0].ended_ms, Some(61_000));
        assert_eq!(list[0].people, ["You", "Others"]);

        let m = get(&library, id);
        assert_eq!(m.turns.len(), 2);
        assert_eq!(m.turns[1].label.as_deref(), Some("Others"));
        assert_eq!(m.summary, None);
    }

    #[test]
    fn a_search_lists_the_meetings_it_finds_as_the_library_does() {
        let library = Library::in_memory_for_test();
        let turns = [turn(macalla_session::live_meeting::YOU, 0, "Hello budget")];
        let kept = library
            .keep(Origin::Live, 1_000, 61_000, &turns, &[])
            .unwrap();
        library
            .keep(Origin::Live, 2_000, 62_000, &[turn("Others", 0, "Hi")], &[])
            .unwrap();
        let ask = |text: &str| -> Vec<ListingView> {
            let query = MeetingQuery::parse(text);
            library
                .with("search", |s| s.search(&query, 0))
                .unwrap()
                .into_iter()
                .map(listing_view)
                .collect()
        };
        let hit = ask("BUDGET");
        assert_eq!(hit.len(), 1);
        assert_eq!(hit[0].id, kept);
        assert_eq!(hit[0].title, crate::meeting_words::NAME);
        assert_eq!(hit[0].people, ["You"]);
        assert_eq!(ask("").len(), 2);
        assert!(ask("zebra").is_empty());
    }

    /// The quote of the action item `with_action_item` keeps.
    const QUOTE: &str = "I will send the draft";

    /// A meeting with an action item owned by nobody, kept with `turns`.
    fn with_action_item(library: &Library, turns: &[Turn], voices: &[Option<u8>]) -> i64 {
        let id = library
            .keep(Origin::Live, 0, 60_000, turns, voices)
            .unwrap();
        let part = SummaryPart {
            start_ms: 0,
            end_ms: 60_000,
            lists: Some(PartLists {
                action_items: vec![macalla_core::meeting_summary::ActionItem {
                    text: "Send the draft".into(),
                    quote: "I will send the draft".into(),
                    owner: None,
                    said: Some(Said {
                        turn: 0,
                        start_ms: 0,
                    }),
                }],
                ..PartLists::default()
            }),
        };
        library.keep_summary(id, &[part]);
        id
    }

    fn owners(m: &LibraryMeetingView) -> Vec<(&str, &str)> {
        m.owner_choices
            .iter()
            .map(|c| (c.owner.as_str(), c.label.as_str()))
            .collect()
    }

    /// A part with `decisions` and `actions` (owner, text), kept as written.
    fn follow_part(decisions: &[&str], actions: &[(Option<&str>, &str)]) -> SummaryPart {
        use macalla_core::meeting_summary::{ActionItem, Point};
        SummaryPart {
            start_ms: 0,
            end_ms: 60_000,
            lists: Some(PartLists {
                key_points: vec![Point {
                    text: "A key point".into(),
                    quote: "q".into(),
                    said: None,
                }],
                decisions: decisions
                    .iter()
                    .map(|text| Point {
                        text: (*text).into(),
                        quote: "q".into(),
                        said: None,
                    })
                    .collect(),
                action_items: actions
                    .iter()
                    .map(|(owner, text)| ActionItem {
                        text: (*text).into(),
                        quote: QUOTE.into(),
                        owner: owner.map(str::to_string),
                        said: None,
                    })
                    .collect(),
                ..PartLists::default()
            }),
        }
    }

    fn kept_with(library: &Library, parts: &[SummaryPart]) -> i64 {
        let id = library
            .keep(
                Origin::File {
                    name: "m.vtt".into(),
                },
                0,
                60_000,
                &[turn("Ann Lee", 0, "a")],
                &[],
            )
            .unwrap();
        library.keep_summary(id, parts);
        id
    }

    #[test]
    fn the_follow_up_has_decisions_then_actions_from_the_kept_items_only() {
        let library = Library::in_memory_for_test();
        let id = kept_with(
            &library,
            &[
                follow_part(&["Ship on Friday"], &[(Some("Ann Lee"), "Send the deck")]),
                follow_part(
                    &["Ship on Friday", "Hire two testers"],
                    &[(None, "Book a room")],
                ),
            ],
        );
        assert_eq!(
            library.follow_up(id).unwrap().as_deref(),
            Some(
                "Thanks for today. Here is what we agreed.\n\n\
                 Decided\n- Ship on Friday\n- Hire two testers\n\n\
                 Actions\n- Ann Lee: Send the deck\n- Book a room\n"
            )
        );
    }

    #[test]
    fn a_follow_up_leaves_out_a_block_with_nothing_in_it() {
        let library = Library::in_memory_for_test();
        let only_actions = kept_with(&library, &[follow_part(&[], &[(None, "Book a room")])]);
        assert_eq!(
            library.follow_up(only_actions).unwrap().as_deref(),
            Some("Thanks for today. Here is what we agreed.\n\nActions\n- Book a room\n")
        );
        let only_decisions = kept_with(&library, &[follow_part(&["Ship on Friday"], &[])]);
        assert_eq!(
            library.follow_up(only_decisions).unwrap().as_deref(),
            Some("Thanks for today. Here is what we agreed.\n\nDecided\n- Ship on Friday\n")
        );
    }

    #[test]
    fn a_follow_up_uses_the_owner_changed_by_hand() {
        let library = Library::in_memory_for_test();
        let id = kept_with(&library, &[follow_part(&[], &[(None, "Send the deck")])]);
        assert_eq!(
            change_owner(&library, id, 0, 0, QUOTE, Some("Ann Lee")),
            Ok(true)
        );
        assert!(library
            .follow_up(id)
            .unwrap()
            .unwrap()
            .contains("- Ann Lee: Send the deck"));
    }

    #[test]
    fn no_decisions_and_no_actions_gives_no_follow_up_and_neither_does_a_missing_summary() {
        let library = Library::in_memory_for_test();
        let empty = kept_with(&library, &[follow_part(&[], &[])]);
        assert_eq!(library.follow_up(empty), Ok(None));
        let none = library
            .keep(Origin::Live, 0, 1, &[turn("you", 0, "hi")], &[])
            .unwrap();
        assert_eq!(library.follow_up(none), Ok(None));
        assert_eq!(library.follow_up(none + 100), Ok(None));
    }

    #[test]
    fn a_meeting_in_the_trash_has_no_follow_up() {
        let library = Library::in_memory_for_test();
        let id = kept_with(&library, &[follow_part(&["Ship on Friday"], &[])]);
        assert!(library.follow_up(id).unwrap().is_some());
        library.delete(id, &|| 5).unwrap();
        assert_eq!(library.follow_up(id), Ok(None));
    }

    #[test]
    fn an_owner_or_action_that_holds_a_placeholder_is_not_filled_in_again() {
        assert_eq!(
            owned_action("{text}", "Send {owner} the notes"),
            "{text}: Send {owner} the notes"
        );
    }

    #[test]
    fn the_page_has_words_for_the_follow_up() {
        let words = library_words();
        assert_eq!(words.follow_up, crate::meetings_words::FOLLOW_UP);
        assert_eq!(words.follow_up_none, crate::meetings_words::FOLLOW_UP_NONE);
    }

    #[test]
    fn an_owner_is_one_of_the_meetings_people_as_written_out_or_you_and_never_others() {
        let library = Library::in_memory_for_test();
        let you = macalla_session::live_meeting::YOU;
        let others = macalla_session::live_meeting::OTHERS;
        let id = with_action_item(
            &library,
            &[
                turn(others, 0, "a"),
                turn(others, 1, "b"),
                turn(you, 2, "c"),
            ],
            &[Some(2), None, None],
        );
        let label = crate::meeting_words::voice_label(2);
        assert_eq!(
            owners(&get(&library, id)),
            [(label.as_str(), label.as_str()), (you, "You")]
        );
        // A speaker by their own name, and the person after them.
        let file = with_action_item(&library, &[turn("Ann Lee", 0, "a")], &[]);
        assert_eq!(
            owners(&get(&library, file)),
            [("Ann Lee", "Ann Lee"), (you, "You")]
        );
    }

    #[test]
    fn a_changed_owner_is_kept_and_shown_and_nobody_clears_it() {
        let library = Library::in_memory_for_test();
        let id = with_action_item(&library, &[turn("Ann Lee", 0, "a")], &[]);
        let owner = |library: &Library| {
            get(library, id).summary.unwrap()[0].action_items[0]
                .owner
                .clone()
        };
        assert_eq!(
            change_owner(&library, id, 0, 0, QUOTE, Some("Ann Lee")),
            Ok(true)
        );
        assert_eq!(owner(&library).as_deref(), Some("Ann Lee"));
        let you = macalla_core::meetings::YOU_SPEAKER;
        assert_eq!(change_owner(&library, id, 0, 0, QUOTE, Some(you)), Ok(true));
        assert_eq!(owner(&library).as_deref(), Some(you));
        assert_eq!(change_owner(&library, id, 0, 0, QUOTE, None), Ok(true));
        assert_eq!(owner(&library), None);
        assert_eq!(
            change_owner(&library, id + 100, 0, 0, QUOTE, None),
            Ok(false)
        );
    }

    #[test]
    fn an_owner_that_is_not_a_choice_or_an_item_that_is_not_there_is_refused_with_one_sentence() {
        let library = Library::in_memory_for_test();
        let id = with_action_item(&library, &[turn("Ann Lee", 0, "a")], &[]);
        let refused = Err(CommandError::from(crate::meetings_words::OWNER_NOT_CHANGED));
        let others = macalla_session::live_meeting::OTHERS;
        assert_eq!(
            change_owner(&library, id, 0, 0, QUOTE, Some(others)),
            refused
        );
        assert_eq!(
            change_owner(&library, id, 0, 0, QUOTE, Some("Bob")),
            refused
        );
        assert_eq!(change_owner(&library, id, 0, 1, QUOTE, None), refused);
        assert_eq!(change_owner(&library, id, 1, 0, QUOTE, None), refused);
        assert_eq!(
            change_owner(&library, id, 0, 0, "I will book the room", None),
            refused
        );
        assert_eq!(
            get(&library, id).summary.unwrap()[0].action_items[0].owner,
            None
        );
    }

    #[test]
    fn the_page_has_words_for_an_owner() {
        let words = library_words();
        assert_eq!(words.owner_field, crate::meetings_words::OWNER_FIELD);
        assert_eq!(words.owner_none, crate::meetings_words::OWNER_NONE);
    }

    #[test]
    fn folders_are_listed_once_in_any_case_and_sorted_without_regard_to_case() {
        let names = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(
            folders_of(&names(&["Zebra", "apple", "Beta"])),
            ["apple", "Beta", "Zebra"],
            "plain sorting would put the capitals first"
        );
        // The first spelling, newest first, stands.
        assert_eq!(
            folders_of(&names(&["apple", "Apple", "banana"])),
            ["apple", "banana"]
        );
        assert!(folders_of(&[]).is_empty());
    }

    #[test]
    fn a_folder_with_no_meeting_left_is_gone() {
        let library = Library::in_memory_for_test();
        let ids: Vec<i64> = (0..2)
            .map(|n| {
                library
                    .keep(Origin::Live, 1_000 + n, 2_000 + n, &[], &[])
                    .unwrap()
            })
            .collect();
        let listed = |library: &Library| {
            let names = library.with("folders", |s| s.folders()).unwrap();
            folders_of(&names.into_iter().map(|(_, n)| n).collect::<Vec<_>>())
        };
        assert!(listed(&library).is_empty());
        move_to_folder(&library, ids[0], Some("zebra")).unwrap();
        move_to_folder(&library, ids[1], Some("Apple")).unwrap();
        assert_eq!(listed(&library), ["Apple", "zebra"]);
        move_to_folder(&library, ids[1], None).unwrap();
        assert_eq!(listed(&library), ["zebra"]);
    }

    #[test]
    fn a_lone_meetings_folder_can_have_its_capitals_fixed() {
        let library = Library::in_memory_for_test();
        let id = library.keep(Origin::Live, 1_000, 2_000, &[], &[]).unwrap();
        move_to_folder(&library, id, Some("clients")).unwrap();
        move_to_folder(&library, id, Some("Clients")).unwrap();
        let listed = library.with("list", |s| s.list()).unwrap();
        assert_eq!(listed[0].folder.as_deref(), Some("Clients"));
    }

    #[test]
    fn a_typed_folder_name_takes_the_spelling_of_the_one_that_exists() {
        let existing = ["Clients".to_string(), "Team A".to_string()];
        let name = |typed| resolve_folder(&existing, typed);
        assert_eq!(name(Some("clients")).as_deref(), Some("Clients"));
        assert_eq!(name(Some("  TEAM a ")).as_deref(), Some("Team A"));
        assert_eq!(name(Some(" New ")).as_deref(), Some("New"));
        assert_eq!(name(Some("   ")), None);
        assert_eq!(name(None), None);
    }

    #[test]
    fn a_meeting_moves_into_a_folder_and_out_again() {
        let library = Library::in_memory_for_test();
        let id = library.keep(Origin::Live, 1_000, 2_000, &[], &[]).unwrap();
        let folder = |library: &Library| {
            library.with("list", |s| s.list()).unwrap()[0]
                .folder
                .clone()
        };
        let other = library.keep(Origin::Live, 500, 600, &[], &[]).unwrap();
        assert!(move_to_folder(&library, other, Some("Clients")).unwrap());
        assert!(move_to_folder(&library, id, Some("clients ")).unwrap());
        assert_eq!(folder(&library).as_deref(), Some("Clients"));
        assert!(move_to_folder(&library, id, None).unwrap());
        assert_eq!(folder(&library), None);
        assert!(!move_to_folder(&library, 999, Some("x")).unwrap());
    }

    #[test]
    fn the_page_has_words_for_its_folders() {
        let words = library_words();
        assert_eq!(words.folder_add, crate::meetings_words::FOLDER_ADD);
        assert_eq!(words.folder_field, crate::meetings_words::FOLDER_FIELD);
        assert_eq!(words.folder_none, crate::meetings_words::FOLDER_NONE);
        assert_eq!(words.folder_new, crate::meetings_words::FOLDER_NEW);
        assert_eq!(
            words.folder_name_field,
            crate::meetings_words::FOLDER_NAME_FIELD
        );
        assert_eq!(words.folder_save, crate::meetings_words::FOLDER_SAVE);
        assert_eq!(words.folder_cancel, crate::meetings_words::FOLDER_CANCEL);
        assert_eq!(words.folder_lede, crate::meetings_words::FOLDER_LEDE);
    }

    #[test]
    fn the_copied_text_names_each_speaker_and_separates_turns_by_a_blank_line() {
        let library = Library::in_memory_for_test();
        let turns = [
            turn(macalla_session::live_meeting::YOU, 0, "Hello"),
            turn(macalla_session::live_meeting::OTHERS, 600, "Hi there"),
        ];
        let id = library
            .keep(Origin::Live, 1_000, 61_000, &turns, &[])
            .unwrap();
        assert_eq!(
            crate::files::turns_text(&get(&library, id).turns),
            "You: Hello\n\nOthers: Hi there"
        );
    }

    #[test]
    fn copy_puts_my_notes_before_the_transcript_and_nothing_extra_without_them() {
        let library = Library::in_memory_for_test();
        let turns = [turn(macalla_session::live_meeting::YOU, 0, "Hello")];
        let id = library
            .keep(Origin::Live, 1_000, 61_000, &turns, &[])
            .unwrap();
        let kept = || library.with("read", |s| s.get(id)).flatten().unwrap();
        assert_eq!(copy_text(kept()), "You: Hello");
        library
            .store_for_test(|store| store.set_notes(id, "Ask about budget\n"))
            .unwrap();
        assert_eq!(
            copy_text(kept()),
            "My notes\n\nAsk about budget\n\nYou: Hello"
        );
    }

    #[test]
    fn the_page_has_a_word_for_every_entry() {
        let json = serde_json::to_value(library_words()).unwrap();
        for (key, value) in json.as_object().unwrap() {
            assert!(
                value.as_str().is_some_and(|w| !w.is_empty()),
                "{key} has no words"
            );
        }
    }

    #[test]
    fn a_kept_file_is_titled_by_its_name_and_keeps_its_own_speakers() {
        let library = Library::in_memory_for_test();
        let id = library
            .keep(
                Origin::File {
                    name: "standup.vtt".into(),
                },
                5,
                5,
                &[turn("Aoife Byrne", 0, "We ship on Friday.")],
                &[],
            )
            .unwrap();
        let m = get(&library, id);
        assert_eq!(m.title, "standup.vtt");
        assert!(!m.live);
        assert_eq!(m.people, ["Aoife Byrne"]);
    }

    #[test]
    fn a_kept_summary_reads_back_and_a_failed_part_says_so() {
        let library = Library::in_memory_for_test();
        let id = library
            .keep(
                Origin::Live,
                0,
                1,
                &[turn("you", 0, "we move the launch to May")],
                &[],
            )
            .unwrap();
        library.keep_summary(
            id,
            &[
                SummaryPart {
                    start_ms: 0,
                    end_ms: 500,
                    lists: Some(PartLists {
                        key_points: vec![Point {
                            text: "Launch moves".into(),
                            quote: "we move the launch".into(),
                            said: Some(Said {
                                turn: 0,
                                start_ms: 0,
                            }),
                        }],
                        ..PartLists::default()
                    }),
                },
                SummaryPart {
                    start_ms: 500,
                    end_ms: 900,
                    lists: None,
                },
            ],
        );
        let summary = get(&library, id).summary.unwrap();
        assert_eq!(summary[0].key_points[0].text, "Launch moves");
        assert_eq!(summary[0].error, None);
        assert_eq!(
            summary[1].error.as_deref(),
            Some(crate::meeting_words::PART_NOT_SUMMARISED)
        );
    }

    #[test]
    fn a_correction_changes_the_kept_words_and_leaves_the_voices() {
        let library = Library::in_memory_for_test();
        let id = library
            .keep(
                Origin::Live,
                0,
                1,
                &[turn("you", 0, "um hello")],
                &[Some(2)],
            )
            .unwrap();
        library.set_turn_text(id, 0, "Hello.");
        assert_eq!(get(&library, id).turns[0].text, "Hello.");
        assert_eq!(get(&library, id).voices, [Some(2)]);
    }

    /// A folder of its own for one test, holding `file` with `text`.
    fn import_file(name: &str, file: &str, text: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "macalla-desktop-import-{name}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(file);
        std::fs::write(&path, text).unwrap();
        path
    }

    #[test]
    fn an_imported_meeting_page_says_where_it_came_from_and_others_say_nothing() {
        let library = Library::in_memory_for_test();
        let path = import_file(
            "page",
            "Weekly sync.txt",
            include_str!("../../../../fixtures/sample-meeting-otter.txt"),
        );
        let imported = library.import_transcript(&path, 1_000).unwrap();
        let id = imported.id;
        let view = get(&library, id);
        assert_eq!(
            view.imported,
            Some("Imported from Otter. There is no recording.")
        );
        assert_eq!(view.title, "Weekly sync");
        assert!(!view.live);
        assert_eq!(view.turns[0].label.as_deref(), Some("Aoife Byrne"));
        let live = library.keep(Origin::Live, 0, 1, &[], &[]).unwrap();
        assert_eq!(get(&library, live).imported, None);
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn importing_a_file_kept_already_says_so_and_keeps_nothing_new() {
        let library = Library::in_memory_for_test();
        let path = import_file(
            "twice",
            "a.txt",
            include_str!("../../../../fixtures/messy-meeting-otter.txt"),
        );
        let first = library.import_transcript(&path, 1_000).unwrap();
        let again = library.import_transcript(&path, 2_000).unwrap();
        assert_eq!(
            first,
            ImportView {
                id: first.id,
                kept: true,
                notice: None
            }
        );
        assert_eq!(
            again,
            ImportView {
                id: first.id,
                kept: false,
                notice: Some("This transcript is already in your meetings.")
            }
        );
        assert_eq!(library.kept_for_test().len(), 1);
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn importing_a_file_that_is_not_otters_says_so_and_keeps_nothing() {
        let library = Library::in_memory_for_test();
        let path = import_file("refused", "notes.txt", "We ship on Friday.\n");
        let error = library.import_transcript(&path, 1_000).unwrap_err();
        assert_eq!(
            error.to_string(),
            crate::meetings_words::not_otter_txt(&path.display().to_string())
        );
        assert!(library.kept_for_test().is_empty());
        // The file is read before the library is asked for, so an Otter
        // file is what finds a library that is off.
        let otter = path.with_file_name("otter.txt");
        std::fs::write(
            &otter,
            include_str!("../../../../fixtures/sample-meeting-otter.txt"),
        )
        .unwrap();
        let off = Library::default()
            .import_transcript(&otter, 1_000)
            .unwrap_err();
        assert_eq!(off.to_string(), crate::meeting_words::LIBRARY_UNAVAILABLE);
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn the_import_card_has_its_words() {
        let words = library_words();
        assert_eq!(words.import_heading, "Import a transcript");
        assert_eq!(
            words.import_lede,
            "Bring in a transcript you exported from another app. It is kept here as a meeting \
             with no recording."
        );
        assert_eq!(words.import_button, "Import from Otter…");
        assert_eq!(
            words.import_summary_with,
            "Its summary is written by {provider} as soon as it is in."
        );
        assert_eq!(
            words.import_no_summary,
            "It is not summarised, because no summary provider is chosen."
        );
        assert_eq!(
            crate::meetings_words::IMPORT_CHOOSE_TITLE,
            "Choose an Otter transcript (.txt)"
        );
    }

    #[test]
    fn a_meeting_page_says_why_its_voices_were_lost_in_a_sentence_for_each_reason() {
        use macalla_core::meetings::VoicesLost;
        let library = Library::in_memory_for_test();
        let said = |why: Option<VoicesLost>| {
            let id = library
                .keep(Origin::Live, 0, 60_000, &[], &[])
                .expect("kept");
            library
                .store_for_test(|s| s.set_voices_lost(id, why))
                .unwrap();
            meeting_view(library.meeting(id).unwrap().unwrap()).voices_lost
        };
        let fell_behind = "Macalla could not tell the voices apart in this meeting, because this \
                           computer could not keep up. Everyone on the call shows as Others.";
        assert_eq!(said(None), None);
        assert_eq!(said(Some(VoicesLost::FellBehind)), Some(fell_behind));
        assert_eq!(said(Some(VoicesLost::SlowToFinish)), Some(fell_behind));
        assert_eq!(
            said(Some(VoicesLost::Failed)),
            Some(
                "Macalla could not tell the voices apart in this meeting. All the words are here."
            )
        );
    }

    /// The list marks a meeting whose voices were lost, for every reason,
    /// as its page says so, and no other.
    #[test]
    fn a_listed_meeting_whose_voices_were_lost_is_marked() {
        use macalla_core::meetings::VoicesLost;
        let library = Library::in_memory_for_test();
        let kept = |why: Option<VoicesLost>| {
            let id = library
                .keep(Origin::Live, 0, 60_000, &[], &[])
                .expect("kept");
            library
                .store_for_test(|s| s.set_voices_lost(id, why))
                .unwrap();
            id
        };
        let whole = kept(None);
        let lost = [
            VoicesLost::FellBehind,
            VoicesLost::SlowToFinish,
            VoicesLost::Failed,
        ]
        .map(|why| kept(Some(why)));
        let listed = library.store_for_test(|s| s.list()).unwrap();
        let marked =
            |id: i64| listing_view(listed.iter().find(|l| l.id == id).unwrap().clone()).voices_lost;
        assert!(!marked(whole));
        assert!(lost.iter().all(|id| marked(*id)));
        assert_eq!(library_words().voices_lost_mark, "Voices not told apart");
    }

    #[test]
    fn a_kept_meeting_reads_back_with_its_voices_as_numbers() {
        let library = Library::in_memory_for_test();
        let turns = [turn("Others", 0, "Hello"), turn("Others", 600, "Hi")];
        let id = library
            .keep(Origin::Live, 0, 1, &turns, &[Some(1), Some(2)])
            .unwrap();
        assert_eq!(get(&library, id).voices, [Some(1), Some(2)]);
        let id = library.keep(Origin::Live, 0, 1, &turns, &[]).unwrap();
        assert_eq!(get(&library, id).voices, [None, None]);
    }

    #[test]
    fn without_a_store_nothing_is_kept_and_a_command_has_a_sentence() {
        let library = Library::default();
        assert_eq!(library.keep(Origin::Live, 0, 1, &[], &[]), None);
        let refused = library.command("list", |s| s.list()).unwrap_err();
        assert_eq!(
            refused.to_string(),
            crate::meeting_words::LIBRARY_UNAVAILABLE
        );
    }

    /// A live meeting of four turns: You, then Others as voices 1, 2 and none.
    fn spoken(library: &Library) -> i64 {
        let turns = [
            turn(macalla_session::live_meeting::YOU, 0, "Hello"),
            turn(macalla_session::live_meeting::OTHERS, 600, "Hi there"),
            turn(macalla_session::live_meeting::OTHERS, 1_200, "So"),
            turn(macalla_session::live_meeting::OTHERS, 1_800, "Right"),
        ];
        library
            .keep(Origin::Live, 0, 1, &turns, &[None, Some(1), Some(2), None])
            .unwrap()
    }

    fn listed_in(library: &Library) -> Vec<Vec<String>> {
        library
            .with("list", |s| s.list())
            .unwrap()
            .into_iter()
            .map(listing_view)
            .map(|l| l.people)
            .collect()
    }

    #[test]
    fn the_list_shows_voices_by_name_then_number_as_the_meeting_page_does() {
        let library = Library::in_memory_for_test();
        let id = spoken(&library);
        assert_eq!(
            listed_in(&library),
            [["You", "Speaker 1", "Speaker 2", "Others"]]
        );
        library
            .store_for_test(|s| crate::library::name_for_test(s, id, 2, Some("Priya")))
            .unwrap();
        assert_eq!(
            listed_in(&library),
            [["You", "Speaker 1", "Priya", "Others"]]
        );
        library
            .store_for_test(|s| crate::library::name_for_test(s, id, 1, Some("Priya")))
            .unwrap();
        assert_eq!(listed_in(&library), [["You", "Priya", "Others"]]);
    }

    #[test]
    fn people_shown_alike_are_listed_once() {
        let voice = |voice, name: Option<&str>| Person::Voice {
            voice,
            name: name.map(str::to_string),
        };
        // Voice 1 named as voice 2 is shown, and two voices of one name.
        assert_eq!(
            listed_people(&[
                voice(1, Some("Speaker 2")),
                voice(2, None),
                voice(3, Some("Priya")),
                voice(4, Some("Priya")),
                Person::Speaker("Others".into()),
            ]),
            ["Speaker 2", "Priya", "Others"]
        );
    }

    fn labels(m: &LibraryMeetingView) -> Vec<Option<&str>> {
        m.turns.iter().map(|t| t.label.as_deref()).collect()
    }

    #[test]
    fn a_voice_is_shown_by_its_number_then_its_name_and_the_rest_as_they_were() {
        let library = Library::in_memory_for_test();
        let id = spoken(&library);
        let m = get(&library, id);
        assert_eq!(
            labels(&m),
            [
                Some("You"),
                Some("Speaker 1"),
                Some("Speaker 2"),
                Some("Others")
            ]
        );
        assert_eq!(m.people, ["You", "Speaker 1", "Speaker 2", "Others"]);
        assert_eq!(
            m.speakers,
            [
                SpeakerView {
                    voice: 1,
                    label: "Speaker 1".into(),
                    named: false
                },
                SpeakerView {
                    voice: 2,
                    label: "Speaker 2".into(),
                    named: false
                },
            ]
        );
        let can: Vec<bool> = m.turns.iter().map(|t| t.can_change_voice).collect();
        assert_eq!(can, [false, true, true, true]);

        library
            .store_for_test(|s| crate::library::name_for_test(s, id, 2, Some("Priya")))
            .unwrap();
        let m = get(&library, id);
        assert_eq!(m.turns[2].label.as_deref(), Some("Priya"));
        assert_eq!(m.turns[1].label.as_deref(), Some("Speaker 1"));
        assert_eq!(m.turns[2].speaker.as_deref(), Some("Others"), "data stays");
        assert!(m.speakers[1].named);
        assert_eq!(m.turns[2].edit_label, "Edit what Priya said at 0:01");
        // Clearing the name gives the number back.
        library
            .store_for_test(|s| crate::library::name_for_test(s, id, 2, None))
            .unwrap();
        assert_eq!(
            get(&library, id).turns[2].label.as_deref(),
            Some("Speaker 2")
        );
    }

    #[test]
    fn a_voice_beside_a_named_speaker_is_ignored_and_a_recordings_unnamed_turn_takes_it() {
        let views = crate::files::turn_views(
            vec![
                Turn {
                    speaker: Some("Aoife Byrne".into()),
                    start_ms: 0,
                    end_ms: 1,
                    text: "a".into(),
                },
                Turn {
                    speaker: None,
                    start_ms: 1,
                    end_ms: 2,
                    text: "b".into(),
                },
            ],
            &[Some(1), Some(1)],
            &Default::default(),
            false,
        );
        assert_eq!(views[0].label.as_deref(), Some("Aoife Byrne"));
        assert_eq!(views[1].label.as_deref(), Some("Speaker 1"));
        assert!(!views[0].can_change_voice && views[1].can_change_voice);
    }

    #[test]
    fn voices_that_are_not_one_per_turn_label_no_turn_wrongly() {
        let views = crate::files::turn_views(
            vec![turn("Others", 0, "a"), turn("Others", 1, "b")],
            &[Some(1)],
            &Default::default(),
            true,
        );
        assert_eq!(views[0].label.as_deref(), Some("Speaker 1"));
        assert_eq!(views[1].label.as_deref(), Some("Others"));
    }

    #[test]
    fn copied_text_uses_the_resolved_names() {
        let library = Library::in_memory_for_test();
        let id = spoken(&library);
        library
            .store_for_test(|s| crate::library::name_for_test(s, id, 1, Some("Aoife")))
            .unwrap();
        assert_eq!(
            crate::files::turns_text(&get(&library, id).turns),
            "You: Hello\n\nAoife: Hi there\n\nSpeaker 2: So\n\nOthers: Right"
        );
    }

    #[test]
    fn merging_and_changing_a_line_show_in_the_page_and_keep_it_aligned() {
        let library = Library::in_memory_for_test();
        let id = spoken(&library);
        library
            .store_for_test(|s| crate::library::name_for_test(s, id, 2, Some("Priya")))
            .unwrap();
        library
            .store_for_test(|s| crate::library::name_for_test(s, id, 1, Some("Priya")))
            .unwrap();
        let m = get(&library, id);
        assert_eq!(m.voices, [None, Some(2), Some(2), None]);
        assert_eq!(m.voices.len(), m.turns.len());
        assert_eq!(m.turns[1].label.as_deref(), Some("Priya"));
        assert_eq!(m.speakers.len(), 1);
        library
            .store_for_test(|s| s.set_turn_voice(id, 3, Some(2)))
            .unwrap();
        assert_eq!(get(&library, id).turns[3].label.as_deref(), Some("Priya"));
        library
            .store_for_test(|s| s.set_turn_voice(id, 3, None))
            .unwrap();
        assert_eq!(get(&library, id).turns[3].label.as_deref(), Some("Others"));
    }

    #[test]
    fn a_line_given_a_new_speaker_shows_as_the_next_number_and_a_refusal_is_one_sentence() {
        let library = Library::in_memory_for_test();
        let id = spoken(&library);
        let mark = mark_of(&library, id);
        let moved = library
            .speakers("test", |s| new_line_speaker(s, id, 3, "Right", &mark))
            .unwrap();
        assert!(moved);
        let m = get(&library, id);
        assert_eq!(m.turns[3].label.as_deref(), Some("Speaker 3"));
        assert_eq!(m.speakers.len(), 3);
        // You's line cannot be given a speaker.
        let mark_of_now = mark_of(&library, id);
        let refused = library
            .speakers("test", |s| {
                new_line_speaker(s, id, 0, "Hello", &mark_of_now)
            })
            .unwrap_err();
        assert_eq!(
            refused.to_string(),
            crate::meeting_words::SPEAKER_NOT_CHANGED
        );
    }

    #[test]
    fn a_line_no_longer_as_the_page_showed_it_keeps_its_speaker() {
        let library = Library::in_memory_for_test();
        let id = spoken(&library);
        let before = get(&library, id);
        let mark = before.mark.clone();
        // Line 3 says "Right": the page showed it saying "So", as a page
        // whose lines were replaced since would.
        let refused = [
            library.speakers("test", |s| set_line_speaker(s, id, 3, "So", Some(2), &mark)),
            library.speakers("test", |s| new_line_speaker(s, id, 3, "So", &mark)),
        ];
        for refused in refused {
            assert_eq!(
                refused.unwrap_err().to_string(),
                crate::meeting_words::SPEAKER_NOT_CHANGED
            );
        }
        assert_eq!(get(&library, id), before, "nothing changed");
        assert!(library
            .speakers("test", |s| set_line_speaker(
                s,
                id,
                3,
                "Right",
                Some(2),
                &mark
            ))
            .unwrap());
    }

    /// The transcript mark of meeting `id` as its page renders it; empty for
    /// a meeting that is not there.
    fn mark_of(library: &Library, id: i64) -> String {
        library
            .with("read", |s| s.get(id))
            .flatten()
            .map(|m| meeting_view(m).mark)
            .unwrap_or_default()
    }

    #[test]
    fn a_speaker_change_made_on_an_older_view_of_the_meeting_changes_nothing() {
        let library = Library::in_memory_for_test();
        let id = spoken(&library);
        let rendered = mark_of(&library, id);
        // Meanwhile the meeting changed (heard again, or edited elsewhere):
        // voice 2's line has another voice now.
        library
            .store_for_test(|s| s.set_turn_voice(id, 3, Some(1)))
            .unwrap();
        let before = get(&library, id);
        assert_ne!(before.mark, rendered);

        let refused = [
            library
                .speakers("test", |s| name_speaker(s, id, 2, "Priya", &rendered))
                .map(|_| ()),
            library
                .speakers("test", |s| {
                    set_line_speaker(s, id, 3, "Right", Some(2), &rendered)
                })
                .map(|_| ()),
            library
                .speakers("test", |s| new_line_speaker(s, id, 3, "Right", &rendered))
                .map(|_| ()),
        ];
        for refused in refused {
            assert_eq!(
                refused.unwrap_err().to_string(),
                crate::meeting_words::SPEAKER_NOT_CHANGED
            );
        }
        assert_eq!(get(&library, id), before, "nothing changed");
        let now = before.mark.clone();
        assert!(library
            .speakers("test", |s| name_speaker(s, id, 2, "Priya", &now))
            .unwrap()
            .is_some());
    }

    #[test]
    fn a_refused_change_says_one_sentence_and_changes_nothing() {
        let library = Library::in_memory_for_test();
        let id = spoken(&library);
        let refused = library
            .speakers("change a line's speaker", |s| {
                s.set_turn_voice(id, 0, Some(1))
            })
            .unwrap_err();
        assert_eq!(
            refused.to_string(),
            crate::meeting_words::SPEAKER_NOT_CHANGED
        );
        assert_eq!(get(&library, id).voices, [None, Some(1), Some(2), None]);
    }

    #[test]
    fn with_no_call_audio_the_labels_offer_names_opened_recordings() {
        let offer = separation_offer(true, false, false).unwrap();
        assert_eq!(
            offer.text,
            "Speaker labels for recordings you open on the Files page need a 108 MB download."
        );
    }

    #[test]
    fn the_download_offer_takes_its_size_from_the_catalogue_and_is_not_made_where_it_cannot_work() {
        let offer = separation_offer(true, false, true).unwrap();
        assert_eq!(offer.model, "nemotron-3-diarization");
        let mb = macalla_engines::models::NEMOTRON_DIARIZATION.megabytes();
        assert_eq!(
            offer.text,
            format!("Speaker labels need a {mb} MB download.")
        );
        assert_eq!(
            separation_offer(false, false, true),
            None,
            "no engine in the build"
        );
        assert_eq!(
            separation_offer(true, true, true),
            None,
            "Linux has no call audio"
        );
    }

    fn rename(library: &Library, id: i64, voice: u8, name: &str) -> Option<String> {
        let mark = mark_of(library, id);
        library
            .speakers("test", |s| name_speaker(s, id, voice, name, &mark))
            .unwrap()
            .map(|said| said.unwrap_or_else(|refused| refused.to_string()))
    }

    #[test]
    fn naming_a_speaker_says_who_they_were_and_are_everywhere_in_the_meeting() {
        let library = Library::in_memory_for_test();
        let id = spoken(&library);
        assert_eq!(
            rename(&library, id, 2, "  Priya ").as_deref(),
            Some("Speaker 2 is now Priya, everywhere in this meeting.")
        );
        assert_eq!(get(&library, id).turns[2].label.as_deref(), Some("Priya"));
        assert_eq!(
            rename(&library, id, 2, "Priya N").as_deref(),
            Some("Priya is now Priya N, everywhere in this meeting.")
        );
        assert_eq!(
            rename(&library, id, 2, "").as_deref(),
            Some(
                "The name is cleared. This speaker is Speaker 2 again, everywhere in this meeting."
            )
        );
        assert_eq!(
            get(&library, id).turns[2].label.as_deref(),
            Some("Speaker 2")
        );
        assert_eq!(rename(&library, 999, 1, "x"), None);
    }

    #[test]
    fn a_name_another_speaker_has_merges_the_two_whatever_its_case() {
        let library = Library::in_memory_for_test();
        let id = spoken(&library);
        rename(&library, id, 1, "Aoife");
        assert_eq!(
            rename(&library, id, 2, "aoife").as_deref(),
            Some("Aoife is already in this meeting, so Speaker 2 and Aoife are now one speaker.")
        );
        let m = get(&library, id);
        assert_eq!(m.voices, [None, Some(1), Some(1), None]);
        assert_eq!(m.turns[2].label.as_deref(), Some("Aoife"));
        assert_eq!(m.speakers.len(), 1);
        assert_eq!(m.voices.len(), m.turns.len());
    }

    #[test]
    fn a_speakers_own_number_is_no_name_and_another_unnamed_speakers_number_merges() {
        let library = Library::in_memory_for_test();
        let id = spoken(&library);
        rename(&library, id, 2, "Priya");
        rename(&library, id, 2, "speaker 2");
        assert!(!get(&library, id).speakers[1].named);
        rename(&library, id, 2, "Speaker 1");
        assert_eq!(get(&library, id).voices, [None, Some(1), Some(1), None]);
    }

    #[test]
    fn naming_a_voice_the_meeting_does_not_have_is_refused_with_the_one_sentence() {
        let library = Library::in_memory_for_test();
        let id = spoken(&library);
        let mark = mark_of(&library, id);
        let refused = library
            .speakers("test", |s| name_speaker(s, id, 7, "Priya", &mark))
            .unwrap_err();
        assert_eq!(
            refused.to_string(),
            crate::meeting_words::SPEAKER_NOT_CHANGED
        );
        assert!(get(&library, id).speakers.iter().all(|s| !s.named));
    }

    #[test]
    fn a_name_holding_a_placeholder_is_shown_as_typed_in_every_sentence() {
        let library = Library::in_memory_for_test();
        let id = spoken(&library);
        assert_eq!(
            rename(&library, id, 2, "{old} {name}").as_deref(),
            Some("Speaker 2 is now {old} {name}, everywhere in this meeting.")
        );
        assert_eq!(
            rename(&library, id, 1, "{n} {name}").as_deref(),
            Some("Speaker 1 is now {n} {name}, everywhere in this meeting.")
        );
        assert_eq!(
            rename(&library, id, 1, "{old} {x}").as_deref(),
            Some("{n} {name} is now {old} {x}, everywhere in this meeting.")
        );
        assert_eq!(
            rename(&library, id, 1, "{old} {name}").as_deref(),
            Some("{old} {name} is already in this meeting, so {old} {x} and {old} {name} are now one speaker.")
        );
    }

    #[test]
    fn clearing_says_what_the_speaker_is_shown_as_from_the_catalogue() {
        let library = Library::in_memory_for_test();
        let id = spoken(&library);
        rename(&library, id, 2, "Priya");
        assert_eq!(
            rename(&library, id, 2, "").as_deref(),
            Some(
                "The name is cleared. This speaker is Speaker 2 again, everywhere in this meeting."
            )
        );
    }

    #[test]
    fn a_name_that_is_another_kind_of_speakers_is_refused_with_one_sentence() {
        let library = Library::in_memory_for_test();
        let id = spoken(&library);
        for name in ["you", "Others"] {
            assert_eq!(
                rename(&library, id, 2, name).as_deref(),
                Some(crate::meetings_words::SPEAKER_NAME_TAKEN)
            );
        }
        assert!(get(&library, id).speakers.iter().all(|s| !s.named));
    }

    #[test]
    fn fill_once_fills_every_placeholder_once_and_leaves_strangers_alone() {
        assert_eq!(
            fill_once("{a} {b} {c} {", &[("a", "{b}"), ("b", "x")]),
            "{b} x {c} {"
        );
    }

    #[test]
    fn the_purge_reads_the_injected_clock_and_erases_only_what_is_due() {
        use macalla_core::meetings::TRASH_DAYS;
        const DAY: u64 = 24 * 60 * 60 * 1000;
        let library = Library::in_memory_for_test();
        let keep = |library: &Library| {
            library
                .keep(Origin::Live, 0, 1, &[turn("you", 0, "words")], &[])
                .unwrap()
        };
        let old = keep(&library);
        let recent = keep(&library);
        let kept = keep(&library);
        let t0 = 100 * DAY;
        library.store_for_test(|s| s.delete(old, t0)).unwrap();
        library
            .store_for_test(|s| s.delete(recent, t0 + 2 * DAY))
            .unwrap();
        let trashed = |library: &Library| {
            library
                .store_for_test(|s| s.trash(0))
                .unwrap()
                .into_iter()
                .map(|t| t.id)
                .collect::<Vec<_>>()
        };

        // A day short of the term: nothing is due.
        assert_eq!(library.purge_expired(&|| t0 + (TRASH_DAYS - 1) * DAY), 0);
        assert_eq!(trashed(&library), [recent, old]);
        // The term to the millisecond: the first is due, the second not.
        assert_eq!(library.purge_expired(&|| t0 + TRASH_DAYS * DAY), 1);
        assert_eq!(trashed(&library), [recent]);
        assert!(library.store_for_test(|s| s.get(kept)).unwrap().is_some());
    }

    #[test]
    fn the_trash_never_lists_a_meeting_that_is_overdue() {
        use macalla_core::meetings::TRASH_DAYS;
        const DAY: u64 = 24 * 60 * 60 * 1000;
        let library = Library::in_memory_for_test();
        let keep = || {
            library
                .keep(Origin::Live, 0, 1, &[turn("you", 0, "words")], &[])
                .unwrap()
        };
        let (old, recent) = (keep(), keep());
        let t0 = 100 * DAY;
        library.delete(old, &|| t0).unwrap();
        library.delete(recent, &|| t0 + 2 * DAY).unwrap();
        // The laptop slept past the hourly purge: asking for the Trash purges.
        let now = t0 + TRASH_DAYS * DAY + 1;
        let listed = library.trash_now(&|| now).unwrap();
        assert_eq!(listed.iter().map(|t| t.id).collect::<Vec<_>>(), [recent]);
        assert!(library.store_for_test(|s| s.get(old)).unwrap().is_none());
        // A clock before the epoch's first term erases nothing.
        let early = library.trash_now(&|| 1).unwrap();
        assert_eq!(early.len(), 1);
    }

    #[test]
    fn deleting_from_the_library_leaves_a_row_that_restores() {
        let library = Library::in_memory_for_test();
        let id = library
            .keep(Origin::Live, 0, 1, &[turn("you", 0, "words")], &[])
            .unwrap();
        library.delete(id, &|| 50).unwrap();
        assert!(library.store_for_test(|s| s.get(id)).unwrap().is_none());
        assert_eq!(library.trash_now(&|| 50).unwrap().len(), 1);
        assert!(library.store_for_test(|s| s.restore(id)).unwrap());
        assert!(library.store_for_test(|s| s.get(id)).unwrap().is_some());
    }
}
