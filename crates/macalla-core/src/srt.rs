// SPDX-License-Identifier: MIT
//! Write turns as SubRip (.srt): a plain subtitle format almost every video
//! and caption tool reads, alongside [`crate::vtt::write`]'s WebVTT.
//!
//! [`write`] follows the same rules as [`crate::vtt::write`] wherever SRT
//! lets it: turns with no words left after collapsing whitespace are
//! skipped, and an end before its start is clamped to the start. SRT has no
//! voice span, so a named turn's speaker is written as a `"Name: "` prefix
//! in front of the words (none when the name is empty or only
//! whitespace) -- data joined with `": "`, the same shape
//! `transcript_text` in the desktop app already builds for plain text, not
//! a sentence for a person to read.
//!
//! [`parse`] reads an SRT file, such as a meeting tool's export, into the
//! same [`Transcript`] [`crate::vtt::parse`] gives, and reads back to the same
//! turns what [`write`] wrote, within the limits [`parse`] lists under
//! Speakers. No I/O.
//!
//! A cue's text is written exactly as its `Turn` carries it, past
//! whitespace collapsing: nothing is stripped or escaped. If it holds
//! `<i>`, `<b>` or another tag some SRT viewers read as styling (the
//! long-standing, unofficial "extended SRT" convention), that viewer shows
//! it as formatting, not as the literal characters. A `Turn`'s text is
//! ordinarily plain -- [`crate::vtt::parse`] already strips such tags from
//! anything it reads -- so this only matters for text built some other way.

use crate::vtt::{collapse_ascii_whitespace, Cue, Transcript, Turn};

/// Why a file could not be read as SubRip at all.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SrtError {
    #[error("this is not a SubRip file: it holds no cue with words in it")]
    NoCues,
    #[error("this SubRip file has cues, but none with words in it")]
    NoWords,
}

/// Read a SubRip file into the same [`Transcript`] [`crate::vtt::parse`]
/// gives, so a transcript read from either is summarised the same way.
///
/// Blocks are separated by blank lines. A block is an index line, a
/// `HH:MM:SS,mmm --> HH:MM:SS,mmm` line and the text. The index is a number
/// and is otherwise ignored, so a missing one or one out of order does no
/// harm; a block whose first line is not a number (and not the timing line)
/// is not a cue, and is skipped and counted. A second timing line inside a
/// block, with no blank line before it, starts a new cue, and a number
/// straight above it is that cue's index. A `.` for the `,` before the
/// milliseconds is accepted, and anything after the end time on the line
/// (some tools write box coordinates) is ignored. Times are as strict as
/// WebVTT's: minutes and seconds are two digits and at most 59, the
/// milliseconds exactly three.
///
/// Like WebVTT's reader this is lenient: a byte order mark, CRLF or lone CR
/// line ends, trailing spaces and extra blank lines are all fine; a block
/// that is not a cue is skipped and counted in
/// [`Transcript::skipped_blocks`]; a cue with no words left is dropped.
/// `<i>`, `<b>`, `<u>`, `<font ...>` and any other `<tag>` are removed and
/// their text kept. Character references are not decoded, since [`write`]
/// does not escape. A file with no cue at all is [`SrtError::NoCues`].
///
/// # Speakers
///
/// SRT has no voice span, so a speaker is read from the first line of a
/// cue's text, as `Name: words` (the first `": "`) or `[Name] words`, with
/// the words on the same line: a name alone on its line ("Aoife:" then the
/// words below) is not a speaker. A cue with no prefix has no speaker; it
/// does not inherit the one before. Two rules read prefixes, as in
/// [`crate::vtt::parse`]:
///
/// - **Every cue prefixed.** When there are at least two cues and every one
///   has a `Name: words` prefix, the text before the first `": "` is the
///   speaker, whatever it holds. Exports from tools that write a name on
///   every cue need this, since display names are free text.
/// - **A name that looks like one, recurring.** Otherwise a prefix counts
///   when its name is one to four words, each starting with a capital letter
///   or a digit ("Speaker 1" and "Dr. Byrne" pass, "the plan" and "At 10:30"
///   do not) and holding only letters, digits, apostrophes and hyphens, plus
///   a full stop straight after a word of one to three letters; the words
///   after it do not start with a link; and at least two cues, and at least
///   half of all cues, have such a prefix. Otherwise every cue keeps its
///   text whole.
///
/// A known limit: where the second rule holds, one stray name-shaped
/// sentence ("Note: this") is read as a speaker.
///
/// # What reads back
///
/// Turns [`write`] wrote come back as the same turns, through
/// [`Transcript::turns`], when:
///
/// - at least two turns are named (one named turn is not a pattern, under
///   either rule), and either every turn is named, whatever the names, or
///   the names have the shape above and at least half the turns are named;
/// - no name holds `": "`, and no unnamed turn's words start like a prefix;
/// - no words start with a link, which the shape rule leaves whole; and
/// - adjacent turns have different speakers: [`Transcript::turns`] merges
///   neighbours with the same speaker, two unnamed turns included.
///
/// A text line that itself parses as a timing line starts a new cue; that is
/// an accepted limit, not something to be written around.
pub fn parse(input: &str) -> Result<Transcript, SrtError> {
    let text = input
        .strip_prefix('\u{feff}')
        .unwrap_or(input)
        .replace('\0', "\u{fffd}")
        .replace("\r\n", "\n")
        .replace('\r', "\n");

    let mut skipped_blocks = 0;
    let mut cues_without_words = 0;
    let mut found: Vec<Found> = Vec::new();
    let mut block: Vec<&str> = Vec::new();
    let mut has_timing = false;
    let mut flush = |block: &mut Vec<&str>| {
        if !block.is_empty() {
            match read_block(block) {
                Some(None) => cues_without_words += 1,
                Some(Some(cue)) => found.push(cue),
                None => skipped_blocks += 1,
            }
            block.clear();
        }
    };
    let lines: Vec<&str> = text.split('\n').collect();
    for (i, line) in lines.iter().enumerate() {
        if line.trim().is_empty() {
            flush(&mut block);
            has_timing = false;
            continue;
        }
        let line = line.trim_end();
        let is_timing = line.contains("-->") && parse_timings(line).is_some();
        let starts_cue = is_index(line)
            && lines
                .get(i + 1)
                .is_some_and(|next| next.contains("-->") && parse_timings(next).is_some());
        // With no blank line between cues, a number straight above a timing
        // line starts a new cue, and so does a timing line that has no index
        // when the block already has one.
        if starts_cue || (is_timing && has_timing) {
            flush(&mut block);
            has_timing = false;
        }
        has_timing |= is_timing;
        block.push(line);
    }
    flush(&mut block);
    if found.is_empty() {
        return Err(if cues_without_words > 0 {
            SrtError::NoWords
        } else {
            SrtError::NoCues
        });
    }

    // Every cue prefixed, whatever the prefix holds, or else name-shaped
    // prefixes that recur.
    let every_cue_prefixed = found.len() >= 2 && found.iter().all(|cue| cue.loose.is_some());
    let prefixed = found.iter().filter(|cue| cue.prefix.is_some()).count();
    let read_prefixes = prefixed >= 2 && prefixed * 2 >= found.len();
    let cues = found
        .into_iter()
        .map(
            |Found {
                 start_ms,
                 end_ms,
                 prefix,
                 loose,
                 all,
             }| match (prefix, loose) {
                (_, Some((name, rest))) if every_cue_prefixed => Cue {
                    start_ms,
                    end_ms,
                    speaker: Some(name),
                    text: rest,
                },
                (Some((name, rest)), _) if read_prefixes => Cue {
                    start_ms,
                    end_ms,
                    speaker: Some(name),
                    text: rest,
                },
                _ => Cue {
                    start_ms,
                    end_ms,
                    speaker: None,
                    text: all,
                },
            },
        )
        .collect();
    Ok(Transcript {
        cues,
        skipped_blocks,
    })
}

/// A cue as read, before the file decides whether its prefix is a speaker.
struct Found {
    start_ms: u64,
    end_ms: u64,
    /// The first text line's `(name, rest of the cue's words)`, if it has one.
    prefix: Option<(String, String)>,
    /// The same, split at the first `": "` whatever the name holds.
    loose: Option<(String, String)>,
    /// All the cue's words, prefix included.
    all: String,
}

/// One block's lines as a cue: `None` when it is not a cue, `Some(None)`
/// when it is one with no words.
fn read_block(lines: &[&str]) -> Option<Option<Found>> {
    let timing = match lines {
        [first, ..] if first.contains("-->") => 0,
        [index, second, ..] if second.contains("-->") && is_index(index) => 1,
        _ => return None,
    };
    let (start_ms, end_ms) = parse_timings(lines[timing])?;
    let cleaned: Vec<String> = lines[timing + 1..]
        .iter()
        .map(|line| collapse_ascii_whitespace(&strip_tags(line)))
        .filter(|line| !line.is_empty())
        .collect();
    let Some(first) = cleaned.first() else {
        return Some(None);
    };
    let with_rest_of_cue = |(name, rest): (&str, &str)| {
        let words = std::iter::once(rest)
            .chain(cleaned[1..].iter().map(String::as_str))
            .collect::<Vec<_>>()
            .join(" ");
        (name.to_string(), words)
    };
    let prefix = speaker_prefix(first).map(with_rest_of_cue);
    let loose = first
        .split_once(": ")
        .map(|(name, rest)| (name.trim_end(), rest.trim()))
        .filter(|(name, rest)| !name.is_empty() && !rest.is_empty())
        .map(with_rest_of_cue);
    Some(Some(Found {
        start_ms,
        end_ms,
        prefix,
        loose,
        all: cleaned.join(" "),
    }))
}

/// `Name: words` or `[Name] words` at the start of a line, when the name has
/// the shape the module documentation describes.
fn speaker_prefix(line: &str) -> Option<(&str, &str)> {
    let (name, rest) = match line.strip_prefix('[') {
        Some(bracketed) => bracketed.split_once("] ")?,
        None => line.split_once(": ")?,
    };
    let rest = rest.trim();
    // "See: https://x" is a pointer, not a person.
    let link = rest
        .split(' ')
        .next()
        .is_some_and(|word| word.contains("://"));
    (!rest.is_empty() && !link && looks_like_a_name(name)).then_some((name, rest))
}

/// A line that is only digits: a cue's index.
fn is_index(line: &str) -> bool {
    !line.trim().is_empty() && line.trim().chars().all(|c| c.is_ascii_digit())
}

fn looks_like_a_name(name: &str) -> bool {
    let words: Vec<&str> = name.split(' ').collect();
    words.len() <= 4
        && words.iter().all(|word| {
            let bare = word
                .strip_suffix('.')
                .filter(|bare| (1..=3).contains(&bare.chars().count()))
                .unwrap_or(word);
            bare.chars()
                .next()
                .is_some_and(|c| c.is_ascii_digit() || (c.is_alphabetic() && !c.is_lowercase()))
                && bare
                    .chars()
                    .all(|c| c.is_alphanumeric() || matches!(c, '\'' | '\u{2019}' | '-'))
        })
}

/// `line` without `<tag>` spans: a `<` straight before a letter or `/`, up
/// to the next `>`. A bare `<` (as in "a < b") stays.
fn strip_tags(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut rest = line;
    while let Some(open) = rest.find('<') {
        out.push_str(&rest[..open]);
        let after = &rest[open + 1..];
        let is_tag = after.starts_with(|c: char| c.is_ascii_alphabetic() || c == '/');
        match after.find('>').filter(|_| is_tag) {
            Some(close) => rest = &after[close + 1..],
            None => {
                out.push('<');
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

/// `start --> end`, then anything: the two times in milliseconds.
fn parse_timings(line: &str) -> Option<(u64, u64)> {
    let (start, rest) = line.split_once("-->")?;
    let rest = rest.trim_start();
    let end = rest.split(char::is_whitespace).next()?;
    Some((timestamp_ms(start.trim())?, timestamp_ms(end)?))
}

/// `H+:MM:SS,mmm` (or `.mmm`) in milliseconds.
fn timestamp_ms(text: &str) -> Option<u64> {
    let (clock, fraction) = text.split_once([',', '.'])?;
    let mut parts = clock.split(':');
    let (hours, minutes, seconds) = (parts.next()?, parts.next()?, parts.next()?);
    if parts.next().is_some() {
        return None;
    }
    let all_digits =
        |s: &str, ok: fn(usize) -> bool| ok(s.len()) && s.bytes().all(|b| b.is_ascii_digit());
    if !all_digits(hours, |n| n >= 1)
        || !all_digits(minutes, |n| n == 2)
        || !all_digits(seconds, |n| n == 2)
        || !all_digits(fraction, |n| n == 3)
    {
        return None;
    }
    let (minutes, seconds): (u64, u64) = (minutes.parse().ok()?, seconds.parse().ok()?);
    if minutes > 59 || seconds > 59 {
        return None;
    }
    hours
        .parse::<u64>()
        .ok()?
        .checked_mul(3_600_000)?
        .checked_add(minutes * 60_000 + seconds * 1_000 + fraction.parse::<u64>().ok()?)
}

/// `turns` as an SRT file: a 1-based cue counter, then
/// `HH:MM:SS,mmm --> HH:MM:SS,mmm`, then the cue's text, with a blank line
/// between cues and none after the last one.
pub fn write(turns: &[Turn]) -> String {
    let mut out = String::new();
    let mut counter = 1u64;
    for turn in turns {
        let text = collapse_ascii_whitespace(&turn.text);
        if text.is_empty() {
            continue;
        }
        if counter > 1 {
            out.push('\n');
        }
        out.push_str(&counter.to_string());
        out.push('\n');
        out.push_str(&timestamp(turn.start_ms));
        out.push_str(" --> ");
        out.push_str(&timestamp(turn.end_ms.max(turn.start_ms)));
        out.push('\n');
        // A speaker that is empty, or only whitespace, is no speaker: the
        // cue carries the words alone, never a bare ": ".
        let name = turn
            .speaker
            .as_deref()
            .map(collapse_ascii_whitespace)
            .filter(|name| !name.is_empty());
        if let Some(name) = name {
            out.push_str(&name);
            out.push_str(": ");
        }
        out.push_str(&text);
        out.push('\n');
        counter += 1;
    }
    out
}

/// A time as SRT writes it: hours, minutes, seconds and milliseconds, a
/// comma before the milliseconds where WebVTT uses a dot.
fn timestamp(ms: u64) -> String {
    let (hours, minutes) = (ms / 3_600_000, ms / 60_000 % 60);
    let (seconds, millis) = (ms / 1_000 % 60, ms % 1_000);
    format!("{hours:02}:{minutes:02}:{seconds:02},{millis:03}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn turn(speaker: Option<&str>, start_ms: u64, end_ms: u64, text: &str) -> Turn {
        Turn {
            speaker: speaker.map(str::to_string),
            start_ms,
            end_ms,
            text: text.to_string(),
        }
    }

    #[test]
    fn a_golden_file_with_named_and_unnamed_turns() {
        let turns = vec![
            turn(Some("Aoife Byrne"), 1_200, 3_450, "We ship on Friday."),
            turn(None, 3_600, 5_000, "Agreed."),
            turn(Some("Brian O'Neill"), 3_723_004, 3_724_000, "An hour in."),
        ];
        let expected = "1\n\
                        00:00:01,200 --> 00:00:03,450\n\
                        Aoife Byrne: We ship on Friday.\n\
                        \n\
                        2\n\
                        00:00:03,600 --> 00:00:05,000\n\
                        Agreed.\n\
                        \n\
                        3\n\
                        01:02:03,004 --> 01:02:04,000\n\
                        Brian O'Neill: An hour in.\n";
        assert_eq!(write(&turns), expected);
    }

    #[test]
    fn empty_text_turns_are_skipped() {
        let turns = vec![
            turn(Some("Aoife"), 0, 1_000, "Hello."),
            turn(None, 1_000, 2_000, "   "),
            turn(Some("Brian"), 2_000, 3_000, "Fine."),
        ];
        let expected = "1\n\
                        00:00:00,000 --> 00:00:01,000\n\
                        Aoife: Hello.\n\
                        \n\
                        2\n\
                        00:00:02,000 --> 00:00:03,000\n\
                        Brian: Fine.\n";
        assert_eq!(write(&turns), expected);
    }

    #[test]
    fn an_end_before_the_start_is_clamped_to_the_start() {
        let turns = vec![turn(None, 5_000, 2_000, "Backwards")];
        assert_eq!(
            write(&turns),
            "1\n00:00:05,000 --> 00:00:05,000\nBackwards\n"
        );
    }

    #[test]
    fn no_turns_writes_nothing() {
        assert_eq!(write(&[]), "");
    }

    #[test]
    fn an_empty_or_blank_speaker_writes_the_words_alone() {
        let turns = vec![
            turn(Some(""), 0, 1_000, "Hello."),
            turn(Some(" \t\n "), 1_000, 2_000, "Fine."),
        ];
        let expected = "1\n\
                        00:00:00,000 --> 00:00:01,000\n\
                        Hello.\n\
                        \n\
                        2\n\
                        00:00:01,000 --> 00:00:02,000\n\
                        Fine.\n";
        assert_eq!(write(&turns), expected);
    }

    #[test]
    fn whitespace_in_text_and_speaker_is_collapsed() {
        let turns = vec![turn(
            Some("Aoife  Byrne"),
            0,
            1_000,
            "We   ship\non   Friday.",
        )];
        assert_eq!(
            write(&turns),
            "1\n00:00:00,000 --> 00:00:01,000\nAoife Byrne: We ship on Friday.\n"
        );
    }

    const SAMPLE: &str = include_str!("../../../fixtures/sample-meeting.srt");
    const MESSY: &str = include_str!("../../../fixtures/messy-meeting.srt");

    fn words(transcript: &Transcript) -> Vec<(Option<&str>, u64, u64, &str)> {
        transcript
            .cues
            .iter()
            .map(|c| (c.speaker.as_deref(), c.start_ms, c.end_ms, c.text.as_str()))
            .collect()
    }

    #[test]
    fn the_sample_meeting_reads_as_the_same_turns_as_its_vtt() {
        let from_srt = parse(SAMPLE).unwrap();
        let from_vtt =
            crate::vtt::parse(include_str!("../../../fixtures/sample-meeting.vtt")).unwrap();
        assert_eq!(from_srt.cues.len(), 7);
        assert_eq!(from_srt.skipped_blocks, 0);
        // The two fixtures are the same meeting with the same times.
        assert_eq!(words(&from_srt), words(&from_vtt));
        assert_eq!(from_srt.turns(), from_vtt.turns());
    }

    #[test]
    fn what_write_writes_reads_back_to_the_same_turns() {
        let turns = vec![
            turn(Some("Aoife Byrne"), 1_200, 3_450, "We ship on Friday."),
            turn(Some("Brian O'Neill"), 3_600, 5_000, "Agreed."),
            turn(None, 5_100, 6_000, "Right then."),
            turn(Some("Aoife Byrne"), 3_723_004, 3_724_000, "An hour in."),
        ];
        let read = parse(&write(&turns)).unwrap();
        assert_eq!(read.skipped_blocks, 0);
        assert_eq!(read.turns(), turns);
    }

    #[test]
    fn a_messy_file_reads_through_its_bom_crlf_dots_tags_and_a_bad_block() {
        assert!(MESSY.starts_with('\u{feff}') && MESSY.contains("\r\n"));
        let read = parse(MESSY).unwrap();
        assert_eq!(
            words(&read),
            vec![
                (
                    None,
                    1_000,
                    4_500,
                    "Thanks for joining. Today is the release review."
                ),
                (None, 5_000, 9_000, "We ship on Friday."),
                (None, 12_500, 15_000, "Agreed, no blockers."),
            ]
        );
        assert_eq!(read.skipped_blocks, 1);
    }

    #[test]
    fn a_colon_inside_a_sentence_is_not_a_speaker() {
        let read = parse("1\n00:00:01,000 --> 00:00:02,000\nNote: this is the plan.\n").unwrap();
        assert_eq!(read.cues[0].speaker, None);
        assert_eq!(read.cues[0].text, "Note: this is the plan.");
        let read = parse(
            "1\n00:00:01,000 --> 00:00:02,000\nwe agreed on the plan: ship Friday.\n\n\
             2\n00:00:02,000 --> 00:00:03,000\nAt 10:30 we start.\n\n\
             3\n00:00:03,000 --> 00:00:04,000\nSee: https://example.com\n",
        )
        .unwrap();
        assert!(read.cues.iter().all(|c| c.speaker.is_none()));
    }

    #[test]
    fn bracketed_names_are_speakers_when_the_shape_recurs() {
        let read = parse(
            "1\n00:00:01,000 --> 00:00:02,000\n[Aoife] We ship.\n\n\
             2\n00:00:02,000 --> 00:00:03,000\n[Brian Walsh] Agreed.\nAnd soon.\n\n\
             3\n00:00:03,000 --> 00:00:04,000\n[Music]\n",
        )
        .unwrap();
        assert_eq!(read.cues[0].speaker.as_deref(), Some("Aoife"));
        assert_eq!(read.cues[1].speaker.as_deref(), Some("Brian Walsh"));
        assert_eq!(read.cues[1].text, "Agreed. And soon.");
        assert_eq!(read.cues[2].speaker, None);
        assert_eq!(read.cues[2].text, "[Music]");
    }

    #[test]
    fn a_cue_with_no_prefix_inherits_no_speaker() {
        let read = parse(
            "1\n00:00:01,000 --> 00:00:02,000\nAoife: One.\n\n\
             2\n00:00:02,000 --> 00:00:03,000\nBrian: Two.\n\n\
             3\n00:00:03,000 --> 00:00:04,000\nthree\n",
        )
        .unwrap();
        assert_eq!(read.cues[2].speaker, None);
    }

    #[test]
    fn a_malformed_block_is_skipped_and_counted() {
        let read = parse(
            "1\n00:00:01,000 --> 00:00:02,000\nOne.\n\n\
             2\n00:00:02,000 --> 00:61:03,000\nBad minutes.\n\n\
             three\n00:00:03,000 --> 00:00:04,000\nBad index.\n\n\
             4\n00:00:04,000 --> 00:00:05,000\nFour.\n",
        )
        .unwrap();
        assert_eq!(read.cues.len(), 2);
        assert_eq!(read.skipped_blocks, 2);
    }

    #[test]
    fn a_file_with_no_valid_cue_is_an_error() {
        assert_eq!(parse(""), Err(SrtError::NoCues));
        assert_eq!(parse("\u{feff}\r\n\r\n"), Err(SrtError::NoCues));
        assert_eq!(parse("just some words\n"), Err(SrtError::NoCues));
    }

    #[test]
    fn times_are_read_strictly_with_a_comma_or_a_dot() {
        let read = parse("1\n01:02:03,004 --> 01:02:04.500 X1:1\nHi.\n").unwrap();
        assert_eq!(
            (read.cues[0].start_ms, read.cues[0].end_ms),
            (3_723_004, 3_724_500)
        );
        assert_eq!(
            parse("1\n00:00:01,00 --> 00:00:02,000\nHi.\n"),
            Err(SrtError::NoCues)
        );
    }

    /// An SRT file from `lines`, one cue per line, a second apart.
    fn cues_of(lines: &[&str]) -> Transcript {
        let file: String = lines
            .iter()
            .enumerate()
            .map(|(i, line)| {
                format!(
                    "{}\n00:00:{:02},000 --> 00:00:{:02},500\n{line}\n\n",
                    i + 1,
                    i,
                    i
                )
            })
            .collect();
        parse(&file).unwrap()
    }

    fn speakers(transcript: &Transcript) -> Vec<Option<&str>> {
        transcript
            .cues
            .iter()
            .map(|c| c.speaker.as_deref())
            .collect()
    }

    #[test]
    fn sentences_that_are_not_names_stay_whole_in_a_file_that_has_speakers() {
        let read = cues_of(&[
            "Aoife: We ship.",
            "Brian: Agreed.",
            "Aoife: Good.",
            "Brian: Fine.",
            "we agreed on the plan: ship Friday",
            "At 10:30: we start",
            "See: https://x",
            // One cue with no prefix keeps the every-cue reading off, so the
            // name shape alone has to hold the three sentences back.
            "Sounds good.",
        ]);
        assert_eq!(
            speakers(&read),
            vec![
                Some("Aoife"),
                Some("Brian"),
                Some("Aoife"),
                Some("Brian"),
                None,
                None,
                None,
                None
            ]
        );
        assert_eq!(read.cues[4].text, "we agreed on the plan: ship Friday");
        assert_eq!(read.cues[5].text, "At 10:30: we start");
        assert_eq!(read.cues[6].text, "See: https://x");
    }

    #[test]
    fn prefixes_are_read_when_at_least_two_cues_and_half_of_all_have_one() {
        let named = ["Aoife: One.", "Brian: Two."];
        let plain = ["three", "four", "five"];
        // 2 of 5: under half.
        let read = cues_of(&[named[0], named[1], plain[0], plain[1], plain[2]]);
        assert!(read.cues.iter().all(|c| c.speaker.is_none()));
        // 2 of 4: exactly half.
        let read = cues_of(&[named[0], named[1], plain[0], plain[1]]);
        assert_eq!(
            speakers(&read),
            vec![Some("Aoife"), Some("Brian"), None, None]
        );
        // 1 of 2 and 1 of 3: fewer than two.
        assert!(cues_of(&[named[0], plain[0]])
            .cues
            .iter()
            .all(|c| c.speaker.is_none()));
        assert!(cues_of(&[named[0], plain[0], plain[1]])
            .cues
            .iter()
            .all(|c| c.speaker.is_none()));
    }

    #[test]
    fn when_every_cue_has_a_prefix_whatever_it_holds_is_the_speaker() {
        let read = cues_of(&[
            "alice: One.",
            "J.R. Smith: Two.",
            "Dr. Mary Jane Watson Parker: Three.",
            "Smith, Anna (guest): Four.",
        ]);
        assert_eq!(
            speakers(&read),
            vec![
                Some("alice"),
                Some("J.R. Smith"),
                Some("Dr. Mary Jane Watson Parker"),
                Some("Smith, Anna (guest)")
            ]
        );
        // One cue without a prefix turns that reading off.
        let read = cues_of(&["alice: One.", "bob: Two.", "three"]);
        assert!(read.cues.iter().all(|c| c.speaker.is_none()));
        // And a single cue is not a pattern.
        assert_eq!(cues_of(&["alice: One."]).cues[0].speaker, None);
    }

    #[test]
    fn odd_names_written_by_write_read_back_when_every_turn_is_named() {
        let turns = vec![
            turn(Some("alice"), 0, 1_000, "One."),
            turn(Some("J.R. Smith"), 1_000, 2_000, "Two."),
            turn(Some("Dr. Mary Jane Watson Parker"), 2_000, 3_000, "Three."),
        ];
        assert_eq!(parse(&write(&turns)).unwrap().turns(), turns);
    }

    #[test]
    fn cues_with_no_blank_line_between_them_are_separate_cues() {
        let read = parse(
            "1\n00:00:01,000 --> 00:00:02,000\nOne.\n\
             2\n00:00:02,000 --> 00:00:03,000\nTwo.\n\
             00:00:03,000 --> 00:00:04,000\nThree.\nStill three.\n",
        )
        .unwrap();
        assert_eq!(
            words(&read),
            vec![
                (None, 1_000, 2_000, "One."),
                (None, 2_000, 3_000, "Two."),
                (None, 3_000, 4_000, "Three. Still three."),
            ]
        );
        assert_eq!(read.skipped_blocks, 0);
        // A "-->" in the words that is not a timing line is only words.
        let read = parse("1\n00:00:01,000 --> 00:00:02,000\nA --> B\n").unwrap();
        assert_eq!(read.cues[0].text, "A --> B");
    }

    #[test]
    fn a_name_on_its_own_line_is_not_a_speaker() {
        let read = cues_of(&["Aoife:\nWe ship.", "Brian:\nAgreed."]);
        assert_eq!(speakers(&read), vec![None, None]);
        assert_eq!(read.cues[0].text, "Aoife: We ship.");
    }

    #[test]
    fn one_named_turn_does_not_round_trip_but_two_do() {
        let one = vec![
            turn(Some("Aoife"), 0, 1_000, "One."),
            turn(None, 1_000, 2_000, "Two."),
        ];
        assert_eq!(parse(&write(&one)).unwrap().turns()[0].speaker, None);
        let two = vec![
            turn(Some("Aoife"), 0, 1_000, "One."),
            turn(Some("Brian"), 1_000, 2_000, "Two."),
        ];
        assert_eq!(parse(&write(&two)).unwrap().turns(), two);
        // Adjacent turns with one speaker, or none, come back as one turn.
        let same = vec![
            turn(None, 0, 1_000, "One."),
            turn(None, 1_000, 2_000, "Two."),
        ];
        assert_eq!(parse(&write(&same)).unwrap().turns().len(), 1);
    }

    #[test]
    fn a_malformed_timing_line_does_not_take_the_next_cue_with_it() {
        let read = parse(
            "1\n00:00:01,000 --> 00:61:00,000\nBad.\n\
             2\n00:00:02,000 --> 00:00:03,000\nGood.\n",
        )
        .unwrap();
        assert_eq!(words(&read), vec![(None, 2_000, 3_000, "Good.")]);
        assert_eq!(read.skipped_blocks, 1);
    }

    #[test]
    fn cues_that_have_no_words_are_told_apart_from_no_cues() {
        assert_eq!(
            parse("1\n00:00:01,000 --> 00:00:02,000\n<i></i>\n"),
            Err(SrtError::NoWords)
        );
        assert_eq!(
            parse("1\n00:00:01,000 --> 00:00:02,000\n"),
            Err(SrtError::NoWords)
        );
        assert_eq!(parse("words only\n"), Err(SrtError::NoCues));
    }
}
