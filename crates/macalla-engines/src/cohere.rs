// SPDX-License-Identifier: MIT
//! Cohere Transcribe 2 and Transcribe 2 Nano through transcribe.cpp.
//!
//! Batch, like Parakeet: the core's segmenter cuts speech at the pauses and
//! each piece lands here whole. The model takes a language hint and detects
//! the language without one. It takes no vocabulary, so the dictionary's
//! terms are not passed: the phonetic pass after it is what corrects them
//! (`EngineCaps::vocab_bias` is false).
//!
//! Which model, its languages and its card copy come from its catalogue entry.
//!
//! Licence: Apache-2.0 on the published files; see MODELS.md.

use crate::models::ModelSpec;
use crate::transcribe::Batch;
use macalla_core::audio::AudioSegment;
use macalla_core::stt::{EngineCaps, SttContext, SttEngine, SttStream, Transcript};
use macalla_core::{Error, Result};
use std::path::Path;

pub struct CohereEngine {
    spec: &'static ModelSpec,
    batch: Batch,
}

impl CohereEngine {
    /// Load the model from a file in the store; see
    /// [`crate::transcribe::load`] for what a first load costs.
    pub fn load(spec: &'static ModelSpec, path: &Path) -> Result<Self> {
        let loaded = crate::transcribe::load(path, spec.engine)?;
        Ok(Self {
            spec,
            batch: Batch::new(loaded, spec.engine),
        })
    }
}

/// What a run asks of the model: the language when it speaks the one given,
/// and detection otherwise; its clean transcript when the person turned that
/// on, and otherwise the model's default, which is verbatim. No vocabulary,
/// which it does not take.
fn options(spec: &ModelSpec, ctx: &SttContext) -> transcribe_cpp::RunOptions {
    transcribe_cpp::RunOptions {
        language: ctx
            .language
            .as_deref()
            .and_then(|l| spec.language_for(l))
            .map(str::to_string),
        transcript_style: if ctx.clean_transcript {
            transcribe_cpp::TranscriptStyle::Clean
        } else {
            transcribe_cpp::TranscriptStyle::Default
        },
        ..Default::default()
    }
}

impl SttEngine for CohereEngine {
    // The engine's id is the catalogue entry's `engine`, not its `id`, which
    // names the model file; see the same note in `whisper.rs`.
    #[allow(clippy::misnamed_getters)]
    fn id(&self) -> &'static str {
        self.spec.engine
    }

    fn caps(&self) -> EngineCaps {
        EngineCaps {
            streaming: false,
            owns_segmentation: false,
            vocab_bias: false,
            cpu_ok: true,
            languages: self.spec.languages.iter().map(|l| l.to_string()).collect(),
            // Not measured with two streams at real-time pace, which is what
            // offering it to a live meeting needs.
            concurrent_streams: false,
        }
    }

    fn stream(&self, _ctx: &SttContext) -> Result<Box<dyn SttStream>> {
        Err(Error::Unsupported {
            engine: self.spec.engine,
            what: "streaming; the core segments for it",
        })
    }

    fn transcribe(&self, audio: &AudioSegment, ctx: &SttContext) -> Result<Transcript> {
        self.batch.run(audio, &options(self.spec, ctx))
    }
}

// The model tests need the model and the Apple decoder, so they are
// macOS-only, as Parakeet's are.
#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;
    use crate::models::{Store, COHERE_TRANSCRIBE_2, COHERE_TRANSCRIBE_2_NANO};

    /// Needs a model in the store (`MACALLA_MODELS_DIR`); skips itself
    /// otherwise.
    #[test]
    fn transcribes_the_control_fixture_when_a_model_is_here() {
        let store = Store::shared();
        let Some((spec, path)) = [&COHERE_TRANSCRIBE_2_NANO, &COHERE_TRANSCRIBE_2]
            .into_iter()
            .find_map(|spec| store.installed(spec).map(|path| (spec, path)))
        else {
            eprintln!("skipped: no Cohere model in {}", store.dir().display());
            return;
        };
        let Some(file) = crate::test_fixtures::audio("control-harvard.aiff") else {
            return;
        };
        let engine = CohereEngine::load(spec, &path).unwrap();
        let audio = AudioSegment::new(crate::apple::decode_file(&file).unwrap(), 0);
        let ctx = SttContext {
            language: Some("en-GB".into()),
            ..Default::default()
        };
        let t = engine.transcribe(&audio, &ctx).unwrap();
        assert!(t.text.contains("birch canoe"), "{}", t.text);
        assert!(t.text.contains("stockings"), "{}", t.text);
    }

    #[test]
    fn a_language_it_speaks_is_passed_and_any_other_left_to_the_model() {
        let with = |language: Option<&str>| {
            options(
                &COHERE_TRANSCRIBE_2_NANO,
                &SttContext {
                    language: language.map(String::from),
                    ..Default::default()
                },
            )
            .language
        };
        assert_eq!(with(Some("en-GB")).as_deref(), Some("en"));
        assert_eq!(with(Some("ja-JP")).as_deref(), Some("ja"));
        assert_eq!(with(Some("ga-IE")), None);
        assert_eq!(with(None), None);
        assert!(options(&COHERE_TRANSCRIBE_2, &SttContext::default())
            .vocabulary
            .is_empty());
    }
    #[test]
    fn the_clean_transcript_is_asked_for_only_when_turned_on() {
        let style = |clean_transcript| {
            options(
                &COHERE_TRANSCRIBE_2_NANO,
                &SttContext {
                    clean_transcript,
                    ..Default::default()
                },
            )
            .transcript_style
        };
        // Off leaves the model's own default, which for Cohere is verbatim.
        assert!(matches!(
            style(false),
            transcribe_cpp::TranscriptStyle::Default
        ));
        assert!(matches!(
            style(true),
            transcribe_cpp::TranscriptStyle::Clean
        ));
    }
}
