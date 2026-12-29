// SPDX-License-Identifier: MIT
//! Read a `.txt` transcript exported from Otter.ai as speaker turns with
//! start times, into the same [`Transcript`] [`crate::srt::parse`] gives.
//! No I/O.
//!
//! This is a reader to call when a person says a `.txt` is an Otter export,
//! never one to run on every `.txt`: an agenda or a timetable has the same
//! shape, so it would turn its labels into speakers. The checks below make a
//! wrong pick refuse, not guess.
//!
//! The shape is a header line, the words on the lines below it, and a blank
//! line before the next turn:
//!
//! ```text
//! Jane Doe  00:00
//! Thanks everyone ...
//!
//! Alex Taylor  00:07
//! Right now ...
//! ```
//!
//! The header is the speaker's name, two or more spaces or a tab, then a
//! start time as `m:ss`, `mm:ss` or `h:mm:ss`. With speaker names switched
//! off the header is the time alone, and those turns have no speaker, so
//! [`Transcript::turns`] merges them into one turn. The
//! words of one paragraph are joined with single spaces.
//!
//! # Detection
//!
//! A plain note can hold a line that ends in a time, so [`parse`] reads a
//! file as Otter's only when all of this holds, and otherwise refuses it
//! with [`OtterTxtError::NotOtter`] so the caller reads it as plain text:
//!
//! - there are at least two paragraphs (split at blank lines), and every one
//!   starts with a header line, so a one-paragraph note such as
//!   "Standup Notes  10:30" stays plain;
//! - every paragraph has words under its header, and none of those lines is
//!   itself a header, which keeps a to-do list of timed lines plain; and
//! - a header's name is at most six words and holds no `:`, and it is
//!   separated from the time by two or more spaces or a tab, as Otter writes
//!   it. One space is prose ("Meet at 10:30"). The name's words may start
//!   with any letter, so "Aoife de Bhriain  0:05" is a header.
//!
//! A final paragraph that is only a "Transcribed by ..." line, the branding
//! Otter can add, is dropped first.
//!
//! The file gives only start times, so a turn ends where the next one starts
//! (or where it starts itself, if the next is earlier) and the last turn ends
//! where it starts.

use crate::vtt::{Cue, Transcript};

/// Why a file is not read as an Otter transcript.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum OtterTxtError {
    #[error("this text is not in the shape of an Otter transcript")]
    NotOtter,
}

/// Read `input` as an Otter transcript, or say it is not one.
pub fn parse(input: &str) -> Result<Transcript, OtterTxtError> {
    let text = input
        .trim_start_matches('\u{feff}')
        .replace("\r\n", "\n")
        .replace('\r', "\n");

    // Paragraphs: runs of non-blank lines.
    let mut paragraphs: Vec<Vec<&str>> = Vec::new();
    let mut open = false;
    for line in text.split('\n') {
        let line = line.trim();
        if line.is_empty() {
            open = false;
        } else if open {
            paragraphs.last_mut().expect("open paragraph").push(line);
        } else {
            paragraphs.push(vec![line]);
            open = true;
        }
    }
    if paragraphs.last().is_some_and(|last| is_branding(last)) {
        paragraphs.pop();
    }

    let mut found: Vec<(Option<String>, u64, String)> = Vec::new();
    for paragraph in &paragraphs {
        let (header, words) = paragraph.split_first().expect("paragraphs are not empty");
        let (name, start_ms) = read_header(header).ok_or(OtterTxtError::NotOtter)?;
        if words.is_empty() || words.iter().any(|line| read_header(line).is_some()) {
            return Err(OtterTxtError::NotOtter);
        }
        found.push((name, start_ms, words.join(" ")));
    }
    // One headed paragraph is a note that happens to end a line in a time.
    if found.len() < 2 {
        return Err(OtterTxtError::NotOtter);
    }

    let starts: Vec<u64> = found.iter().map(|(_, start, _)| *start).collect();
    let cues = found
        .into_iter()
        .enumerate()
        .map(|(i, (speaker, start_ms, text))| Cue {
            start_ms,
            end_ms: starts
                .get(i + 1)
                .map_or(start_ms, |next| (*next).max(start_ms)),
            speaker,
            text,
        })
        .collect();
    Ok(Transcript {
        cues,
        skipped_blocks: 0,
    })
}

/// A paragraph that is only the "Transcribed by ..." line Otter can add.
fn is_branding(paragraph: &[&str]) -> bool {
    paragraph.len() == 1
        && paragraph[0]
            .to_ascii_lowercase()
            .starts_with("transcribed by ")
}

/// `Name  m:ss` (or the time alone) as `(name, start in ms)`.
fn read_header(line: &str) -> Option<(Option<String>, u64)> {
    let line = line.trim();
    let Some((at, gap)) = line.char_indices().rev().find(|(_, c)| c.is_whitespace()) else {
        return time_ms(line).map(|start_ms| (None, start_ms));
    };
    let start_ms = time_ms(&line[at + gap.len_utf8()..])?;
    let before = &line[..at + gap.len_utf8()];
    let name = before.trim_end();
    if name.is_empty() {
        return Some((None, start_ms));
    }
    // Two spaces or a tab, as Otter writes it; one space is prose.
    let run = &before[name.len()..];
    let wide = run.contains('\t') || run.chars().count() >= 2;
    let fits = name.split_whitespace().count() <= 6 && !name.contains(':');
    (fits && wide).then(|| {
        (
            Some(name.split_whitespace().collect::<Vec<_>>().join(" ")),
            start_ms,
        )
    })
}

/// `m:ss`, `mm:ss` or `h:mm:ss` in milliseconds. Seconds and, after an hour,
/// minutes are two digits and at most 59.
fn time_ms(text: &str) -> Option<u64> {
    let digits =
        |s: &str, ok: fn(usize) -> bool| ok(s.len()) && s.bytes().all(|b| b.is_ascii_digit());
    let parts: Vec<&str> = text.split(':').collect();
    let (hours, minutes, seconds) = match parts[..] {
        [m, s] => ("0", m, s),
        [h, m, s] => (h, m, s),
        _ => return None,
    };
    let minutes_ok = if parts.len() == 3 {
        digits(minutes, |n| n == 2)
    } else {
        digits(minutes, |n| (1..=3).contains(&n))
    };
    if !digits(hours, |n| (1..=3).contains(&n)) || !minutes_ok || !digits(seconds, |n| n == 2) {
        return None;
    }
    let (h, m, s): (u64, u64, u64) = (
        hours.parse().ok()?,
        minutes.parse().ok()?,
        seconds.parse().ok()?,
    );
    if s > 59 || (parts.len() == 3 && m > 59) {
        return None;
    }
    Some(((h * 60 + m) * 60 + s) * 1_000)
}

#[cfg(test)]
mod tests {
    use super::*;

    const CLEAN: &str = include_str!("../../../fixtures/sample-meeting-otter.txt");
    const MESSY: &str = include_str!("../../../fixtures/messy-meeting-otter.txt");

    fn cue(c: &Cue) -> (Option<&str>, u64, u64, &str) {
        (c.speaker.as_deref(), c.start_ms, c.end_ms, c.text.as_str())
    }

    fn read(text: &str) -> Vec<Cue> {
        parse(text).unwrap().cues
    }

    #[test]
    fn the_published_sample_reads_as_two_named_turns() {
        let cues =
            read("Jane Doe  00:00\nThanks everyone ...\n\nAlex Taylor  00:07\nRight now ...\n");
        assert_eq!(
            cues.iter().map(cue).collect::<Vec<_>>(),
            vec![
                (Some("Jane Doe"), 0, 7_000, "Thanks everyone ..."),
                (Some("Alex Taylor"), 7_000, 7_000, "Right now ..."),
            ]
        );
    }

    #[test]
    fn the_clean_fixture_has_five_turns_and_an_hour_time() {
        let t = parse(CLEAN).unwrap();
        assert_eq!(t.cues.len(), 5);
        assert_eq!(t.cues[3].start_ms, 65_000);
        assert_eq!(t.cues[4].start_ms, 4_350_000);
        assert_eq!(t.cues[4].speaker.as_deref(), Some("Brian Walsh"));
        assert_eq!(t.turns().len(), 5);
    }

    #[test]
    fn times_as_m_ss_mm_ss_and_h_mm_ss() {
        let cues = read("A  0:05\nx\n\nB  12:34\ny\n\nC  1:02:03\nz\n");
        let starts: Vec<u64> = cues.iter().map(|c| c.start_ms).collect();
        assert_eq!(starts, vec![5_000, 754_000, 3_723_000]);
    }

    #[test]
    fn two_or_more_spaces_or_a_tab_between_name_and_time() {
        let cues = read("A One  0:01\nx\n\nB Two    0:02\ny\n\nC Three\t0:03\nz\n");
        let names: Vec<_> = cues.iter().map(|c| c.speaker.clone().unwrap()).collect();
        assert_eq!(names, vec!["A One", "B Two", "C Three"]);
    }

    #[test]
    fn a_single_space_before_the_time_is_not_a_header() {
        assert_eq!(
            parse("Jane Doe 0:00\nHello.\n\nAlex Taylor 0:07\nHi.\n"),
            Err(OtterTxtError::NotOtter)
        );
    }

    #[test]
    fn a_lower_case_name_particle_is_a_name() {
        let cues = read("Aoife de Bhriain  0:05\nHello.\n\nvan der Berg  0:09\nHi.\n");
        assert_eq!(cues[0].speaker.as_deref(), Some("Aoife de Bhriain"));
        assert_eq!(cues[1].speaker.as_deref(), Some("van der Berg"));
    }

    #[test]
    fn one_headed_paragraph_is_plain_text() {
        for text in [
            "Standup Notes  10:30\nBring slides\n",
            "10:30\nlunch\n",
            "Jane Doe  0:00\nHello.\n\nTranscribed by https://otter.ai\n",
        ] {
            assert_eq!(parse(text), Err(OtterTxtError::NotOtter), "{text:?}");
        }
    }

    #[test]
    fn multi_byte_white_space_never_panics() {
        // No-break space inside words and in a plain note.
        assert_eq!(
            parse("Jane\u{a0}Doe\nhello there\u{a0}friend\n"),
            Err(OtterTxtError::NotOtter)
        );
        // An ideographic space before the time: two of them are a gap.
        let cues = read("山田\u{3000}\u{3000}0:00\nx\n\n鈴木\u{3000}\u{3000}0:05\ny\n");
        assert_eq!(cues[0].speaker.as_deref(), Some("山田"));
        assert_eq!(cues[1].start_ms, 5_000);
        let _ = parse("山田\u{3000}0:00\nx\n");
        let _ = parse("a\u{a0}0:00\nx\n\nb\u{a0}\u{a0}0:01\ny\n");
    }

    #[test]
    fn parse_never_panics_at_any_char_boundary_of_mixed_script_text() {
        let text = "山田\u{3000}\u{3000}0:00\nこんにちは\u{a0}世界\n\nJosé Ñandú  1:02:03\nnaïve café\t\n\n\u{feff}0:09\r\n😀 ok\u{2003}\u{2003}7:00\n";
        for i in text.char_indices().map(|(i, _)| i).chain([text.len()]) {
            let _ = parse(&text[..i]);
            let _ = parse(&text[i..]);
        }
    }

    #[test]
    fn out_of_order_and_equal_start_times_never_end_before_they_start() {
        let t = parse("A  5:00\nx\n\nB  1:00\ny\n\nB  1:00\nz\n\nA  2:00\nw\n").unwrap();
        assert!(t.cues.iter().all(|c| c.end_ms >= c.start_ms));
        assert_eq!(t.cues[0].end_ms, 300_000);
        let turns = t.turns();
        assert_eq!(turns.len(), 3);
        assert!(turns.iter().all(|turn| turn.end_ms >= turn.start_ms));
        assert_eq!(turns[1].text, "y z");
    }

    #[test]
    fn a_header_with_a_time_only_is_a_turn_with_no_speaker() {
        let cues = read("0:00\nHello there.\n\n0:09\nHi.\n");
        assert_eq!(cue(&cues[0]), (None, 0, 9_000, "Hello there."));
        assert_eq!(cue(&cues[1]), (None, 9_000, 9_000, "Hi."));
    }

    #[test]
    fn time_only_turns_merge_into_one_turn() {
        let t = parse("0:00\nHello there.\n\n0:09\nHi.\n").unwrap();
        assert_eq!(t.cues.len(), 2);
        let turns = t.turns();
        assert_eq!(turns.len(), 1);
        assert_eq!(turns[0].speaker, None);
        assert_eq!(turns[0].text, "Hello there. Hi.");
    }

    #[test]
    fn every_leading_byte_order_mark_is_dropped() {
        let cues = read("\u{feff}\u{feff}Jane Doe  0:00\nHello.\n\nAlex  0:04\nHi.\n");
        assert_eq!(cues[0].speaker.as_deref(), Some("Jane Doe"));
    }

    #[test]
    fn crlf_and_a_byte_order_mark() {
        let cues = read("\u{feff}Jane Doe  0:00\r\nHello.\r\n\r\nAlex  0:04\r\nHi.\r\n");
        assert_eq!(cues.len(), 2);
        assert_eq!(cues[0].speaker.as_deref(), Some("Jane Doe"));
    }

    #[test]
    fn words_over_several_lines_join_with_a_space() {
        let cues = read("Jane Doe  0:00\nOne line\nand another.\n\nAlex  0:04\nHi.\n");
        assert_eq!(cues[0].text, "One line and another.");
    }

    #[test]
    fn extra_blank_lines_and_trailing_spaces_are_fine() {
        let cues = read("\n\nJane Doe  0:00  \nHello.  \n\n\n\nAlex  0:04\nHi.\n\n\n");
        assert_eq!(cues.len(), 2);
        assert_eq!(cues[0].text, "Hello.");
    }

    #[test]
    fn a_final_branding_paragraph_is_dropped() {
        let cues =
            read("Jane Doe  0:00\nHello.\n\nAlex  0:04\nHi.\n\nTranscribed by https://otter.ai\n");
        assert_eq!(cues.len(), 2);
        assert_eq!(cues[1].text, "Hi.");
    }

    #[test]
    fn branding_alone_is_not_a_transcript() {
        assert_eq!(
            parse("Transcribed by https://otter.ai\n"),
            Err(OtterTxtError::NotOtter)
        );
    }

    #[test]
    fn the_messy_fixture_reads() {
        let t = parse(MESSY).unwrap();
        let got: Vec<_> = t.cues.iter().map(cue).collect();
        assert_eq!(
            got,
            vec![
                (
                    Some("Aoife Byrne"),
                    0,
                    7_000,
                    "Thanks for joining. Today is the release review."
                ),
                (Some("Brian Walsh"), 7_000, 65_000, "We ship on Friday."),
                (
                    Some("Ciara Doyle"),
                    65_000,
                    7_389_000,
                    "Agreed, no blockers. Will write the notes."
                ),
                (
                    None,
                    7_389_000,
                    7_389_000,
                    "A turn with no name, an hour in."
                ),
            ]
        );
    }

    #[test]
    fn a_time_that_is_not_a_time_is_not_a_header() {
        for text in [
            "A  0:75\nx\n",
            "A  1:2\nx\n",
            "A  1:02:3\nx\n",
            "A  01:02:03:04\nx\n",
        ] {
            assert_eq!(parse(text), Err(OtterTxtError::NotOtter), "{text}");
        }
    }

    // False positives: each of these must stay plain text.
    #[test]
    fn prose_with_a_time_in_it_is_plain_text() {
        for text in [
            "Meet at 10:30\n",
            "Meet at 10:30 outside.\nBring the notes.\n",
            "Meet at 10:30\nin the lobby.\n",
            "We ship on Friday.\n",
            "",
            "\n\n",
        ] {
            assert_eq!(parse(text), Err(OtterTxtError::NotOtter), "{text:?}");
        }
    }

    #[test]
    fn a_to_do_list_of_timed_lines_is_plain_text() {
        for text in [
            "Call Bob 10:30\nBuy milk 11:00\nGym 17:45\n",
            "Call Bob 10:30\n\nBuy milk 11:00\n\nGym 17:45\n",
        ] {
            assert_eq!(parse(text), Err(OtterTxtError::NotOtter), "{text:?}");
        }
    }

    #[test]
    fn notes_where_only_some_paragraphs_start_with_a_header_are_plain_text() {
        assert_eq!(
            parse("Jane Doe  0:05\nHello.\n\nSome notes of my own.\n\nAlex  0:09\nHi.\n"),
            Err(OtterTxtError::NotOtter)
        );
    }

    #[test]
    fn a_header_with_nothing_under_it_is_plain_text() {
        assert_eq!(
            parse("Jane Doe  0:05\nHello.\n\nAlex  0:09\n"),
            Err(OtterTxtError::NotOtter)
        );
    }

    #[test]
    fn a_label_with_a_colon_is_not_a_name() {
        assert_eq!(
            parse("Action: call Bob 10:30\nThen go.\n"),
            Err(OtterTxtError::NotOtter)
        );
    }

    #[test]
    fn a_long_sentence_ending_in_a_time_is_not_a_name() {
        assert_eq!(
            parse("The meeting with the whole team is at 10:30\nBring notes.\n"),
            Err(OtterTxtError::NotOtter)
        );
    }
}
