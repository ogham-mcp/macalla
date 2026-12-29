// SPDX-License-Identifier: MIT
//! What a person types into the library's search field, as a typed query.
//!
//! Pure text in, a [`MeetingQuery`] out: no store, no clock. The store that
//! runs it is `macalla-session`'s; the shared matching rules live in
//! [`MeetingMatch::field`] and [`MeetingMatch::speaker`], so every store reads
//! them the same way.
//!
//! Syntax: free words and `"quoted phrases"` must all be found (any case);
//! `speaker:NAME` and `with:NAME` (a speaker other than the person, who is
//! "You"), `folder:NAME` (the whole name), `before:YYYY-MM-DD`, `after:YYYY-MM-DD`, `longer:MINUTES` and
//! `shorter:MINUTES` narrow them. A value may be quoted: `speaker:"Ann Lee"`.
//! A token that is not a filter this module knows, or whose value is not
//! valid (a date that is not a date, minutes that are not a whole number, no
//! value at all), is an ordinary word.

use crate::meeting_summary::PartLists;
use crate::meetings::{Listing, Meeting, YOU_SPEAKER};

/// A parsed search. The default one has no condition and matches everything.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MeetingQuery {
    /// Lower-cased. Each must appear in the title, summary, notes,
    /// transcript or a speaker name; a phrase is one entry.
    pub words: Vec<String>,
    /// Lower-cased. Each must be inside the name of some speaker.
    pub speakers: Vec<String>,
    /// As `speakers`, but the person's own speaker does not count.
    pub with: Vec<String>,
    /// Days since 1970-01-01 (a calendar date, not an instant). Meetings
    /// that started on a day before this one.
    pub before: Option<i64>,
    /// Meetings that started on or after this day.
    pub after: Option<i64>,
    /// Meetings that ran for more than this many minutes.
    pub longer: Option<u64>,
    /// Meetings that ran for fewer than this many minutes.
    pub shorter: Option<u64>,
    /// Lower-cased. Meetings kept in the folder of exactly this name, in any
    /// case. A second `folder:` replaces the first: a meeting has one.
    pub folder: Option<String>,
}

impl MeetingQuery {
    /// Whether nothing was asked: every meeting matches.
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// Whether the conditions that need only a listing hold: the folder, the
    /// day and the length. A store checks these first, before it reads any words.
    ///
    /// `utc_offset_minutes` is the person's offset when they search, applied
    /// to every meeting: one recorded under another offset (daylight saving,
    /// travel) and within about an hour of midnight can fall on the other
    /// side of a `before:` or `after:` day. Length is compared as the library
    /// row shows it: whole minutes, rounded, at least one.
    pub fn matches_listing(&self, listing: &Listing, utc_offset_minutes: i32) -> bool {
        if let Some(want) = &self.folder {
            let kept = listing.folder.as_deref();
            if !kept.is_some_and(|f| f.to_lowercase() == *want) {
                return false;
            }
        }
        let day = day_of(listing.started_ms, utc_offset_minutes);
        if self.before.is_some_and(|d| day >= d) || self.after.is_some_and(|d| day < d) {
            return false;
        }
        if self.longer.is_none() && self.shorter.is_none() {
            return true;
        }
        // A meeting still going has no length yet.
        let Some(ended) = listing.ended_ms else {
            return false;
        };
        let ms = ended.saturating_sub(listing.started_ms);
        let minutes = (ms.saturating_add(30_000) / 60_000).max(1);
        self.longer.is_none_or(|m| minutes > m) && self.shorter.is_none_or(|m| minutes < m)
    }

    /// Start reading a meeting's words against this query. Feed it each field
    /// of the meeting; see [`MeetingMatch`].
    pub fn matcher(&self) -> MeetingMatch<'_> {
        MeetingMatch {
            query: self,
            words: vec![false; self.words.len()],
            speakers: vec![false; self.speakers.len()],
            with: vec![false; self.with.len()],
        }
    }

    /// Whether the words and speakers hold for a whole meeting already read
    /// into memory. The reference for the tests: a store streams rows through
    /// [`MeetingMatch`] instead.
    pub fn matches_words(&self, meeting: &Meeting) -> bool {
        let mut m = self.matcher();
        m.field(&meeting.title);
        m.field(&meeting.notes);
        for name in speaker_names(meeting) {
            m.speaker(name);
        }
        for turn in &meeting.turns {
            m.field(&turn.text);
        }
        for part in meeting.summary.iter().flatten() {
            if let Some(lists) = &part.lists {
                summary_text(lists, &mut |t| m.field(t));
            }
        }
        m.matched()
    }
}

/// A query being read against one meeting, a field at a time, so a store can
/// stream rows through it without building the meeting. Each field is looked
/// at on its own, so a phrase can never run from one field into the next.
/// Matching lower-cases (Unicode lower-casing, not full case folding): `ÉLODIE`
/// finds `élodie`, and `e` does not find `é`.
#[derive(Debug, Clone)]
pub struct MeetingMatch<'q> {
    query: &'q MeetingQuery,
    words: Vec<bool>,
    speakers: Vec<bool>,
    with: Vec<bool>,
}

impl MeetingMatch<'_> {
    /// Look for the words still missing in `text`.
    pub fn field(&mut self, text: &str) {
        for (found, word) in self.words.iter_mut().zip(&self.query.words) {
            if !*found && contains_lower(text, word) {
                *found = true;
            }
        }
    }

    /// A speaker's name: a field, and a candidate for `speaker:` and `with:`.
    pub fn speaker(&mut self, name: &str) {
        self.field(name);
        for (found, want) in self.speakers.iter_mut().zip(&self.query.speakers) {
            if !*found && contains_lower(name, want) {
                *found = true;
            }
        }
        if name == YOU_SPEAKER {
            return;
        }
        for (found, want) in self.with.iter_mut().zip(&self.query.with) {
            if !*found && contains_lower(name, want) {
                *found = true;
            }
        }
    }

    /// Every word has been found, so no later field need be read for words.
    pub fn words_found(&self) -> bool {
        self.words.iter().all(|f| *f)
    }

    /// Whether every word, `speaker:` and `with:` condition has been met by
    /// what was fed so far.
    pub fn matched(&self) -> bool {
        self.words_found() && self.speakers.iter().all(|f| *f) && self.with.iter().all(|f| *f)
    }
}

/// Whether `text` holds `needle`, ignoring case. `needle` need not be
/// lower-case: the slow path lower-cases it too.
/// Plain ASCII text is compared in place with no copy.
fn contains_lower(text: &str, needle: &str) -> bool {
    if needle.is_empty() {
        return true;
    }
    if text.is_ascii() && needle.is_ascii() {
        let (t, n) = (text.as_bytes(), needle.as_bytes());
        return t.windows(n.len()).any(|w| w.eq_ignore_ascii_case(n));
    }
    text.to_lowercase().contains(&needle.to_lowercase())
}

/// Every speaker a meeting has, each once: those in the speaker column and
/// the names the person gave voices. A voice with no name has only a number,
/// which the app words, so it cannot be searched for.
fn speaker_names(meeting: &Meeting) -> Vec<&str> {
    let mut names: Vec<&str> = Vec::new();
    let spoken = meeting.turns.iter().filter_map(|t| t.speaker.as_deref());
    for name in spoken.chain(meeting.voice_names.values().map(String::as_str)) {
        if !names.contains(&name) {
            names.push(name);
        }
    }
    names
}

/// The summary's own words: points, decisions, action items and their owners.
pub fn summary_text(lists: &PartLists, field: &mut dyn FnMut(&str)) {
    for p in lists.key_points.iter().chain(&lists.decisions) {
        field(&p.text);
    }
    for item in &lists.action_items {
        field(&item.text);
        if let Some(owner) = &item.owner {
            field(owner);
        }
    }
}

/// Days since 1970-01-01 of the calendar date `ms` falls on for someone
/// `utc_offset_minutes` east of UTC.
pub fn day_of(ms: u64, utc_offset_minutes: i32) -> i64 {
    let minutes = (ms / 60_000) as i64 + i64::from(utc_offset_minutes);
    minutes.div_euclid(1440)
}

/// Days since 1970-01-01 of a `YYYY-MM-DD` date, or `None` when it is not a
/// real one (Hinnant's days-from-civil).
fn parse_day(text: &str) -> Option<i64> {
    let mut parts = text.split('-');
    let (y, m, d) = (parts.next()?, parts.next()?, parts.next()?);
    if parts.next().is_some() || y.len() != 4 || m.len() != 2 || d.len() != 2 {
        return None;
    }
    let (y, m, d): (i64, i64, i64) = (y.parse().ok()?, m.parse().ok()?, d.parse().ok()?);
    let leap = (y % 4 == 0 && y % 100 != 0) || y % 400 == 0;
    let in_month = match m {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if leap => 29,
        2 => 28,
        _ => return None,
    };
    if !(1..=in_month).contains(&d) {
        return None;
    }
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    Some(era * 146_097 + doe - 719_468)
}

/// Split into tokens on whitespace, keeping `"..."` together (also after
/// `key:`). The quotes are dropped; an unclosed one runs to the end.
fn tokens(text: &str) -> Vec<(Option<String>, String)> {
    let mut out = Vec::new();
    let mut chars = text.chars().peekable();
    loop {
        while chars.next_if(|c| c.is_whitespace()).is_some() {}
        if chars.peek().is_none() {
            return out;
        }
        let mut word = String::new();
        let mut key: Option<String> = None;
        let mut quoted = false;
        while let Some(&c) = chars.peek() {
            if c.is_whitespace() {
                break;
            }
            chars.next();
            if c == '"' {
                quoted = true;
                for q in chars.by_ref() {
                    if q == '"' {
                        break;
                    }
                    word.push(q);
                }
            } else if c == ':' && key.is_none() && !quoted && !word.is_empty() {
                key = Some(std::mem::take(&mut word));
            } else {
                word.push(c);
            }
        }
        out.push((key, word));
    }
}

impl MeetingQuery {
    /// Read a query from what was typed. Never fails: what is not understood
    /// is a word.
    pub fn parse(text: &str) -> Self {
        let mut query = Self::default();
        for (key, value) in tokens(text) {
            let lower = value.trim().to_lowercase();
            let filter = key.as_deref().map(str::to_lowercase);
            let used = match (filter.as_deref(), &lower) {
                (Some("speaker"), v) if !v.is_empty() => {
                    query.speakers.push(v.clone());
                    true
                }
                (Some("with"), v) if !v.is_empty() => {
                    query.with.push(v.clone());
                    true
                }
                // Read the way a folder's name is kept: one line, single spaces.
                (Some("folder"), v) => crate::meetings::folder_name(Some(v))
                    .map(|name| query.folder = Some(name))
                    .is_some(),
                (Some("before"), v) => parse_day(v).map(|d| query.before = Some(d)).is_some(),
                (Some("after"), v) => parse_day(v).map(|d| query.after = Some(d)).is_some(),
                (Some("longer"), v) => v.parse().map(|m| query.longer = Some(m)).is_ok(),
                (Some("shorter"), v) => v.parse().map(|m| query.shorter = Some(m)).is_ok(),
                _ => false,
            };
            if used {
                continue;
            }
            // Not a filter: the whole token, as typed, is a word.
            let whole = match &key {
                Some(k) => format!("{k}:{value}").to_lowercase(),
                None => lower,
            };
            let whole = whole.trim();
            if !whole.is_empty() {
                query.words.push(whole.to_string());
            }
        }
        query
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::meetings::Origin;
    use crate::vtt::Turn;

    fn words(q: &str) -> Vec<String> {
        MeetingQuery::parse(q).words
    }

    #[test]
    fn words_are_lowercased_and_split_on_spaces() {
        assert_eq!(words("  Budget   REVIEW "), ["budget", "review"]);
        assert!(MeetingQuery::parse("   ").is_empty());
    }

    #[test]
    fn a_quoted_phrase_is_one_word() {
        assert_eq!(words(r#"plan "Q3 Budget" ok"#), ["plan", "q3 budget", "ok"]);
        assert_eq!(words(r#""unclosed phrase"#), ["unclosed phrase"]);
    }

    #[test]
    fn speaker_and_with_take_a_name_and_a_quoted_name() {
        let q = MeetingQuery::parse(r#"speaker:Ann with:"Bob Lee" with:carol"#);
        assert_eq!(q.speakers, ["ann"]);
        assert_eq!(q.with, ["bob lee", "carol"]);
        assert!(q.words.is_empty());
    }

    #[test]
    fn dates_are_days_and_a_bad_date_is_a_word() {
        let q = MeetingQuery::parse("before:2026-12-16 after:1970-01-02");
        assert_eq!(q.before, Some(parse_day("2026-12-16").unwrap()));
        assert_eq!(q.after, Some(1));
        assert_eq!(parse_day("1970-01-01"), Some(0));
        assert_eq!(parse_day("2024-02-29"), Some(19_782));
        for bad in [
            "2026-13-01",
            "2026-02-30",
            "2025-02-29",
            "12-16",
            "2026-1-1",
            "soon",
        ] {
            let q = MeetingQuery::parse(&format!("before:{bad}"));
            assert_eq!(q.before, None, "{bad}");
            assert_eq!(q.words, [format!("before:{bad}")]);
        }
    }

    #[test]
    fn longer_and_shorter_take_whole_minutes_and_anything_else_is_a_word() {
        let q = MeetingQuery::parse("longer:30 shorter:90");
        assert_eq!((q.longer, q.shorter), (Some(30), Some(90)));
        let q = MeetingQuery::parse("longer:abc shorter:-5 longer:");
        assert_eq!((q.longer, q.shorter), (None, None));
        assert_eq!(q.words, ["longer:abc", "shorter:-5", "longer:"]);
    }

    #[test]
    fn an_unknown_filter_or_an_empty_value_is_a_plain_word() {
        assert_eq!(
            words("foo:bar speaker: Ratio:3:1"),
            ["foo:bar", "speaker:", "ratio:3:1"]
        );
    }

    #[test]
    fn folder_takes_a_name_and_a_quoted_name_and_an_empty_one_is_a_word() {
        assert_eq!(
            MeetingQuery::parse("folder:Clients").folder.as_deref(),
            Some("clients")
        );
        let q = MeetingQuery::parse(r#"FOLDER:"Team A" plan"#);
        assert_eq!(q.folder.as_deref(), Some("team a"));
        assert_eq!(q.words, ["plan"]);
        let q = MeetingQuery::parse("folder:");
        assert_eq!(q.folder, None);
        assert_eq!(q.words, ["folder:"]);
    }

    #[test]
    fn a_second_folder_filter_replaces_the_first() {
        let q = MeetingQuery::parse("folder:a folder:b");
        assert_eq!(q.folder.as_deref(), Some("b"));
        assert!(q.words.is_empty());
    }

    #[test]
    fn folder_matches_the_whole_name_in_any_case_and_not_part_of_it() {
        let mut l = listing(0, None);
        let m = |l: &Listing, q: &str| MeetingQuery::parse(q).matches_listing(l, 0);
        assert!(!m(&l, "folder:clients"), "no folder");
        l.folder = Some("Clients".into());
        assert!(m(&l, "folder:CLIENTS") && m(&l, "folder:clients"));
        assert!(!m(&l, "folder:client") && !m(&l, "folder:lients"));
        l.folder = Some("Élodie Team".into());
        assert!(m(&l, r#"folder:"élodie team""#) && m(&l, r#"folder:"ÉLODIE TEAM""#));
        // A folder is kept with single spaces, so a search for it is read the same way.
        assert!(m(&l, r#"folder:"élodie   team""#) && m(&l, r#"folder:" élodie team ""#));
    }

    #[test]
    fn filters_are_not_case_sensitive_in_their_name() {
        assert_eq!(MeetingQuery::parse("Speaker:Ann").speakers, ["ann"]);
    }

    fn listing(started_ms: u64, ended_ms: Option<u64>) -> Listing {
        Listing {
            id: 1,
            started_ms,
            ended_ms,
            title: String::new(),
            origin: Origin::Live,
            folder: None,
            people: vec![],
            has_summary: false,
            cut_short: false,
            voices_lost: None,
        }
    }

    fn meeting(title: &str, notes: &str, turns: &[(&str, &str)]) -> Meeting {
        Meeting {
            id: 1,
            started_ms: 0,
            ended_ms: None,
            title: title.into(),
            origin: Origin::Live,
            folder: None,
            turns: turns
                .iter()
                .map(|(s, t)| Turn {
                    speaker: Some((*s).into()),
                    start_ms: 0,
                    end_ms: 0,
                    text: (*t).into(),
                })
                .collect(),
            voices: vec![],
            voice_names: Default::default(),
            notes: notes.into(),
            summary: None,
            cut_short: false,
            voices_lost: None,
        }
    }

    #[test]
    fn day_and_length_filters_read_the_listing_in_the_persons_time() {
        let day = 86_400_000;
        // 2026-12-16 23:30 UTC is already the 17th at UTC+1.
        let started = parse_day("2026-12-16").unwrap() as u64 * day + 23 * 3_600_000 + 1_800_000;
        let l = listing(started, Some(started + 31 * 60_000));
        let m = |q: &str, off| MeetingQuery::parse(q).matches_listing(&l, off);
        assert!(m("after:2026-12-16", 0));
        assert!(!m("after:2026-12-17", 0));
        assert!(m("after:2026-12-17", 60));
        assert!(!m("before:2026-12-16", 0));
        assert!(m("before:2026-12-17", 0));
        assert!(!m("before:2026-12-17", 60));
        assert!(m("longer:30", 0) && !m("longer:31", 0));
        assert!(m("shorter:32", 0) && !m("shorter:31", 0));
        // No end yet: no length.
        let going = listing(started, None);
        assert!(!MeetingQuery::parse("longer:1").matches_listing(&going, 0));
        assert!(MeetingQuery::parse("after:2026-01-01").matches_listing(&going, 0));
    }

    #[test]
    fn words_must_all_be_found_in_any_field_in_any_case() {
        let m = meeting("Budget", "ship friday", &[("Ann", "the Roadmap is late")]);
        let q = |s: &str| MeetingQuery::parse(s).matches_words(&m);
        assert!(q("budget friday roadmap ann"));
        assert!(!q("budget missing"));
        assert!(q(r#""roadmap is late""#));
    }

    #[test]
    fn a_phrase_cannot_run_from_one_field_into_the_next() {
        // The title ends where the notes begin: joined, "budget review" would
        // read as a phrase.
        let m = meeting("Budget", "review now", &[]);
        let q = |s: &str| MeetingQuery::parse(s).matches_words(&m);
        assert!(q(r#""review now""#));
        assert!(!q(r#""budget review""#));
        assert!(q("budget review"), "as separate words they are found");
        let m = meeting("", "", &[("Ann", "first line"), ("Bob", "second line")]);
        assert!(!MeetingQuery::parse(r#""line second""#).matches_words(&m));
        assert!(!MeetingQuery::parse(r#""first line second""#).matches_words(&m));
    }

    #[test]
    fn length_is_the_rounded_whole_minutes_the_row_shows() {
        let at = |ms: u64| listing(0, Some(ms));
        let l = |q: &str, ms: u64| MeetingQuery::parse(q).matches_listing(&at(ms), 0);
        let (m30_20, m29_40) = (30 * 60_000 + 20_000, 29 * 60_000 + 40_000);
        // Both show as 30 min.
        for ms in [m30_20, m29_40] {
            assert!(!l("longer:30", ms) && l("longer:29", ms), "{ms}");
            assert!(!l("shorter:30", ms) && l("shorter:31", ms), "{ms}");
        }
        // Under half a minute shows as 1 min, never 0.
        assert!(l("shorter:2", 10_000) && !l("shorter:1", 10_000));
    }

    #[test]
    fn matching_lowercases_and_does_not_fold_accents() {
        let m = meeting("", "", &[("Élodie", "Straße café")]);
        let q = |s: &str| MeetingQuery::parse(s).matches_words(&m);
        assert!(q("ÉLODIE") && q("speaker:ÉLODIE") && q("élodie") && q("CAFÉ"));
        assert!(!q("elodie") && !q("cafe"), "no accent-insensitive search");
        assert!(!q("strasse"), "no full case folding");
    }

    #[test]
    fn with_leaves_out_the_person_and_speaker_does_not() {
        let m = meeting("", "", &[("You", "hi"), ("Ann Lee", "hello")]);
        let q = |s: &str| MeetingQuery::parse(s).matches_words(&m);
        assert!(q("speaker:you") && q("speaker:ann") && q("with:lee"));
        assert!(!q("with:you") && !q("speaker:bob"));
    }
}
