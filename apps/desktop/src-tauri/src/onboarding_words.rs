// SPDX-License-Identifier: MIT
//! Wording for the setup checklist's two model steps (`onboarding.rs`, drawn
//! by `apps/desktop/src/pages/OnboardingSteps.tsx`): which speech model to
//! use, and the Meetings step's speaker separation download. The app's
//! wording rule: one whole sentence or label per entry, a placeholder named
//! in braces and filled in here; a model's name and its size are data.

/// The speech model step's heading.
pub(crate) const SPEECH_HEADING: &str = "Speech model";

/// The speech model step's one plain sentence, until a model is chosen.
pub(crate) const SPEECH_QUESTION: &str =
    "Which speech model do you want to use? You can change it later.";

/// The suggestion under that question, for a model that is ready now
/// (Apple Speech on a Mac). `{model}` is the engine's name.
const PROPOSE_READY: &str = "Use {model}? It is ready now, with nothing to download.";

/// The same suggestion for a model that needs a download first
/// (Parakeet elsewhere). `{model}` is the engine's name and `{size}` its
/// download in whole megabytes.
const PROPOSE_DOWNLOAD: &str = "Use {model}? It is a {size} MB download.";

/// The button that accepts the suggestion. `{model}` is the engine's
/// name.
const USE_MODEL: &str = "Use {model}";

/// The button that lists the other models to choose from.
pub(crate) const CHOOSE_ANOTHER: &str = "Choose another model";

/// A row's button, in that list, for a model that is ready.
pub(crate) const USE: &str = "Use";

/// A row's button for a model that needs a download, and the
/// Meetings step's button once skipped.
pub(crate) const DOWNLOAD: &str = "Download";

/// Under a chosen model that is still downloading, while another one
/// carries on. `{model}` is the chosen engine's name, `{current}` the one in
/// use until then.
const PENDING_WITH_CURRENT: &str =
    "{model} will be used once it has downloaded. Until then, {current} is used.";

/// The same, where nothing can dictate until it lands.
const PENDING: &str = "{model} will be used once it has downloaded.";

/// The Meetings step's heading.
pub(crate) const MEETINGS_HEADING: &str = "Meetings";

/// The Meetings step's one plain sentence.
pub(crate) const MEETINGS_ABOUT: &str = "Macalla needs this model to tell speakers apart in \
     meetings. It downloads in the background while you carry on.";

/// [`MEETINGS_ABOUT`], where no call audio is heard. Nothing downloads until
/// the person asks.
pub(crate) const MEETINGS_ABOUT_FILES: &str = "Macalla needs this model to tell speakers apart in \
     recordings you open on the Files page.";

/// The Meetings step's button that stops and skips the download.
pub(crate) const SKIP: &str = "Skip";

/// The Meetings step's button after its download failed or stopped.
pub(crate) const RETRY: &str = "Retry";

/// The Meetings step once skipped.
pub(crate) const SKIPPED: &str = "Skipped. You can download it later on the Models page.";

/// The Meetings step once the model is here and its speed check says
/// this computer keeps up with a call.
pub(crate) const LIVE_FITS: &str = "Ready. Speakers will be labelled live on this computer.";

/// The same, when the check says this computer is too slow.
pub(crate) const LIVE_TOO_SLOW: &str = "Ready, but this computer is too slow to label speakers \
     live, so the other side of a call shows as Others. Recordings are still separated.";

/// The same, when the check could not run.
pub(crate) const LIVE_CHECK_FAILED: &str = "Downloaded, but Macalla could not check this \
     computer's speed, so the other side of a call shows as Others. Recordings are still \
     separated.";

/// The same, where no call audio is heard, whatever the speed check said:
/// there is no other side to label live.
pub(crate) const LABELS_IN_FILES: &str =
    "Ready. Speakers are labelled in recordings you open on the Files page.";

/// The same, where no call audio is heard and the check could not run. The
/// model may not have loaded, so it does not say ready.
pub(crate) const CHECK_FAILED_FILES: &str =
    "Downloaded, but Macalla could not check it on this computer.";

pub(crate) fn propose_ready(model: &str) -> String {
    PROPOSE_READY.replace("{model}", model)
}

pub(crate) fn propose_download(model: &str, megabytes: u64) -> String {
    PROPOSE_DOWNLOAD
        .replace("{model}", model)
        .replace("{size}", &megabytes.to_string())
}

pub(crate) fn use_model(model: &str) -> String {
    USE_MODEL.replace("{model}", model)
}

/// The pending line: `current` is the engine dictating until `model` lands,
/// or `None` when nothing can.
pub(crate) fn pending(model: &str, current: Option<&str>) -> String {
    match current {
        Some(current) => PENDING_WITH_CURRENT
            .replace("{model}", model)
            .replace("{current}", current),
        None => PENDING.replace("{model}", model),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_suggestion_names_the_model_and_says_whether_it_downloads() {
        assert_eq!(
            propose_ready("Apple Speech"),
            "Use Apple Speech? It is ready now, with nothing to download."
        );
        assert_eq!(
            propose_download("Parakeet", 739),
            "Use Parakeet? It is a 739 MB download."
        );
        assert_eq!(use_model("Apple Speech"), "Use Apple Speech");
    }

    #[test]
    fn the_pending_line_names_what_dictates_until_then_where_something_can() {
        assert_eq!(
            pending("Parakeet", Some("Apple Speech")),
            "Parakeet will be used once it has downloaded. Until then, Apple Speech is used."
        );
        assert_eq!(
            pending("Parakeet", None),
            "Parakeet will be used once it has downloaded."
        );
    }

    #[test]
    fn no_entry_leaves_a_placeholder_unfilled() {
        for said in [
            propose_ready("A"),
            propose_download("A", 1),
            use_model("A"),
            pending("A", Some("B")),
            pending("A", None),
        ] {
            assert!(!said.contains('{'), "{said}");
        }
    }
}
