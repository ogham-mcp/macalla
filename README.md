# Macalla

![The Macalla app icon](apps/desktop/src-tauri/icons/128x128.png)

Hold a key, say what you want to write, and let go. Your words appear wherever
you were typing: an email, a document, a chat, a terminal.

Macalla runs on your computer: a Mac, or a Windows PC in beta. Your words stay
on it unless you turn on something that sends them. Dictation audio is never
saved. A meeting's sound is saved on your computer while it records, and
deleted once the transcript is ready, or after a week if it can't be heard
again, unless you keep meeting recordings. There is no account to make and
nothing to pay. If you add a cloud service, it uses your own key with that
provider. Macalla is open source, under the MIT licence.

It also records meetings, and lets you summarise them and ask questions about
them. On a Mac it hears both sides of a call and labels the speakers. On Windows
it records your microphone only.

*Macalla* is Irish for echo, literally "son of a cliff". Say it "mah-KAL-uh",
with the stress in the middle.

## Install

### Mac

Macalla needs a Mac with Apple silicon (the M1 chip or newer) and macOS 26 or
27. These are the two versions it was tested on. It does not open on earlier
versions of macOS. To see the chip and the macOS version, open the Apple menu
and choose **About This Mac**.

1. Download
   [`Macalla_aarch64.dmg`](https://github.com/ogham-mcp/macalla/releases/latest/download/Macalla_aarch64.dmg),
   about 11 MB. The
   [releases page](https://github.com/ogham-mcp/macalla/releases) and
   [macalla.dev](https://macalla.dev) have the same file.
2. Open the file. A window shows Macalla next to your Applications folder.
3. Drag Macalla onto Applications.
4. Open Macalla from Applications.
5. If macOS asks whether you want to open an app from the internet, choose
   **Open**.

Macalla is signed and notarised by Apple, so macOS can check where it came
from. Macalla does not update itself. To install a new version, do the steps
again.

If you use [Homebrew](https://brew.sh), install Macalla with this command:

```sh
brew install --cask ogham-mcp/tap/macalla
```

To get a new version with Homebrew, use `brew upgrade --cask macalla`.

### Windows (beta)

Macalla needs 64-bit Windows 10 or 11. The Windows version is a beta. It was
tested on one PC: Windows 10 Pro on an AMD Ryzen 5 1600. Nobody has tried it
on Windows 11 yet.

1. Download
   [`Macalla_x64-setup.exe`](https://github.com/ogham-mcp/macalla/releases/latest/download/Macalla_x64-setup.exe),
   about 13 MB, from the
   [releases page](https://github.com/ogham-mcp/macalla/releases).
2. Open the file. The installer is not signed yet, so Windows shows
   "Windows protected your PC".
3. Choose **More info**, then choose **Run anyway**.
4. Follow the installer. It installs Macalla for your account only. It does
   not ask for an administrator password. If Macalla is open, the installer
   offers to close it first.
5. Open Macalla from the Start menu. The first time, a checklist asks which
   speech model to use and suggests Parakeet, a download of about 740 MB. It
   also offers the 108 MB model that tells speakers apart. On Windows it
   labels only recordings you open on the Files page, so you can skip it.

### Check the download (optional)

Each release has a file named `SHA256SUMS.txt`. It contains the SHA-256 hash
of each installer. Use it to make sure that your file is the same as the
released file.

1. Download `SHA256SUMS.txt` from the
   [releases page](https://github.com/ogham-mcp/macalla/releases) into the
   folder that has the installer.
2. On a Mac, open Terminal in that folder and type this command:

   ```sh
   shasum -a 256 -c SHA256SUMS.txt --ignore-missing
   ```

   The result must show `OK` after the file name.
3. On Windows, open PowerShell in that folder and type this command:

   ```powershell
   Get-FileHash .\Macalla_x64-setup.exe
   ```

   The hash must be the same as the hash for `Macalla_x64-setup.exe` in
   `SHA256SUMS.txt`. Capital and small letters are the same.

### Three permissions on a Mac

When Macalla opens for the first time, a checklist shows three macOS
permissions. Only you can turn them on. Each permission has one job:

- **Microphone**, to hear you.
- **Input Monitoring**, to know when you hold the shortcut.
- **Accessibility**, to paste into other apps.

macOS asks for some permissions. For the others, it opens System Settings. The
checklist tells you which, and ticks each permission when it is on.

If you turned a permission down, macOS does not ask again. Turn it on in
System Settings, in the pane that the checklist names.

Meetings ask for one more permission, to record the sound your Mac plays, the
first time you start one.

If all three permissions are ticked and the shortcut does nothing, quit
Macalla from its menu bar icon. Then open Macalla again.

### Your first dictation

1. Put the cursor where you want the text.
2. Hold the shortcut: **Right Option** on a Mac, **Right Ctrl** on Windows.
3. Speak.
4. Let go. Macalla pastes the text where the cursor is.

To change the shortcut, open Macalla and use the **Shortcut** card on the
**Dictation** page.

To discard a dictation before Macalla pastes it, press **Esc** twice in a
row. You can also click the **×** on the overlay at the bottom of the screen.
Macalla pastes nothing and keeps nothing.

After a dictation, Macalla waits in the menu bar (on Windows, in the system
tray). Use its icon to start or
stop a dictation, choose a microphone, and open Macalla or History. To start
Macalla when you log in, open Macalla and turn on **Open Macalla when you log
in** on the **General** page.

[How to use Macalla](docs/using-macalla.md) tells you about the rest: the
dictionary, Enhancement, History, how to record meetings and ask about them,
and how to transcribe files. If
something looks wrong, read [Known behaviours](docs/known-behaviours.md). It
lists what you may see, why it happens and what to do.

## Why another dictation app

There are good open-source dictation apps already. Macalla exists because of
one measured problem:

**Speech engines get your vocabulary wrong, and nothing else fixes it.**

Reading a single paragraph of ordinary technical dictation aloud, on-device:

| | Technical terms correct |
|---|---|
| Apple SpeechTranscriber | 6 of 15 |
| Parakeet TDT v3 | 9 of 15 |

Neither produced `kubectl`, `pgvector`, `Supabase` or `Ogham`. Apple gave
`postgrass` and `Cube CTL`; Parakeet gave `Superbase` and `LXE`. These are not
exotic words — they are what a working day sounds like.

Everything else the engines already do well. They punctuate, they capitalise,
they break on sentences. So Macalla does not rely on a language model to clean
up after them. It fixes the words they get wrong.

### Your words, not ours

The vocabulary Macalla ships with is an **example**. It happens to be
infrastructure terms because that is what the author dictates. Yours will be
different, and adding them is the point — drug names, case citations, client
names, product names, the German word your English engine keeps anglicising.

When a word comes out wrong, select it in History and choose **Add selection
to dictionary**: the entry opens with what you selected as the misheard form,
and you type how it should be written. The list grows from your own
corrections. Export it as JSON to share with a team or carry between machines;
import takes that JSON, a plain word list one term per line, or `heard,written`
pairs as CSV or TSV, and never removes what you already have.

And because the correction lives above the engine rather than inside it, **the
vocabulary you build survives changing engine, changing platform, or a better
model shipping next year.** That matters more than it sounds: the two engines
tested fail in *opposite* directions — one biased toward technical words, one
toward everyday ones — and each mishears what the other gets right. Read
"Clear the cache before you count the cash" aloud, and Apple Speech wrote
"cash" both times while Parakeet wrote "cache" both times.

### The rest

- **Rules first, not a model round-trip.** After the dictionary, Macalla's own
  tidying removes fillers such as "um", collapses stutters and turns spoken
  punctuation into marks. These are rules: sub-millisecond and predictable.
  Nothing on the default path waits on a language model.
- **Enhancement only if you choose it.** Enhancement is a language model
  tidying punctuation and capitals, and it is off by default. In the app you
  can pick Apple Intelligence, on a Mac that has it, your own OpenAI-compatible
  server, such as Ollama, or cloud models from providers whose key you have
  saved, ticked in the order to try them. Apple Intelligence, or a server
  running on this Mac, tidies each segment while you are still speaking. A
  server on another computer, or a cloud model, is sent the text at most once,
  when it is ready: at key-release, or when cloud transcription answers.
  Whatever a model sends back, the dictionary has the last word.
- **Enhancement waits up to 5 seconds, and says so.** With Enhancement on, the
  paste waits up to 5 seconds from the final transcript (key-release, or the
  cloud service's answer) while the overlay says "Enhancing…". Miss it and the
  rule-tidied text is pasted anyway, and a late answer goes to History. With
  Enhancement off, the text is pasted at once. That is a design rule, not an
  error path.

## Status

| | |
|---|---|
| Dictation on macOS: global shortcut, paste, History | done |
| Engines: Apple Speech on macOS; Parakeet, Whisper, Nemotron and Cohere Transcribe 2 models, fetched on demand, on every platform | done |
| Dictionary and rule-based tidying | done |
| Cloud transcription, opt-in, with your own key | done |
| Enhancement: Apple Intelligence or your own server | done |
| Transcribing a file from the CLI | done |
| Enhancement with cloud models, with your own keys | done |
| Summarising a transcript file from the CLI | done |
| Files page in the app: transcribe a recording or open a transcript, tidy it, summarise it | done |
| Recording a live meeting in the app | done |
| Meetings library: notes, summaries, search, folders, Ask | done |
| Speaker labels for calls (Mac) | done |
| Hearing both sides of a call on Windows | not yet |
| Graphics card for speech models on Windows, off by default | beta |
| A signed, notarised download for Apple silicon Macs | done |
| Global shortcut on Windows | beta |
| A download for Windows | beta |
| Global shortcut and a download for Linux | not yet |

Measured findings so far are in [`docs/benchmarks.md`](docs/benchmarks.md),
including one where the first measurement was wrong and why. Numbers there
always state the machine they were taken on.

### Measured so far

Both engines, on the prepared scripts in `fixtures/`, with Parakeet as the
app runs it; the word error rates compare them on identical audio. The figures
are from the section "Granite Speech 4.1 2B, against Parakeet and Apple" in
`docs/benchmarks.md`. Like every figure there that names no other machine, they
were taken on its reference machine, an Apple M1 Pro with 16 GB on macOS
26.6.2.

| | Apple SpeechTranscriber | Parakeet TDT v3 |
|---|---|---|
| Technical terms correct | 6 of 15 | 9 of 15 |
| Clinical terms correct | 7 of 15 | 10 of 15 |
| Word error rate, technical | 0.200 | 0.133 |
| Word error rate, clinical | 0.281 | 0.234 |
| Word error rate, everyday sentences (Harvard List 1) | 0.025 | 0.000 |

Enhancement of 20 fixtures with the seed dictionary, scored against a
reference for punctuation and capitals. The cloud rows are the four cloud
models that got 18 or more of 20 in a run. Each was sent the fixtures twice,
and the times were taken from the reference machine, an Apple M1 Pro with 16 GB
on macOS 26.6.2, including the network. The local rows come from other runs of
the same fixtures: Ollama on a Mac mini M1 with 16 GB, and Apple Intelligence on
the reference machine. The full tables are in `docs/benchmarks.md`.

| Model | Runs on | All right of 20 | p50 |
|---|---|---|---|
| gpt-5.6-luna | OpenAI | 19, 19 | 934, 841 ms |
| claude-haiku-4-5 | Anthropic | 18, 18 | 780, 808 ms |
| gemini-3.5-flash-lite | Google | 18, 17 | 628, 620 ms |
| gpt-4.1-nano | OpenAI | 18, 16 | 642, 624 ms |
| granite4.1 3B | Ollama, Mac mini M1, 16 GB | 17, 17 | 696, 710 ms |
| qwen2.5 0.5B | Ollama, Mac mini M1, 16 GB | 13, 13 | 166, 158 ms |
| Apple Intelligence, plain text | the reference machine | 11, 11 | 596, 574 ms |

These tables were measured on Macs. Nothing in them was measured on Windows or
Linux.

### Known issues

Some things you may notice come from your hardware or the operating system
rather than from Macalla, such as Bluetooth headphones sounding thinner while
their microphone records. They are in
[`docs/known-behaviours.md`](docs/known-behaviours.md), with what causes each
and what to do.

Not built yet:

- No download for Linux, and no global shortcut there: build from source.
- On Windows, a meeting does not hear the other side of a call.

## Design

- On-device by default. Anything that sends your words off the machine, cloud
  transcription or Enhancement on a server elsewhere, is opt-in, off by default,
  and named where it happens: on the dictation overlay, or on the meeting's page
  before you ask.
- No telemetry. Not even anonymous.
- The core is callable without the hotkey or the UI — the CLI drives the same
  state machine, so it works headless.
- The app is complete with the default engine for its platform. Everything
  else is a plugin.

## Building

Requires a stable Rust toolchain. macOS work additionally needs the Command
Line Tools. Building needs cmake and a C++ toolchain. On Windows it also needs
the Vulkan SDK (`VULKAN_SDK` set; its `glslc` is found through it).

```sh
cargo test --workspace
cargo run -p macalla-cli -- doctor
```

`doctor` reports the engine and permissions for the machine it runs on.

`macalla transcribe <file>` reads WAV and AIFF itself, on every platform, with
no other tool. For mp3, m4a, mp4, mov, opus, webm and the rest it uses `ffmpeg`
if it is on your PATH, streaming the audio in at 16 kHz mono. That is true on
macOS as well: ffmpeg is tried first. Only on macOS, when ffmpeg is missing or
cannot read a file, does Apple's own decoder take over for the common formats.
On Linux and Windows a compressed file needs ffmpeg. Nothing is bundled.

`macalla summarise <file>`, also spelled `summarize`, summarises a meeting
transcript: key points, decisions and action items, every one quoting the
transcript. It takes a WebVTT or SubRip (`.srt`) file, which keeps its
speakers, or plain text, and prints where the transcript goes before anything is
sent. Add `--notes <file>` to send your own notes with it.

`macalla ask <file> "<question>"` puts a question to one transcript. Each point
of the answer quotes it. The transcript and the question go to the same
provider as `summarise`, and where they go is printed first. Your notes are not
sent.

`macalla summarise <file> --follow-up` also prints a draft follow-up message,
made from the decisions and action items. No model is asked for the draft. It
does not work with `--json`.

## Speech models

The app offers these engines:

| Engine | Where it runs |
|---|---|
| Apple Speech | built into macOS, the default on a Mac |
| Parakeet TDT 0.6B v3 | downloaded model, 25 languages |
| Nemotron 3.5 ASR Streaming 0.6B | downloaded model, shows words while you speak |
| Whisper small.en and medium.en | downloaded models, English |
| Whisper large-v3-turbo | downloaded model, 886 MB, 100 languages |
| Cohere Transcribe 2 Nano | downloaded model, 527 MB, 14 languages |
| Cohere Transcribe 2 | downloaded model, 2352 MB, 14 languages |
| Voxtral Mini 4B Realtime | downloaded model, Mac only, 2830 MB, 13 languages, shows words while you speak |

Whisper large-v3-turbo took the place of Whisper medium: on the English
recordings it was measured on, it was as accurate or better. If you used
Whisper medium, it keeps working until you download Whisper large-v3-turbo,
which the Models page offers; after that, the page offers to remove the old
file. Nothing is deleted or downloaded without you. A smaller model for
older or low-end hardware may come later.

Voxtral Mini 4B Realtime is the largest: about 4.4 GB of memory while you
dictate, so it is never the default. It is offered on the Mac only. It has not
been measured on a Windows graphics card. Mistral's other Voxtral
models are available through its API: choose Mistral as your cloud
transcription service, or OpenRouter, with your own key.

Apple Speech needs nothing downloaded. Every other engine runs on a model file
that Macalla fetches on demand, checks against its published SHA-256, and keeps
in one folder shared by the app and the CLI, so nothing is fetched twice:

| | |
|---|---|
| macOS | `~/Library/Application Support/Macalla/models` |
| Linux | `~/.local/share/Macalla/models` |
| Windows | `%APPDATA%\Macalla\models` |

Set `MACALLA_MODELS_DIR` to keep them somewhere else, and `MACALLA_MODELS_MIRROR`
to fetch from a mirror of Hugging Face (`macalla models download --mirror`
does the same for one download). The Models page in the app shows
the folder and removes a model with one click; from a terminal,
`macalla models list`, `download`, `remove` and `import` do the same, and
`import` installs from a file already on the machine for an offline install.
A download that stops partway resumes next time. Deleting the folder by hand
is safe: the app offers the download again.

## Licence

Macalla is MIT. Model weights carry their own licences, recorded with their
obligations in [`MODELS.md`](MODELS.md). Models and model weights Macalla uses:

| Model | Licence |
|---|---|
| Apple SpeechTranscriber | Apple system component |
| Parakeet TDT 0.6B v3 | CC-BY-4.0, attribution required |
| Nemotron 3.5 ASR streaming 0.6B | OpenMDW-1.1 |
| Whisper small.en and medium.en | Apache-2.0, as the Hugging Face cards for these files and for OpenAI's originals declare (OpenAI's GitHub repository is MIT) |
| Whisper large-v3-turbo | MIT, as OpenAI's model card and the conversion's licence declare |
| Cohere Transcribe 2 and Cohere Transcribe 2 Nano | Apache-2.0 |
| Nemotron 3 Diarization, speaker separation | OpenMDW-1.1 |
| earshot 1.2.2, voice activity detection | MIT OR Apache-2.0 |

---

Ogham remembers. Macalla listens.
[ogham-mcp.dev](https://ogham-mcp.dev)
