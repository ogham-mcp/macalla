// SPDX-License-Identifier: MIT
//! Which engines exist, whether each can run here, and how to open one.
//!
//! Every trigger asks this: the CLI, the tray, and later the agent interface.
//! Before it existed the CLI carried its own `cfg(target_os)` block, the
//! availability check, the construction and the error text -- and the tray was
//! about to grow a second copy that could disagree with the first about which
//! engine was running and why it was unavailable (the core is callable without the hotkey or the UI).
//!
//! Deliberately more than a factory. Choosing the platform's engine and
//! deciding whether it is usable are decisions that drive onboarding copy and
//! the settings screen, not wiring. What IS wiring -- picking an id, handling
//! the error -- stays with the caller.

use crate::models::ModelSpec;
use macalla_core::stt::SttEngine;
use macalla_core::{Error, Result};

/// Whether an engine can be used on this machine, right now.
///
/// Four states, not a bool, because they need different answers from the UI:
/// offer it, offer a download, say why not, or do not offer it at all.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Availability {
    /// Usable now.
    Ready,
    /// Not compiled into this build. Nothing the user can do.
    NotCompiledIn,
    /// Compiled in and would run here once its model is fetched: the model's
    /// name and its size in whole megabytes, as data, so each surface words
    /// its own sentence.
    NeedsDownload { name: String, megabytes: u64 },
    /// Compiled in but unusable here, with a reason fit to show a person.
    Unavailable(String),
}

impl Availability {
    pub fn is_ready(&self) -> bool {
        matches!(self, Availability::Ready)
    }
}

/// What a trigger needs to know about one engine without opening it.
#[derive(Debug, Clone)]
pub struct EngineInfo {
    pub id: &'static str,
    /// For a settings card. Plain English, no version numbers.
    pub name: &'static str,
    /// The heading the card lists it under: who made it.
    pub group: &'static str,
    /// The catalogue id of the model it runs on, or `None` for an engine
    /// that needs no download.
    pub model: Option<&'static str>,
    /// One sentence on what it is good for, so a person can choose without
    /// reading the website.
    pub blurb: &'static str,
    pub availability: Availability,
    /// BCP-47 tags usable right now. Empty unless [`Availability::Ready`].
    pub languages: Vec<String>,
    /// Tags the engine supports but which need downloading first. This is what
    /// onboarding offers; it is not an error.
    pub downloadable: Vec<String>,
}

/// Every engine this build knows about, whether or not it can run.
///
/// Includes engines that are not compiled in, so the settings screen can
/// describe an engine it cannot open rather than silently omitting it. A
/// catalogue model that is not for transcription is no engine and is left
/// out ([`crate::models::Purpose`]).
pub fn engines() -> Vec<EngineInfo> {
    engines_in(&crate::models::Store::shared())
}

/// [`engines`], with each downloaded model's state read from `store`.
pub fn engines_in(store: &crate::models::Store) -> Vec<EngineInfo> {
    let mut all = vec![apple_info()];
    all.extend(transcription_models().map(|spec| downloaded_info(spec, store)));
    all
}

/// The catalogue's models an engine runs on.
fn transcription_models() -> impl Iterator<Item = &'static ModelSpec> {
    crate::models::catalogue()
        .iter()
        .filter(|m| m.purpose() == crate::models::Purpose::Transcription)
}

fn apple_info() -> EngineInfo {
    let (availability, languages, downloadable) = apple_state();
    EngineInfo {
        id: crate::apple::ENGINE_ID,
        name: "Apple Speech",
        group: "Apple",
        model: None,
        blurb: "Built into macOS. Nothing to download, shows words as you speak, \
                and knows the languages installed on this Mac.",
        availability,
        languages,
        downloadable,
    }
}

/// All the knowledge about whether Apple Speech can run, in one place.
///
/// Three ways it cannot, and they need different words: wrong platform, not
/// compiled in, or compiled in on macOS 26 with no speech assets downloaded --
/// which is a fresh Mac, and the only one of the three the user can fix.
fn apple_state() -> (Availability, Vec<String>, Vec<String>) {
    if !cfg!(target_os = "macos") {
        return (
            Availability::Unavailable(format!(
                "Apple Speech is macOS only, and this is {}",
                std::env::consts::OS
            )),
            Vec::new(),
            Vec::new(),
        );
    }
    if !crate::apple::is_available() {
        // Either the feature is off, or the SDK was too old to build the
        // bridge, or the OS reports the engine unusable. From the caller's
        // side these are the same: it cannot be used and no download fixes it.
        return (Availability::NotCompiledIn, Vec::new(), Vec::new());
    }
    let installed = crate::apple::installed_locales();
    if installed.is_empty() {
        let supported = crate::apple::supported_locales();
        return (
            Availability::Unavailable(
                "no speech assets are installed for any language yet".to_string(),
            ),
            Vec::new(),
            supported,
        );
    }
    let downloadable = crate::apple::supported_locales()
        .into_iter()
        .filter(|l| !installed.contains(l))
        .collect();
    (Availability::Ready, installed, downloadable)
}

/// An engine that runs on a downloaded model. What its card says comes from
/// the model's catalogue entry, so adding a model on transcribe.cpp is one
/// entry there and nothing here.
fn downloaded_info(spec: &'static ModelSpec, store: &crate::models::Store) -> EngineInfo {
    let (availability, languages) = downloaded_state(spec, store);
    EngineInfo {
        id: spec.engine,
        name: spec.engine_name,
        group: spec.group,
        model: Some(spec.id),
        blurb: spec.blurb,
        availability,
        languages,
        downloadable: Vec::new(),
    }
}

/// Ready when the model file is in the store; a download otherwise. The
/// store is looked at on every call because a download can finish while the
/// app is open and the card must follow.
#[cfg(feature = "engine-transcribe")]
fn downloaded_state(spec: &ModelSpec, store: &crate::models::Store) -> (Availability, Vec<String>) {
    if store.installed(spec).is_some() {
        return (
            Availability::Ready,
            spec.languages.iter().map(|l| l.to_string()).collect(),
        );
    }
    (
        Availability::NeedsDownload {
            name: spec.name.to_string(),
            megabytes: spec.megabytes(),
        },
        Vec::new(),
    )
}

#[cfg(not(feature = "engine-transcribe"))]
fn downloaded_state(
    _spec: &ModelSpec,
    _store: &crate::models::Store,
) -> (Availability, Vec<String>) {
    (Availability::NotCompiledIn, Vec::new())
}

/// Open an engine on a model in the store, once the language is known to be
/// one it speaks.
#[cfg(feature = "engine-transcribe")]
fn open_downloaded(spec: &'static ModelSpec, language: &str) -> Result<Box<dyn SttEngine>> {
    if spec.language_for(language).is_none() {
        return Err(Error::Stt {
            engine: "registry",
            message: format!(
                "{} does not speak {language}. It speaks: {}",
                spec.engine,
                spec.languages.join(", ")
            ),
        });
    }
    let path = crate::models::Store::shared()
        .installed(spec)
        .ok_or_else(|| Error::Model(format!("{} is not in the store", spec.name)))?;
    crate::transcribe::open(spec, &path)
}

/// The engine preferred on this platform when nothing has been configured.
pub fn default_engine_id() -> &'static str {
    crate::default_engine_id()
}

/// Look one up by id. Besides [`engines`], this finds an engine whose model
/// the catalogue replaced while its file is still whole in the store
/// ([`crate::models::kept_replaced_in`]): never listed or offered, but a
/// stored choice of it keeps working until its replacement is downloaded.
pub fn find(id: &str) -> Option<EngineInfo> {
    find_in(id, &crate::models::Store::shared())
}

/// [`find`], reading the model files in `store`.
pub fn find_in(id: &str, store: &crate::models::Store) -> Option<EngineInfo> {
    find_among(id, store, crate::models::REPLACED)
}

/// [`find_in`] over the replaced-model table `replaced`, for a test.
fn find_among(
    id: &str,
    store: &crate::models::Store,
    replaced: &'static [crate::models::Replaced],
) -> Option<EngineInfo> {
    engines_in(store)
        .into_iter()
        .find(|e| e.id == id)
        .or_else(|| {
            crate::models::kept_replaced_among(id, store, replaced)
                .map(|spec| downloaded_info(spec, store))
        })
}

/// The model engine `id` opens on, by what `store` holds: a catalogue
/// engine's, or a replaced engine's while its file is whole
/// ([`crate::models::kept_replaced_in`]).
#[cfg_attr(not(feature = "engine-transcribe"), allow(dead_code))]
fn open_model_in(id: &str, store: &crate::models::Store) -> Option<&'static ModelSpec> {
    open_model_among(id, store, crate::models::REPLACED)
}

/// [`open_model_in`] over the replaced-model table `replaced`, for a test.
#[cfg_attr(not(feature = "engine-transcribe"), allow(dead_code))]
fn open_model_among(
    id: &str,
    store: &crate::models::Store,
    replaced: &'static [crate::models::Replaced],
) -> Option<&'static ModelSpec> {
    transcription_models()
        .find(|m| m.engine == id)
        .or_else(|| crate::models::kept_replaced_among(id, store, replaced))
}

/// Whether an engine's model can give its own clean transcript, with
/// fillers and repetitions dropped by the model, when
/// [`SttContext::clean_transcript`](macalla_core::stt::SttContext) asks for
/// it. In transcribe.cpp 0.6.0 only the Cohere Transcribe 2 family declares
/// the feature, so a setting for it is shown for those engines and no others.
pub fn offers_clean_transcript(id: &str) -> bool {
    crate::models::catalogue()
        .iter()
        .any(|m| m.engine == id && m.family == crate::models::Family::CohereV2)
}

/// Open an engine, or say why not.
pub fn open(id: &str, language: &str) -> Result<Box<dyn SttEngine>> {
    let Some(info) = find(id) else {
        let known: Vec<&str> = engines().iter().map(|e| e.id).collect();
        return Err(Error::Stt {
            engine: "registry",
            message: format!(
                "no engine called {id:?}. This build has: {}",
                known.join(", ")
            ),
        });
    };

    // Refuse at open, not at the first dictation -- by then the user has
    // already spoken, and losing what they said to a knowable failure is the
    // worst version of this error.
    match &info.availability {
        Availability::Ready => {}
        Availability::NotCompiledIn => {
            return Err(Error::Stt {
                engine: "registry",
                message: format!("{id} is not compiled into this build"),
            })
        }
        Availability::NeedsDownload { name, megabytes } => {
            return Err(Error::Stt {
                engine: "registry",
                message: format!("{id} needs its model first: {name}, {megabytes} MB. Download it on the Engine card in Macalla, or with `macalla models download`."),
            })
        }
        Availability::Unavailable(reason) => {
            return Err(Error::Stt {
                engine: "registry",
                message: format!("{id} cannot run here: {reason}"),
            })
        }
    }

    if id == crate::apple::ENGINE_ID {
        return Ok(Box::new(crate::apple::AppleEngine::new(language)));
    }
    let model = open_model_in(id, &crate::models::Store::shared());
    match model {
        #[cfg(feature = "engine-transcribe")]
        Some(spec) => open_downloaded(spec, language),
        // Ready but unconstructable would be a bug in this table, so say that
        // rather than something vaguer.
        _ => Err(Error::Stt {
            engine: "registry",
            message: format!("{id} reports itself ready but has no constructor here"),
        }),
    }
}

/// The Engine card, or `None` when there is nothing to say.
///
/// Shown **only when the chosen language is supported but not
/// installed**. English and German are pre-installed on macOS and skip it
/// entirely; Spanish and Italian do not. A card that is always present teaches
/// people to ignore cards.
///
/// It is OPTIONAL, never blocking: not having Spanish downloaded is not a
/// reason to refuse to dictate in English.
pub fn engine_step(language: &str) -> Option<macalla_core::onboarding::Step> {
    use macalla_core::onboarding::Step;

    let info = find(default_engine_id())?;
    match &info.availability {
        Availability::Ready => {
            // Ready, and the language is usable: nothing to say.
            if info.languages.iter().any(|l| l == language) {
                return None;
            }
            if info.downloadable.iter().any(|l| l == language) {
                return Some(Step::optional(
                    "engine-assets",
                    "Language",
                    format!("{language} is supported but not downloaded yet."),
                    "Download it on the Engine card.",
                ));
            }
            Some(Step::optional(
                "engine-assets",
                "Language",
                format!("{language} is not one this engine speaks."),
                format!("Pick one of: {}.", info.languages.join(", ")),
            ))
        }
        Availability::NotCompiledIn => Some(Step::optional(
            "engine-assets",
            "Engine",
            "No speech engine is built into this copy.",
            "Install a build for this platform.",
        )),
        // The platform's engine with nothing to run on. Required, not
        // optional: without it there is no dictation at all.
        Availability::NeedsDownload { name, megabytes } => Some(Step::required(
            "engine-model",
            "Speech model",
            format!("To turn your voice into text, on this machine. {name}, {megabytes} MB."),
            "Download it on the Engine card.",
        )),
        Availability::Unavailable(reason) => Some(Step::optional(
            "engine-assets",
            "Engine",
            format!("The speech engine cannot run: {reason}."),
            "Download a language on the Engine card.",
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_replaced_engine_is_found_and_opened_only_while_its_file_is_whole() {
        let (table, store, dir) = crate::models::tests::small_replaced("registry-replaced");
        let old = &table[0].old;
        let part = dir.join(format!("{}.part", old.file));
        // Only part of its file: neither found nor opened.
        std::fs::write(&part, b"part").unwrap();
        assert_eq!(
            find_among("whisper-medium", &store, table).map(|e| e.id),
            None
        );
        assert_eq!(open_model_among("whisper-medium", &store, table), None);
        std::fs::remove_file(&part).unwrap();
        // The whole file: found, ready where the runtime is built in, and
        // opened from that file -- yet never listed.
        std::fs::write(store.path_for(old), vec![0u8; old.bytes as usize]).unwrap();
        let info = find_among("whisper-medium", &store, table).expect("found");
        assert_eq!(info.id, "whisper-medium");
        assert_eq!(info.model, Some("whisper-medium"));
        if cfg!(feature = "engine-transcribe") {
            assert_eq!(info.availability, Availability::Ready);
        } else {
            assert_eq!(info.availability, Availability::NotCompiledIn);
        }
        assert_eq!(open_model_among("whisper-medium", &store, table), Some(old));
        assert!(engines_in(&store).iter().all(|e| e.id != "whisper-medium"));
        // A catalogue engine is found and opened as before.
        assert_eq!(
            open_model_among("whisper-large-v3-turbo", &store, table).map(|m| m.id),
            Some("whisper-large-v3-turbo")
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn only_the_cohere_engines_offer_a_clean_transcript() {
        assert!(offers_clean_transcript("cohere-transcribe-2"));
        assert!(offers_clean_transcript("cohere-transcribe-2-nano"));
        for id in ["parakeet", "apple", "whisper", "no-such-engine"] {
            assert!(!offers_clean_transcript(id), "{id}");
        }
    }

    #[test]
    fn an_installed_language_produces_no_engine_card() {
        // The card appears only when it has something to say.
        // A card that is always there teaches people to ignore cards.
        let Some(info) = find(default_engine_id()) else {
            return;
        };
        if let Some(installed) = info.languages.first() {
            assert_eq!(
                engine_step(installed),
                None,
                "{installed} is installed, so there is nothing to show"
            );
        }
    }

    #[test]
    fn a_downloadable_language_produces_an_optional_card() {
        use macalla_core::onboarding::StepState;
        let Some(info) = find(default_engine_id()) else {
            return;
        };
        let Some(missing) = info.downloadable.first() else {
            println!("skipped: nothing downloadable on this machine");
            return;
        };
        let step = engine_step(missing).expect("a downloadable language needs a card");
        assert_eq!(
            step.state,
            StepState::Optional,
            "not having {missing} must not block dictating in a language you do have"
        );
        assert!(step.detail.contains(missing), "got: {}", step.detail);
    }

    #[test]
    fn no_engine_runs_on_the_speaker_separation_model() {
        // It is in the catalogue, to download, but it writes no words: no
        // engine picker or engine choice may offer it.
        let separation = crate::models::NEMOTRON_DIARIZATION;
        assert!(crate::models::find(separation.id).is_some());
        for e in engines() {
            assert_ne!(e.model, Some(separation.id), "{} runs on it", e.id);
            assert!(!e.id.is_empty(), "an engine with no id: {e:?}");
        }
        assert!(find(separation.engine).is_none());
        assert!(open(separation.engine, "en").is_err());
        assert!(!offers_clean_transcript(separation.engine));
    }

    #[test]
    fn the_platform_default_is_one_of_the_listed_engines() {
        let ids: Vec<&str> = engines().iter().map(|e| e.id).collect();
        assert!(
            ids.contains(&default_engine_id()),
            "default {} is not in {ids:?}",
            default_engine_id()
        );
    }

    #[test]
    fn engines_that_are_not_compiled_in_are_still_listed() {
        // A settings screen that omits an engine cannot explain it. Every
        // build knows the whole catalogue; availability is the variable.
        assert!(
            engines().len() >= 2,
            "expected Apple and Parakeet in the catalogue, got {:?}",
            engines().iter().map(|e| e.id).collect::<Vec<_>>()
        );
    }

    #[test]
    fn every_engine_has_a_heading_and_a_downloaded_one_names_its_model() {
        for e in engines() {
            assert!(!e.group.is_empty(), "{} has no heading", e.id);
            if let Some(model) = e.model {
                let spec = crate::models::find(model).expect("a model the catalogue has");
                assert_eq!(spec.engine, e.id, "{model} runs a different engine");
            }
        }
    }

    #[test]
    fn every_engine_has_a_name_a_human_could_read() {
        for e in engines() {
            assert!(!e.name.is_empty(), "{} has no display name", e.id);
            assert!(
                !e.name.contains('-') || e.name.contains(' '),
                "{:?} looks like an id, not a name",
                e.name
            );
        }
    }

    #[test]
    fn an_unusable_engine_offers_no_languages() {
        // Offering a language on an engine that cannot run is offering a
        // failure, which is the same rule EngineCaps::languages follows.
        for e in engines() {
            if !e.availability.is_ready() {
                assert!(
                    e.languages.is_empty(),
                    "{} is {:?} but advertises {:?}",
                    e.id,
                    e.availability,
                    e.languages
                );
            }
        }
    }

    #[test]
    fn an_unavailable_engine_gives_a_reason_not_a_code() {
        for e in engines() {
            if let Availability::Unavailable(reason) = &e.availability {
                assert!(
                    reason.split_whitespace().count() >= 4,
                    "{} says {reason:?}, which is not an explanation",
                    e.id
                );
            }
        }
    }

    #[test]
    fn an_unknown_id_is_refused_and_the_message_names_it() {
        let message = match open("no-such-engine", "en-US") {
            Err(e) => e.to_string(),
            Ok(_) => panic!("an unknown id must not open an engine"),
        };
        assert!(message.contains("no-such-engine"), "got: {message}");
        // And says what IS available, so the user can correct themselves.
        assert!(
            message.contains(default_engine_id()),
            "the error should list what exists: {message}"
        );
    }

    #[test]
    fn an_engine_that_cannot_run_here_refuses_rather_than_returning_a_dud() {
        // Opening an unavailable engine must fail at open, not at the first
        // dictation, where the user has already spoken.
        for e in engines() {
            if e.availability.is_ready() {
                continue;
            }
            let err = open(e.id, "en-US")
                .err()
                .unwrap_or_else(|| panic!("{} is {:?} but opened", e.id, e.availability));
            assert!(err.to_string().contains(e.id), "got: {err}");
        }
    }

    #[test]
    fn the_default_opens_wherever_it_reports_itself_ready() {
        let Some(info) = find(default_engine_id()) else {
            panic!("the default is not in the catalogue");
        };
        if info.availability.is_ready() {
            let engine = open(default_engine_id(), "en-US").expect("the default should open");
            assert_eq!(engine.id(), default_engine_id());
        } else {
            println!("skipped: default is {:?} here", info.availability);
        }
    }
}
