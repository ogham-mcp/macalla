// SPDX-License-Identifier: MIT
//! Asking one question of a meeting in the library. Humble: what is sent and
//! what is kept are `macalla_core::meeting_ask`'s rules, and asking is
//! `macalla_session::summary::Summariser::ask`. This maps them to a command
//! and events, runs the question on a thread of its own, and words the answer.
//!
//! - **The summary's choice, and its checks.** A question goes to the provider
//!   the summary uses ([`super::summary_config`]), and only while that choice
//!   is still the one the page showed ([`super::same_summary_choice`]).
//! - **A job like a summary,** one at a time, stopped by `meeting_cancel`.
//!   It is not marked as a summary, so a page that opens meanwhile does not
//!   show one running.
//! - **The turns the summary reads,** as the Files page or the library
//!   holds them now. The person's notes are not sent.
//! - **Nothing is kept.** The answer goes to the page that asked, as
//!   `meeting-answer`, and nowhere else.
//! - **A meeting in the Trash is not asked:** the library does not give it
//!   back, so the question is refused as for any meeting that is not there.

use super::{
    library_view, said_view, same_summary_choice, say, summary_config, summary_progress,
    summary_turns, CommandError, ErrorEvent, ItemView, MeetingView, Meetings, SummaryProgressEvent,
};
use crate::meetings_words as words;
use macalla_core::meeting_ask::{Answer, Question, Verdict};
use macalla_core::meeting_summary::PartProgress;
use macalla_core::vtt::Turn;
use macalla_platform::secrets::SystemSecrets;
use macalla_session::summary::Summariser;
use serde::Serialize;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use tauri::{AppHandle, Emitter, State, Wry};

/// An answer as the page shows it, on `meeting-answer`. Every sentence is
/// already worded: the page shows what is here and decides nothing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AnswerView {
    /// The job's own number, as `library_ask` returned it: the one the
    /// matching `meeting-error` and `ask-progress` carry.
    pub job: u64,
    /// The meeting in the library that was asked.
    pub library_id: i64,
    /// The question that was asked, as it was sent (collapsed, and cut to the limit).
    pub question: String,
    /// `answered`, `not_answered` or `not_known`.
    pub verdict: &'static str,
    /// Up to five, each with its quote and where it was said, as a summary's
    /// items are.
    pub points: Vec<ItemView>,
    /// In place of points: the meeting does not answer, or whether it does is
    /// not known.
    pub message: Option<String>,
    /// After the points, when parts of the meeting could not be asked.
    pub partial: Option<String>,
    /// After the points, when some that passed the check were left out.
    pub cut: Option<String>,
}

/// What asks the question: the summary's provider, or a fake in a test.
pub(super) trait Asker {
    /// The choices that built, as the page was shown them.
    fn fingerprint(&self) -> &str;
    fn ask(
        &self,
        turns: &[Turn],
        question: &Question,
        on_progress: &mut dyn FnMut(PartProgress),
        stop: &AtomicBool,
    ) -> Result<Answer, macalla_session::Error>;
}

impl Asker for Summariser {
    fn fingerprint(&self) -> &str {
        Summariser::fingerprint(self)
    }

    fn ask(
        &self,
        turns: &[Turn],
        question: &Question,
        on_progress: &mut dyn FnMut(PartProgress),
        stop: &AtomicBool,
    ) -> Result<Answer, macalla_session::Error> {
        Summariser::ask(self, turns, question, on_progress, stop)
    }
}

/// A question to ask: everything its thread needs.
pub(super) struct AskRun {
    /// The job's own number, as `library_ask` returns it and the page's
    /// events carry it.
    pub job: u64,
    pub library_id: i64,
    pub view: MeetingView,
    pub question: Question,
    /// The summary choice the page showed.
    pub choice: String,
    pub stop: Arc<AtomicBool>,
}

/// The answer as the page shows it: each verdict has its own sentence.
pub(super) fn answer_view(answer: &Answer, run: &AskRun) -> AnswerView {
    let verdict = answer.verdict();
    let points = answer
        .points
        .iter()
        .map(|point| ItemView {
            text: point.text.clone(),
            quote: point.quote.clone(),
            owner: None,
            turn: point.said.turn,
            said: said_view(Some(&point.said), &run.view.turns),
            from_notes: false,
        })
        .collect();
    let cut = match answer.cut {
        0 => None,
        1 => Some(words::ASK_CUT_ONE.to_string()),
        count => Some(words::ASK_CUT_MANY.replace("{count}", &count.to_string())),
    };
    AnswerView {
        job: run.job,
        library_id: run.library_id,
        question: run.question.text().to_string(),
        verdict: verdict.name(),
        points,
        message: match verdict {
            Verdict::Answered => None,
            Verdict::NotAnswered => Some(words::ASK_NOT_ANSWERED.to_string()),
            Verdict::NotKnown => Some(words::ASK_NOT_KNOWN.to_string()),
        },
        partial: (verdict == Verdict::Answered && !answer.failed.is_empty())
            .then(|| words::ASK_PARTIAL.to_string()),
        cut,
    }
}

/// Ask the question of `run` with `asker`, once `asker` is still the choice
/// the page showed. A stop that lands before the last reply came back ends
/// it as stopped. Nothing is sent when the choice changed.
pub(super) fn answer_with(
    asker: &dyn Asker,
    run: &AskRun,
    on_progress: &mut dyn FnMut(PartProgress),
) -> Result<AnswerView, String> {
    same_summary_choice(&run.choice, asker.fingerprint())?;
    let turns = summary_turns(&run.view);
    match asker.ask(&turns, &run.question, on_progress, &run.stop) {
        Ok(answer) => Ok(answer_view(&answer, run)),
        Err(macalla_session::Error::Stopped) => Err(words::ASK_STOPPED.to_string()),
        Err(other) => Err(say(other)),
    }
}

/// The body of a question's thread, with no Tauri in it: build the asker
/// (`build`, which can wait on the keychain), ask, and tell `progress` each
/// part as it starts and finishes, as an event for the job. A panic ends as a
/// sentence, and a build that fails as the sentence it gives.
pub(super) fn run_ask<A: Asker>(
    run: &AskRun,
    build: impl FnOnce() -> Result<A, String>,
    progress: &mut dyn FnMut(SummaryProgressEvent),
) -> Result<AnswerView, String> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let asker = build()?;
        answer_with(&asker, run, &mut |p| {
            progress(summary_progress(run.job, p));
        })
    }))
    .unwrap_or_else(|_| Err(words::ASK_WENT_WRONG.to_string()))
}

impl Meetings {
    /// Start a question about library meeting `id`: refused, with nothing
    /// started, for a question of nothing but whitespace, a meeting that is
    /// not kept or is in the Trash, and while a job runs. The meeting is the
    /// Files page's when it is that one, so a correction made there is asked
    /// about, and otherwise as the library keeps it: the turns a summary of
    /// it would read. The job is marked as a question.
    pub(super) fn begin_library_ask(
        &self,
        id: i64,
        question: &str,
        choice: &str,
    ) -> Result<AskRun, CommandError> {
        let question =
            Question::new(question).ok_or_else(|| CommandError::from(words::ASK_EMPTY))?;
        let library = self
            .0
            .lock()
            .map_err(|_| crate::meeting_words::STATE_UNREADABLE)?
            .library
            .clone();
        let kept = library
            .meeting(id)?
            .ok_or_else(|| CommandError::from(words::GONE))?;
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
        if let Some(running) = inner.running.as_mut() {
            running.question = true;
        }
        let view = on_page.unwrap_or_else(|| library_view(job, kept));
        Ok(AskRun {
            job,
            library_id: id,
            view,
            question,
            choice: choice.to_string(),
            stop,
        })
    }

    /// A question's thread has its outcome: end the job, then tell the page,
    /// in that order, so a job the page starts on hearing it is not refused
    /// as busy.
    fn finish_ask(&self, job: u64, outcome: Result<AnswerView, String>, tell: impl FnOnce(Told)) {
        if let Ok(mut inner) = self.0.lock() {
            if inner.running.as_ref().is_some_and(|r| r.job == job) {
                inner.running = None;
            }
        }
        tell(match outcome {
            Ok(answer) => Told::Answer(answer),
            Err(message) => Told::Error(ErrorEvent { job, message }),
        });
    }
}

/// What a question's thread tells the page as the job ends.
#[derive(Debug, PartialEq, Eq)]
enum Told {
    Answer(AnswerView),
    Error(ErrorEvent),
}

/// Ask `question` of meeting `id` in the library, with the summary's choice
/// ([`summary_config`]), on a thread of its own, sending it only while that
/// choice is still `choice`, the one the page showed. The answer arrives as
/// `meeting-answer`; a failure or a stop as `ask-error`, and progress,
/// each part as it starts and finishes, as `ask-progress`. All three carry
/// the job this returns. Nothing is kept.
#[tauri::command]
pub fn library_ask(
    app: AppHandle<Wry>,
    meetings: State<'_, Meetings>,
    history: State<'_, crate::history::HistoryHandle>,
    id: i64,
    question: String,
    choice: String,
) -> Result<u64, CommandError> {
    let choices = summary_config(&history);
    let run = meetings.begin_library_ask(id, &question, &choice)?;
    let job = run.job;
    let meetings_for_thread = meetings.inner().clone();
    let spawned = std::thread::Builder::new()
        .name("macalla-ask".into())
        .spawn(move || {
            let outcome = run_ask(
                &run,
                || Summariser::build(&choices, &SystemSecrets::new()).map_err(say),
                &mut |event| {
                    let _ = app.emit("ask-progress", event);
                },
            );
            // Whatever came back, including a stop or a failure: requests
            // were made, and what they taught is worth keeping.
            tauri::Manager::state::<crate::history::HistoryHandle>(&app).save_learned();
            meetings_for_thread.finish_ask(job, outcome, |told| match told {
                Told::Answer(answer) => {
                    let _ = app.emit("meeting-answer", &answer);
                }
                // Its own event, not `meeting-error`: the Files page owns no
                // question and must not show one's stop as its own.
                Told::Error(error) => {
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
            meetings.finish_ask(job, Err(String::new()), |_| {});
            Err(words::ASK_NOT_STARTED.into())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use macalla_core::meeting_ask::{AnswerPoint, FailedPart};
    use macalla_core::meeting_summary::Said;
    use macalla_core::meetings::{MeetingStore, Origin};
    use std::sync::atomic::Ordering;

    fn turn(speaker: &str, start_ms: u64, text: &str) -> Turn {
        Turn {
            speaker: Some(speaker.to_string()),
            start_ms,
            end_ms: start_ms + 2_000,
            text: text.to_string(),
        }
    }

    fn with_meeting() -> (Meetings, crate::library::Library, i64) {
        let meetings = Meetings::default();
        let library = crate::library::Library::in_memory_for_test();
        meetings.use_library(library.clone());
        let id = library
            .keep(
                Origin::Live,
                0,
                9_000,
                &[
                    turn("Aoife", 0, "We ship the parser on Friday."),
                    turn("Ben", 65_000, "I will send the notes."),
                ],
                &[],
            )
            .expect("the meeting is kept");
        (meetings, library, id)
    }

    fn point(turn: usize, start_ms: u64) -> AnswerPoint {
        AnswerPoint {
            text: "It ships Friday".to_string(),
            quote: "We ship the parser on Friday.".to_string(),
            said: Said { turn, start_ms },
            part: 1,
        }
    }

    fn failed(part: usize) -> FailedPart {
        FailedPart {
            part,
            start_ms: 0,
            end_ms: 1,
            error: macalla_core::Error::Audio("no reply".to_string()),
        }
    }

    fn answer(points: usize, cut: usize, failed_parts: usize) -> Answer {
        Answer {
            points: (0..points).map(|_| point(0, 0)).collect(),
            cut,
            dropped: Vec::new(),
            failed: (1..=failed_parts).map(failed).collect(),
            parts: 2,
        }
    }

    type Reply =
        dyn Fn(&mut dyn FnMut(PartProgress), &AtomicBool) -> Result<Answer, macalla_session::Error>;

    /// An asker that returns what `reply` makes, under its own fingerprint.
    struct Fake {
        fingerprint: &'static str,
        reply: Box<Reply>,
        asked: std::cell::Cell<bool>,
    }

    impl Asker for Fake {
        fn fingerprint(&self) -> &str {
            self.fingerprint
        }
        fn ask(
            &self,
            _: &[Turn],
            _: &Question,
            on_progress: &mut dyn FnMut(PartProgress),
            stop: &AtomicBool,
        ) -> Result<Answer, macalla_session::Error> {
            self.asked.set(true);
            (self.reply)(on_progress, stop)
        }
    }

    fn fake(
        fingerprint: &'static str,
        reply: impl Fn(&mut dyn FnMut(PartProgress), &AtomicBool) -> Result<Answer, macalla_session::Error>
            + 'static,
    ) -> Fake {
        Fake {
            fingerprint,
            reply: Box::new(reply),
            asked: std::cell::Cell::new(false),
        }
    }

    fn begin(meetings: &Meetings, id: i64) -> AskRun {
        begin_as(meetings, id, "same")
    }

    fn begin_as(meetings: &Meetings, id: i64, choice: &str) -> AskRun {
        meetings
            .begin_library_ask(id, "What was decided?", choice)
            .expect("the question starts")
    }

    #[test]
    fn a_meeting_in_the_trash_is_not_asked() {
        let (meetings, library, id) = with_meeting();
        assert!(library.meeting(id).unwrap().is_some(), "it is there before");
        library
            .store_for_test(|store| store.delete(id, 5))
            .expect("the library is open");

        let refused = meetings.begin_library_ask(id, "What was decided?", "same");

        assert_eq!(refused.err(), Some(CommandError::from(words::GONE)));
        assert!(
            meetings.0.lock().unwrap().running.is_none(),
            "a refusal starts no job"
        );
    }

    #[test]
    fn a_meeting_that_is_not_kept_is_not_asked() {
        let (meetings, _, id) = with_meeting();
        assert!(meetings
            .begin_library_ask(id + 100, "Why?", "same")
            .is_err());
    }

    #[test]
    fn an_empty_question_is_refused_before_anything_starts() {
        let (meetings, _, id) = with_meeting();
        for empty in ["", "   ", "\n\t "] {
            assert_eq!(
                meetings.begin_library_ask(id, empty, "same").err(),
                Some(CommandError::from(words::ASK_EMPTY)),
                "{empty:?}"
            );
        }
        assert!(meetings.0.lock().unwrap().running.is_none());
    }

    #[test]
    fn while_a_question_runs_the_refusal_says_a_question_runs_not_a_file() {
        let (meetings, _, id) = with_meeting();
        let _first = begin(&meetings, id);
        let expected = Some(CommandError::from(words::ASK_BUSY));
        assert_eq!(
            meetings.begin_library_ask(id, "And?", "same").err(),
            expected
        );
        assert_eq!(
            meetings.begin().err(),
            expected,
            "a file is refused the same"
        );
    }

    #[test]
    fn a_batch_drop_is_refused_with_the_questions_sentence_while_a_question_runs() {
        let (meetings, _, id) = with_meeting();
        assert_eq!(meetings.refuse_if_busy(), Ok(()));
        let _run = begin(&meetings, id);
        assert_eq!(
            meetings.refuse_if_busy(),
            Err(CommandError::from(words::ASK_BUSY))
        );
    }

    #[test]
    fn a_batch_drop_is_refused_with_the_files_sentence_while_a_file_runs() {
        let meetings = Meetings::default();
        let (_, _) = meetings.begin().unwrap();
        assert_eq!(
            meetings.refuse_if_busy(),
            Err(CommandError::from(crate::files::BUSY))
        );
    }

    #[test]
    fn a_job_that_is_not_a_question_is_refused_with_the_files_sentence() {
        let (meetings, _, id) = with_meeting();
        let (_, _) = meetings.begin().unwrap();
        assert_eq!(
            meetings.begin_library_ask(id, "And?", "same").err(),
            Some(CommandError::from(crate::files::BUSY))
        );
    }

    #[test]
    fn a_live_meeting_may_start_while_a_question_runs_and_stops_it() {
        let (meetings, _, id) = with_meeting();
        let run = begin(&meetings, id);

        let started = meetings.begin_live();

        assert!(started.is_ok(), "{:?}", started.err());
        assert!(run.stop.load(Ordering::Relaxed), "the question was stopped");
        // Its thread ends later and must not end the live meeting's job.
        meetings.finish_ask(run.job, Err(words::ASK_STOPPED.into()), |_| {});
        assert!(meetings.0.lock().unwrap().running.is_some());
    }

    #[test]
    fn a_live_meeting_is_never_replaced_by_a_question_or_stopped_for_one() {
        let (meetings, _, id) = with_meeting();
        let (_, _) = meetings.begin_live().unwrap();
        assert_eq!(
            meetings.begin_library_ask(id, "And?", "same").err(),
            Some(CommandError::from(crate::meeting_words::LIVE_BUSY))
        );
    }

    #[test]
    fn stopping_by_job_stops_only_that_job() {
        let (meetings, _, id) = with_meeting();
        let run = begin(&meetings, id);

        meetings.stop_job(run.job + 1);
        assert!(!run.stop.load(Ordering::Relaxed), "another job's stop");

        meetings.stop_job(run.job);
        assert!(run.stop.load(Ordering::Relaxed));
    }

    #[test]
    fn stopping_with_no_job_still_stops_whatever_runs() {
        let (meetings, _, id) = with_meeting();
        let run = begin(&meetings, id);
        meetings.stop();
        assert!(run.stop.load(Ordering::Relaxed));
    }

    #[test]
    fn a_question_reads_the_turns_the_summary_reads() {
        let (meetings, _, id) = with_meeting();
        let run = begin(&meetings, id);
        assert_eq!(run.question.text(), "What was decided?");
        let turns = summary_turns(&run.view);
        assert_eq!(turns.len(), 2);
        assert_eq!(turns[1].text, "I will send the notes.");
        assert_eq!(run.view.library_id, Some(id));
    }

    #[test]
    fn a_changed_choice_sends_nothing() {
        let (meetings, _, id) = with_meeting();
        let run = begin_as(&meetings, id, "shown");
        let asker = fake("now", |_, _| Ok(answer(1, 0, 0)));

        let result = answer_with(&asker, &run, &mut |_| {});

        assert_eq!(
            result,
            Err(crate::meetings_words::CHOICE_CHANGED_SUMMARY.to_string())
        );
        assert!(!asker.asked.get(), "nothing was asked");
    }

    #[test]
    fn the_answer_carries_the_jobs_number_the_question_and_where_each_quote_was_said() {
        let (meetings, _, id) = with_meeting();
        let mut run = begin(&meetings, id);
        run.view.job = run.job + 100;
        let asker = fake("same", |_, _| {
            Ok(Answer {
                points: vec![point(1, 65_000)],
                ..answer(0, 0, 0)
            })
        });

        let result = answer_with(&asker, &run, &mut |_| {}).expect("answered");

        assert_eq!((result.library_id, result.verdict), (id, "answered"));
        assert_eq!(result.job, run.job, "the slot's job, not the meeting's");
        assert_eq!(result.question, "What was decided?");
        assert_eq!(result.points.len(), 1);
        assert_eq!(result.points[0].turn, 1);
        assert_eq!(result.points[0].said, "Ben, 1:05");
        assert!(!result.points[0].from_notes);
    }

    #[test]
    fn stop_stops_a_question_and_the_job_ends_before_the_page_is_told() {
        let (meetings, _, id) = with_meeting();
        let run = begin(&meetings, id);
        let asker = fake("same", |_, stop| {
            // A model that is out until the person presses Stop.
            while !stop.load(Ordering::Relaxed) {
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
            Err(macalla_session::Error::Stopped)
        });
        let thread = {
            let meetings = meetings.clone();
            let job = run.job;
            std::thread::spawn(move || {
                std::thread::sleep(std::time::Duration::from_millis(20));
                meetings.stop_job(job);
            })
        };

        let outcome = answer_with(&asker, &run, &mut |_| {});
        thread.join().unwrap();
        assert_eq!(outcome, Err(words::ASK_STOPPED.to_string()));

        let mut told = None;
        meetings.finish_ask(run.job, outcome, |t| {
            assert!(
                meetings.0.lock().unwrap().running.is_none(),
                "the job has ended when the page hears of it"
            );
            told = Some(t);
        });
        assert_eq!(
            told,
            Some(Told::Error(ErrorEvent {
                job: run.job,
                message: words::ASK_STOPPED.to_string()
            }))
        );
        assert!(
            meetings.begin_library_ask(id, "Again?", "same").is_ok(),
            "a new question can start"
        );
    }

    #[test]
    fn a_failure_is_said_as_a_sentence_for_the_page() {
        let (meetings, _, id) = with_meeting();
        let run = begin(&meetings, id);
        let asker = fake("same", |_, _| Err(macalla_session::Error::NothingHeard));
        let result = answer_with(&asker, &run, &mut |_| {});
        assert_eq!(result, Err(say(macalla_session::Error::NothingHeard)));
    }

    #[test]
    fn each_verdict_has_its_own_sentence() {
        let (meetings, _, id) = with_meeting();
        let run = begin(&meetings, id);
        let of = |answer: Answer| answer_view(&answer, &run);

        let answered = of(answer(2, 0, 0));
        assert_eq!(answered.verdict, "answered");
        assert_eq!(
            (answered.message, answered.partial, answered.cut),
            (None, None, None)
        );

        let partial = of(answer(2, 0, 1));
        assert_eq!(partial.verdict, "answered");
        assert_eq!(partial.partial.as_deref(), Some(words::ASK_PARTIAL));
        assert_eq!(partial.message, None);

        let not_answered = of(answer(0, 0, 0));
        assert_eq!(not_answered.verdict, "not_answered");
        assert_eq!(
            not_answered.message.as_deref(),
            Some(words::ASK_NOT_ANSWERED)
        );
        assert!(not_answered.points.is_empty());
        assert_eq!(
            not_answered.partial, None,
            "no points, so nothing is partial"
        );

        let some_failed = of(answer(0, 0, 1));
        assert_eq!(some_failed.verdict, "not_known");
        assert_eq!(some_failed.message.as_deref(), Some(words::ASK_NOT_KNOWN));
        assert_eq!(some_failed.partial, None);

        let every_part_failed = of(answer(0, 0, 2));
        assert_eq!(every_part_failed.verdict, "not_known");
        assert_eq!(
            every_part_failed.message.as_deref(),
            Some(words::ASK_NOT_KNOWN)
        );
    }

    #[test]
    fn points_left_out_are_counted_in_a_whole_sentence_each() {
        let (meetings, _, id) = with_meeting();
        let run = begin(&meetings, id);
        let cut = |count| answer_view(&answer(5, count, 0), &run).cut;
        assert_eq!(cut(0), None);
        assert_eq!(cut(1).as_deref(), Some(words::ASK_CUT_ONE));
        assert_eq!(
            cut(3).as_deref(),
            Some("3 more points were left out to keep the answer short.")
        );
    }

    #[test]
    fn the_page_has_a_whole_entry_for_each_suggested_question_and_the_answer_line() {
        let words = crate::library::library_words();
        assert_eq!(
            [
                words.ask_suggest_decided,
                words.ask_suggest_agreed,
                words.ask_suggest_open,
                words.ask_suggest_dates
            ],
            [
                "What was decided?",
                "What did I agree to do?",
                "What is still open?",
                "What dates or deadlines came up?"
            ]
        );
        assert_eq!(words.ask_max_chars, "300");
        assert_eq!(
            words.ask_quotes,
            "Each point quotes what was really said, and who said it and when. Whether it answers your question is yours to judge."
        );
        assert_ne!(words.ask_quotes, words.summary_quotes);
    }

    #[test]
    fn a_running_question_reports_its_progress_under_its_own_job() {
        let (meetings, _, id) = with_meeting();
        let mut run = begin(&meetings, id);
        // A meeting on the Files page keeps the number it was made under.
        run.view.job = run.job + 100;
        let mut events = Vec::new();

        let result = run_ask(
            &run,
            || {
                Ok(fake("same", |progress, _| {
                    progress(PartProgress::Started { part: 1, of: 2 });
                    progress(PartProgress::Finished { part: 1, of: 2 });
                    Ok(answer(1, 0, 0))
                }))
            },
            &mut |event| events.push(event),
        );

        assert!(result.is_ok());
        assert_eq!(events.len(), 2);
        assert!(events.iter().all(|e| e.job == run.job && e.of == 2));
        assert_eq!((events[0].stage, events[1].stage), ("started", "finished"));
        assert_ne!(run.job, run.view.job, "not the meeting's number");
    }

    #[test]
    fn a_panic_while_asking_ends_as_a_sentence_not_a_dead_thread() {
        let (meetings, _, id) = with_meeting();
        let run = begin(&meetings, id);

        let result = run_ask(
            &run,
            || Ok(fake("same", |_, _| panic!("the model blew up"))),
            &mut |_| {},
        );

        assert_eq!(result, Err(words::ASK_WENT_WRONG.to_string()));
        // And the page is told, with the job ended first.
        let mut told = None;
        meetings.finish_ask(run.job, result, |t| told = Some(t));
        assert_eq!(
            told,
            Some(Told::Error(ErrorEvent {
                job: run.job,
                message: words::ASK_WENT_WRONG.to_string()
            }))
        );
    }

    #[test]
    fn a_provider_that_cannot_be_built_is_reported_and_nothing_is_asked() {
        let (meetings, _, id) = with_meeting();
        let run = begin(&meetings, id);
        let mut events = 0;

        let result = run_ask::<Fake>(
            &run,
            || Err("No provider is chosen.".to_string()),
            &mut |_| events += 1,
        );

        assert_eq!(result, Err("No provider is chosen.".to_string()));
        assert_eq!(events, 0);
    }
}
