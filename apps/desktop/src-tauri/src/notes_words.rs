// SPDX-License-Identifier: MIT
//! What the Models page's Notes model card says, worded here and nowhere
//! else (user-facing wording lives in one place per app). The models
//! themselves -- names, tags, sizes, licences and the `ollama pull` line --
//! are data from `macalla_session::choice::NOTES_MODELS`, not wording.
//!
//! Each entry is a whole sentence or a whole label, never glued from
//! fragments. Placeholders are named and are data only.
//!
//! A first draft, for review.

/// The card's heading.
pub(crate) const HEADING: &str = "Notes model";

/// The card's one sentence.
pub(crate) const ABOUT: &str = "Optional. A model on your own Ollama server writes meeting \
                                summaries instead of your Enhancement choice. Dictation is not \
                                changed.";

/// On a Mac with less than 16 GB of memory, on the row of each model that
/// needs more to run here: under a checked server on this Mac, in place of
/// the row's Use button, and as the error when that model is chosen anyway.
/// A draft, for review.
pub(crate) const NEEDS_MEMORY: &str = "On this Mac this model needs 16 GB of memory or more. A \
                                       server on another computer works.";

/// Under the card's sentence: how a model gets onto the server.
pub(crate) const HOW: &str = "Macalla doesn't download these. Run a model's command in Terminal \
                              on the computer that runs Ollama, then check the server here.";

/// The label beside the server address field.
pub(crate) const ADDRESS_LABEL: &str = "Server address";

/// The button that lists what the server has.
pub(crate) const CHECK: &str = "Check";

/// The button that puts a model's pull command on the clipboard.
pub(crate) const COPY: &str = "Copy";

/// Beside the Copy button, once the command is on the clipboard.
pub(crate) const COPIED: &str = "Copied";

/// Before the server has been checked.
pub(crate) const CHECK_FIRST: &str = "Check the server to see which models are ready.";

/// A model's row once the server lists it.
pub(crate) const READY: &str = "Ready";

/// A model's row when the checked server does not list it.
pub(crate) const NOT_ON_SERVER: &str = "Not on this server yet.";

/// The button on a ready model's row.
pub(crate) const USE: &str = "Use for summaries";

/// In place of that button, on the model summaries use now.
pub(crate) const IN_USE: &str = "In use";

/// The button that clears the choice.
pub(crate) const CLEAR: &str = "Use Enhancement instead";

/// Under the model rows, when the checked server is not this computer.
pub(crate) const REMOTE: &str = "Meeting transcripts are sent to this server to be summarised.";

/// The error when choosing a model with no server address.
pub(crate) const NO_ADDRESS: &str = "Enter the server's address first.";

/// A model's row, under its name. `{size}` is its size in gigabytes, to two
/// places, and `{licence}` its licence's SPDX id.
const DETAIL: &str = "A {size} GB download, {licence}.";

pub(crate) fn detail(size: &str, licence: &str) -> String {
    DETAIL.replace("{size}", size).replace("{licence}", licence)
}

/// The card's line saying what summaries use now. `{model}` is the model's
/// name and `{address}` the server's address.
const CHOSEN: &str = "Summaries use {model} at {address}.";

pub(crate) fn chosen(model: &str, address: &str) -> String {
    CHOSEN
        .replace("{model}", model)
        .replace("{address}", address)
}

/// The error when the page asks for a model that is not one of the three.
/// `{model}` is the id it asked for.
const NOT_OFFERED: &str = "{model} is not one of the notes models Macalla offers.";

pub(crate) fn not_offered(model: &str) -> String {
    NOT_OFFERED.replace("{model}", model)
}
