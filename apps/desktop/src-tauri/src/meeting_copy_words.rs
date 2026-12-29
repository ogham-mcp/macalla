// SPDX-License-Identifier: MIT
//! Wording for the "Save meetings as Markdown" card (`meeting_copy.rs`, drawn
//! by `apps/desktop/src/pages/GeneralPage.tsx`'s `MarkdownCopyCard`): the
//! app's wording rule, one entry per sentence or label. The copy's code
//! returns typed reasons; this is where they become words.

/// The card's heading.
pub(crate) const HEADING: &str = "Save meetings as Markdown";

/// The card's one plain sentence.
pub(crate) const ABOUT: &str =
    "Keeps a copy of each meeting as a Markdown file in a folder you choose.";

/// The switch's label.
pub(crate) const ON: &str = "Save a Markdown copy of each meeting";

/// The chosen folder, `{folder}` being its path.
pub(crate) const FOLDER: &str = "Folder: {folder}";

/// Where the folder goes until one is chosen.
pub(crate) const NO_FOLDER: &str = "No folder chosen yet.";

/// The button that opens the folder panel.
pub(crate) const CHOOSE: &str = "Choose folder…";

/// The folder panel's title.
pub(crate) const CHOOSE_TITLE: &str = "Choose a folder for your meetings";

/// The button that takes the suggested folder, `{folder}` being its path.
pub(crate) const USE_SUGGESTED: &str = "Use {folder}";

/// The transcript's switch.
pub(crate) const TRANSCRIPT: &str = "Include the transcript";

/// Shown while no folder is chosen, because the copy is off until one is:
/// a folder that syncs sends the files away from this Mac.
pub(crate) const SYNC_WARNING: &str =
    "Documents often syncs to the cloud. A file saved in a synced folder leaves this computer.";

/// Shown when the chosen folder is in iCloud Drive.
pub(crate) const SYNCED_ICLOUD: &str =
    "This folder is in iCloud Drive, so the files leave this computer.";

/// Shown when the chosen folder is in OneDrive.
pub(crate) const SYNCED_ONEDRIVE: &str =
    "This folder is in OneDrive, so the files leave this computer.";

/// Shown when the chosen folder is in another cloud service's folder.
pub(crate) const SYNCED_OTHER: &str =
    "This folder is kept by a cloud service, so the files leave this computer.";

/// Said when the switch is turned on with no folder chosen.
pub(crate) const NEEDS_FOLDER: &str = "Choose a folder first.";

/// Said when the folder's name cannot be kept, because it is not text.
pub(crate) const FOLDER_NOT_USABLE: &str =
    "Macalla cannot use that folder, because its name cannot be kept as text. Choose another.";

/// Said when the suggested folder could not be made.
pub(crate) const COULD_NOT_MAKE_FOLDER: &str = "Macalla could not make that folder.";

/// Shown under the card when the folder is gone.
pub(crate) const FOLDER_MISSING: &str =
    "Macalla cannot find the folder, so meetings are not being copied. Choose it again.";

/// Shown under the card when the folder could not be read.
pub(crate) const COULD_NOT_READ: &str =
    "Macalla could not read the folder, so a meeting was not copied.";

/// Shown under the card when one meeting's file in the folder could not be
/// read.
pub(crate) const COULD_NOT_READ_FILE: &str =
    "Macalla could not read a meeting's file in the folder.";

/// Shown under the card when a file could not be written.
pub(crate) const COULD_NOT_WRITE: &str = "Macalla could not write a meeting's file to the folder.";

/// Shown under the card when a file with a meeting's id could not be updated,
/// `{file}` being the file's name.
pub(crate) const LEFT_ALONE: &str =
    "Macalla left {file} alone: it carries a meeting's id but cannot be updated safely.";
