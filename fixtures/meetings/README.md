# Fabricated meetings

Three scripted meetings with known answers, for testing speaker separation.

A live meeting gives Macalla two tracks: **You** (the microphone) and
**Others** (system audio, where every remote voice is mixed into one channel).
Telling the people on the You track from the people on the Others track is
free. Telling the people inside Others apart is the hard part, and these
fixtures give that problem a ground truth.

## Generate

```sh
./fixtures/generate-meetings.sh                # all three
./fixtures/generate-meetings.sh three-clean    # one
```

Needs macOS (`say`, `afconvert`) and Python 3, standard library only. A full
run takes about 3 minutes. Nothing is downloaded.

Audio goes to `fixtures/audio/meetings/<scenario>/` and is git-ignored:
`others.wav`, `you.wav` and `mixed.wav` (the two summed), all 16 kHz mono
16-bit, all the same length. The ground truth goes to
`fixtures/meetings/<scenario>/` and is committed:

- `others.rttm`: who speaks when on the Others track, in standard RTTM, to
  the millisecond.
- `meeting.vtt`: the whole meeting, both tracks, with `<v Speaker>` tags.
  Cues are in start order; overlapping cues are allowed.

The generator rewrites both on every run. If a macOS update changes a voice,
`git diff` on those files shows it, and the ground truth stays true to the
audio that run produced. Voice and rate are pinned per speaker in the
scenario file.

## Renderers

`say` is the default and the sanity renderer: fast, built in, and the only
one that needs nothing installed. Two model renderers sound more like people.
They read the same scenario files, so the text, speakers, timing rule and
overlaps are identical; only the voices change.

```sh
./fixtures/generate-meetings.sh --renderer qwen3 [scenario...]
./fixtures/generate-meetings.sh --renderer phonon [scenario...]
```

Audio for a model renderer goes to `fixtures/audio/meetings/<renderer>/<scenario>/`
(git-ignored). Its ground truth goes to `fixtures/meetings/<scenario>/<renderer>/`
when it reproduces byte for byte (see Determinism), and `--truth local` writes it
beside the audio instead. `say` keeps its files where they were.

### Setup for the model renderers

The models run through [mlx-audio](https://github.com/Blaizzy/mlx-audio) (MIT)
in a virtualenv outside the repository. Nothing here touches `Cargo.toml` or
`package.json`.

```sh
uv venv ~/macalla-tts-venv
uv pip install --python ~/macalla-tts-venv/bin/python mlx-audio
export MEETINGS_TTS_PYTHON=~/macalla-tts-venv/bin/python
```

Versions this ground truth was made with: mlx-audio 0.6.10, mlx 0.32.5.
Weights come from Hugging Face on first use, into the default cache
(`~/.cache/huggingface`), not the repository:

| Renderer | Model | Licence | On disk |
| --- | --- | --- | --- |
| `qwen3` | `mlx-community/Qwen3-TTS-12Hz-0.6B-CustomVoice-8bit` | Apache-2.0 | 1.9 GB |
| `phonon` | `gradium/phonon-31m-en` plus the voice embeddings in `gradium/phonon-voices` | Apache-2.0 | 213 MB + 87 MB |

Use only the 31M Phonon model. Gradium's 40M models are CC-BY-NC and are not
used here.

`fixtures/render_tts.py` runs under that python. For each scenario it loads
one model, renders every turn serially, writes one WAV per turn and exits, so
only one model is ever in memory. `generate_meetings.py` then converts each
turn to 16 kHz mono 16-bit with `afconvert`, trims it and places it exactly as
for `say`; the ground truth comes from those measured lengths. Each turn is
seeded with 1234 plus its position in the file.

### Voices

Voices per speaker are set in the scenario file with
`voice|<renderer>|<speaker>|<voice>` lines. `say` voices come from the
`speaker|` lines. Qwen3 has nine preset speakers; the model's own English
speakers are `ryan` and `aiden`, and the rest (for example `serena`,
`vivian`, `eric`, `sohee`, `dylan`) speak English with the accent of their
home language. Pitch was checked with a rough autocorrelation median:
ryan 122 Hz, aiden 140, eric 159, dylan 193, sohee 226, vivian 240,
serena 261.

Phonon's `phonon-voices` repository holds 160 embeddings; the ones used are
Preston (US man, 106 Hz), Alfie (GB man, 131), Edwin (GB man, 138), Spencer
(GB man, 114), Maeve (GB woman, 167), Delia (US woman, 185) and Zoey (US woman,
194). Pitch is the same rough median as above, on one sentence.

| Scenario | Speaker | `say` | `qwen3` | `phonon` |
| --- | --- | --- | --- | --- |
| three-clean | Nora | Daniel | ryan | Preston |
| three-clean | Tomas | Moira | serena | Maeve |
| three-clean | Wren | Karen | eric | Alfie |
| three-clean | Sam (You) | Samantha | vivian | Zoey |
| five-overlap | Nora | Daniel | ryan | Preston |
| five-overlap | Tomas | Moira | serena | Maeve |
| five-overlap | Wren | Karen | eric | Alfie |
| five-overlap | Idris | Rishi | sohee | Delia |
| five-overlap | Mina | Samantha | dylan | Spencer |
| five-overlap | Sam (You) | Eddy (UK) | aiden | Zoey |
| two-similar | Idris | Daniel | ryan | Alfie |
| two-similar | Wren | Sandy (UK) | aiden | Edwin |
| two-similar | Sam (You) | Samantha | vivian | Zoey |

In `two-similar` the two Others voices are deliberately close: two English-native
men for Qwen3 (122 and 140 Hz), two British men for Phonon (Alfie and Edwin,
131 and 138 Hz by the same rough measure).

### Determinism

- `say`: byte-identical ground truth across full repeat runs, except Aman,
  which is not used.
- `qwen3`: two full runs of all three scenarios on the same machine gave
  byte-identical RTTM and VTT files, so they are committed. Each turn is
  seeded; Metal float arithmetic can differ between GPUs or OS versions, so
  regenerate the audio and the ground truth together, and read a `git diff`
  of `fixtures/meetings/*/qwen3/` as "the model output changed".
- `phonon`: two full runs of all three scenarios gave byte-identical RTTM and
  VTT, so they are committed. The same caveat about other GPUs and OS versions
  applies.

### Render cost

Qwen3: on an M-series Mac with 16 GB, all three scenarios take about 9 minutes
(561 s wall clock), roughly real time. MLX peak memory was 6 to 11 GB: the
long monologues are rendered as one generation and dominate. Do not run it
while memory is tight. Qwen3 speaks slower than `say`: the same scripts run
156 to 234 s instead of 126 to 205 s, and the monologue in `three-clean` is
60 s.

Phonon: all three scenarios take about 90 s (88 s wall clock for a full run),
faster than real time, with an MLX peak of 0.8 GB. Its scripts run 119 to
190 s.

## Score

```sh
python3 -I bench/der.py <reference.rttm> <hypothesis.rttm> \
    [--collar 0.25] [--skip-overlap] [--tolerance 0.5] [--json]
python3 -I bench/der.py <reference.rttm> --baseline one-speaker
python3 -I bench/test_der.py            # the scorer's tests
```

It reports missed speech, false alarm and speaker confusion (seconds and
percent of reference speech), their sum as DER, speakers found against real,
and missed speaker changes. `bench/der.py` explains the definition. In short:
10 ms frames, overlap counted per speaker, an exact (Hungarian) one-to-one
mapping of hypothesis to reference speakers, and a collar of 0.25 s either side
of each reference boundary.

Self-check, scoring each reference against itself and against "Others is one
voice" (`--baseline one-speaker`), collar 0.25 s:

| Scenario | Reference vs itself | One-speaker blob: DER | of which confusion | of which missed | Speakers found / real | Changes missed |
| --- | --- | --- | --- | --- | --- | --- |
| `three-clean` | DER 0.00 %, 0 of 11 changes missed | 33.58 % | 33.58 % | 0.00 % | 1 / 3 | 11 of 11 |
| `five-overlap` | DER 0.00 %, 0 of 17 changes missed | 59.57 % | 56.25 % | 3.32 % | 1 / 5 | 17 of 17 |
| `two-similar` | DER 0.00 %, 0 of 20 changes missed | 48.81 % | 48.81 % | 0.00 % | 1 / 2 | 20 of 20 |

The same self-check for Qwen3 (`fixtures/meetings/<scenario>/qwen3/`):

| Scenario | One-speaker blob: DER | confusion | missed | Speakers found / real | Changes missed |
| --- | --- | --- | --- | --- | --- |
| `three-clean` | 25.13 % | 25.13 % | 0.00 % | 1 / 3 | 12 of 12 |
| `five-overlap` | 61.03 % | 57.82 % | 3.21 % | 1 / 5 | 17 of 17 |
| `two-similar` | 38.07 % | 38.07 % | 0.00 % | 1 / 2 | 20 of 20 |

The blob's confusion share depends on how the speech divides between speakers
(the one label is credited to the most talkative one), which is why it moves
between renderers for the same script.

And for Phonon (`fixtures/meetings/<scenario>/phonon/`):

| Scenario | One-speaker blob: DER | confusion | missed | Speakers found / real | Changes missed |
| --- | --- | --- | --- | --- | --- |
| `three-clean` | 32.81 % | 32.81 % | 0.00 % | 1 / 3 | 12 of 12 |
| `five-overlap` | 61.59 % | 57.82 % | 3.77 % | 1 / 5 | 16 of 16 |
| `two-similar` | 49.55 % | 49.55 % | 0.00 % | 1 / 2 | 20 of 20 |

A perfect result scores 0.00. A system that hears one blob scores 34 to 60
percent, all of it confusion except in the overlapped scenario, where it also
misses a few seconds of simultaneous speech. Missing every speaker change is
the other signature of a blob.

## The scenarios

Each lives in `scenario.txt` beside its ground truth. Names are invented.

| Scenario | Others voices | You | Length | What it stresses |
| --- | --- | --- | --- | --- |
| `three-clean` | Daniel, Moira, Karen (en_GB, en_IE, en_AU) | Samantha | 2 min 28 s | Three clearly different voices, no overlap, gaps of 0.2 to 0.5 s, one 49 s monologue. The easy case: a real system should score near 0. |
| `five-overlap` | Daniel, Moira, Karen, Rishi, Samantha (en_GB, en_IE, en_AU, en_IN, en_US) | Eddy (en_GB) | 3 min 25 s | Five voices; overlaps of 0.5 to 2 s between Others voices, one three-way overlap of 1.2 s, six short interjections ("right", "yes") under someone else's turn, one 41 s monologue. About 10 s of Others speech has two or more voices. |
| `two-similar` | Daniel and Sandy, both en_GB, both rate 175 | Samantha | 2 min 6 s | Two voices with the same accent and rate and 28 short Others turns that mostly trade between the two voices. Only the voice itself separates them. |

For `two-similar` there are two en_GB voices, so no rate trick was needed.
Daniel and Sandy are both British English and are given the same rate on
purpose, which removes speaking speed as a cue. They still differ in pitch and
timbre, so this is a harder test than `three-clean` and an easier one than two
people who sound alike.

## Scenario file

Pipe-separated lines; `#` starts a comment.

```text
title|<free text>
speaker|<name>|<you or others>|<say voice>|<words per minute>
turn|<id>|<speaker>|<timing>|<text, no pipe characters>
```

`<timing>` is comma-separated `key=value`:

- `start=<seconds>`: absolute start. The first turn must have it.
- `gap=<seconds>`: added to the anchor. Negative means overlap.
- `ref=<turn id>`: the turn the gap is measured from. Default: the line above.
- `anchor=end|start`: measure from the end (default) or the start of `ref`.

### Timing rule

Real lengths are only known after rendering, so a turn's start is computed
from the **rendered, trimmed** length of the turn it refers to. "0.3 s after
Nora finishes" stays 0.3 s whatever Nora's text weighs, and "1.5 s before she
finishes" is always a 1.5 s overlap. An interjection is `anchor=start,gap=3.0`
on the turn it interrupts.

Each turn is rendered with `say`, converted to 16 kHz mono 16-bit with
`afconvert`, and trimmed of leading and trailing samples at or below 50
(about -56 dBFS) before its length is measured. The RTTM and VTT use that
trimmed span, so the ground truth is the speech itself, not the padding
`say` leaves around it.

Turns on a track are summed where they overlap and clamped to int16. The
generator reports how many samples would have clipped. `five-overlap` would
have clipped 126 samples, so all three of its files are scaled together by
0.789 and none clip; the other two scenarios clip nothing and are not scaled.

### Voices that are not used (`say`)

Aman (en_IN) renders a slightly different length on every run, a few
milliseconds, which would make the ground truth change from run to run. Rishi
(en_IN) is stable, so it is used. The other voices gave byte-identical audio for a sample sentence
over three repeats; a full run was compared twice and the RTTM and VTT files
matched.

## What is not realistic

Say this before quoting a score from these files.

The model renderers sound more natural than `say` but share most of the gaps
below. They add: every turn is rendered alone, so the same speaker's voice is
stable and clean across the meeting, there is no response to the other voice
(no pitch rise when interrupted, no interruption), the voices are a few
presets each used by every scenario, and the accent of a Qwen3 voice is
whatever its preset carries.

- Text-to-speech voices are cleaner and more distinct from each other than
  real people.
- No room acoustics, no microphone or headset differences.
- No codec artefacts, network jitter or packet loss; real call audio has all
  three.
- No crosstalk between You and Others: a real microphone picks up the
  speakers' output, and a real call has echo cancellation artefacts.
- Overlaps are perfectly summed. Real people change their voice when they
  talk over each other.
- Prosody is uniform. Nobody hesitates, restarts or changes pace.
- No laughter, breathing, coughs, filler words or background noise.
- Everyone uses the same written, tidy style of text.
- Turn timing is metronomic: gaps come from the script and nobody takes a
  long pause.
- The voices come from macOS and can change between OS versions. A change
  shows up in `git diff` of the ground truth, and old scores stop being
  comparable.

Cheap to add later, each as a labelled option and not a replacement:

- A codec round trip: `afconvert` to AAC and back, a few lines in the
  generator.
- Added noise at a set signal-to-noise ratio: a few lines of Python.
- A slight gain difference or a first-order filter per speaker, to mimic
  different microphones.

Needing real effort: crosstalk bleed, room reverberation and natural prosody.
For those, a short recorded real meeting with hand-made labels is the better
check, and it must stay out of git like any recorded speech.
