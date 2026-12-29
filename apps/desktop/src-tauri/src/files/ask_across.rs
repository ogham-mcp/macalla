// SPDX-License-Identifier: MIT
//! Asking one question across a folder, or across every meeting. Humble:
//! which meetings and lines are sent is `macalla_session::library_ask`'s,
//! what is sent and kept is `macalla_core::meeting_ask_across`'s, and asking
//! is `Summariser::ask_across`. This connects them to a command and events,
//! runs the question on a thread of its own, and words the answer.
//!
//! - **The same provider and the same refusals as one meeting** ([`super::ask`]):
//!   the summary's choice ([`super::summary_config`]), sent only while it is
//!   still the one the page showed ([`super::same_summary_choice`]), checked
//!   before anything is read or sent. No other destination.
//! - **The same turns one meeting reads:** each meeting picked is turned into
//!   the turns its own Ask would send, with its voices named as its page
//!   names them. The person's notes are not sent.
//! - **One job like any question,** marked as a question, stopped by
//!   `meeting_cancel`. Nothing is kept: the answer goes to the page that
//!   asked, as `library-answer`.

use super::{
    library_view, said_view, same_summary_choice, say, summary_config, summary_progress,
    summary_turns, CommandError, Meetings, SummaryProgressEvent, TurnView,
};
use crate::meetings_words as words;
use macalla_core::meeting_ask::{Question, Verdict};
use macalla_core::meeting_ask_across::KeywordsRefused;
use macalla_core::meeting_ask_across::{AskSource, LibraryAnswer};
use macalla_core::meeting_summary::PartProgress;
use macalla_platform::secrets::SystemSecrets;
use macalla_session::library_ask::{Pick, Picked};
use macalla_session::summary::Summariser;
use serde::Serialize;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use tauri::{AppHandle, Emitter, State, Wry};

/// One point of an answer across meetings, as the page shows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LibraryItemView {
    /// The meeting the quote was said in, for the page to open.
    pub library_id: i64,
    /// That meeting's title, as the library shows it.
    pub meeting: String,
    pub text: String,
    pub quote: String,
    /// The turn in that meeting the quote was said in.
    pub turn: usize,
    /// Who said it and when.
    pub said: String,
}

/// A meeting a question across meetings read.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ReadMeetingView {
    pub library_id: i64,
    /// Its title, as the library shows it: data, not words of the app's.
    pub title: String,
}

/// An answer across meetings as the page shows it, on `library-answer`.
/// Every sentence is already worded.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LibraryAnswerView {
    /// The job's own number, as `library_ask_across` returned it.
    pub job: u64,
    /// The question as it was sent.
    pub question: String,
    /// `answered`, `not_answered` or `not_known`.
    pub verdict: &'static str,
    pub points: Vec<LibraryItemView>,
    /// In place of points: no meeting held the words, none answers, or
    /// whether one does is not known.
    pub message: Option<String>,
    /// After the points, when some meetings could not be asked.
    pub partial: Option<String>,
    /// After the points, when some that passed the check were left out.
    pub cut: Option<String>,
    /// The line about which meetings were read, when any were: one meeting
    /// by its title, or the lead-in to `read_meetings`.
    pub read: Option<String>,
    /// The meetings read, in the order they were asked, each for the page to
    /// show on its own and open.
    pub read_meetings: Vec<ReadMeetingView>,
}

/// What asks the question: the summary's provider, or a fake in a test.
pub(super) trait AcrossAsker {
    /// The choices that built, as the page was shown them.
    fn fingerprint(&self) -> &str;
    fn ask_across(
        &self,
        sources: &[AskSource],
        question: &Question,
        on_progress: &mut dyn FnMut(PartProgress),
        on_sent: &mut (dyn FnMut(i64) + Send),
        stop: &AtomicBool,
    ) -> Result<LibraryAnswer, macalla_session::Error>;
}

impl AcrossAsker for Summariser {
    fn fingerprint(&self) -> &str {
        Summariser::fingerprint(self)
    }

    fn ask_across(
        &self,
        sources: &[AskSource],
        question: &Question,
        on_progress: &mut dyn FnMut(PartProgress),
        on_sent: &mut (dyn FnMut(i64) + Send),
        stop: &AtomicBool,
    ) -> Result<LibraryAnswer, macalla_session::Error> {
        Summariser::ask_across(self, sources, question, on_progress, on_sent, stop)
    }
}

/// A question across meetings: everything its thread needs.
pub(super) struct AcrossRun {
    pub job: u64,
    /// The folder asked, by name, or every meeting.
    pub folder: Option<String>,
    pub question: Question,
    /// The summary choice the page showed.
    pub choice: String,
    pub utc_offset_minutes: i32,
    pub library: crate::library::Library,
    pub stop: Arc<AtomicBool>,
}

/// What a question has sent, kept by the caller so it can still be named
/// after a panic: the meetings picked, and those of them whose lines left.
#[derive(Default)]
pub(super) struct WhatLeft {
    shown: Vec<Shown>,
    ids: Vec<i64>,
}

impl WhatLeft {
    /// `message`, naming the meetings sent.
    fn failure(&self, message: String) -> AcrossFailure {
        let read_meetings = read_views(&self.ids, &self.shown);
        let titles: Vec<&str> = read_meetings.iter().map(|m| m.title.as_str()).collect();
        AcrossFailure {
            message,
            read: read_line(&titles),
            read_meetings,
        }
    }
}

/// A meeting picked to be sent, as its points are worded.
struct Shown {
    id: i64,
    title: String,
    turns: Vec<TurnView>,
}

/// The meetings picked as the core asks them, and as their points are
/// worded: each meeting's turns as its own Ask reads them.
fn sources_of(job: u64, picked: Vec<Picked>) -> (Vec<AskSource>, Vec<Shown>) {
    picked
        .into_iter()
        .map(|Picked { meeting, lines }| {
            let id = meeting.id;
            let title = crate::library::title(&meeting.title, &meeting.origin);
            let view = library_view(job, meeting);
            let source = AskSource {
                meeting: id,
                turns: summary_turns(&view),
                lines,
            };
            (
                source,
                Shown {
                    id,
                    title,
                    turns: view.turns,
                },
            )
        })
        .unzip()
}

/// The line about which meetings were read: one meeting by its title, or,
/// for several, a lead-in the page follows with each title on its own.
pub(super) fn read_line(titles: &[&str]) -> Option<String> {
    match titles {
        [] => None,
        [only] => Some(words::ASK_READ_ONE.replace("{meeting}", only)),
        _ => Some(words::ASK_READ_LEAD.to_string()),
    }
}

/// The meetings `sent`, in that order, as the page names them.
fn read_views(sent: &[i64], shown: &[Shown]) -> Vec<ReadMeetingView> {
    sent.iter()
        .filter_map(|id| shown.iter().find(|s| s.id == *id))
        .map(|m| ReadMeetingView {
            library_id: m.id,
            title: m.title.clone(),
        })
        .collect()
}

/// Why a question across meetings has no answer, and the meetings whose
/// lines went out before it stopped or failed: a meeting a provider was sent
/// is named whatever came back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct AcrossFailure {
    pub message: String,
    /// As [`LibraryAnswerView::read`].
    pub read: Option<String>,
    pub read_meetings: Vec<ReadMeetingView>,
}

impl From<String> for AcrossFailure {
    /// A failure before anything was sent.
    fn from(message: String) -> Self {
        Self {
            message,
            read: None,
            read_meetings: Vec::new(),
        }
    }
}

impl From<&str> for AcrossFailure {
    fn from(message: &str) -> Self {
        message.to_string().into()
    }
}

/// A failure or a stop, on `ask-error`, naming the meetings that were sent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LibraryErrorEvent {
    pub job: u64,
    pub message: String,
    pub read: Option<String>,
    pub read_meetings: Vec<ReadMeetingView>,
}

/// The answer as the page shows it.
fn answer_view(answer: &LibraryAnswer, shown: &[Shown], run: &AcrossRun) -> LibraryAnswerView {
    let verdict = answer.verdict();
    let meeting = |id: i64| shown.iter().find(|s| s.id == id);
    let points = answer
        .points
        .iter()
        .filter_map(|p| {
            let m = meeting(p.meeting)?;
            Some(LibraryItemView {
                library_id: p.meeting,
                meeting: m.title.clone(),
                text: p.point.text.clone(),
                quote: p.point.quote.clone(),
                turn: p.point.said.turn,
                said: said_view(Some(&p.point.said), &m.turns),
            })
        })
        .collect();
    let read_meetings = read_views(&answer.sent, shown);
    let titles: Vec<&str> = read_meetings.iter().map(|m| m.title.as_str()).collect();
    let cut = match answer.cut {
        0 => None,
        1 => Some(words::ASK_CUT_ONE.to_string()),
        count => Some(words::ASK_CUT_MANY.replace("{count}", &count.to_string())),
    };
    LibraryAnswerView {
        job: run.job,
        question: run.question.text().to_string(),
        verdict: verdict.name(),
        points,
        message: match verdict {
            Verdict::Answered => None,
            Verdict::NotAnswered if answer.sent.is_empty() => {
                Some(words::ASK_LIBRARY_NONE_FOUND.to_string())
            }
            Verdict::NotAnswered => Some(words::ASK_LIBRARY_NOT_ANSWERED.to_string()),
            Verdict::NotKnown if answer.sent.is_empty() => {
                Some(words::ASK_LIBRARY_NONE_ASKED.to_string())
            }
            Verdict::NotKnown => Some(words::ASK_LIBRARY_NOT_KNOWN.to_string()),
        },
        partial: (verdict == Verdict::Answered && !answer.failed.is_empty())
            .then(|| words::ASK_LIBRARY_PARTIAL.to_string()),
        cut,
        read: read_line(&titles),
        read_meetings,
    }
}

/// Ask the question of `run` with `asker`, once `asker` is still the choice
/// the page showed: pick the meetings, then ask them. Nothing is read or sent
/// when the choice changed. `left` hears what is sent as it goes.
pub(super) fn answer_with(
    asker: &dyn AcrossAsker,
    run: &AcrossRun,
    left: &mut WhatLeft,
    on_progress: &mut dyn FnMut(PartProgress),
) -> Result<LibraryAnswerView, AcrossFailure> {
    same_summary_choice(&run.choice, asker.fingerprint())?;
    let picked = match run
        .library
        .pick_for_question(run.folder.as_deref(), &run.question, run.utc_offset_minutes)
        .map_err(|e| e.to_string())?
    {
        Pick::Picked(picked) => picked,
        Pick::Refused(KeywordsRefused::NoSpaces) => {
            return Err(words::ASK_ACROSS_NEEDS_SPACES.into())
        }
        Pick::NoKeyword => return Err(words::ASK_ACROSS_NO_KEYWORD.into()),
        Pick::TooCommon => return Err(words::ASK_ACROSS_TOO_COMMON.into()),
    };
    let (sources, shown) = sources_of(run.job, picked);
    left.shown = shown;
    let outcome = asker.ask_across(
        &sources,
        &run.question,
        on_progress,
        &mut |meeting| left.ids.push(meeting),
        &run.stop,
    );
    match outcome {
        Ok(answer) => Ok(answer_view(&answer, &left.shown, run)),
        Err(macalla_session::Error::Stopped) => Err(left.failure(words::ASK_STOPPED.to_string())),
        Err(other) => Err(left.failure(say(other))),
    }
}

/// The body of a question's thread, with no Tauri in it, as for one meeting
/// ([`super::ask::run_ask`]).
pub(super) fn run_across<A: AcrossAsker>(
    run: &AcrossRun,
    build: impl FnOnce() -> Result<A, String>,
    progress: &mut dyn FnMut(SummaryProgressEvent),
) -> Result<LibraryAnswerView, AcrossFailure> {
    let mut left = WhatLeft::default();
    let caught = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let asker = build()?;
        answer_with(&asker, run, &mut left, &mut |p| {
            progress(summary_progress(run.job, p));
        })
    }));
    caught.unwrap_or_else(|_| Err(left.failure(words::ASK_WENT_WRONG.into())))
}

impl Meetings {
    /// Start a question across `folder`, or every meeting: refused, with
    /// nothing started, for a question of nothing but whitespace, while the
    /// library is off (before any provider is built), and while a job runs. The job is marked as a question.
    pub(super) fn begin_library_ask_across(
        &self,
        folder: Option<&str>,
        question: &str,
        choice: &str,
        utc_offset_minutes: i32,
    ) -> Result<AcrossRun, CommandError> {
        let question =
            Question::new(question).ok_or_else(|| CommandError::from(words::ASK_EMPTY))?;
        let mut inner = self
            .0
            .lock()
            .map_err(|_| crate::meeting_words::STATE_UNREADABLE)?;
        let library = inner.library.clone();
        // Refused here, before a provider is built from the keychain.
        if !library.is_open() {
            return Err(crate::meeting_words::LIBRARY_UNAVAILABLE.into());
        }
        let (job, stop) = Self::begin_in(&mut inner)?;
        if let Some(running) = inner.running.as_mut() {
            running.question = true;
        }
        Ok(AcrossRun {
            job,
            folder: folder.map(str::to_string),
            question,
            choice: choice.to_string(),
            utc_offset_minutes,
            library,
            stop,
        })
    }

    /// The thread has its outcome: end the job, then tell the page.
    fn finish_across(
        &self,
        job: u64,
        outcome: Result<LibraryAnswerView, AcrossFailure>,
        tell: impl FnOnce(Result<LibraryAnswerView, LibraryErrorEvent>),
    ) {
        if let Ok(mut inner) = self.0.lock() {
            if inner.running.as_ref().is_some_and(|r| r.job == job) {
                inner.running = None;
            }
        }
        tell(outcome.map_err(|failure| LibraryErrorEvent {
            job,
            message: failure.message,
            read: failure.read,
            read_meetings: failure.read_meetings,
        }));
    }
}

/// Ask `question` across `folder` (by name), or every meeting when it is
/// `None`, with the summary's choice, on a thread of its own, sending only
/// while that choice is still `choice`. The answer arrives as
/// `library-answer`; a failure or a stop as `ask-error`; progress, each
/// meeting as it starts and finishes, as `ask-progress`. All carry the job
/// this returns. Nothing is kept.
#[tauri::command]
pub fn library_ask_across(
    app: AppHandle<Wry>,
    meetings: State<'_, Meetings>,
    history: State<'_, crate::history::HistoryHandle>,
    folder: Option<String>,
    question: String,
    choice: String,
    utc_offset_minutes: i32,
) -> Result<u64, CommandError> {
    let choices = summary_config(&history);
    let run = meetings.begin_library_ask_across(
        folder.as_deref(),
        &question,
        &choice,
        utc_offset_minutes,
    )?;
    let job = run.job;
    let meetings_for_thread = meetings.inner().clone();
    let spawned = std::thread::Builder::new()
        .name("macalla-ask-across".into())
        .spawn(move || {
            let outcome = run_across(
                &run,
                || Summariser::build(&choices, &SystemSecrets::new()).map_err(say),
                &mut |event| {
                    let _ = app.emit("ask-progress", event);
                },
            );
            tauri::Manager::state::<crate::history::HistoryHandle>(&app).save_learned();
            meetings_for_thread.finish_across(job, outcome, |told| match told {
                Ok(answer) => {
                    let _ = app.emit("library-answer", &answer);
                }
                Err(error) => {
                    let _ = app.emit("ask-error", error);
                }
            });
        });
    match spawned {
        Ok(thread) => {
            meetings.attach(job, thread);
            Ok(job)
        }
        Err(e) => {
            tracing::warn!(error = %e, "could not start a thread for a question");
            meetings.finish_across(job, Err(String::new().into()), |_| {});
            Err(words::ASK_NOT_STARTED.into())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use macalla_core::meeting_ask::{AnswerPoint, FailedPart};
    use macalla_core::meeting_ask_across::LibraryPoint;
    use macalla_core::meeting_summary::Said;
    use macalla_core::meetings::{MeetingStore, Origin};
    use macalla_core::vtt::Turn;
    use std::sync::atomic::Ordering;
    use std::sync::Mutex;

    fn turn(speaker: &str, start_ms: u64, text: &str) -> Turn {
        Turn {
            speaker: Some(speaker.to_string()),
            start_ms,
            end_ms: start_ms + 2_000,
            text: text.to_string(),
        }
    }

    /// Two meetings that speak of the parser, one in the folder Clients.
    fn with_meetings() -> (Meetings, crate::library::Library, i64, i64) {
        let meetings = Meetings::default();
        let library = crate::library::Library::in_memory_for_test();
        meetings.use_library(library.clone());
        let weekly = library
            .keep(
                Origin::Live,
                0,
                9_000,
                &[
                    turn("Aoife", 0, "Good morning."),
                    turn("Ben", 65_000, "We ship the parser on Friday."),
                ],
                &[],
            )
            .unwrap();
        library
            .store_for_test(|s| s.rename(weekly, "Weekly sync"))
            .unwrap();
        let clients = library
            .keep(
                Origin::Live,
                10_000,
                19_000,
                &[turn("Ciara", 0, "The parser review went well.")],
                &[],
            )
            .unwrap();
        library
            .store_for_test(|s| s.rename(clients, "Client call"))
            .unwrap();
        library
            .store_for_test(|s| s.set_folder(clients, Some("Clients")))
            .unwrap();
        (meetings, library, weekly, clients)
    }

    type Reply = dyn Fn(&[AskSource]) -> Result<LibraryAnswer, macalla_session::Error>;

    /// An asker that records what it was sent and returns what `reply` makes.
    struct Fake {
        fingerprint: &'static str,
        reply: Box<Reply>,
        sent: Mutex<Option<Vec<AskSource>>>,
    }

    impl AcrossAsker for Fake {
        fn fingerprint(&self) -> &str {
            self.fingerprint
        }
        fn ask_across(
            &self,
            sources: &[AskSource],
            _: &Question,
            on_progress: &mut dyn FnMut(PartProgress),
            on_sent: &mut (dyn FnMut(i64) + Send),
            _: &AtomicBool,
        ) -> Result<LibraryAnswer, macalla_session::Error> {
            *self.sent.lock().unwrap() = Some(sources.to_vec());
            on_progress(PartProgress::Started { part: 1, of: 1 });
            // As the provider does: the first meeting goes out, then the
            // reply decides the rest.
            if let Some(first) = sources.first() {
                on_sent(first.meeting);
            }
            (self.reply)(sources)
        }
    }

    fn fake(
        fingerprint: &'static str,
        reply: impl Fn(&[AskSource]) -> Result<LibraryAnswer, macalla_session::Error> + 'static,
    ) -> Fake {
        Fake {
            fingerprint,
            reply: Box::new(reply),
            sent: Mutex::new(None),
        }
    }

    fn nothing(sent: Vec<i64>) -> LibraryAnswer {
        LibraryAnswer {
            sent,
            ..LibraryAnswer::default()
        }
    }

    /// The sentence a failure says.
    fn said<T>(result: Result<T, AcrossFailure>) -> Result<T, String> {
        result.map_err(|failure| failure.message)
    }

    fn point(meeting: i64, turn: usize, start_ms: u64) -> LibraryPoint {
        LibraryPoint {
            meeting,
            point: AnswerPoint {
                text: "It ships Friday".to_string(),
                quote: "We ship the parser on Friday.".to_string(),
                said: Said { turn, start_ms },
                part: 1,
            },
        }
    }

    fn begin(meetings: &Meetings, folder: Option<&str>) -> AcrossRun {
        meetings
            .begin_library_ask_across(folder, "What about the parser?", "same", 0)
            .expect("the question starts")
    }

    #[test]
    fn every_meeting_that_holds_the_words_is_sent_as_its_own_ask_reads_it() {
        let (meetings, _, weekly, clients) = with_meetings();
        let run = begin(&meetings, None);
        let asker = fake("same", |sources| {
            Ok(nothing(sources.iter().map(|s| s.meeting).collect()))
        });

        answer_with(&asker, &run, &mut WhatLeft::default(), &mut |_| {}).expect("answered");

        let sent = asker.sent.lock().unwrap().clone().expect("asked");
        let mut ids: Vec<i64> = sent.iter().map(|s| s.meeting).collect();
        ids.sort_unstable();
        assert_eq!(ids, vec![weekly, clients]);
        let weekly_sent = sent.iter().find(|s| s.meeting == weekly).unwrap();
        assert_eq!(weekly_sent.lines, vec![1], "only the parser line");
        assert_eq!(weekly_sent.turns[1].speaker.as_deref(), Some("Ben"));
    }

    #[test]
    fn a_folder_sends_only_its_own_meetings() {
        let (meetings, _, _, clients) = with_meetings();
        let run = begin(&meetings, Some("Clients"));
        let asker = fake("same", |_| Ok(nothing(Vec::new())));
        answer_with(&asker, &run, &mut WhatLeft::default(), &mut |_| {}).unwrap();
        let sent = asker.sent.lock().unwrap().clone().unwrap();
        assert_eq!(
            sent.iter().map(|s| s.meeting).collect::<Vec<_>>(),
            vec![clients]
        );
    }

    #[test]
    fn a_changed_choice_reads_and_sends_nothing() {
        let (meetings, _, _, _) = with_meetings();
        let run = begin(&meetings, None);
        let asker = fake("now", |_| Ok(nothing(Vec::new())));
        let result = said(answer_with(
            &asker,
            &run,
            &mut WhatLeft::default(),
            &mut |_| {},
        ));
        assert_eq!(
            result.err().as_deref(),
            Some(crate::meetings_words::CHOICE_CHANGED_SUMMARY)
        );
        assert!(asker.sent.lock().unwrap().is_none(), "nothing was asked");
    }

    #[test]
    fn every_point_names_its_meeting_and_where_it_was_said_and_the_line_names_what_was_read() {
        let (meetings, _, weekly, clients) = with_meetings();
        let run = begin(&meetings, None);
        let asker = fake("same", move |_| {
            Ok(LibraryAnswer {
                points: vec![point(weekly, 1, 65_000)],
                ..nothing(vec![weekly, clients])
            })
        });
        let answer =
            answer_with(&asker, &run, &mut WhatLeft::default(), &mut |_| {}).expect("answered");
        assert_eq!(answer.verdict, "answered");
        assert_eq!(answer.job, run.job);
        assert_eq!(answer.points.len(), 1);
        let p = &answer.points[0];
        assert_eq!((p.library_id, p.meeting.as_str()), (weekly, "Weekly sync"));
        assert_eq!((p.turn, p.said.as_str()), (1, "Ben, 1:05"));
        assert_eq!(answer.read.as_deref(), Some(words::ASK_READ_LEAD));
        assert_eq!(
            answer.read_meetings,
            vec![
                ReadMeetingView {
                    library_id: weekly,
                    title: "Weekly sync".to_string()
                },
                ReadMeetingView {
                    library_id: clients,
                    title: "Client call".to_string()
                },
            ],
            "each title on its own, to open"
        );
        assert_eq!(answer.message, None);
    }

    #[test]
    fn the_read_line_names_one_meeting_or_leads_into_several() {
        assert_eq!(read_line(&[]), None);
        assert_eq!(
            read_line(&["Weekly sync"]).as_deref(),
            Some("Read Weekly sync")
        );
        assert_eq!(
            read_line(&["Weekly sync", "A", "B"]).as_deref(),
            Some(words::ASK_READ_LEAD)
        );
    }

    #[test]
    fn each_verdict_has_its_own_sentence_and_no_meeting_found_has_another() {
        let (meetings, _, weekly, _) = with_meetings();
        let run = begin(&meetings, None);
        let shown = [Shown {
            id: weekly,
            title: "Weekly sync".to_string(),
            turns: Vec::new(),
        }];
        let of = |answer: LibraryAnswer| answer_view(&answer, &shown, &run);

        let none_found = of(nothing(Vec::new()));
        assert_eq!(none_found.verdict, "not_answered");
        assert_eq!(
            none_found.message.as_deref(),
            Some(words::ASK_LIBRARY_NONE_FOUND)
        );
        assert_eq!(none_found.read, None);

        let not_answered = of(nothing(vec![weekly]));
        assert_eq!(
            not_answered.message.as_deref(),
            Some(words::ASK_LIBRARY_NOT_ANSWERED)
        );
        assert_eq!(not_answered.read.as_deref(), Some("Read Weekly sync"));
        assert_eq!(not_answered.read_meetings.len(), 1);

        let failed = FailedPart {
            part: 1,
            start_ms: 0,
            end_ms: 1,
            error: macalla_core::Error::Audio("no reply".to_string()),
        };
        let not_known = of(LibraryAnswer {
            failed: vec![(weekly, failed)],
            ..nothing(vec![weekly])
        });
        assert_eq!(not_known.verdict, "not_known");
        assert_eq!(
            not_known.message.as_deref(),
            Some(words::ASK_LIBRARY_NOT_KNOWN)
        );

        let failed = FailedPart {
            part: 1,
            start_ms: 0,
            end_ms: 1,
            error: macalla_core::Error::Audio("not ready".to_string()),
        };
        let none_asked = of(LibraryAnswer {
            failed: vec![(weekly, failed)],
            ..nothing(Vec::new())
        });
        assert_eq!(none_asked.verdict, "not_known");
        assert_eq!(
            none_asked.message.as_deref(),
            Some(words::ASK_LIBRARY_NONE_ASKED)
        );
        assert_eq!(none_asked.read, None);
    }

    #[test]
    fn a_meeting_sent_before_a_stop_is_still_named() {
        let (meetings, _, _, _) = with_meetings();
        let run = begin(&meetings, None);
        let asker = fake("same", |_| Err(macalla_session::Error::Stopped));
        let failure =
            answer_with(&asker, &run, &mut WhatLeft::default(), &mut |_| {}).expect_err("stopped");
        assert_eq!(failure.message, words::ASK_STOPPED);
        let first = asker.sent.lock().unwrap().clone().unwrap()[0].meeting;
        assert_eq!(failure.read_meetings.len(), 1, "{failure:?}");
        assert_eq!(failure.read_meetings[0].library_id, first);
        assert!(failure.read.is_some());
    }

    #[test]
    fn words_too_common_and_no_word_to_look_for_each_say_so_and_ask_nobody() {
        let meetings = Meetings::default();
        let library = crate::library::Library::in_memory_for_test();
        meetings.use_library(library.clone());
        for i in 0..3 {
            library
                .keep(
                    Origin::Live,
                    i * 10_000,
                    i * 10_000 + 9_000,
                    &[turn("Aoife", 0, "What did we decide about lunch?")],
                    &[],
                )
                .unwrap();
        }
        for (question, sentence) in [
            (
                "What did we decide about lunch?",
                words::ASK_ACROSS_TOO_COMMON,
            ),
            ("Is it ok?", words::ASK_ACROSS_NO_KEYWORD),
        ] {
            let run = meetings
                .begin_library_ask_across(None, question, "same", 0)
                .unwrap();
            let asker = fake("same", |_| Ok(nothing(Vec::new())));
            assert_eq!(
                said(answer_with(
                    &asker,
                    &run,
                    &mut WhatLeft::default(),
                    &mut |_| {}
                ))
                .err()
                .as_deref(),
                Some(sentence),
                "{question}"
            );
            assert!(asker.sent.lock().unwrap().is_none(), "nothing was asked");
            meetings.finish_across(
                run.job,
                Ok(answer_view(&LibraryAnswer::default(), &[], &run)),
                |_| {},
            );
        }
    }

    #[test]
    fn a_question_no_meeting_holds_asks_the_model_nothing() {
        let (meetings, _, _, _) = with_meetings();
        let run = meetings
            .begin_library_ask_across(None, "Any zeppelin plans?", "same", 0)
            .unwrap();
        let calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        struct Counting(std::sync::Arc<std::sync::atomic::AtomicUsize>);
        impl macalla_core::text_model::TextModel for Counting {
            fn ready(&self) -> bool {
                true
            }
            fn complete(&self, _: &str, _: &str) -> macalla_core::Result<String> {
                self.0.fetch_add(1, Ordering::Relaxed);
                Ok("None.".to_string())
            }
        }
        let summariser = Summariser::asking_only(Box::new(Counting(calls.clone())), "Here");
        let mut run = run;
        run.choice = summariser.fingerprint().to_string();
        let answer = answer_with(&summariser, &run, &mut WhatLeft::default(), &mut |_| {})
            .expect("answered");
        assert_eq!(
            calls.load(Ordering::Relaxed),
            0,
            "the model was never asked"
        );
        assert_eq!(
            answer.message.as_deref(),
            Some(words::ASK_LIBRARY_NONE_FOUND)
        );
        assert!(answer.read_meetings.is_empty());
    }

    #[test]
    fn a_library_that_is_off_is_refused_before_anything_starts() {
        let meetings = Meetings::default();
        assert_eq!(
            meetings
                .begin_library_ask_across(None, "What about the parser?", "same", 0)
                .err(),
            Some(CommandError::from(
                crate::meeting_words::LIBRARY_UNAVAILABLE
            ))
        );
        assert!(meetings.0.lock().unwrap().running.is_none(), "no job");
    }

    #[test]
    fn a_question_without_spaces_says_so_and_sends_nothing() {
        let (meetings, _, _, _) = with_meetings();
        let run = meetings
            .begin_library_ask_across(None, "パーサーはいつ出荷されますか", "same", 0)
            .unwrap();
        let asker = fake("same", |_| Ok(nothing(Vec::new())));
        assert_eq!(
            said(answer_with(
                &asker,
                &run,
                &mut WhatLeft::default(),
                &mut |_| {}
            ))
            .err()
            .as_deref(),
            Some(words::ASK_ACROSS_NEEDS_SPACES)
        );
        assert!(asker.sent.lock().unwrap().is_none(), "nothing was asked");
    }

    #[test]
    fn an_empty_question_is_refused_before_anything_starts() {
        let (meetings, _, _, _) = with_meetings();
        assert_eq!(
            meetings
                .begin_library_ask_across(None, "  ", "same", 0)
                .err(),
            Some(CommandError::from(words::ASK_EMPTY))
        );
        assert!(meetings.0.lock().unwrap().running.is_none());
    }

    #[test]
    fn while_a_question_runs_another_is_refused_as_busy() {
        let (meetings, _, _, _) = with_meetings();
        let _first = begin(&meetings, None);
        assert_eq!(
            meetings
                .begin_library_ask_across(None, "And?", "same", 0)
                .err(),
            Some(CommandError::from(words::ASK_BUSY))
        );
    }

    #[test]
    fn stop_stops_only_this_question_and_the_job_ends_before_the_page_is_told() {
        let (meetings, _, _, _) = with_meetings();
        let run = begin(&meetings, None);
        meetings.stop_job(run.job + 1);
        assert!(!run.stop.load(Ordering::Relaxed), "another job's stop");
        meetings.stop_job(run.job);
        assert!(run.stop.load(Ordering::Relaxed));

        let asker = fake("same", |_| Err(macalla_session::Error::Stopped));
        let outcome = answer_with(&asker, &run, &mut WhatLeft::default(), &mut |_| {});
        let failure = outcome.clone().expect_err("stopped");
        assert_eq!(failure.message, words::ASK_STOPPED);
        let mut told = None;
        meetings.finish_across(run.job, outcome, |t| {
            assert!(meetings.0.lock().unwrap().running.is_none());
            told = Some(t);
        });
        assert_eq!(
            told,
            Some(Err(LibraryErrorEvent {
                job: run.job,
                message: words::ASK_STOPPED.to_string(),
                read: failure.read.clone(),
                read_meetings: failure.read_meetings.clone(),
            }))
        );
        assert!(begin_ok(&meetings), "the next question can start");
    }

    fn begin_ok(meetings: &Meetings) -> bool {
        meetings
            .begin_library_ask_across(None, "Next?", "same", 0)
            .is_ok()
    }

    #[test]
    fn progress_comes_under_the_questions_job_and_a_panic_ends_as_a_sentence() {
        let (meetings, _, _, _) = with_meetings();
        let run = begin(&meetings, None);
        let mut events = Vec::new();
        let result = run_across(
            &run,
            || Ok(fake("same", |_| Ok(nothing(Vec::new())))),
            &mut |e| events.push(e),
        );
        assert!(result.is_ok());
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].job, run.job);

        let result = run_across(
            &run,
            || Ok(fake("same", |_| panic!("the model blew up"))),
            &mut |_| {},
        );
        assert_eq!(said(result).err().as_deref(), Some(words::ASK_WENT_WRONG));
    }

    #[test]
    fn a_panic_after_a_meeting_was_sent_still_names_it() {
        let (meetings, _, _, _) = with_meetings();
        let run = begin(&meetings, None);
        let first = Arc::new(Mutex::new(None));
        let seen = first.clone();
        let result = run_across(
            &run,
            || {
                Ok(fake("same", move |sources| {
                    *seen.lock().unwrap() = Some(sources[0].meeting);
                    panic!("the reply could not be read")
                }))
            },
            &mut |_| {},
        );
        let failure = result.expect_err("panicked");
        assert_eq!(failure.message, words::ASK_WENT_WRONG);
        let sent: Vec<i64> = failure.read_meetings.iter().map(|m| m.library_id).collect();
        assert_eq!(sent, first.lock().unwrap().into_iter().collect::<Vec<_>>());
        assert!(failure.read.is_some());
    }

    #[test]
    fn a_provider_that_is_not_ready_names_nothing_as_sent() {
        struct NotReady;
        impl macalla_core::text_model::TextModel for NotReady {
            fn ready(&self) -> bool {
                false
            }
            fn complete(&self, _: &str, _: &str) -> macalla_core::Result<String> {
                panic!("nothing is sent")
            }
        }
        let (meetings, _, _, _) = with_meetings();
        let mut run = begin(&meetings, None);
        let summariser = Summariser::asking_only(Box::new(NotReady), "Here");
        run.choice = summariser.fingerprint().to_string();
        let answer = answer_with(&summariser, &run, &mut WhatLeft::default(), &mut |_| {})
            .expect("answered");
        assert_eq!(answer.verdict, "not_known");
        assert_eq!(answer.read_meetings, Vec::new());
        assert_eq!(answer.read, None);
    }

    #[test]
    fn a_panic_inside_the_providers_request_still_names_the_meeting() {
        struct PanicsInComplete;
        impl macalla_core::text_model::TextModel for PanicsInComplete {
            fn ready(&self) -> bool {
                true
            }
            fn complete(&self, _: &str, _: &str) -> macalla_core::Result<String> {
                panic!("the client blew up")
            }
        }
        let (meetings, library, _, _) = with_meetings();
        let mut run = begin(&meetings, None);
        let first = match library
            .pick_for_question(None, &run.question, 0)
            .expect("picked")
        {
            Pick::Picked(picked) => picked[0].meeting.id,
            other => panic!("not picked: {other:?}"),
        };
        let build = || -> Result<Summariser, String> {
            Ok(Summariser::asking_only(Box::new(PanicsInComplete), "Here"))
        };
        run.choice = build().map(|s| s.fingerprint().to_string()).unwrap();
        let failure = run_across(&run, build, &mut |_| {}).expect_err("panicked");
        assert_eq!(failure.message, words::ASK_WENT_WRONG);
        let sent: Vec<i64> = failure.read_meetings.iter().map(|m| m.library_id).collect();
        assert_eq!(sent, vec![first]);
    }

    #[test]
    fn the_new_sentences_are_whole_catalogue_entries() {
        let w = crate::library::library_words();
        assert_eq!(words::ASK_READ_LEAD, "Read these meetings:");
        assert_eq!(
            words::ASK_ACROSS_TOO_COMMON,
            "Your question's words are in most of these meetings, so they don't say which ones to read, and nothing was sent. Try a word that only a few meetings would have."
        );
        assert_eq!(
            words::ASK_ACROSS_NO_KEYWORD,
            "Your question has no word to look for in your meetings, so nothing was sent."
        );
        assert_eq!(
            w.asking_meeting,
            "Asking with {provider}, meeting {meeting} of {of}"
        );
        assert!(w.ask_folder_lede.contains("{folder}"));
        for lede in [w.ask_library_lede, w.ask_folder_lede] {
            assert!(lede.contains("up to {count} meetings"), "{lede}");
        }
        assert_eq!(w.ask_max_meetings, "5");
        assert_eq!(
            words::ASK_ACROSS_NEEDS_SPACES,
            "Asking across meetings needs a question with spaces between its words, so nothing was sent."
        );
        assert!(w.ask_next.contains("{question}"));
    }
}
