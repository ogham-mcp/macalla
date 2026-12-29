// SPDX-License-Identifier: MIT
//! Wording for a dictation with no speech model to run on (the app's wording
//! rule: one whole sentence per entry, a placeholder named in braces and
//! filled in here; a model's name, its size and a key's name are data). Each
//! entry says where it is shown.

/// The setup checklist's engine step (`commands.rs`'s `engine_step`), when
/// the chosen engine needs a download. `{model}` is the model's name and
/// `{size}` its size in whole megabytes.
const DOWNLOAD_TO_START: &str = "Download {model} ({size} MB) to start dictating.";

/// The overlay (`dictation.rs`'s `refuse_dictation`), for a few seconds after
/// a dictation was asked for with no engine ready. One short line, because
/// the overlay cuts off long text.
pub(crate) const NO_MODEL_OVERLAY: &str = "No speech model yet. Open Macalla to get one.";

/// The main window's notice bar, after the same press, where the platform has
/// a global shortcut. `{shortcut}` is the key as its cap reads.
const NO_MODEL_NOTICE: &str = "No speech model is downloaded yet. Download one on the Models \
     page, then hold {shortcut} and speak.";

/// The same notice where the platform has no global shortcut (Linux today),
/// so the tray is the way in.
const NO_MODEL_NOTICE_TRAY: &str = "No speech model is downloaded yet. Download one on the Models \
     page, then choose Start Dictation from the tray.";

/// The switch for the model's own clean transcript, under the engine on the
/// Models page's In use card, shown only when the chosen engine offers one
/// (`commands.rs`'s `clean_transcript`).
pub(crate) const CLEAN_TRANSCRIPT_LABEL: &str = "Let the model remove filler words";

/// The sentence above that switch.
pub(crate) const CLEAN_TRANSCRIPT_ABOUT: &str = "This engine can leave out um, uh and repeated \
     words as it writes. It can also change a word you said, so it is off until you turn it on.";

/// The Models page's Graphics card card (`gpu.rs`), shown on Windows x64
/// only: its heading.
pub(crate) const GPU_HEADING: &str = "Graphics card";

/// That card's sentence.
pub(crate) const GPU_ABOUT: &str = "Runs speech models on your graphics card, which can be faster \
     for some models. Off by default, because some graphics drivers can make Macalla close.";

/// That card's switch.
pub(crate) const GPU_LABEL: &str = "Use the graphics card";

/// Under that switch.
pub(crate) const GPU_NOTE: &str = "Takes effect the next time Macalla starts. If Macalla then \
     closes or stops responding, turn this off again.";

/// On that card once, after a start found a model whose first run on the
/// graphics card never returned, and Macalla went back to the processor
/// (`gpu.rs`).
pub(crate) const GPU_SWITCHED_BACK: &str = "Macalla turned the graphics card off because it \
     closed last time before a model had finished its first run there. You can turn it on \
     again.";

/// On that card once, after two starts on the graphics card in a row ended
/// without a clean quit, and Macalla went back to the processor (`gpu.rs`).
pub(crate) const GPU_SWITCHED_BACK_UNCLEAN: &str = "Macalla turned the graphics card off \
     because it closed unexpectedly twice in a row while using it. You can turn it on again.";

/// The Models page's Speaker separation card heading (`commands.rs`'s
/// `speaker_separation_view`).
pub(crate) const SPEAKER_SEPARATION_HEADING: &str = "Speaker separation";

/// The sentence under that heading.
pub(crate) const SPEAKER_SEPARATION_ABOUT: &str =
    "Tells apart the voices on the other side of a call, up to eight, on this computer.";

/// The same card's line saying why the model is wanted, under the
/// sentence above.
pub(crate) const SPEAKER_SEPARATION_NEEDED: &str = "Needed to tell speakers apart in meetings.";

/// [`SPEAKER_SEPARATION_ABOUT`], where no call audio is heard: only opened
/// recordings have voices to tell apart.
pub(crate) const SPEAKER_SEPARATION_ABOUT_FILES: &str = "Tells apart the voices in a recording \
     you open on the Files page, up to eight, on this computer.";

/// [`SPEAKER_SEPARATION_NEEDED`], where no call audio is heard.
pub(crate) const SPEAKER_SEPARATION_NEEDED_FILES: &str =
    "Needed to tell speakers apart in recordings you open on the Files page.";

/// The same card's row, under the model's name. `{size}` is its size in
/// whole megabytes.
const SPEAKER_SEPARATION_SIZE: &str = "A {size} MB download.";

pub(crate) fn speaker_separation_size(megabytes: u64) -> String {
    SPEAKER_SEPARATION_SIZE.replace("{size}", &megabytes.to_string())
}

/// The Models page's error when removing the speaker separation model while
/// a live meeting is separating voices with it (`models.rs`'s
/// `model_remove`). `{model}` is the model's name.
const SEPARATION_IN_USE: &str =
    "{model} is in use by a meeting. End the meeting first, then remove it.";

pub(crate) fn separation_in_use(model: &str) -> String {
    SEPARATION_IN_USE.replace("{model}", model)
}

/// The Models page's row for a model Macalla no longer offers whose whole
/// file is still on this computer and is not the engine in use, on the
/// Transcription card under the local engines, beside its Remove button
/// (`models.rs`'s `replaced_views`). `{new}` is the name of the model that
/// took its place, `{old}` the replaced model's name, and `{size}` the old
/// file's size in whole megabytes.
const REPLACED_MODEL_ON_DISK: &str = "{new} has taken the place of {old}. The {old} file, {size} \
     MB, is still on this computer, and you can remove it.";

/// The same row while the replaced model is still the engine in use,
/// because its replacement is not downloaded yet, beside the replacement's
/// Download button. `{size}` is the replacement's download in whole
/// megabytes.
const REPLACED_MODEL_IN_USE: &str = "{new} has taken the place of {old}, which stays in use until \
     {new} is downloaded. The download is {size} MB.";

/// The same row when only part of a download of the replaced model is on
/// this computer, beside its Remove button. `{size}` is what is on disk, in
/// whole megabytes.
const REPLACED_MODEL_PARTIAL: &str = "{new} has taken the place of {old}. Part of a {old} \
     download, {size} MB, is still on this computer, and you can remove it.";

fn replaced_line(sentence: &str, old: &str, new: &str, megabytes: u64) -> String {
    sentence
        .replace("{new}", new)
        .replace("{old}", old)
        .replace("{size}", &megabytes.to_string())
}

pub(crate) fn replaced_model_on_disk(old: &str, new: &str, megabytes: u64) -> String {
    replaced_line(REPLACED_MODEL_ON_DISK, old, new, megabytes)
}

pub(crate) fn replaced_model_in_use(old: &str, new: &str, megabytes: u64) -> String {
    replaced_line(REPLACED_MODEL_IN_USE, old, new, megabytes)
}

pub(crate) fn replaced_model_partial(old: &str, new: &str, megabytes: u64) -> String {
    replaced_line(REPLACED_MODEL_PARTIAL, old, new, megabytes)
}

/// The Models page's error under a provider's transcription row
/// (`commands.rs`'s `transcription_choose_with`), when the page asked for a
/// model that provider does not offer by name. `{provider}` is the provider's
/// name and `{model}` the model id asked for.
const NOT_A_PROVIDER_MODEL: &str = "{provider} has no transcription model called {model} here.";

pub(crate) fn not_a_provider_model(provider: &str, model: &str) -> String {
    NOT_A_PROVIDER_MODEL
        .replace("{provider}", provider)
        .replace("{model}", model)
}

pub(crate) fn download_to_start(model: &str, megabytes: u64) -> String {
    DOWNLOAD_TO_START
        .replace("{model}", model)
        .replace("{size}", &megabytes.to_string())
}

/// The main window's notice: `shortcut` is the key as its cap reads, or
/// `None` where nothing listens for one.
pub(crate) fn no_model_notice(shortcut: Option<&str>) -> String {
    match shortcut {
        Some(name) => NO_MODEL_NOTICE.replace("{shortcut}", name),
        None => NO_MODEL_NOTICE_TRAY.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_speaker_separation_card_says_what_it_does_and_its_size() {
        assert_eq!(SPEAKER_SEPARATION_HEADING, "Speaker separation");
        assert_eq!(
            SPEAKER_SEPARATION_ABOUT,
            "Tells apart the voices on the other side of a call, up to eight, on this computer."
        );
        assert_eq!(
            SPEAKER_SEPARATION_NEEDED,
            "Needed to tell speakers apart in meetings."
        );
        assert_eq!(speaker_separation_size(108), "A 108 MB download.");
        assert_eq!(
            separation_in_use("Nemotron 3 Diarization"),
            "Nemotron 3 Diarization is in use by a meeting. End the meeting first, then remove it."
        );
    }

    #[test]
    fn the_replaced_model_line_names_both_models_and_the_old_files_size() {
        let said = replaced_model_on_disk("Whisper Medium", "Whisper Large v3 Turbo", 831);
        assert_eq!(
            said,
            "Whisper Large v3 Turbo has taken the place of Whisper Medium. The Whisper Medium \
             file, 831 MB, is still on this computer, and you can remove it."
        );
    }

    #[test]
    fn the_replaced_model_lines_for_in_use_and_a_part_download_are_whole() {
        assert_eq!(
            replaced_model_in_use("Whisper Medium", "Whisper Large v3 Turbo", 886),
            "Whisper Large v3 Turbo has taken the place of Whisper Medium, which stays in use \
             until Whisper Large v3 Turbo is downloaded. The download is 886 MB."
        );
        assert_eq!(
            replaced_model_partial("Whisper Medium", "Whisper Large v3 Turbo", 2),
            "Whisper Large v3 Turbo has taken the place of Whisper Medium. Part of a Whisper \
             Medium download, 2 MB, is still on this computer, and you can remove it."
        );
    }

    #[test]
    fn the_unknown_model_line_names_the_provider_and_the_model() {
        let said = not_a_provider_model("Mistral", "voxtral-x");
        assert_eq!(
            said,
            "Mistral has no transcription model called voxtral-x here."
        );
    }

    #[test]
    fn the_download_line_fills_the_model_and_the_size() {
        let said = download_to_start("Parakeet", 640);
        assert_eq!(said, "Download Parakeet (640 MB) to start dictating.");
    }

    #[test]
    fn the_notice_names_the_shortcut_where_there_is_one() {
        let said = no_model_notice(Some("Right Ctrl"));
        assert!(said.ends_with("then hold Right Ctrl and speak."), "{said}");
        assert!(!said.contains('{'), "a placeholder was left in: {said}");
    }

    #[test]
    fn the_notice_sends_to_the_tray_where_there_is_no_shortcut() {
        let said = no_model_notice(None);
        assert!(
            said.ends_with("choose Start Dictation from the tray."),
            "{said}"
        );
        assert!(!said.contains("hold"), "{said}");
    }
}
