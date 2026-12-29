// SPDX-License-Identifier: MIT
//! A meeting's summary, part by part, with every item's quote checked.
//!
//! The summary is three short lists: key points, decisions and action items.
//! Every item quotes the transcript, or the person's notes (see "Notes"). A long meeting does not fit in one model
//! call, so its turns are cut into parts in meeting order, each part is
//! summarised on its own, and the parts come back in that order. Nothing
//! merges parts or rewrites items afterwards: a second pass over the model's
//! own words would lose the quotes that make each item checkable.
//!
//! This is policy only. It builds the text a model is sent, asks through the
//! [`TextModel`] port for plain text or the [`ShapedModel`] port for a reply
//! shaped as the three lists, and checks every item with the same quote rule
//! ([`crate::summary::guard_summary_labelled`]). Where the
//! turns came from (a VTT file, a live meeting) and how big a part may be (a
//! provider's context limit) are the caller's.
//!
//! # Parts
//!
//! Turns are sent one per line, as `Name: words` when the speaker is known and
//! as the words alone when not, so the model can say who said what. A part
//! holds as many whole turns as fit the caller's character budget, and a turn
//! that fits is never split. A turn longer than the budget on its own is split
//! at sentence ends, and a sentence longer than the budget at the spaces
//! between words. Every piece of a split turn keeps its speaker's label and
//! the turn's times. A single word longer than the budget is sent as it is,
//! over the budget, rather than cut.
//!
//! # Reading the reply
//!
//! The three headings are found whatever their style: Markdown `#`, bold or
//! italics, a leading numbered-list marker (`1.` or `2)`), a trailing colon,
//! any case, singular or plural, and whatever words follow the heading
//! phrase ("Action Items Discussed", "Key points from the meeting") — as
//! long as the line has at most six words and does not end in sentence
//! punctuation (`.`, `!` or `?`; a trailing colon is fine). That length and
//! punctuation check keeps a sentence that happens to start with a heading
//! phrase, such as "Decisions were made to ship.", from being read as a
//! heading. A line holding a quote mark is never read as a heading either,
//! so an item line is never mistaken for one. Non-empty lines before the
//! first recognised heading are
//! counted in [`PartLists::dropped`] with [`DropCause::OutsideSections`],
//! since they belong to none of the three sections. Each section's lines go
//! to [`crate::summary::guard_summary_labelled`] against the part's words
//! without the speaker labels. A quote that starts with exactly one of the
//! part's labels and `: ` is checked without that prefix; a label anywhere
//! else in a quote is not found, and drops the item. A line with
//! no quote marks whose first word is "none", "nothing", "n/a" or "no", such
//! as "None." or "No decisions were made.", says its list is empty; it is
//! neither kept nor dropped, but counted in [`PartLists::assumed_empty`] so a
//! UI can tell an intentionally empty list from a filtered one.
//!
//! An action item may start with its owner in square brackets, as
//! [`INSTRUCTIONS`] asks. The owner is taken out of the item's text, and kept
//! only when the part confirms the name: every one of its word pieces must
//! be among a single speaker's label pieces in that part (so `[Aoife]`
//! matches the label "Aoife Byrne"). Nothing said in the speech, however
//! plainly it names someone, ever confirms an owner on its own — a full name
//! spoken but never labelling a turn, such as "Priya Shah" in a transcript
//! where nobody speaks under that label, gives no owner. This is a
//! deliberate consequence, not a gap: a live meeting where every turn is
//! labelled only "You" and "Others", or a VTT file with no names at all,
//! will have almost no action items with an owner. Otherwise the item stays
//! and the owner is dropped.
//!
//! # A shaped reply
//!
//! A model that can constrain its reply ([`ShapedModel`]) is asked for the
//! three lists as a [`Shape`], with the same [`INSTRUCTIONS`]: each item a
//! record of its text and then its quote, and an action item's owner first, a
//! choice of the part's speaker labels or [`NO_OWNER`], asked for only when
//! the part has named speakers. Each item is checked with the same rule as a
//! line of plain text, and an owner is kept only when the part confirms it, as
//! above. A reply that is not the shape asked for is an error for its part.
//!
//! A server asked for the same shape through a JSON schema
//! ([`summarise_shaped_server`]) is told the same rules with the reply
//! described as JSON, not as headed lists (`shaped_server_instructions`),
//! since under the server's grammar the two descriptions contradict each
//! other. Apple Intelligence is still told [`INSTRUCTIONS`]. A server's
//! shaped reply that is empty, is mostly whitespace, has every list empty for
//! a part with words, or cannot be read as the shape is [`Degenerate`], and
//! its part is asked again in plain text instead of failing. So is a part
//! whose shaped answer came back with no text in it at all, such as a
//! message whose content was null ([`ShapedReply::NoText`]). It is asked
//! again once: if the plain-text answer fails too, that is the part's error.
//! Every other failed shaped request is the part's error and is not asked
//! again.
//!
//! # Notes
//!
//! What the person typed in their notes goes to the model as facts, with every
//! part. [`fit_notes`] trims them and cuts them to at most
//! [`NOTES_MAX_CHARS`] characters, and never to more than half of what the
//! budget has left after the notes' heading and rules, so a small budget still
//! has room for the transcript. The cut is at
//! a word boundary, never inside a word; one word longer than the limit is cut
//! hard. When the notes were cut, [`NotesSent::shortened`] says so, on every
//! part's [`PartLists::notes`] beside the text sent. The length of the notes
//! sent, and of the heading and rules that come with them, comes out of each
//! part's budget, so a part and its notes together stay within `budget_chars`.
//! A budget too small to hold the heading and rules sends no notes. Without
//! notes nothing is taken off the budget.
//!
//! The notes follow the transcript in the same message, after a blank line
//! and the line [`NOTES_HEADING`]. They go last so the transcript is sent
//! exactly as it is without notes, byte for byte. Measured on the on-device
//! model, notes placed before the transcript make it quote the notes in place
//! of the transcript. With notes
//! the instructions gain five rules, before the last: the notes are facts and
//! not speech; every decision, date, number, owner or task in them, and every
//! flagged note, gets an item of its own; such an item quotes the note's own
//! words; a fact said in the call is quoted from the transcript, not the
//! notes; and an item from the notes has no owner. The
//! shaped quote field's description says the quote may come from the notes; the fields and their order are as measured.
//!
//! A quote is checked first against the part's words, by the rule above and
//! with nothing changed. Only a quote that fails there as too short
//! ([`DropReason::TooShort`]) or not found ([`DropReason::NotFound`]) is
//! checked again against the notes, the same way except that three words are
//! enough ([`MIN_NOTES_QUOTE_WORDS`]). A quote under four words is therefore
//! never a transcript quote, even when the transcript has it. A line is
//! dropped for the cause it has without notes. An item kept only because of the notes has
//! no [`Said`]: its `said` is `None`, and a UI marks it as from the notes.
//! No speaker's label is taken off a quote checked against the notes. An action
//! item's owner is confirmed by the part's speaker labels alone, as above, and
//! an item kept from the notes has no owner: nobody speaks in them.
//!
//! A fact is listed once in a part, notes or not: an item that quotes the same
//! run of words in the same place as another item is dropped without a word
//! when that item is in a heavier list (action items, then decisions, then key
//! points) or earlier in its own; two action items with different confirmed
//! owners are both kept (see `dedupe_across_lists`).
//!
//! With no notes, or notes of only whitespace, nothing about notes applies:
//! the instructions, the message and the shape are what they were before
//! notes existed, and so is every result except that one fact is listed once.
//!
//! # Where a quote was said
//!
//! Every item kept on the transcript carries [`Said`]: the turn its quote's
//! first word is in, and that turn's start. A quote found more than once in the
//! part is placed where it is first said; one that runs from the end of one
//! turn into the next is placed in the turn where it starts. This says where
//! the words are and nothing about whether they support the item: that is
//! for the reader, who can now look.

use crate::meeting_parts::{self, Labels};
use crate::summary::{
    check_line, check_point, check_quote, guard_summary_labelled, pieces, DropReason, DroppedPoint,
    SummaryPoint, MIN_NOTES_QUOTE_WORDS,
};
use crate::text_model::{Field, Shape, ShapedModel, ShapedReply, TextModel};
use crate::vtt::Turn;
use crate::{Error, Result};

/// What the model is asked: the instructions sent with every part.
///
/// Why each rule is there:
///
/// - Three fixed headings, so the reply can be read without guessing, and an
///   empty list said rather than filled: a model asked for decisions in a
///   part where none were made will otherwise invent one.
/// - One item per line, ending with one quote of at least four words copied
///   exactly. [`crate::summary::guard_summary_labelled`] checks each line on
///   its own and drops an item
///   whose quote is not in the part, and four words is
///   [`crate::summary::MIN_QUOTE_WORDS`].
/// - Double quotes for nothing else, because the guard reads the line's quote
///   from its quote marks.
/// - No speaker's name inside a quote, because quotes are checked against the
///   words without their `Name:` labels. A quote that starts with its line's
///   own label has that label taken off before the check; anywhere else, a
///   name drops the item.
/// - An owner only when the transcript says who, in exactly this form:
///
///   ```text
///   - [Owner] What they will do "a quote of at least four words"
///   ```
///
///   Square brackets never pair as quote marks, cannot be mistaken for the
///   `Name: words` labels the part is sent with, and an item without an owner
///   simply has no bracket. The model may still write any `[Owner]` it
///   thinks it heard; after the reply comes back, an owner is kept only when
///   it is one of that part's speakers (see the module doc), so most of what
///   the model writes here ends up dropped rather than shown.
pub const INSTRUCTIONS: &str = "\
You summarise one part of a meeting transcript. Each line of the transcript is one turn, written as 'Name: words' when the speaker is known.

Reply with exactly three headed lists, in this order:
Key points
Decisions
Action items

Rules:
- One item per line, starting with '- '.
- End every item with one quote of at least four words, copied exactly from the transcript, inside double quotes. Use double quotes for nothing else.
- Never put a speaker's name or label inside a quote.
- In Action items, name the owner only when the transcript says who will do it, in square brackets at the start of the item: - [Owner] What they will do \"a quote of at least four words\"
- If a list has nothing in it, write None. under its heading. Do not invent items.
- Write nothing else.";

/// The most characters of the person's notes one call carries.
pub const NOTES_MAX_CHARS: usize = 1_500;

/// The line that opens the notes in what a part is sent, after the
/// transcript.
pub const NOTES_HEADING: &str = "The person's own notes on this meeting:";

/// The last rule of [`INSTRUCTIONS`]. The rules about notes go before it.
const LAST_RULE: &str = "- Write nothing else.";

/// The rules added to [`INSTRUCTIONS`] for a part sent notes.
const NOTES_RULES: &str = "\
- After the transcript come the person's own notes, under the line \"The person's own notes on this meeting:\". They are facts, not speech.
- Every decision, date, number, owner or task written in the notes gets its own item in the list it fits. A flagged or starred note always gets one.
- For these items quote the note's own words, from the notes only. Quote from one place only.
- If a note's fact was also said in the call, quote the transcript, not the notes.
- Items from the notes have no owner.
";

/// The part of [`INSTRUCTIONS`]' quote rule that names the minimum, as a part
/// sent no notes is told it.
const QUOTE_MINIMUM: &str =
    "one quote of at least four words, copied exactly from the transcript, inside double quotes";

/// [`QUOTE_MINIMUM`] for a part sent notes: the notes have their own minimum.
const QUOTE_MINIMUM_WITH_NOTES: &str = "one quote of at least four words, copied exactly from the transcript, or at least three words, copied exactly from the person's notes, inside double quotes";

/// The characters the notes' own quote minimum adds to the instructions.
fn quote_minimum_extra() -> usize {
    QUOTE_MINIMUM_WITH_NOTES.chars().count() - QUOTE_MINIMUM.chars().count()
}

/// What a part is told: [`INSTRUCTIONS`], and for a part sent notes the rules
/// about them before the last rule, and the quote rule saying the notes' own
/// minimum.
fn instructions(notes: &NotesSent) -> std::borrow::Cow<'static, str> {
    if notes.text.is_empty() {
        return INSTRUCTIONS.into();
    }
    let rules = INSTRUCTIONS
        .strip_suffix(LAST_RULE)
        .expect("INSTRUCTIONS ends with its last rule");
    assert!(
        rules.contains(QUOTE_MINIMUM),
        "INSTRUCTIONS has its quote rule"
    );
    let rules = rules.replacen(QUOTE_MINIMUM, QUOTE_MINIMUM_WITH_NOTES, 1);
    format!("{rules}{NOTES_RULES}{LAST_RULE}").into()
}

/// `notes`, trimmed, cut to at most `limit` characters.
///
/// The cut is at a word boundary: the notes end at the last whole word that
/// fits, so a word is never sent in part. A single word longer than `limit`
/// has no boundary to cut at and is cut hard at `limit` characters. Characters
/// are counted as the transcript budget counts them. `shortened` says the
/// notes were cut. Notes of only whitespace are no notes.
pub fn fit_notes(notes: &str, limit: usize) -> NotesSent {
    let notes = notes.trim();
    let Some((cut, _)) = notes.char_indices().nth(limit) else {
        return NotesSent {
            text: notes.to_string(),
            shortened: false,
        };
    };
    let head = &notes[..cut];
    let at_a_boundary = notes[cut..].starts_with(char::is_whitespace);
    let kept = if at_a_boundary {
        head
    } else {
        head.rfind(char::is_whitespace)
            .map_or(head, |at| &head[..at])
    };
    NotesSent {
        text: kept.trim_end().to_string(),
        shortened: true,
    }
}

/// Whether notes `sent` with a summary no longer match the person's `current`
/// notes.
///
/// Notes sent whole are compared with the current notes, whitespace runs
/// counting as one space, so spacing and line breaks change nothing. Notes sent
/// cut are compared as the current notes would be cut to the same length, so
/// a change after the cut, which the summary never saw, is not a change. A
/// summary made with no notes is out of date once there are some, as the
/// summary does not include them.
pub fn notes_out_of_date(sent: &NotesSent, current: &str) -> bool {
    let sent_words = collapse_whitespace(&sent.text);
    let current = collapse_whitespace(current);
    if sent.shortened {
        fit_notes(&current, sent_words.chars().count()).text != sent_words
    } else {
        current != sent_words
    }
}

/// `text` with every run of whitespace, line breaks included, made one space,
/// and none at either end.
fn collapse_whitespace(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// What a part sent notes carries besides the notes: their heading, the rules
/// added to the instructions, and the separators [`Part::sent`] writes around
/// the heading (a blank line before it and a line break after it).
fn notes_overhead() -> usize {
    const SEPARATORS: usize = "\n\n".len() + "\n".len();
    NOTES_HEADING.chars().count() + NOTES_RULES.chars().count() + quote_minimum_extra() + SEPARATORS
}

/// The notes one part is sent for a call with `budget` characters of
/// transcript: at most [`NOTES_MAX_CHARS`], and never more than half of what
/// the budget has left after [`notes_overhead`], so a small budget still leaves
/// room for the transcript. A budget that cannot hold the overhead sends no
/// notes, and with them no overhead. The result is empty and `shortened` only
/// then, for a budget of that size, which no caller's budget is today.
fn notes_for(notes: &str, budget: usize) -> NotesSent {
    fit_notes(
        notes,
        NOTES_MAX_CHARS.min(budget.saturating_sub(notes_overhead()) / 2),
    )
}

/// Which list an item belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Section {
    KeyPoints,
    Decisions,
    ActionItems,
}

impl Section {
    /// The list's name in a machine-readable reply, such as the CLI's `--json`
    /// and the desktop app.
    pub fn name(self) -> &'static str {
        match self {
            Self::KeyPoints => "key_points",
            Self::Decisions => "decisions",
            Self::ActionItems => "action_items",
        }
    }
}

/// Where a kept item's quote was said: the turn its first word is in.
///
/// This says where the words are, nothing more. Whether they support the item
/// is for the reader to judge, and this is what lets them look.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Said {
    /// The turn, by its index in the turns summarised, whose speaker is the
    /// caller's to show.
    pub turn: usize,
    /// When the turn starts.
    pub start_ms: u64,
}

/// A key point or a decision that passed the guard.
///
/// Where the quote was found is `Option<Said>` and not a type of its own: a
/// quote in the part's words has a turn and a time, and one found only in the
/// notes has neither, so `None` is the whole of what is known about it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Point {
    /// The point as the model wrote it, without bullet or quote.
    pub text: String,
    /// The quote, as the model wrote it, without the quote marks.
    pub quote: String,
    /// Where the quote was said, or `None` for an item that rests on the
    /// person's notes alone: its quote is in the notes and not in the part's
    /// transcript.
    pub said: Option<Said>,
}

/// An action item that passed the guard.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActionItem {
    /// What is to be done, without its owner, bullet or quote.
    pub text: String,
    /// The quote, as the model wrote it, without the quote marks.
    pub quote: String,
    /// Who will do it, when the model named someone and the part confirms
    /// the name.
    pub owner: Option<String>,
    /// Where the quote was said, or `None` for an item that rests on the
    /// person's notes alone, as for [`Point::said`].
    pub said: Option<Said>,
}

/// Why a reply line did not become a kept item.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DropCause {
    /// The guard rejected the line; see [`DropReason`].
    Guard(DropReason),
    /// The line came before the first recognised heading, so it belongs to
    /// none of the three sections.
    OutsideSections,
}

impl DropCause {
    /// The cause's name in a machine-readable reply: the variant's own name,
    /// in snake case.
    pub fn name(self) -> &'static str {
        match self {
            Self::Guard(DropReason::NoQuote) => "no_quote",
            Self::Guard(DropReason::TooShort) => "too_short",
            Self::Guard(DropReason::NotFound) => "not_found",
            Self::OutsideSections => "outside_sections",
        }
    }

    /// Why the line was dropped, as a clause a sentence can end with: "it has
    /// no complete quote".
    pub fn explain(self) -> &'static str {
        match self {
            Self::Guard(DropReason::NoQuote) => "it has no complete quote",
            // "four" is crate::summary::MIN_QUOTE_WORDS; a test holds them
            // together.
            Self::Guard(DropReason::TooShort) => "its quote has fewer than four words",
            Self::Guard(DropReason::NotFound) => {
                "its quote's words are not in this part, in order and together (speaker names do not count)"
            }
            Self::OutsideSections => "it came before the first list heading",
        }
    }
}

/// A reply line that did not pass the guard.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DroppedItem {
    /// The section the line was read under, or `None` for a line that came
    /// before the first heading.
    pub section: Option<Section>,
    /// The line as the model wrote it, trimmed; for a shaped reply, the item
    /// written out as `[Owner] text "quote"`, without the owner when it named
    /// none.
    pub line: String,
    pub cause: DropCause,
}

/// One part's three lists, and the lines dropped from them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PartLists {
    pub key_points: Vec<Point>,
    pub decisions: Vec<Point>,
    pub action_items: Vec<ActionItem>,
    pub dropped: Vec<DroppedItem>,
    /// Lines the model said meant "this list is empty" ("None.", "No
    /// decisions were made."): neither kept nor dropped, but counted so a UI
    /// can tell an intentionally empty list from a filtered one.
    pub assumed_empty: usize,
    /// The notes this part was sent with.
    pub notes: NotesSent,
}

/// The person's notes as one part was sent them: cut to fit when they were
/// too long. The default, no text and not shortened, is a part sent no notes.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NotesSent {
    /// The notes as sent, trimmed; empty when none were sent.
    pub text: String,
    /// The notes were longer than could be sent, and this is the start of
    /// them.
    pub shortened: bool,
}

/// One part of a meeting, and its lists or why there are none.
#[derive(Debug)]
pub struct PartSummary {
    /// The first turn's start.
    pub start_ms: u64,
    /// The latest end among the part's turns.
    pub end_ms: u64,
    /// The part's lists, or the error from asking the model for them. A part
    /// that fails does not stop the others.
    pub lists: Result<PartLists>,
}

/// How far a summary has got. Parts count from 1, in meeting order, and `of`
/// is the number of parts the meeting was cut into.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PartProgress {
    /// The part is about to be asked for.
    Started { part: usize, of: usize },
    /// The part has its lists, or its error.
    Finished { part: usize, of: usize },
}

/// Summarise a meeting's turns, part by part, in meeting order.
///
/// `budget_chars` is the most characters of transcript and notes one call may
/// carry, not counting the instructions. The caller derives it from the
/// provider's context limit; this module does not count tokens. `notes` is
/// what the person typed, or empty; see the module doc, "Notes".
///
/// `on_progress` hears each part as it starts and as it finishes.
pub fn summarise(
    model: &dyn TextModel,
    turns: &[Turn],
    notes: &str,
    budget_chars: usize,
    on_progress: &mut dyn FnMut(PartProgress),
) -> Vec<PartSummary> {
    each_part(turns, notes, budget_chars, on_progress, |_, part| {
        summarise_part(model, part)
    })
}

/// Cut `turns` into parts and `ask` for each in meeting order, saying when
/// each starts and finishes.
fn each_part(
    turns: &[Turn],
    notes: &str,
    budget_chars: usize,
    on_progress: &mut dyn FnMut(PartProgress),
    mut ask: impl FnMut(PartNumber, &Part) -> Result<PartLists>,
) -> Vec<PartSummary> {
    for_each_part(turns, notes, budget_chars, on_progress, |number, part| {
        PartSummary {
            start_ms: part.start_ms,
            end_ms: part.end_ms,
            lists: ask(number, part),
        }
    })
}

/// [`each_part`] for any answer: cut `turns` into parts and `ask` for each
/// in meeting order, saying when each starts and finishes. A meeting's
/// questions ([`crate::meeting_ask`]) are cut and counted by the same rule.
pub(crate) fn for_each_part<T>(
    turns: &[Turn],
    notes: &str,
    budget_chars: usize,
    on_progress: &mut dyn FnMut(PartProgress),
    mut ask: impl FnMut(PartNumber, &Part) -> T,
) -> Vec<T> {
    // The notes go with every part, so their length comes out of what each
    // part may hold of the transcript.
    let notes = notes_for(notes, budget_chars);
    let used = match notes.text.is_empty() {
        true => 0,
        false => notes.text.chars().count() + notes_overhead(),
    };
    let room = budget_chars.saturating_sub(used);
    let parts = split_into_parts(turns, &notes, room);
    let of = parts.len();
    parts
        .iter()
        .enumerate()
        .map(|(i, part)| {
            on_progress(PartProgress::Started { part: i + 1, of });
            let answer = ask(PartNumber { part: i + 1, of }, part);
            on_progress(PartProgress::Finished { part: i + 1, of });
            answer
        })
        .collect()
}

fn summarise_part(model: &dyn TextModel, part: &Part) -> Result<PartLists> {
    if !model.ready() {
        return Err(Error::Enhance {
            backend: "text model",
            message: "the model is not ready".to_string(),
        });
    }
    let reply = model.complete(&instructions(&part.notes), &part.sent())?;
    Ok(read_reply(&reply, part))
}

/// Summarise a meeting's turns with a model that shapes its reply, part by
/// part, in meeting order, as [`summarise`] does with plain text. See the
/// module doc, "A shaped reply".
pub fn summarise_shaped(
    model: &dyn ShapedModel,
    turns: &[Turn],
    notes: &str,
    budget_chars: usize,
    on_progress: &mut dyn FnMut(PartProgress),
) -> Vec<PartSummary> {
    each_part(turns, notes, budget_chars, on_progress, |_, part| {
        summarise_part_shaped(model, part)
    })
}

/// Summarise a meeting's turns with a server that shapes its reply to a JSON
/// schema, as [`summarise_shaped`] does for Apple Intelligence, but telling it
/// [`shaped_server_instructions`] instead of [`INSTRUCTIONS`]. The shape is
/// the same.
///
/// A shaped reply that is [`Degenerate`] is not the part's answer: the part
/// is asked again through `plain`, the same server's plain-text call, as
/// [`summarise`] asks it, and read as plain text, and so is a part whose
/// shaped answer had no text in it at all ([`Degenerate::NoText`]).
/// `on_fallback` hears each part that will be, just before it is asked. The
/// part is asked again once: a plain-text ask that fails is the part's
/// error. Any other shaped request that fails is the part's error, as in
/// [`summarise_shaped`], and is not asked again.
///
/// Each part is asked for a shaped reply first, whatever an earlier part got.
/// A fallback does not stick for later parts, nor for later summaries with the
/// same server and model, because a reply with every list empty can be the
/// right answer for a part where nothing was decided or said worth listing,
/// and sticking would then send every later part to the plain-text ask,
/// where small models leave out the quotes that make an item checkable. The
/// cost is one shaped request per degenerate part, which a reply cap on the
/// shaped request (the caller's) keeps to seconds.
///
/// The plain-text ask carries no reply cap, which is why it can succeed where
/// the capped shaped ask came back with no text (a server that spent the cap
/// on reasoning), and its time is bounded by the endpoint's time limit.
pub fn summarise_shaped_server(
    shaped: &dyn ShapedModel,
    plain: &dyn TextModel,
    turns: &[Turn],
    notes: &str,
    budget_chars: usize,
    on_progress: &mut dyn FnMut(PartProgress),
    on_fallback: &mut dyn FnMut(Fallback),
) -> Vec<PartSummary> {
    each_part(turns, notes, budget_chars, on_progress, |number, part| {
        if !shaped.ready() {
            return Err(not_ready());
        }
        let reply = match shaped.complete_shaped_or_no_text(
            &shaped_server_instructions(part),
            &part.sent(),
            &reply_shape(part),
        )? {
            ShapedReply::Text(reply) => reply,
            ShapedReply::NoText => {
                return fall_back(Degenerate::NoText, number, part, plain, on_fallback)
            }
        };
        let why = if reply.is_empty() {
            Degenerate::Empty
        } else if mostly_whitespace(&reply) {
            Degenerate::MostlyWhitespace
        } else {
            let Ok(lists) = read_shaped_reply(&reply, part) else {
                return fall_back(Degenerate::Unreadable, number, part, plain, on_fallback);
            };
            let nothing_in_it = lists.key_points.is_empty()
                && lists.decisions.is_empty()
                && lists.action_items.is_empty()
                && lists.dropped.is_empty();
            if !nothing_in_it || pieces(&part.spoken).is_empty() {
                return Ok(lists);
            }
            Degenerate::EmptyLists
        };
        fall_back(why, number, part, plain, on_fallback)
    })
}

/// Say `part`'s shaped reply was degenerate for `why`, and ask `plain` for the
/// part as [`summarise`] asks it.
fn fall_back(
    why: Degenerate,
    number: PartNumber,
    part: &Part,
    plain: &dyn TextModel,
    on_fallback: &mut dyn FnMut(Fallback),
) -> Result<PartLists> {
    on_fallback(Fallback {
        part: number.part,
        of: number.of,
        why,
    });
    let reply = plain.complete(&instructions(&part.notes), &part.sent())?;
    Ok(read_reply(&reply, part))
}

/// Which part of how many, counting from 1, as [`PartProgress`] counts.
#[derive(Debug, Clone, Copy)]
pub(crate) struct PartNumber {
    pub(crate) part: usize,
    pub(crate) of: usize,
}

/// Why a shaped server's reply for a part was not taken as its answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Degenerate {
    /// The reply has nothing in it at all: the server answered with an empty
    /// message. OpenRouter's documentation describes this for a reply whose
    /// reasoning used up the reply cap. A reply of whitespace alone is
    /// [`Degenerate::MostlyWhitespace`].
    Empty,
    /// An answer came with no text in it at all ([`ShapedReply::NoText`]),
    /// such as a server's message whose content was null.
    NoText,
    /// Under a quarter of the reply is anything but whitespace
    /// ([`mostly_whitespace`]): the server's grammar let the model write
    /// whitespace inside the JSON until the reply was cut.
    MostlyWhitespace,
    /// The reply is the shape asked for, with every list empty, for a part
    /// with words in it.
    EmptyLists,
    /// The reply is not mostly whitespace but is not the shape asked for,
    /// most often because it was cut at the reply cap before the JSON closed.
    /// The plain-text ask has no cap, so it can finish.
    Unreadable,
}

/// A part whose shaped reply was [`Degenerate`], so it was asked again in
/// plain text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Fallback {
    /// The part, counting from 1, of `of`, as [`PartProgress`] counts.
    pub part: usize,
    pub of: usize,
    pub why: Degenerate,
}

/// Whether under a quarter of `reply`'s characters are anything but
/// whitespace. An empty reply is, but is checked first and called
/// [`Degenerate::Empty`].
///
/// From the replies a server sent on 2026-12-15, a looping reply and a good
/// one are far apart:
///
/// - two whitespace loops, streamed for 45 s: 88 of 33,188 and 89 of 35,202
///   characters not whitespace, under 0.3%;
/// - every good reply, pretty-printed JSON from four models (nemotron-3.5-bolt,
///   Qwen 3.5 4B and 9B, and gemma4 with the properties in declared order):
///   69% to 84%.
///
/// A quarter sits nearly three times under the good replies and far above
/// the loops. It also catches a loop that began with some real items, as
/// long as the reply cap leaves enough whitespace after them: derived, not
/// measured, at the loops' 2.5 characters per streamed chunk, taken as a
/// token, and the good replies' 3.5 characters per token, a reply cut at
/// 4,096 tokens stays under a quarter with up to about 1,000 tokens of items
/// before the loop. A loop cut short is not valid JSON either, which is why
/// this is checked before the reply is read; one with more items than that
/// is [`Degenerate::Unreadable`].
///
/// The empty reply seen, three lists padded with blank lines, was 46% not
/// whitespace, so it is caught as [`Degenerate::EmptyLists`] instead.
pub(crate) fn mostly_whitespace(reply: &str) -> bool {
    let all = reply.chars().count();
    let solid = reply.chars().filter(|c| !c.is_whitespace()).count();
    solid * 4 < all.max(1)
}

fn summarise_part_shaped(model: &dyn ShapedModel, part: &Part) -> Result<PartLists> {
    if !model.ready() {
        return Err(not_ready());
    }
    let reply =
        model.complete_shaped(&instructions(&part.notes), &part.sent(), &reply_shape(part))?;
    read_shaped_reply(&reply, part)
}

pub(crate) fn not_ready() -> Error {
    Error::Enhance {
        backend: "text model",
        message: "the model is not ready".to_string(),
    }
}

/// What a server asked for a shaped reply is told: [`INSTRUCTIONS`]' rules,
/// with the reply described as the JSON object [`reply_shape`] asks for
/// rather than as headed lists.
///
/// [`INSTRUCTIONS`] asks for headed lists of `- ` lines while the schema asks
/// for JSON, and under a server's grammar the two contradict each other.
/// Replayed against Ollama 0.40.22 on 2026-12-15, with one captured request
/// for a short meeting, temperature 0, one run each:
///
/// - gemma4 answered only with these instructions *and* the schema's
///   properties in declared order (1.8 s, 311 tokens, 3 key points, 1
///   decision, 3 action items, the same with notes). With either alone, or
///   neither, it wrote whitespace inside the JSON and had not answered in
///   300 s.
/// - nemotron-3.5-bolt answered with these instructions even with the
///   properties in alphabetical order (1.4 s, 1/1/1 items), where with
///   [`INSTRUCTIONS`] it looped or came back with three empty lists.
/// - Qwen 3.5 4B and 9B answered with either, and with these the 4B no
///   longer copied each quote into its item's text.
///
/// Every rule of [`INSTRUCTIONS`] about what an item says stays; only the
/// lines about the plain-text form go: the headings, `- ` lines, "write
/// None.", "Write nothing else.", the owner in square brackets, and the
/// double quotes, which in a JSON reply are the string's own. A part sent
/// notes gets the notes' quote minimum and the notes rules, as
/// [`instructions`] gives them, after the last rule. Where an action item
/// has an owner field, the rules say what to set it to when there is no
/// owner, with the part's own no-owner choice ([`no_owner`]); a part with no
/// named speakers has no owner field, so nothing is said about one.
///
/// The notes rules here run up to 34 characters longer than the
/// [`NOTES_RULES`] that [`notes_overhead`] counts against the part's budget.
/// The budget is sized for Apple Intelligence's window, far smaller than a
/// server's, so the difference is left uncounted rather than changing how
/// Apple's parts are cut.
fn shaped_server_instructions(part: &Part) -> String {
    let owner = (!part.speakers.is_empty()).then(|| no_owner(part));
    let notes = !part.notes.text.is_empty();
    let mut told = String::from(SHAPED_SERVER_HEAD);
    told.push_str(
        "- Each item in key_points and decisions has text, the point in a few words, then quote.\n",
    );
    told.push_str(match owner {
        Some(_) => "- Each item in action_items has owner, then text, what is to be done in a few words, then quote.\n",
        None => "- Each item in action_items has text, what is to be done in a few words, then quote.\n",
    });
    told.push_str(match notes {
        false => "- Every quote is at least four words, copied exactly from the transcript.\n",
        true => "- Every quote is at least four words, copied exactly from the transcript, or at least three words, copied exactly from the person's notes.\n",
    });
    told.push_str("- Never put a speaker's name or label inside a quote.\n");
    if let Some(no_owner) = owner {
        told.push_str(&format!(
            "- Set an action item's owner to a speaker's label only when the transcript says who will do it. Otherwise set it to {no_owner}.\n"
        ));
    }
    told.push_str("- If a list has nothing in it, leave it empty. Do not invent items.");
    if notes {
        told.push('\n');
        told.push_str(
            NOTES_RULES
                .strip_suffix("- Items from the notes have no owner.\n")
                .expect("NOTES_RULES ends with the owner rule"),
        );
        match owner {
            Some(no_owner) => told.push_str(&format!(
                "- Items from the notes have no owner, so set their owner to {no_owner}."
            )),
            None => told.push_str("- Items from the notes have no owner."),
        }
    }
    told
}

/// How [`shaped_server_instructions`] start: [`INSTRUCTIONS`]' first line, and
/// the reply described as JSON.
const SHAPED_SERVER_HEAD: &str = "\
You summarise one part of a meeting transcript. Each line of the transcript is one turn, written as 'Name: words' when the speaker is known.

Reply with a JSON object holding three lists, in this order: key_points, decisions, action_items.

Rules:
";

/// The owner a shaped action item names when the transcript does not say who
/// will do it.
pub const NO_OWNER: &str = "none";

/// The no-owner choice in a part where a speaker is labelled [`NO_OWNER`], so
/// the model can still say "no owner" without naming that speaker. A speaker's
/// label cannot hold it: a WebVTT voice label ends at its first `>`.
pub const NO_OWNER_BESIDE_A_NONE_SPEAKER: &str = "<no owner>";

/// The choice that means no owner in `part`: [`NO_OWNER`], unless a speaker is
/// labelled that, when it is [`NO_OWNER_BESIDE_A_NONE_SPEAKER`].
fn no_owner(part: &Part) -> &'static str {
    if part.speakers.iter().any(|speaker| speaker == NO_OWNER) {
        NO_OWNER_BESIDE_A_NONE_SPEAKER
    } else {
        NO_OWNER
    }
}

/// The shape a part's reply is asked for: the three lists in [`INSTRUCTIONS`]'
/// order. Each item is a record of its text and then its quote; an action item
/// has its owner first, a choice of the part's speaker labels or [`NO_OWNER`],
/// and no owner field at all when the part has no named speakers.
///
/// The text comes before the quote. A model writes the fields in the order
/// they are declared, and with the quote first Apple Intelligence copied each
/// quote into its item's text instead of summarising. Measured on a Mac mini
/// (M1) on 2026-09-14 with today's [`INSTRUCTIONS`], 3 runs of each arm, the
/// replies identical within an arm:
///
/// - On an invented 5,702-character part with the owner choice, text then quote
///   gave 7 real summary lines out of 8 items, kept 2 key points, 2 decisions
///   and 3 action items, and dropped 1; 4 of its 8 quotes started with a
///   speaker's label, which the label strip takes off. Quote then text kept 10
///   and dropped none, but every one of the 10 items' text was a copy of its
///   quote. Capping each list at 5 gave 12 of 12 copies, with the same sentence
///   filed in more than one list, so the lists are not capped.
/// - On a seven-turn part of about 600 characters, neither order copied: no
///   item's text was its quote.
///
/// A prewarmed session made no consistent difference to the time. The field
/// descriptions are the ones measured.
fn reply_shape(part: &Part) -> Shape {
    let field = |name: &str, description: &str, shape: Shape| Field {
        name: name.to_string(),
        description: description.to_string(),
        shape,
    };
    let quote = || {
        field(
            "quote",
            if part.notes.text.is_empty() {
                "At least four words copied exactly from the transcript, without the speaker's name."
            } else {
                "At least four words copied exactly from the transcript, or at least three words copied exactly from the person's notes, without the speaker's name."
            },
            Shape::Text,
        )
    };
    let point = Shape::Record {
        name: "Point".to_string(),
        fields: vec![
            field("text", "The point, in a few words.", Shape::Text),
            quote(),
        ],
    };
    let mut action = Vec::new();
    if !part.speakers.is_empty() {
        let no_owner = no_owner(part);
        let mut choices = part.speakers.clone();
        choices.push(no_owner.to_string());
        action.push(field(
            "owner",
            &format!(
                "Who will do it, as the transcript labels that speaker, or {no_owner} when the transcript does not say who."
            ),
            Shape::OneOf {
                name: "Owner".to_string(),
                choices,
            },
        ));
    }
    action.push(field(
        "text",
        "What is to be done, in a few words.",
        Shape::Text,
    ));
    action.push(quote());
    let action = Shape::Record {
        name: "Action".to_string(),
        fields: action,
    };
    Shape::Record {
        name: "Summary".to_string(),
        fields: vec![
            field(
                "key_points",
                "Key points.",
                Shape::List(Box::new(point.clone())),
            ),
            field("decisions", "Decisions made.", Shape::List(Box::new(point))),
            field(
                "action_items",
                "Action items.",
                Shape::List(Box::new(action)),
            ),
        ],
    }
}

/// A shaped reply's three lists, each item checked against the part with the
/// same rule as a line of plain text ([`check_point`]), and an action item's
/// owner kept only when the part confirms it. JSON that is not the shape asked
/// for is an error for the part.
fn read_shaped_reply(reply: &str, part: &Part) -> Result<PartLists> {
    #[derive(serde::Deserialize)]
    struct Reply {
        key_points: Vec<Item>,
        decisions: Vec<Item>,
        action_items: Vec<Item>,
    }
    #[derive(serde::Deserialize)]
    struct Item {
        text: String,
        quote: String,
        #[serde(default)]
        owner: Option<String>,
    }

    let reply: Reply = serde_json::from_str(reply).map_err(|e| Error::Enhance {
        backend: "summary",
        message: format!("the model's reply was not the shape asked for: {e}"),
    })?;
    let spoken = pieces(&part.spoken);
    let in_notes = pieces(&part.notes.text);
    let mut lists = PartLists {
        notes: part.notes.clone(),
        ..PartLists::default()
    };
    // Each list's kept items with the owner the part confirms (action items only), in the lists'
    // order: key points, decisions, action items.
    let mut kept: [Vec<(Found, Option<String>)>; 3] = Default::default();
    for (section, items) in [
        (Section::KeyPoints, reply.key_points),
        (Section::Decisions, reply.decisions),
        (Section::ActionItems, reply.action_items),
    ] {
        for item in items {
            // The part's no-owner choice means no owner; a speaker labelled
            // "none" is then named by "none" like any other label.
            let owner = item
                .owner
                .as_deref()
                .map(str::trim)
                .filter(|owner| !owner.is_empty() && *owner != no_owner(part));
            // The part's words first; the notes only for a quote too short for
            // them or not found there.
            let text = item.text.trim();
            let checked = match check_point(&spoken, &part.speakers, text, &item.quote) {
                Ok(point) => Ok(Found {
                    point,
                    in_notes: false,
                }),
                Err(reason @ (DropReason::NotFound | DropReason::TooShort))
                    if !in_notes.is_empty() =>
                {
                    check_quote(&in_notes, &[], text, &item.quote, MIN_NOTES_QUOTE_WORDS)
                        .map(|point| Found {
                            point,
                            in_notes: true,
                        })
                        .map_err(|_| reason)
                }
                Err(reason) => Err(reason),
            };
            match checked {
                Ok(found) => {
                    // Nobody speaks in the notes, so an item from them has no
                    // owner whatever the model wrote.
                    let owner = owner
                        .filter(|owner| {
                            section == Section::ActionItems
                                && !found.in_notes
                                && confirmed(owner, part)
                        })
                        .map(str::to_string);
                    kept[section_index(section)].push((found, owner));
                }
                Err(reason) => lists.dropped.push(DroppedItem {
                    section: Some(section),
                    line: match owner {
                        Some(owner) => {
                            format!("[{owner}] {} \"{}\"", item.text.trim(), item.quote.trim())
                        }
                        None => format!("{} \"{}\"", item.text.trim(), item.quote.trim()),
                    },
                    cause: DropCause::Guard(reason),
                }),
            }
        }
    }
    let [key_points, decisions, action_items] =
        dedupe_across_lists(kept, |(found, owner)| (found, owner.as_deref()));
    lists.key_points = key_points
        .into_iter()
        .map(|(found, _)| part.point(found))
        .collect();
    lists.decisions = decisions
        .into_iter()
        .map(|(found, _)| part.point(found))
        .collect();
    lists.action_items = action_items
        .into_iter()
        .map(|(found, owner)| ActionItem {
            owner,
            said: part.said(&found),
            text: found.point.text,
            quote: found.point.quote,
        })
        .collect();
    Ok(lists)
}

/// The turns one call carries.
pub(crate) struct Part {
    pub(crate) start_ms: u64,
    pub(crate) end_ms: u64,
    /// One line per turn, or per piece of a turn: what the model is sent.
    labelled: String,
    /// The same words without their labels: what quotes are checked against.
    pub(crate) spoken: String,
    /// Everyone who speaks in the part.
    pub(crate) speakers: Vec<String>,
    /// Each line's turn, in order, with the index among the words of
    /// `spoken` (split as quotes are matched) where the line's words begin.
    lines: Vec<(usize, Said)>,
    /// The notes sent with the part, or none.
    notes: NotesSent,
}

impl Part {
    /// What the model is sent: the labelled turns, and after them the
    /// notes under their heading when there are any.
    pub(crate) fn sent(&self) -> String {
        if self.notes.text.is_empty() {
            self.labelled.clone()
        } else {
            format!("{}\n\n{NOTES_HEADING}\n{}", self.labelled, self.notes.text)
        }
    }

    /// The turn the word at `at` in `spoken` belongs to: the last line whose
    /// words begin at or before it. A line with no words begins where the
    /// next one does, so the later of the two, the one with the word, is
    /// taken.
    pub(crate) fn said_at(&self, at: usize) -> Said {
        self.lines
            .iter()
            .rev()
            .find(|(first, _)| *first <= at)
            .map(|(_, said)| said.clone())
            .expect("a part has a line, and its first line's words begin at 0")
    }

    /// Where a found quote was said: in a turn of the part, or `None` when
    /// it was found in the notes.
    fn said(&self, found: &Found) -> Option<Said> {
        (!found.in_notes).then(|| self.said_at(found.point.at))
    }

    /// A kept point with where its quote was said.
    fn point(&self, found: Found) -> Point {
        Point {
            said: self.said(&found),
            text: found.point.text,
            quote: found.point.quote,
        }
    }
}

/// The parts [`meeting_parts::split`] cuts, each line sent with its speaker's
/// name, and each part's words and speakers gathered for the quote and owner
/// checks.
fn split_into_parts(turns: &[Turn], notes: &NotesSent, budget: usize) -> Vec<Part> {
    meeting_parts::split(turns, budget, Labels::Named)
        .into_iter()
        .map(|lines| {
            let mut part = Part {
                start_ms: lines.first().map_or(0, |line| line.start_ms),
                end_ms: 0,
                labelled: String::new(),
                spoken: String::new(),
                speakers: Vec::new(),
                lines: Vec::new(),
                notes: notes.clone(),
            };
            let mut words = 0;
            for line in &lines {
                part.lines.push((
                    words,
                    Said {
                        turn: line.turn,
                        start_ms: line.start_ms,
                    },
                ));
                // Lines are joined with a space, which matching splits at, so
                // the part's words are each line's words in turn.
                words += pieces(&line.text).len();
                if !part.labelled.is_empty() {
                    part.labelled.push('\n');
                    part.spoken.push(' ');
                }
                part.labelled.push_str(&line.sent(Labels::Named));
                part.spoken.push_str(&line.text);
                part.end_ms = part.end_ms.max(line.end_ms);
                if let Some(name) = line.speaker {
                    if !part.speakers.iter().any(|speaker| speaker == name) {
                        part.speakers.push(name.to_string());
                    }
                }
            }
            part
        })
        .collect()
}

/// A reply's three lists, each checked against the part.
fn read_reply(reply: &str, part: &Part) -> PartLists {
    let mut sections: [(Section, Vec<&str>); 3] = [
        (Section::KeyPoints, Vec::new()),
        (Section::Decisions, Vec::new()),
        (Section::ActionItems, Vec::new()),
    ];
    let mut current: Option<Section> = None;
    let mut lists = PartLists::default();
    for line in reply.lines().map(str::trim).filter(|line| !line.is_empty()) {
        if let Some(section) = heading(line) {
            current = Some(section);
        } else if let Some(section) = current {
            if says_empty(line) {
                lists.assumed_empty += 1;
            } else if let Some((_, lines)) = sections.iter_mut().find(|(s, _)| *s == section) {
                lines.push(line);
            }
        } else {
            lists.dropped.push(DroppedItem {
                section: None,
                line: line.to_string(),
                cause: DropCause::OutsideSections,
            });
        }
    }

    let mut kept: [Vec<(Found, Option<String>)>; 3] = Default::default();
    for (section, lines) in sections {
        let (found, dropped) = guard_lines(part, &lines);
        lists
            .dropped
            .extend(dropped.into_iter().map(|dropped| DroppedItem {
                section: Some(section),
                line: dropped.line,
                cause: DropCause::Guard(dropped.reason),
            }));
        kept[section_index(section)] = found
            .into_iter()
            .map(|found| {
                let owner = (section == Section::ActionItems)
                    .then(|| action_owner(&found, part))
                    .flatten();
                (found, owner)
            })
            .collect();
    }
    let [key_points, decisions, action_items] =
        dedupe_across_lists(kept, |(found, owner)| (found, owner.as_deref()));
    lists.key_points = key_points
        .into_iter()
        .map(|(found, _)| part.point(found))
        .collect();
    lists.decisions = decisions
        .into_iter()
        .map(|(found, _)| part.point(found))
        .collect();
    lists.action_items = action_items
        .into_iter()
        .map(|(found, owner)| action_item(found, owner, part))
        .collect();
    lists.notes = part.notes.clone();
    lists
}

/// A point that passed the guard, and whether its quote was found in the
/// person's notes (and not in the part's words).
struct Found {
    point: SummaryPoint,
    in_notes: bool,
}

/// Where a section sits in the three lists of a part: key points, decisions,
/// action items.
fn section_index(section: Section) -> usize {
    match section {
        Section::KeyPoints => 0,
        Section::Decisions => 1,
        Section::ActionItems => 2,
    }
}

/// A part's three kept lists (key points, decisions, action items) with each
/// fact in one list only. An item is a repeat of one kept before it when it
/// quotes the same span (see [`Seen`]). Lists are taken in
/// order of weight, action items then decisions then key points, and a list
/// in the order the model wrote it, so a fact goes to the heaviest list that
/// has it, and to its first item there. Each list keeps its own order. A
/// repeat is dropped without a word: the fact is listed already, so nothing is
/// lost and there is nothing for a person to be told.
fn dedupe_across_lists<T>(
    mut lists: [Vec<T>; 3],
    found: impl Fn(&T) -> (&Found, Option<&str>),
) -> [Vec<T>; 3] {
    let mut seen = Seen::default();
    for (index, list) in lists.iter_mut().enumerate().rev() {
        list.retain(|item| {
            let (found, owner) = found(item);
            seen.first(found, (index == 2).then_some(owner))
        });
    }
    lists
}

/// What the lists of a part have kept so far, so the same fact is not listed
/// twice. An item repeats an earlier one when it quotes the same span: the
/// same run of words, in the same place, the part's or the notes'. A shorter
/// or longer run from the same start is a different fact. Between two action
/// items it is a repeat only when their confirmed owners are the same too
/// (no owner is the same as no owner), so a task two people share is kept for
/// both.
#[derive(Default)]
struct Seen {
    spans: std::collections::HashSet<(bool, usize, usize)>,
    tasks: std::collections::HashSet<(bool, usize, usize, Option<String>)>,
}

impl Seen {
    /// `true` for an item not seen before, and remembers it; `false` for a
    /// repeat. `owner` is `Some` only for an action item: its confirmed owner,
    /// itself an `Option`.
    fn first(&mut self, found: &Found, owner: Option<Option<&str>>) -> bool {
        let (in_notes, at) = (found.in_notes, found.point.at);
        let span = (in_notes, at, pieces(&found.point.quote).len());
        match owner {
            // Action items come first, so only other action items are before it.
            Some(owner) => {
                let task = (span.0, span.1, span.2, owner.map(str::to_string));
                self.spans.insert(span);
                self.tasks.insert(task)
            }
            None => self.spans.insert(span),
        }
    }
}

/// One section's lines, each checked with the quote rule. A part sent no notes
/// is checked as it always was, all lines at once. With notes, a line whose
/// quote is too short or not in the part's words ([`DropReason::TooShort`],
/// [`DropReason::NotFound`]) gets a second check against the notes, with the
/// notes' own minimum, and only that: the part's words come first, and
/// every other cause stands. Each line is checked alone, as the guard checks
/// them, so the items keep the order the model wrote them in.
fn guard_lines(part: &Part, lines: &[&str]) -> (Vec<Found>, Vec<DroppedPoint>) {
    if part.notes.text.is_empty() {
        let guarded = guard_summary_labelled(&part.spoken, &part.speakers, &lines.join("\n"));
        let kept = guarded
            .kept
            .into_iter()
            .map(|point| Found {
                point,
                in_notes: false,
            })
            .collect();
        return (kept, guarded.dropped);
    }
    let (mut kept, mut dropped) = (Vec::new(), Vec::new());
    let in_notes = pieces(&part.notes.text);
    for line in lines {
        let guarded = guard_summary_labelled(&part.spoken, &part.speakers, line);
        if let Some(point) = guarded.kept.into_iter().next() {
            kept.push(Found {
                point,
                in_notes: false,
            });
            continue;
        }
        let Some(miss) = guarded.dropped.into_iter().next() else {
            continue;
        };
        if matches!(miss.reason, DropReason::NotFound | DropReason::TooShort) {
            // No speaker's label is taken off a quote from the notes: nobody
            // speaks in them. The notes have their own, shorter minimum.
            if let Ok(point) = check_line(&in_notes, &[], &miss.line, MIN_NOTES_QUOTE_WORDS) {
                kept.push(Found {
                    point,
                    in_notes: true,
                });
                continue;
            }
        }
        dropped.push(miss);
    }
    (kept, dropped)
}

/// The phrases a heading may start with, whole-word, case-insensitive. The
/// same section is reached from more than one phrase, so the phrase itself
/// carries no information beyond which section it names.
const HEADING_PHRASES: &[(&str, Section)] = &[
    ("key points", Section::KeyPoints),
    ("key point", Section::KeyPoints),
    ("decisions", Section::Decisions),
    ("decision", Section::Decisions),
    ("action items", Section::ActionItems),
    ("action item", Section::ActionItems),
];

/// The section a heading line names, whatever its Markdown (`#`, bold or
/// italics), a leading numbered-list marker (`1.` or `2)`), a trailing
/// colon, any case, singular or plural, and whatever words follow the
/// heading phrase ("Action Items Discussed", "Key points from the
/// meeting") — provided the line, after that stripping, is at most six
/// words and does not end in sentence punctuation (`.`, `!` or `?`; a
/// trailing colon is fine). Those two checks are what keep a sentence that
/// happens to start with a heading phrase, such as "Decisions were made to
/// ship.", from being read as a heading: it is neither short nor
/// unpunctuated the way an actual heading is. A line holding a quote mark
/// is never a heading either, so an item line is never mistaken for one.
///
/// This is a prefix rule, and it has two accepted limits, both consequences
/// of matching only at the start of the line: "Next steps / action items"
/// is not recognised, because the heading phrase is not the first thing on
/// the line; and "Action items agreed by the team" IS recognised, because it
/// starts with the phrase, is six words or fewer, and does not end in
/// sentence punctuation, even though it names who agreed the list rather
/// than only what follows it.
fn heading(line: &str) -> Option<Section> {
    if line.contains(['"', '“', '”', '«', '»', '„']) {
        return None;
    }
    let bare: String = line
        .chars()
        .filter(|c| !matches!(c, '#' | '*' | '_'))
        .collect();
    let bare = strip_numbered_marker(bare.trim()).trim();
    if bare.ends_with(['.', '!', '?']) || bare.split_whitespace().count() > 6 {
        return None;
    }
    let bare = bare.trim_end_matches(':').trim().to_lowercase();

    HEADING_PHRASES.iter().find_map(|(phrase, section)| {
        let rest = bare.strip_prefix(phrase)?;
        let ends_the_word = rest.chars().next().is_none_or(|c| !c.is_alphanumeric());
        ends_the_word.then_some(*section)
    })
}

/// A line after a leading numbered-list marker (a run of digits then `.` or
/// `)` then whitespace or the end of the line) is removed. A line without
/// one is returned unchanged.
fn strip_numbered_marker(line: &str) -> &str {
    let digits_end = line
        .char_indices()
        .find(|(_, c)| !c.is_ascii_digit())
        .map_or(line.len(), |(at, _)| at);
    if digits_end == 0 {
        return line;
    }
    let rest = &line[digits_end..];
    match rest.strip_prefix(['.', ')']) {
        Some(after) if after.is_empty() || after.starts_with(char::is_whitespace) => {
            after.trim_start()
        }
        _ => line,
    }
}

/// Whether a line says its list is empty: no quote marks, and a first word
/// of "none", "nothing", "n/a" or "no".
pub(crate) fn says_empty(line: &str) -> bool {
    if line.contains(['"', '“', '”', '«', '»', '„']) {
        return false;
    }
    let first = line
        .trim_start_matches(['-', '*', '•'])
        .split_whitespace()
        .next()
        .map(|word| {
            word.trim_matches(|c: char| !c.is_alphanumeric() && c != '/')
                .to_lowercase()
        });
    matches!(first.as_deref(), Some("none" | "nothing" | "n/a" | "no"))
}

/// The owner of an action item from a kept point: the name in its text, kept
/// only when the part confirms it. Nobody speaks in the notes, so an item from
/// them has none.
fn action_owner(found: &Found, part: &Part) -> Option<String> {
    let (owner, _) = split_owner(&found.point.text)?;
    (!found.in_notes && confirmed(owner, part)).then(|| owner.to_string())
}

/// An action item from a kept point, with the owner [`action_owner`] found:
/// the text is taken out of the item's bracket.
fn action_item(found: Found, owner: Option<String>, part: &Part) -> ActionItem {
    let said = part.said(&found);
    let point = found.point;
    let text = match split_owner(&point.text) {
        Some((_, rest)) => rest.to_string(),
        None => point.text.clone(),
    };
    ActionItem {
        text,
        quote: point.quote,
        owner,
        said,
    }
}

/// `[Owner] what to do`: the name in square brackets at the very start of the
/// item, and the text after them. A bracket anywhere else is part of the item.
fn split_owner(text: &str) -> Option<(&str, &str)> {
    let (inside, rest) = text.strip_prefix('[')?.split_once(']')?;
    let owner = inside.trim();
    (!owner.is_empty()).then(|| (owner, rest.trim_start_matches([':', '-', ' ']).trim()))
}

/// Whether the part confirms a name: every one of its word pieces is among
/// one speaker's label pieces (lowercased) — so `[Aoife]` matches the label
/// "Aoife Byrne". This is the only rule; a name only said in the speech,
/// however it is capitalised or however many words it has, is never
/// confirmed.
fn confirmed(name: &str, part: &Part) -> bool {
    let name_pieces = pieces(name);
    if name_pieces.is_empty() {
        return false;
    }
    confirmed_by_label(&name_pieces, part)
}

/// Every one of `name_pieces` is among a single speaker's label pieces.
fn confirmed_by_label(name_pieces: &[String], part: &Part) -> bool {
    part.speakers.iter().any(|speaker| {
        let label_pieces = pieces(speaker);
        name_pieces.iter().all(|piece| label_pieces.contains(piece))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    /// A model with canned replies, one per call in order, that records what
    /// it was sent. Once the replies run out it answers with nothing.
    struct Fake {
        ready: bool,
        replies: Mutex<Vec<Result<String>>>,
        sent: Mutex<Vec<(String, String)>>,
    }

    impl Fake {
        fn replying(replies: Vec<Result<String>>) -> Self {
            Self {
                ready: true,
                replies: Mutex::new(replies.into_iter().rev().collect()),
                sent: Mutex::new(Vec::new()),
            }
        }

        fn sent_texts(&self) -> Vec<String> {
            self.sent
                .lock()
                .unwrap()
                .iter()
                .map(|(_, text)| text.clone())
                .collect()
        }
    }

    impl TextModel for Fake {
        fn ready(&self) -> bool {
            self.ready
        }

        fn complete(&self, instructions: &str, text: &str) -> Result<String> {
            self.sent
                .lock()
                .unwrap()
                .push((instructions.to_string(), text.to_string()));
            self.replies
                .lock()
                .unwrap()
                .pop()
                .unwrap_or_else(|| Ok(String::new()))
        }
    }

    fn turn(speaker: Option<&str>, start_ms: u64, end_ms: u64, text: &str) -> Turn {
        Turn {
            speaker: speaker.map(str::to_string),
            start_ms,
            end_ms,
            text: text.to_string(),
        }
    }

    fn failure(message: &str) -> Error {
        Error::Enhance {
            backend: "fake",
            message: message.to_string(),
        }
    }

    /// A short meeting that fits in one part.
    fn meeting() -> Vec<Turn> {
        vec![
            turn(
                Some("Aoife Byrne"),
                0,
                4_000,
                "We need to ship the parser by Friday.",
            ),
            turn(
                Some("Brian"),
                4_000,
                7_000,
                "Then we test the parser over the weekend.",
            ),
            turn(
                Some("Aoife Byrne"),
                7_000,
                9_000,
                "Ciara said she will write the release notes.",
            ),
        ]
    }

    fn only_part(reply: &str) -> PartLists {
        let model = Fake::replying(vec![Ok(reply.to_string())]);
        let mut parts = summarise(&model, &meeting(), "", 10_000, &mut |_| {});
        assert_eq!(parts.len(), 1, "{parts:?}");
        parts.remove(0).lists.expect("the part was summarised")
    }

    fn point(text: &str, quote: &str, said: Option<Said>) -> Point {
        Point {
            text: text.to_string(),
            quote: quote.to_string(),
            said,
        }
    }

    /// Where a quote from turn `index` of [`meeting`] was said.
    fn said(index: usize) -> Option<Said> {
        Some(Said {
            turn: index,
            start_ms: meeting()[index].start_ms,
        })
    }

    /// A model that shapes its reply: one canned reply for every call, and a
    /// record of what it was sent.
    struct Shaped {
        reply: std::result::Result<String, String>,
        sent: Mutex<Vec<(String, String, Shape)>>,
    }

    impl Shaped {
        fn replying(reply: &str) -> Self {
            Self {
                reply: Ok(reply.to_string()),
                sent: Mutex::new(Vec::new()),
            }
        }
    }

    impl ShapedModel for Shaped {
        fn ready(&self) -> bool {
            true
        }

        fn complete_shaped(&self, instructions: &str, text: &str, shape: &Shape) -> Result<String> {
            self.sent.lock().unwrap().push((
                instructions.to_string(),
                text.to_string(),
                shape.clone(),
            ));
            self.reply.clone().map_err(|message| failure(&message))
        }
    }

    /// The fields of the shape's action item record.
    fn action_fields(shape: &Shape) -> Vec<Field> {
        let Shape::Record { fields, .. } = shape else {
            panic!("the shape is not a record: {shape:?}");
        };
        let lists = fields
            .iter()
            .find(|field| field.name == "action_items")
            .expect("an action_items list");
        let Shape::List(item) = &lists.shape else {
            panic!("action_items is not a list");
        };
        let Shape::Record { fields, .. } = item.as_ref() else {
            panic!("an action item is not a record");
        };
        fields.clone()
    }

    #[test]
    fn a_shaped_reply_is_checked_item_by_item_with_owners_the_part_confirms() {
        let model = Shaped::replying(
            r#"{
                "key_points": [
                    {"text": "The parser ships Friday", "quote": "Aoife Byrne: We need to ship the parser by Friday."}
                ],
                "decisions": [
                    {"text": "Testing at the weekend", "quote": "we test the parser over the weekend"}
                ],
                "action_items": [
                    {"owner": "Brian", "text": "Test the parser", "quote": "Then we test the parser over the weekend."},
                    {"owner": "none", "text": "Write the release notes", "quote": "she will write the release notes"},
                    {"owner": "Ciara", "text": "Ship on Monday", "quote": "we will ship it on Monday for sure"}
                ]
            }"#,
        );

        let mut parts = summarise_shaped(&model, &meeting(), "", 10_000, &mut |_| {});

        assert_eq!(parts.len(), 1, "{parts:?}");
        let lists = parts.remove(0).lists.expect("the part was summarised");
        // The speaker's label at the start of the quote was taken off.
        assert_eq!(
            lists.key_points,
            vec![point(
                "The parser ships Friday",
                "We need to ship the parser by Friday.",
                said(0)
            )]
        );
        assert_eq!(lists.decisions.len(), 1);
        assert_eq!(
            lists.action_items,
            vec![
                ActionItem {
                    text: "Test the parser".to_string(),
                    quote: "Then we test the parser over the weekend.".to_string(),
                    owner: Some("Brian".to_string()),
                    said: said(1),
                },
                ActionItem {
                    text: "Write the release notes".to_string(),
                    quote: "she will write the release notes".to_string(),
                    owner: None,
                    said: said(2),
                },
            ]
        );
        assert_eq!(
            lists.dropped,
            vec![DroppedItem {
                section: Some(Section::ActionItems),
                line: "[Ciara] Ship on Monday \"we will ship it on Monday for sure\"".to_string(),
                cause: DropCause::Guard(DropReason::NotFound),
            }]
        );
    }

    #[test]
    fn the_shape_asks_for_an_owner_from_the_parts_speakers_only_when_it_has_names() {
        let named = Shaped::replying(r#"{"key_points":[],"decisions":[],"action_items":[]}"#);
        summarise_shaped(&named, &meeting(), "", 10_000, &mut |_| {});
        let sent = named.sent.lock().unwrap().clone();
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].0, INSTRUCTIONS);
        assert!(
            sent[0].1.starts_with("Aoife Byrne: We need to ship"),
            "{}",
            sent[0].1
        );
        let fields = action_fields(&sent[0].2);
        assert_eq!(
            fields
                .iter()
                .map(|field| field.name.as_str())
                .collect::<Vec<_>>(),
            ["owner", "text", "quote"]
        );
        assert_eq!(
            fields[0].shape,
            Shape::OneOf {
                name: "Owner".to_string(),
                choices: vec![
                    "Aoife Byrne".to_string(),
                    "Brian".to_string(),
                    "none".to_string()
                ],
            }
        );

        let unnamed = Shaped::replying(r#"{"key_points":[],"decisions":[],"action_items":[]}"#);
        let turns = vec![turn(
            None,
            0,
            4_000,
            "We need to ship the parser by Friday.",
        )];
        summarise_shaped(&unnamed, &turns, "", 10_000, &mut |_| {});
        let sent = unnamed.sent.lock().unwrap().clone();
        assert_eq!(
            action_fields(&sent[0].2)
                .iter()
                .map(|field| field.name.as_str())
                .collect::<Vec<_>>(),
            ["text", "quote"]
        );
    }

    /// Text comes before quote in every item record, pinned here rather than
    /// left to a tidy-up. With the quote first, Apple Intelligence copied each
    /// quote into the item's text instead of summarising: 10 of 10 items on a
    /// full 5,702-character part, measured on 2026-09-14.
    #[test]
    fn every_item_record_asks_for_its_text_before_its_quote() {
        let model = Shaped::replying(r#"{"key_points":[],"decisions":[],"action_items":[]}"#);
        summarise_shaped(&model, &meeting(), "", 10_000, &mut |_| {});
        let sent = model.sent.lock().unwrap().clone();

        let Shape::Record { fields, .. } = &sent[0].2 else {
            panic!("the shape is not a record");
        };
        assert_eq!(fields.len(), 3);
        for list in fields {
            let Shape::List(item) = &list.shape else {
                panic!("{} is not a list", list.name);
            };
            let Shape::Record {
                fields: item_fields,
                ..
            } = item.as_ref()
            else {
                panic!("an item of {} is not a record", list.name);
            };
            let order: Vec<&str> = item_fields
                .iter()
                .map(|field| field.name.as_str())
                .filter(|name| *name != "owner")
                .collect();
            assert_eq!(order, ["text", "quote"], "{}", list.name);
        }
    }

    #[test]
    fn a_speaker_labelled_none_keeps_the_action_items_they_own() {
        let model = Shaped::replying(
            r#"{"key_points": [], "decisions": [], "action_items": [
                {"owner": "none", "text": "Ship the parser", "quote": "We need to ship the parser by Friday."}
            ]}"#,
        );
        let turns = vec![turn(
            Some("none"),
            0,
            4_000,
            "We need to ship the parser by Friday.",
        )];

        let mut parts = summarise_shaped(&model, &turns, "", 10_000, &mut |_| {});

        let lists = parts.remove(0).lists.expect("the part was summarised");
        assert_eq!(lists.action_items.len(), 1, "{lists:?}");
        assert_eq!(lists.action_items[0].owner.as_deref(), Some("none"));
    }

    #[test]
    fn beside_a_speaker_labelled_none_the_model_can_still_say_no_owner() {
        let model = Shaped::replying(
            r#"{"key_points": [], "decisions": [], "action_items": [
                {"owner": "<no owner>", "text": "Ship the parser", "quote": "We need to ship the parser by Friday."}
            ]}"#,
        );
        let turns = vec![turn(
            Some("none"),
            0,
            4_000,
            "We need to ship the parser by Friday.",
        )];

        let mut parts = summarise_shaped(&model, &turns, "", 10_000, &mut |_| {});

        let sent = model.sent.lock().unwrap().clone();
        assert_eq!(
            action_fields(&sent[0].2)[0].shape,
            Shape::OneOf {
                name: "Owner".to_string(),
                choices: vec!["none".to_string(), "<no owner>".to_string()],
            }
        );
        let lists = parts.remove(0).lists.expect("the part was summarised");
        assert_eq!(lists.action_items.len(), 1, "{lists:?}");
        assert_eq!(lists.action_items[0].owner, None);
    }

    /// A model whose first reply stopped at its length limit, as the Apple
    /// adapter reports one, and whose later replies have nothing in them.
    struct CutFirst {
        calls: std::sync::atomic::AtomicUsize,
    }

    impl ShapedModel for CutFirst {
        fn ready(&self) -> bool {
            true
        }

        fn complete_shaped(&self, _: &str, _: &str, _: &Shape) -> Result<String> {
            use std::sync::atomic::Ordering;
            match self.calls.fetch_add(1, Ordering::Relaxed) {
                0 => Err(Error::ReplyCut {
                    backend: "apple-intelligence",
                    limit: 2_000,
                }),
                _ => Ok(r#"{"key_points":[],"decisions":[],"action_items":[]}"#.to_string()),
            }
        }
    }

    #[test]
    fn a_reply_cut_at_its_limit_fails_its_part_with_that_reason_and_not_the_others() {
        let model = CutFirst {
            calls: std::sync::atomic::AtomicUsize::new(0),
        };

        let parts = summarise_shaped(&model, &long_meeting(), "", 1_000, &mut |_| {});

        assert!(parts.len() > 1, "{parts:?}");
        assert!(
            matches!(
                parts[0].lists,
                Err(Error::ReplyCut {
                    backend: "apple-intelligence",
                    limit: 2_000
                })
            ),
            "{:?}",
            parts[0].lists
        );
        assert!(
            parts[1..].iter().all(|part| part.lists.is_ok()),
            "{parts:?}"
        );
    }

    #[test]
    fn a_reply_that_is_not_the_shape_asked_for_is_an_error_for_its_part() {
        let model = Shaped::replying("Key points\n- A point \"we need to ship the parser\"");

        let parts = summarise_shaped(&model, &meeting(), "", 10_000, &mut |_| {});

        let error = parts[0].lists.as_ref().unwrap_err();
        assert!(
            error.to_string().contains("not the shape asked for"),
            "{error}"
        );
    }

    #[test]
    fn a_plain_reply_quote_that_starts_with_its_speakers_label_is_kept_without_it() {
        let lists = only_part(
            "Key points\n\
             - Ship on Friday \"Aoife Byrne: We need to ship the parser by Friday.\"\n\
             Decisions\nNone.\nAction items\nNone.",
        );

        assert_eq!(
            lists.key_points,
            vec![point(
                "Ship on Friday",
                "We need to ship the parser by Friday.",
                said(0)
            )]
        );
        assert!(lists.dropped.is_empty(), "{lists:?}");
    }

    #[test]
    fn headings_are_found_in_several_styles() {
        let replies = [
            "## Key Points\n\
             - The parser ships Friday \"We need to ship the parser by Friday\"\n\
             **Decisions:**\n\
             - Testing is at the weekend \"Then we test the parser over the weekend\"\n\
             ACTION ITEMS\n\
             - Write the release notes \"she will write the release notes\"",
            "Key point:\n\
             - The parser ships Friday \"We need to ship the parser by Friday\"\n\
             # decisions\n\
             - Testing is at the weekend \"Then we test the parser over the weekend\"\n\
             __Action items__\n\
             - Write the release notes \"she will write the release notes\"",
        ];
        for reply in replies {
            let lists = only_part(reply);
            assert_eq!(
                lists,
                PartLists {
                    key_points: vec![point(
                        "The parser ships Friday",
                        "We need to ship the parser by Friday",
                        said(0)
                    )],
                    decisions: vec![point(
                        "Testing is at the weekend",
                        "Then we test the parser over the weekend",
                        said(1)
                    )],
                    action_items: vec![ActionItem {
                        text: "Write the release notes".to_string(),
                        quote: "she will write the release notes".to_string(),
                        owner: None,
                        said: said(2),
                    }],
                    dropped: Vec::new(),
                    assumed_empty: 0,
                    notes: NotesSent::default(),
                },
                "{reply}"
            );
        }
    }

    #[test]
    fn an_item_whose_quote_was_never_said_is_dropped() {
        let lists = only_part(
            "Key points\n\
             - The budget doubles \"we agreed to double the budget\"\n\
             - The parser ships Friday \"We need to ship the parser by Friday\"\n\
             Decisions\n\
             None.\n\
             Action items\n\
             None.",
        );
        assert_eq!(
            lists.key_points,
            vec![point(
                "The parser ships Friday",
                "We need to ship the parser by Friday",
                said(0)
            )]
        );
        assert_eq!(
            lists.dropped,
            vec![DroppedItem {
                section: Some(Section::KeyPoints),
                line: "- The budget doubles \"we agreed to double the budget\"".to_string(),
                cause: DropCause::Guard(DropReason::NotFound),
            }]
        );
    }

    #[test]
    fn a_quote_that_copies_a_speaker_label_after_its_start_is_dropped() {
        // A label at the very start is taken off; anywhere else it stays in the
        // quote, which is then not found.
        let lists = only_part(
            "Key points\n\
             - The deadline \"We need to ship the parser by Friday. Brian: Then we test the parser\"",
        );
        assert!(lists.key_points.is_empty(), "{lists:?}");
        assert_eq!(lists.dropped.len(), 1, "{lists:?}");
        assert_eq!(lists.dropped[0].section, Some(Section::KeyPoints));
        assert_eq!(
            lists.dropped[0].cause,
            DropCause::Guard(DropReason::NotFound)
        );
    }

    #[test]
    fn an_owner_is_taken_out_of_the_item_and_kept_only_when_the_part_confirms_it() {
        let lists = only_part(
            "Key points\nNone.\nDecisions\nNone.\nAction items\n\
             - [Aoife Byrne] Ship the parser \"We need to ship the parser by Friday\"\n\
             - [ciara] Write the release notes \"she will write the release notes\"\n\
             - [Dermot] Test the parser \"Then we test the parser over the weekend\"",
        );
        assert_eq!(
            lists.action_items,
            vec![
                // Speaks in the part; the name has a space in it.
                ActionItem {
                    text: "Ship the parser".to_string(),
                    quote: "We need to ship the parser by Friday".to_string(),
                    owner: Some("Aoife Byrne".to_string()),
                    said: said(0),
                },
                // "ciara" is not a speaker label in this part, so there is no
                // owner: an owner is confirmed only from the speaker labels.
                ActionItem {
                    text: "Write the release notes".to_string(),
                    quote: "she will write the release notes".to_string(),
                    owner: None,
                    said: said(2),
                },
                // Neither speaks nor is named: the item stays, the owner goes.
                ActionItem {
                    text: "Test the parser".to_string(),
                    quote: "Then we test the parser over the weekend".to_string(),
                    owner: None,
                    said: said(1),
                },
            ]
        );
        assert!(lists.dropped.is_empty(), "{lists:?}");
    }

    #[test]
    fn a_bracket_after_the_start_is_part_of_the_item_not_an_owner() {
        let lists = only_part(
            "Action items\n\
             - Ship [the new] parser \"We need to ship the parser by Friday\"",
        );
        assert_eq!(
            lists.action_items,
            vec![ActionItem {
                text: "Ship [the new] parser".to_string(),
                quote: "We need to ship the parser by Friday".to_string(),
                owner: None,
                said: said(0),
            }]
        );
    }

    #[test]
    fn an_empty_list_stays_empty_and_nothing_is_counted_as_dropped() {
        let lists = only_part(
            "Key points\n\
             - The parser ships Friday \"We need to ship the parser by Friday\"\n\
             Decisions\n\
             None.\n\
             Action items\n\
             - No action items were agreed.",
        );
        assert_eq!(lists.key_points.len(), 1, "{lists:?}");
        assert!(lists.decisions.is_empty(), "{lists:?}");
        assert!(lists.action_items.is_empty(), "{lists:?}");
        assert!(lists.dropped.is_empty(), "{lists:?}");
    }

    #[test]
    fn a_turn_longer_than_the_budget_is_split_at_sentence_ends() {
        let turns = vec![turn(
            Some("Aoife"),
            0,
            60_000,
            "We ship the parser on Friday. Then we test it over the weekend. \
             After that we write the notes. Then we tell everyone.",
        )];
        let model = Fake::replying(Vec::new());
        let parts = summarise(&model, &turns, "", 60, &mut |_| {});
        assert_eq!(
            model.sent_texts(),
            vec![
                "Aoife: We ship the parser on Friday.",
                "Aoife: Then we test it over the weekend.",
                "Aoife: After that we write the notes. Then we tell everyone.",
            ]
        );
        for text in model.sent_texts() {
            assert!(text.chars().count() <= 60, "{text}");
        }
        for part in &parts {
            assert_eq!((part.start_ms, part.end_ms), (0, 60_000));
        }
    }

    #[test]
    fn each_part_is_reported_as_it_starts_and_as_it_finishes_in_meeting_order() {
        let mut turns = meeting();
        turns.push(turn(Some("Brian"), 9_000, 12_000, "Agreed."));
        let model = Fake::replying(Vec::new());
        let mut heard = Vec::new();

        let parts = summarise(&model, &turns, "", 100, &mut |progress| {
            heard.push(progress)
        });

        assert_eq!(parts.len(), 2);
        assert_eq!(
            heard,
            vec![
                PartProgress::Started { part: 1, of: 2 },
                PartProgress::Finished { part: 1, of: 2 },
                PartProgress::Started { part: 2, of: 2 },
                PartProgress::Finished { part: 2, of: 2 },
            ]
        );
    }

    #[test]
    fn parts_come_back_in_meeting_order_each_checked_against_its_own_words() {
        let mut turns = meeting();
        turns.push(turn(Some("Brian"), 9_000, 12_000, "Agreed."));
        let model = Fake::replying(vec![
            Ok("Key points\n\
                - The parser ships Friday \"We need to ship the parser by Friday\""
                .to_string()),
            Ok("Key points\n\
                - Release notes are Ciara's \"she will write the release notes\"\n\
                - The parser ships Friday \"We need to ship the parser by Friday\""
                .to_string()),
        ]);
        let parts = summarise(&model, &turns, "", 100, &mut |_| {});

        assert_eq!(
            model.sent_texts(),
            vec![
                "Aoife Byrne: We need to ship the parser by Friday.\n\
                 Brian: Then we test the parser over the weekend.",
                "Aoife Byrne: Ciara said she will write the release notes.\n\
                 Brian: Agreed.",
            ]
        );
        assert_eq!(
            parts
                .iter()
                .map(|part| (part.start_ms, part.end_ms))
                .collect::<Vec<_>>(),
            vec![(0, 7_000), (7_000, 12_000)]
        );

        let first = parts[0].lists.as_ref().unwrap();
        assert_eq!(first.key_points.len(), 1);
        // The second part's reply repeats a quote from the first part, which
        // is not in the second part's words, so it is dropped there.
        let second = parts[1].lists.as_ref().unwrap();
        assert_eq!(
            second.key_points,
            vec![point(
                "Release notes are Ciara's",
                "she will write the release notes",
                said(2)
            )]
        );
        assert_eq!(second.dropped.len(), 1, "{second:?}");
        assert_eq!(
            second.dropped[0].cause,
            DropCause::Guard(DropReason::NotFound)
        );
    }

    #[test]
    fn a_failed_part_leaves_the_others_summarised() {
        let model = Fake::replying(vec![
            Ok("Key points\n- Deadline \"We need to ship the parser by Friday\"".to_string()),
            Err(failure("the request timed out")),
            Ok("Key points\n- Notes \"she will write the release notes\"".to_string()),
        ]);
        let parts = summarise(&model, &meeting(), "", 60, &mut |_| {});
        assert_eq!(parts.len(), 3, "{parts:?}");
        assert_eq!(parts[0].lists.as_ref().unwrap().key_points.len(), 1);
        let error = parts[1].lists.as_ref().unwrap_err();
        assert!(error.to_string().contains("timed out"), "{error}");
        assert_eq!(parts[2].lists.as_ref().unwrap().key_points.len(), 1);
    }

    #[test]
    fn a_model_that_is_not_ready_is_not_asked() {
        let model = Fake {
            ready: false,
            ..Fake::replying(Vec::new())
        };
        let parts = summarise(&model, &meeting(), "", 60, &mut |_| {});
        assert_eq!(parts.len(), 3);
        assert!(parts.iter().all(|part| part.lists.is_err()), "{parts:?}");
        assert!(model.sent_texts().is_empty());

        assert!(summarise(&model, &[], "", 60, &mut |_| {}).is_empty());
    }

    #[test]
    fn an_owner_confirmed_by_a_speaker_label_is_kept() {
        let lists = only_part(
            "Key points\nNone.\nDecisions\nNone.\nAction items\n\
             - [Aoife Byrne] Ship the parser \"We need to ship the parser by Friday\"",
        );
        assert_eq!(
            lists.action_items,
            vec![ActionItem {
                text: "Ship the parser".to_string(),
                quote: "We need to ship the parser by Friday".to_string(),
                owner: Some("Aoife Byrne".to_string()),
                said: said(0),
            }]
        );
    }

    #[test]
    fn an_owner_confirmed_from_a_speaker_label_even_when_named_by_first_name_only() {
        let lists = only_part(
            "Key points\nNone.\nDecisions\nNone.\nAction items\n\
             - [Aoife] Ship the parser \"We need to ship the parser by Friday\"",
        );
        assert_eq!(
            lists.action_items,
            vec![ActionItem {
                text: "Ship the parser".to_string(),
                quote: "We need to ship the parser by Friday".to_string(),
                owner: Some("Aoife".to_string()),
                said: said(0),
            }]
        );
    }

    #[test]
    fn a_full_name_said_only_in_speech_and_not_a_speaker_label_gives_no_owner() {
        // "Priya Shah" is a full name said in the transcript, but nobody in
        // the part speaks under that label, so there is no owner: only a
        // speaker label can confirm one now.
        let turns = vec![turn(
            Some("Brian"),
            0,
            4_000,
            "Let's ask Priya Shah to send the notes after the call.",
        )];
        let model = Fake::replying(vec![Ok(
            "Key points\nNone.\nDecisions\nNone.\nAction items\n\
             - [Priya Shah] Send the notes \"ask Priya Shah to send the notes\""
                .to_string(),
        )]);
        let parts = summarise(&model, &turns, "", 10_000, &mut |_| {});
        let lists = parts[0].lists.as_ref().unwrap();
        assert_eq!(lists.action_items.len(), 1, "the item is kept: {lists:?}");
        assert_eq!(lists.action_items[0].owner, None, "{lists:?}");
    }

    #[test]
    fn a_day_a_place_and_a_pronoun_bracketed_as_owner_give_no_owner() {
        // Each bracketed name is said in the speech, capitalised, as the
        // review found them -- [Project Atlas] and [New York] passed the old
        // full-name check that way -- and none is a speaker label in the
        // part, so none is confirmed.
        let turns = vec![
            turn(
                Some("Aoife Byrne"),
                0,
                4_000,
                "We need Project Atlas to ship the parser by Friday.",
            ),
            turn(
                Some("Brian"),
                4_000,
                8_000,
                "The New York team will write the release notes.",
            ),
        ];
        let model = Fake::replying(vec![Ok(
            "Key points\nNone.\nDecisions\nNone.\nAction items\n\
             - [Friday] Ship the parser \"ship the parser by Friday\"\n\
             - [Project Atlas] Ship the parser \"We need Project Atlas to ship\"\n\
             - [New York] Write the notes \"The New York team will write\"\n\
             - [We] Ship the parser \"need Project Atlas to ship the\""
                .to_string(),
        )]);
        let parts = summarise(&model, &turns, "", 10_000, &mut |_| {});
        let lists = parts[0].lists.as_ref().unwrap();
        assert_eq!(lists.action_items.len(), 4, "every item is kept: {lists:?}");
        for item in &lists.action_items {
            assert_eq!(item.owner, None, "{item:?}");
        }
    }

    #[test]
    fn a_name_stitched_across_a_turn_boundary_gives_no_owner() {
        // "...loop in Priya." ends one turn and "Kildare has..." starts the
        // next, spoken by a different, unrelated speaker. Neither speaker's
        // label is "Priya Kildare", so there is no owner.
        let turns = vec![
            turn(Some("Aoife Byrne"), 0, 4_000, "Let's loop in Priya."),
            turn(
                Some("Brian"),
                4_000,
                8_000,
                "Kildare has the context for this.",
            ),
        ];
        let model = Fake::replying(vec![Ok(
            "Key points\nNone.\nDecisions\nNone.\nAction items\n\
             - [Priya Kildare] Send the notes \"loop in Priya Kildare has\""
                .to_string(),
        )]);
        let parts = summarise(&model, &turns, "", 10_000, &mut |_| {});
        let lists = parts[0].lists.as_ref().unwrap();
        assert_eq!(lists.action_items[0].owner, None, "{lists:?}");
    }

    #[test]
    fn a_name_shared_by_two_speakers_is_still_confirmed() {
        let turns = vec![
            turn(
                Some("Aoife Byrne"),
                0,
                4_000,
                "We need to ship the parser by Friday.",
            ),
            turn(
                Some("Aoife Walsh"),
                4_000,
                8_000,
                "Then we test the parser over the weekend.",
            ),
        ];
        let model = Fake::replying(vec![Ok(
            "Key points\nNone.\nDecisions\nNone.\nAction items\n\
             - [Aoife] Ship the parser \"We need to ship the parser by Friday\""
                .to_string(),
        )]);
        let parts = summarise(&model, &turns, "", 10_000, &mut |_| {});
        let lists = parts[0].lists.as_ref().unwrap();
        assert_eq!(
            lists.action_items,
            vec![ActionItem {
                text: "Ship the parser".to_string(),
                quote: "We need to ship the parser by Friday".to_string(),
                owner: Some("Aoife".to_string()),
                said: said(0),
            }]
        );
    }

    #[test]
    fn headings_are_found_with_numbers_extra_words_and_a_lookalike_is_rejected() {
        let lists = only_part(
            "1. Key points\n\
             - The parser ships Friday \"We need to ship the parser by Friday\"\n\
             Decisionsmaking\n\
             - Testing is at the weekend \"Then we test the parser over the weekend\"\n\
             Action Items Discussed\n\
             - Write the release notes \"she will write the release notes\"",
        );
        // "Decisionsmaking" is not a heading, so the current section (Key
        // points, from the numbered heading before it) does not change: the
        // stray line and the item that follows it both stay under Key
        // points, and Decisions never receives anything.
        assert_eq!(
            lists.key_points,
            vec![
                point(
                    "The parser ships Friday",
                    "We need to ship the parser by Friday",
                    said(0)
                ),
                point(
                    "Testing is at the weekend",
                    "Then we test the parser over the weekend",
                    said(1)
                ),
            ]
        );
        assert!(lists.decisions.is_empty(), "{lists:?}");
        assert_eq!(
            lists.action_items,
            vec![ActionItem {
                text: "Write the release notes".to_string(),
                quote: "she will write the release notes".to_string(),
                owner: None,
                said: said(2),
            }]
        );
        assert_eq!(
            lists.dropped,
            vec![DroppedItem {
                section: Some(Section::KeyPoints),
                line: "Decisionsmaking".to_string(),
                cause: DropCause::Guard(DropReason::NoQuote),
            }]
        );
    }

    #[test]
    fn a_heading_with_from_the_meeting_suffix_is_recognised() {
        let lists = only_part(
            "Key points from the meeting\n\
             - The parser ships Friday \"We need to ship the parser by Friday\"\n\
             Decisions\nNone.\nAction items\nNone.",
        );
        assert_eq!(lists.key_points.len(), 1, "{lists:?}");
    }

    #[test]
    fn a_sentence_ending_in_a_full_stop_is_never_a_heading_even_first_in_a_section() {
        // Repro: heading("Decisions were made to ship.") used to return
        // Some(Decisions). A line ending in sentence punctuation is a
        // sentence, not a heading, however it starts.
        let lists = only_part(
            "Key points\nNone.\n\
             Decisions\n\
             Decisions were made to ship.\n\
             - Testing is at the weekend \"Then we test the parser over the weekend\"\n\
             Action items\nNone.",
        );
        assert_eq!(
            lists.decisions,
            vec![point(
                "Testing is at the weekend",
                "Then we test the parser over the weekend",
                said(1)
            )]
        );
        assert_eq!(
            lists.dropped,
            vec![DroppedItem {
                section: Some(Section::Decisions),
                line: "Decisions were made to ship.".to_string(),
                cause: DropCause::Guard(DropReason::NoQuote),
            }]
        );
    }

    #[test]
    fn a_sentence_ending_in_a_full_stop_in_the_middle_of_a_section_is_dropped_items_around_it_stay()
    {
        let lists = only_part(
            "Key points\nNone.\n\
             Decisions\n\
             - The parser ships Friday \"We need to ship the parser by Friday\"\n\
             Decisions were made to ship.\n\
             - Testing is at the weekend \"Then we test the parser over the weekend\"\n\
             Action items\nNone.",
        );
        assert_eq!(
            lists.decisions,
            vec![
                point(
                    "The parser ships Friday",
                    "We need to ship the parser by Friday",
                    said(0)
                ),
                point(
                    "Testing is at the weekend",
                    "Then we test the parser over the weekend",
                    said(1)
                ),
            ]
        );
        assert_eq!(
            lists.dropped,
            vec![DroppedItem {
                section: Some(Section::Decisions),
                line: "Decisions were made to ship.".to_string(),
                cause: DropCause::Guard(DropReason::NoQuote),
            }]
        );
    }

    #[test]
    fn headings_stay_recognised_under_the_new_word_count_and_punctuation_rules() {
        let lists = only_part(
            "Key points from the meeting\n\
             - The parser ships Friday \"We need to ship the parser by Friday\"\n\
             Decisions\nNone.\n\
             Action items:\n\
             - Write the release notes \"she will write the release notes\"",
        );
        assert_eq!(lists.key_points.len(), 1, "{lists:?}");
        assert_eq!(lists.action_items.len(), 1, "{lists:?}");
    }

    #[test]
    fn a_heading_phrase_line_over_six_words_is_not_a_heading() {
        // Seven words, no closing punctuation: a sentence, not a heading.
        assert_eq!(heading("Key points we agreed on this week"), None);
        // Six words is still within the limit.
        assert_eq!(
            heading("Key points we agreed this week"),
            Some(Section::KeyPoints)
        );
    }

    #[test]
    fn a_heading_phrase_not_at_the_start_of_the_line_is_not_recognised() {
        // Accepted limit of the prefix rule: the heading phrase must start
        // the line, so "Next steps / action items" is not read as a heading.
        assert_eq!(heading("Next steps / action items"), None);
    }

    #[test]
    fn a_short_unpunctuated_line_starting_with_the_phrase_is_read_as_a_heading() {
        // Accepted limit of the prefix rule, the other way: six words or
        // fewer with no end punctuation reads as a heading even when it
        // names who agreed it, not just what follows.
        assert_eq!(
            heading("Action items agreed by the team"),
            Some(Section::ActionItems)
        );
    }

    #[test]
    fn lines_before_the_first_heading_are_dropped_as_outside_the_sections() {
        let lists = only_part(
            "Here is a stray line before any heading.\n\
             Key points\n\
             - The parser ships Friday \"We need to ship the parser by Friday\"\n\
             Decisions\nNone.\nAction items\nNone.",
        );
        assert_eq!(
            lists.dropped,
            vec![DroppedItem {
                section: None,
                line: "Here is a stray line before any heading.".to_string(),
                cause: DropCause::OutsideSections,
            }]
        );
    }

    #[test]
    fn a_line_treated_as_an_empty_list_is_counted_as_assumed_empty() {
        let lists = only_part(
            "Key points\n\
             - The parser ships Friday \"We need to ship the parser by Friday\"\n\
             Decisions\n\
             None.\n\
             Action items\n\
             - No action items were agreed.",
        );
        assert_eq!(lists.assumed_empty, 2, "{lists:?}");
        assert!(lists.dropped.is_empty(), "{lists:?}");
    }

    #[test]
    fn each_part_is_sent_with_the_instructions_and_its_speaker_labels() {
        let mut turns = meeting();
        turns.push(turn(None, 9_000, 10_000, "Right, thanks everyone."));
        let model = Fake::replying(Vec::new());
        summarise(&model, &turns, "", 10_000, &mut |_| {});

        let sent = model.sent.lock().unwrap().clone();
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].0, INSTRUCTIONS);
        assert_eq!(
            sent[0].1,
            "Aoife Byrne: We need to ship the parser by Friday.\n\
             Brian: Then we test the parser over the weekend.\n\
             Aoife Byrne: Ciara said she will write the release notes.\n\
             Right, thanks everyone."
        );
        assert!(
            INSTRUCTIONS.contains("- [Owner] What they will do \"a quote of at least four words\"")
        );
    }

    #[test]
    fn every_drop_cause_and_section_has_a_name_and_every_cause_a_sentence() {
        let causes = [
            DropCause::Guard(DropReason::NoQuote),
            DropCause::Guard(DropReason::TooShort),
            DropCause::Guard(DropReason::NotFound),
            DropCause::OutsideSections,
        ];

        let names: Vec<&str> = causes.iter().map(|cause| cause.name()).collect();

        assert_eq!(
            names,
            ["no_quote", "too_short", "not_found", "outside_sections"]
        );
        assert!(causes
            .iter()
            .all(|cause| !cause.explain().trim().is_empty()));
        // The sentence names the guard's own minimum.
        assert_eq!(crate::summary::MIN_QUOTE_WORDS, 4);
        assert!(DropCause::Guard(DropReason::TooShort)
            .explain()
            .contains("fewer than four words"));
        assert_eq!(
            [Section::KeyPoints, Section::Decisions, Section::ActionItems].map(Section::name),
            ["key_points", "decisions", "action_items"]
        );
    }

    // Where a quote was said, on the invented long meeting and its answer key.

    const LONG_MEETING: &str = include_str!("../../../fixtures/long-meeting.vtt");
    const LONG_MEETING_KEY: &str = include_str!("../../../fixtures/long-meeting.key.json");

    fn long_meeting() -> Vec<Turn> {
        crate::vtt::parse(LONG_MEETING)
            .expect("the fixture is WebVTT")
            .turns()
    }

    /// A cue start as the VTT and the answer key write it, "00:01:52.000",
    /// in milliseconds.
    fn ms(time: &str) -> u64 {
        let (hms, millis) = time.split_once('.').expect("a time with milliseconds");
        let seconds = hms
            .split(':')
            .map(|part| part.parse::<u64>().expect("a number"))
            .fold(0, |total, part| total * 60 + part);
        seconds * 1_000 + millis.parse::<u64>().expect("milliseconds")
    }

    /// An item for a shaped reply: an action item when it has an owner.
    fn item(owner: Option<&str>, text: &str, quote: &str) -> serde_json::Value {
        match owner {
            Some(owner) => serde_json::json!({"owner": owner, "text": text, "quote": quote}),
            None => serde_json::json!({"text": text, "quote": quote}),
        }
    }

    /// Every item kept from the long meeting, cut at `budget`, when the model
    /// replies with `key_points` and `action_items` for every part: each
    /// item's text and where its quote was said, in meeting order.
    fn said_on_long_meeting(
        key_points: &[serde_json::Value],
        action_items: &[serde_json::Value],
        budget: usize,
    ) -> Vec<(String, Said)> {
        let reply = serde_json::json!({
            "key_points": key_points,
            "decisions": [],
            "action_items": action_items,
        });
        let model = Shaped::replying(&reply.to_string());
        let parts = summarise_shaped(&model, &long_meeting(), "", budget, &mut |_| {});
        let mut said = Vec::new();
        for part in parts {
            let lists = part.lists.expect("the part was summarised");
            said.extend(
                lists
                    .key_points
                    .into_iter()
                    .map(|p| (p.text, p.said.expect("said in the transcript"))),
            );
            said.extend(
                lists
                    .action_items
                    .into_iter()
                    .map(|a| (a.text, a.said.expect("said in the transcript"))),
            );
        }
        said
    }

    /// The whole meeting in one part, and cut into many.
    const BUDGETS: [usize; 2] = [10_000, 1_000];

    /// The misattributed quotes measured on this meeting: each is genuine
    /// transcript text from a turn that is not the one its item is about. The
    /// location is the turn where the words were really said, which is what
    /// lets a reader see the mismatch in one click. Nothing here judges
    /// whether the quote supports the item.
    #[test]
    fn a_misattributed_quote_is_placed_where_its_words_were_really_said() {
        // (owner, item text, quote, the cue where the words are, its speaker)
        let cases = [
            // The release notes item quotes Brian's later turn, not his
            // "I will write the release notes by Friday…".
            (
                Some("Brian Walsh"),
                "Write the release notes by Friday and send them to the whole team.",
                "I will put it in the first paragraph, not at the bottom. Do we keep the old parser around",
                "00:01:52.000",
                "Brian Walsh",
            ),
            // Brian's task, quoting Aoife's instruction, which runs on into the
            // next topic.
            (
                Some("Brian Walsh"),
                "Add the setting and the test this week, before the release candidate.",
                "Add the setting and the test this week, before the release candidate. Now the install guide. I read the draft on Tuesday.",
                "00:02:38.000",
                "Aoife Byrne",
            ),
            // The checksums task quoting Brian's lead-up, not Aoife's "Yes, add
            // the checksums to the script on Monday…".
            (
                Some("Brian Walsh"),
                "Add the checksums to the script on Monday, before the release candidate.",
                "I can add that to the script, but not this week, not with the setting and the test. Could it wait for the release candidate on Monday?",
                "00:08:30.000",
                "Brian Walsh",
            ),
            // A key point quoting the turn after its own (the key's trap): the
            // crash is at 00:00:45, the quote is Aoife's reply.
            (
                None,
                "The Windows build still crashes when a path has a space in it.",
                "Then the Windows build is not part of this release.",
                "00:01:04.000",
                "Aoife Byrne",
            ),
        ];
        let turns = long_meeting();
        let key_points: Vec<_> = cases
            .iter()
            .filter(|case| case.0.is_none())
            .map(|(owner, text, quote, ..)| item(*owner, text, quote))
            .collect();
        let action_items: Vec<_> = cases
            .iter()
            .filter(|case| case.0.is_some())
            .map(|(owner, text, quote, ..)| item(*owner, text, quote))
            .collect();

        for budget in BUDGETS {
            let said = said_on_long_meeting(&key_points, &action_items, budget);
            assert_eq!(said.len(), cases.len(), "budget {budget}: {said:?}");
            for (_, text, quote, cue, speaker) in cases {
                let (_, at) = said
                    .iter()
                    .find(|(kept, _)| kept == text)
                    .unwrap_or_else(|| panic!("{text} was kept"));
                assert_eq!(at.start_ms, ms(cue), "budget {budget}: {text}");
                assert_eq!(turns[at.turn].speaker.as_deref(), Some(speaker), "{text}");
                // The turn it names is the one in the transcript with those
                // words, read straight from the VTT.
                assert_eq!(turns[at.turn].start_ms, at.start_ms, "{text}");
                assert!(turns[at.turn].text.contains(quote), "{text}");
            }
        }
    }

    #[test]
    fn a_quote_from_the_supporting_turn_is_placed_at_the_turn_the_key_names() {
        let key: serde_json::Value =
            serde_json::from_str(LONG_MEETING_KEY).expect("the key is JSON");
        let entry = |list: &str, id: &str| -> (String, u64) {
            let entry = key[list]
                .as_array()
                .expect("a list")
                .iter()
                .find(|entry| entry["id"] == id)
                .unwrap_or_else(|| panic!("{id} is in the key"));
            (
                entry["text"].as_str().expect("text").to_string(),
                ms(entry["support"][0].as_str().expect("a supporting turn")),
            )
        };
        // Quotes copied from each item's first supporting turn.
        let (a1, a1_at) = entry("action_items", "A1");
        let (a9, a9_at) = entry("action_items", "A9");
        let (k9, k9_at) = entry("key_points", "K9");
        let action_items = [
            item(
                Some("Brian Walsh"),
                &a1,
                "I will write the release notes by Friday and send them to the whole team",
            ),
            item(
                Some("Aoife Byrne"),
                &a9,
                "I can take the queue in the mornings",
            ),
        ];
        let key_points = [item(
            None,
            &k9,
            "We published them by hand last time and one of them was wrong",
        )];

        for budget in BUDGETS {
            let said = said_on_long_meeting(&key_points, &action_items, budget);
            let at = |text: &str| {
                said.iter()
                    .find(|(kept, _)| kept == text)
                    .map(|(_, said)| said.start_ms)
            };
            assert_eq!(at(&a1), Some(a1_at), "budget {budget}");
            assert_eq!(at(&a9), Some(a9_at), "budget {budget}");
            assert_eq!(at(&k9), Some(k9_at), "budget {budget}");
        }
    }

    #[test]
    fn a_quote_said_twice_in_the_meeting_is_placed_where_it_is_first_said() {
        let turns = long_meeting();
        // Said by Aoife at 00:04:12 and again in her recap at 00:06:17.
        let quote = "the release candidate on Monday morning";
        let saying: Vec<u64> = turns
            .iter()
            .filter(|turn| turn.text.contains(quote))
            .map(|turn| turn.start_ms)
            .collect();
        assert_eq!(saying, [ms("00:04:12.000"), ms("00:06:17.000")]);

        let said = said_on_long_meeting(
            &[item(
                None,
                "The release candidate is on Monday morning.",
                quote,
            )],
            &[],
            10_000,
        );

        assert_eq!(said.len(), 1, "{said:?}");
        assert_eq!(said[0].1.start_ms, ms("00:04:12.000"));
        assert_eq!(turns[said[0].1.turn].start_ms, ms("00:04:12.000"));
    }

    #[test]
    fn a_quote_that_runs_from_one_turn_into_the_next_is_placed_where_it_starts() {
        // The end of Aoife's turn at 00:04:44 and the start of Brian's at
        // 00:05:01.
        let quote = "the screenshots will take time. I can take the afternoons";
        let said = said_on_long_meeting(
            &[item(None, "The queue is split between them.", quote)],
            &[],
            10_000,
        );

        assert_eq!(said.len(), 1, "{said:?}");
        assert_eq!(said[0].1.start_ms, ms("00:04:44.000"));
        assert_eq!(long_meeting()[said[0].1.turn].start_ms, ms("00:04:44.000"));
    }

    #[test]
    fn a_plain_reply_places_each_quote_in_its_turn_with_that_turns_start() {
        let lists = only_part(
            "Key points\n\
             - Testing at the weekend \"we test the parser over the weekend\"\n\
             Decisions\n\
             - Friday \"We need to ship the parser by Friday\"\n\
             Action items\n\
             - [Aoife Byrne] Notes \"she will write the release notes\"",
        );

        assert_eq!(lists.key_points[0].said, said(1));
        assert_eq!(lists.decisions[0].said, said(0));
        assert_eq!(lists.action_items[0].said, said(2));
        assert_eq!(
            said(1),
            Some(Said {
                turn: 1,
                start_ms: 4_000,
            })
        );
    }

    /// Where a quote that starts on word `at` of [`meeting`]'s one part is
    /// said. Turn 0, "We need to ship the parser by Friday.", is words 0 to 7;
    /// turn 1 starts at word 8 with "Then".
    fn said_at_word(quote: &str, at: usize) -> Option<Said> {
        let lists = only_part(&format!("Key points\n- Point \"{quote}\""));
        assert_eq!(lists.key_points.len(), 1, "{lists:?}");
        let point = crate::summary::check_point(
            &pieces(
                &meeting()
                    .iter()
                    .map(|t| t.text.as_str())
                    .collect::<Vec<_>>()
                    .join(" "),
            ),
            &[],
            "Point",
            quote,
        )
        .expect("the quote is found");
        assert_eq!(point.at, at, "{quote}");
        lists.key_points[0].said.clone()
    }

    #[test]
    fn a_quote_that_starts_on_a_turns_last_word_is_placed_in_that_turn() {
        assert_eq!(said_at_word("Friday. Then we test", 7), said(0));
    }

    #[test]
    fn a_quote_that_starts_on_a_turns_first_word_is_placed_in_that_turn() {
        assert_eq!(said_at_word("Then we test the parser", 8), said(1));
    }

    #[test]
    fn a_turn_cut_into_lines_places_a_quote_in_that_turn() {
        // Too long for one part: the second turn is cut at its sentence ends,
        // and every piece keeps its turn and the turn's start.
        let turns = vec![
            turn(
                Some("Aoife Byrne"),
                0,
                4_000,
                "We need to ship the parser by Friday.",
            ),
            turn(
                Some("Brian"),
                4_000,
                9_000,
                "First sentence of a long turn. Then we test the parser over the weekend.",
            ),
        ];
        // Three parts at 60: the first turn, then each sentence of the second.
        let model = Fake::replying(vec![
            Ok(String::new()),
            Ok(String::new()),
            Ok("Key points\n- Weekend \"we test the parser over the weekend\"".to_string()),
        ]);

        let parts = summarise(&model, &turns, "", 60, &mut |_| {});
        assert_eq!(parts.len(), 3, "{parts:?}");

        let kept: Vec<Option<Said>> = parts
            .into_iter()
            .flat_map(|part| part.lists.expect("summarised").key_points)
            .map(|point| point.said)
            .collect();
        assert_eq!(
            kept,
            [Some(Said {
                turn: 1,
                start_ms: 4_000,
            })]
        );
    }

    // The person's notes.

    const NOTES: &str =
        "Priya will send the invoice on Monday.\nBudget is capped at ten thousand euro.";

    /// What `meeting()` is sent as one part, with no notes.
    const MEETING_SENT: &str = "Aoife Byrne: We need to ship the parser by Friday.\n\
        Brian: Then we test the parser over the weekend.\n\
        Aoife Byrne: Ciara said she will write the release notes.";

    fn only_part_with_notes(reply: &str, notes: &str) -> PartLists {
        let model = Fake::replying(vec![Ok(reply.to_string())]);
        let mut parts = summarise(&model, &meeting(), notes, 10_000, &mut |_| {});
        assert_eq!(parts.len(), 1, "{parts:?}");
        parts.remove(0).lists.expect("the part was summarised")
    }

    #[test]
    fn no_notes_send_exactly_what_was_always_sent_and_return_what_was_always_returned() {
        let reply =
            "Key points\n- The parser ships Friday \"We need to ship the parser by Friday\"\n\
                     Decisions\nNone.\nAction items\nNone.";
        let shaped_reply = r#"{"key_points": [{"text": "Ships Friday", "quote": "We need to ship the parser by Friday"}],
            "decisions": [], "action_items": []}"#;
        let mut plain_results = Vec::new();
        let mut shaped_results = Vec::new();
        let mut shapes = Vec::new();
        for notes in ["", "   \n\t "] {
            let model = Fake::replying(vec![Ok(reply.to_string())]);
            let parts = summarise(&model, &meeting(), notes, 10_000, &mut |_| {});
            let sent = model.sent.lock().unwrap().clone();
            assert_eq!(
                sent,
                vec![(INSTRUCTIONS.to_string(), MEETING_SENT.to_string())]
            );
            plain_results.push(parts[0].lists.as_ref().unwrap().clone());

            let model = Shaped::replying(shaped_reply);
            let parts = summarise_shaped(&model, &meeting(), notes, 10_000, &mut |_| {});
            let sent = model.sent.lock().unwrap().clone();
            assert_eq!(sent[0].0, INSTRUCTIONS);
            assert_eq!(sent[0].1, MEETING_SENT);
            shapes.push(sent[0].2.clone());
            shaped_results.push(parts[0].lists.as_ref().unwrap().clone());
        }
        assert_eq!(plain_results[0], plain_results[1]);
        assert_eq!(shaped_results[0], shaped_results[1]);
        assert_eq!(shapes[0], shapes[1]);
        for lists in plain_results.iter().chain(&shaped_results) {
            assert_eq!(lists.notes, NotesSent::default());
            assert_eq!(lists.key_points.len(), 1, "{lists:?}");
            assert_eq!(lists.key_points[0].said, said(0));
        }
        // The shape's quote field still says the transcript only.
        let described = format!("{:?}", shapes[0]);
        assert!(!described.contains("notes"), "{described}");
    }

    #[test]
    fn notes_go_after_the_transcript_which_is_sent_as_it_always_was() {
        let model = Fake::replying(vec![Ok(String::new())]);
        summarise(
            &model,
            &meeting(),
            &format!("  {NOTES}\n"),
            10_000,
            &mut |_| {},
        );

        let sent = model.sent.lock().unwrap().clone();
        let (instructions, text) = &sent[0];
        assert_eq!(text, &format!("{MEETING_SENT}\n\n{NOTES_HEADING}\n{NOTES}"));
        assert!(instructions.starts_with("You summarise one part of a meeting"));
        assert!(instructions.contains(NOTES_HEADING), "{instructions}");
        assert!(
            instructions.ends_with("- Write nothing else."),
            "{instructions}"
        );
        let rules_at = instructions.find(NOTES_RULES).expect("the notes rules");
        assert_eq!(
            instructions.find(LAST_RULE),
            Some(rules_at + NOTES_RULES.len()),
            "the rules sit right before the last rule"
        );
        assert!(
            instructions.contains("A flagged or starred note always gets one."),
            "{instructions}"
        );
        assert!(
            instructions.contains(
                "If a note's fact was also said in the call, quote the transcript, not the notes."
            ),
            "{instructions}"
        );
        assert!(
            instructions.contains("Items from the notes have no owner."),
            "{instructions}"
        );
        assert_ne!(instructions, INSTRUCTIONS);
    }

    #[test]
    fn a_quote_in_both_the_transcript_and_the_notes_is_the_transcripts() {
        let notes = "We need to ship the parser by Friday, said Aoife.";
        let lists = only_part_with_notes(
            "Key points\n- The parser ships Friday \"We need to ship the parser by Friday\"",
            notes,
        );
        assert_eq!(
            lists.key_points,
            vec![point(
                "The parser ships Friday",
                "We need to ship the parser by Friday",
                said(0)
            )]
        );
    }

    #[test]
    fn an_item_whose_quote_is_only_in_the_notes_is_kept_and_marked_as_from_them() {
        let lists = only_part_with_notes(
            "Key points\n- Budget is capped \"Budget is capped at ten thousand euro\"\n\
             Decisions\nNone.\nAction items\nNone.",
            NOTES,
        );
        assert_eq!(
            lists.key_points,
            vec![point(
                "Budget is capped",
                "Budget is capped at ten thousand euro",
                None
            )]
        );
        assert!(lists.dropped.is_empty(), "{lists:?}");
        assert_eq!(lists.assumed_empty, 2);
        assert_eq!(
            lists.notes,
            NotesSent {
                text: NOTES.to_string(),
                shortened: false
            }
        );
    }

    #[test]
    fn items_from_the_transcript_and_the_notes_keep_the_order_the_model_wrote_them() {
        let lists = only_part_with_notes(
            "Key points\n\
             - First \"Budget is capped at ten thousand euro\"\n\
             - Second \"We need to ship the parser by Friday\"\n\
             - Third \"Priya will send the invoice on Monday\"",
            NOTES,
        );
        let said_of: Vec<bool> = lists.key_points.iter().map(|p| p.said.is_some()).collect();
        let texts: Vec<&str> = lists.key_points.iter().map(|p| p.text.as_str()).collect();
        assert_eq!(texts, ["First", "Second", "Third"]);
        assert_eq!(said_of, [false, true, false]);
    }

    #[test]
    fn a_quote_in_neither_is_dropped_for_the_cause_it_has_today() {
        let reply = "Key points\n- Invented \"The moon is made of green cheese\"\n\
                     - Short \"too few words\"\n- Bare";
        let without = only_part_with_notes(reply, "");
        let with = only_part_with_notes(reply, NOTES);
        assert_eq!(with.dropped, without.dropped);
        assert_eq!(
            with.dropped.iter().map(|d| d.cause).collect::<Vec<_>>(),
            [
                DropCause::Guard(DropReason::NotFound),
                DropCause::Guard(DropReason::TooShort),
                DropCause::Guard(DropReason::NoQuote)
            ]
        );
        assert!(with.key_points.is_empty());
    }

    #[test]
    fn the_quote_rule_names_the_notes_minimum_only_for_a_part_sent_notes() {
        let with = instructions(&NotesSent {
            text: NOTES.to_string(),
            shortened: false,
        });
        assert!(
            with.contains("one quote of at least four words, copied exactly from the transcript, or at least three words, copied exactly from the person's notes, inside double quotes"),
            "{with}"
        );
        assert_eq!(instructions(&NotesSent::default()), INSTRUCTIONS);
    }

    #[test]
    fn an_item_repeating_an_earlier_items_quote_or_source_is_dropped_silently_in_plain_text() {
        let lists = only_part_with_notes(
            "Key points\n\
             - First \"We need to ship the parser by Friday\"\n\
             - Again \"we  need to SHIP the parser by friday\"\n\
             - Other \"Then we test the parser over the weekend\"\n\
             - Note \"send the invoice\"\n\
             - Note again \"Send the invoice\"\n\
             Decisions\n- Also \"Ciara said she will write the release notes\"",
            NOTES,
        );
        let texts = |points: &[Point]| points.iter().map(|p| p.text.clone()).collect::<Vec<_>>();
        assert_eq!(texts(&lists.key_points), ["First", "Other", "Note"]);
        assert_eq!(texts(&lists.decisions), ["Also"], "each list on its own");
        assert!(lists.dropped.is_empty(), "{lists:?}");
    }

    #[test]
    fn an_item_repeating_an_earlier_items_quote_or_source_is_dropped_silently_when_shaped() {
        let model = Shaped::replying(
            r#"{"key_points": [
                {"text": "First", "quote": "We need to ship the parser by Friday"},
                {"text": "Again", "quote": "we need to SHIP the parser by friday"},
                {"text": "Other", "quote": "Then we test the parser over the weekend"},
                {"text": "Note", "quote": "send the invoice"},
                {"text": "Note again", "quote": "Send  the invoice"}
            ], "decisions": [], "action_items": [
                {"owner": "Brian", "text": "Act", "quote": "Ciara said she will write the release notes"},
                {"owner": "Brian", "text": "Act again", "quote": "Ciara said she will write the release notes"}
            ]}"#,
        );
        let mut parts = summarise_shaped(&model, &meeting(), NOTES, 10_000, &mut |_| {});
        let lists = parts.remove(0).lists.unwrap();
        let texts: Vec<&str> = lists.key_points.iter().map(|p| p.text.as_str()).collect();
        assert_eq!(texts, ["First", "Other", "Note"]);
        assert_eq!(lists.action_items.len(), 1, "{lists:?}");
        assert!(lists.dropped.is_empty(), "{lists:?}");
    }

    #[test]
    fn a_fact_listed_in_several_lists_stays_in_the_heaviest_only_in_plain_text() {
        let lists = only_part_with_notes(
            "Key points\n\
             - KP all \"We need to ship the parser by Friday\"\n\
             - KP two \"Then we test the parser over the weekend\"\n\
             - KP own \"Ciara said she will write the release notes\"\n\
             - KP note \"send the invoice\"\n\
             Decisions\n\
             - D all \"We need to ship the parser by Friday\"\n\
             - D two \"then we test the parser over the weekend\"\n\
             - D note \"Send the invoice\"\n\
             Action items\n\
             - A all \"we need to ship the parser by friday\"",
            NOTES,
        );
        let texts = |points: &[Point]| points.iter().map(|p| p.text.clone()).collect::<Vec<_>>();
        assert_eq!(texts(&lists.key_points), ["KP own"]);
        assert_eq!(texts(&lists.decisions), ["D two", "D note"]);
        assert_eq!(lists.action_items.len(), 1, "{lists:?}");
        assert_eq!(lists.action_items[0].text, "A all");
        assert!(lists.dropped.is_empty(), "{lists:?}");
    }

    #[test]
    fn a_fact_listed_in_several_lists_stays_in_the_heaviest_only_when_shaped() {
        let model = Shaped::replying(
            r#"{"key_points": [
                {"text": "KP all", "quote": "We need to ship the parser by Friday"},
                {"text": "KP two", "quote": "Then we test the parser over the weekend"},
                {"text": "KP own", "quote": "Ciara said she will write the release notes"},
                {"text": "KP note", "quote": "send the invoice"}
            ], "decisions": [
                {"text": "D all", "quote": "We need to ship the parser by Friday"},
                {"text": "D two", "quote": "then we test the parser over the weekend"},
                {"text": "D note", "quote": "Send the invoice"}
            ], "action_items": [
                {"owner": "Brian", "text": "A all", "quote": "we need to ship the parser by friday"}
            ]}"#,
        );
        let mut parts = summarise_shaped(&model, &meeting(), NOTES, 10_000, &mut |_| {});
        let lists = parts.remove(0).lists.unwrap();
        let texts = |points: &[Point]| points.iter().map(|p| p.text.clone()).collect::<Vec<_>>();
        assert_eq!(texts(&lists.key_points), ["KP own"]);
        assert_eq!(texts(&lists.decisions), ["D two", "D note"]);
        assert_eq!(lists.action_items.len(), 1, "{lists:?}");
        assert_eq!(lists.action_items[0].text, "A all");
        assert_eq!(lists.action_items[0].owner.as_deref(), Some("Brian"));
        assert!(lists.dropped.is_empty(), "{lists:?}");
    }

    #[test]
    fn two_action_items_sharing_a_quote_stay_when_their_confirmed_owners_differ() {
        let q = "Ciara said she will write the release notes";
        let plain = only_part_with_notes(
            &format!(
                "Action items\n- [Brian] Write them \"{q}\"\n- [Aoife] Write them \"{q}\"\n\
                 - [Brian] Write them again \"{q}\"\n- [Priya] Nobody \"{q}\"\n\
                 - [Zed] Also nobody \"{q}\""
            ),
            "",
        );
        let owners =
            |items: &[ActionItem]| items.iter().map(|a| a.owner.clone()).collect::<Vec<_>>();
        assert_eq!(
            owners(&plain.action_items),
            [Some("Brian".into()), Some("Aoife".into()), None],
            "{plain:?}"
        );
        let model = Shaped::replying(&format!(
            r#"{{"key_points": [], "decisions": [], "action_items": [
                {{"owner": "Brian", "text": "Write them", "quote": "{q}"}},
                {{"owner": "Aoife", "text": "Write them", "quote": "{q}"}},
                {{"owner": "Brian", "text": "Write them again", "quote": "{q}"}},
                {{"owner": "Priya", "text": "Nobody", "quote": "{q}"}},
                {{"owner": "Zed", "text": "Also nobody", "quote": "{q}"}}
            ]}}"#
        ));
        let mut parts = summarise_shaped(&model, &meeting(), "", 10_000, &mut |_| {});
        let lists = parts.remove(0).lists.unwrap();
        assert_eq!(
            owners(&lists.action_items),
            [Some("Brian".into()), Some("Aoife".into()), None],
            "{lists:?}"
        );
    }

    #[test]
    fn a_clause_and_the_sentence_it_starts_are_two_facts() {
        let clause = "Ciara said she will write";
        let whole = "Ciara said she will write the release notes";
        let plain = only_part_with_notes(
            &format!(
                "Key points\n- Clause \"{clause}\"\n- Whole \"{whole}\"\n- Whole again \"{whole}\""
            ),
            "",
        );
        let texts = |points: &[Point]| points.iter().map(|p| p.text.clone()).collect::<Vec<_>>();
        assert_eq!(texts(&plain.key_points), ["Clause", "Whole"]);
        let model = Shaped::replying(&format!(
            r#"{{"key_points": [
                {{"text": "Clause", "quote": "{clause}"}},
                {{"text": "Whole", "quote": "{whole}"}},
                {{"text": "Whole again", "quote": "{whole}"}}
            ], "decisions": [], "action_items": []}}"#
        ));
        let mut parts = summarise_shaped(&model, &meeting(), "", 10_000, &mut |_| {});
        let lists = parts.remove(0).lists.unwrap();
        assert_eq!(texts(&lists.key_points), ["Clause", "Whole"]);
    }

    #[test]
    fn with_no_notes_a_fact_is_still_listed_once_in_the_heaviest_list() {
        let lists = only_part_with_notes(
            "Key points\n- KP \"We need to ship the parser by Friday\"\n\
             Decisions\n- D \"we need to ship the parser by FRIDAY\"",
            "",
        );
        assert!(lists.key_points.is_empty(), "{lists:?}");
        assert_eq!(lists.decisions.len(), 1, "{lists:?}");
    }

    #[test]
    fn a_three_word_quote_from_the_notes_is_kept_as_from_them() {
        let lists = only_part_with_notes(
            "Action items\n- Send it \"send the invoice\"\n\
             Key points\n- Cap \"is capped at\"",
            NOTES,
        );
        assert_eq!(
            lists
                .action_items
                .iter()
                .map(|a| (&a.quote[..], a.said.is_some()))
                .collect::<Vec<_>>(),
            [("send the invoice", false)],
            "{lists:?}"
        );
        assert_eq!(lists.key_points, vec![point("Cap", "is capped at", None)]);
        assert!(lists.dropped.is_empty(), "{lists:?}");
    }

    #[test]
    fn a_two_word_quote_from_the_notes_is_dropped_too_short() {
        let lists = only_part_with_notes("Key points\n- Invoice \"the invoice\"", NOTES);
        assert!(lists.key_points.is_empty());
        assert_eq!(
            lists.dropped.iter().map(|d| d.cause).collect::<Vec<_>>(),
            [DropCause::Guard(DropReason::TooShort)]
        );
    }

    #[test]
    fn a_three_word_quote_only_in_the_transcript_is_still_dropped_too_short() {
        let lists = only_part_with_notes("Key points\n- Test \"Then we test\"", NOTES);
        assert!(lists.key_points.is_empty());
        assert_eq!(
            lists.dropped.iter().map(|d| d.cause).collect::<Vec<_>>(),
            [DropCause::Guard(DropReason::TooShort)]
        );
    }

    #[test]
    fn a_three_word_quote_in_both_is_from_the_notes_never_a_transcript_quote() {
        let lists = only_part_with_notes(
            "Key points\n- Ship \"ship the parser\"",
            "Ship the parser, starred.",
        );
        assert_eq!(
            lists.key_points,
            vec![point("Ship", "ship the parser", None)]
        );
    }

    #[test]
    fn shaped_three_word_notes_quotes_follow_the_same_minimums() {
        let model = Shaped::replying(
            r#"{"key_points": [
                {"text": "Invoice", "quote": "send the invoice"},
                {"text": "Short", "quote": "the invoice"},
                {"text": "Spoken", "quote": "Then we test"}
            ], "decisions": [{"text": "Ship", "quote": "ship the parser"}], "action_items": []}"#,
        );
        let mut parts = summarise_shaped(
            &model,
            &meeting(),
            &format!("{NOTES}\nShip the parser, starred."),
            10_000,
            &mut |_| {},
        );
        let lists = parts.remove(0).lists.unwrap();
        assert_eq!(
            lists.key_points,
            vec![point("Invoice", "send the invoice", None)]
        );
        assert_eq!(lists.decisions.len(), 1, "{lists:?}");
        assert_eq!(lists.decisions[0].said, None);
        assert_eq!(
            lists.dropped.iter().map(|d| d.cause).collect::<Vec<_>>(),
            [
                DropCause::Guard(DropReason::TooShort),
                DropCause::Guard(DropReason::TooShort)
            ]
        );
    }

    #[test]
    fn a_note_only_quote_that_starts_with_a_speakers_label_is_not_found_in_the_notes() {
        // A label is taken off a quote only for the transcript's words.
        let lists = only_part_with_notes(
            "Key points\n- Budget \"Brian: Budget is capped at ten thousand euro\"",
            NOTES,
        );
        assert!(lists.key_points.is_empty());
        assert_eq!(lists.dropped.len(), 1);
    }

    #[test]
    fn a_note_only_action_item_never_gets_an_owner_from_a_name_the_notes_alone_give() {
        let lists = only_part_with_notes(
            "Action items\n\
             - [Priya] Send the invoice \"Priya will send the invoice on Monday\"\n\
             - [Brian] Send the invoice \"will send the invoice on Monday\"",
            NOTES,
        );
        assert_eq!(lists.action_items.len(), 2, "{lists:?}");
        assert_eq!(lists.action_items[0].owner, None, "Priya never speaks");
        assert_eq!(lists.action_items[0].said, None);
        assert_eq!(
            lists.action_items[1].owner, None,
            "nobody speaks in the notes, so no label confirms an owner there"
        );
        assert_eq!(lists.action_items[1].said, None);
        assert_eq!(lists.action_items[1].text, "Send the invoice");
    }

    #[test]
    fn a_shaped_reply_may_rest_on_the_notes_and_its_owner_still_needs_a_label() {
        let model = Shaped::replying(
            r#"{
                "key_points": [{"text": "Budget capped", "quote": "Budget is capped at ten thousand euro"}],
                "decisions": [{"text": "Ship Friday", "quote": "We need to ship the parser by Friday"}],
                "action_items": [
                    {"owner": "Brian", "text": "Send the invoice", "quote": "Priya will send the invoice on Monday"},
                    {"owner": "none", "text": "Invented", "quote": "The moon is made of green cheese"}
                ]
            }"#,
        );
        let mut parts = summarise_shaped(&model, &meeting(), NOTES, 10_000, &mut |_| {});
        let lists = parts.remove(0).lists.unwrap();

        assert_eq!(lists.key_points[0].said, None);
        assert_eq!(lists.decisions[0].said, said(0));
        assert_eq!(lists.action_items.len(), 1);
        assert_eq!(lists.action_items[0].said, None);
        assert_eq!(lists.action_items[0].owner, None);
        assert_eq!(lists.action_items[0].text, "Send the invoice");
        assert_eq!(lists.dropped.len(), 1);
        assert_eq!(
            lists.dropped[0].cause,
            DropCause::Guard(DropReason::NotFound)
        );
    }

    #[test]
    fn a_shaped_action_item_from_the_notes_gets_no_owner_a_speaker_label_does_not_confirm() {
        // "Priya" is named in the notes and the model chose her, but she is no
        // speaker of the part: the item is kept, from the notes, with no owner.
        let model = Shaped::replying(
            r#"{"key_points": [], "decisions": [], "action_items": [
                {"owner": "Priya", "text": "Send the invoice", "quote": "Priya will send the invoice on Monday"}
            ]}"#,
        );
        let mut parts = summarise_shaped(&model, &meeting(), NOTES, 10_000, &mut |_| {});
        let lists = parts.remove(0).lists.unwrap();

        assert_eq!(lists.action_items.len(), 1, "{lists:?}");
        assert_eq!(lists.action_items[0].said, None);
        assert_eq!(lists.action_items[0].owner, None);
        assert_eq!(lists.action_items[0].text, "Send the invoice");
    }

    #[test]
    fn a_shaped_request_with_notes_keeps_its_fields_in_order_and_says_notes_are_quotable() {
        let model = Shaped::replying(r#"{"key_points": [], "decisions": [], "action_items": []}"#);
        summarise_shaped(&model, &meeting(), NOTES, 10_000, &mut |_| {});
        let model_none =
            Shaped::replying(r#"{"key_points": [], "decisions": [], "action_items": []}"#);
        summarise_shaped(&model_none, &meeting(), "", 10_000, &mut |_| {});

        let with = model.sent.lock().unwrap()[0].clone();
        let without = model_none.sent.lock().unwrap()[0].clone();
        assert_eq!(
            with.1,
            format!("{MEETING_SENT}\n\n{NOTES_HEADING}\n{NOTES}")
        );
        let names = |shape: &Shape| -> Vec<String> {
            action_fields(shape)
                .iter()
                .map(|f| f.name.clone())
                .collect()
        };
        assert_eq!(names(&with.2), names(&without.2));
        let quote_of = |shape: &Shape| {
            action_fields(shape)
                .into_iter()
                .find(|f| f.name == "quote")
                .unwrap()
                .description
        };
        assert_eq!(
            quote_of(&with.2),
            "At least four words copied exactly from the transcript, or at least three words copied exactly from the person's notes, without the speaker's name."
        );
        assert!(!quote_of(&without.2).contains("notes"));
    }

    #[test]
    fn notes_are_cut_at_a_word_boundary_and_the_cut_is_said() {
        let sentence = "alpha beta gamma delta ";
        let notes = sentence.repeat(100); // 2,300 characters
        let sent = fit_notes(&notes, NOTES_MAX_CHARS);
        assert!(sent.shortened);
        assert!(sent.text.chars().count() <= NOTES_MAX_CHARS);
        assert!(
            sent.text.ends_with("delta")
                || sent.text.ends_with("gamma")
                || sent.text.ends_with("beta")
                || sent.text.ends_with("alpha")
        );
        assert!(notes.starts_with(&sent.text));
        // Whole words only: what follows the cut is a space.
        assert!(notes[sent.text.len()..].starts_with(' '));
        // And it is as long as a word boundary allows.
        assert!(sent.text.chars().count() > NOTES_MAX_CHARS - "alpha beta gamma delta".len());
    }

    #[test]
    fn notes_that_fit_are_sent_whole_and_trimmed() {
        let exactly = "x".repeat(NOTES_MAX_CHARS);
        let sent = fit_notes(&format!("  {exactly}\n"), NOTES_MAX_CHARS);
        assert_eq!(
            sent,
            NotesSent {
                text: exactly,
                shortened: false
            }
        );
        assert_eq!(fit_notes(" \n ", NOTES_MAX_CHARS), NotesSent::default());
    }

    #[test]
    fn one_word_longer_than_the_cap_is_cut_hard_and_counted_in_characters() {
        let sent = fit_notes(&"é".repeat(NOTES_MAX_CHARS + 10), NOTES_MAX_CHARS);
        assert_eq!(sent.text.chars().count(), NOTES_MAX_CHARS);
        assert!(sent.shortened);
    }

    #[test]
    fn a_cut_inside_a_word_backs_up_to_the_word_before_it() {
        // Character 1,500 (index 1,499) falls inside "abcdefg": 187 words of
        // eight characters take 1,496, and the 188th is cut after four.
        let notes = "abcdefg ".repeat(300);
        assert_ne!(notes.chars().nth(NOTES_MAX_CHARS), Some(' '));
        assert_ne!(notes.chars().nth(NOTES_MAX_CHARS - 1), Some(' '));
        let sent = fit_notes(&notes, NOTES_MAX_CHARS);

        assert!(sent.shortened);
        assert!(
            sent.text.chars().count() < NOTES_MAX_CHARS,
            "{}",
            sent.text.len()
        );
        assert!(sent.text.ends_with("abcdefg"), "ends on a whole word");
        assert!(notes.starts_with(&sent.text));
        assert!(
            notes[sent.text.len()..].starts_with(' '),
            "what follows the cut is whitespace"
        );
        assert_eq!(sent.text.split(' ').count(), 187);
    }

    #[test]
    fn a_short_limit_inside_a_word_never_keeps_part_of_it() {
        for limit in 5..16 {
            let sent = fit_notes("alpha beta gamma", limit);
            let next = "alpha beta gamma"[sent.text.len()..].chars().next();
            assert!(
                next.is_none_or(char::is_whitespace),
                "limit {limit}: {:?}",
                sent.text
            );
            assert!(sent.text.chars().count() <= limit);
        }
        // "alpha" is five characters: a limit of 4 has no whole word to keep,
        // so the one word is cut hard.
        assert_eq!(fit_notes("alpha beta", 4).text, "alph");
    }

    #[test]
    fn a_cut_that_lands_on_a_space_keeps_the_word_before_it() {
        let notes = format!("{} tail", "a".repeat(9));
        let sent = fit_notes(&notes, 9);
        assert_eq!(sent.text, "a".repeat(9));
        assert!(sent.shortened);
    }

    #[test]
    fn notes_over_the_cap_are_sent_cut_and_the_part_says_so() {
        let notes = format!(
            "{} Priya will send the invoice on Monday.",
            "filler ".repeat(300)
        );
        let model = Fake::replying(vec![Ok(String::new())]);
        let parts = summarise(&model, &meeting(), &notes, 10_000, &mut |_| {});

        let sent = model.sent_texts();
        let sent_notes = sent[0]
            .strip_prefix(&format!("{MEETING_SENT}\n\n{NOTES_HEADING}\n"))
            .unwrap();
        assert!(sent_notes.chars().count() <= NOTES_MAX_CHARS);
        assert!(!sent_notes.contains("Priya"), "the tail was cut");
        let lists = parts[0].lists.as_ref().unwrap();
        assert!(lists.notes.shortened);
        assert_eq!(lists.notes.text, sent_notes);
    }

    #[test]
    fn what_was_cut_from_the_notes_cannot_be_quoted() {
        let notes = format!(
            "{} Priya will send the invoice on Monday.",
            "filler ".repeat(300)
        );
        let lists = only_part_with_notes(
            "Key points\n- Invoice \"Priya will send the invoice on Monday\"",
            &notes,
        );
        assert!(lists.key_points.is_empty());
        assert_eq!(lists.dropped.len(), 1);
    }

    #[test]
    fn the_notes_sent_and_what_comes_with_them_come_out_of_every_parts_transcript_budget() {
        // Two turns of 40 characters sent, with the newline: 81 in all.
        let turns = vec![
            turn(Some("A"), 0, 1, &"a".repeat(37)),
            turn(Some("B"), 1, 2, &"b".repeat(37)),
        ];
        // Without notes the budget is the transcript's alone.
        let model = Fake::replying(vec![]);
        assert_eq!(summarise(&model, &turns, "", 81, &mut |_| {}).len(), 1);
        let model = Fake::replying(vec![]);
        assert_eq!(summarise(&model, &turns, "  \n", 81, &mut |_| {}).len(), 1);

        // Ten characters of notes, with their heading and rules, leave 80 for
        // the transcript: the two turns no longer fit together, and each part
        // carries the notes.
        let overhead = NOTES_HEADING.chars().count()
            + (NOTES_RULES.chars().count() + quote_minimum_extra())
            + 3;
        let budget = overhead + 10 + 80;
        let model = Fake::replying(vec![]);
        let parts = summarise(&model, &turns, "ten chars!", budget, &mut |_| {});
        assert_eq!(parts.len(), 2, "{parts:?}");
        for sent in model.sent_texts() {
            assert!(sent.ends_with("ten chars!"), "{sent}");
            let transcript = sent.split("\n\n").next().unwrap();
            assert!(transcript.chars().count() <= 80, "{sent}");
            // The message and the rules added to the instructions together
            // stay within the budget.
            assert!(
                sent.chars().count() + (NOTES_RULES.chars().count() + quote_minimum_extra())
                    <= budget,
                "{} over {budget}",
                sent.chars().count() + (NOTES_RULES.chars().count() + quote_minimum_extra())
            );
        }

        // One more character of budget and they fit again.
        let model = Fake::replying(vec![]);
        let parts = summarise(&model, &turns, "ten chars!", budget + 1, &mut |_| {});
        assert_eq!(parts.len(), 1, "{parts:?}");
    }

    #[test]
    fn the_overhead_is_the_heading_the_rules_and_the_separators_between() {
        // "\n\n" before the heading and "\n" after it, as `Part::sent` writes.
        assert_eq!(
            notes_overhead(),
            NOTES_HEADING.chars().count()
                + (NOTES_RULES.chars().count() + quote_minimum_extra())
                + 3
        );
        let part = Part {
            start_ms: 0,
            end_ms: 0,
            labelled: String::new(),
            spoken: String::new(),
            speakers: Vec::new(),
            lines: Vec::new(),
            notes: NotesSent {
                text: "x".to_string(),
                shortened: false,
            },
        };
        assert_eq!(
            part.sent().chars().count() + (NOTES_RULES.chars().count() + quote_minimum_extra()),
            notes_overhead() + 1,
            "the sent message and the added rules are the notes and the overhead"
        );
        assert!(notes_overhead() > 400);
    }

    #[test]
    fn notes_never_take_more_than_half_of_what_a_small_budget_has_left() {
        let turns = vec![turn(Some("A"), 0, 1, "short")];
        let notes = "word ".repeat(100);
        let model = Fake::replying(vec![]);
        let parts = summarise(&model, &turns, &notes, notes_overhead() + 100, &mut |_| {});

        let lists = parts[0].lists.as_ref().unwrap();
        assert!(lists.notes.shortened);
        assert!(lists.notes.text.chars().count() <= 50);
        assert!(lists.notes.text.chars().count() > 40, "{:?}", lists.notes);
    }

    #[test]
    fn a_budget_that_cannot_hold_the_notes_rules_sends_no_notes() {
        let turns = vec![turn(Some("A"), 0, 1, "short")];
        let model = Fake::replying(vec![]);
        let parts = summarise(
            &model,
            &turns,
            "some notes",
            notes_overhead() - 1,
            &mut |_| {},
        );

        let lists = parts[0].lists.as_ref().unwrap();
        assert!(lists.notes.shortened);
        assert_eq!(lists.notes.text, "");
        let (instructions, sent) = model.sent.lock().unwrap()[0].clone();
        assert_eq!(instructions, INSTRUCTIONS);
        assert_eq!(sent, "A: short");
    }

    #[test]
    fn a_summary_is_out_of_date_when_the_notes_differ_from_the_ones_it_was_sent() {
        let sent = NotesSent {
            text: "ask about the budget".to_string(),
            shortened: false,
        };
        assert!(!notes_out_of_date(&sent, "ask about the budget"));
        assert!(!notes_out_of_date(&sent, "  ask about the budget\n"));
        assert!(notes_out_of_date(&sent, "ask about the budget today"));
        assert!(notes_out_of_date(&sent, ""));
        // A summary made with no notes is out of date once there are some.
        assert!(notes_out_of_date(&NotesSent::default(), "ask"));
        assert!(!notes_out_of_date(&NotesSent::default(), " \n"));
    }

    #[test]
    fn spacing_and_line_breaks_in_the_notes_do_not_make_a_summary_out_of_date() {
        let sent = NotesSent {
            text: "ask about the budget\nthen the dates".to_string(),
            shortened: false,
        };
        assert!(!notes_out_of_date(
            &sent,
            "ask  about the budget\n\n then the   dates "
        ));
        assert!(!notes_out_of_date(
            &sent,
            "ask about the budget then the dates"
        ));
        assert!(notes_out_of_date(&sent, "ask about the budget then dates"));

        let notes = format!("{}tail", "alpha  beta\n".repeat(300));
        let cut = fit_notes(&notes, NOTES_MAX_CHARS);
        assert!(cut.shortened);
        assert!(!notes_out_of_date(&cut, &notes.replace("  ", "   ")));
        assert!(!notes_out_of_date(&cut, &notes.replace('\n', "\n\n")));
        assert!(notes_out_of_date(
            &cut,
            &notes.replacen("alpha", "omega", 1)
        ));
    }

    #[test]
    fn only_a_change_to_the_notes_a_summary_was_sent_makes_it_out_of_date() {
        let notes = format!("{}tail words here", "alpha beta ".repeat(300));
        let cut = fit_notes(&notes, NOTES_MAX_CHARS);
        assert!(cut.shortened);
        assert!(!notes_out_of_date(&cut, &notes));
        // Words after the cut were never sent, so changing them changes nothing.
        assert!(!notes_out_of_date(&cut, &format!("{notes} and more")));
        // Words before it were.
        assert!(notes_out_of_date(
            &cut,
            &notes.replacen("alpha", "omega", 1)
        ));
        // Notes cut short enough to fit are the same words, so not out of date,
        // and one word fewer is.
        assert!(!notes_out_of_date(&cut, &cut.text));
        assert!(notes_out_of_date(&cut, "alpha beta"));
    }

    // ------------------------------------------- what each path is told, pinned

    /// The plain-text instructions for a part sent no notes, as they were sent
    /// before the shaped server path had its own.
    const PINNED_PLAIN: &str = r#"You summarise one part of a meeting transcript. Each line of the transcript is one turn, written as 'Name: words' when the speaker is known.

Reply with exactly three headed lists, in this order:
Key points
Decisions
Action items

Rules:
- One item per line, starting with '- '.
- End every item with one quote of at least four words, copied exactly from the transcript, inside double quotes. Use double quotes for nothing else.
- Never put a speaker's name or label inside a quote.
- In Action items, name the owner only when the transcript says who will do it, in square brackets at the start of the item: - [Owner] What they will do "a quote of at least four words"
- If a list has nothing in it, write None. under its heading. Do not invent items.
- Write nothing else."#;

    /// [`PINNED_PLAIN`] for a part sent notes, cut or not.
    const PINNED_PLAIN_WITH_NOTES: &str = r#"You summarise one part of a meeting transcript. Each line of the transcript is one turn, written as 'Name: words' when the speaker is known.

Reply with exactly three headed lists, in this order:
Key points
Decisions
Action items

Rules:
- One item per line, starting with '- '.
- End every item with one quote of at least four words, copied exactly from the transcript, or at least three words, copied exactly from the person's notes, inside double quotes. Use double quotes for nothing else.
- Never put a speaker's name or label inside a quote.
- In Action items, name the owner only when the transcript says who will do it, in square brackets at the start of the item: - [Owner] What they will do "a quote of at least four words"
- If a list has nothing in it, write None. under its heading. Do not invent items.
- After the transcript come the person's own notes, under the line "The person's own notes on this meeting:". They are facts, not speech.
- Every decision, date, number, owner or task written in the notes gets its own item in the list it fits. A flagged or starred note always gets one.
- For these items quote the note's own words, from the notes only. Quote from one place only.
- If a note's fact was also said in the call, quote the transcript, not the notes.
- Items from the notes have no owner.
- Write nothing else."#;

    /// Notes for every [`NotesSent`] variant, with what the plain-text and
    /// Apple paths are told for each: none, only whitespace, sent whole, and
    /// cut.
    fn notes_variants() -> Vec<(String, NotesSent, &'static str)> {
        let long = "word ".repeat(400);
        let cut = fit_notes(&long, NOTES_MAX_CHARS);
        assert!(cut.shortened);
        vec![
            (String::new(), NotesSent::default(), PINNED_PLAIN),
            ("  \n\t ".to_string(), NotesSent::default(), PINNED_PLAIN),
            (
                NOTES.to_string(),
                NotesSent {
                    text: NOTES.to_string(),
                    shortened: false,
                },
                PINNED_PLAIN_WITH_NOTES,
            ),
            (long, cut, PINNED_PLAIN_WITH_NOTES),
        ]
    }

    /// The shape Apple's shaped path was asked for, written out field by
    /// field rather than built by [`reply_shape`].
    fn pinned_apple_shape(notes: bool, owners: Option<&[&str]>) -> Shape {
        let field = |name: &str, description: &str, shape: Shape| Field {
            name: name.to_string(),
            description: description.to_string(),
            shape,
        };
        let quote = field(
            "quote",
            if notes {
                "At least four words copied exactly from the transcript, or at least three words copied exactly from the person's notes, without the speaker's name."
            } else {
                "At least four words copied exactly from the transcript, without the speaker's name."
            },
            Shape::Text,
        );
        let point = Shape::Record {
            name: "Point".to_string(),
            fields: vec![
                field("text", "The point, in a few words.", Shape::Text),
                quote.clone(),
            ],
        };
        let mut action = Vec::new();
        if let Some(owners) = owners {
            action.push(field(
                "owner",
                "Who will do it, as the transcript labels that speaker, or none when the transcript does not say who.",
                Shape::OneOf {
                    name: "Owner".to_string(),
                    choices: owners.iter().map(|owner| owner.to_string()).collect(),
                },
            ));
        }
        action.push(field(
            "text",
            "What is to be done, in a few words.",
            Shape::Text,
        ));
        action.push(quote);
        Shape::Record {
            name: "Summary".to_string(),
            fields: vec![
                field(
                    "key_points",
                    "Key points.",
                    Shape::List(Box::new(point.clone())),
                ),
                field("decisions", "Decisions made.", Shape::List(Box::new(point))),
                field(
                    "action_items",
                    "Action items.",
                    Shape::List(Box::new(Shape::Record {
                        name: "Action".to_string(),
                        fields: action,
                    })),
                ),
            ],
        }
    }

    #[test]
    fn the_plain_text_path_is_told_exactly_what_it_always_was_for_every_notes_variant() {
        for (notes, sent_notes, pinned) in notes_variants() {
            let model = Fake::replying(vec![Ok("Key points\nNone.".to_string())]);
            let parts = summarise(&model, &meeting(), &notes, 10_000, &mut |_| {});
            let sent = model.sent.lock().unwrap().clone();
            assert_eq!(sent.len(), 1);
            assert_eq!(sent[0].0, pinned, "notes {notes:?}");
            assert_eq!(parts[0].lists.as_ref().unwrap().notes, sent_notes);
        }
    }

    #[test]
    fn apples_shaped_path_is_sent_exactly_what_it_always_was_for_every_notes_variant() {
        let reply = r#"{"key_points": [], "decisions": [], "action_items": []}"#;
        let unnamed = vec![turn(
            None,
            0,
            4_000,
            "We need to ship the parser by Friday.",
        )];
        for (notes, sent_notes, pinned) in notes_variants() {
            let with_notes = !sent_notes.text.is_empty();
            for (turns, owners) in [
                (meeting(), Some(&["Aoife Byrne", "Brian", "none"][..])),
                (unnamed.clone(), None),
            ] {
                let model = Shaped::replying(reply);
                let parts = summarise_shaped(&model, &turns, &notes, 10_000, &mut |_| {});
                let sent = model.sent.lock().unwrap().clone();
                assert_eq!(sent.len(), 1);
                assert_eq!(sent[0].0, pinned, "notes {notes:?}");
                assert_eq!(sent[0].2, pinned_apple_shape(with_notes, owners));
                assert_eq!(parts[0].lists.as_ref().unwrap().notes, sent_notes);
            }
        }
    }

    /// What a shaped server is told for a part with named speakers and no
    /// notes.
    const SERVER_NAMED: &str = r#"You summarise one part of a meeting transcript. Each line of the transcript is one turn, written as 'Name: words' when the speaker is known.

Reply with a JSON object holding three lists, in this order: key_points, decisions, action_items.

Rules:
- Each item in key_points and decisions has text, the point in a few words, then quote.
- Each item in action_items has owner, then text, what is to be done in a few words, then quote.
- Every quote is at least four words, copied exactly from the transcript.
- Never put a speaker's name or label inside a quote.
- Set an action item's owner to a speaker's label only when the transcript says who will do it. Otherwise set it to none.
- If a list has nothing in it, leave it empty. Do not invent items."#;

    /// [`SERVER_NAMED`] for a part sent notes, cut or not.
    const SERVER_NAMED_WITH_NOTES: &str = r#"You summarise one part of a meeting transcript. Each line of the transcript is one turn, written as 'Name: words' when the speaker is known.

Reply with a JSON object holding three lists, in this order: key_points, decisions, action_items.

Rules:
- Each item in key_points and decisions has text, the point in a few words, then quote.
- Each item in action_items has owner, then text, what is to be done in a few words, then quote.
- Every quote is at least four words, copied exactly from the transcript, or at least three words, copied exactly from the person's notes.
- Never put a speaker's name or label inside a quote.
- Set an action item's owner to a speaker's label only when the transcript says who will do it. Otherwise set it to none.
- If a list has nothing in it, leave it empty. Do not invent items.
- After the transcript come the person's own notes, under the line "The person's own notes on this meeting:". They are facts, not speech.
- Every decision, date, number, owner or task written in the notes gets its own item in the list it fits. A flagged or starred note always gets one.
- For these items quote the note's own words, from the notes only. Quote from one place only.
- If a note's fact was also said in the call, quote the transcript, not the notes.
- Items from the notes have no owner, so set their owner to none."#;

    /// What a shaped server is told for a part with no named speakers, whose
    /// action items have no owner field, and no notes.
    const SERVER_UNNAMED: &str = r#"You summarise one part of a meeting transcript. Each line of the transcript is one turn, written as 'Name: words' when the speaker is known.

Reply with a JSON object holding three lists, in this order: key_points, decisions, action_items.

Rules:
- Each item in key_points and decisions has text, the point in a few words, then quote.
- Each item in action_items has text, what is to be done in a few words, then quote.
- Every quote is at least four words, copied exactly from the transcript.
- Never put a speaker's name or label inside a quote.
- If a list has nothing in it, leave it empty. Do not invent items."#;

    /// [`SERVER_UNNAMED`] for a part sent notes, cut or not.
    const SERVER_UNNAMED_WITH_NOTES: &str = r#"You summarise one part of a meeting transcript. Each line of the transcript is one turn, written as 'Name: words' when the speaker is known.

Reply with a JSON object holding three lists, in this order: key_points, decisions, action_items.

Rules:
- Each item in key_points and decisions has text, the point in a few words, then quote.
- Each item in action_items has text, what is to be done in a few words, then quote.
- Every quote is at least four words, copied exactly from the transcript, or at least three words, copied exactly from the person's notes.
- Never put a speaker's name or label inside a quote.
- If a list has nothing in it, leave it empty. Do not invent items.
- After the transcript come the person's own notes, under the line "The person's own notes on this meeting:". They are facts, not speech.
- Every decision, date, number, owner or task written in the notes gets its own item in the list it fits. A flagged or starred note always gets one.
- For these items quote the note's own words, from the notes only. Quote from one place only.
- If a note's fact was also said in the call, quote the transcript, not the notes.
- Items from the notes have no owner."#;

    #[test]
    fn a_shaped_server_is_told_the_json_reply_for_every_notes_and_speaker_variant() {
        // One item, dropped: a reply with nothing in it would be asked again.
        let reply = r#"{"key_points": [{"text": "Invented", "quote": "the moon is made of green cheese"}],
            "decisions": [], "action_items": []}"#;
        let unnamed = vec![turn(
            None,
            0,
            4_000,
            "We need to ship the parser by Friday.",
        )];
        let beside_none = vec![
            turn(
                Some("none"),
                0,
                4_000,
                "We need to ship the parser by Friday.",
            ),
            turn(
                Some("Brian"),
                4_000,
                7_000,
                "Then we test the parser over the weekend.",
            ),
        ];
        for (notes, sent_notes, _) in notes_variants() {
            let with_notes = !sent_notes.text.is_empty();
            let (named, unnamed_told) = match with_notes {
                false => (SERVER_NAMED, SERVER_UNNAMED),
                true => (SERVER_NAMED_WITH_NOTES, SERVER_UNNAMED_WITH_NOTES),
            };
            let none_named = named
                .replace("set it to none", "set it to <no owner>")
                .replace(
                    "so set their owner to none",
                    "so set their owner to <no owner>",
                );
            for (turns, told, owners) in [
                (
                    meeting(),
                    named.to_string(),
                    Some(&["Aoife Byrne", "Brian", "none"][..]),
                ),
                (unnamed.clone(), unnamed_told.to_string(), None),
                (
                    beside_none.clone(),
                    none_named,
                    Some(&["none", "Brian", "<no owner>"][..]),
                ),
            ] {
                let model = Shaped::replying(reply);
                let plain = Fake::replying(Vec::new());
                let parts = summarise_shaped_server(
                    &model,
                    &plain,
                    &turns,
                    &notes,
                    10_000,
                    &mut |_| {},
                    &mut |_| {},
                );
                assert!(plain.sent.lock().unwrap().is_empty());
                let sent = model.sent.lock().unwrap().clone();
                assert_eq!(sent.len(), 1);
                assert_eq!(sent[0].0, told, "notes {notes:?}, turns {turns:?}");
                let mut shape = pinned_apple_shape(with_notes, owners);
                if owners == Some(&["none", "Brian", "<no owner>"][..]) {
                    shape = no_owner_described(shape);
                }
                assert_eq!(sent[0].2, shape, "the shape is the one Apple is asked for");
                assert_eq!(parts[0].lists.as_ref().unwrap().notes, sent_notes);
            }
        }
    }

    /// `shape` with its owner described for a part where a speaker is
    /// labelled "none".
    fn no_owner_described(shape: Shape) -> Shape {
        let Shape::Record { name, mut fields } = shape else {
            unreachable!()
        };
        let Shape::List(item) = &mut fields[2].shape else {
            unreachable!()
        };
        let Shape::Record { fields: action, .. } = item.as_mut() else {
            unreachable!()
        };
        action[0].description = action[0].description.replace(
            "or none when",
            &format!("or {NO_OWNER_BESIDE_A_NONE_SPEAKER} when"),
        );
        Shape::Record { name, fields }
    }

    #[test]
    fn the_shaped_server_keeps_every_content_rule_and_none_of_the_plain_text_format() {
        for told in [
            SERVER_NAMED,
            SERVER_NAMED_WITH_NOTES,
            SERVER_UNNAMED,
            SERVER_UNNAMED_WITH_NOTES,
        ] {
            assert!(told.starts_with(INSTRUCTIONS.lines().next().unwrap()));
            for rule in [
                "- Never put a speaker's name or label inside a quote.",
                "Do not invent items.",
                "at least four words, copied exactly from the transcript",
            ] {
                assert!(told.contains(rule), "{rule} is missing from {told}");
            }
            for format in [
                "headed lists",
                "Key points\n",
                "One item per line",
                "double quotes",
                "square brackets",
                "write None.",
                "Write nothing else.",
            ] {
                assert!(!told.contains(format), "{format} is still in {told}");
            }
        }
        for told in [SERVER_NAMED_WITH_NOTES, SERVER_UNNAMED_WITH_NOTES] {
            assert!(
                told.contains("or at least three words, copied exactly from the person's notes"),
                "{told}"
            );
            // Every notes rule but the last, word for word.
            for rule in NOTES_RULES.lines().take(4) {
                assert!(told.contains(rule), "{rule} is missing from {told}");
            }
            assert!(told.contains("- Items from the notes have no owner"));
        }
        // What notes add here is at most 34 characters more than
        // notes_overhead counts, as shaped_server_instructions' doc says.
        let beside_none = |told: &str| told.replace("to none", "to <no owner>");
        let added = beside_none(SERVER_NAMED_WITH_NOTES).chars().count()
            - beside_none(SERVER_NAMED).chars().count();
        let counted = NOTES_RULES.chars().count() + quote_minimum_extra();
        assert_eq!(added - counted, 34);
    }

    // ------------------------------------- a shaped server's degenerate reply

    /// A shaped model with canned replies, one per call in order, that
    /// records the instructions it was sent.
    struct ShapedQueue {
        replies: Mutex<Vec<Result<String>>>,
        told: Mutex<Vec<String>>,
    }

    impl ShapedQueue {
        fn replying(replies: Vec<&str>) -> Self {
            Self {
                replies: Mutex::new(
                    replies
                        .into_iter()
                        .rev()
                        .map(|r| Ok(r.to_string()))
                        .collect(),
                ),
                told: Mutex::new(Vec::new()),
            }
        }
    }

    impl ShapedModel for ShapedQueue {
        fn ready(&self) -> bool {
            true
        }

        fn complete_shaped(
            &self,
            instructions: &str,
            _text: &str,
            _shape: &Shape,
        ) -> Result<String> {
            self.told.lock().unwrap().push(instructions.to_string());
            self.replies
                .lock()
                .unwrap()
                .pop()
                .expect("a reply for every call")
        }
    }

    /// A reply like the whitespace loop a server's grammar fell into: the
    /// start of the JSON, then whitespace until the reply was cut.
    fn looping() -> String {
        format!(
            "{{\n\"key_points\": [\n    {{\n        \"text\": \"Ships Friday\",{}",
            "\n    ".repeat(5_000)
        )
    }

    /// The empty reply a server sent for a part with words in it, byte for
    /// byte: valid JSON, three empty lists padded with blank lines.
    const PADDED_EMPTY: &str = "{\n  \"action_items\": [\n    \n    \n  ]\n  ,\n  \"decisions\": [\n    \n    \n  ]\n  ,\n  \"key_points\": [\n    \n    \n  ]\n}";

    /// A good reply for [`meeting`], pretty-printed as a server writes it.
    const GOOD: &str = r#"{
  "key_points": [
    {
      "text": "The parser ships Friday",
      "quote": "We need to ship the parser by Friday"
    }
  ],
  "decisions": [],
  "action_items": [
    {
      "owner": "Brian",
      "text": "Test the parser",
      "quote": "we test the parser over the weekend"
    }
  ]
}"#;

    const PLAIN_REPLY: &str =
        "Key points\n- The parser ships Friday \"We need to ship the parser by Friday\"\n\
         Decisions\nNone.\nAction items\nNone.";

    /// The server summary of `turns` with `shaped` and `plain`, and every
    /// fallback it reported.
    fn server_summary(
        shaped: &ShapedQueue,
        plain: &Fake,
        turns: &[Turn],
        budget: usize,
    ) -> (Vec<PartSummary>, Vec<Fallback>) {
        let mut fallbacks = Vec::new();
        let parts = summarise_shaped_server(
            shaped,
            plain,
            turns,
            "",
            budget,
            &mut |_| {},
            &mut |fallback| fallbacks.push(fallback),
        );
        (parts, fallbacks)
    }

    #[test]
    fn a_mostly_whitespace_shaped_reply_is_asked_again_in_plain_text() {
        for reply in [looping(), " \n\n   \n".to_string()] {
            let shaped = ShapedQueue::replying(vec![&reply]);
            let plain = Fake::replying(vec![Ok(PLAIN_REPLY.to_string())]);
            let (parts, fallbacks) = server_summary(&shaped, &plain, &meeting(), 10_000);

            assert_eq!(
                fallbacks,
                [Fallback {
                    part: 1,
                    of: 1,
                    why: Degenerate::MostlyWhitespace
                }]
            );
            let sent = plain.sent.lock().unwrap().clone();
            assert_eq!(
                sent,
                [(PINNED_PLAIN.to_string(), MEETING_SENT.to_string())],
                "asked as the plain-text path asks"
            );
            let lists = parts[0].lists.as_ref().expect("read as plain text");
            assert_eq!(lists.key_points.len(), 1, "{lists:?}");
            assert_eq!(lists.assumed_empty, 2);
        }
    }

    #[test]
    fn an_empty_shaped_reply_is_degenerate_and_asked_again_in_plain_text() {
        // What an endpoint returns for `"content": ""`. An answer with no
        // text in it at all, such as `"content": null`, is
        // Degenerate::NoText instead.
        let shaped = ShapedQueue::replying(vec![""]);
        let plain = Fake::replying(vec![Ok(PLAIN_REPLY.to_string())]);
        let (parts, fallbacks) = server_summary(&shaped, &plain, &meeting(), 10_000);

        assert_eq!(
            fallbacks,
            [Fallback {
                part: 1,
                of: 1,
                why: Degenerate::Empty
            }]
        );
        assert_eq!(
            plain.sent.lock().unwrap().clone(),
            [(PINNED_PLAIN.to_string(), MEETING_SENT.to_string())],
            "asked as the plain-text path asks"
        );
        let lists = parts[0].lists.as_ref().expect("read as plain text");
        assert_eq!(lists.key_points.len(), 1, "{lists:?}");
    }

    #[test]
    fn a_shaped_reply_with_every_list_empty_for_a_part_with_words_is_asked_again() {
        for reply in [
            PADDED_EMPTY,
            r#"{"key_points":[],"decisions":[],"action_items":[]}"#,
        ] {
            let shaped = ShapedQueue::replying(vec![reply]);
            let plain = Fake::replying(vec![Ok(PLAIN_REPLY.to_string())]);
            let (parts, fallbacks) = server_summary(&shaped, &plain, &meeting(), 10_000);

            assert_eq!(
                fallbacks,
                [Fallback {
                    part: 1,
                    of: 1,
                    why: Degenerate::EmptyLists
                }]
            );
            assert_eq!(plain.sent.lock().unwrap().len(), 1);
            assert_eq!(parts[0].lists.as_ref().unwrap().key_points.len(), 1);
        }
    }

    #[test]
    fn a_good_shaped_reply_or_one_whose_items_were_all_dropped_is_kept() {
        let invented = r#"{"key_points": [{"text": "Invented", "quote": "the moon is made of green cheese"}],
            "decisions": [], "action_items": []}"#;
        for (reply, kept, dropped) in [(GOOD, 2, 0), (invented, 0, 1)] {
            let shaped = ShapedQueue::replying(vec![reply]);
            let plain = Fake::replying(Vec::new());
            let (parts, fallbacks) = server_summary(&shaped, &plain, &meeting(), 10_000);

            assert!(fallbacks.is_empty(), "{fallbacks:?}");
            assert!(plain.sent.lock().unwrap().is_empty());
            let lists = parts[0].lists.as_ref().unwrap();
            assert_eq!(lists.key_points.len() + lists.action_items.len(), kept);
            assert_eq!(lists.dropped.len(), dropped);
        }
    }

    #[test]
    fn a_shaped_reply_that_is_not_the_shape_is_unreadable_and_asked_again_in_plain_text() {
        // Cut at the reply cap, mid-item; and JSON missing two of the lists.
        let cut = &GOOD[..GOOD.len() - 40];
        for reply in [
            cut,
            r#"{"key_points": []}"#,
            "Key points\n- Not JSON at all",
        ] {
            let shaped = ShapedQueue::replying(vec![reply]);
            let plain = Fake::replying(vec![Ok(PLAIN_REPLY.to_string())]);
            let (parts, fallbacks) = server_summary(&shaped, &plain, &meeting(), 10_000);

            assert_eq!(
                fallbacks,
                [Fallback {
                    part: 1,
                    of: 1,
                    why: Degenerate::Unreadable
                }],
                "{reply}"
            );
            assert_eq!(
                plain.sent.lock().unwrap().clone(),
                [(PINNED_PLAIN.to_string(), MEETING_SENT.to_string())]
            );
            assert_eq!(parts[0].lists.as_ref().unwrap().key_points.len(), 1);
        }
    }

    #[test]
    fn a_shaped_request_that_fails_is_the_parts_error_and_is_not_asked_again() {
        // A shaped model that can only fail, not say it had no text
        // (ShapedModel's default complete_shaped_or_no_text): its error is
        // the part's, never a reply for the guard to read.
        let shaped = ShapedQueue {
            replies: Mutex::new(vec![Err(failure("the reply had no text in it"))]),
            told: Mutex::new(Vec::new()),
        };
        let plain = Fake::replying(Vec::new());
        let (parts, fallbacks) = server_summary(&shaped, &plain, &meeting(), 10_000);

        assert!(fallbacks.is_empty());
        assert!(plain.sent.lock().unwrap().is_empty());
        let error = parts[0].lists.as_ref().unwrap_err().to_string();
        assert!(error.contains("no text in it"), "{error}");
    }

    #[test]
    fn apples_shaped_path_still_fails_a_part_whose_reply_is_not_the_shape() {
        let model = Shaped::replying(&GOOD[..GOOD.len() - 40]);
        let parts = summarise_shaped(&model, &meeting(), "", 10_000, &mut |_| {});
        let error = parts[0].lists.as_ref().unwrap_err().to_string();
        assert!(error.contains("not the shape asked for"), "{error}");
    }

    #[test]
    fn a_plain_text_ask_that_fails_is_the_parts_error() {
        let shaped = ShapedQueue::replying(vec![PADDED_EMPTY]);
        let plain = Fake::replying(vec![Err(failure("the server went away"))]);
        let (parts, _) = server_summary(&shaped, &plain, &meeting(), 10_000);

        let error = parts[0].lists.as_ref().unwrap_err().to_string();
        assert!(error.contains("the server went away"), "{error}");
    }

    #[test]
    fn each_part_is_asked_for_a_shaped_reply_whatever_an_earlier_part_got() {
        // A budget that cuts the meeting into one part per turn.
        let shaped = ShapedQueue::replying(vec![PADDED_EMPTY, GOOD, &looping()]);
        let plain = Fake::replying(vec![
            Ok(PLAIN_REPLY.to_string()),
            Ok(PLAIN_REPLY.to_string()),
        ]);
        let (parts, fallbacks) = server_summary(&shaped, &plain, &meeting(), 60);

        assert_eq!(parts.len(), 3);
        assert_eq!(
            shaped.told.lock().unwrap().len(),
            3,
            "every part is asked shaped"
        );
        assert_eq!(
            fallbacks,
            [
                Fallback {
                    part: 1,
                    of: 3,
                    why: Degenerate::EmptyLists
                },
                Fallback {
                    part: 3,
                    of: 3,
                    why: Degenerate::MostlyWhitespace
                },
            ]
        );
        assert_eq!(plain.sent.lock().unwrap().len(), 2);
    }

    #[test]
    fn whitespace_counts_as_mostly_whitespace_below_a_quarter_of_the_reply() {
        // The loops seen: 88 of 33,188 and 89 of 35,202 characters not
        // whitespace.
        let lopsided = |solid: usize, total: usize| {
            format!("{}{}", "x".repeat(solid), " ".repeat(total - solid))
        };
        assert!(mostly_whitespace(&lopsided(88, 33_188)));
        assert!(mostly_whitespace(&lopsided(89, 35_202)));
        assert!(mostly_whitespace(&lopsided(249, 1_000)));
        assert!(!mostly_whitespace(&lopsided(250, 1_000)));
        // Good replies were 69% to 84% not whitespace.
        assert!(!mostly_whitespace(&lopsided(690, 1_000)));
        assert!(!mostly_whitespace(GOOD));
        assert!(mostly_whitespace(""));
    }

    #[test]
    fn apples_owner_beside_a_speaker_labelled_none_is_described_word_for_word() {
        let reply = r#"{"key_points": [], "decisions": [], "action_items": []}"#;
        let turns = vec![
            turn(
                Some("none"),
                0,
                4_000,
                "We need to ship the parser by Friday.",
            ),
            turn(
                Some("Brian"),
                4_000,
                7_000,
                "Then we test the parser over the weekend.",
            ),
        ];
        let model = Shaped::replying(reply);
        summarise_shaped(&model, &turns, "", 10_000, &mut |_| {});

        let sent = model.sent.lock().unwrap().clone();
        assert_eq!(sent[0].0, PINNED_PLAIN);
        let owner = &action_fields(&sent[0].2)[0];
        assert_eq!(owner.name, "owner");
        assert_eq!(
            owner.description,
            "Who will do it, as the transcript labels that speaker, or <no owner> when the transcript does not say who."
        );
        assert_eq!(
            owner.shape,
            Shape::OneOf {
                name: "Owner".to_string(),
                choices: vec![
                    "none".to_string(),
                    "Brian".to_string(),
                    "<no owner>".to_string()
                ],
            }
        );
    }
}
