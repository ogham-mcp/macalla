// SPDX-License-Identifier: MIT
//! Run a transcribe.cpp diarization model over one WAV and write who spoke
//! when as RTTM, for scoring with `bench/der.py`. A benchmark tool, not part
//! of the product: nothing in the app calls it.
//!
//! ```sh
//! cargo run --release -p macalla-engines --features engine-transcribe \
//!     --example diarize_rttm -- \
//!     --model <diarizer.gguf> --wav <16 kHz mono.wav> --out <hyp.rttm> \
//!     [--id <file id>] [--stream] [--chunk-ms 1000] [--preset <name>] [--threads N] \
//!     [--verbose]
//! ```
//!
//! Without `--stream` the whole recording goes through one run at the
//! model's default operating point (the offline one). With `--stream` the
//! audio is fed in `--chunk-ms` pieces and then flushed, at the low-latency
//! preset unless `--preset` names another, which is how a live meeting would
//! use it. `--preset` takes default, very-high, high, low, very-low or
//! ultra-low; which ones exist depends on the model family. `--verbose`
//! keeps the library's own log on stderr, which says why a model will not load.
//!
//! The RTTM file id is `--id`, or else the name of the WAV's parent folder
//! (the scenario, in the meeting fixtures). Speakers are written `spk1`,
//! `spk2` and so on, from the model's own ids.
//!
//! One JSON object goes to stdout: model, mode, audio seconds, model load ms,
//! run wall ms, real-time factor (run wall / audio seconds), speakers found,
//! and, where the device reports it, how much free device memory the load
//! and the run took. Peak resident memory comes from the process, so wrap
//! the run in `/usr/bin/time -l`, as `bench/diarize_scores.sh` does.
//!
//! Only speaker turns leave the library through this API; no speaker
//! embedding is ever exposed, and none is written.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::Instant;

use transcribe_cpp::{
    DiarizeExtension, DiarizeOptions, DiarizeSessionOptions, Model, Nemotron3DiarDiarizeOptions,
    Nemotron3DiarPreset, SortformerDiarizeOptions, SortformerPreset, SpeakerSegment,
};

struct Args {
    model: PathBuf,
    wav: PathBuf,
    out: PathBuf,
    id: Option<String>,
    stream: bool,
    chunk_ms: usize,
    preset: Option<String>,
    threads: i32,
    verbose: bool,
}

fn usage() -> ! {
    eprintln!(
        "usage: diarize_rttm --model <gguf> --wav <wav> --out <rttm> [--id <file id>] \
         [--stream] [--chunk-ms N] [--preset NAME] [--threads N] [--verbose]"
    );
    std::process::exit(2);
}

fn parse_args() -> Args {
    let mut model = None;
    let mut wav = None;
    let mut out = None;
    let mut id = None;
    let mut stream = false;
    let mut chunk_ms = 1000;
    let mut preset = None;
    let mut threads = 0;
    let mut verbose = false;
    let mut it = std::env::args().skip(1);
    while let Some(arg) = it.next() {
        let mut value = || it.next().unwrap_or_else(|| usage());
        match arg.as_str() {
            "--model" => model = Some(PathBuf::from(value())),
            "--wav" => wav = Some(PathBuf::from(value())),
            "--out" => out = Some(PathBuf::from(value())),
            "--id" => id = Some(value()),
            "--stream" => stream = true,
            "--verbose" => verbose = true,
            "--chunk-ms" => chunk_ms = value().parse().unwrap_or_else(|_| usage()),
            "--preset" => preset = Some(value()),
            "--threads" => threads = value().parse().unwrap_or_else(|_| usage()),
            _ => usage(),
        }
    }
    let (Some(model), Some(wav), Some(out)) = (model, wav, out) else {
        usage()
    };
    Args {
        model,
        wav,
        out,
        id,
        stream,
        chunk_ms: chunk_ms.max(1),
        preset,
        threads,
        verbose,
    }
}

/// 16 kHz mono 16-bit PCM WAV to f32 samples. That is all the meeting
/// fixtures produce, so anything else is refused rather than converted.
fn read_wav(path: &Path) -> Result<Vec<f32>, String> {
    let bytes = fs::read(path).map_err(|e| format!("reading {}: {e}", path.display()))?;
    if bytes.len() < 12 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return Err(format!("{} is not a RIFF WAVE file", path.display()));
    }
    let u16_at = |i: usize| u16::from_le_bytes([bytes[i], bytes[i + 1]]);
    let u32_at =
        |i: usize| u32::from_le_bytes([bytes[i], bytes[i + 1], bytes[i + 2], bytes[i + 3]]);
    let mut pos = 12;
    let mut format_ok = false;
    while pos + 8 <= bytes.len() {
        let id = &bytes[pos..pos + 4];
        let size = u32_at(pos + 4) as usize;
        let body = pos + 8;
        let end = (body + size).min(bytes.len());
        if id == b"fmt " && size >= 16 {
            let (format, channels, rate, bits) = (
                u16_at(body),
                u16_at(body + 2),
                u32_at(body + 4),
                u16_at(body + 14),
            );
            if format != 1 || channels != 1 || rate != 16_000 || bits != 16 {
                return Err(format!(
                    "{}: need 16 kHz mono 16-bit PCM, got format {format}, {channels} ch, \
                     {rate} Hz, {bits} bit",
                    path.display()
                ));
            }
            format_ok = true;
        } else if id == b"data" {
            if !format_ok {
                return Err(format!("{}: data chunk before fmt", path.display()));
            }
            let (pairs, _) = bytes[body..end].as_chunks::<2>();
            return Ok(pairs
                .iter()
                .map(|&b| f32::from(i16::from_le_bytes(b)) / 32768.0)
                .collect());
        }
        pos = body + size + (size & 1);
    }
    Err(format!("{}: no data chunk", path.display()))
}

/// The family extension for a preset name, by the model's architecture.
fn options(arch: &str, preset: Option<&str>) -> Result<DiarizeOptions, String> {
    let Some(name) = preset else {
        return Ok(DiarizeOptions::default());
    };
    let unknown = || format!("preset {name:?} is not one {arch} has");
    let family = if arch.contains("sortformer") {
        let p = match name {
            "default" => SortformerPreset::Default,
            "very-high" => SortformerPreset::VeryHighLatency,
            "high" => SortformerPreset::HighLatency,
            "low" => SortformerPreset::LowLatency,
            _ => return Err(unknown()),
        };
        DiarizeExtension::Sortformer(SortformerDiarizeOptions { preset: Some(p) })
    } else if arch.contains("nemotron") {
        let p = match name {
            "default" => Nemotron3DiarPreset::Default,
            "very-high" => Nemotron3DiarPreset::VeryHighLatency,
            "low" => Nemotron3DiarPreset::LowLatency,
            "very-low" => Nemotron3DiarPreset::VeryLowLatency,
            "ultra-low" => Nemotron3DiarPreset::UltraLowLatency,
            _ => return Err(unknown()),
        };
        DiarizeExtension::Nemotron3Diar(Nemotron3DiarDiarizeOptions { preset: Some(p) })
    } else {
        return Err(format!("no presets known for architecture {arch}"));
    };
    Ok(DiarizeOptions {
        family: Some(family),
    })
}

fn rttm(file_id: &str, segments: &[SpeakerSegment]) -> String {
    let mut rows: Vec<&SpeakerSegment> = segments.iter().filter(|s| s.t1_ms > s.t0_ms).collect();
    rows.sort_by_key(|s| (s.t0_ms, s.speaker_id));
    rows.iter()
        .map(|s| {
            format!(
                "SPEAKER {file_id} 1 {:.3} {:.3} <NA> <NA> spk{} <NA> <NA>\n",
                s.t0_ms as f64 / 1000.0,
                (s.t1_ms - s.t0_ms) as f64 / 1000.0,
                s.speaker_id
            )
        })
        .collect()
}

/// Free memory on the model's device, where the backend reports it.
fn device_free(model: &Model) -> Option<u64> {
    model
        .device()
        .ok()
        .map(|d| d.memory_free)
        .filter(|&b| b > 0)
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args = parse_args();
    // The library logs to stderr; --verbose keeps that, for load errors.
    if !args.verbose {
        transcribe_cpp::disable_logging();
    }
    transcribe_cpp::init_backends_default()?;

    let pcm = read_wav(&args.wav)?;
    let audio_s = pcm.len() as f64 / 16_000.0;
    let file_id = args.id.clone().unwrap_or_else(|| {
        args.wav
            .parent()
            .and_then(|p| p.file_name())
            .map_or_else(|| "audio".to_string(), |n| n.to_string_lossy().into_owned())
    });

    let free_before = transcribe_cpp::devices()
        .iter()
        .find(|d| d.kind == "metal")
        .map(|d| d.memory_free)
        .filter(|&b| b > 0);
    let started = Instant::now();
    let model = Model::load(&args.model)?;
    let load_ms = started.elapsed().as_secs_f64() * 1000.0;
    let free_loaded = device_free(&model);
    let info = model.diarize_info()?;
    let arch = model.arch();

    let preset = match (&args.preset, args.stream) {
        (Some(p), _) => Some(p.as_str()),
        (None, true) => Some("low"),
        (None, false) => None,
    };
    let opts = options(&arch, preset)?;
    let mut session = model.diarize_session_with(&DiarizeSessionOptions {
        n_threads: args.threads,
    })?;

    let mut feed_ms: Vec<f64> = Vec::new();
    let mut flush_ms: Option<f64> = None;
    let started = Instant::now();
    let segments = if args.stream {
        if !info.supports_streaming {
            return Err(format!("{arch} cannot stream").into());
        }
        let mut stream = session.stream(&opts)?;
        for piece in pcm.chunks(args.chunk_ms * 16) {
            let t = Instant::now();
            stream.feed(piece)?;
            feed_ms.push(t.elapsed().as_secs_f64() * 1000.0);
        }
        let t = Instant::now();
        let update = stream.flush()?;
        flush_ms = Some(t.elapsed().as_secs_f64() * 1000.0);
        update.segments
    } else {
        session.run(&pcm, &opts)?
    };
    let run_ms = started.elapsed().as_secs_f64() * 1000.0;
    let free_ran = device_free(&model);

    if let Some(dir) = args.out.parent() {
        fs::create_dir_all(dir)?;
    }
    fs::write(&args.out, rttm(&file_id, &segments))?;

    let mut speakers: Vec<i32> = segments.iter().map(|s| s.speaker_id).collect();
    speakers.sort_unstable();
    speakers.dedup();
    let taken = |after: Option<u64>| match (free_before, after) {
        (Some(b), Some(a)) => serde_json::json!(b.saturating_sub(a)),
        _ => serde_json::Value::Null,
    };
    let (feed_max, feed_mean) = if feed_ms.is_empty() {
        (serde_json::Value::Null, serde_json::Value::Null)
    } else {
        let max = feed_ms.iter().copied().fold(0.0, f64::max);
        let mean = feed_ms.iter().sum::<f64>() / feed_ms.len() as f64;
        (serde_json::json!(max), serde_json::json!(mean))
    };
    let report = serde_json::json!({
        "model": args.model.file_name().map(|n| n.to_string_lossy().into_owned()),
        "arch": arch,
        "variant": model.variant(),
        "backend": model.backend(),
        "mode": if args.stream { "stream" } else { "offline" },
        "preset": preset.unwrap_or("default"),
        "chunk_ms": if args.stream { serde_json::json!(args.chunk_ms) } else { serde_json::Value::Null },
        "file_id": file_id,
        "audio_s": audio_s,
        "load_ms": load_ms,
        "run_wall_ms": run_ms,
        "rtf": run_ms / 1000.0 / audio_s,
        "feed_max_ms": feed_max,
        "feed_mean_ms": feed_mean,
        "feeds": feed_ms.len(),
        "feeds_over_chunk": feed_ms.iter().filter(|&&ms| ms > args.chunk_ms as f64).count(),
        "flush_ms": flush_ms,
        "max_speakers": info.max_speakers,
        "speakers_found": speakers.len(),
        "segments": segments.len(),
        "device_free_taken_by_load_bytes": taken(free_loaded),
        "device_free_taken_after_run_bytes": taken(free_ran),
    });
    println!("{report}");
    Ok(())
}
