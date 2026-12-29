// SPDX-License-Identifier: MIT
//! A meeting as one Markdown file: YAML frontmatter, then the body
//! [`crate::markdown::write`] gives. Pure text in and out, with no I/O; the
//! session crate finds, names and writes the file.
//!
//! The meetings database stays the one source of truth and the file is a
//! copy of it. Macalla owns seven frontmatter keys ([`OWNED`]) and the whole
//! body: each save replaces them. Any other property the person adds, to use
//! the file in a notes app for instance, is theirs: [`merge`] keeps those
//! lines byte for byte, in their place, and replaces the rest.
//!
//! No YAML library is used, on purpose. Macalla writes a small, fixed shape,
//! and reads back only what it needs: a line that starts a property (a key at
//! column 0), the lines that continue it (indented, a `- ` item, a comment or
//! a blank line), and the closing fence. Anything it cannot read that way,
//! including a file with no frontmatter, makes [`merge`] answer
//! [`Merged::NotMacalla`] and the caller leaves the file alone.
//!
//! Every string value is written as a YAML double-quoted scalar on one line,
//! with `"`, `\`, newlines and other control characters escaped, so a title
//! like `a: b`, `---` or one that holds a newline cannot change the shape of
//! the frontmatter. The headings in the body come from the app's own
//! [`markdown::Words`]; this module returns no sentences.

use crate::markdown;

/// The frontmatter keys Macalla writes and replaces on every save.
pub const OWNED: [&str; 7] = [
    "macalla-id",
    "macalla-library",
    "title",
    "date",
    "length",
    "people",
    "folder",
];

const ID_KEY: &str = "macalla-id";
const LIBRARY_KEY: &str = "macalla-library";
const BOM: char = '\u{feff}';

/// A meeting to write as a file.
pub struct MeetingFile<'a> {
    /// The meeting's id in the library: the stable key a later save finds
    /// the file by, whatever the person renames or moves it to.
    pub id: i64,
    /// Which library `id` is from: a meeting's number alone repeats after a
    /// reset or a reinstall, and between two computers sharing a folder, so
    /// a file is this meeting's only when both match.
    pub library: &'a str,
    pub title: &'a str,
    pub started_ms: u64,
    /// `None` leaves out `length`.
    pub ended_ms: Option<u64>,
    /// The person's offset from UTC in minutes, east positive, for `date`.
    pub utc_offset_minutes: i32,
    /// Who spoke, as the meeting's page shows them.
    pub people: &'a [String],
    pub folder: Option<&'a str>,
    /// The body: the summary with its quotes, My notes, and the transcript.
    pub body: &'a markdown::Document,
    /// Whether the body includes the transcript.
    pub include_transcript: bool,
}

/// What [`merge`] makes of a file already on disk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Merged {
    /// The file's new text.
    Text(String),
    /// The file has no frontmatter this module can read, or is another
    /// meeting's: it is not ours, so it must not be written over.
    NotMacalla,
}

/// `file` as the text of a new Markdown file.
pub fn render(file: &MeetingFile<'_>, words: &markdown::Words<'_>) -> String {
    let mut out = String::from("---\n");
    out.push_str(&format!("{ID_KEY}: {}\n", file.id));
    out.push_str(&format!("{LIBRARY_KEY}: {}\n", quote(file.library)));
    out.push_str(&format!("title: {}\n", quote(file.title)));
    out.push_str(&format!(
        "date: {}\n",
        quote(&iso_date(file.started_ms, file.utc_offset_minutes))
    ));
    if let Some(ended) = file.ended_ms {
        out.push_str(&format!(
            "length: {}\n",
            ended.saturating_sub(file.started_ms) / 60_000
        ));
    }
    if file.people.is_empty() {
        out.push_str("people: []\n");
    } else {
        out.push_str("people:\n");
        for person in file.people {
            out.push_str(&format!("  - {}\n", quote(person)));
        }
    }
    if let Some(folder) = file.folder {
        out.push_str(&format!("folder: {}\n", quote(folder)));
    }
    out.push_str("---\n\n");
    out.push_str(&if file.include_transcript {
        markdown::write(file.body, words)
    } else {
        markdown::write_without_transcript(file.body, words)
    });
    out
}

/// `existing`, a file already on disk, brought up to date with `rendered`,
/// the new rendering of the same meeting: Macalla's own keys and the whole
/// body come from `rendered`; every other property stays exactly as it is,
/// where it is. A key `rendered` has that `existing` lacks goes after the
/// last property; one `rendered` no longer has (a folder taken away) goes.
pub fn merge(existing: &str, rendered: &str) -> Merged {
    // A byte order mark belongs to the file, not to its first line.
    let (bom, existing) = match existing.strip_prefix(BOM) {
        Some(rest) => (&existing[..BOM.len_utf8()], rest),
        None => ("", existing),
    };
    let rendered = rendered.strip_prefix(BOM).unwrap_or(rendered);
    let (Some(old), Some(new)) = (parse(existing), parse(rendered)) else {
        return Merged::NotMacalla;
    };
    let (Some(old_close), Some(new_close)) = (old.close, new.close) else {
        return Merged::NotMacalla;
    };
    let same = |key: &str| {
        let (a, b) = (old.value(existing, key), new.value(rendered, key));
        a.is_some() && a == b
    };
    if !same(ID_KEY) || !same(LIBRARY_KEY) || old.id(existing).is_none() {
        return Merged::NotMacalla;
    }
    // A file written with CRLF stays CRLF: what Macalla adds follows it.
    let crlf = existing.starts_with("---\r\n");
    let ours = |text: &str| {
        if crlf {
            text.replace("\r\n", "\n").replace('\n', "\r\n")
        } else {
            text.to_string()
        }
    };
    let mut out = String::from(bom);
    out.push_str(&existing[..existing.find('\n').map_or(0, |at| at + 1)]);
    let mut written: Vec<&str> = Vec::new();
    for entry in &old.entries {
        if OWNED.contains(&entry.key) {
            if let Some(fresh) = new.entries.iter().find(|e| e.key == entry.key) {
                out.push_str(&ours(&rendered[fresh.start..fresh.end]));
                written.push(entry.key);
            }
        } else {
            out.push_str(&existing[entry.start..entry.end]);
        }
    }
    for fresh in &new.entries {
        if !fresh.key.is_empty() && !written.contains(&fresh.key) {
            out.push_str(&ours(&rendered[fresh.start..fresh.end]));
        }
    }
    out.push_str(&existing[old_close.0..old_close.1]);
    out.push_str(&ours(&rendered[new_close.1..]));
    Merged::Text(out)
}

/// Who a file says it is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Identity {
    /// `None` for a file with no `macalla-library` line.
    pub library: Option<String>,
    pub id: i64,
}

/// What the head of a file says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeadScan {
    /// The `macalla-id` (and `macalla-library`) lines, when the head has a
    /// complete `macalla-id` line before the frontmatter closes.
    pub identity: Option<Identity>,
    /// The head opens frontmatter that it has not seen close: a longer head
    /// may still hold the id.
    pub open: bool,
}

/// What the head of a file, the start of its text that may end anywhere,
/// says about whose it is. Looser than [`merge`] on purpose: it looks at
/// column-0 lines only, so a file whose properties cannot be read as a whole
/// is still known as this meeting's, and is then left alone and reported
/// rather than copied again. A leading byte order mark is allowed.
pub fn scan_head(head: &str) -> HeadScan {
    let head = head.strip_prefix(BOM).unwrap_or(head);
    let mut lines = head.split_inclusive('\n');
    let opens = lines.next().is_some_and(|first| {
        first.ends_with('\n') && first.trim_end_matches(['\r', '\n']) == "---"
    });
    if !opens {
        return HeadScan {
            identity: None,
            open: false,
        };
    }
    let (mut id, mut library, mut open) = (None, None, true);
    for line in lines {
        // A line cut short may have lost the end of its value.
        if !line.ends_with('\n') {
            break;
        }
        let content = line.trim_end_matches(['\r', '\n']);
        if content == "---" {
            open = false;
            break;
        }
        let value = |key: &str| {
            let rest = content.strip_prefix(key)?.strip_prefix(':')?.trim();
            Some(
                rest.strip_prefix('"')
                    .and_then(|v| v.strip_suffix('"'))
                    .unwrap_or(rest)
                    .to_string(),
            )
        };
        if id.is_none() {
            id = value(ID_KEY).and_then(|v| v.parse::<i64>().ok());
        }
        if library.is_none() {
            library = value(LIBRARY_KEY);
        }
    }
    HeadScan {
        identity: id.map(|id| Identity { library, id }),
        open,
    }
}

/// One property as written: its key line and the lines that go with it.
struct Entry<'a> {
    /// `""` for lines before the first key (comments, blank lines).
    key: &'a str,
    start: usize,
    end: usize,
}

struct Parsed<'a> {
    entries: Vec<Entry<'a>>,
    /// The closing `---` line, with its line ending, as byte offsets; `None`
    /// when the text ends before it.
    close: Option<(usize, usize)>,
}

impl Parsed<'_> {
    /// The value on the first line of property `key`, without its quotes.
    fn value<'t>(&self, text: &'t str, key: &str) -> Option<&'t str> {
        let entry = self.entries.iter().find(|e| e.key == key)?;
        let line = text[entry.start..entry.end].lines().next()?;
        let value = line.split_once(':')?.1.trim();
        Some(
            value
                .strip_prefix('"')
                .and_then(|v| v.strip_suffix('"'))
                .unwrap_or(value),
        )
    }

    fn id(&self, text: &str) -> Option<i64> {
        self.value(text, ID_KEY)?.parse().ok()
    }
}

enum Line<'a> {
    Key(&'a str),
    Continues,
    Unreadable,
}

fn classify(line: &str) -> Line<'_> {
    if line.trim().is_empty()
        || line.starts_with([' ', '\t', '#'])
        || line == "-"
        || line.starts_with("- ")
    {
        return Line::Continues;
    }
    // A quoted key may hold a colon.
    let search_from = match line.chars().next() {
        Some(q @ ('"' | '\'')) => match line[1..].find(q) {
            Some(end) => end + 2,
            None => return Line::Unreadable,
        },
        _ => 0,
    };
    let mut from = search_from;
    while let Some(at) = line[from..].find(':') {
        let colon = from + at;
        let after = &line[colon + 1..];
        if after.is_empty() || after.starts_with([' ', '\t']) {
            let key = line[..colon].trim_end();
            return if key.is_empty() {
                Line::Unreadable
            } else {
                Line::Key(key)
            };
        }
        from = colon + 1;
    }
    Line::Unreadable
}

/// Split frontmatter into properties. `None` when the text does not open
/// with a `---` line, or holds a line that is no property or part of one.
fn parse(text: &str) -> Option<Parsed<'_>> {
    let mut lines = text.split_inclusive('\n');
    let first = lines.next()?;
    if first.trim_end_matches(['\r', '\n']) != "---" {
        return None;
    }
    let mut pos = first.len();
    let mut entries: Vec<Entry<'_>> = Vec::new();
    for line in lines {
        let content = line.trim_end_matches(['\r', '\n']);
        if content == "---" {
            return Some(Parsed {
                entries,
                close: Some((pos, pos + line.len())),
            });
        }
        match classify(content) {
            Line::Key(key) => entries.push(Entry {
                key,
                start: pos,
                end: pos + line.len(),
            }),
            // Blank and comment lines at column 0 are the person's own,
            // wherever they sit: they never belong to the property above,
            // which a save may replace.
            Line::Continues if content.is_empty() || content.starts_with('#') => {
                match entries.last_mut() {
                    Some(last) if last.key.is_empty() => last.end = pos + line.len(),
                    _ => entries.push(Entry {
                        key: "",
                        start: pos,
                        end: pos + line.len(),
                    }),
                }
            }
            Line::Continues => match entries.last_mut() {
                Some(last) => last.end = pos + line.len(),
                None => entries.push(Entry {
                    key: "",
                    start: pos,
                    end: pos + line.len(),
                }),
            },
            // A head cut short can end inside a line.
            Line::Unreadable if !line.ends_with('\n') => break,
            Line::Unreadable => return None,
        }
        pos += line.len();
    }
    Some(Parsed {
        entries,
        close: None,
    })
}

/// `value` as a YAML double-quoted scalar on one line.
fn quote(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 2);
    out.push('"');
    for c in value.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            // Other control characters, and the line and paragraph
            // separators YAML reads as line breaks.
            c if c.is_control()
                || matches!(c, '\u{2028}' | '\u{2029}' | '\u{fffe}' | '\u{ffff}') =>
            {
                out.push_str(&format!("\\u{:04X}", c as u32));
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// A year, month and day from days since 1970-01-01 (the proleptic
/// Gregorian calendar).
fn civil(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (yoe + era * 400 + i64::from(m <= 2), m, d)
}

/// The local seconds since 1970-01-01 00:00 and the day they fall on.
fn local(ms: u64, utc_offset_minutes: i32) -> (i64, (i64, u32, u32)) {
    let secs =
        i64::try_from(ms / 1000).unwrap_or(i64::MAX / 2) + i64::from(utc_offset_minutes) * 60;
    (secs, civil(secs.div_euclid(86_400)))
}

/// The day a meeting started, `YYYY-MM-DD`, in the person's offset.
pub fn day(ms: u64, utc_offset_minutes: i32) -> String {
    let (_, (y, m, d)) = local(ms, utc_offset_minutes);
    format!("{y:04}-{m:02}-{d:02}")
}

/// The moment a meeting started as ISO 8601 with its offset, like
/// `2026-12-17T15:30:00+01:00`.
pub fn iso_date(ms: u64, utc_offset_minutes: i32) -> String {
    let (secs, (y, m, d)) = local(ms, utc_offset_minutes);
    let of_day = secs.rem_euclid(86_400);
    let sign = if utc_offset_minutes < 0 { '-' } else { '+' };
    let off = utc_offset_minutes.unsigned_abs();
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}{sign}{:02}:{:02}",
        of_day / 3600,
        of_day % 3600 / 60,
        of_day % 60,
        off / 60,
        off % 60
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const WORDS: markdown::Words<'static> = markdown::Words {
        key_points: "Key points",
        decisions: "Decisions",
        action_items: "Action items",
        notes: "My notes",
        transcript: "Transcript",
        summary_out_of_date: "Out of date.",
    };

    fn doc(title: &str) -> markdown::Document {
        markdown::Document {
            title: title.to_string(),
            notes: "Ask about the budget".to_string(),
            turns: vec![markdown::DocTurn {
                speaker: Some("Ann".to_string()),
                start_ms: 5_000,
                text: "Hello there.".to_string(),
            }],
            ..Default::default()
        }
    }

    fn file<'a>(
        id: i64,
        title: &'a str,
        doc: &'a markdown::Document,
        people: &'a [String],
    ) -> MeetingFile<'a> {
        MeetingFile {
            id,
            library: "lib-a",
            title,
            // 2026-12-17T14:30:00Z
            started_ms: 1_797_517_800_000,
            ended_ms: Some(1_797_517_800_000 + 45 * 60_000 + 59_000),
            utc_offset_minutes: 60,
            people,
            folder: Some("Work"),
            body: doc,
            include_transcript: true,
        }
    }

    fn people() -> Vec<String> {
        vec!["Ann".to_string(), "Bob".to_string()]
    }

    /// Decode a YAML double-quoted scalar the way a YAML reader does, for the
    /// escapes this module writes; `None` when the text is not exactly one
    /// such scalar.
    fn unquote(scalar: &str) -> Option<String> {
        let inner = scalar.strip_prefix('"')?.strip_suffix('"')?;
        let mut out = String::new();
        let mut chars = inner.chars();
        while let Some(c) = chars.next() {
            match c {
                '"' | '\n' | '\r' => return None,
                '\\' => match chars.next()? {
                    '\\' => out.push('\\'),
                    '"' => out.push('"'),
                    'n' => out.push('\n'),
                    'r' => out.push('\r'),
                    't' => out.push('\t'),
                    'x' => out.push(hex(&mut chars, 2)?),
                    'u' => out.push(hex(&mut chars, 4)?),
                    _ => return None,
                },
                c if (c as u32) < 0x20 => return None,
                c if ('\u{7f}'..='\u{9f}').contains(&c) => return None,
                '\u{2028}' | '\u{2029}' | '\u{fffe}' | '\u{ffff}' => return None,
                c => out.push(c),
            }
        }
        Some(out)
    }

    fn hex(chars: &mut std::str::Chars<'_>, n: usize) -> Option<char> {
        let digits: String = chars.take(n).collect();
        if digits.len() != n {
            return None;
        }
        char::from_u32(u32::from_str_radix(&digits, 16).ok()?)
    }

    fn value_of<'a>(text: &'a str, key: &str) -> Option<&'a str> {
        text.lines()
            .find_map(|line| line.strip_prefix(key)?.strip_prefix(": "))
    }

    #[test]
    fn a_meeting_is_written_as_frontmatter_then_the_markdown_export() {
        let d = doc("Weekly sync");
        let p = people();
        let text = render(&file(12, "Weekly sync", &d, &p), &WORDS);
        let expected_head = "---\n\
            macalla-id: 12\n\
            macalla-library: \"lib-a\"\n\
            title: \"Weekly sync\"\n\
            date: \"2026-12-17T15:30:00+01:00\"\n\
            length: 45\n\
            people:\n  - \"Ann\"\n  - \"Bob\"\n\
            folder: \"Work\"\n\
            ---\n\n";
        assert!(text.starts_with(expected_head), "{text}");
        let body = &text[expected_head.len()..];
        assert_eq!(body, markdown::write(&d, &WORDS));
    }

    #[test]
    fn no_folder_and_no_people_leave_out_the_folder_and_write_an_empty_list() {
        let d = doc("t");
        let mut f = file(1, "t", &d, &[]);
        f.folder = None;
        f.ended_ms = None;
        let text = render(&f, &WORDS);
        assert!(!text.contains("folder:"), "{text}");
        assert!(!text.contains("length:"), "{text}");
        assert!(text.contains("people: []\n"), "{text}");
    }

    #[test]
    fn without_the_transcript_the_body_stops_before_its_heading() {
        let d = doc("t");
        let p = people();
        let mut f = file(1, "t", &d, &p);
        f.include_transcript = false;
        let text = render(&f, &WORDS);
        assert!(text.contains("## My notes"), "{text}");
        assert!(!text.contains("Transcript"), "{text}");
        assert!(!text.contains("Hello there."), "{text}");
    }

    #[test]
    fn hostile_values_stay_one_valid_quoted_scalar_and_survive_a_parse() {
        let hostile = [
            "a: b",
            "---",
            "\"x\"",
            "line one\nline two",
            "back\\slash",
            "# not a comment",
            "tab\there",
            "bell\u{7}ring",
            "cr\r\nlf",
            "- dash",
            "&anchor *alias !tag",
            "|",
            ">",
            "null",
            "123",
            "",
            "  padded  ",
            "emoji \u{1F600} and \u{e9}",
            "line sep \u{2028} para sep \u{2029} next line \u{85}",
            "del\u{7f}",
            "c1 \u{80} and \u{9f}",
            "noncharacters \u{fffe} \u{ffff}",
        ];
        for title in hostile {
            let d = doc("x");
            let people = vec![title.to_string(), "Bob".to_string()];
            let mut f = file(7, title, &d, &people);
            f.folder = Some(title);
            let text = render(&f, &WORDS);
            // Exactly the frontmatter lines expected: one per key, one per person.
            let close = text
                .match_indices("\n---\n")
                .next()
                .map(|(i, _)| i)
                .unwrap();
            let head = &text[4..close];
            assert_eq!(head.lines().count(), 9, "{title:?} gave {head:?}");
            assert_eq!(
                unquote(value_of(&text, "title").unwrap()).as_deref(),
                Some(title),
                "{title:?}"
            );
            assert_eq!(
                unquote(value_of(&text, "folder").unwrap()).as_deref(),
                Some(title),
                "{title:?}"
            );
            let first = text.lines().find_map(|l| l.strip_prefix("  - ")).unwrap();
            assert_eq!(unquote(first).as_deref(), Some(title), "{title:?}");
            assert_eq!(
                scan_head(&text).identity,
                Some(Identity {
                    library: Some("lib-a".into()),
                    id: 7
                }),
                "{title:?}"
            );
            // And merging into itself changes nothing.
            assert_eq!(merge(&text, &text), Merged::Text(text.clone()), "{title:?}");
        }
    }

    /// Foreign properties of every shape a person adds: a comment, a list
    /// whose dashes sit at column 0, an indented one, a block scalar, a
    /// quoted key, and a blank line.
    const ADDED_TOP: &str = "# my own note\ntags:\n- one\n- two\n";
    const ADDED_MIDDLE: &str = "aliases:\n  - \"Sync\"\n  - 'Weekly'\nsummary: |\n  first line\n\n  second: line\n\"odd key\": yes\n";
    const ADDED_END: &str = "status: draft   \nrating: 4\n";

    fn with_added(rendered: &str) -> String {
        let after_open = rendered.strip_prefix("---\n").unwrap();
        let (id_line, rest) = after_open.split_once('\n').unwrap();
        let (lib_line, rest) = rest.split_once('\n').unwrap();
        let (title_line, rest) = rest.split_once('\n').unwrap();
        let (rest, body) = rest.split_once("---\n\n").unwrap();
        format!(
            "---\n{ADDED_TOP}{id_line}\n{lib_line}\n{title_line}\n{ADDED_MIDDLE}{rest}{ADDED_END}---\n\n{body}"
        )
    }

    fn foreign_lines(text: &str) -> String {
        let owned = [
            "macalla-id",
            "macalla-library",
            "title",
            "date",
            "length",
            "people",
            "folder",
        ];
        let mut keep = String::new();
        let mut owned_now = false;
        let close = text.match_indices("\n---\n").next().unwrap().0;
        for line in text[4..close + 1].split_inclusive('\n') {
            let column0_key = !line.starts_with([' ', '\t', '#', '-', '\n']) && line.contains(':');
            if column0_key {
                let key = line.split(':').next().unwrap();
                owned_now = owned.contains(&key);
            }
            if !owned_now || line.starts_with('#') && !column0_key {
                keep.push_str(line);
            }
        }
        keep
    }

    #[test]
    fn a_later_save_keeps_every_added_property_byte_for_byte_and_updates_the_rest() {
        let p = people();
        let d1 = doc("Weekly sync");
        let first = render(&file(12, "Weekly sync", &d1, &p), &WORDS);
        let on_disk = with_added(&first);

        let mut d2 = doc("Renamed meeting");
        d2.notes = "New notes".to_string();
        let more = vec!["Ann".to_string(), "Cleo".to_string()];
        let mut f2 = file(12, "Renamed meeting", &d2, &more);
        f2.folder = None;
        let second = render(&f2, &WORDS);

        let Merged::Text(merged) = merge(&on_disk, &second) else {
            panic!("not merged");
        };
        let expected = with_added(&second).replace("\nfolder: \"Work\"", "");
        // The expected text is the second rendering with the same additions
        // in the same places, which is what "in their place and order" means.
        assert_eq!(merged, expected);
        assert!(merged.contains("title: \"Renamed meeting\""));
        assert!(merged.contains("  - \"Cleo\""));
        assert!(!merged.contains("folder:"));
        assert!(merged.ends_with(&markdown::write(&d2, &WORDS)));
        assert!(!merged.contains("Ask about the budget"));

        // Again, with a third rendering: the additions are still the very
        // same bytes, and nothing of the first save is left.
        let d3 = doc("Third");
        let third = render(&file(12, "Third", &d3, &p), &WORDS);
        let Merged::Text(again) = merge(&merged, &third) else {
            panic!("not merged");
        };
        assert_eq!(foreign_lines(&again), foreign_lines(&on_disk));
        assert!(again.contains("title: \"Third\""));
        assert!(again.contains("folder: \"Work\""));
        for added in [ADDED_TOP, ADDED_MIDDLE, ADDED_END] {
            assert!(again.contains(added), "lost {added:?}");
        }
        assert!(again.ends_with(&markdown::write(&d3, &WORDS)));
    }

    #[test]
    fn crlf_lines_a_person_added_keep_their_endings() {
        let p = people();
        let d = doc("Weekly sync");
        let first = render(&file(3, "Weekly sync", &d, &p), &WORDS);
        let on_disk = first
            .replacen("---\n\n", "tags:\r\n- x\r\n---\r\n\r\n", 1)
            .replacen("people:", "mood: ok\r\npeople:", 1);
        let second = render(&file(3, "Weekly sync 2", &d, &p), &WORDS);
        let Merged::Text(merged) = merge(&on_disk, &second) else {
            panic!("not merged");
        };
        assert!(merged.contains("tags:\r\n- x\r\n---\r\n"), "{merged:?}");
        assert!(merged.contains("mood: ok\r\n"), "{merged:?}");
        assert!(merged.contains("title: \"Weekly sync 2\""));
    }

    #[test]
    fn a_key_macalla_now_writes_that_the_file_lacks_is_added_after_the_rest() {
        let d = doc("t");
        let p = people();
        let mut f = file(5, "t", &d, &p);
        f.folder = None;
        let first = render(&f, &WORDS);
        let on_disk = first.replacen("---\n\n", "mine: 1\n---\n\n", 1);
        let second = render(&file(5, "t", &d, &p), &WORDS);
        let Merged::Text(merged) = merge(&on_disk, &second) else {
            panic!("not merged");
        };
        assert!(
            merged.contains("mine: 1\nfolder: \"Work\"\n---\n"),
            "{merged}"
        );
    }

    #[test]
    fn a_file_that_is_not_this_meetings_is_never_merged() {
        let d = doc("t");
        let p = people();
        let rendered = render(&file(9, "t", &d, &p), &WORDS);
        let not_macalla = [
            "# just a note\n\nno frontmatter\n".to_string(),
            "".to_string(),
            "---\ntitle: x\n---\n\nbody\n".to_string(),
            // Never closed.
            "---\nmacalla-id: 9\ntitle: \"x\"\n\nbody\n".to_string(),
            // Another meeting's.
            rendered.replace("macalla-id: 9", "macalla-id: 10"),
            // A line YAML would not read as a property.
            rendered.replacen("title:", "this is not yaml\ntitle:", 1),
            // An id that is not a number.
            rendered.replace("macalla-id: 9", "macalla-id: nine"),
            // Another library's, with the same id.
            rendered.replace("lib-a", "lib-b"),
            // No library at all.
            rendered.replace("macalla-library: \"lib-a\"\n", ""),
        ];
        for existing in not_macalla {
            assert_eq!(
                merge(&existing, &rendered),
                Merged::NotMacalla,
                "{existing:?}"
            );
        }
    }

    fn ident(library: Option<&str>, id: i64) -> Option<Identity> {
        Some(Identity {
            library: library.map(str::to_string),
            id,
        })
    }

    #[test]
    fn the_identity_is_read_from_the_head_of_a_file_cut_short_or_not_well_formed() {
        let d = doc("t");
        let p = people();
        let text = render(&file(4242, "t", &d, &p), &WORDS);
        assert_eq!(scan_head(&text).identity, ident(Some("lib-a"), 4242));
        assert!(!scan_head(&text).open);
        // Cut after the id line, and in the middle of the number.
        let cut = scan_head("---\nmacalla-id: 4242\ntit");
        assert_eq!(cut.identity, ident(None, 4242));
        assert!(cut.open);
        assert_eq!(scan_head("---\nmacalla-id: 42").identity, None);
        assert_eq!(
            scan_head("---\nmacalla-id: \"7\"\n").identity,
            ident(None, 7)
        );
        assert_eq!(scan_head("macalla-id: 4\n").identity, None);
        // Lines that follow the id's own, cut anywhere, leave it alone.
        assert_eq!(
            scan_head("---\nmacalla-id: 5\n# pad\n# pa").identity,
            ident(None, 5)
        );
        assert_eq!(
            scan_head("---\ntitle: x\n---\nmacalla-id: 4\n").identity,
            None
        );
        // Lines that are no YAML do not hide the id, and a BOM is allowed.
        assert_eq!(
            scan_head("\u{feff}---\r\nnot yaml at all\r\nmacalla-id: 9\r\nmacalla-library: lib-a\r\n---\r\n")
                .identity,
            ident(Some("lib-a"), 9)
        );
    }

    #[test]
    fn the_same_id_in_another_library_is_not_this_meetings() {
        let d = doc("t");
        let p = people();
        let mine = render(&file(3, "t", &d, &p), &WORDS);
        let mut other = file(3, "t", &d, &p);
        other.library = "lib-b";
        let theirs = render(&other, &WORDS);
        assert_eq!(merge(&theirs, &mine), Merged::NotMacalla);
        assert_eq!(merge(&mine, &theirs), Merged::NotMacalla);
        assert!(matches!(merge(&mine, &mine), Merged::Text(_)));
    }

    #[test]
    fn comments_and_blank_lines_after_every_owned_key_stay_in_place() {
        let d = doc("t");
        let p = people();
        let first = render(&file(3, "t", &d, &p), &WORDS);
        let mut on_disk = String::new();
        for line in first.split_inclusive('\n') {
            on_disk.push_str(line);
            let owned_key = OWNED
                .iter()
                .any(|k| line.starts_with(&format!("{k}:")) && !line.starts_with("people:"));
            if owned_key || line.starts_with("  - \"Bob\"") {
                on_disk.push_str("# comment after\n\n");
            }
            if line == "---\n" && on_disk.len() == 4 {
                on_disk.push_str("# first of all\n");
            }
        }
        let second = render(&file(3, "renamed", &d, &p), &WORDS);
        let Merged::Text(merged) = merge(&on_disk, &second) else {
            panic!("not merged");
        };
        assert_eq!(merged.matches("# comment after\n\n").count(), 7, "{merged}");
        assert!(merged.starts_with("---\n# first of all\nmacalla-id: 3\n# comment after\n\n"));
        assert!(merged.contains("title: \"renamed\"\n# comment after\n\n"));
    }

    #[test]
    fn a_byte_order_mark_is_kept_and_a_crlf_file_is_written_in_crlf_throughout() {
        let d = doc("t");
        let p = people();
        let first = render(&file(3, "t", &d, &p), &WORDS);
        let crlf_file = format!("\u{feff}{}", first.replace('\n', "\r\n")).replacen(
            "---\r\n\r\n",
            "mood: ok\r\n---\r\n\r\n",
            1,
        );
        let second = render(&file(3, "second", &d, &p), &WORDS);
        let Merged::Text(merged) = merge(&crlf_file, &second) else {
            panic!("not merged");
        };
        assert!(merged.starts_with("\u{feff}---\r\n"));
        assert!(merged.contains("mood: ok\r\n"));
        assert!(merged.contains("title: \"second\"\r\n"));
        // No bare line feed anywhere.
        assert!(!merged.replace("\r\n", "").contains('\n'), "{merged:?}");
    }

    #[test]
    fn a_date_is_written_in_the_persons_offset() {
        assert_eq!(iso_date(0, 0), "1970-01-01T00:00:00+00:00");
        assert_eq!(iso_date(0, -330), "1969-12-31T18:30:00-05:30");
        assert_eq!(iso_date(0, 330), "1970-01-01T05:30:00+05:30");
        // 2024-02-29T23:30:00Z, a leap day, is the next day at +01:00.
        assert_eq!(iso_date(1_709_249_400_000, 0), "2024-02-29T23:30:00+00:00");
        assert_eq!(iso_date(1_709_249_400_000, 60), "2024-03-01T00:30:00+01:00");
        assert_eq!(day(1_709_249_400_000, 60), "2024-03-01");
        assert_eq!(day(1_709_249_400_000, -60), "2024-02-29");
    }
}
