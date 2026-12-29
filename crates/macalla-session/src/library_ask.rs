// SPDX-License-Identifier: MIT
//! Which meetings a question across the library is sent, and which of their
//! lines: the library's own keyword search picks them.
//!
//! The rules (the keywords, the ranking, the caps, the checks) are
//! [`macalla_core::meeting_ask_across`]'s. This runs them against the
//! library, read through two calls an app hands in, so it can take the
//! library's lock for each search and each meeting rather than for the whole
//! pick: `search`, the store's search of transcripts for a query, giving ids
//! ([`crate::meetings::SqliteMeetings::transcript_search_ids`]), and `get`,
//! one meeting.
//!
//! - **Scope.** One folder, by name in any case as `folder:` searches it, or
//!   every meeting. The Trash is never in scope: the search leaves it out.
//! - **Meetings.** Each keyword is searched for alone, in scope, in the
//!   meetings' transcript lines only: a title, notes or a summary that holds
//!   it does not pick a meeting. With three or more meetings in scope, a
//!   keyword found in more than half of them is dropped
//!   ([`macalla_core::meeting_ask_across::telling_keywords`]); when none is
//!   left, nothing is sent. Every meeting in scope is ranked by the keywords
//!   left whose search found it. A question written without
//!   spaces is refused before any search ([`Pick::Refused`]). The best
//!   [`macalla_core::meeting_ask_across::MAX_MEETINGS`] that have a line to
//!   send are kept.
//! - **Lines.** Within a meeting, a line is ranked by the keywords it holds,
//!   by the search's own matching rule, in its words or in its speaker's
//!   name (and the name given to its voice), counting only the keywords left.
//!   Notes are never sent.
//!
//! What is picked is handed back whole, so an app can turn each meeting into
//! the turns one-meeting Ask reads, with its speakers named as it names them.

use macalla_core::meeting_ask::Question;
use macalla_core::meeting_ask_across::{self, KeywordsRefused, MAX_LINES, MAX_MEETINGS};
use macalla_core::meeting_search::MeetingQuery;
use macalla_core::meetings::{folder_name, Meeting};
use macalla_core::Result;
use std::collections::HashSet;

/// A meeting a question is to be sent, and its picked lines.
#[derive(Debug, Clone, PartialEq)]
pub struct Picked {
    /// The meeting, whole, as the store gave it.
    pub meeting: Meeting,
    /// At most [`MAX_LINES`] turns, by index in `meeting.turns`, best first.
    pub lines: Vec<usize>,
}

/// What a pick came to.
#[derive(Debug, Clone, PartialEq)]
pub enum Pick {
    /// The meetings to send, best first; none when no meeting in scope holds
    /// any of the question's words in its lines.
    Picked(Vec<Picked>),
    /// The question's words cannot be looked for, so nothing was searched.
    Refused(KeywordsRefused),
    /// The question has no word to look for (none of
    /// [`macalla_core::meeting_ask_across::MIN_KEYWORD_CHARS`] or more), so
    /// nothing was searched.
    NoKeyword,
    /// Meetings hold the question's words, but every one is in too many of
    /// them to tell which to read
    /// ([`macalla_core::meeting_ask_across::telling_keywords`]).
    TooCommon,
}

/// The meetings `question` is sent, best first, at most [`MAX_MEETINGS`],
/// from `folder` (by name, any case) or from every meeting when it is `None`.
/// `search` runs the library's search and gives the ids it finds, newest
/// first; `get` reads one meeting.
pub fn pick(
    search: &mut dyn FnMut(&MeetingQuery) -> Result<Vec<i64>>,
    get: &mut dyn FnMut(i64) -> Result<Option<Meeting>>,
    folder: Option<&str>,
    question: &Question,
) -> Result<Pick> {
    let keywords = match meeting_ask_across::keywords(question) {
        Ok(keywords) => keywords,
        Err(why) => return Ok(Pick::Refused(why)),
    };
    if keywords.is_empty() {
        return Ok(Pick::NoKeyword);
    }
    // Lower-cased, as `folder:` reads a folder's name.
    let folder = folder_name(folder).map(|name| name.to_lowercase());
    let in_scope = search(&MeetingQuery {
        folder: folder.clone(),
        ..MeetingQuery::default()
    })?;
    let mut found: Vec<HashSet<i64>> = Vec::new();
    for keyword in &keywords {
        let ids = search(&MeetingQuery {
            words: vec![keyword.clone()],
            folder: folder.clone(),
            ..MeetingQuery::default()
        })?;
        found.push(ids.into_iter().collect());
    }
    let holds: Vec<Vec<bool>> = in_scope
        .iter()
        .map(|id| found.iter().map(|ids| ids.contains(id)).collect())
        .collect();
    // Only the keywords that tell the meetings in scope apart pick meetings
    // and lines; with none left, nothing is sent.
    if !holds.iter().flatten().any(|&held| held) {
        return Ok(Pick::Picked(Vec::new()));
    }
    let telling = meeting_ask_across::telling_keywords(&holds);
    if telling.is_empty() {
        return Ok(Pick::TooCommon);
    }
    let keywords: Vec<String> = telling.iter().map(|&k| keywords[k].clone()).collect();
    let holds: Vec<Vec<bool>> = holds
        .iter()
        .map(|item| telling.iter().map(|&k| item[k]).collect())
        .collect();
    let mut picked = Vec::new();
    for index in meeting_ask_across::rank(&holds) {
        if picked.len() == MAX_MEETINGS {
            break;
        }
        let Some(meeting) = get(in_scope[index])? else {
            continue;
        };
        // Moved out of the folder since the search: not this question's.
        if folder.is_some()
            && folder_name(meeting.folder.as_deref()).map(|name| name.to_lowercase()) != folder
        {
            continue;
        }
        let lines = picked_lines(&meeting, &keywords);
        if !lines.is_empty() {
            picked.push(Picked { meeting, lines });
        }
    }
    Ok(Pick::Picked(picked))
}

/// A meeting's lines that hold any keyword, best first, at most
/// [`MAX_LINES`].
fn picked_lines(meeting: &Meeting, keywords: &[String]) -> Vec<usize> {
    let holds: Vec<Vec<bool>> = meeting
        .turns
        .iter()
        .enumerate()
        .map(|(index, turn)| {
            // A voice's name only where the page shows it, as it labels lines.
            let voice_name = meeting
                .voices
                .get(index)
                .copied()
                .flatten()
                .filter(|_| crate::meetings::can_take_voice(turn.speaker.as_deref()))
                .and_then(|voice| meeting.voice_names.get(&voice));
            let speakers: Vec<&str> = turn
                .speaker
                .as_deref()
                .into_iter()
                .chain(voice_name.map(String::as_str))
                .collect();
            keywords
                .iter()
                .map(|keyword| meeting_ask_across::line_holds(keyword, &speakers, &turn.text))
                .collect()
        })
        .collect();
    let mut lines = meeting_ask_across::rank(&holds);
    lines.truncate(MAX_LINES);
    lines
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::meetings::SqliteMeetings;
    use macalla_core::meetings::{MeetingStore, NewMeeting, Origin};
    use macalla_core::vtt::Turn;

    fn turn(speaker: &str, text: &str) -> Turn {
        Turn {
            speaker: Some(speaker.to_string()),
            start_ms: 0,
            end_ms: 1_000,
            text: text.to_string(),
        }
    }

    fn keep(
        store: &mut SqliteMeetings,
        title: &str,
        folder: Option<&str>,
        notes: &str,
        lines: &[(&str, &str)],
    ) -> i64 {
        let id = store
            .create(NewMeeting {
                started_ms: 1_000,
                title: title.into(),
                origin: Origin::Live,
                folder: folder.map(str::to_string),
                cut_short: false,
                voices_lost: None,
            })
            .unwrap();
        let turns: Vec<Turn> = lines.iter().map(|(s, t)| turn(s, t)).collect();
        store.append_turns(id, &turns, &[]).unwrap();
        store.finish(id, 60_000).unwrap();
        if !notes.is_empty() {
            store.set_notes(id, notes).unwrap();
        }
        id
    }

    fn question(text: &str) -> Question {
        Question::new(text).unwrap()
    }

    /// Whether meeting `id` has a line reading `text`: the control for a test
    /// that it was left out.
    fn picked_has(s: &SqliteMeetings, id: i64, text: &str) -> bool {
        s.get(id)
            .unwrap()
            .is_some_and(|m| m.turns.iter().any(|t| t.text == text))
    }

    fn ids(picked: &[Picked]) -> Vec<i64> {
        picked.iter().map(|p| p.meeting.id).collect()
    }

    /// What [`pick`] gives for `question`, with `s` read as an app reads it.
    fn outcome(s: &SqliteMeetings, folder: Option<&str>, question_text: &str) -> Pick {
        pick(
            &mut |query| s.transcript_search_ids(query, 0),
            &mut |id| s.get(id),
            folder,
            &question(question_text),
        )
        .unwrap()
    }

    fn picked(s: &SqliteMeetings, folder: Option<&str>, question_text: &str) -> Vec<Picked> {
        match outcome(s, folder, question_text) {
            Pick::Picked(picked) => picked,
            other => panic!("not picked: {other:?}"),
        }
    }

    /// What the library's own search box finds for `word`.
    fn found(s: &SqliteMeetings, word: &str) -> Vec<i64> {
        s.search(&MeetingQuery::parse(word), 0)
            .unwrap()
            .iter()
            .map(|listing| listing.id)
            .collect()
    }

    #[test]
    fn the_meeting_holding_the_rare_word_comes_first_with_its_line() {
        let mut s = SqliteMeetings::in_memory().unwrap();
        let common = keep(
            &mut s,
            "Weekly sync",
            None,
            "",
            &[("Aoife", "What is the plan for lunch?")],
        );
        let rare = keep(
            &mut s,
            "Release",
            None,
            "",
            &[
                ("Aoife", "Good morning."),
                ("Brian", "What is the plan for the parser?"),
            ],
        );
        let picked = picked(&s, None, "What is the plan for the parser?");
        // The other holds every word but the rare one, which is all it shares.
        assert_eq!(ids(&picked), vec![rare]);
        assert!(picked_has(&s, common, "What is the plan for lunch?"));
        assert_eq!(
            picked[0].lines,
            vec![1],
            "only the line that holds a keyword"
        );
    }

    #[test]
    fn a_folder_keeps_the_question_to_its_own_meetings_in_any_case() {
        let mut s = SqliteMeetings::in_memory().unwrap();
        let inside = keep(
            &mut s,
            "A",
            Some("Clients"),
            "",
            &[("Aoife", "The parser ships.")],
        );
        keep(&mut s, "B", None, "", &[("Aoife", "The parser ships.")]);
        keep(
            &mut s,
            "C",
            Some("Team"),
            "",
            &[("Aoife", "The parser ships.")],
        );
        assert_eq!(ids(&picked(&s, Some("  clients "), "parser")), vec![inside]);
        // Across all three, a word every one holds tells none apart.
        assert_eq!(outcome(&s, None, "parser"), Pick::TooCommon);
        keep(&mut s, "D", None, "", &[("Aoife", "Lunch.")]);
        keep(&mut s, "E", None, "", &[("Aoife", "Lunch.")]);
        keep(&mut s, "F", None, "", &[("Aoife", "Lunch.")]);
        assert_eq!(picked(&s, None, "parser").len(), 3, "in half of six");
    }

    #[test]
    fn a_meeting_found_only_by_its_notes_or_title_is_not_sent() {
        let mut s = SqliteMeetings::in_memory().unwrap();
        let id = keep(
            &mut s,
            "Parser plans",
            None,
            "parser notes",
            &[("Aoife", "Hello.")],
        );
        assert_eq!(found(&s, "parser"), vec![id], "the search finds it");
        assert!(picked(&s, None, "parser").is_empty(), "no line holds it");
    }

    #[test]
    fn a_speakers_name_picks_their_lines() {
        let mut s = SqliteMeetings::in_memory().unwrap();
        let id = keep(
            &mut s,
            "Sync",
            None,
            "",
            &[("Aoife", "Hello there."), ("Ciara", "Morning all.")],
        );
        let picked = picked(&s, None, "What did Ciara say?");
        assert_eq!(ids(&picked), vec![id]);
        assert_eq!(picked[0].lines[0], 1, "Ciara's line ranks first");
    }

    #[test]
    fn a_meeting_in_the_trash_is_never_picked() {
        let mut s = SqliteMeetings::in_memory().unwrap();
        let id = keep(&mut s, "A", None, "", &[("Aoife", "The parser ships.")]);
        assert_eq!(ids(&picked(&s, None, "parser")), vec![id], "picked before");
        s.delete(id, 5).unwrap();
        assert!(picked(&s, None, "parser").is_empty());
    }

    #[test]
    fn at_most_the_caps_are_picked() {
        let mut s = SqliteMeetings::in_memory().unwrap();
        let lines: Vec<(&str, &str)> = (0..MAX_LINES + 5)
            .map(|_| ("Aoife", "The parser ships."))
            .collect();
        for i in 0..MAX_MEETINGS + 2 {
            keep(&mut s, &format!("M{i}"), None, "", &lines);
            // As many again without the word, so it is in half the meetings.
            keep(&mut s, &format!("N{i}"), None, "", &[("Aoife", "Lunch.")]);
        }
        let picked = picked(&s, None, "parser");
        assert_eq!(picked.len(), MAX_MEETINGS);
        assert!(picked.iter().all(|p| p.lines.len() == MAX_LINES));
    }

    #[test]
    fn a_question_with_no_keyword_picks_nothing() {
        let mut s = SqliteMeetings::in_memory().unwrap();
        let id = keep(&mut s, "A", None, "", &[("Aoife", "Is it ok? Ask Aoife.")]);
        assert_eq!(outcome(&s, None, "Is it ok?"), Pick::NoKeyword);
        assert_eq!(ids(&picked(&s, None, "Is Aoife ok?")), vec![id], "with one");
    }

    #[test]
    fn of_six_meetings_only_the_one_holding_the_rare_word_is_picked() {
        let mut s = SqliteMeetings::in_memory().unwrap();
        for i in 0..5 {
            keep(
                &mut s,
                &format!("Sync {i}"),
                None,
                "",
                &[
                    ("Aoife", "What did we decide about lunch?"),
                    ("Brian", "We decide about it on Friday."),
                ],
            );
        }
        let parser = keep(
            &mut s,
            "Release",
            None,
            "",
            &[
                ("Aoife", "What did we decide?"),
                ("Brian", "We decided to ship the parser."),
            ],
        );
        let picked = picked(&s, None, "What did we decide about the parser?");
        assert_eq!(ids(&picked), vec![parser]);
        assert!(picked[0].lines.contains(&1), "with its parser line");
    }

    /// Five meetings that share the question's common words and nothing else.
    fn lunch_meetings(s: &mut SqliteMeetings) {
        for i in 0..5 {
            keep(
                s,
                &format!("Sync {i}"),
                None,
                "",
                &[("Aoife", "What did we decide about lunch?")],
            );
        }
    }

    #[test]
    fn a_topic_in_no_meeting_asked_with_common_words_sends_nothing() {
        let mut s = SqliteMeetings::in_memory().unwrap();
        lunch_meetings(&mut s);
        assert!(found(&s, "budget").is_empty(), "no meeting holds the topic");
        assert_eq!(
            outcome(&s, None, "What did we decide about the budget?"),
            Pick::TooCommon
        );
    }

    #[test]
    fn a_word_only_in_a_meetings_notes_does_not_get_it_sent() {
        let mut s = SqliteMeetings::in_memory().unwrap();
        lunch_meetings(&mut s);
        let noted = keep(
            &mut s,
            "Release",
            None,
            "parser",
            &[("Aoife", "What did we decide about it?")],
        );
        assert_eq!(found(&s, "parser"), vec![noted], "only its notes hold it");
        // Only the common words are in its lines, so nothing tells it apart.
        assert_eq!(
            outcome(&s, None, "What did we decide about the parser?"),
            Pick::TooCommon
        );
    }

    #[test]
    fn a_word_in_half_the_meetings_picks_them_and_in_more_than_half_picks_none() {
        let mut s = SqliteMeetings::in_memory().unwrap();
        let mut made = Vec::new();
        for (i, [a, b]) in [
            ["budget", "roadmap"],
            ["budget", "roadmap"],
            ["roadmap", "hiring"],
            ["lunch", "hiring"],
        ]
        .into_iter()
        .enumerate()
        {
            let a = format!("We spoke about the {a}.");
            let b = format!("We spoke about the {b}.");
            made.push(keep(
                &mut s,
                &format!("M{i}"),
                None,
                "",
                &[("Aoife", &a), ("Brian", &b)],
            ));
        }
        // "budget" is in two of four: kept.
        let mut got = ids(&picked(&s, None, "budget"));
        got.sort_unstable();
        assert_eq!(got, vec![made[0], made[1]]);
        // "roadmap" is in three of four: dropped, and nothing is left.
        assert_eq!(outcome(&s, None, "roadmap"), Pick::TooCommon);
    }

    #[test]
    fn one_or_two_meetings_in_scope_keep_the_words_they_share() {
        let mut s = SqliteMeetings::in_memory().unwrap();
        let line = [("Aoife", "We spoke about the roadmap.")];
        let a = keep(&mut s, "A", Some("Pair"), "", &line);
        let b = keep(&mut s, "B", Some("Pair"), "", &line);
        let solo = keep(&mut s, "C", Some("Solo"), "", &line);
        assert_eq!(ids(&picked(&s, Some("Solo"), "roadmap")), vec![solo]);
        let mut pair = ids(&picked(&s, Some("Pair"), "roadmap"));
        pair.sort_unstable();
        assert_eq!(pair, vec![a, b]);
        // All three in scope: a word in every one picks none.
        assert_eq!(outcome(&s, None, "roadmap"), Pick::TooCommon);
    }

    #[test]
    fn all_common_words_are_too_common_and_a_word_no_meeting_has_is_none_found() {
        let mut s = SqliteMeetings::in_memory().unwrap();
        lunch_meetings(&mut s);
        assert_eq!(
            outcome(&s, None, "What did we decide about lunch?"),
            Pick::TooCommon
        );
        assert_eq!(outcome(&s, None, "zeppelin"), Pick::Picked(Vec::new()));
    }

    #[test]
    fn with_exactly_three_meetings_a_word_in_one_is_picked_and_in_two_sends_nothing() {
        let mut s = SqliteMeetings::in_memory().unwrap();
        let one = keep(&mut s, "A", None, "", &[("Aoife", "The parser ships.")]);
        keep(&mut s, "B", None, "", &[("Aoife", "The budget is fine.")]);
        keep(&mut s, "C", None, "", &[("Aoife", "The budget is late.")]);
        assert_eq!(ids(&picked(&s, None, "parser")), vec![one]);
        assert_eq!(outcome(&s, None, "budget"), Pick::TooCommon);
    }

    #[test]
    fn a_meeting_moved_out_of_the_folder_while_it_is_picked_is_not_sent() {
        let mut s = SqliteMeetings::in_memory().unwrap();
        let stays = keep(
            &mut s,
            "A",
            Some("Team"),
            "",
            &[("Aoife", "The parser ships.")],
        );
        let moves = keep(
            &mut s,
            "B",
            Some("Team"),
            "",
            &[("Aoife", "The parser ships.")],
        );
        // The search saw both in Team; by the time each is read, one has moved.
        let outcome = pick(
            &mut |query| s.transcript_search_ids(query, 0),
            &mut |id| {
                let mut meeting = s.get(id)?;
                if id == moves {
                    if let Some(m) = meeting.as_mut() {
                        m.folder = Some("Elsewhere".to_string());
                    }
                }
                Ok(meeting)
            },
            Some("team"),
            &question("parser"),
        )
        .unwrap();
        let Pick::Picked(picked) = outcome else {
            panic!("{outcome:?}")
        };
        assert_eq!(ids(&picked), vec![stays]);
    }

    #[test]
    fn a_voice_name_the_page_does_not_show_picks_no_line() {
        let mut s = SqliteMeetings::in_memory().unwrap();
        // A named speaker's line with a voice number left beside it: the page
        // shows the speaker, never the voice's name.
        let id = keep(&mut s, "A", None, "", &[("Aoife", "Hello there.")]);
        let mut meeting = s.get(id).unwrap().unwrap();
        meeting.voices = vec![Some(1)];
        meeting.voice_names.insert(1, "Ciara".to_string());
        assert!(picked_lines(&meeting, &["ciara".to_string()]).is_empty());
        assert_eq!(picked_lines(&meeting, &["aoife".to_string()]), vec![0]);
        // A line the page shows by its voice is picked by that name.
        meeting.turns[0].speaker = None;
        assert_eq!(picked_lines(&meeting, &["ciara".to_string()]), vec![0]);
    }

    #[test]
    fn a_voice_name_the_page_does_not_show_finds_no_meeting() {
        let mut s = SqliteMeetings::in_memory().unwrap();
        let mut kept = |speaker: &str| {
            let id = s
                .create(NewMeeting {
                    started_ms: 1_000,
                    title: "A".into(),
                    origin: Origin::Live,
                    folder: None,
                    cut_short: false,
                    voices_lost: None,
                })
                .unwrap();
            s.append_turns(id, &[turn(speaker, "Hello there.")], &[Some(1)])
                .unwrap();
            s.finish(id, 60_000).unwrap();
            assert!(s.set_voice_name(id, 1, Some("Ciara")).unwrap());
            id
        };
        // A named speaker's line shows the speaker; Others' shows the voice.
        let hidden = kept("Aoife");
        let shown = kept(crate::live_meeting::OTHERS);
        let mut box_finds = found(&s, "ciara");
        box_finds.sort_unstable();
        assert_eq!(box_finds, vec![hidden, shown], "the search box, unchanged");
        assert_eq!(
            s.transcript_search_ids(&MeetingQuery::parse("ciara"), 0)
                .unwrap(),
            vec![shown]
        );
    }

    #[test]
    fn a_question_written_without_spaces_is_refused_before_any_search() {
        let mut s = SqliteMeetings::in_memory().unwrap();
        keep(
            &mut s,
            "A",
            None,
            "",
            &[("Aoife", "パーサーはいつ出荷されますか")],
        );
        let mut searched = 0;
        let outcome = pick(
            &mut |query| {
                searched += 1;
                s.transcript_search_ids(query, 0)
            },
            &mut |id| s.get(id),
            None,
            &question("パーサーはいつ出荷されますか"),
        )
        .unwrap();
        assert_eq!(outcome, Pick::Refused(KeywordsRefused::NoSpaces));
        assert_eq!(searched, 0);
    }

    #[test]
    fn the_transcript_search_reads_only_lines_and_the_search_box_reads_everything() {
        let mut s = SqliteMeetings::in_memory().unwrap();
        let spoken = keep(
            &mut s,
            "A",
            Some("Team"),
            "",
            &[("Aoife", "The parser ships.")],
        );
        let titled = keep(&mut s, "Parser", None, "", &[("Aoife", "Lunch.")]);
        let noted = keep(&mut s, "B", None, "parser", &[("Aoife", "Lunch.")]);
        let by_speaker = keep(&mut s, "C", None, "", &[("Parser Byrne", "Hello.")]);
        let transcript = |q: &str| s.transcript_search_ids(&MeetingQuery::parse(q), 0).unwrap();
        let mut box_finds = found(&s, "parser");
        box_finds.sort_unstable();
        assert_eq!(
            box_finds,
            vec![spoken, titled, noted, by_speaker],
            "unchanged"
        );
        let mut lines_find = transcript("parser");
        lines_find.sort_unstable();
        assert_eq!(
            lines_find,
            vec![spoken, by_speaker],
            "a line's words or speaker"
        );
        assert_eq!(transcript("folder:team"), vec![spoken]);
    }
}
