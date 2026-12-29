<!-- SPDX-License-Identifier: MIT -->
# Speaker separation on the fabricated meetings

Which diarization model tells the voices on the **Others** track apart, how
much it costs, and whether it can run live. Measured on 2026-12-14 with the
three fabricated meetings (`fixtures/meetings/`) in all three renderings.

## Setup

| | |
| --- | --- |
| Machine | Mac mini (`hw.model` Macmini9,1), Apple M1, 8 cores, 16 GB |
| macOS | 27.2.1 (26B131) |
| Runtime | transcribe.cpp through the `transcribe-cpp` crate 0.6.0, Metal backend (`MTL0`) |
| TitaNet path | sherpa-onnx 2.0.4 (Apache-2.0) and numpy 2.4.6 in a virtualenv outside the repository, CPU, 4 threads |
| Input | `others.wav` only, 16 kHz mono, per scenario and renderer (`say`, `qwen3`, `phonon`) |
| Scoring | `bench/der.py`, collar 0.25 s, overlap counted, against the reference RTTM for that renderer |

| Model file | Size | Quantisation | Licence | Source |
| --- | ---: | --- | --- | --- |
| `diar_streaming_sortformer_4spk-v2.1-Q8_0.gguf` | 139.3 MB | Q8_0 | NVIDIA Open Model License | `handy-computer/diar_streaming_sortformer_4spk-v2.1-gguf` |
| `diar_streaming_sortformer_4spk-v2.1-F16.gguf` | 236.6 MB | F16 | NVIDIA Open Model License | same |
| `Nemotron-3-Diarization-Q8_0.gguf` | 108.7 MB | Q8_0 | OpenMDW-1.1 | `handy-computer/Nemotron-3-Diarization-gguf` |
| `Nemotron-3-Diarization-F16.gguf` | 200.7 MB | F16 | OpenMDW-1.1 | same |
| `diar_streaming_sortformer_4spk-v2.q8_0.gguf` | 147.1 MB | Q8_0 | CC-BY-4.0 | `nvidia/diar_streaming_sortformer_4spk-v2` (did not load, see below) |
| `nemo_en_titanet_large.onnx` | 101.4 MB | FP32 ONNX | CC-BY-4.0, from NVIDIA's `speakerverification_en_titanet_large`; the conversion repository declares no licence of its own | `csukuangfj/speaker-embedding-models` |

Reproduce:

```sh
./fixtures/generate-meetings.sh                       # and --renderer qwen3 / phonon
MODES="offline:default offline:very-high offline:high stream:low" \
  ./bench/diarize_scores.sh <sortformer-v2.1.gguf>
MODES="offline:default stream:low stream:very-low stream:ultra-low" \
  ./bench/diarize_scores.sh <nemotron-3-diarization.gguf>
TITANET_PYTHON=<venv>/bin/python MODES="offline:0.7 offline:0.8" \
  ./bench/diarize_scores.sh <nemo_en_titanet_large.onnx>
python3 -I bench/diarize_table.py                     # the tables below
```

### Runs and presets

- **offline**: one `run` over the whole file. `default` is the operating
  point stored in the GGUF. For Sortformer v2.1 that is chunk 188, FIFO 0,
  speaker cache 188, update period 188 (80 ms frames), which is not any of
  the card's named presets; `very-high` (chunk 340, right context 40,
  FIFO 40) and `high` (chunk 124, FIFO 124) are the card's offline points.
  For Nemotron `default` is the stored `very_high_latency` point (chunk 340,
  right context 40, FIFO 40, cache 264).
- **stream**: the audio fed in 1000 ms pieces, then flushed, the way a live
  meeting would feed it. transcribe.cpp documents that a flushed stream
  equals a `run` at the same preset, so a stream row's DER is also that
  preset's offline DER; what streaming adds is the cost per piece.
- **Sortformer `low` is NVIDIA's FIFO-188 point.** In transcribe.cpp 0.6.0
  (`transcribe-cpp-sys` `src/arch/sortformer/stream.cpp`, table `k_presets`)
  `low_latency` is chunk 6, right context 7, FIFO 188, update period 144,
  speaker cache 188. The model cards for v2 and v2.1 list the same row:
  "low latency | 1.04s | 0.093 | 6 | 7 | 188 | 144 | 188" (CHUNK_SIZE,
  RIGHT_CONTEXT, FIFO_SIZE, UPDATE_PERIOD, SPEAKER_CACHE_SIZE). The card's
  0.32 s "ultra low latency" row (chunk 3, right context 1, FIFO 188) has no
  preset in transcribe.cpp's Sortformer enum and was not run.
- Nemotron's streaming presets from the same source: `low` chunk 9 +
  lookahead 4 (1.04 s), `very-low` 6 + 2 (0.64 s), `ultra-low` 3 + 1
  (0.32 s), all FIFO 264 and cache 264.
- **TitaNet**: an energy gate finds speech, each region is cut into 1.5 s
  windows with a 0.75 s hop, every window gets a TitaNet embedding, and
  sherpa-onnx FastClustering groups them at a cosine threshold
  (`bench/titanet_diarize.py`). The thresholds 0.7 and 0.8 were picked after
  a sweep on two of these same files, so its numbers are, if anything,
  optimistic. The energy gate is near perfect on these fixtures (Others is
  digital silence between turns), so its missed-speech and false-alarm
  figures say nothing about TitaNet: judge it on confusion only, separation
  within one meeting. Embeddings were held in memory for one run and never
  written to disk.

### Timing conditions

Before every run the script waited until no CI job (`Runner.Worker`), cargo
process, Ollama or llama.cpp runner, or TTS render was running, and checked
again when the run ended. One run saw a CI job start while it ran (Nemotron
Q8_0, phonon, two-similar, stream low; marked `*` on its RTF). Resident but
idle the whole time: a Macalla desktop app with no model loaded, the Ollama
server with no model loaded, a browser. One model was loaded at a time.

RTF is run wall time over audio length; model load is outside it. Peak RSS
is `/usr/bin/time -l`'s "maximum resident set size" for the whole process.
Metal memory is the drop in the Metal device's reported free memory
(`Device::memory_free`, a snapshot the backend defines), before load against
after load and after the run.

## Summary

Mean over the three renderers, per scenario (DER / confusion, %):

| Model, run | three-clean | five-overlap | two-similar | Mean DER, 9 files | RTF | Peak RSS |
| --- | --- | --- | --- | ---: | ---: | ---: |
| One-speaker baseline | 30.50 / 30.50 | 60.73 / 57.30 | 45.48 / 45.48 | 45.57 | | |
| Sortformer v2.1 Q8_0, offline default | 13.43 / 2.15 | 18.50 / 13.92 | 20.86 / 16.27 | 17.59 | 0.020 | 204 MB |
| Sortformer v2.1 Q8_0, offline very-high | 11.83 / 0.01 | 21.48 / 16.22 | 21.20 / 16.27 | 18.17 | 0.022 | 210 MB |
| Sortformer v2.1 Q8_0, stream low (FIFO 188) | 13.96 / 2.37 | 19.32 / 14.37 | 21.46 / 16.27 | 18.25 | 0.377 | 134 MB |
| Nemotron 3 Q8_0, offline default | 14.92 / 5.45 | 13.54 / 4.71 | 23.21 / 16.27 | 17.23 | 0.005 | 312 MB |
| Nemotron 3 Q8_0, stream low | 15.71 / 6.25 | 15.96 / 7.07 | 23.37 / 16.27 | 18.35 | 0.102 | 225 MB |
| Nemotron 3 Q8_0, stream ultra-low | 16.67 / 6.25 | 19.11 / 8.37 | 23.67 / 16.14 | 19.82 | 0.300 | 226 MB |
| TitaNet + clustering, threshold 0.8 | 24.56 / 15.86 | 17.59 / 5.28 | 34.79 / 27.77 | 25.64 | 0.023 (CPU) | 240 MB |
| Sortformer v2 Q8_0 | did not load | | | | | |

Streaming cost per 1000 ms piece fed (mean / worst, ms): Sortformer v2.1
`low` 374 / 748 (Q8_0), 376 / 763 (F16); Nemotron `low` 101 / 202,
`very-low` 150 / 280, `ultra-low` 297 / 519. Model load: Sortformer 7 to
9 ms warm (77 ms once cold), Nemotron 34 to 82 ms, TitaNet 102 to 120 ms.
Metal memory taken: Sortformer v2.1 Q8_0 139 MB at load, up to 156 MB after
a run; F16 237 / 254 MB; Nemotron Q8_0 109 / 126 MB; F16 201 / 218 MB.

## Findings

- **Neither model wins overall; they fail in different places.** Mean DER
  over the nine files is 17.6 % for Sortformer v2.1 and 17.2 % for Nemotron
  3 offline, against 45.6 % for the one-speaker baseline.
- **Three clean voices: Sortformer separates best.** Its confusion is 0 to
  2 %, and on `say` it is perfect (0.00 % DER, 11 of 11 changes). Nemotron
  merges two of the three `say` voices (2 of 3 speakers found, 16 %
  confusion). Most of what both lose here is missed speech, not confusion:
  Sortformer misses about 30 % of the `qwen3` meeting, nearly all of it
  inside Nora's two long monologues (51 s and 60 s, each one Qwen3
  generation): it detects only scattered pieces of the first 30 s of the
  first one. Nemotron misses 10 % of that file and 18 % of the `phonon` one.
- **Five voices with overlap: Nemotron wins clearly.** Mean confusion 4.7 %
  against 13.9 %, DER 13.5 % against 18.5 %, and it finds all 5 speakers on
  both model renders (4 of 5 on `say`). Sortformer v2.1 is a 4-speaker model
  and finds at most 4 here, so a fifth voice is always confused: that is a
  ceiling, not a tuning problem. Both catch overlapped speech well: on `say`
  Sortformer misses 0.00 % against the blob's 3.32 % and Nemotron 0.26 %.
- **Two similar voices: a tie, and both fail on `say`.** On `say` (Daniel
  and Sandy, two UK male voices) both models hear one speaker and score
  exactly the baseline, 48.81 %, missing all 20 changes. On `qwen3` and
  `phonon` both find 2 of 2 with no confusion at all; what remains is missed
  speech, lower for Sortformer on `phonon` (3.4 % against 12.0 %).
- **Streaming costs little accuracy and, for Sortformer, a lot of compute.**
  At its FIFO-188 `low` point Sortformer loses 0.7 points of mean DER and its
  RTF goes from 0.020 to 0.377 (19 times the work; NVIDIA's card gives 0.093
  for this preset on a GPU). It still keeps up on an M1: a 1 s piece takes
  0.37 s on average and 0.75 s at worst. Nemotron at `low` (also 1.04 s
  latency) loses 1.1 points and runs at 0.10 RTF, about a quarter of
  Sortformer's streaming cost; `ultra-low` (0.32 s) loses 2.6 points at 0.30
  RTF. For a live meeting Nemotron `low` is the cheaper of the two by far.
- **Q8_0 is enough.** F16 moves no mean DER by more than 0.3 points and uses
  more memory (Nemotron peak RSS 400 MB against 312 MB).
- **TitaNet with clustering is the weakest separator overall.** At
  threshold 0.8 it finds too many speakers in every file (3 to 21 for 2 to 5
  real), and on `qwen3` it falls apart: 45.8 % confusion on three-clean and
  33.4 % on two-similar, where both diarizers have 0 to 6 %. On five-overlap
  it does better: mean confusion 5.3 %, near Nemotron's 4.7 % and below
  Sortformer's 13.9 %, and the lowest of the three on `say` (0.47 %). Those
  thresholds were picked on these files, so the real figures would be no
  better.
- **Sortformer v2 against v2.1: not tested.** v2 did not load, so this run
  gives no evidence either way on the claim that v2 handles overlap and many
  speakers better. v2.1 at FIFO 188 scores 19.32 % DER (14.37 % confusion)
  on five-overlap and 21.46 % on two-similar.

## What did not run on Apple Silicon, and why

- **Sortformer v2 (`nvidia/diar_streaming_sortformer_4spk-v2`,
  `diar_streaming_sortformer_4spk-v2.q8_0.gguf`).** transcribe.cpp 0.6.0
  refuses it at load: `sortformer: missing KV stt.sortformer.max_speakers`,
  then `gguf load error (status 4)` (`TRANSCRIBE_ERR_GGUF`). The file is a
  different GGUF layout from the one transcribe.cpp reads: its metadata keys
  are `sortformer.*` (for example `sortformer.num_speakers`,
  `sortformer.streaming.fifo_len`) where transcribe.cpp expects
  `stt.sortformer.*`, and its tensors use NeMo's names (`encoder.pre_encode.*`,
  `preprocessor.fb`) where the v2.1 file has `enc.pre_encode.*`. It would
  need converting from the `.nemo` checkpoint with transcribe.cpp's own
  converter; that was not attempted, and transcribe.cpp was not patched.
- **Sortformer's 0.32 s point.** No preset for it in transcribe.cpp's enum.
- **TitaNet on the GPU.** sherpa-onnx ran on the CPU provider; no CoreML
  path was tried.
- Everything else in the matrix ran on Metal without error.

## Full results

`Run` is the mode and the preset. `Speakers` is found / real.
`Changes missed` counts reference speaker changes with no hypothesis change
within 0.5 s. `1-spk DER` is the one-speaker baseline for the same file.

### Nemotron-3-Diarization-F16.gguf

| Scenario | Renderer | Run | DER % | Miss % | FA % | Conf % | Speakers | Changes missed | RTF | Peak RSS MB | 1-spk DER % |
| --- | --- | --- | ---: | ---: | ---: | ---: | --- | --- | ---: | ---: | ---: |
| three-clean | say | offline default | 16.59 | 0.25 | 0.00 | 16.34 | 2/3 | 1/11 | 0.0047 | 364 | 33.58 |
| three-clean | say | stream low | 15.87 | 1.51 | 0.00 | 14.36 | 3/3 | 1/11 | 0.1011 | 308 | 33.58 |
| three-clean | qwen3 | offline default | 10.37 | 10.37 | 0.00 | 0.00 | 3/3 | 0/12 | 0.0050 | 395 | 25.13 |
| three-clean | qwen3 | stream low | 15.77 | 11.86 | 0.00 | 3.90 | 3/3 | 0/12 | 0.1046 | 314 | 25.13 |
| three-clean | phonon | offline default | 17.72 | 17.72 | 0.00 | 0.00 | 3/3 | 4/12 | 0.0046 | 359 | 32.81 |
| three-clean | phonon | stream low | 15.57 | 15.57 | 0.00 | 0.00 | 3/3 | 2/12 | 0.0978 | 308 | 32.81 |
| five-overlap | say | offline default | 9.63 | 0.27 | 0.00 | 9.36 | 4/5 | 2/17 | 0.0048 | 388 | 59.57 |
| five-overlap | say | stream low | 11.67 | 0.33 | 0.29 | 11.04 | 4/5 | 2/17 | 0.1029 | 312 | 59.57 |
| five-overlap | qwen3 | offline default | 19.60 | 13.43 | 1.22 | 4.94 | 5/5 | 2/17 | 0.0046 | 400 | 61.03 |
| five-overlap | qwen3 | stream low | 25.68 | 13.89 | 0.13 | 11.66 | 5/5 | 4/17 | 0.1002 | 315 | 61.03 |
| five-overlap | phonon | offline default | 12.04 | 12.02 | 0.00 | 0.01 | 5/5 | 1/16 | 0.0044 | 381 | 61.59 |
| five-overlap | phonon | stream low | 12.15 | 11.61 | 0.01 | 0.53 | 5/5 | 1/16 | 0.0997 | 311 | 61.59 |
| two-similar | say | offline default | 48.81 | 0.00 | 0.00 | 48.81 | 1/2 | 20/20 | 0.0047 | 355 | 48.81 |
| two-similar | say | stream low | 48.81 | 0.00 | 0.00 | 48.81 | 1/2 | 20/20 | 0.0991 | 308 | 48.81 |
| two-similar | qwen3 | offline default | 8.77 | 8.77 | 0.00 | 0.00 | 2/2 | 2/20 | 0.0044 | 366 | 38.07 |
| two-similar | qwen3 | stream low | 8.72 | 8.72 | 0.00 | 0.00 | 2/2 | 2/20 | 0.0982 | 309 | 38.07 |
| two-similar | phonon | offline default | 11.97 | 11.97 | 0.00 | 0.00 | 2/2 | 2/20 | 0.0045 | 352 | 49.55 |
| two-similar | phonon | stream low | 12.57 | 12.57 | 0.00 | 0.00 | 2/2 | 2/20 | 0.0947 | 307 | 49.55 |

Mean DER per run over the nine files:

| Run | Mean DER % | Mean RTF | Max peak RSS MB |
| --- | ---: | ---: | ---: |
| offline default | 17.28 | 0.0046 | 400 |
| stream low | 18.54 | 0.0998 | 315 |

### Nemotron-3-Diarization-Q8_0.gguf

| Scenario | Renderer | Run | DER % | Miss % | FA % | Conf % | Speakers | Changes missed | RTF | Peak RSS MB | 1-spk DER % |
| --- | --- | --- | ---: | ---: | ---: | ---: | --- | --- | ---: | ---: | ---: |
| three-clean | say | offline default | 16.58 | 0.24 | 0.00 | 16.34 | 2/3 | 1/11 | 0.0048 | 273 | 33.58 |
| three-clean | say | stream low | 15.86 | 1.50 | 0.00 | 14.36 | 3/3 | 1/11 | 0.1021 | 218 | 33.58 |
| three-clean | say | stream very-low | 16.04 | 2.04 | 0.00 | 14.00 | 3/3 | 1/11 | 0.1508 | 218 | 33.58 |
| three-clean | say | stream ultra-low | 16.93 | 2.87 | 0.00 | 14.05 | 3/3 | 1/11 | 0.2971 | 218 | 33.58 |
| three-clean | qwen3 | offline default | 10.50 | 10.50 | 0.00 | 0.00 | 3/3 | 0/12 | 0.0049 | 308 | 25.13 |
| three-clean | qwen3 | stream low | 15.69 | 11.30 | 0.00 | 4.39 | 3/3 | 0/12 | 0.1046 | 225 | 25.13 |
| three-clean | qwen3 | stream very-low | 16.11 | 11.76 | 0.00 | 4.35 | 3/3 | 0/12 | 0.1555 | 224 | 25.13 |
| three-clean | qwen3 | stream ultra-low | 17.26 | 12.83 | 0.00 | 4.43 | 3/3 | 0/12 | 0.3072 | 225 | 25.13 |
| three-clean | phonon | offline default | 17.69 | 17.69 | 0.00 | 0.00 | 3/3 | 4/12 | 0.0049 | 273 | 32.81 |
| three-clean | phonon | stream low | 15.58 | 15.58 | 0.00 | 0.00 | 3/3 | 2/12 | 0.0999 | 217 | 32.81 |
| three-clean | phonon | stream very-low | 15.63 | 15.60 | 0.00 | 0.04 | 3/3 | 2/12 | 0.1500 | 219 | 32.81 |
| three-clean | phonon | stream ultra-low | 15.83 | 15.57 | 0.00 | 0.27 | 3/3 | 2/12 | 0.2972 | 219 | 32.81 |
| five-overlap | say | offline default | 9.60 | 0.26 | 0.16 | 9.18 | 4/5 | 2/17 | 0.0048 | 298 | 59.57 |
| five-overlap | say | stream low | 11.34 | 0.48 | 0.02 | 10.84 | 4/5 | 2/17 | 0.1040 | 222 | 59.57 |
| five-overlap | say | stream very-low | 11.50 | 0.50 | 0.10 | 10.90 | 4/5 | 2/17 | 0.1544 | 223 | 59.57 |
| five-overlap | say | stream ultra-low | 12.63 | 1.72 | 0.01 | 10.89 | 4/5 | 2/17 | 0.3032 | 222 | 59.57 |
| five-overlap | qwen3 | offline default | 19.01 | 13.39 | 0.69 | 4.93 | 5/5 | 2/17 | 0.0048 | 312 | 61.03 |
| five-overlap | qwen3 | stream low | 24.20 | 14.51 | 0.05 | 9.63 | 5/5 | 4/17 | 0.1058 | 225 | 61.03 |
| five-overlap | qwen3 | stream very-low | 27.49 | 14.98 | 0.07 | 12.44 | 5/5 | 3/17 | 0.1567 | 226 | 61.03 |
| five-overlap | qwen3 | stream ultra-low | 27.61 | 14.54 | 0.08 | 12.98 | 5/5 | 3/17 | 0.3098 | 226 | 61.03 |
| five-overlap | phonon | offline default | 12.02 | 12.01 | 0.00 | 0.01 | 5/5 | 0/16 | 0.0046 | 291 | 61.59 |
| five-overlap | phonon | stream low | 12.35 | 11.57 | 0.05 | 0.74 | 5/5 | 1/16 | 0.1038 | 222 | 61.59 |
| five-overlap | phonon | stream very-low | 12.69 | 11.96 | 0.04 | 0.69 | 5/5 | 2/16 | 0.1534 | 222 | 61.59 |
| five-overlap | phonon | stream ultra-low | 17.11 | 15.76 | 0.11 | 1.25 | 5/5 | 1/16 | 0.3035 | 223 | 61.59 |
| two-similar | say | offline default | 48.81 | 0.00 | 0.00 | 48.81 | 1/2 | 20/20 | 0.0046 | 265 | 48.81 |
| two-similar | say | stream low | 48.81 | 0.00 | 0.00 | 48.81 | 1/2 | 20/20 | 0.1005 | 217 | 48.81 |
| two-similar | say | stream very-low | 48.81 | 0.00 | 0.00 | 48.81 | 1/2 | 20/20 | 0.1493 | 217 | 48.81 |
| two-similar | say | stream ultra-low | 49.30 | 0.88 | 0.00 | 48.42 | 1/2 | 20/20 | 0.2926 | 218 | 48.81 |
| two-similar | qwen3 | offline default | 8.83 | 8.83 | 0.00 | 0.00 | 2/2 | 2/20 | 0.0047 | 278 | 38.07 |
| two-similar | qwen3 | stream low | 8.70 | 8.70 | 0.00 | 0.00 | 2/2 | 2/20 | 0.1021 | 217 | 38.07 |
| two-similar | qwen3 | stream very-low | 8.81 | 8.81 | 0.00 | 0.00 | 2/2 | 2/20 | 0.1502 | 218 | 38.07 |
| two-similar | qwen3 | stream ultra-low | 8.98 | 8.98 | 0.00 | 0.00 | 2/2 | 2/20 | 0.2958 | 217 | 38.07 |
| two-similar | phonon | offline default | 12.00 | 12.00 | 0.00 | 0.00 | 2/2 | 2/20 | 0.0047 | 263 | 49.55 |
| two-similar | phonon | stream low | 12.58 | 12.58 | 0.00 | 0.00 | 2/2 | 2/20 | 0.0987* | 215 | 49.55 |
| two-similar | phonon | stream very-low | 12.58 | 12.58 | 0.00 | 0.00 | 2/2 | 2/20 | 0.1465 | 216 | 49.55 |
| two-similar | phonon | stream ultra-low | 12.73 | 12.73 | 0.00 | 0.00 | 2/2 | 2/20 | 0.2887 | 216 | 49.55 |

Mean DER per run over the nine files:

| Run | Mean DER % | Mean RTF | Max peak RSS MB |
| --- | ---: | ---: | ---: |
| offline default | 17.23 | 0.0048 | 312 |
| stream low | 18.35 | 0.1024 | 225 |
| stream very-low | 18.85 | 0.1519 | 226 |
| stream ultra-low | 19.82 | 0.2995 | 226 |

### diar_streaming_sortformer_4spk-v2.1-F16.gguf

| Scenario | Renderer | Run | DER % | Miss % | FA % | Conf % | Speakers | Changes missed | RTF | Peak RSS MB | 1-spk DER % |
| --- | --- | --- | ---: | ---: | ---: | ---: | --- | --- | ---: | ---: | ---: |
| three-clean | say | offline default | 0.00 | 0.00 | 0.00 | 0.00 | 3/3 | 0/11 | 0.0191 | 173 | 33.58 |
| three-clean | say | stream low | 0.00 | 0.00 | 0.00 | 0.00 | 3/3 | 0/11 | 0.3673 | 129 | 33.58 |
| three-clean | qwen3 | offline default | 36.21 | 29.62 | 0.00 | 6.59 | 4/3 | 2/12 | 0.0200 | 198 | 25.13 |
| three-clean | qwen3 | stream low | 36.66 | 29.19 | 0.00 | 7.47 | 4/3 | 1/12 | 0.3896 | 134 | 25.13 |
| three-clean | phonon | offline default | 3.71 | 3.71 | 0.00 | 0.00 | 3/3 | 1/12 | 0.0200 | 170 | 32.81 |
| three-clean | phonon | stream low | 5.23 | 5.23 | 0.00 | 0.00 | 3/3 | 1/12 | 0.3783 | 126 | 32.81 |
| five-overlap | say | offline default | 8.88 | 0.00 | 0.00 | 8.88 | 4/5 | 2/17 | 0.0194 | 194 | 59.57 |
| five-overlap | say | stream low | 8.93 | 0.00 | 0.05 | 8.88 | 4/5 | 2/17 | 0.3824 | 134 | 59.57 |
| five-overlap | qwen3 | offline default | 26.11 | 10.02 | 0.00 | 16.09 | 4/5 | 1/17 | 0.0201 | 202 | 61.03 |
| five-overlap | qwen3 | stream low | 28.26 | 10.48 | 0.00 | 17.77 | 4/5 | 1/17 | 0.3892 | 133 | 61.03 |
| five-overlap | phonon | offline default | 20.13 | 3.28 | 0.12 | 16.73 | 4/5 | 0/16 | 0.0200 | 187 | 61.59 |
| five-overlap | phonon | stream low | 20.45 | 3.65 | 0.07 | 16.73 | 4/5 | 0/16 | 0.3846 | 131 | 61.59 |
| two-similar | say | offline default | 48.81 | 0.00 | 0.00 | 48.81 | 1/2 | 20/20 | 0.0199 | 164 | 48.81 |
| two-similar | say | stream low | 48.81 | 0.00 | 0.00 | 48.81 | 1/2 | 20/20 | 0.3720 | 124 | 48.81 |
| two-similar | qwen3 | offline default | 9.96 | 9.96 | 0.00 | 0.00 | 2/2 | 3/20 | 0.0201 | 173 | 38.07 |
| two-similar | qwen3 | stream low | 10.81 | 10.58 | 0.00 | 0.23 | 2/2 | 3/20 | 0.3795 | 128 | 38.07 |
| two-similar | phonon | offline default | 3.42 | 3.42 | 0.00 | 0.00 | 2/2 | 0/20 | 0.0195 | 159 | 49.55 |
| two-similar | phonon | stream low | 4.10 | 4.10 | 0.00 | 0.00 | 2/2 | 0/20 | 0.3713 | 127 | 49.55 |

Mean DER per run over the nine files:

| Run | Mean DER % | Mean RTF | Max peak RSS MB |
| --- | ---: | ---: | ---: |
| offline default | 17.47 | 0.0198 | 202 |
| stream low | 18.14 | 0.3794 | 134 |

### diar_streaming_sortformer_4spk-v2.1-Q8_0.gguf

| Scenario | Renderer | Run | DER % | Miss % | FA % | Conf % | Speakers | Changes missed | RTF | Peak RSS MB | 1-spk DER % |
| --- | --- | --- | ---: | ---: | ---: | ---: | --- | --- | ---: | ---: | ---: |
| three-clean | say | offline default | 0.00 | 0.00 | 0.00 | 0.00 | 3/3 | 0/11 | 0.0195 | 172 | 33.58 |
| three-clean | say | offline very-high | 0.00 | 0.00 | 0.00 | 0.00 | 3/3 | 0/11 | 0.0219 | 180 | 33.58 |
| three-clean | say | offline high | 0.00 | 0.00 | 0.00 | 0.00 | 3/3 | 0/11 | 0.0315 | 170 | 33.58 |
| three-clean | say | stream low | 0.00 | 0.00 | 0.00 | 0.00 | 3/3 | 0/11 | 0.3769 | 127 | 33.58 |
| three-clean | qwen3 | offline default | 36.57 | 30.11 | 0.00 | 6.46 | 4/3 | 2/12 | 0.0197 | 198 | 25.13 |
| three-clean | qwen3 | offline very-high | 31.87 | 31.82 | 0.00 | 0.04 | 3/3 | 2/12 | 0.0226 | 208 | 25.13 |
| three-clean | qwen3 | offline high | 32.57 | 30.64 | 0.00 | 1.93 | 4/3 | 1/12 | 0.0328 | 198 | 25.13 |
| three-clean | qwen3 | stream low | 36.57 | 29.45 | 0.00 | 7.12 | 4/3 | 1/12 | 0.3846 | 132 | 25.13 |
| three-clean | phonon | offline default | 3.71 | 3.71 | 0.00 | 0.00 | 3/3 | 1/12 | 0.0197 | 170 | 32.81 |
| three-clean | phonon | offline very-high | 3.64 | 3.64 | 0.00 | 0.00 | 3/3 | 0/12 | 0.0221 | 178 | 32.81 |
| three-clean | phonon | offline high | 3.94 | 3.94 | 0.00 | 0.00 | 3/3 | 1/12 | 0.0321 | 168 | 32.81 |
| three-clean | phonon | stream low | 5.30 | 5.30 | 0.00 | 0.00 | 3/3 | 1/12 | 0.3744 | 128 | 32.81 |
| five-overlap | say | offline default | 8.88 | 0.00 | 0.00 | 8.88 | 4/5 | 2/17 | 0.0198 | 191 | 59.57 |
| five-overlap | say | offline very-high | 8.88 | 0.00 | 0.00 | 8.88 | 4/5 | 2/17 | 0.0222 | 201 | 59.57 |
| five-overlap | say | offline high | 8.88 | 0.00 | 0.00 | 8.88 | 4/5 | 2/17 | 0.0326 | 194 | 59.57 |
| five-overlap | say | stream low | 8.93 | 0.00 | 0.05 | 8.88 | 4/5 | 2/17 | 0.3838 | 132 | 59.57 |
| five-overlap | qwen3 | offline default | 26.48 | 10.34 | 0.00 | 16.14 | 4/5 | 1/17 | 0.0198 | 204 | 61.03 |
| five-overlap | qwen3 | offline very-high | 35.49 | 12.44 | 0.00 | 23.05 | 4/5 | 2/17 | 0.0223 | 210 | 61.03 |
| five-overlap | qwen3 | offline high | 30.71 | 11.67 | 0.00 | 19.04 | 4/5 | 2/17 | 0.0327 | 203 | 61.03 |
| five-overlap | qwen3 | stream low | 28.54 | 10.83 | 0.21 | 17.51 | 4/5 | 1/17 | 0.3869 | 134 | 61.03 |
| five-overlap | phonon | offline default | 20.13 | 3.28 | 0.12 | 16.73 | 4/5 | 0/16 | 0.0197 | 186 | 61.59 |
| five-overlap | phonon | offline very-high | 20.08 | 3.23 | 0.12 | 16.73 | 4/5 | 0/16 | 0.0218 | 195 | 61.59 |
| five-overlap | phonon | offline high | 20.43 | 3.33 | 0.12 | 16.98 | 4/5 | 0/16 | 0.0326 | 186 | 61.59 |
| five-overlap | phonon | stream low | 20.50 | 3.70 | 0.07 | 16.73 | 4/5 | 0/16 | 0.3813 | 130 | 61.59 |
| two-similar | say | offline default | 48.81 | 0.00 | 0.00 | 48.81 | 1/2 | 20/20 | 0.0196 | 161 | 48.81 |
| two-similar | say | offline very-high | 48.81 | 0.00 | 0.00 | 48.81 | 1/2 | 20/20 | 0.0214 | 174 | 48.81 |
| two-similar | say | offline high | 48.81 | 0.00 | 0.00 | 48.81 | 1/2 | 20/20 | 0.0313 | 163 | 48.81 |
| two-similar | say | stream low | 48.81 | 0.00 | 0.00 | 48.81 | 1/2 | 20/20 | 0.3682 | 127 | 48.81 |
| two-similar | qwen3 | offline default | 10.35 | 10.35 | 0.00 | 0.00 | 2/2 | 3/20 | 0.0197 | 174 | 38.07 |
| two-similar | qwen3 | offline very-high | 11.13 | 11.13 | 0.00 | 0.00 | 2/2 | 3/20 | 0.0216 | 182 | 38.07 |
| two-similar | qwen3 | offline high | 9.73 | 9.73 | 0.00 | 0.00 | 2/2 | 3/20 | 0.0318 | 173 | 38.07 |
| two-similar | qwen3 | stream low | 11.12 | 11.12 | 0.00 | 0.00 | 2/2 | 3/20 | 0.3743 | 130 | 38.07 |
| two-similar | phonon | offline default | 3.42 | 3.42 | 0.00 | 0.00 | 2/2 | 0/20 | 0.0192 | 158 | 49.55 |
| two-similar | phonon | offline very-high | 3.65 | 3.65 | 0.00 | 0.00 | 2/2 | 0/20 | 0.0216 | 170 | 49.55 |
| two-similar | phonon | offline high | 4.45 | 4.45 | 0.00 | 0.00 | 2/2 | 0/20 | 0.0323 | 160 | 49.55 |
| two-similar | phonon | stream low | 4.45 | 4.45 | 0.00 | 0.00 | 2/2 | 0/20 | 0.3640 | 125 | 49.55 |

Mean DER per run over the nine files:

| Run | Mean DER % | Mean RTF | Max peak RSS MB |
| --- | ---: | ---: | ---: |
| offline default | 17.59 | 0.0196 | 204 |
| offline very-high | 18.17 | 0.0220 | 210 |
| offline high | 17.72 | 0.0322 | 203 |
| stream low | 18.25 | 0.3772 | 134 |

### diar_streaming_sortformer_4spk-v2.q8_0.gguf

Failed (1 runs: offline default): sortformer: missing KV stt.sortformer.max_speakers Error: ModelLoad("load diar_streaming_sortformer_4spk-v2.q8_0.gguf: gguf load error (status 4)")

### nemo_en_titanet_large.onnx

| Scenario | Renderer | Run | DER % | Miss % | FA % | Conf % | Speakers | Changes missed | RTF | Peak RSS MB | 1-spk DER % |
| --- | --- | --- | ---: | ---: | ---: | ---: | --- | --- | ---: | ---: | ---: |
| three-clean | say | offline threshold 0.7 | 1.18 | 0.61 | 0.00 | 0.57 | 5/3 | 1/11 | 0.0262 | 252 | 33.58 |
| three-clean | say | offline threshold 0.8 | 1.18 | 0.61 | 0.00 | 0.57 | 5/3 | 1/11 | 0.0264 | 232 | 33.58 |
| three-clean | qwen3 | offline threshold 0.7 | 53.73 | 7.89 | 0.00 | 45.84 | 32/3 | 2/12 | 0.0249 | 232 | 25.13 |
| three-clean | qwen3 | offline threshold 0.8 | 53.73 | 7.89 | 0.00 | 45.84 | 21/3 | 2/12 | 0.0249 | 228 | 25.13 |
| three-clean | phonon | offline threshold 0.7 | 44.97 | 17.61 | 0.00 | 27.36 | 12/3 | 7/12 | 0.0177 | 328 | 32.81 |
| three-clean | phonon | offline threshold 0.8 | 18.77 | 17.61 | 0.00 | 1.16 | 8/3 | 7/12 | 0.0179 | 232 | 32.81 |
| five-overlap | say | offline threshold 0.7 | 6.29 | 3.70 | 0.00 | 2.59 | 7/5 | 0/17 | 0.0300 | 225 | 59.57 |
| five-overlap | say | offline threshold 0.8 | 4.16 | 3.70 | 0.00 | 0.47 | 6/5 | 0/17 | 0.0299 | 225 | 59.57 |
| five-overlap | qwen3 | offline threshold 0.7 | 48.03 | 15.18 | 0.00 | 32.85 | 18/5 | 1/17 | 0.0248 | 230 | 61.03 |
| five-overlap | qwen3 | offline threshold 0.8 | 27.10 | 15.18 | 0.00 | 11.91 | 11/5 | 1/17 | 0.0247 | 230 | 61.03 |
| five-overlap | phonon | offline threshold 0.7 | 24.29 | 18.04 | 0.00 | 6.25 | 12/5 | 5/16 | 0.0214 | 239 | 61.59 |
| five-overlap | phonon | offline threshold 0.8 | 21.50 | 18.04 | 0.00 | 3.45 | 9/5 | 5/16 | 0.0212 | 235 | 61.59 |
| two-similar | say | offline threshold 0.7 | 51.41 | 0.00 | 0.00 | 51.41 | 3/2 | 16/20 | 0.0243 | 236 | 48.81 |
| two-similar | say | offline threshold 0.8 | 48.83 | 0.00 | 0.00 | 48.83 | 2/2 | 17/20 | 0.0244 | 228 | 48.81 |
| two-similar | qwen3 | offline threshold 0.7 | 65.62 | 7.03 | 0.00 | 58.59 | 17/2 | 3/20 | 0.0219 | 233 | 38.07 |
| two-similar | qwen3 | offline threshold 0.8 | 40.45 | 7.03 | 0.00 | 33.42 | 12/2 | 3/20 | 0.0219 | 233 | 38.07 |
| two-similar | phonon | offline threshold 0.7 | 35.98 | 14.02 | 0.00 | 21.96 | 7/2 | 5/20 | 0.0147 | 234 | 49.55 |
| two-similar | phonon | offline threshold 0.8 | 15.08 | 14.02 | 0.00 | 1.05 | 3/2 | 5/20 | 0.0148 | 240 | 49.55 |

Mean DER per run over the nine files:

| Run | Mean DER % | Mean RTF | Max peak RSS MB |
| --- | ---: | ---: | ---: |
| offline threshold 0.7 | 36.83 | 0.0229 | 328 |
| offline threshold 0.8 | 25.64 | 0.0229 | 240 |
