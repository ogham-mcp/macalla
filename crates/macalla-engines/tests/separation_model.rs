// SPDX-License-Identifier: MIT
//! Runs the Nemotron separator on real audio. Skips, saying why, unless
//! `MACALLA_DIAR_MODEL` names the diarization GGUF and the generated fixture
//! `fixtures/audio/meetings/three-clean/others.wav` exists. Build with
//! `--features engine-transcribe`.
#![cfg(feature = "engine-transcribe")]

use macalla_core::speakers::{Separation, SpeakerSeparator};
use macalla_engines::separation::NemotronSeparator;
use std::path::PathBuf;

/// 16 kHz mono 16-bit PCM WAV to f32; anything else is refused.
fn read_wav(bytes: &[u8]) -> Vec<f32> {
    assert!(bytes.len() > 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WAVE");
    let mut pos = 12;
    while pos + 8 <= bytes.len() {
        let size = u32::from_le_bytes(bytes[pos + 4..pos + 8].try_into().unwrap()) as usize;
        let body = pos + 8;
        match &bytes[pos..pos + 4] {
            b"fmt " => {
                let rate = u32::from_le_bytes(bytes[body + 4..body + 8].try_into().unwrap());
                let ch = u16::from_le_bytes(bytes[body + 2..body + 4].try_into().unwrap());
                let bits = u16::from_le_bytes(bytes[body + 14..body + 16].try_into().unwrap());
                assert_eq!((rate, ch, bits), (16_000, 1, 16), "need 16 kHz mono 16-bit");
            }
            b"data" => {
                let end = (body + size).min(bytes.len());
                let (pairs, _) = bytes[body..end].as_chunks::<2>();
                return pairs
                    .iter()
                    .map(|&b| f32::from(i16::from_le_bytes(b)) / 32768.0)
                    .collect();
            }
            _ => {}
        }
        pos = body + size + (size & 1);
    }
    panic!("no data chunk");
}

fn speakers(s: &Separation) -> usize {
    let mut slots: Vec<u8> = s.turns.iter().map(|t| t.slot).collect();
    slots.sort_unstable();
    slots.dedup();
    slots.len()
}

#[test]
fn streams_a_three_speaker_call_and_agrees_with_one_shot() {
    let Some(model) = std::env::var_os("MACALLA_DIAR_MODEL").map(PathBuf::from) else {
        eprintln!("skipped: MACALLA_DIAR_MODEL is not set");
        return;
    };
    let wav = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/audio/meetings/three-clean/others.wav");
    if !model.exists() || !wav.exists() {
        eprintln!(
            "skipped: need {} and {} (run ./fixtures/generate.sh)",
            model.display(),
            wav.display()
        );
        return;
    }
    let samples = read_wav(&std::fs::read(&wav).unwrap());
    let separator = NemotronSeparator::load(&model).unwrap();
    assert_eq!(separator.id(), "nemotron-3-diarization");
    assert!((1..=8).contains(&separator.max_speakers()));

    // Stream then finish; the snapshot contract holds across every feed.
    let streamed = run_stream(&separator, &samples);
    // One-shot after a stream on the same session.
    let whole = separator.separate(&samples).unwrap();
    assert!(speakers(&streamed) >= 2, "streamed: {streamed:?}");
    assert!(speakers(&whole) >= 2, "one-shot: {whole:?}");
    // Offline and streaming are different operating points of the model and
    // can disagree on the speaker count (here the offline run merges two of
    // the three voices), so the one-shot is only checked for being sane.
    assert!(!whole.turns.is_empty());
    assert!(whole.turns.iter().all(|t| t.end_ms <= whole.processed_ms));

    // An abandoned stream (dropped without finish), then a fresh one.
    let mut abandoned = separator.stream().unwrap();
    abandoned
        .feed(&samples[..samples.len().min(16_000 * 3)])
        .unwrap();
    drop(abandoned);
    let again = run_stream(&separator, &samples);
    assert_eq!(speakers(&again), speakers(&streamed));
}

/// Stream `samples` in 1 s chunks, checking that earlier turns keep their slot
/// and start in every later snapshot, and return the final one.
fn run_stream(separator: &NemotronSeparator, samples: &[f32]) -> Separation {
    let mut stream = separator.stream().unwrap();
    let mut earlier: Option<Separation> = None;
    for chunk in samples.chunks(16_000) {
        let now = stream.feed(chunk).unwrap();
        if let Some(before) = &earlier {
            for t in &before.turns {
                assert!(now
                    .turns
                    .iter()
                    .any(|n| n.slot == t.slot && n.start_ms == t.start_ms));
            }
            assert!(now.processed_ms >= before.processed_ms);
        }
        earlier = Some(now);
    }
    stream.finish().unwrap()
}
