// SPDX-License-Identifier: MIT
//! The setup checklist's two model steps: which speech model to use, and the
//! Meetings step that downloads the speaker separation model in the
//! background. Views and the skip only; the downloads, the pending choice
//! and the separation verdict are `models.rs`'s, and the permission and
//! engine steps stay in `commands.rs`'s `setup_steps`.

use crate::command_error::CommandError;
use crate::onboarding_words as words;
use macalla_engines::registry::{self, Availability};
use macalla_platform::Os;
use macalla_session::live_meeting::HEARS_CALL_AUDIO;
use macalla_session::separation::LiveSeparation;
use serde::Serialize;

/// The speech model step: the question, the platform default proposed, and
/// a choice made before its model was here.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct SpeechStepView {
    pub heading: &'static str,
    pub question: &'static str,
    /// The platform default's engine id, proposed until something is chosen.
    pub proposed: String,
    /// "Use {model}? ...", or `None` when this build has no default engine.
    pub proposal: Option<String>,
    /// The button accepting the proposal.
    pub use_proposed: String,
    pub choose_another: &'static str,
    pub use_label: &'static str,
    pub download_label: &'static str,
    /// Whether the person has chosen: a stored engine choice, or one waiting
    /// on its download.
    pub decided: bool,
    /// The engine id chosen while its model downloads, applied when it lands.
    pub pending: Option<String>,
    /// What the step says under that choice.
    pub pending_line: Option<String>,
}

/// The Meetings step. Only where it can run ([`meetings_step_offered`]).
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct MeetingsStepView {
    /// The catalogue id, for download, cancel and its state in the models list.
    pub model: String,
    pub heading: &'static str,
    pub about: &'static str,
    /// The size line, the Models page's own.
    pub size: String,
    /// The person skipped it here, so it is not started again.
    pub skipped: bool,
    pub skip: &'static str,
    pub skipped_line: &'static str,
    pub download_label: &'static str,
    pub retry_label: &'static str,
}

/// Both model steps, for the checklist.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct OnboardingModelsView {
    pub speech: SpeechStepView,
    /// `None` where the Meetings step is not shown.
    pub meetings: Option<MeetingsStepView>,
}

/// What the Meetings step says once the speed check has run.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct SeparationVerdictView {
    /// `fits`, `too-slow` or `check-failed`.
    pub live: &'static str,
    pub line: &'static str,
}

pub(crate) fn verdict_view(verdict: LiveSeparation) -> SeparationVerdictView {
    verdict_view_on(HEARS_CALL_AUDIO, verdict)
}

fn verdict_view_on(hears_call: bool, verdict: LiveSeparation) -> SeparationVerdictView {
    // With no call audio a meeting hears the microphone alone
    // ([`HEARS_CALL_AUDIO`]), so no speaker is labelled in it, however fast
    // the computer. Opened recordings are still separated.
    let pick = |heard, unheard| if hears_call { heard } else { unheard };
    match verdict {
        LiveSeparation::Fits { .. } => SeparationVerdictView {
            live: "fits",
            line: pick(words::LIVE_FITS, words::LABELS_IN_FILES),
        },
        LiveSeparation::TooSlow { .. } => SeparationVerdictView {
            live: "too-slow",
            line: pick(words::LIVE_TOO_SLOW, words::LABELS_IN_FILES),
        },
        LiveSeparation::CheckFailed => SeparationVerdictView {
            live: "check-failed",
            line: pick(words::LIVE_CHECK_FAILED, words::CHECK_FAILED_FILES),
        },
    }
}

/// Whether the Meetings step is shown: on macOS and Windows, and only in a
/// build that can run the separation model. Where no call audio is heard
/// ([`HEARS_CALL_AUDIO`]) the model still labels opened recordings. Linux is
/// left out until it has call capture.
fn meetings_step_offered(os: Os, separator_compiled_in: bool) -> bool {
    separator_compiled_in && os != Os::Linux
}

fn meetings_step(
    os: Os,
    hears_call: bool,
    separator_compiled_in: bool,
    skipped: bool,
) -> Option<MeetingsStepView> {
    if !meetings_step_offered(os, separator_compiled_in) {
        return None;
    }
    let model = macalla_engines::models::NEMOTRON_DIARIZATION;
    Some(MeetingsStepView {
        model: model.id.to_string(),
        heading: words::MEETINGS_HEADING,
        about: if hears_call {
            words::MEETINGS_ABOUT
        } else {
            words::MEETINGS_ABOUT_FILES
        },
        size: crate::engine_words::speaker_separation_size(model.megabytes()),
        skipped,
        skip: words::SKIP,
        skipped_line: words::SKIPPED,
        download_label: words::DOWNLOAD,
        retry_label: words::RETRY,
    })
}

/// Whether the Meetings step starts the download by itself: on its first
/// showing ever (`first_offer`), and only for a model that is not here at
/// all and was not skipped. Every later showing, and a partial file, waits
/// for the person.
fn should_auto_start(first_offer: bool, skipped: bool, absent: bool) -> bool {
    first_offer && !skipped && absent
}

/// The proposal for the default engine `name`, by what it still needs.
fn proposal(name: &str, availability: &Availability) -> Option<String> {
    match availability {
        Availability::Ready => Some(words::propose_ready(name)),
        Availability::NeedsDownload { megabytes, .. } => {
            Some(words::propose_download(name, *megabytes))
        }
        Availability::NotCompiledIn | Availability::Unavailable(_) => None,
    }
}

/// An engine's name, and whether it can dictate now.
type EngineLookup<'a> = &'a dyn Fn(&str) -> Option<(String, Availability)>;

/// The speech step for `chosen` (the stored engine id, `None` for the
/// default), `pending` (one waiting on its download) and `default`, the
/// platform's default engine id, looking engines up through `find`.
fn speech_step(
    chosen: Option<&str>,
    pending: Option<&str>,
    default: &str,
    find: EngineLookup<'_>,
) -> SpeechStepView {
    let proposed = find(default);
    let proposed_name = proposed
        .as_ref()
        .map_or(default.to_string(), |(name, _)| name.clone());
    let pending_line = pending.map(|id| {
        let name = find(id).map_or(id.to_string(), |(name, _)| name);
        let current = find(chosen.unwrap_or(default))
            .filter(|(_, availability)| availability.is_ready())
            .map(|(name, _)| name);
        words::pending(&name, current.as_deref())
    });
    SpeechStepView {
        heading: words::SPEECH_HEADING,
        question: words::SPEECH_QUESTION,
        proposed: default.to_string(),
        proposal: proposed
            .as_ref()
            .and_then(|(name, availability)| proposal(name, availability)),
        use_proposed: words::use_model(&proposed_name),
        choose_another: words::CHOOSE_ANOTHER,
        use_label: words::USE,
        download_label: words::DOWNLOAD,
        decided: chosen.is_some() || pending.is_some(),
        pending: pending.map(str::to_string),
        pending_line,
    }
}

fn registry_lookup(id: &str) -> Option<(String, Availability)> {
    registry::find(id).map(|info| (info.name.to_string(), info.availability))
}

/// Both model steps as they stand now. An engine left waiting on a model
/// that is already here is chosen first, unless its download or a warm-up
/// is still under way, and dictation switches to it.
#[tauri::command]
pub fn onboarding_models(
    history: tauri::State<'_, crate::history::HistoryHandle>,
    dictator: tauri::State<'_, crate::dictation::Dictator>,
    downloads: tauri::State<'_, crate::models::Downloads>,
) -> OnboardingModelsView {
    if crate::models::choose_waiting_unless_busy(&history, &downloads, &crate::models::engine_ready)
    {
        dictator.send(crate::dictation::Command::SwitchEngine);
    }
    let chosen = history.engine_choice();
    let pending = history.pending_engine();
    OnboardingModelsView {
        speech: speech_step(
            chosen.as_deref(),
            pending.as_deref(),
            registry::default_engine_id(),
            &registry_lookup,
        ),
        meetings: meetings_step(
            Os::HERE,
            HEARS_CALL_AUDIO,
            macalla_engines::models::separation_compiled_in(),
            history.separation_skipped(),
        ),
    }
}

/// The Meetings step, shown: start its download the first time ever, as
/// [`should_auto_start`] decides, and remember that it was offered. Returns
/// whether a download started. Nothing starts where the step is not shown,
/// or when History cannot record the offer.
#[tauri::command]
pub fn separation_offer(
    app: tauri::AppHandle,
    history: tauri::State<'_, crate::history::HistoryHandle>,
    downloads: tauri::State<'_, crate::models::Downloads>,
    dictator: tauri::State<'_, crate::dictation::Dictator>,
) -> Result<bool, CommandError> {
    let spec = &macalla_engines::models::NEMOTRON_DIARIZATION;
    let absent = || {
        matches!(
            macalla_engines::models::Store::shared().status(spec),
            macalla_engines::models::ModelStatus::Absent
        )
    };
    if !offer_starts_download(
        &history,
        Os::HERE,
        HEARS_CALL_AUDIO,
        macalla_engines::models::separation_compiled_in(),
        absent,
    )? {
        return Ok(false);
    }
    crate::models::start_download(app, &downloads, &dictator, &history, spec)?;
    Ok(true)
}

/// Whether the Meetings step, shown, starts its download now: only where
/// the step is shown at all ([`meetings_step_offered`]), which is the only
/// case that uses up the one offer, and then as [`should_auto_start`]
/// decides for the first offer, the skip and whether the model is `absent`.
/// Where no call audio is heard nothing starts by itself and the offer is not
/// used up: the step's Download button is the offer.
fn offer_starts_download(
    history: &crate::history::HistoryHandle,
    os: Os,
    hears_call: bool,
    separator_compiled_in: bool,
    absent: impl FnOnce() -> bool,
) -> Result<bool, CommandError> {
    if !hears_call || !meetings_step_offered(os, separator_compiled_in) {
        return Ok(false);
    }
    let first = history.take_separation_offer()?;
    Ok(should_auto_start(
        first,
        history.separation_skipped(),
        absent(),
    ))
}

/// Skip the Meetings step's download, so a later launch does not start it
/// again, or take the skip back. Stopping a download already running is the
/// page's `model_cancel`.
#[tauri::command]
pub fn separation_skip(
    history: tauri::State<'_, crate::history::HistoryHandle>,
    skipped: bool,
) -> Result<(), CommandError> {
    history.set_separation_skipped(skipped)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn engines(id: &str) -> Option<(String, Availability)> {
        match id {
            "apple-speech" => Some(("Apple Speech".into(), Availability::Ready)),
            "parakeet" => Some((
                "Parakeet".into(),
                Availability::NeedsDownload {
                    name: "Parakeet TDT 0.6B v3".into(),
                    megabytes: 739,
                },
            )),
            "whisper" => Some(("Whisper".into(), Availability::NotCompiledIn)),
            _ => None,
        }
    }

    #[test]
    fn on_a_mac_apple_speech_is_proposed_as_ready_until_something_is_chosen() {
        let step = speech_step(None, None, "apple-speech", &engines);
        assert_eq!(step.proposed, "apple-speech");
        assert_eq!(
            step.proposal.as_deref(),
            Some("Use Apple Speech? It is ready now, with nothing to download.")
        );
        assert_eq!(step.use_proposed, "Use Apple Speech");
        assert!(!step.decided);
        assert_eq!(step.pending, None);
        assert_eq!(step.pending_line, None);
        assert_eq!(step.question, words::SPEECH_QUESTION);
    }

    #[test]
    fn elsewhere_parakeet_is_proposed_with_its_download_size() {
        let step = speech_step(None, None, "parakeet", &engines);
        assert_eq!(
            step.proposal.as_deref(),
            Some("Use Parakeet? It is a 739 MB download.")
        );
        assert_eq!(step.use_proposed, "Use Parakeet");
    }

    #[test]
    fn a_stored_choice_decides_the_step() {
        let step = speech_step(Some("apple-speech"), None, "apple-speech", &engines);
        assert!(step.decided);
    }

    #[test]
    fn a_pending_choice_says_apple_speech_carries_on_until_it_lands() {
        let step = speech_step(None, Some("parakeet"), "apple-speech", &engines);
        assert!(step.decided);
        assert_eq!(step.pending.as_deref(), Some("parakeet"));
        assert_eq!(
            step.pending_line.as_deref(),
            Some("Parakeet will be used once it has downloaded. Until then, Apple Speech is used.")
        );
    }

    #[test]
    fn a_pending_choice_with_nothing_ready_names_no_engine_in_use() {
        let step = speech_step(None, Some("parakeet"), "parakeet", &engines);
        assert_eq!(
            step.pending_line.as_deref(),
            Some("Parakeet will be used once it has downloaded.")
        );
    }

    #[test]
    fn a_default_that_cannot_run_here_is_not_proposed() {
        let step = speech_step(None, None, "whisper", &engines);
        assert_eq!(step.proposal, None);
        let step = speech_step(None, None, "nothing", &engines);
        assert_eq!(step.proposal, None);
        assert_eq!(step.use_proposed, "Use nothing");
    }

    #[test]
    fn the_meetings_step_shows_on_macos_and_windows_only_where_the_model_can_run() {
        assert!(meetings_step(Os::MacOs, true, true, false).is_some());
        assert!(meetings_step(Os::Windows, true, true, false).is_some());
        assert!(meetings_step(Os::Linux, true, true, false).is_none());
        assert!(meetings_step(Os::MacOs, true, false, false).is_none());
        assert!(meetings_step(Os::Windows, true, false, false).is_none());
    }

    #[test]
    fn the_meetings_step_names_the_separation_model_its_size_and_the_skip() {
        let step = meetings_step(Os::MacOs, true, true, true).expect("shown on a Mac");
        let model = macalla_engines::models::NEMOTRON_DIARIZATION;
        assert_eq!(step.model, model.id);
        assert_eq!(step.size, "A 108 MB download.");
        assert!(step.skipped);
        assert_eq!(step.heading, "Meetings");
        assert_eq!(step.skip, "Skip");
        assert_eq!(
            step.skipped_line,
            "Skipped. You can download it later on the Models page."
        );
        assert!(!meetings_step(Os::MacOs, true, true, false).unwrap().skipped);
    }

    #[test]
    fn the_download_starts_by_itself_only_on_the_first_showing_of_an_absent_unskipped_model() {
        assert!(should_auto_start(true, false, true));
        // Every later showing: a revoked permission bringing the checklist
        // back, or a failed download being shown again.
        assert!(!should_auto_start(false, false, true));
        // Skipped, or removed on purpose (which records a skip).
        assert!(!should_auto_start(true, true, true));
        // Already here, or partly: Resume is the person's.
        assert!(!should_auto_start(true, false, false));
    }

    #[test]
    fn the_shown_meetings_step_starts_its_download_on_its_first_showing_only() {
        let history = crate::history::HistoryHandle::in_memory_for_test();
        assert!(offer_starts_download(&history, Os::MacOs, true, true, || true).unwrap());
        // The checklist coming back, or the page shown again.
        assert!(!offer_starts_download(&history, Os::MacOs, true, true, || true).unwrap());
    }

    #[test]
    fn where_the_meetings_step_is_not_shown_nothing_starts_and_the_offer_is_kept() {
        let history = crate::history::HistoryHandle::in_memory_for_test();
        assert!(!offer_starts_download(&history, Os::Linux, true, true, || true).unwrap());
        assert!(!offer_starts_download(&history, Os::Windows, true, false, || true).unwrap());
        assert!(
            offer_starts_download(&history, Os::Windows, true, true, || true).unwrap(),
            "the one offer is still there"
        );
    }

    #[test]
    fn the_meetings_step_offers_retry() {
        let step = meetings_step(Os::Windows, true, true, false).expect("shown on Windows");
        assert_eq!(step.retry_label, "Retry");
    }

    #[test]
    fn with_no_call_audio_no_verdict_promises_live_labels() {
        let ready = "Ready. Speakers are labelled in recordings you open on the Files page.";
        for verdict in [
            LiveSeparation::Fits { rtf: 0.03 },
            LiveSeparation::TooSlow { rtf: 0.125 },
        ] {
            assert_eq!(verdict_view_on(false, verdict).line, ready);
        }
        // A check that failed may mean the model would not load, so this
        // one does not say it is ready.
        assert_eq!(
            verdict_view_on(false, LiveSeparation::CheckFailed).line,
            "Downloaded, but Macalla could not check it on this computer."
        );
    }

    #[test]
    fn with_no_call_audio_the_meetings_step_speaks_of_opened_recordings_only() {
        let step = meetings_step(Os::Windows, false, true, false).expect("still offered");
        assert_eq!(
            step.about,
            "Macalla needs this model to tell speakers apart in recordings you open on the \
             Files page."
        );
        let step = meetings_step(Os::MacOs, true, true, false).expect("shown on a Mac");
        assert_eq!(step.about, words::MEETINGS_ABOUT);
    }

    #[test]
    fn with_no_call_audio_the_download_is_offered_and_never_starts_by_itself() {
        let history = crate::history::HistoryHandle::in_memory_for_test();
        assert!(!offer_starts_download(&history, Os::Windows, false, true, || true).unwrap());
        assert!(
            history.take_separation_offer().unwrap(),
            "the one automatic offer is not used up"
        );
        let history = crate::history::HistoryHandle::in_memory_for_test();
        assert!(offer_starts_download(&history, Os::MacOs, true, true, || true).unwrap());
    }

    #[test]
    fn each_verdict_has_its_own_line() {
        let verdict_view = |verdict| verdict_view_on(true, verdict);
        let fits = verdict_view(LiveSeparation::Fits { rtf: 0.03 });
        assert_eq!(fits.live, "fits");
        assert_eq!(
            fits.line,
            "Ready. Speakers will be labelled live on this computer."
        );
        let slow = verdict_view(LiveSeparation::TooSlow { rtf: 0.125 });
        assert_eq!(slow.live, "too-slow");
        assert!(slow.line.contains("shows as Others"), "{}", slow.line);
        assert!(slow.line.contains("Recordings are still separated."));
        let failed = verdict_view(LiveSeparation::CheckFailed);
        assert_eq!(failed.live, "check-failed");
        assert_ne!(failed.line, slow.line);
    }
}
