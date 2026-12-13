// SPDX-License-Identifier: MIT
//! Voxtral Mini 4B Realtime through transcribe.cpp.
//!
//! Mistral's streaming model, offered as an opt-in large engine and never a
//! default: a 2.83 GB download, and about 4.4 GB of memory touched while it
//! streams, counting the mapped file (docs/benchmarks.md, "Voxtral Mini 4B
//! Realtime on transcribe.cpp 0.6.0"). It keeps pace with speech on Metal and
//! not on a CPU alone, which is why the catalogue lists it on macOS only.
//!
//! It streams the same way Nemotron does: one running text and no segments,
//! so [`EngineCaps::owns_segmentation`] is false, and for a file the VAD cuts
//! the audio first. Its session lives on a thread of its own
//! (`crate::transcribe`).
//!
//! Licence: Apache-2.0; see MODELS.md and the catalogue entry.

use crate::models::VOXTRAL_REALTIME;
use crate::transcribe::{self, Worker};
use macalla_core::audio::AudioSegment;
use macalla_core::stt::{EngineCaps, SttContext, SttEngine, SttStream, Transcript};
use macalla_core::{Error, Result};
use std::path::Path;

pub const ENGINE_ID: &str = VOXTRAL_REALTIME.engine;

pub struct VoxtralEngine {
    worker: Worker,
}

impl VoxtralEngine {
    /// Load the model from a file in the store; see
    /// [`crate::transcribe::load`] for what a first load costs.
    pub fn load(path: &Path) -> Result<Self> {
        let loaded = transcribe::load(path, ENGINE_ID)?;
        Ok(Self {
            worker: Worker::spawn(loaded, ENGINE_ID)?,
        })
    }

    fn options(ctx: &SttContext) -> Result<transcribe_cpp::RunOptions> {
        let language = match ctx.language.as_deref() {
            None => None,
            Some(tag) => Some(
                VOXTRAL_REALTIME
                    .language_for(tag)
                    .ok_or_else(|| Error::Stt {
                        engine: ENGINE_ID,
                        message: format!("it does not speak {tag}"),
                    })?
                    .to_string(),
            ),
        };
        Ok(transcribe_cpp::RunOptions {
            language,
            ..Default::default()
        })
    }
}

impl SttEngine for VoxtralEngine {
    fn id(&self) -> &'static str {
        ENGINE_ID
    }

    fn caps(&self) -> EngineCaps {
        EngineCaps {
            streaming: true,
            owns_segmentation: false,
            // transcribe.cpp takes no vocabulary for this family; the
            // dictionary corrects terms afterwards.
            vocab_bias: false,
            // It runs on a CPU, but does not keep pace with speech there.
            cpu_ok: false,
            languages: VOXTRAL_REALTIME
                .languages
                .iter()
                .map(|l| l.to_string())
                .collect(),
            // One stream per loaded model: a second is refused with Busy
            // (docs/benchmarks.md). Nothing has measured it on the pieces
            // path a live meeting uses, so this takes the safe answer: a
            // second instance, at 1.6 GB more, never a stalled stream.
            concurrent_streams: false,
        }
    }

    fn stream(&self, ctx: &SttContext) -> Result<Box<dyn SttStream>> {
        self.worker.stream(Self::options(ctx)?)
    }

    fn transcribe(&self, audio: &AudioSegment, ctx: &SttContext) -> Result<Transcript> {
        let text = self.worker.run(audio, Self::options(ctx)?)?;
        Ok(Transcript {
            text,
            is_final: true,
            start_ms: audio.start_ms,
            end_ms: audio.start_ms + audio.duration_ms(),
        })
    }
}

// The test needs the model and the Apple decoder, and the catalogue lists the
// model on macOS only.
#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;

    /// The catalogue's languages are the model's own list, in its own order.
    /// Skips itself without the model, like the test below.
    #[test]
    fn the_catalogue_lists_the_languages_the_model_reports() {
        let store = crate::models::Store::shared();
        let Some(path) = store.installed(&VOXTRAL_REALTIME) else {
            eprintln!("skipped: no Voxtral model in {}", store.dir().display());
            return;
        };
        let loaded = transcribe::load(&path, ENGINE_ID).unwrap();
        let caps = loaded.model.capabilities().unwrap();
        assert!(caps.supports_streaming);
        assert_eq!(caps.languages, VOXTRAL_REALTIME.languages);
    }

    /// Needs the model in the store: `MACALLA_MODELS_DIR` pointing at a
    /// directory holding the Q4_K_M file. Skips itself otherwise.
    #[test]
    fn streams_the_control_fixture_when_the_model_is_here() {
        let store = crate::models::Store::shared();
        let Some(path) = store.installed(&VOXTRAL_REALTIME) else {
            eprintln!("skipped: no Voxtral model in {}", store.dir().display());
            return;
        };
        let Some(wav) = crate::test_fixtures::audio("control-harvard.aiff") else {
            return;
        };
        let engine = VoxtralEngine::load(&path).unwrap();
        let samples = crate::apple::decode_file(&wav).unwrap();
        let ctx = SttContext {
            language: Some("en".into()),
            ..Default::default()
        };

        let mut stream = engine.stream(&ctx).unwrap();
        let mut partials = Vec::new();
        for chunk in samples.chunks(macalla_core::stt::STREAM_CHUNK) {
            stream.push(chunk).unwrap();
            std::thread::sleep(std::time::Duration::from_millis(10));
            partials.extend(stream.poll().unwrap());
        }
        let finals = stream.finish().unwrap();
        assert!(!partials.is_empty(), "no text before the end");
        assert!(partials.iter().all(|t| !t.is_final));
        assert_eq!(finals.len(), 1, "{finals:?}");
        let text = finals[0].text.to_lowercase();
        assert!(text.contains("birch canoe"), "{text}");
        assert!(text.contains("stockings"), "{text}");

        // The stream released the model, so a one-shot run works after it.
        let again = engine
            .transcribe(&AudioSegment::new(samples, 0), &ctx)
            .unwrap();
        assert!(
            again.text.to_lowercase().contains("birch canoe"),
            "{}",
            again.text
        );
    }
}
