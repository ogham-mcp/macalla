# Models

Every model Macalla can use, its licence, and the obligations that come with
it. A model is not added here until its licence has been read.

## Speech to text

In the app: Apple SpeechTranscriber, Parakeet TDT 0.6B v3, Nemotron 3.5 ASR
streaming 0.6B, Whisper small.en, medium.en and large-v3-turbo, Cohere
Transcribe 2 and Cohere Transcribe 2 Nano, and Voxtral Mini 4B Realtime on
the Mac. Every other row was evaluated, or is a candidate, and is not
offered.

| Model | Runtime | Licence | Obligation | Status |
|---|---|---|---|---|
| **Apple SpeechTranscriber** | `Speech.framework` | Apple system component | none beyond the OS licence | macOS default |
| **Parakeet TDT 0.6B v3** | transcribe.cpp, `parakeet-tdt-0.6b-v3-Q8_0.gguf` from handy-computer | **CC-BY-4.0** | **Attribution required** in About and here | default off macOS |
| Whisper large-v3-turbo | transcribe.cpp 0.6.0, `whisper-large-v3-turbo-Q8_0.gguf` from handy-computer, 886,381,728 bytes, SHA-256 `257aa7ec9121c22c167d5e2c49e3e76b4ba0e6e27ebc13074eba0a80f8190220` | **MIT**, as OpenAI's model card (huggingface.co/openai/whisper-large-v3-turbo) and the conversion's LICENSE declare | Licence and notice kept with the model if it is redistributed; Macalla downloads the published file and credits OpenAI and handy-computer in About | in the catalogue since 2026-12-23, in Whisper medium's place, with the dictionary as its prompt. Measured 2026-12-23: as accurate as Whisper medium or better on the synthetic English fixtures (30 errors to medium's 38 in 583 words), about the same compute, half the peak footprint, an 845 MiB mapped file; 100 languages, takes an initial prompt, no streaming. Other languages not measured; see `docs/benchmarks.md` |
| Moonshine v2 (Moonshine Streaming tiny, small, medium) | transcribe.cpp 0.6.0, `moonshine-streaming-{tiny,small,medium}-Q8_0.gguf` from handy-computer: medium 295,793,568 bytes, SHA-256 `f7c9564249b508f6012927ec4f9e536087da53a7047f858ca9975bea5f75299e`; small 198,506,848 bytes, `d03670f69629b649085d0f44a63d97668b4119117cc9611a4e4ad94341713dfc`; tiny 50,462,816 bytes, `930e4622ad3a24158b91406c30c977fa6a26b34cb32d6ac3e57cfb23383a869e` | **MIT**, as the model cards of Useful Sensors (Moonshine AI) (huggingface.co/moonshine-ai/moonshine-streaming-medium, -small) and the conversion's LICENSE declare | Licence and notice kept with the model if it is redistributed | not in the app. Measured 2026-12-23: English only; fits the memory budget (medium touches about 0.9 GB counting its mapped file), but less accurate than Whisper small.en on most fixtures, a 148 s file refused in one call and cut to about a quarter as one stream, and its stream does not keep pace on an M1; see `docs/benchmarks.md` |
| Canary 180M Flash | transcribe.cpp | **CC-BY-4.0** | **Attribution required** | re-measured 2026-09-10 on transcribe.cpp, not taken: a 2.5 min file silently came back as 102 of 388 words, Spanish came back empty, clinical WER 0.203 (sherpa-onnx had measured 0.125); see `docs/benchmarks.md` |
| Whisper small.en | transcribe.cpp, `whisper-small.en-Q8_0.gguf` from handy-computer | **Apache-2.0**, as the Hugging Face cards for these files and for OpenAI's originals declare (OpenAI's GitHub repository is MIT) | Licence and notices kept with the model if it is redistributed; Macalla downloads the published file and credits OpenAI and handy-computer in About | evaluated 2026-09-10: English only, about 430 MB peak; with the dictionary as its initial prompt it wrote both technical fixtures exactly; chosen 2026-09-10 as the light English option off macOS. In the catalogue and selectable since 2026-09-10, with the dictionary as its prompt; see `docs/benchmarks.md` |
| Whisper medium.en | transcribe.cpp, `whisper-medium.en-Q8_0.gguf` from handy-computer | **Apache-2.0**, as the Hugging Face cards for these files and for OpenAI's originals declare (OpenAI's GitHub repository is MIT) | Licence and notices kept with the model if it is redistributed; Macalla downloads the published file and credits OpenAI and handy-computer in About | evaluated 2026-09-10: English only, about 1.1 GB peak; the most accurate English Whisper without a prompt; chosen 2026-09-10 as the accurate English option off macOS. In the catalogue and selectable since 2026-09-10, with the dictionary as its prompt |
| Whisper medium | transcribe.cpp, `whisper-medium-Q8_0.gguf` from handy-computer | **Apache-2.0**, as the Hugging Face cards for these files and for OpenAI's originals declare (OpenAI's GitHub repository is MIT) | Licence and notices kept with the model if it is redistributed; Macalla downloads the published file and credits OpenAI and handy-computer in About | evaluated 2026-09-10: multilingual, about 1.1 GB peak, covers languages Parakeet lacks; chosen 2026-09-10 as the universal option off macOS. In the catalogue from 2026-09-10 until 2026-12-23, when Whisper large-v3-turbo replaced it: no longer offered or downloaded. A saved choice of it keeps running on its file until turbo is downloaded, then runs turbo; a file left on disk is shown on the Models page, which offers turbo's download while medium is in use and removal after, and in `macalla models list` |
| Cohere Transcribe 2 Nano | transcribe.cpp 0.6.0, `cohere-transcribe-2.0-nano-Q8_0.gguf` from handy-computer | **Apache-2.0**, as Cohere's and handy-computer's model cards declare | Licence and notices kept with the model if it is redistributed; Macalla downloads the published file and credits Cohere and handy-computer in About | released by Cohere 2026-12-07; evaluated the same day: 14 languages, the most accurate local engine measured on the clinical fixture after the 2B (0.172 against Parakeet's 0.234), level with Parakeet on the others, 158 MiB peak footprint. Takes no vocabulary, so the dictionary corrects it only afterwards. In the catalogue since 2026-12-07; see `docs/benchmarks.md` |
| Cohere Transcribe 2 | transcribe.cpp 0.6.0, `cohere-transcribe-2.0-Q8_0.gguf` from handy-computer | **Apache-2.0**, as Cohere's and handy-computer's model cards declare | as Nano | released by Cohere 2026-12-07; evaluated the same day: Nano's languages and the best clinical figure measured on this Mac (0.156). **A 2.35 GB download**, three times Parakeet's; the weights are mapped, so peak footprint stayed at 184 MiB. Offered as an opt-in large model, never a default. In the catalogue since 2026-12-07; see `docs/benchmarks.md` |
| Whisper tiny.en, base.en | transcribe.cpp, from handy-computer | MIT | none | evaluated 2026-09-10, not in the app: 137–215 MB peak, the weakest accuracy without a prompt |
| Parakeet Realtime EOU 120M | transcribe.cpp | **NVIDIA Open Model License** | **Attribution required**: "Licensed by NVIDIA Corporation under the NVIDIA Open Model License" | not in the app; a candidate for live preview |
| Nemotron 3.5 ASR streaming 0.6B | transcribe.cpp, `nemotron-3.5-asr-streaming-0.6b-Q8_0.gguf` from handy-computer | **OpenMDW-1.1** | Whoever distributes the model keeps a copy of the agreement and its origin notices with it; no conditions on output. Macalla downloads the published file rather than shipping it, and credits NVIDIA and handy-computer in About | evaluated and chosen 2026-09-10 as the streaming option off macOS, Parakeet staying the default: first text about 1.2 s after speech starts, accuracy level with Parakeet on the reference fixtures; see `docs/benchmarks.md`. In the catalogue and selectable on the Engine card since 2026-09-10 |
| Granite Speech 4.1 2B | transcribe.cpp, `granite-speech-4.1-2b-Q4_K_M.gguf` from handy-computer | **Apache-2.0** | Licence and NOTICE kept with the model if it is redistributed | evaluated 2026-09-10, not taken: peak footprint 2.2–2.5 GB at Q4_K_M, 4.7–6.8× Parakeet's compute, fails a 2.5 min file, no streaming, keyword biasing not reachable through transcribe.cpp; see `docs/benchmarks.md` |
| Canary 1B v2 | transcribe.cpp, `canary-1b-v2-Q8_0.gguf` from handy-computer | **CC-BY-4.0** | **Attribution required** | evaluated 2026-09-10, not taken: Parakeet's 25 languages and accuracy at 1.2–1.8× the compute and about 340 MB more memory; a 2.5 min file fails in one call; see `docs/benchmarks.md` |
| Qwen3-ASR 0.6B | transcribe.cpp, `Qwen3-ASR-0.6B-Q8_0.gguf` from handy-computer | **Apache-2.0** | Licence and NOTICE kept with the model if it is redistributed | evaluated 2026-09-10, not taken: best clinical WER measured (0.141), but nine of Parakeet's languages missing, about 590 MB more memory, no streaming through transcribe.cpp, and a 2.5 min file fails in one call; see `docs/benchmarks.md` |
| Voxtral Mini 4B Realtime | transcribe.cpp, `Voxtral-Mini-4B-Realtime-2602-Q4_K_M.gguf` from handy-computer | **Apache-2.0** | Licence and NOTICE kept with the model if it is redistributed | evaluated 2026-09-10: the most accurate engine measured on long speech and technical terms, and it streams. **A 2.83 GB download.** Re-measured 2026-12-11 on transcribe.cpp 0.6.0: peak footprint 346 MB one-shot and 1.7 GB streaming, plus the 2.7 GB mapped file in memory as file cache (about 4.4 GB touched while streaming), above SPEC §7's default budget; 13–23× Parakeet's one-shot compute, and it does not keep pace on CPU alone. In the catalogue on macOS only, as an opt-in large model and never a default; its card states the download and the memory. Off macOS it is not offered: Macalla runs there on the CPU, or on Windows on the graphics card if the person turns it on, and Voxtral has not been measured on one. Mistral's batch models, Voxtral Mini and Small Transcribe 3, are offered through Mistral as the cloud transcription service; see `docs/benchmarks.md` |

The NVIDIA Open Model License is permissive and MIT-compatible: commercial use,
redistribution and derivative models are all granted royalty-free. The
obligations are an attribution notice, inclusion of the agreement when
redistributing the model itself, and not stripping safety guardrails without
substantially similar replacements. It does not propagate to users of the
model's *output*. Verified 2026-09-08 against the licence text at
nvidia.com/en-us/agreements/enterprise-software/nvidia-open-model-license.

Apple SpeechTranscriber downloads and manages its own assets through the OS.
On the reference machine twelve locales — all English and German variants —
were already installed; Spanish and Italian are supported but require an
install request.

## Voice activity detection

| Model | Runtime | Licence | Obligation | Status |
|---|---|---|---|---|
| **earshot 1.2.2** | pure Rust, the `earshot` crate from pyke; its weights (39,940 bytes) are compiled into the crate | **MIT OR Apache-2.0** | The copyright and licence notice kept with copies, as for every other crate Macalla links | chosen 2026-09-10 as the speech detector on every platform. Its training data is not published: a question on its repository asking how it was trained was open, unanswered, on 2026-09-10 |
| Silero VAD v6 | ONNX, or a port to Rust of its safetensors weights | MIT | The copyright and licence notice kept with copies | evaluated 2026-09-10, not taken: it passed no noise and lost no word in the comparison in `docs/benchmarks.md`, as earshot did, but needs a 1.24 MB download or an ONNX runtime |

## Speaker separation

Evaluated for telling the voices on a meeting's Others track apart. Nemotron
3 Diarization is in the model catalogue as an optional download on the Models
page; it is not a transcription engine and no engine picker offers it.
Results in `bench/diarization-results.md`.

| Model | Runtime | Licence | Obligation | Status |
|---|---|---|---|---|
| Streaming Sortformer 4spk v2.1 | transcribe.cpp 0.6.0, `diar_streaming_sortformer_4spk-v2.1-Q8_0.gguf` from handy-computer | **NVIDIA Open Model License** | The agreement kept with the model if it is redistributed, with NVIDIA's attribution notice | evaluated 2026-12-14: best separation of three clean voices, at most 4 speakers; streams at the 1.04 s point at 0.38 RTF on an M1 |
| Nemotron 3 Diarization | transcribe.cpp 0.6.0, `Nemotron-3-Diarization-Q8_0.gguf` from handy-computer | **OpenMDW-1.1** | A copy of the agreement and its origin notices kept with the model if it is redistributed. Macalla downloads the published file rather than shipping it, and credits NVIDIA and handy-computer in About | evaluated 2026-12-14: best on five voices with overlap, up to 8 speakers; streams at the 1.04 s point at 0.10 RTF on an M1. In the catalogue as an optional download (108 MB) since 2026-12-14 |
| Streaming Sortformer 4spk v2 | `diar_streaming_sortformer_4spk-v2.q8_0.gguf` from NVIDIA | **CC-BY-4.0** | **Attribution required** | tried 2026-12-14, not evaluated: transcribe.cpp 0.6.0 does not load NVIDIA's GGUF (different metadata and tensor names) |
| TitaNet Large | sherpa-onnx (Apache-2.0), `nemo_en_titanet_large.onnx`, with clustering | **CC-BY-4.0** (NVIDIA's card; the ONNX conversion declares no licence of its own) | **Attribution required** | evaluated 2026-12-14 as a baseline, not taken: the weakest separator of the three |

## Tier 1 enhancement

**No model runs inside Macalla** (since 2026-09-11). Enhancement uses Apple
Intelligence when it is available, an OpenAI-compatible endpoint the person
runs, or a cloud model with their own key. The llama.cpp rows below were
measured in process before Macalla stopped running models in process on
2026-09-11. They now say which model to run on an endpoint, not which model
Macalla ships.

| Model | Runtime | Licence | Status |
|---|---|---|---|
| FoundationModels | `FoundationModels.framework` | Apple system component | **first provider** wherever Apple Intelligence reports available |
| **Qwen2.5-0.5B-Instruct** **Q6_K** | llama.cpp | **Apache-2.0** | **first to suggest for an endpoint.** Q6 over Q4: +11 ms, +101 MB, and ten points of structural accuracy (0.85 vs 0.75) |
| **Granite 4.1 3B** Q4_K_M | llama.cpp | **Apache-2.0** | **quality option** for an endpoint (2230 MB) |
| Qwen2.5-1.5B-Instruct Q4_K_M | llama.cpp | Apache-2.0 | evaluated, not chosen |
| SmolLM2-1.7B-Instruct Q4_K_M | llama.cpp | Apache-2.0 | **passes every quality gate** — lowest content loss in the field; candidate "minimal intervention" option |
| Granite 3.1 1B a400m MoE | llama.cpp | Apache-2.0 | evaluated, **fails the rubric** |
| SmolLM3-3B Q4_K_M | llama.cpp | Apache-2.0 | evaluated, fails on content loss |
| Phi-4-mini-instruct Q4_K_M | llama.cpp | **MIT** | evaluated, fails on content loss. Most permissive licence tested |
| Qwen3-1.7B Q4_K_M | llama.cpp | Apache-2.0 | evaluated, fails four gates |
| Granite 4.2 3B | llama.cpp | Apache-2.0 | evaluated, **fails the rubric** (drops 23% of content) |

Suggested on measured results, not reputation — see `docs/benchmarks.md`. The
0.5B model was fastest at p50 and p95, smallest, best at preserving technical
terms, and permissively licensed.

### Configuration requirement: thinking off

Hybrid reasoning models must be run with thinking **disabled**
(`llama-server --reasoning off`). Left on, output lands in `reasoning_content`
and grammar-constrained results never reach the caller. Beyond that, a thinking
pass buys nothing for a mechanical rewrite and costs latency on the one path
where latency is the product.

This is a configuration rule, not an exclusion — Granite 4.2 returns valid
output once thinking is off. It fails for a separate reason: it drops 23% of
content, over double the rubric's threshold.

### Deliberately not evaluated

| Model | Licence | Why not |
|---|---|---|
| Gemma-3-1B | Gemma Terms of Use | Non-permissive custom licence with use restrictions. An Apache-2.0 model won on every axis, so this question stays closed. |
| Llama-3.2-1B | Llama 3.2 Community Licence | Non-permissive custom licence, including an acceptable-use policy and attribution requirements. Same reasoning. |

If either is ever reconsidered, the licence must be read in full and recorded
here **before** the model is benchmarked, not after.

## Meeting summaries: the notes model

Offered on the Models page's **Notes model** card, on every Mac, to write
meeting summaries on the person's own Ollama server in place of their
Enhancement choice. On a Mac known to have less than 16 GB of memory, a server
on that same Mac is offered only Gemma 4 E2B: the other two need 16 GB or more
to run there and are refused. A server on another computer takes all three on
any Mac, and so does a Mac whose memory is not known. Macalla never downloads
or runs them:
the card shows each model's `ollama pull` command, and a model is ready once
the server lists it under exactly that tag (or, for Qwen, the older tag
above). These three kept their quotes on
the long-meeting fixture in `docs/benchmarks.md` (2026-12-13). The build
matters, not just the name: Ollama's own `gemma4:e4b` is a different build,
which dropped quotes.

| Model | Ollama tag | Size | Licence | Status |
|---|---|---|---|---|
| Gemma 4 E4B, QAT Q4_0 GGUF | `hf.co/google/gemma-4-E4B-it-qat-q4_0-gguf:latest` | 6.15 GB | **Apache-2.0** | offered for summaries |
| Qwen 3.5 4B, Q4_K_M GGUF | `hf.co/unsloth/Qwen3.5-4B-GGUF:Qwen3.5-4B-Q4_K_M.gguf` | 3.41 GB | **Apache-2.0** | offered for summaries; the older tag `hf.co/unsloth/Qwen3.5-4B-GGUF:Q4_K_M` can fail on a fresh pull, but a server that already has it lists the same weights under it, and that name is accepted |
| Gemma 4 E2B, QAT Q4_0 GGUF | `hf.co/google/gemma-4-E2B-it-qat-q4_0-gguf:latest` | 4.34 GB | **Apache-2.0** | offered for summaries |

Licences from each model card's metadata, checked 2026-12-17; none is gated.

## Never bundle

These may be usable through a vendor API but their weights must never ship with
Macalla, and must never be downloaded by it.

| Weights | Licence | Why |
|---|---|---|
| **Voxtral TTS** | CC BY-**NC** | Non-commercial only. Incompatible with MIT distribution. |
| **XTTS** | Coqui Public Model Licence | Non-commercial restrictions. |

## Reading, not copying

Macalla is MIT. Open-source dictation apps under MIT and Apache-2.0 are read
for architecture; code is not copied, and anything adapted carries a comment
naming the source URL.

With thanks to the projects whose ideas Macalla adopted, each named where it is
used:

| Project | Licence | Adopted |
|---|---|---|
| [Handy](https://github.com/cjpais/Handy) | MIT | Filler removal gated by language, failing closed on an unknown language; the shape of the universal filler list; a starting silence value for streaming models; plain-text fallback when a structured model call fails |
| [sebsto/wispr](https://github.com/sebsto/wispr) | Apache-2.0 | The French filler list and the unambiguous-sounds filler set; the observation that a deleted filler strands its punctuation |
| [Yap](https://github.com/FrigadeHQ/yap) | MIT | Read for architecture; nothing adopted |

**GPL-licensed projects are never read or copied from.** Reading a README for
feature ideas is fine; opening the source is not.

## Local disk hygiene

Bake-off models are fetched by `llama-server -hf` into
`~/.cache/huggingface/hub` and are **not** part of the repository. Rejected
candidates are deleted after evaluation and re-fetched on demand if ever
needed — the numbers live in `docs/benchmarks.md`, so nothing is lost by
removing the weights.

Kept locally: Qwen2.5-0.5B (379 MB), SmolLM2-1.7B (1.0 GB), Granite 4.1 3B
(2.0 GB) — the three that pass every quality gate.

Deleted after evaluation 2026-09-08, recovering 11 GB: Phi-4-mini,
Granite 4.2 3B, SmolLM3-3B, Granite 3.1 3B MoE, Qwen3-1.7B, Qwen2.5-1.5B,
Granite 3.1 1B MoE.
