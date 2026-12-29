// SPDX-License-Identifier: MIT
//! A question asked across several meetings: a folder, or the whole library.
//!
//! The one-meeting rules ([`crate::meeting_ask`]) do all the asking and all
//! the checking. This module adds only what several meetings need:
//!
//! - **Which words are looked for.** [`keywords`]: the question's words of at
//!   least [`MIN_KEYWORD_CHARS`] characters, split and lower-cased as quotes
//!   are matched, each once, the longest [`MAX_KEYWORDS`] of them. A question
//!   written without spaces between its words, as Chinese, Japanese and Thai
//!   are, is refused ([`KeywordsRefused::NoSpaces`]) rather than searched for
//!   as one long word that no meeting holds.
//! - **Which meetings and lines are sent.** The library's own keyword search
//!   finds them, one keyword at a time; a store runs it, and [`rank`] orders
//!   what it found. A meeting or line is ranked by the keywords it holds, each
//!   counting one over the number of meetings (or lines) that hold it, so a
//!   word found in one place says most, and nothing when every one holds it
//!   and a rarer keyword is there. Only those scoring at least
//!   [`KEEP_SHARE`] of the best are sent. Ties keep the order given. [`line_holds`] is the search's own matching rule
//!   ([`crate::meeting_search::MeetingMatch`]) applied to one line.
//! - **How much is sent.** At most [`MAX_MEETINGS`] meetings, each at most
//!   [`MAX_LINES`] lines, and each sent as one call within the same budget a
//!   meeting's part has: the best-ranked lines that fit go, in meeting order
//!   ([`fit_lines`]); a single line too long for a part sends only its first
//!   piece that holds a keyword. So a question across the library sends at most
//!   [`MAX_MEETINGS`] calls of one part each. The person's notes are never
//!   sent, as for one meeting.
//! - **Each meeting is asked as one meeting is,** with its picked lines as its
//!   turns, through whichever of [`crate::meeting_ask`]'s ways of asking the
//!   caller chooses. Every point it keeps is then checked once more, word for
//!   word, against the meeting's whole transcript, by the same rule
//!   ([`crate::summary::check_point`]): picked lines that were far apart are
//!   sent side by side, so a quote running from one into the next would pass
//!   the first check without ever having been said. A point that fails is
//!   dropped, with its reason, as any other.
//! - **The answer** holds at most [`crate::meeting_ask::MAX_POINTS`] points,
//!   meetings in the order they were ranked and each meeting's points in the
//!   order they were said. Every point names its meeting, and where in that
//!   meeting's turns its quote was said.

use crate::meeting_ask::{
    Answer, AnswerPoint, DroppedAnswer, FailedPart, Question, Verdict, MAX_POINTS,
};
use crate::meeting_parts::{self, Labels};
use crate::meeting_search::MeetingQuery;
use crate::meeting_summary::PartProgress;
use crate::summary::{check_point, pieces};
use crate::vtt::Turn;

/// The most meetings one question is sent: 5. Each is one call of one part,
/// so on Apple Intelligence on an M1 Mac, at 15 to 35 seconds a part, a
/// question across the library takes up to about three minutes. A ceiling
/// chosen for that wait, not a measured limit.
pub const MAX_MEETINGS: usize = 5;

/// The most lines one meeting sends: 30. Lines that hold a keyword are
/// usually a sentence or two, so 30 come to well under a part's budget; the
/// budget still decides ([`fit_lines`]).
pub const MAX_LINES: usize = 30;

/// The most keywords looked for: 8, the longest in the question. Each is one
/// search of the meetings in scope.
pub const MAX_KEYWORDS: usize = 8;

/// The shortest keyword, in characters: 3. Shorter words ("a", "to", "we")
/// are in almost every line of a language written with spaces between its
/// words. A language written without them (Chinese, Japanese, Thai) has no
/// words to find this way, and a question in one is refused before any
/// search ([`KeywordsRefused::NoSpaces`]).
// build-less: a length floor rather than a stop-word list per language. Its
// ceiling is a question whose only telling word is one or two characters
// ("Q3"); a word list per language is the upgrade if that shows up.
pub const MIN_KEYWORD_CHARS: usize = 3;

/// The words a question looks for, lower-cased and each once: at least
/// [`MIN_KEYWORD_CHARS`] characters, split as quotes are matched (at every
/// character that is not a letter or digit), the longest [`MAX_KEYWORDS`],
/// in the order they are asked.
pub fn keywords(question: &Question) -> Result<Vec<String>, KeywordsRefused> {
    if written_without_spaces(question.text()) {
        return Err(KeywordsRefused::NoSpaces);
    }
    let mut words: Vec<String> = Vec::new();
    for word in pieces(question.text()) {
        if word.chars().count() >= MIN_KEYWORD_CHARS && !words.contains(&word) {
            words.push(word);
        }
    }
    // The longest, ties going to the earlier, then back in the order asked.
    let mut by_length: Vec<usize> = (0..words.len()).collect();
    by_length.sort_by_key(|&i| std::cmp::Reverse(words[i].chars().count()));
    by_length.truncate(MAX_KEYWORDS);
    by_length.sort_unstable();
    Ok(by_length.into_iter().map(|i| words[i].clone()).collect())
}

/// Whether `text` is written without spaces between its words: no word
/// between its spaces (one with a letter or digit) is in a spaced script, so
/// every one is mostly Chinese, Japanese, Korean or Thai, whatever its
/// length; or one such word is longer than [`UNSPACED_MIN_CHARS`]. A short
/// one inside an otherwise spaced question, such as a name, is searched for.
/// Whitespace and not [`pieces`] decides the word, because pieces split Thai
/// at its vowel and tone marks.
fn written_without_spaces(text: &str) -> bool {
    let words: Vec<&str> = text
        .split_whitespace()
        .filter(|word| word.chars().any(char::is_alphanumeric))
        .collect();
    let mostly = |word: &str| {
        let chars = word.chars().count();
        word.chars().filter(|&c| no_spaces_script(c)).count() * 2 > chars
    };
    (!words.is_empty() && words.iter().all(|w| mostly(w)))
        || words
            .iter()
            .any(|w| mostly(w) && w.chars().count() > UNSPACED_MIN_CHARS)
}

/// Chinese, Japanese (kana and kanji), Korean Hangul and Thai.
fn no_spaces_script(c: char) -> bool {
    matches!(c as u32,
        0x0E00..=0x0E7F // Thai
        | 0x1100..=0x11FF // Hangul Jamo
        | 0x3040..=0x30FF // Hiragana, Katakana
        | 0x3130..=0x318F // Hangul compatibility Jamo
        | 0x3400..=0x4DBF // CJK extension A
        | 0x4E00..=0x9FFF // CJK unified ideographs
        | 0xAC00..=0xD7AF // Hangul syllables
        | 0xF900..=0xFAFF // CJK compatibility ideographs
        | 0xFF66..=0xFF9F // half-width Katakana
    )
}

/// Inside a question that has spaced words, a word mostly in a script
/// written without spaces and longer than this means part of it was written
/// without spaces: 8 characters. A shorter one, such as a name, is searched
/// for. A question with no spaced word at all is refused whatever its length.
pub const UNSPACED_MIN_CHARS: usize = 8;

/// Why a question's words cannot be looked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeywordsRefused {
    /// The question is written without spaces between its words.
    NoSpaces,
}

/// The share of the best score an item needs to be kept: one half. Without
/// it, a word like "decide" in a few meetings sends them all beside the one
/// that holds the word the question is really about. A chosen share, not a
/// measured one.
pub const KEEP_SHARE: f64 = 0.5;

/// Whether a line, said by `speakers` (its speaker, and any name given to its
/// voice), holds `keyword`, by the library search's own rule.
pub fn line_holds(keyword: &str, speakers: &[&str], text: &str) -> bool {
    let query = MeetingQuery {
        words: vec![keyword.to_string()],
        ..MeetingQuery::default()
    };
    let mut m = query.matcher();
    for speaker in speakers {
        m.speaker(speaker);
    }
    m.field(text);
    m.matched()
}

/// The items kept, best first. `holds[i][k]` says whether item `i` holds
/// keyword `k`. A keyword counts one over the number of items that hold it,
/// and nothing when every item holds it and a rarer keyword is there. An
/// item is kept when it scores more than nothing and at least [`KEEP_SHARE`]
/// of the best.
pub fn rank(holds: &[Vec<bool>]) -> Vec<usize> {
    let keywords = holds.iter().map(Vec::len).max().unwrap_or(0);
    let held = |i: &Vec<bool>, k: usize| i.get(k).copied().unwrap_or(false);
    let counts: Vec<usize> = (0..keywords)
        .map(|k| holds.iter().filter(|i| held(i, k)).count())
        .collect();
    let rarest = counts.iter().copied().filter(|&c| c > 0).min();
    let weights: Vec<f64> = counts
        .iter()
        .map(|&count| match count {
            0 => 0.0,
            // In every item, beside a rarer keyword: it tells nothing apart.
            all if all == holds.len() && rarest.is_some_and(|r| r < all) => 0.0,
            count => 1.0 / count as f64,
        })
        .collect();
    let mut scored: Vec<(usize, f64)> = holds
        .iter()
        .enumerate()
        .map(|(index, item)| {
            let score = (0..keywords)
                .filter(|&k| held(item, k))
                .map(|k| weights[k])
                .sum();
            (index, score)
        })
        .filter(|(_, score)| *score > 0.0)
        .collect();
    let best = scored.iter().map(|(_, s)| *s).fold(0.0, f64::max);
    scored.retain(|(_, score)| *score >= best * KEEP_SHARE);
    // Stable, so a tie keeps the order given.
    scored.sort_by(|a, b| b.1.total_cmp(&a.1));
    scored.into_iter().map(|(index, _)| index).collect()
}

/// The keywords that can tell meetings apart, by index. With at least
/// [`MIN_MEETINGS_FOR_COMMON_WORDS`] meetings in scope, those held by at
/// least one and at most [`KEPT_KEYWORD_SHARE`] of them; with fewer, every
/// keyword held by any. `holds[m][k]` says whether meeting `m` holds keyword
/// `k`.
pub fn telling_keywords(holds: &[Vec<bool>]) -> Vec<usize> {
    let keywords = holds.iter().map(Vec::len).max().unwrap_or(0);
    let common_words_count = holds.len() >= MIN_MEETINGS_FOR_COMMON_WORDS;
    (0..keywords)
        .filter(|&k| {
            let count = holds
                .iter()
                .filter(|item| item.get(k).copied().unwrap_or(false))
                .count();
            count > 0
                && (!common_words_count || count as f64 <= holds.len() as f64 * KEPT_KEYWORD_SHARE)
        })
        .collect()
}

/// The most of the meetings in scope a keyword may be in and still pick
/// meetings: half. A word most meetings hold, such as "what" or "decide",
/// says nothing about which of them a question is about.
pub const KEPT_KEYWORD_SHARE: f64 = 0.5;

/// The fewest meetings in scope for [`KEPT_KEYWORD_SHARE`] to apply: 3. Below
/// three there is nothing to tell apart, and dropping the words the meetings
/// share would empty a small folder: a folder of one meeting holds every one
/// of its words in all of its meetings.
pub const MIN_MEETINGS_FOR_COMMON_WORDS: usize = 3;

/// One meeting a question is sent, as a store picked it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AskSource {
    /// The meeting's id in the library.
    pub meeting: i64,
    /// Every turn of the meeting, as one-meeting Ask would read it.
    pub turns: Vec<Turn>,
    /// The picked lines, by index in `turns`, best first.
    pub lines: Vec<usize>,
}

/// The picked lines of `source` that go: the best-ranked first, each kept
/// only while all those kept still fit in one part of `budget_chars` with
/// the question, at most [`MAX_LINES`], in meeting order. A line that does
/// not fit is passed over for the next. When none fits, the best goes alone,
/// and [`ask_across`] sends only its first piece that holds a keyword, as
/// [`meeting_parts::split`] cuts it.
pub fn fit_lines(source: &AskSource, question: &Question, budget_chars: usize) -> Vec<usize> {
    let budget = budget_chars.saturating_sub(question.overhead());
    let mut kept: Vec<usize> = Vec::new();
    for &line in source.lines.iter().filter(|&&l| l < source.turns.len()) {
        if kept.len() == MAX_LINES {
            break;
        }
        if kept.contains(&line) {
            continue;
        }
        let mut trial = kept.clone();
        trial.push(line);
        trial.sort_unstable();
        let turns: Vec<Turn> = trial.iter().map(|&i| source.turns[i].clone()).collect();
        if meeting_parts::split(&turns, budget, Labels::Named).len() <= 1 {
            kept = trial;
        }
    }
    if kept.is_empty() {
        if let Some(&best) = source.lines.iter().find(|&&l| l < source.turns.len()) {
            kept.push(best);
        }
    }
    kept
}

/// A point of an answer across meetings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LibraryPoint {
    /// The meeting the quote was said in.
    pub meeting: i64,
    /// The point, with `said.turn` indexing that meeting's whole turns.
    pub point: AnswerPoint,
}

/// A question's answer across meetings.
#[derive(Debug, Default)]
pub struct LibraryAnswer {
    /// At most [`crate::meeting_ask::MAX_POINTS`]: meetings in ranked order,
    /// each meeting's points in the order they were said.
    pub points: Vec<LibraryPoint>,
    /// Points that passed every check but were left out by a cap.
    pub cut: usize,
    /// Lines and items dropped, with their meeting.
    pub dropped: Vec<(i64, DroppedAnswer)>,
    /// Parts that could not be asked, with their meeting.
    pub failed: Vec<(i64, FailedPart)>,
    /// Every meeting whose lines were sent, replied to or not, in the order
    /// they were asked. [`ask_across`] lists every meeting it asks; a caller
    /// that can tell a request never left takes that meeting out.
    pub sent: Vec<i64>,
}

impl LibraryAnswer {
    /// As [`Answer::verdict`]: answered when a point was kept, not known when
    /// none was and a part could not be asked, otherwise not answered. No
    /// meeting sent is not answered.
    pub fn verdict(&self) -> Verdict {
        if !self.points.is_empty() {
            Verdict::Answered
        } else if self.failed.is_empty() {
            Verdict::NotAnswered
        } else {
            Verdict::NotKnown
        }
    }
}

/// Ask `question` of each of `sources` in turn, at most [`MAX_MEETINGS`],
/// with its lines fitted to `budget_chars` ([`fit_lines`]). `ask_meeting` asks
/// one meeting's lines as one-meeting Ask does, with `budget_chars`, and is
/// the caller's choice of [`crate::meeting_ask::ask`],
/// [`crate::meeting_ask::ask_shaped`] or
/// [`crate::meeting_ask::ask_shaped_server`]. `on_progress` hears each meeting
/// start and finish, counted as parts are; `on_asking` hears each meeting's id
/// before its request is made. The request may still be held back, so a
/// caller that tells a person what left must confirm it.
pub fn ask_across(
    sources: &[AskSource],
    question: &Question,
    budget_chars: usize,
    on_progress: &mut dyn FnMut(PartProgress),
    on_asking: &mut dyn FnMut(i64),
    mut ask_meeting: impl FnMut(&[Turn]) -> Answer,
) -> LibraryAnswer {
    let mut answer = LibraryAnswer {
        points: Vec::new(),
        cut: 0,
        dropped: Vec::new(),
        failed: Vec::new(),
        sent: Vec::new(),
    };
    let asked: Vec<(&AskSource, Vec<usize>)> = sources
        .iter()
        .map(|source| (source, fit_lines(source, question, budget_chars)))
        .filter(|(_, lines)| !lines.is_empty())
        .take(MAX_MEETINGS)
        .collect();
    let of = asked.len();
    for (number, (source, lines)) in asked.into_iter().enumerate() {
        on_progress(PartProgress::Started {
            part: number + 1,
            of,
        });
        let sent = sent_turns(source, &lines, question, budget_chars);
        // Named before the request is made. The request may still be held
        // back, so a caller that tells a person what left must confirm it.
        answer.sent.push(source.meeting);
        on_asking(source.meeting);
        let one = ask_meeting(&sent);
        on_progress(PartProgress::Finished {
            part: number + 1,
            of,
        });
        answer.cut += one.cut;
        let meeting = source.meeting;
        answer
            .dropped
            .extend(one.dropped.into_iter().map(|d| (meeting, d)));
        answer
            .failed
            .extend(one.failed.into_iter().map(|f| (meeting, f)));
        let whole = Whole::of(&source.turns);
        for mut point in one.points {
            match check_point(&whole.pieces, &whole.speakers, &point.text, &point.quote) {
                Ok(_) => {
                    // Back from the lines sent to the meeting's own turns.
                    point.said.turn = lines[point.said.turn];
                    answer.points.push(LibraryPoint { meeting, point });
                }
                Err(reason) => answer.dropped.push((
                    meeting,
                    DroppedAnswer {
                        part: point.part,
                        line: format!("{} \"{}\"", point.text, point.quote),
                        reason,
                    },
                )),
            }
        }
    }
    answer.cut += answer.points.len().saturating_sub(MAX_POINTS);
    answer.points.truncate(MAX_POINTS);
    answer
}

/// The turns sent for `lines` of `source`: each whole, or, for one line too
/// long for a part, its first piece that holds a keyword (or its first piece
/// when the keyword was only its speaker's name), as one turn.
fn sent_turns(
    source: &AskSource,
    lines: &[usize],
    question: &Question,
    budget: usize,
) -> Vec<Turn> {
    let whole: Vec<Turn> = lines.iter().map(|&i| source.turns[i].clone()).collect();
    let room = budget.saturating_sub(question.overhead());
    let [only] = whole.as_slice() else {
        return whole;
    };
    let parts = meeting_parts::split(std::slice::from_ref(only), room, Labels::Named);
    if parts.len() <= 1 {
        return whole;
    }
    let words = keywords(question).unwrap_or_default();
    let text = |part: &[meeting_parts::Line<'_>]| {
        part.iter()
            .map(|line| line.text.as_str())
            .collect::<Vec<_>>()
            .join(" ")
    };
    let piece = parts
        .iter()
        .find(|part| {
            let text = text(part);
            words.iter().any(|w| line_holds(w, &[], &text))
        })
        .unwrap_or(&parts[0]);
    vec![Turn {
        speaker: only.speaker.clone(),
        start_ms: piece.first().map_or(only.start_ms, |l| l.start_ms),
        end_ms: piece.last().map_or(only.end_ms, |l| l.end_ms),
        text: text(piece),
    }]
}

/// A meeting's whole transcript as a quote is checked against it: every
/// turn's words, joined as a part joins them, and everyone who speaks.
struct Whole {
    pieces: Vec<String>,
    speakers: Vec<String>,
}

impl Whole {
    fn of(turns: &[Turn]) -> Self {
        let spoken: Vec<&str> = turns.iter().map(|t| t.text.as_str()).collect();
        let mut speakers: Vec<String> = Vec::new();
        for name in turns.iter().filter_map(|t| t.speaker.as_deref()) {
            if !speakers.iter().any(|s| s == name) {
                speakers.push(name.to_string());
            }
        }
        Self {
            pieces: pieces(&spoken.join(" ")),
            speakers,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::meeting_ask::ask;
    use crate::summary::DropReason;
    use crate::text_model::TextModel;
    use crate::Result;
    use std::sync::Mutex;

    /// A plain model with canned replies, one per call in order, that records
    /// what it was sent. Once the replies run out it answers "None.".
    struct Fake {
        replies: Mutex<Vec<String>>,
        sent: Mutex<Vec<String>>,
    }

    impl Fake {
        fn replying(replies: &[&str]) -> Self {
            Self {
                replies: Mutex::new(replies.iter().rev().map(|r| r.to_string()).collect()),
                sent: Mutex::new(Vec::new()),
            }
        }
    }

    impl TextModel for Fake {
        fn ready(&self) -> bool {
            true
        }

        fn complete(&self, _: &str, text: &str) -> Result<String> {
            self.sent.lock().unwrap().push(text.to_string());
            Ok(self
                .replies
                .lock()
                .unwrap()
                .pop()
                .unwrap_or_else(|| "None.".to_string()))
        }
    }

    fn turn(speaker: &str, start_ms: u64, text: &str) -> Turn {
        Turn {
            speaker: Some(speaker.to_string()),
            start_ms,
            end_ms: start_ms + 1_000,
            text: text.to_string(),
        }
    }

    fn question(text: &str) -> Question {
        Question::new(text).unwrap()
    }

    fn source(meeting: i64, turns: Vec<Turn>, lines: &[usize]) -> AskSource {
        AskSource {
            meeting,
            turns,
            lines: lines.to_vec(),
        }
    }

    /// A planning meeting: the parser line is turn 2.
    fn planning() -> Vec<Turn> {
        vec![
            turn("Aoife", 0, "Good morning everyone."),
            turn("Brian", 1_000, "The weather is lovely today."),
            turn("Aoife", 2_000, "We will ship the parser on Friday."),
            turn("Brian", 3_000, "Then lunch at the usual place."),
        ]
    }

    /// A review meeting: the parser line is turn 1.
    fn review() -> Vec<Turn> {
        vec![
            turn("Ciara", 0, "Thanks for coming along."),
            turn("Ciara", 1_000, "The parser review found two bugs."),
        ]
    }

    #[test]
    fn keywords_are_the_longest_words_of_three_or_more_characters_each_once() {
        assert_eq!(
            keywords(&question("When does the PARSER ship? The parser, I mean.")).unwrap(),
            ["when", "does", "the", "parser", "ship", "mean"]
        );
        let long = question("alpha bravo charlie delta echo foxtrot golf hotel india juliett");
        let found = keywords(&long).unwrap();
        assert_eq!(found.len(), MAX_KEYWORDS);
        assert!(!found.contains(&"echo".to_string()), "{found:?}");
        assert!(!found.contains(&"golf".to_string()), "{found:?}");
        assert_eq!(found[0], "alpha", "kept in the order asked: {found:?}");
        assert!(keywords(&question("Is it ok?")).unwrap().is_empty());
    }

    #[test]
    fn a_question_in_a_language_without_spaces_is_refused_not_searched_as_one_word() {
        for unspaced in [
            "パーサーはいつ出荷されますか",
            "解析器什么时候发布呢请告诉我",
            "파서는언제출시되나요알려주세요",
            "โปรแกรมแยกวิเคราะห์จะออกเมื่อไร",
            // Short, but with no spaced word anywhere.
            "预算怎么样了",
            "予算はどうなった",
            "パーサーの件は",
            "予算 どうなった ?",
        ] {
            assert_eq!(
                keywords(&question(unspaced)),
                Err(KeywordsRefused::NoSpaces),
                "{unspaced}"
            );
        }
        // Spaced, or short, it is searched.
        assert_eq!(
            keywords(&question("When does 出荷 happen?")).unwrap(),
            ["when", "does", "happen"]
        );
        assert!(keywords(&question("Is extraordinarily long English fine?")).is_ok());
        // A long one inside a spaced question is still refused.
        assert_eq!(
            keywords(&question("When does パーサーはいつ出荷されますか ship?")),
            Err(KeywordsRefused::NoSpaces)
        );
    }

    #[test]
    fn items_under_half_the_best_score_are_not_kept() {
        // Exactly half the best is kept, under half is not.
        let holds = vec![
            vec![true, false, false],
            vec![false, true, false],
            vec![false, true, true],
        ];
        // Scores 1, 1/2 and 3/2: item 1 is under half of 3/2.
        assert_eq!(rank(&holds), vec![2, 0]);
        let holds = vec![vec![true, false], vec![false, true], vec![false, true]];
        assert_eq!(rank(&holds), vec![0, 1, 2], "1/2 is half of 1");
        let holds = vec![
            vec![true, false],
            vec![false, true],
            vec![false, true],
            vec![false, true],
        ];
        assert_eq!(rank(&holds), vec![0], "1/3 is under half of 1");
        const { assert!(KEEP_SHARE == 0.5) };
    }

    #[test]
    fn a_keyword_every_item_holds_counts_for_nothing_when_a_rarer_one_is_there() {
        // Keywords 0 to 2 ("what", "did", "we") are in both items, keyword 3
        // only in item 1. Counted at one half each, item 0 would score 3/2,
        // over half of item 1's 5/2, and be kept; counted for nothing, it
        // scores nothing.
        let holds = vec![vec![true, true, true, false], vec![true, true, true, true]];
        assert_eq!(rank(&holds), vec![1], "the other scores nothing");
        // With no rarer keyword it still counts.
        let holds = vec![vec![true], vec![true], vec![true]];
        assert_eq!(rank(&holds), vec![0, 1, 2]);
    }

    #[test]
    fn a_keyword_in_half_the_meetings_is_kept_and_in_more_than_half_is_not() {
        // Four meetings. Keyword 0 is in two, keyword 1 in three, keyword 2
        // in all four, keyword 3 in none, keyword 4 in one.
        let holds = vec![
            vec![true, true, true, false, false],
            vec![true, true, true, false, true],
            vec![false, true, true, false, false],
            vec![false, false, true, false, false],
        ];
        assert_eq!(telling_keywords(&holds), vec![0, 4]);
        assert!(telling_keywords(&[]).is_empty());
        const { assert!(KEPT_KEYWORD_SHARE == 0.5) };
    }

    #[test]
    fn one_or_two_meetings_keep_every_keyword_and_three_apply_the_rule() {
        // One meeting: what it holds is kept, what it does not is not.
        assert_eq!(telling_keywords(&[vec![true, false]]), vec![0]);
        // Two meetings that both hold keyword 0.
        assert_eq!(
            telling_keywords(&[vec![true, true], vec![true, false]]),
            vec![0, 1]
        );
        // Three: keyword 0 in all three and keyword 1 in two are dropped.
        let holds = vec![
            vec![true, true, true],
            vec![true, true, false],
            vec![true, false, false],
        ];
        assert_eq!(telling_keywords(&holds), vec![2]);
        const { assert!(MIN_MEETINGS_FOR_COMMON_WORDS == 3) };
    }

    #[test]
    fn a_line_holds_a_keyword_in_its_words_or_its_speakers_name_in_any_case() {
        assert!(line_holds("parser", &["Aoife"], "The PARSER ships."));
        assert!(line_holds("aoife", &["Aoife Byrne"], "Hello."));
        assert!(
            line_holds("ship", &[], "It ships Friday."),
            "as search reads it"
        );
        assert!(!line_holds("parser", &["Aoife"], "Hello."));
    }

    #[test]
    fn a_rare_keyword_ranks_above_a_common_one_and_ties_keep_their_order() {
        // Keyword 0 is in every item; keyword 1 only in item 2.
        let holds = vec![
            vec![true, false],
            vec![true, false],
            vec![true, true],
            vec![false, false],
        ];
        // Items 0 and 1 score a quarter of item 2: under half the best.
        assert_eq!(rank(&holds), vec![2], "item 3 holds nothing");
        assert!(rank(&[]).is_empty());
        // Two words each found once outrank one; two common words found in
        // three items do not outrank one found once.
        assert_eq!(
            rank(&[vec![false, false, true], vec![true, true, false]]),
            vec![1, 0]
        );
        let holds = vec![
            vec![true, true, false],
            vec![true, true, false],
            vec![true, true, false],
            vec![false, false, true],
        ];
        assert_eq!(rank(&holds), vec![3, 0, 1, 2]);
    }

    #[test]
    fn lines_go_best_first_while_they_fit_then_in_meeting_order() {
        let turns: Vec<Turn> = (0..40)
            .map(|i| {
                turn(
                    "Aoife",
                    i * 1_000,
                    &format!("Line number {i} about the parser."),
                )
            })
            .collect();
        let q = question("parser?");
        // Ranked worst-first by meeting order, to see the order put back.
        let ranked: Vec<usize> = (0..40).rev().collect();
        let all = fit_lines(&source(1, turns.clone(), &ranked), &q, 100_000);
        assert_eq!(all.len(), MAX_LINES, "the line cap");
        assert_eq!(
            all,
            (10..40).collect::<Vec<_>>(),
            "the best, in meeting order"
        );

        // A small budget keeps only as many of the best as fit in one part.
        let fitted = fit_lines(&source(1, turns.clone(), &ranked), &q, 150);
        assert!(!fitted.is_empty() && fitted.len() < 5, "{fitted:?}");
        assert_eq!(*fitted.last().unwrap(), 39);
        let picked: Vec<Turn> = fitted.iter().map(|&i| turns[i].clone()).collect();
        let budget = 150 - (2 + "The question:".len() + 1 + q.text().len());
        assert_eq!(
            meeting_parts::split(&picked, budget, Labels::Named).len(),
            1,
            "one part"
        );
    }

    #[test]
    fn a_line_too_long_for_a_part_sends_only_its_first_piece_that_holds_a_keyword() {
        let long = format!(
            "{} We will ship the parser on Friday. {}",
            "The weather is lovely today. ".repeat(10),
            "Lunch is at noon. ".repeat(10)
        );
        let turns = vec![turn("Aoife", 0, &long)];
        let model = Fake::replying(&["- Friday \"We will ship the parser on Friday.\""]);
        let q = question("parser?");
        let answer = ask_across(
            &[source(10, turns, &[0])],
            &q,
            150,
            &mut |_| {},
            &mut |_| {},
            |t| ask(&model, t, &q, 150, &mut |_| {}),
        );
        let sent = model.sent.lock().unwrap().clone();
        assert_eq!(sent.len(), 1, "one call, not one per piece: {sent:?}");
        // The turn's first piece is only weather: the one sent holds the word.
        assert!(sent[0].contains("parser"), "{sent:?}");
        assert!(sent[0].chars().count() <= 150, "{}", sent[0]);
        assert_eq!(answer.points.len(), 1, "{answer:?}");
        assert_eq!(answer.points[0].point.said.turn, 0);
    }

    #[test]
    fn a_meeting_is_named_just_before_its_request_even_if_every_part_failed() {
        let q = question("parser?");
        let failed = || Answer {
            points: Vec::new(),
            cut: 0,
            dropped: Vec::new(),
            failed: vec![FailedPart {
                part: 1,
                start_ms: 0,
                end_ms: 1,
                error: crate::Error::Audio("no reply".to_string()),
            }],
            parts: 1,
        };
        let sources = [source(10, planning(), &[2]), source(20, review(), &[1])];
        let heard = std::cell::RefCell::new(Vec::new());
        let answer = ask_across(
            &sources,
            &q,
            10_000,
            &mut |_| {},
            &mut |meeting| heard.borrow_mut().push(format!("asking {meeting}")),
            |t| {
                heard.borrow_mut().push("asked".to_string());
                if heard.borrow().len() == 2 {
                    failed()
                } else {
                    ask(&Fake::replying(&[]), t, &q, 10_000, &mut |_| {})
                }
            },
        );
        assert_eq!(
            heard.into_inner(),
            ["asking 10", "asked", "asking 20", "asked"],
            "each named before its request"
        );
        assert_eq!(answer.sent, vec![10, 20], "the one that failed too");
        assert_eq!(answer.failed.len(), 1);
    }

    #[test]
    fn a_line_too_long_for_a_part_is_passed_over_and_goes_alone_if_nothing_fits() {
        let turns = vec![
            turn("Aoife", 0, &"parser ".repeat(100)),
            turn("Aoife", 1_000, "A short parser line."),
        ];
        let q = question("parser?");
        assert_eq!(
            fit_lines(&source(1, turns.clone(), &[0, 1]), &q, 150),
            vec![1]
        );
        assert_eq!(fit_lines(&source(1, turns, &[0]), &q, 150), vec![0]);
    }

    #[test]
    fn each_meeting_is_sent_only_its_picked_lines_and_its_points_name_it() {
        let model = Fake::replying(&[
            "- Friday \"We will ship the parser on Friday.\"",
            "- Bugs \"The parser review found two bugs.\"",
        ]);
        let q = question("What about the parser?");
        let sources = [source(10, planning(), &[2]), source(20, review(), &[1])];
        let answer = ask_across(&sources, &q, 10_000, &mut |_| {}, &mut |_| {}, |turns| {
            ask(&model, turns, &q, 10_000, &mut |_| {})
        });
        let sent = model.sent.lock().unwrap().clone();
        assert_eq!(sent.len(), 2);
        assert!(sent[0].starts_with("Aoife: We will ship the parser on Friday.\n\n"));
        assert!(!sent[0].contains("weather"), "unpicked lines are not sent");
        assert_eq!(answer.sent, vec![10, 20]);
        let named: Vec<(i64, usize)> = answer
            .points
            .iter()
            .map(|p| (p.meeting, p.point.said.turn))
            .collect();
        assert_eq!(
            named,
            vec![(10, 2), (20, 1)],
            "the turn in the whole meeting"
        );
        assert_eq!(answer.points[0].point.said.start_ms, 2_000);
        assert_eq!(answer.verdict(), Verdict::Answered);
    }

    #[test]
    fn a_quote_that_runs_across_lines_that_were_apart_is_dropped() {
        // Turns 0 and 2 are sent side by side; a quote across them passes the
        // one-meeting check of what was sent but was never said.
        let model = Fake::replying(&["- Odd \"Good morning everyone. We will ship\""]);
        let q = question("Good morning parser?");
        let sources = [source(10, planning(), &[0, 2])];
        let answer = ask_across(&sources, &q, 10_000, &mut |_| {}, &mut |_| {}, |turns| {
            ask(&model, turns, &q, 10_000, &mut |_| {})
        });
        assert!(answer.points.is_empty(), "{answer:?}");
        assert_eq!(answer.dropped.len(), 1);
        assert_eq!(answer.dropped[0].0, 10);
        assert_eq!(answer.dropped[0].1.reason, DropReason::NotFound);
        assert_eq!(answer.verdict(), Verdict::NotAnswered);
    }

    #[test]
    fn a_fabricated_quote_is_dropped_as_in_one_meeting() {
        let model = Fake::replying(&["- Monday \"we will ship it on Monday\""]);
        let q = question("parser?");
        let answer = ask_across(
            &[source(10, planning(), &[2])],
            &q,
            10_000,
            &mut |_| {},
            &mut |_| {},
            |t| ask(&model, t, &q, 10_000, &mut |_| {}),
        );
        assert!(answer.points.is_empty());
        assert_eq!(answer.dropped[0].1.reason, DropReason::NotFound);
    }

    #[test]
    fn at_most_five_meetings_are_asked_and_the_answer_keeps_five_points() {
        let q = question("parser?");
        let sources: Vec<AskSource> = (0..7).map(|i| source(i, review(), &[1])).collect();
        let mut heard = Vec::new();
        let mut calls = 0;
        let answer = ask_across(
            &sources,
            &q,
            10_000,
            &mut |p| heard.push(p),
            &mut |_| {},
            |t| {
                calls += 1;
                // Every meeting answers with its one picked line.
                let model = Fake::replying(&["- Bugs \"The parser review found two bugs.\""]);
                ask(&model, t, &q, 10_000, &mut |_| {})
            },
        );
        assert_eq!(calls, MAX_MEETINGS);
        assert_eq!(answer.sent, vec![0, 1, 2, 3, 4]);
        assert_eq!(answer.points.len(), MAX_POINTS);
        assert_eq!(answer.cut, 0, "five meetings, one point each");
        assert_eq!(heard.len(), 2 * MAX_MEETINGS);
        assert_eq!(heard[0], PartProgress::Started { part: 1, of: 5 });
        assert_eq!(heard[9], PartProgress::Finished { part: 5, of: 5 });
    }

    #[test]
    fn points_past_the_answers_cap_are_counted_as_cut() {
        let q = question("parser?");
        let turns = planning();
        let sources: Vec<AskSource> = (0..3)
            .map(|i| source(i, turns.clone(), &[0, 1, 2]))
            .collect();
        let answer = ask_across(&sources, &q, 10_000, &mut |_| {}, &mut |_| {}, |t| {
            let model = Fake::replying(&[
                "- A \"Good morning everyone.\"\n- B \"The weather is lovely today.\"",
            ]);
            ask(&model, t, &q, 10_000, &mut |_| {})
        });
        // "Good morning everyone." is three words: too short, dropped.
        assert_eq!(answer.points.len(), 3, "{answer:?}");
        assert_eq!(answer.cut, 0);
        let answer = ask_across(&sources, &q, 10_000, &mut |_| {}, &mut |_| {}, |t| {
            let model = Fake::replying(&[
                "- A \"The weather is lovely today.\"\n- B \"We will ship the parser on Friday.\"",
            ]);
            ask(&model, t, &q, 10_000, &mut |_| {})
        });
        assert_eq!(answer.points.len(), MAX_POINTS);
        assert_eq!(answer.cut, 1);
        let meetings: Vec<i64> = answer.points.iter().map(|p| p.meeting).collect();
        assert_eq!(meetings, vec![0, 0, 1, 1, 2], "meetings in the order asked");
    }

    #[test]
    fn a_meeting_that_could_not_be_asked_makes_no_answer_not_known() {
        let q = question("parser?");
        let answer = ask_across(
            &[source(10, planning(), &[2])],
            &q,
            10_000,
            &mut |_| {},
            &mut |_| {},
            |_| Answer {
                points: Vec::new(),
                cut: 0,
                dropped: Vec::new(),
                failed: vec![FailedPart {
                    part: 1,
                    start_ms: 0,
                    end_ms: 1,
                    error: crate::Error::Audio("no reply".to_string()),
                }],
                parts: 1,
            },
        );
        assert_eq!(answer.failed.len(), 1);
        assert_eq!(answer.failed[0].0, 10);
        assert_eq!(answer.verdict(), Verdict::NotKnown);
    }

    #[test]
    fn no_meeting_picked_sends_nothing_and_is_not_answered() {
        let q = question("parser?");
        let mut calls = 0;
        let answer = ask_across(&[], &q, 10_000, &mut |_| {}, &mut |_| {}, |t| {
            calls += 1;
            ask(&Fake::replying(&[]), t, &q, 10_000, &mut |_| {})
        });
        assert_eq!(calls, 0);
        assert!(answer.sent.is_empty());
        assert_eq!(answer.verdict(), Verdict::NotAnswered);
    }

    #[test]
    fn a_meeting_with_no_picked_line_is_not_sent() {
        let q = question("parser?");
        let mut calls = 0;
        let answer = ask_across(
            &[source(10, planning(), &[])],
            &q,
            10_000,
            &mut |_| {},
            &mut |_| {},
            |t| {
                calls += 1;
                ask(&Fake::replying(&[]), t, &q, 10_000, &mut |_| {})
            },
        );
        assert_eq!(calls, 0);
        assert!(answer.sent.is_empty());
    }
}
