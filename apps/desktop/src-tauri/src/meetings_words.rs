// SPDX-License-Identifier: MIT
//! Wording for the Meetings page (`library.rs`, drawn by
//! `apps/desktop/src/pages/MeetingsPage.tsx`) and the sidebar's Start meeting
//! button: one entry per sentence, label and button, each a whole entry and
//! never glued from fragments. A placeholder is data only. Dates and clock
//! times are formatted by the page, as data.
//!
//! What a running meeting says about how much was heard comes with its
//! progress, worded in `meeting_words.rs`, as do the speakers' names and a
//! summary's list headings; the page reads those from there.

use macalla_core::meetings::{ImportSource, VoicesLost};

/// The sidebar's button that starts a meeting.
pub(crate) const START: &str = "Start meeting";

/// The sidebar's button while a meeting records: it opens the recording.
pub(crate) const RECORDING: &str = "Recording";

/// Beside a meeting in the list that Macalla closed on while it recorded,
/// kept from what was saved.
pub(crate) const CUT_SHORT_MARK: &str = "Cut short";

/// Beside a meeting in the list whose voices were not told apart to its
/// end, whatever the reason: its page says which (`voices_lost`).
pub(crate) const VOICES_LOST_MARK: &str = "Voices not told apart";

/// On the page of a meeting Macalla closed on while it recorded, and under
/// it on the Files page.
pub(crate) const CUT_SHORT: &str =
    "This meeting was cut short: Macalla closed before it ended, so its last part may be missing.";

/// On the page of a finished meeting whose voices were not told apart to its
/// end, and under it on the Files page, for each reason: this computer could
/// not keep up during the call, or the separator failed. Said until a later
/// pass tells the voices apart. A meeting that gave up separating keeps no
/// voice at all, even for what was heard before, so each says the whole
/// call shows as Others.
pub(crate) fn voices_lost(why: VoicesLost) -> &'static str {
    match why {
        VoicesLost::FellBehind | VoicesLost::SlowToFinish => {
            "Macalla could not tell the voices apart in this meeting, because this computer could \
             not keep up. Everyone on the call shows as Others."
        }
        VoicesLost::Failed => {
            "Macalla could not tell the voices apart in this meeting. All the words are here."
        }
    }
}

/// The group heading over the library's first day.
pub(crate) const TODAY: &str = "Today";

/// The group heading over the library's second day.
pub(crate) const YESTERDAY: &str = "Yesterday";

/// Shown in place of the list when nothing is kept yet.
pub(crate) const EMPTY: &str =
    "No meetings yet. Press Start meeting, or open a recording on the Files page, and it will be kept here.";

/// The library's search field, empty: its placeholder and its label.
pub(crate) const SEARCH_FIELD: &str = "Search meetings";

/// Under the search field while it is focused and empty: what can be typed
/// besides words. Whole, so no part of it is joined to another. The filter
/// keywords (`speaker`, `with`, `folder`, `before`, `after`, `longer`, `shorter`), the
/// dates and the digits are what the search reads, so they stay verbatim in
/// every language; only the words around them are translated.
pub(crate) const SEARCH_HINT: &str = "Words, \"a phrase\", speaker:name, with:name, folder:name, before:2026-12-31, after:2026-12-01, longer:30 or shorter:30 (minutes)";

/// The chip on a meeting that is in no folder; it opens the folder choice.
pub(crate) const FOLDER_ADD: &str = "Add to a folder";

/// The name of the folder choice, as a screen reader says it.
pub(crate) const FOLDER_FIELD: &str = "Folder";

/// The choice that takes a meeting out of its folder.
pub(crate) const FOLDER_NONE: &str = "No folder";

/// The choice that asks for a folder that does not exist yet.
pub(crate) const FOLDER_NEW: &str = "New folder…";

/// The name of the box where a new folder is named, as a screen reader says it.
pub(crate) const FOLDER_NAME_FIELD: &str = "New folder name";

/// Moves the meeting into the folder just named.
pub(crate) const FOLDER_SAVE: &str = "Move";

/// Closes the folder choice and changes nothing.
pub(crate) const FOLDER_CANCEL: &str = "Cancel";

/// The line under a folder's name, which heads the library while it shows
/// only that folder.
pub(crate) const FOLDER_LEDE: &str = "Meetings in this folder, newest first.";

/// Shown in place of the list when a search finds nothing.
pub(crate) const SEARCH_NONE: &str = "No meetings match.";

/// A meeting's length in a row and on its page. `{count}` is whole minutes,
/// at least one.
pub(crate) const MINUTES: &str = "{count} min";

/// Shown while the library is being read.
pub(crate) const LOADING: &str = "Loading…";

/// Shown in place of a meeting that is no longer kept.
pub(crate) const GONE: &str = "This meeting is no longer here.";

/// Back from a meeting to the library.
pub(crate) const BACK: &str = "Back to meetings";

/// The name of the box where a meeting's title is edited, as a screen reader
/// says it.
pub(crate) const TITLE_FIELD: &str = "Title";

pub(crate) const TAB_TRANSCRIPT: &str = "Transcript";
pub(crate) const TAB_NOTES: &str = "My notes";
pub(crate) const TAB_SUMMARY: &str = "Summary";

/// Shown in place of a transcript with no turns.
pub(crate) const NO_TRANSCRIPT: &str = "Nothing was heard in this meeting.";

/// The name of the box for My notes, as a screen reader says it.
pub(crate) const NOTES_FIELD: &str = "My notes";

/// In place of who said a summary item's quote and when, for an item whose
/// quote is in the person's notes and not in the transcript.
pub(crate) const FROM_NOTES: &str = "From your notes";

/// Above a summary written from only the start of notes that were too long
/// to send whole.
pub(crate) const NOTES_SHORTENED: &str = "Your notes were shortened to fit the summary.";

/// Above a summary written before the person's notes last changed, on the
/// Meetings page and the Files page. A new summary brings it up to date.
pub(crate) const SUMMARY_NOTES_CHANGED: &str =
    "This summary does not include your latest notes. Summarise again to bring it up to date.";

/// Shown in place of a summary when this meeting has none and cannot be
/// summarised from here.
pub(crate) const NO_SUMMARY: &str = "This meeting has no summary.";

/// The button that writes a summary of the meeting on the Files page.
pub(crate) const SUMMARISE: &str = "Summarise";

/// The same button when the provider that would write it is known.
/// `{provider}` is its name as Models gives it.
pub(crate) const SUMMARISE_WITH: &str = "Summarise with {provider}";

/// Said when whatever writes summaries (the notes model or Enhancement)
/// changed after the page showed where the text would go. One sentence for
/// both, because the person may have changed only one of them.
pub(crate) const CHOICE_CHANGED_SUMMARY: &str = "The choice that writes summaries changed after this page showed where the text would go, so nothing was sent. Check the page, then try again.";

/// Shown on the button while a summary is written.
pub(crate) const SUMMARISING: &str = "Summarising…";

/// Beside a running summary, once a part has started. `{provider}` is where
/// the transcript goes, `{part}` the part in hand and `{of}` how many.
pub(crate) const SUMMARISING_PART: &str = "Summarising with {provider}, part {part} of {of}";

/// The button that stops a running summary.
pub(crate) const SUMMARY_STOP: &str = "Stop";

/// Shown when no Enhancement provider is chosen, so nothing can be summarised.
pub(crate) const SUMMARY_NEEDS_PROVIDER: &str =
    "To summarise, choose an Enhancement provider on the Models page.";

/// Shown when a notes model is set but cannot be reached to write a summary.
pub(crate) const SUMMARY_NEEDS_NOTES_MODEL: &str =
    "To summarise, check the notes model on the Models page.";

/// Said when the notes model that was asked to write a summary sent nothing
/// back, whatever the reason.
pub(crate) const SUMMARY_NOTES_MODEL_NO_RESULT: &str =
    "The notes model could not produce a result. Try again, or check the notes model on the Models page.";

/// Said when the notes model could not even be set up to write a summary;
/// nothing was sent.
pub(crate) const SUMMARY_NOTES_MODEL_UNAVAILABLE: &str =
    "The notes model for the summary could not start. Check the notes model on the Models page.";

/// The Summary tab's Follow-up button, the heading over the draft it opens.
pub(crate) const FOLLOW_UP: &str = "Follow-up";

/// The line under the Follow-up heading.
pub(crate) const FOLLOW_UP_LEDE: &str =
    "A draft message made from the decisions and actions you kept. Copy it, then change it before you send it.";

/// Shown in place of the draft when the summary kept no decision and no action.
pub(crate) const FOLLOW_UP_NONE: &str =
    "There is nothing to put in a follow-up: this summary kept no decisions or actions.";

/// The name of the draft's box, as a screen reader says it.
pub(crate) const FOLLOW_UP_FIELD: &str = "Follow-up draft";

/// The draft's first lines, before its lists.
pub(crate) const FOLLOW_UP_OPENING: &str = "Thanks for today. Here is what we agreed.";

/// The heading over the draft's decisions.
pub(crate) const FOLLOW_UP_DECIDED: &str = "Decided";

/// The heading over the draft's actions.
pub(crate) const FOLLOW_UP_ACTIONS: &str = "Actions";

/// An action in the draft whose owner is known. `{owner}` and `{text}` are
/// data: the person's name and what they will do.
pub(crate) const FOLLOW_UP_ACTION_OWNED: &str = "{owner}: {text}";

/// Under a summary list with nothing in it.
pub(crate) const NONE: &str = "None.";

pub(crate) const COPY: &str = "Copy";
pub(crate) const COPIED: &str = "Copied.";

/// The meeting page's Delete button: the meeting goes to the Trash.
pub(crate) const DELETE: &str = "Move to Trash";

/// Asked beside the Delete button once it is pressed. `{days}` is how long
/// the Trash keeps a meeting.
pub(crate) const DELETE_ASK: &str =
    "Move this meeting to the Trash? You can restore it for {days} days.";

/// Confirms the move to the Trash.
pub(crate) const DELETE_CONFIRM: &str = "Move to Trash";

/// Leaves the meeting as it is.
pub(crate) const DELETE_KEEP: &str = "Keep it";

/// The sidebar entry that opens the Trash, and the Trash's heading.
pub(crate) const TRASH: &str = "Trash";

/// The line under the Trash's heading. `{days}` is how long a meeting stays.
pub(crate) const TRASH_LEDE: &str =
    "Deleted meetings stay here for {days} days, then are erased for good.";

/// Shown in place of the Trash's list when it holds nothing.
pub(crate) const TRASH_EMPTY: &str = "The Trash is empty.";

/// Under a trashed meeting with a day left.
pub(crate) const TRASH_LEFT_ONE: &str = "Deleted for good in 1 day";

/// Under a trashed meeting with more than a day left. `{days}` is whole days.
pub(crate) const TRASH_LEFT_MANY: &str = "Deleted for good in {days} days";

/// Under a trashed meeting that is due to be erased at the next sweep.
pub(crate) const TRASH_LEFT_NONE: &str = "Deleted for good today";

/// Brings a trashed meeting back to the library.
pub(crate) const TRASH_RESTORE: &str = "Restore";

/// Erases one trashed meeting now.
pub(crate) const TRASH_DELETE_NOW: &str = "Delete now";

/// Asked beside a trashed meeting once Delete now is pressed.
pub(crate) const TRASH_DELETE_ASK: &str = "Erase this meeting for good? This cannot be undone.";

/// Confirms erasing one trashed meeting.
pub(crate) const TRASH_DELETE_CONFIRM: &str = "Erase for good";

/// Erases everything in the Trash now.
pub(crate) const TRASH_EMPTY_BUTTON: &str = "Empty Trash";

/// Asked once Empty Trash is pressed.
pub(crate) const TRASH_EMPTY_ASK: &str =
    "Erase everything in the Trash for good? This cannot be undone.";

/// Confirms emptying the Trash.
pub(crate) const TRASH_EMPTY_CONFIRM: &str = "Empty Trash";

/// The recording's button that ends the meeting and keeps it.
pub(crate) const FINISH: &str = "Finish";

/// The recording's button that ends the meeting and keeps nothing.
pub(crate) const DISCARD: &str = "Discard";

/// Shown on the recording from the press until its first progress.
pub(crate) const STARTING: &str = "Starting…";

/// Shown on the recording once Finish or Discard was pressed.
pub(crate) const STOPPING: &str = "Stopping…";

/// The tooltip of a speaker's name in a transcript, which opens the box that
/// renames them.
pub(crate) const SPEAKER_EDIT: &str = "Rename this speaker";

/// The name of the box where a speaker is named, as a screen reader says it.
pub(crate) const SPEAKER_NAME_FIELD: &str = "Speaker name";

/// Carries out the rename. A blank name gives back the number.
pub(crate) const SPEAKER_RENAME: &str = "Rename";

/// Closes the speaker's box and keeps nothing.
pub(crate) const SPEAKER_CANCEL: &str = "Cancel";

/// The note under a transcript before anything is edited.
pub(crate) const SPEAKERS_HINT: &str = "Click a name to rename it. It changes everywhere in this meeting. Give two speakers the same name and they become one.";

/// The note while a speaker's box is open.
pub(crate) const SPEAKER_EDITING_HINT: &str =
    "Give two speakers the same name and they merge into one.";

/// The note after a rename. `{old}` is what the speaker was shown as, `{name}`
/// what they are now.
pub(crate) const SPEAKER_RENAMED: &str = "{old} is now {name}, everywhere in this meeting.";

/// The note after a rename to a name another speaker already had. `{old}` is
/// what the renamed speaker was shown as, `{name}` the other speaker's name.
pub(crate) const SPEAKER_MERGED: &str =
    "{name} is already in this meeting, so {old} and {name} are now one speaker.";

/// The note after a name is cleared. `{label}` is what the speaker is shown
/// as now, "Speaker 2".
pub(crate) const SPEAKER_CLEARED: &str =
    "The name is cleared. This speaker is {label} again, everywhere in this meeting.";

/// Said when the name asked for belongs to a speaker of another kind: You,
/// Others, or a person a file names.
pub(crate) const SPEAKER_NAME_TAKEN: &str =
    "That name is already used for another kind of speaker. Choose a different name.";

/// The small button on a line that lets the person say who spoke it.
pub(crate) const LINE_SPEAKER: &str = "Change speaker";

/// The name of the choice on a line, as a screen reader says it.
pub(crate) const LINE_SPEAKER_FIELD: &str = "Who spoke this line";

/// The choice on a line that gives it a speaker of its own, beside Others and
/// the speakers the meeting has.
pub(crate) const NEW_SPEAKER: &str = "New speaker";

/// The one line on the Meetings page when the model that tells voices apart is
/// not installed. `{size}` is whole megabytes, from the model's catalogue entry.
pub(crate) const SPEAKER_LABELS_OFFER: &str = "Speaker labels need a {size} MB download.";

/// [`SPEAKER_LABELS_OFFER`], where no call audio is heard.
pub(crate) const SPEAKER_LABELS_OFFER_FILES: &str =
    "Speaker labels for recordings you open on the Files page need a {size} MB download.";

/// The button beside that line; it starts the download the Models page starts.
pub(crate) const SPEAKER_LABELS_DOWNLOAD: &str = "Download";

/// The meeting pill's My notes field before anything is written in it.
pub(crate) const PILL_NOTES_PLACEHOLDER: &str = "Write anything you want to keep from this call.";

/// The collapsed meeting pill's accessible name and tooltip: a click opens
/// the live transcript.
pub(crate) const PILL_SHOW_TRANSCRIPT: &str = "Show the live transcript";

/// The open meeting pill's close button's accessible name and tooltip.
pub(crate) const PILL_HIDE_TRANSCRIPT: &str = "Hide the live transcript";

/// The choice beside an action item that says who will do it, as a screen
/// reader names it. Draft wording, for review.
pub(crate) const OWNER_FIELD: &str = "Who will do this";

/// The choice beside an action item for nobody. Draft wording, for review.
pub(crate) const OWNER_NONE: &str = "No owner";

/// Said when an action item's owner could not be changed: the meeting's
/// summary no longer has the item the page showed (it was written again
/// meanwhile), the owner is not one of the choices, or the library is off.
/// Draft wording, for review. The preview's `FIXTURE_OWNER_NOT_CHANGED` is a
/// copy of it.
pub(crate) const OWNER_NOT_CHANGED: &str =
    "The owner was not changed. Open the meeting again and try once more.";

/// The meeting page's tab for asking a question of the meeting.
pub(crate) const TAB_ASK: &str = "Ask";

/// The line above the question box. It says what the answer is made of and
/// what is left out of what is sent.
pub(crate) const ASK_LEDE: &str =
    "Ask about what was said. Every point in the answer quotes the transcript, and your notes are not sent.";

/// The question box's name, as a screen reader says it.
pub(crate) const ASK_FIELD: &str = "Your question";

/// The button that asks, when the provider that would answer is known.
/// `{provider}` is its name as Models gives it, as on the Summarise button.
pub(crate) const ASK_WITH: &str = "Ask with {provider}";

/// Shown in place of the Ask button when no Enhancement provider is chosen.
pub(crate) const ASK_NEEDS_PROVIDER: &str =
    "To ask a question, choose an Enhancement provider on the Models page.";

/// The four questions offered as buttons. Each one fills the box.
pub(crate) const ASK_SUGGEST_DECIDED: &str = "What was decided?";
pub(crate) const ASK_SUGGEST_AGREED: &str = "What did I agree to do?";
pub(crate) const ASK_SUGGEST_OPEN: &str = "What is still open?";
pub(crate) const ASK_SUGGEST_DATES: &str = "What dates or deadlines came up?";

/// Shown on the Ask tab while a question is out.
pub(crate) const ASKING: &str = "Asking…";

/// Beside a running question, once a part has started. `{provider}` is where
/// the transcript goes, `{part}` the part in hand and `{of}` how many.
pub(crate) const ASKING_PART: &str = "Asking with {provider}, part {part} of {of}";

/// Said when a question is stopped before its last reply came back.
pub(crate) const ASK_STOPPED: &str = "The question was stopped.";

/// Said when the question holds nothing but whitespace.
pub(crate) const ASK_EMPTY: &str = "Type a question first.";

/// In place of points, when every part was asked and none answered.
pub(crate) const ASK_NOT_ANSWERED: &str = "This meeting doesn't seem to answer that.";

/// In place of points, when no part that was asked answered but some could
/// not be asked, or none could.
pub(crate) const ASK_NOT_KNOWN: &str =
    "Some parts of this meeting could not be asked, so it may still answer that.";

/// After the points, when some parts of the meeting could not be asked.
pub(crate) const ASK_PARTIAL: &str =
    "Some parts of this meeting could not be asked, so there may be more.";

/// Under an answer with points: what each quote promises, and that whether
/// the answer is right is the reader's to judge. Its own entry, since a
/// summary's sentence speaks of a point backed by its quote.
pub(crate) const ASK_QUOTES: &str = "Each point quotes what was really said, and who said it and when. Whether it answers your question is yours to judge.";

/// Said when a question could not be started.
pub(crate) const ASK_NOT_STARTED: &str = "Could not start the question. Try again.";

/// Said when something went wrong while a question was being answered.
pub(crate) const ASK_WENT_WRONG: &str =
    "Something went wrong with the question, and nothing was kept.";

/// Said when a job starts while a question is still being answered.
pub(crate) const ASK_BUSY: &str =
    "A question about a meeting is still being answered. Wait for it, or stop it.";

/// After the points, when exactly one more passed the check and was left out.
pub(crate) const ASK_CUT_ONE: &str = "1 more point was left out to keep the answer short.";

/// After the points, when more than one was left out. `{count}` is how many.
pub(crate) const ASK_CUT_MANY: &str = "{count} more points were left out to keep the answer short.";

/// The library's card for a question across meetings: its heading.
pub(crate) const ASK_LIBRARY_HEADING: &str = "Ask your meetings";

/// Under the heading when every meeting is in scope. It says what is sent.
/// `{count}` is the most meetings a question is sent.
pub(crate) const ASK_LIBRARY_LEDE: &str = "Ask about what was said in any meeting. The lines that hold your question's words are sent, from up to {count} meetings, and every point quotes one of them. Your notes are not sent.";

/// Under the heading when the library shows one folder. `{folder}` is its
/// name and `{count}` the most meetings a question is sent.
pub(crate) const ASK_FOLDER_LEDE: &str = "Ask about what was said in the meetings in {folder}. The lines that hold your question's words are sent, from up to {count} meetings, and every point quotes one of them. Your notes are not sent.";

/// Beside a running question across meetings, once a meeting has started.
/// `{provider}` is where the lines go, `{meeting}` the meeting in hand and
/// `{of}` how many.
pub(crate) const ASKING_MEETING: &str = "Asking with {provider}, meeting {meeting} of {of}";

/// A question sent while another is being answered: it is asked next.
/// `{question}` is the question as typed.
pub(crate) const ASK_NEXT: &str = "Asked next: {question}";

/// Under an answer across meetings, when one meeting was read. `{meeting}`
/// is its title.
pub(crate) const ASK_READ_ONE: &str = "Read {meeting}";

/// Under an answer across meetings, when more than one was read: the page
/// follows it with each meeting's title on its own, which opens it. The
/// titles are data and are not joined into the sentence.
pub(crate) const ASK_READ_LEAD: &str = "Read these meetings:";

/// Under each point of an answer across meetings: where it was said.
/// `{meeting}` is the meeting's title, `{quote}` the words quoted and
/// `{said}` who said them and when.
pub(crate) const ASK_LIBRARY_POINT_SOURCE: &str = "{meeting} · “{quote}” · {said}";

/// In place of points, when no meeting in scope holds the question's words,
/// so nothing was sent.
pub(crate) const ASK_LIBRARY_NONE_FOUND: &str =
    "No meeting has the words in your question, so nothing was sent.";

/// In place of an answer, when the question is written without spaces
/// between its words (Chinese, Japanese, Thai), whose words the library's
/// search cannot pick out.
pub(crate) const ASK_ACROSS_NEEDS_SPACES: &str =
    "Asking across meetings needs a question with spaces between its words, so nothing was sent.";

/// In place of an answer, when the question's words are in so many of the
/// meetings asked that they tell none apart, so nothing was sent.
pub(crate) const ASK_ACROSS_TOO_COMMON: &str = "Your question's words are in most of these meetings, so they don't say which ones to read, and nothing was sent. Try a word that only a few meetings would have.";

/// In place of an answer, when the question has no word long enough to look
/// for, so nothing was sent.
pub(crate) const ASK_ACROSS_NO_KEYWORD: &str =
    "Your question has no word to look for in your meetings, so nothing was sent.";

/// In place of points, when the meetings asked did not answer.
pub(crate) const ASK_LIBRARY_NOT_ANSWERED: &str =
    "The meetings that mention it don't seem to answer that.";

/// In place of points, when none answered but some could not be asked.
pub(crate) const ASK_LIBRARY_NOT_KNOWN: &str =
    "Some meetings could not be asked, so one of them may still answer that.";

/// In place of points, when every meeting picked failed before anything left,
/// so none was asked.
pub(crate) const ASK_LIBRARY_NONE_ASKED: &str =
    "None of the meetings with your question's words could be asked, so nothing was sent.";

/// After the points, when some meetings could not be asked.
pub(crate) const ASK_LIBRARY_PARTIAL: &str =
    "Some meetings could not be asked, so there may be more.";

/// The Meetings page's card for bringing in another app's transcript: its
/// heading, its sentence, and its button, which opens the file panel.
pub(crate) const IMPORT_HEADING: &str = "Import a transcript";
pub(crate) const IMPORT_LEDE: &str =
    "Bring in a transcript you exported from another app. It is kept here as a meeting with no recording.";
pub(crate) const IMPORT_BUTTON: &str = "Import from Otter…";

/// On the Import card, before anything is chosen: where the summary of an
/// imported meeting goes. `{provider}` is its name as Models gives it.
pub(crate) const IMPORT_SUMMARY_WITH: &str =
    "Its summary is written by {provider} as soon as it is in.";

/// On the Import card when no summary provider is chosen.
pub(crate) const IMPORT_NO_SUMMARY: &str =
    "It is not summarised, because no summary provider is chosen.";

/// The title of the file panel the Import button opens.
pub(crate) const IMPORT_CHOOSE_TITLE: &str = "Choose an Otter transcript (.txt)";

/// Under the Import button when the file chosen is a meeting already.
pub(crate) const ALREADY_IMPORTED: &str = "This transcript is already in your meetings.";

/// On the page of a meeting brought in from another app's transcript.
pub(crate) fn imported(from: ImportSource) -> &'static str {
    match from {
        ImportSource::Otter => "Imported from Otter. There is no recording.",
    }
}

/// When a file the person said is an Otter export is not in Otter's shape.
/// `{path}` is the file's path.
pub(crate) const NOT_OTTER_TXT: &str = "The file at {path} does not look like an Otter transcript.";

/// [`NOT_OTTER_TXT`] for the file at `path`.
pub(crate) fn not_otter_txt(path: &str) -> String {
    NOT_OTTER_TXT.replace("{path}", path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_library_points_source_carries_its_meeting_quote_and_speaker() {
        let names: Vec<&str> = ASK_LIBRARY_POINT_SOURCE
            .split('{')
            .skip(1)
            .filter_map(|rest| rest.split_once('}').map(|(name, _)| name))
            .collect();
        assert_eq!(names, ["meeting", "quote", "said"]);
    }
    use macalla_core::meeting_search::MeetingQuery;

    #[test]
    fn every_filter_example_in_the_search_hint_is_one_the_search_reads() {
        let examples: Vec<&str> = SEARCH_HINT
            .split_whitespace()
            .map(|t| t.trim_end_matches(','))
            .filter(|t| t.contains(':'))
            .collect();
        assert_eq!(examples.len(), 7, "{examples:?}");
        for example in examples {
            let query = MeetingQuery::parse(example);
            assert!(query.words.is_empty(), "{example} is read as a word");
            assert!(!query.is_empty(), "{example} is read as nothing");
        }
    }

    #[test]
    fn the_not_otter_sentence_names_the_file() {
        assert_eq!(
            not_otter_txt("/tmp/meeting.txt"),
            "The file at /tmp/meeting.txt does not look like an Otter transcript."
        );
    }
}
