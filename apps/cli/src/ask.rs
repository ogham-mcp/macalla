// SPDX-License-Identifier: MIT
//! `macalla ask`: a question about one transcript file, answered in quoted
//! points only.
//!
//! The use case is `macalla_session::summary::Summariser::ask`, which asks the
//! question with the provider the flags name, as `macalla summarise` does; the
//! rules for what is sent and kept are `macalla_core::meeting_ask`'s. This
//! reads the file, says where the words go before anything is sent, and says
//! what came back in `words`' sentences.

use crate::{clock, words};
use anyhow::Result;
use macalla_core::meeting_ask::{Answer, Question, Verdict, MAX_PART_POINTS, MAX_POINTS};
use macalla_core::meeting_summary::DropCause;
use macalla_core::vtt::Turn;
use macalla_platform::secrets::SystemSecrets;
use macalla_session::choice::{CleanupReach, EnhancerChoice};
use macalla_session::summary::{Summariser, TranscriptFile};
use std::path::Path;
use std::sync::atomic::AtomicBool;

/// The transcript file at `path`, read; a file that cannot be read as a
/// transcript fails with the sentence `words` has for it. Shared with
/// `summarise`.
pub(crate) fn read_transcript(path: &Path) -> Result<TranscriptFile> {
    macalla_session::summary::read_transcript(path).map_err(|error| {
        match words::transcript_unreadable(&error) {
            Some(sentence) => anyhow::anyhow!(sentence),
            None => error.into(),
        }
    })
}

/// Ask `question` of the transcript at `path` with the provider `choices`
/// name, and print the answer. Fails when the question is empty or no part
/// could be asked; parts that failed beside others are said on stderr.
pub(crate) fn ask_file(
    path: &Path,
    question: &str,
    choices: &[EnhancerChoice],
    json: bool,
) -> Result<()> {
    let Some(question) = Question::new(question) else {
        anyhow::bail!(words::ASK_NO_QUESTION);
    };
    let transcript = read_transcript(path)?;
    let asker = Summariser::build(choices, &SystemSecrets::new())?;
    eprintln!(
        "{}",
        words::ask_goes_to(asker.destination(), asker.reach() == CleanupReach::Local)
    );
    if question.shortened() {
        eprintln!("{}", words::ASK_QUESTION_SHORTENED);
    }
    let answer = asker.ask(
        &transcript.turns,
        &question,
        &mut |_| {},
        &AtomicBool::new(false),
    )?;
    for dropped in &answer.dropped {
        tracing::debug!(
            "answer line dropped, part {}: {}: {}",
            dropped.part,
            DropCause::Guard(dropped.reason).explain(),
            dropped.line
        );
    }
    for failed in &answer.failed {
        eprintln!(
            "{}",
            words::ask_part_failed(failed.part, answer.parts, &failed.error.to_string())
        );
    }
    print!(
        "{}",
        render_answer(&answer, &transcript.turns, &question, json)
    );
    if !answer.failed.is_empty() && answer.failed.len() == answer.parts {
        anyhow::bail!(words::ASK_EVERY_PART_FAILED);
    }
    Ok(())
}

/// The answer as it is printed: each point with when it was said and who said
/// it, or the sentence for no answer, a line when the cap left points out, and
/// a line when some parts could not be asked.
fn render_answer(answer: &Answer, turns: &[Turn], question: &Question, json: bool) -> String {
    let speaker = |turn: usize| turns.get(turn).and_then(|turn| turn.speaker.as_deref());
    // Points came back, but parts that could not be asked may hold more. With
    // no points, the not-known verdict says so already.
    let partial = answer.verdict() == Verdict::Answered && !answer.failed.is_empty();
    if json {
        let points: Vec<serde_json::Value> = answer
            .points
            .iter()
            .map(|point| {
                serde_json::json!({
                    "text": point.text,
                    "quote": point.quote,
                    "speaker": speaker(point.said.turn),
                    "turn": point.said.turn,
                    "start_ms": point.said.start_ms,
                    "part": point.part,
                })
            })
            .collect();
        let dropped: Vec<serde_json::Value> = answer
            .dropped
            .iter()
            .map(|dropped| {
                serde_json::json!({
                    "part": dropped.part,
                    "line": dropped.line,
                    "reason": DropCause::Guard(dropped.reason).name(),
                })
            })
            .collect();
        let failed: Vec<serde_json::Value> = answer
            .failed
            .iter()
            .map(|failed| {
                serde_json::json!({
                    "part": failed.part,
                    "start_ms": failed.start_ms,
                    "end_ms": failed.end_ms,
                    "error": failed.error.to_string(),
                })
            })
            .collect();
        let row = serde_json::json!({
            "question": question.text(),
            "question_shortened": question.shortened(),
            "verdict": answer.verdict().name(),
            "partial": partial,
            "points": points,
            "cut": answer.cut,
            "dropped": dropped,
            "parts": answer.parts,
            "failed_parts": failed,
        });
        return format!("{row}\n");
    }

    let mut out = String::new();
    match answer.verdict() {
        Verdict::Answered => {
            for point in &answer.points {
                out.push_str(&words::ask_point(
                    &clock(point.said.start_ms),
                    speaker(point.said.turn),
                    &point.text,
                    &point.quote,
                ));
                out.push('\n');
            }
            if answer.cut > 0 {
                out.push_str(&words::ask_cut(answer.cut, MAX_POINTS, MAX_PART_POINTS));
                out.push('\n');
            }
            if partial {
                out.push_str(words::ASK_PARTIAL);
                out.push('\n');
            }
        }
        Verdict::NotAnswered => {
            out.push_str(words::ASK_NOT_ANSWERED);
            out.push('\n');
        }
        Verdict::NotKnown => {
            out.push_str(words::ASK_NOT_KNOWN);
            out.push('\n');
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use macalla_core::meeting_ask::{AnswerPoint, DroppedAnswer, FailedPart};
    use macalla_core::meeting_summary::Said;
    use macalla_core::summary::DropReason;

    fn turns() -> Vec<Turn> {
        vec![
            Turn {
                speaker: Some("Aoife Byrne".to_string()),
                start_ms: 0,
                end_ms: 4_000,
                text: "We need to ship the parser by Friday.".to_string(),
            },
            Turn {
                speaker: None,
                start_ms: 65_000,
                end_ms: 70_000,
                text: "Then we test the parser over the weekend.".to_string(),
            },
        ]
    }

    fn answered() -> Answer {
        Answer {
            points: vec![
                AnswerPoint {
                    text: "It ships Friday".to_string(),
                    quote: "We need to ship the parser by Friday.".to_string(),
                    said: Said {
                        turn: 0,
                        start_ms: 0,
                    },
                    part: 1,
                },
                AnswerPoint {
                    text: "Testing at the weekend".to_string(),
                    quote: "we test the parser over the weekend".to_string(),
                    said: Said {
                        turn: 1,
                        start_ms: 65_000,
                    },
                    part: 2,
                },
            ],
            cut: 2,
            dropped: vec![DroppedAnswer {
                part: 1,
                line: "- Monday \"we ship on Monday for sure\"".to_string(),
                reason: DropReason::NotFound,
            }],
            failed: Vec::new(),
            parts: 2,
        }
    }

    fn none(failed: bool) -> Answer {
        Answer {
            points: Vec::new(),
            cut: 0,
            dropped: Vec::new(),
            failed: match failed {
                false => Vec::new(),
                true => vec![FailedPart {
                    part: 2,
                    start_ms: 65_000,
                    end_ms: 70_000,
                    error: macalla_core::Error::Enhance {
                        backend: "fake",
                        message: "refused".to_string(),
                    },
                }],
            },
            parts: 2,
        }
    }

    fn question() -> Question {
        Question::new("When does the parser ship?").unwrap()
    }

    #[test]
    fn an_answer_prints_each_point_with_its_time_and_speaker_and_the_cut() {
        let text = render_answer(&answered(), &turns(), &question(), false);
        assert_eq!(
            text,
            format!(
                "0:00 Aoife Byrne: It ships Friday \"We need to ship the parser by Friday.\"\n\
                 1:05 Testing at the weekend \"we test the parser over the weekend\"\n\
                 {}\n",
                words::ask_cut(2, MAX_POINTS, MAX_PART_POINTS)
            )
        );
    }

    fn partly_answered() -> Answer {
        Answer {
            failed: none(true).failed,
            ..answered()
        }
    }

    #[test]
    fn an_answer_with_parts_not_asked_says_there_may_be_more() {
        let text = render_answer(&partly_answered(), &turns(), &question(), false);
        assert!(
            text.ends_with(&format!(
                "{}\n{}\n",
                words::ask_cut(2, MAX_POINTS, MAX_PART_POINTS),
                words::ASK_PARTIAL
            )),
            "{text}"
        );
        let whole = render_answer(&answered(), &turns(), &question(), false);
        assert!(!whole.contains(words::ASK_PARTIAL), "{whole}");

        let json = |answer: &Answer| -> serde_json::Value {
            serde_json::from_str(&render_answer(answer, &turns(), &question(), true)).unwrap()
        };
        assert_eq!(json(&partly_answered())["partial"], true);
        assert_eq!(json(&answered())["partial"], false);
        assert_eq!(
            json(&none(true))["partial"],
            false,
            "not_known says it already"
        );
    }

    #[test]
    fn no_answer_prints_the_sentence_for_why() {
        assert_eq!(
            render_answer(&none(false), &turns(), &question(), false),
            format!("{}\n", words::ASK_NOT_ANSWERED)
        );
        assert_eq!(
            render_answer(&none(true), &turns(), &question(), false),
            format!("{}\n", words::ASK_NOT_KNOWN)
        );
    }

    #[test]
    fn an_answer_as_json_carries_points_drops_and_failures() {
        let json: serde_json::Value =
            serde_json::from_str(&render_answer(&answered(), &turns(), &question(), true)).unwrap();
        assert_eq!(json["verdict"], "answered");
        assert_eq!(json["question"], "When does the parser ship?");
        assert_eq!(json["question_shortened"], false);
        assert_eq!(json["points"][0]["speaker"], "Aoife Byrne");
        assert_eq!(json["points"][1]["speaker"], serde_json::Value::Null);
        assert_eq!(json["points"][1]["start_ms"], 65_000);
        assert_eq!(json["points"][1]["part"], 2);
        assert_eq!(
            json["points"][0]["quote"],
            "We need to ship the parser by Friday."
        );
        assert_eq!(json["cut"], 2);
        assert_eq!(json["dropped"][0]["reason"], "not_found");
        assert_eq!(json["parts"], 2);

        let json: serde_json::Value =
            serde_json::from_str(&render_answer(&none(true), &turns(), &question(), true)).unwrap();
        assert_eq!(json["verdict"], "not_known");
        assert_eq!(json["points"], serde_json::json!([]));
        assert_eq!(json["failed_parts"][0]["part"], 2);
        assert!(json["failed_parts"][0]["error"]
            .as_str()
            .unwrap()
            .contains("refused"));
    }

    #[test]
    fn an_empty_question_is_refused_before_anything_is_read_or_sent() {
        let error = ask_file(Path::new("/nonexistent/meeting.vtt"), "  \n ", &[], false)
            .unwrap_err()
            .to_string();
        assert_eq!(error, words::ASK_NO_QUESTION);
    }
}
