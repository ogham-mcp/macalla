// SPDX-License-Identifier: MIT
//! Wording for the main window's sidebar (`sidebar.rs`, drawn by
//! `apps/desktop/src/App.tsx`): the app's wording rule, one entry per label,
//! and the line under each page's title.

/// The group of pages about what the person said.
pub(crate) const YOUR_WORDS: &str = "Your words";
/// The group of pages that set Macalla up.
pub(crate) const SETUP: &str = "Setup";

pub(crate) const MEETINGS: &str = "Meetings";
pub(crate) const HISTORY: &str = "History";
pub(crate) const FILES: &str = "Files";
pub(crate) const DICTIONARY: &str = "Dictionary";
pub(crate) const DICTATION: &str = "Dictation";
pub(crate) const MODELS: &str = "Models";
pub(crate) const GENERAL: &str = "General";
pub(crate) const ABOUT: &str = "About";

/// The line under each page's title.
pub(crate) const MEETINGS_LEDE: &str = "Everything you have recorded or imported, newest first.";
pub(crate) const HISTORY_LEDE: &str =
    "What you dictated, newest first. Select a misheard word to add it to the dictionary.";
pub(crate) const FILES_LEDE: &str = "Turn a recording, or a transcript you received, into text you can copy. The file stays on this machine.";
pub(crate) const DICTIONARY_LEDE: &str = "Words and phrases that should always come out right, and how they sound when spoken. When a dictation gets one wrong, add it here. The same list works with every engine.";
pub(crate) const DICTATION_LEDE: &str =
    "Hold a key, speak, and the words land where you were typing.";
pub(crate) const MODELS_LEDE: &str = "What turns your voice into text. Nothing leaves this machine until you choose something that does, and the mark beside it says where it goes.";
pub(crate) const GENERAL_LEDE: &str = "How Macalla starts and behaves.";
pub(crate) const ABOUT_LEDE: &str =
    "Which version this is, its licence, and the models and code it is built on.";
