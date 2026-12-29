// SPDX-License-Identifier: MIT
//
// Dev-only fixture data for the browser preview (see ./README.md). Every
// export is typed with `satisfies` against the interfaces in `../commands.ts`
// so a change to a payload's shape fails `tsc`, not a silent runtime
// mismatch. Nothing here is real: no real path, key, or person's name.
// Model names and sizes are shaped like the real catalogue
// (crates/macalla-engines/src/models.rs) but the licence wording and blurbs
// are written fresh for this fixture, not copied from it.

import type {
  BatchView,
  CleanupChoiceView,
  CleanupOptionView,
  DictionaryInfo,
  DictionaryWords,
  HistoryItem,
  LibraryMeeting,
  LibraryOwnerChoice,
  LibrarySpeaker,
  LibraryWords,
  LiveWords,
  MeetingAnswer,
  LibraryAnswer,
  MeetingDestinations,
  MeetingView,
  MicrophoneView,
  ModelsOverview,
  ModelView,
  OnboardingModelsView,
  SeparationVerdictView,
  PoolProviderView,
  ProviderKeysView,
  RetentionView,
  UnloadView,
  CleanTranscriptView,
  RunningLive,
  RunningSummary,
  ServerModelsView,
  ShortcutView,
  StepSummary,
  TermView,
  TranslationOptions,
  TranslationSaid,
  TranslationView,
  TranslationWords,
  TranscriptionOptionView,
} from "../commands";

const FIXTURE_MODELS_DIR = "~/Library/Application Support/dev.macalla.desktop/models";
const FIXTURE_DICTIONARY_PATH =
  "~/Library/Application Support/dev.macalla.desktop/dictionary.json";

/** The onboarding checklist: everything granted, so the settings page shows
 * "You're all set" and the Try It box instead of a checklist mid-way through.
 * The flags are macOS's own answer (`commands.rs`'s `summary_of`). */
export const FIXTURE_SETUP_STEPS = [
  {
    id: "microphone",
    title: "Microphone",
    detail: "To hear you.",
    state: "done",
    action: null,
    permission: true,
    ask: true,
    settings: true,
  },
  {
    id: "input-monitoring",
    title: "Input Monitoring",
    detail: "To notice when you hold the shortcut.",
    state: "done",
    action: null,
    permission: true,
    ask: false,
    settings: true,
  },
  {
    id: "accessibility",
    title: "Accessibility",
    detail: "To paste into other apps.",
    state: "done",
    action: null,
    permission: true,
    ask: true,
    settings: true,
  },
  {
    id: "secure-input",
    title: "Secure Keyboard Entry",
    detail: "Off, so your shortcut can see the keys.",
    state: "done",
    action: null,
    permission: false,
    ask: false,
    settings: false,
  },
  {
    id: "engine",
    title: "Engine",
    detail: "Apple Speech is built in and ready.",
    state: "done",
    action: null,
    permission: false,
    ask: false,
    settings: false,
  },
] satisfies StepSummary[];

/** macOS mid-way through: the microphone never asked, Input Monitoring
 * refused, Accessibility granted. The copy is `macalla-platform`'s
 * `onboarding.rs`, with its pane names filled in. */
export const FIXTURE_SETUP_STEPS_MACOS_PENDING = [
  {
    id: "microphone",
    title: "Microphone",
    detail: "To hear you.",
    state: "required",
    action: "Press Ask and allow it. Macalla only listens while you hold the shortcut.",
    permission: true,
    ask: true,
    settings: true,
  },
  {
    id: "input-monitoring",
    title: "Input Monitoring",
    detail: "To notice when you hold the shortcut.",
    state: "required",
    action:
      "Turn it on in System Settings > Privacy & Security > Input Monitoring. macOS will not ask again on its own.",
    permission: true,
    ask: false,
    settings: true,
  },
  {
    id: "accessibility",
    title: "Accessibility",
    detail: "To paste into other apps.",
    state: "done",
    action: null,
    permission: true,
    ask: true,
    settings: true,
  },
  {
    id: "secure-input",
    title: "Secure Keyboard Entry",
    detail: "Off, so your shortcut can see the keys.",
    state: "done",
    action: null,
    permission: false,
    ask: false,
    settings: false,
  },
  {
    id: "engine",
    title: "Engine",
    detail: "Apple Speech is built in and ready.",
    state: "done",
    action: null,
    permission: false,
    ask: false,
    settings: false,
  },
] satisfies StepSummary[];

/** Windows or Linux on a first run: no permission steps at all
 * (`Permission::required_on`), and Parakeet, the default engine there, not
 * downloaded yet (`commands.rs`'s `engine_step`). */
export const FIXTURE_SETUP_STEPS_ELSEWHERE_PENDING = [
  {
    id: "engine",
    title: "Engine",
    detail: "Parakeet turns your voice into text.",
    state: "required",
    action: "Download Parakeet TDT 0.6B v3 (739 MB) to start dictating.",
    permission: false,
    ask: false,
    settings: false,
  },
] satisfies StepSummary[];

/** Windows or Linux once Parakeet is downloaded: the engine alone, done. */
export const FIXTURE_SETUP_STEPS_ELSEWHERE_DONE = [
  {
    id: "engine",
    title: "Engine",
    detail: "Parakeet is ready.",
    state: "done",
    action: null,
    permission: false,
    ask: false,
    settings: false,
  },
] satisfies StepSummary[];

/** "Right Option" is the default hold-to-talk key on macOS. */
export const FIXTURE_SHORTCUT = "Right Option";

/** The Shortcut card, as `shortcut_view` returns it for the default. */
export const FIXTURE_SHORTCUT_VIEW: ShortcutView = {
  heading: "Shortcut",
  about: "Hold Right Option to dictate.",
  rows: [
    "Right Option",
    "Left Option",
    "Right Cmd",
    "Right Ctrl",
    "Right Shift",
    "Fn",
  ].map((label) => ({
    label,
    value: label,
    note:
      label === "Fn"
        ? "macOS may also use Fn (Globe) for its own dictation or the emoji picker. You can change that in System Settings, under Keyboard."
        : null,
  })),
  chosen: "Right Option",
  record_option: "Record a key…",
  press_the_keys: "Press a key…",
  cancel: "Cancel",
};

export const FIXTURE_DICTIONARY_INFO = {
  path: FIXTURE_DICTIONARY_PATH,
  terms: 10,
} satisfies DictionaryInfo;

/** The dictionary's own catalogue words, as `dictionary_words.rs` has them:
 * copied here for the preview only, which has no Rust to ask. */
export const FIXTURE_DICTIONARY_WORDS = {
  add_to_dictionary: "Add to dictionary",
  added: "Added {written} to the dictionary.",
  updated: "Updated {written} in the dictionary.",
} satisfies DictionaryWords;

/** Ten invented terms for the Dictionary page: a mix of tech and medical
 * words, each with the spoken forms that trip an engine up. The last has no
 * spoken forms, to exercise the "Heard as itself, near enough" line. */
export const FIXTURE_DICTIONARY_TERMS = [
  { written: "PostgreSQL", spoken: ["postgres", "post gres queue el"] },
  { written: "Kubernetes", spoken: ["koo-ber-net-eez", "k eight s"] },
  { written: "GraphQL", spoken: ["graphical", "graph queue el"] },
  { written: "OAuth", spoken: ["oh auth", "o auth"] },
  { written: "webhook", spoken: ["web hook"] },
  { written: "Nginx", spoken: ["engine x", "en jinx"] },
  { written: "tachycardia", spoken: ["tacky cardia"] },
  { written: "amoxicillin", spoken: ["a moxy silin"] },
  { written: "ibuprofen", spoken: ["eye buprofen"] },
  { written: "arrhythmia", spoken: [] },
] satisfies TermView[];

export const FIXTURE_HISTORY_RETENTION = {
  current: "30d",
  choices: [
    { value: "off", label: "Not at all" },
    { value: "until-quit", label: "Until Macalla quits" },
    { value: "1d", label: "1 day" },
    { value: "7d", label: "7 days" },
    { value: "30d", label: "30 days" },
  ],
} satisfies RetentionView;

export const FIXTURE_UNLOAD = {
  current: "5",
  choices: [
    { value: "2", label: "2 minutes" },
    { value: "5", label: "5 minutes" },
    { value: "15", label: "15 minutes" },
    { value: "30", label: "30 minutes" },
    { value: "60", label: "1 hour" },
    { value: "indefinite", label: "Keep loaded" },
  ],
} satisfies UnloadView;

export const FIXTURE_CLEAN_TRANSCRIPT: CleanTranscriptView = {
  offered: true,
  on: false,
  label: "Let the model remove filler words",
  about:
    "This engine can leave out um, uh and repeated words as it writes. It can also change a word you said, so it is off until you turn it on.",
};

export const FIXTURE_INPUT_DEVICE = "MacBook Pro Microphone";

export const FIXTURE_LAUNCH_AT_LOGIN = {
  heading: "When you log in",
  about: "How Macalla starts.",
  label: "Open Macalla when you log in",
  on: false,
};

/** The meeting recordings card, off as a fresh install has it. */
export const FIXTURE_KEEP_AUDIO = {
  heading: "Meeting recordings",
  about: "Whether a live meeting's sound stays on this computer after its text is ready.",
  label: "Keep meeting recordings",
  on: false,
  off_note: "Turning this off deletes the recordings kept so far.",
};

// The card is Windows only in the app; the preview draws it to check it.
export const FIXTURE_GPU = {
  heading: "Graphics card",
  about: "Runs speech models on your graphics card, which can be faster for some models. Off by default, because some graphics drivers can make Macalla close.",
  label: "Use the graphics card",
  note: "Takes effect the next time Macalla starts. If Macalla then closes or stops responding, turn this off again.",
  on: false,
  applies: true,
  switched_back: "Macalla turned the graphics card off because it closed last time before a model had finished its first run there. You can turn it on again." as string | null,
};

export const FIXTURE_MARKDOWN_COPY = {
  heading: "Save meetings as Markdown",
  about: "Keeps a copy of each meeting as a Markdown file in a folder you choose.",
  on_label: "Save a Markdown copy of each meeting",
  on: false,
  folder: null as string | null,
  folder_line: "No folder chosen yet.",
  choose: "Choose folder…",
  use_suggested: "Use /Users/you/Documents/Macalla Meetings" as string | null,
  transcript_label: "Include the transcript",
  transcript: true,
  warning: "Documents often syncs to the cloud. A file saved in a synced folder leaves this computer." as
    | string
    | null,
  synced: null as string | null,
  failure: null as string | null,
};

export const FIXTURE_MICROPHONES = {
  names: ["MacBook Pro Microphone", "External USB Mic"],
  chosen: null,
  rows: [
    { value: "", label: "System default (MacBook Pro Microphone)" },
    { value: "MacBook Pro Microphone", label: "MacBook Pro Microphone" },
    { value: "External USB Mic", label: "External USB Mic" },
  ],
} satisfies MicrophoneView;

/** A handful of invented past dictations, newest first, spanning what the
 * History page's own rendering branches on: plain ones, ones Enhancement
 * visibly cleaned up (raw differs from text), and the newest, whose cloud
 * request failed, so it holds the text as the on-device engine heard it and
 * offers Send again. Only the held row, which is always the newest, can. */
export const FIXTURE_HISTORY: HistoryItem[] = [
  {
    id: 5,
    ts_ms: Date.UTC(2026, 8, 16, 9, 14, 0),
    text: "Send the invoice to the client before Friday.",
    raw: "Send the invoice to the client before Friday.",
    send_again: true,
  },
  {
    id: 4,
    ts_ms: Date.UTC(2026, 8, 16, 8, 2, 0),
    text: "Book a table for four at seven on Thursday.",
    raw: "book a table for four at seven on thursday",
    send_again: false,
  },
  {
    id: 3,
    ts_ms: Date.UTC(2026, 8, 15, 17, 42, 0),
    text: "Ship the release candidate on Tuesday, then check the changelog and message the team.",
    raw: "ship release candidate tuesday check changelog message team",
    send_again: false,
  },
  {
    id: 2,
    ts_ms: Date.UTC(2026, 8, 15, 13, 20, 0),
    text: "Draft the quarterly summary for the board and circulate it Monday.",
    raw: "Draft the quarterly summary for the board and circulate it Monday.",
    send_again: false,
  },
  {
    id: 1,
    ts_ms: Date.UTC(2026, 8, 15, 8, 3, 0),
    text: "Call Aoife back about the weekend plans.",
    raw: "call eefa back about the weekend plans",
    send_again: false,
  },
];

/** Every provider this build knows about. Only OpenAI has a saved key, so
 * the cloud rows under Transcription render for it and the rest collapse
 * into the "also transcribe" providers note. */
export const FIXTURE_PROVIDER_KEYS = {
  providers: [
    { id: "openai", name: "OpenAI", kinds: ["transcription", "text"], saved: true, error: null },
    { id: "anthropic", name: "Anthropic", kinds: ["text"], saved: false, error: null },
    { id: "gemini", name: "Gemini", kinds: ["transcription", "text"], saved: false, error: null },
    { id: "mistral", name: "Mistral", kinds: ["transcription", "text"], saved: false, error: null },
    { id: "ollama-cloud", name: "Ollama Cloud", kinds: ["text"], saved: false, error: null },
    {
      id: "openrouter",
      name: "OpenRouter",
      kinds: ["transcription", "text"],
      saved: false,
      error: null,
    },
    { id: "elevenlabs", name: "ElevenLabs", kinds: ["transcription"], saved: false, error: null },
    { id: "cohere", name: "Cohere", kinds: ["transcription"], saved: false, error: null },
  ],
  store_unavailable: null,
} satisfies ProviderKeysView;

const FIXTURE_TRANSCRIPTION_OPTIONS = [
  {
    source: "local",
    id: "apple-speech",
    name: "Apple Speech",
    group: "Apple",
    blurb: "Built into macOS. Nothing to download, and shows words as you speak.",
    status: "ready",
    detail: null,
    chosen: true,
    model: null,
    measured_words_wrong: [3, 2, 4],
    models: [],
  },
  {
    source: "local",
    id: "parakeet-tdt-v3",
    name: "Parakeet",
    group: "NVIDIA",
    blurb: "Strong with technical terms across two dozen European languages.",
    status: "ready",
    detail: null,
    chosen: false,
    model: "parakeet-tdt-0.6b-v3",
    measured_words_wrong: [4, 3, 5],
    models: [],
  },
  {
    source: "local",
    id: "nemotron-3.5-streaming",
    name: "Nemotron",
    group: "NVIDIA",
    blurb: "Streams text as you speak, about a second behind.",
    status: "needs-download",
    detail: "A 751 MB download.",
    chosen: false,
    model: "nemotron-3.5-asr-streaming-0.6b",
    measured_words_wrong: null,
    models: [],
  },
  {
    source: "provider",
    id: "openai",
    name: "OpenAI",
    group: "",
    blurb: "",
    status: "ready",
    detail: null,
    chosen: false,
    model: null,
    measured_words_wrong: [2, 1, 3],
    models: [],
  },
  {
    source: "provider",
    id: "gemini",
    name: "Gemini",
    group: "",
    blurb: "",
    status: "needs-key",
    detail: "Gemini needs a key.",
    chosen: false,
    model: null,
    measured_words_wrong: null,
    models: [],
  },
  {
    source: "provider",
    id: "mistral",
    name: "Mistral",
    group: "",
    blurb: "",
    status: "ready",
    detail: null,
    chosen: false,
    model: null,
    measured_words_wrong: [0, 4, 14],
    models: [
      { id: "voxtral-mini-transcribe-3", name: "Voxtral Mini Transcribe 3", measured_words_wrong: [0, 4, 14] },
      { id: "voxtral-small-transcribe-3", name: "Voxtral Small Transcribe 3", measured_words_wrong: [0, 2, 9] },
    ],
  },
  {
    source: "provider",
    id: "elevenlabs",
    name: "ElevenLabs",
    group: "",
    blurb: "",
    status: "needs-key",
    detail: "ElevenLabs needs a key.",
    chosen: false,
    model: null,
    measured_words_wrong: null,
    models: [],
  },
  {
    source: "provider",
    id: "cohere",
    name: "Cohere",
    group: "",
    blurb: "",
    status: "needs-key",
    detail: "Cohere needs a key.",
    chosen: false,
    model: null,
    measured_words_wrong: null,
    models: [],
  },
  {
    source: "provider",
    id: "openrouter",
    name: "OpenRouter",
    group: "",
    blurb: "",
    status: "needs-key",
    detail: "OpenRouter needs a key.",
    chosen: false,
    model: null,
    measured_words_wrong: null,
    models: [],
  },
] satisfies TranscriptionOptionView[];

const FIXTURE_CLEANUP_OPTIONS = [
  { kind: "off", id: "off", name: "Off", available: true, reason: null, key: null },
  {
    kind: "apple-intelligence",
    id: "apple-intelligence",
    name: "Apple Intelligence",
    available: true,
    reason: null,
    key: null,
  },
  {
    kind: "local-server",
    id: "server",
    name: "Ollama or another server",
    available: true,
    reason: null,
    key: null,
  },
  {
    kind: "provider",
    id: "openai",
    name: "OpenAI",
    available: true,
    reason: null,
    key: "saved",
  },
  {
    kind: "provider",
    id: "anthropic",
    name: "Anthropic",
    available: false,
    reason: "Anthropic needs a key.",
    key: "missing",
  },
  {
    kind: "provider",
    id: "ollama-cloud",
    name: "Ollama Cloud",
    available: false,
    reason: "Ollama Cloud needs a key.",
    key: "missing",
  },
] satisfies CleanupOptionView[];

const FIXTURE_POOL_PROVIDERS = [{ id: "openai", name: "OpenAI" }] satisfies PoolProviderView[];

const FIXTURE_CLEANUP_CHOSEN = { kind: "apple-intelligence" } satisfies CleanupChoiceView;

/** Everything the Models page (and the Engine card, from the same call) need
 * in one shot. Opened exactly as chosen: Apple Speech transcribes, Apple
 * Intelligence tidies, no fallback in play. */
export const FIXTURE_MODELS_OVERVIEW = {
  transcription: FIXTURE_TRANSCRIPTION_OPTIONS,
  cleanup: FIXTURE_CLEANUP_OPTIONS,
  keys: FIXTURE_PROVIDER_KEYS,
  cloud_transcription_compiled_in: true,
  preview_engine_id: "apple-speech",
  cleanup_chosen: FIXTURE_CLEANUP_CHOSEN,
  pool_providers: FIXTURE_POOL_PROVIDERS,
  in_use: {
    transcription: "Apple Speech",
    enhancement: "Apple Intelligence",
    enhancement_issue: null,
    transcription_reason: null,
    enhancement_reason: null,
  },
  speaker_separation: {
    model: "nemotron-3-diarization",
    name: "Nemotron 3 Diarization",
    heading: "Speaker separation",
    about: "Tells apart the voices on the other side of a call, up to eight, on this computer.",
    needed: "Needed to tell speakers apart in meetings.",
    size: "A 108 MB download.",
  },
  // A copy of `engine_words.rs`'s replaced-model line for an old file still
  // in use, before its replacement is downloaded.
  replaced: [
    {
      model: "whisper-medium",
      name: "Whisper Medium",
      replacement: "whisper-large-v3-turbo",
      action: "download",
      line: "Whisper Large v3 Turbo has taken the place of Whisper Medium, which stays in use until Whisper Large v3 Turbo is downloaded. The download is 886 MB.",
    },
  ],
  // Copies of `notes_words.rs`; the models are `NOTES_MODELS`'s data.
  notes_model: {
    models: [
      {
        name: "Gemma 4 E4B",
        tag: "hf.co/google/gemma-4-E4B-it-qat-q4_0-gguf:latest",
        listed_as: ["hf.co/google/gemma-4-E4B-it-qat-q4_0-gguf:latest"],
        detail: "A 6.15 GB download, Apache-2.0.",
        command: "ollama pull hf.co/google/gemma-4-E4B-it-qat-q4_0-gguf:latest",
        needs_more_memory_here: false,
      },
      {
        name: "Qwen 3.5 4B",
        tag: "hf.co/unsloth/Qwen3.5-4B-GGUF:Qwen3.5-4B-Q4_K_M.gguf",
        listed_as: [
          "hf.co/unsloth/Qwen3.5-4B-GGUF:Qwen3.5-4B-Q4_K_M.gguf",
          "hf.co/unsloth/Qwen3.5-4B-GGUF:Q4_K_M",
        ],
        detail: "A 3.41 GB download, Apache-2.0.",
        command: "ollama pull hf.co/unsloth/Qwen3.5-4B-GGUF:Qwen3.5-4B-Q4_K_M.gguf",
        needs_more_memory_here: false,
      },
      {
        name: "Gemma 4 E2B",
        tag: "hf.co/google/gemma-4-E2B-it-qat-q4_0-gguf:latest",
        listed_as: ["hf.co/google/gemma-4-E2B-it-qat-q4_0-gguf:latest"],
        detail: "A 4.34 GB download, Apache-2.0.",
        command: "ollama pull hf.co/google/gemma-4-E2B-it-qat-q4_0-gguf:latest",
        needs_more_memory_here: false,
      },
    ],
    chosen: null,
    chosen_line: null,
    address: "http://localhost:11434",
    remote: false,
    words: {
      heading: "Notes model",
      about:
        "Optional. A model on your own Ollama server writes meeting summaries instead of your Enhancement choice. Dictation is not changed.",
      needs_memory:
        "On this Mac this model needs 16 GB of memory or more. A server on another computer works.",
      how: "Macalla doesn't download these. Run a model's command in Terminal on the computer that runs Ollama, then check the server here.",
      address_label: "Server address",
      check: "Check",
      copy: "Copy",
      copied: "Copied",
      check_first: "Check the server to see which models are ready.",
      ready: "Ready",
      not_on_server: "Not on this server yet.",
      use_label: "Use for summaries",
      in_use: "In use",
      clear: "Use Enhancement instead",
      remote: "Meeting transcripts are sent to this server to be summarised.",
    },
  },
} satisfies ModelsOverview;

/** A person's own server, as the Models page's Check lists it: one notes
 * model pulled, and a cleanup model. */
export const FIXTURE_SERVER_MODELS = {
  models: [
    {
      id: "hf.co/unsloth/Qwen3.5-4B-GGUF:Q4_K_M",
      size_bytes: 3_410_000_000,
      parameter_size: "4.2B",
      quantization: "Q4_K_M",
      capabilities: ["completion"],
      measured: null,
    },
    {
      id: "granite4.1:3b",
      size_bytes: 2_100_000_000,
      parameter_size: "3.4B",
      quantization: "Q4_K_M",
      capabilities: ["completion"],
      measured: { right: 17, of: 20, machine: "M1 Mac mini, 16 GB" },
    },
  ],
  loopback: true,
} satisfies ServerModelsView;

/** Two local engines' models, one installed and in use as a spare, one
 * still to download, and the speaker separation model, not yet downloaded.
 * Sizes and ids are shaped like the real catalogue in
 * crates/macalla-engines/src/models.rs; the licence text here is fixture
 * wording, not a copy of that file's attribution strings. */
export const FIXTURE_MODELS_LIST = [
  {
    id: "parakeet-tdt-0.6b-v3",
    name: "Parakeet TDT 0.6B v3",
    megabytes: 739,
    licence: "CC-BY-4.0",
    attribution: "Derived from a third-party GGUF conversion of NVIDIA's Parakeet TDT checkpoint.",
    state: "installed",
    bytes: 739_508_576,
  },
  {
    id: "nemotron-3.5-asr-streaming-0.6b",
    name: "Nemotron 3.5 ASR Streaming 0.6B",
    megabytes: 751,
    licence: "NVIDIA Open Model License",
    attribution: "Derived from a third-party GGUF conversion of NVIDIA's Nemotron ASR checkpoint.",
    state: "absent",
    bytes: 0,
  },
  {
    id: "nemotron-3-diarization",
    name: "Nemotron 3 Diarization",
    megabytes: 108,
    licence: "OpenMDW-1.1",
    attribution: "Derived from a third-party GGUF conversion of NVIDIA's diarization checkpoint.",
    state: "absent",
    bytes: 0,
  },
] satisfies ModelView[];

export const FIXTURE_MODELS_DIR_PATH = FIXTURE_MODELS_DIR;

/** Where the Files page would send words: hearing by the local engine,
 * summarising by Apple Intelligence. Apple Intelligence cannot tidy a file,
 * so tidying is unavailable, with the app's own sentence for why. */
export const FIXTURE_MEETING_DESTINATIONS = {
  engine: "Apple Speech",
  tidy: "Apple Intelligence",
  tidy_choice: "apple-intelligence",
  tidy_unavailable:
    "Apple Intelligence can't tidy a file yet. To tidy one, choose a server or a cloud model on the Enhancement card.",
  summary: "Apple Intelligence",
  summary_choice: "apple-intelligence",
  summary_pace:
    "On M1 Macs, Apple Intelligence can take 15 to 35 seconds for most parts of a file, and over a minute for a few.",
  summary_choice_changed:
    "The choice that writes summaries changed after this page showed where the text would go, so nothing was sent. Check the page, then try again.",
  summary_needs_provider: "To summarise, choose an Enhancement provider on the Models page.",
} satisfies MeetingDestinations;

/** A short invented meeting, already heard and summarised (not tidied:
 * Apple Intelligence cannot tidy a file), so the
 * Files page shows its transcript and summary cards rather than the empty
 * drop prompt. Two invented speakers, no real names. */
export const FIXTURE_MEETING_CURRENT = {
  job: 1,
  revision: 0,
  name: "Team Sync - Q3 Planning.m4a",
  turns: [
    {
      speaker: "Speaker 1",
      label: "Speaker 1",
      start_ms: 0,
      end_ms: 4200,
      text: "Let's start with the roadmap for next quarter.",
      edit_label: "Edit what Speaker 1 said at 0:00",
      can_change_voice: false,
    },
    {
      speaker: "Speaker 2",
      label: "Speaker 2",
      start_ms: 4300,
      end_ms: 9100,
      text: "I think we should prioritise the dictionary sync work first.",
      edit_label: "Edit what Speaker 2 said at 0:04",
      can_change_voice: false,
    },
    {
      speaker: "Speaker 1",
      label: "Speaker 1",
      start_ms: 9200,
      end_ms: 15000,
      text: "Agreed. Can you own that and report back on Friday?",
      edit_label: "Edit what Speaker 1 said at 0:09",
      can_change_voice: false,
    },
  ],
  named_speakers: false,
  audio_ms: 15000,
  tidied: null,
  summary: [
    {
      start_ms: 0,
      end_ms: 15000,
      key_points: [
        {
          text: "Next quarter's roadmap should prioritise the dictionary sync work.",
          quote: "prioritise the dictionary sync work first",
          owner: null,
          turn: 1,
          said: "Speaker 2, 0:04",
          from_notes: false,
        },
      ],
      decisions: [
        {
          text: "Dictionary sync work is the top priority for next quarter.",
          quote: "Agreed.",
          owner: null,
          turn: 2,
          said: "Speaker 1, 0:09",
          from_notes: false,
        },
      ],
      action_items: [
        {
          text: "Report back on dictionary sync progress on Friday.",
          quote: "report back on Friday",
          owner: "Speaker 2",
          turn: 2,
          said: "Speaker 1, 0:09",
          from_notes: false,
        },
      ],
      dropped: 0,
      notes_shortened: false,
      error: null,
    },
  ],
  summary_by: "Apple Intelligence",
  summary_out_of_date: false,
  summary_notes_changed: false,
  ended_early: null,
  held: null,
  library_id: 4,
  cut_short: false,
  voices_lost: null,
} satisfies MeetingView;

/** No summary is running when the Files page opens in the preview. */
export const FIXTURE_MEETING_RUNNING_SUMMARY = null satisfies RunningSummary | null;

/** No live meeting is recording when the Files page opens in the preview. */
export const FIXTURE_MEETING_RUNNING_LIVE = null satisfies RunningLive | null;

/** The live meeting card's words, as `meeting_words.rs` has them: copied
 * here for the preview only, which has no Rust to ask. */
export const FIXTURE_MEETING_LIVE_WORDS = {
  heading: "Live meeting",
  about:
    "Turn a call, or a meeting in the room, into text while it happens. The sound stays on this computer only until the meeting's text is ready, and is then deleted.",
  start: "Start a live meeting",
  stop: "Stop and keep",
  discard: "Discard",
  starting: "Starting…",
  stopping: "Stopping…",
  summary_quotes:
    "Each point quotes what was really said, and who said it and when. Whether the quote backs the point is yours to judge.",
  key_points: "Key points",
  decisions: "Decisions",
  action_items: "Action items",
  save_transcripts_as: "Save transcripts as",
  save: "Save",
  summary_gone_unless_markdown:
    "The transcript and its summary are gone when you quit. Saving as Markdown keeps both; the other formats leave the summary out.",
  srt_leaves_out_notes: "SRT has no place for your notes, so they are left out of this format.",
  summary_out_of_date:
    "This summary was written before the transcript was corrected, so some quotes may no longer match it. Summarise again to bring it up to date.",
  summary_notes_changed:
    "This summary does not include your latest notes. Summarise again to bring it up to date.",
  notes_shortened: "Your notes were shortened to fit the summary.",
  transcript: {
    find: "Find in the transcript",
    count: "{current} of {total}",
    none: "No matches",
    previous: "Previous",
    next: "Next",
    edit: "Edit",
    field: "The turn's words",
    save: "Save",
    cancel: "Cancel",
    correction_offer: 'Macalla heard "{heard}". Add "{written}" to the dictionary so every engine writes it that way?',
    add_to_dictionary: "Add to dictionary",
    added: "Added {written} to the dictionary.",
    updated: "Updated {written} in the dictionary.",
  },
  batch_heading: "Several files",
  batch_about:
    "Each file is heard in turn on the same speech engine, and its transcript is saved to your Downloads folder as soon as it is done. Tidying and summaries work on one file at a time.",
  batch_stop: "Stop",
  batch_clear: "Clear list",
  formats: [
    { extension: "txt", label: "Text (.txt)" },
    { extension: "vtt", label: "WebVTT subtitles (.vtt)" },
    { extension: "srt", label: "SRT subtitles (.srt)" },
    { extension: "md", label: "Markdown (.md)" },
  ],
  cut_short: "This meeting was cut short: Macalla closed before it ended, so its last part may be missing.",
} satisfies LiveWords;

/** Why `meeting_edit_turn` refuses a correction, as `meeting_words.rs` has
 * them (`EDIT_EMPTY`, `EDIT_STALE`, `EDIT_NO_SUCH_TURN`): copied here for the
 * preview's stand-in for the command. */
export const FIXTURE_EDIT_REFUSALS = {
  empty: "A turn cannot be left empty. Type what was said, or press Cancel.",
  stale: "That transcript is no longer on the Files page, so the correction was not saved.",
  noSuchTurn: "That turn is not in the transcript, so the correction was not saved.",
};

/** A batch part-way through, worded as `meeting_words.rs` words it: two
 * files saved, one that would not read, one being heard, two waiting. Paths
 * and names invented. */
export const FIXTURE_MEETING_BATCH = {
  job: 2,
  running: true,
  stopping: false,
  summary: "3 of 6 files finished.",
  rows: [
    {
      name: "Standup Monday.m4a",
      state: "done",
      status: "Saved to ~/Downloads/Standup Monday transcript 2026-09-25.txt.",
      done: 0,
      of: 0,
      saved: "~/Downloads/Standup Monday transcript 2026-09-25.txt",
    },
    {
      name: "Design review.vtt",
      state: "done",
      status: "Saved to ~/Downloads/Design review transcript 2026-09-25.txt.",
      done: 0,
      of: 0,
      saved: "~/Downloads/Design review transcript 2026-09-25.txt",
    },
    {
      name: "Voice memo 14.m4a",
      state: "failed",
      status: "This recording could not be read as audio.",
      done: 0,
      of: 0,
      saved: null,
    },
    {
      name: "Customer call.mp4",
      state: "hearing",
      status: "12:40 of 31:05 heard",
      done: 760000,
      of: 1865000,
      saved: null,
    },
    {
      name: "Retro.m4a",
      state: "waiting",
      status: "Waiting",
      done: 0,
      of: 0,
      saved: null,
    },
    {
      name: "Planning.wav",
      state: "waiting",
      status: "Waiting",
      done: 0,
      of: 0,
      saved: null,
    },
  ],
} satisfies BatchView;

/** The translation card's words, as `translate_words.rs` has them: copied
 * here for the preview only, which has no Rust to ask. */
export const FIXTURE_TRANSLATION_WORDS = {
  heading: "Translation",
  about:
    "Make a copy of this transcript in another language, translated on this computer. The original stays as it is.",
  into: "Translate into",
  translate: "Translate",
  stop: "Stop",
  progress: "Translating turn {current} of {total}…",
  stopping: "Stopping after this turn…",
  made: "Translated from {source} into {target}.",
  out_of_date:
    "The transcript was corrected after this was translated, so the two may not match.",
  save: "Save translation",
  saved: "Saved to {path}.",
  copy: "Copy translation",
  copied: "Copied.",
} satisfies TranslationWords;

/** A few of the languages Apple's translator lists, as codes. */
export const FIXTURE_TRANSLATION_OPTIONS = {
  source: "en-US",
  languages: ["en-US", "en-GB", "de", "fr", "es", "it", "ja", "nl", "pt-BR", "pl"],
  preferred: ["de", "fr"],
  unavailable: null,
  words: FIXTURE_TRANSLATION_WORDS,
} satisfies TranslationOptions;

/** No translator at all, as a Mac says it: older than macOS 26, or a build
 * without it. Windows and Linux say "Translation isn't available on this
 * platform yet." instead. */
export const FIXTURE_TRANSLATION_OPTIONS_UNAVAILABLE = {
  source: "en-US",
  languages: [],
  preferred: [],
  unavailable: {
    text: "Translating isn't available here. It needs macOS 26 or later.",
    source: "",
    target: "",
  },
  words: FIXTURE_TRANSLATION_WORDS,
} satisfies TranslationOptions;

/** The chosen pair can be translated but is not on this Mac yet. */
export const FIXTURE_TRANSLATION_NOT_INSTALLED = {
  text: "{target} isn't on this Mac yet for translating from {source}. Add it in System Settings > General > Language & Region > Translation Languages, then try again.",
  source: "en-US",
  target: "de",
} satisfies TranslationSaid;

/** The chosen pair cannot be translated at all. */
export const FIXTURE_TRANSLATION_UNSUPPORTED = {
  text: "This Mac can't translate from {source} into {target}.",
  source: "en-US",
  target: "ga",
} satisfies TranslationSaid;

/** The fixture meeting translated into German, turn by turn. Invented
 * German, written for the preview. */
export const FIXTURE_TRANSLATION_COPY = {
  job: 1,
  source: "en-US",
  target: "de",
  out_of_date: false,
  meeting: {
    ...FIXTURE_MEETING_CURRENT,
    name: "Team Sync - Q3 Planning (de).m4a",
    turns: [
      { ...FIXTURE_MEETING_CURRENT.turns[0], text: "Beginnen wir mit der Roadmap für das nächste Quartal." },
      {
        ...FIXTURE_MEETING_CURRENT.turns[1],
        text: "Ich finde, wir sollten zuerst die Synchronisierung des Wörterbuchs angehen.",
      },
      {
        ...FIXTURE_MEETING_CURRENT.turns[2],
        text: "Einverstanden. Kannst du das übernehmen und am Freitag berichten?",
      },
    ],
    summary: null,
    summary_by: null,
  },
} satisfies TranslationView;

/** What a refused owner change says, as `OWNER_NOT_CHANGED` in
 * `meetings_words.rs` has it: copied here for the preview only. */
export const FIXTURE_OWNER_NOT_CHANGED =
  "The owner was not changed. Open the meeting again and try once more.";

/** The Meetings page's words, as `meetings_words.rs` has them: copied here
 * for the preview only, which has no Rust to ask. */
export const FIXTURE_LIBRARY_WORDS = {
  you: "You",
  others: "Others",
  start: "Start meeting",
  recording: "Recording",
  today: "Today",
  yesterday: "Yesterday",
  empty:
    "No meetings yet. Press Start meeting, or open a recording on the Files page, and it will be kept here.",
  search_field: "Search meetings",
  search_hint:
    'Words, "a phrase", speaker:name, with:name, folder:name, before:2026-12-31, after:2026-12-01, longer:30 or shorter:30 (minutes)',
  search_none: "No meetings match.",
  folder_add: "Add to a folder",
  folder_field: "Folder",
  folder_none: "No folder",
  folder_new: "New folder…",
  folder_name_field: "New folder name",
  folder_save: "Move",
  folder_cancel: "Cancel",
  folder_lede: "Meetings in this folder, newest first.",
  minutes: "{count} min",
  loading: "Loading…",
  gone: "This meeting is no longer here.",
  back: "Back to meetings",
  title_field: "Title",
  tab_transcript: "Transcript",
  tab_notes: "My notes",
  tab_summary: "Summary",
  tab_ask: "Ask",
  ask_lede:
    "Ask about what was said. Every point in the answer quotes the transcript, and your notes are not sent.",
  ask_field: "Your question",
  ask_max_chars: "300",
  ask_with: "Ask with {provider}",
  ask_needs_provider: "To ask a question, choose an Enhancement provider on the Models page.",
  ask_suggest_decided: "What was decided?",
  ask_suggest_agreed: "What did I agree to do?",
  ask_suggest_open: "What is still open?",
  ask_suggest_dates: "What dates or deadlines came up?",
  asking: "Asking…",
  ask_quotes:
    "Each point quotes what was really said, and who said it and when. Whether it answers your question is yours to judge.",
  asking_part: "Asking with {provider}, part {part} of {of}",
  ask_library_heading: "Ask your meetings",
  ask_library_lede:
    "Ask about what was said in any meeting. The lines that hold your question's words are sent, from up to {count} meetings, and every point quotes one of them. Your notes are not sent.",
  ask_folder_lede:
    "Ask about what was said in the meetings in {folder}. The lines that hold your question's words are sent, from up to {count} meetings, and every point quotes one of them. Your notes are not sent.",
  ask_max_meetings: "5",
  ask_library_point_source: "{meeting} · “{quote}” · {said}",
  asking_meeting: "Asking with {provider}, meeting {meeting} of {of}",
  ask_next: "Asked next: {question}",
  ask_read_one: "Read {meeting}",
  no_transcript: "Nothing was heard in this meeting.",
  notes_field: "My notes",
  no_summary: "This meeting has no summary.",
  summarise: "Summarise",
  summarise_with: "Summarise with {provider}",
  summarising: "Summarising…",
  summarising_part: "Summarising with {provider}, part {part} of {of}",
  summary_stop: "Stop",
  follow_up: "Follow-up",
  follow_up_lede:
    "A draft message made from the decisions and actions you kept. Copy it, then change it before you send it.",
  follow_up_none:
    "There is nothing to put in a follow-up: this summary kept no decisions or actions.",
  follow_up_field: "Follow-up draft",
  none: "None.",
  summary_notes_changed:
    "This summary does not include your latest notes. Summarise again to bring it up to date.",
  notes_shortened: "Your notes were shortened to fit the summary.",
  summary_quotes:
    "Each point quotes what was really said, and who said it and when. Whether the quote backs the point is yours to judge.",
  key_points: "Key points",
  decisions: "Decisions",
  action_items: "Action items",
  copy: "Copy",
  copied: "Copied.",
  delete: "Move to Trash",
  delete_ask: "Move this meeting to the Trash? You can restore it for {days} days.",
  delete_confirm: "Move to Trash",
  delete_keep: "Keep it",
  trash_days: "30",
  trash: "Trash",
  trash_lede: "Deleted meetings stay here for {days} days, then are erased for good.",
  trash_empty: "The Trash is empty.",
  trash_left_one: "Deleted for good in 1 day",
  trash_left_many: "Deleted for good in {days} days",
  trash_left_none: "Deleted for good today",
  trash_restore: "Restore",
  trash_delete_now: "Delete now",
  trash_delete_ask: "Erase this meeting for good? This cannot be undone.",
  trash_delete_confirm: "Erase for good",
  trash_empty_button: "Empty Trash",
  trash_empty_ask: "Erase everything in the Trash for good? This cannot be undone.",
  trash_empty_confirm: "Empty Trash",
  finish: "Finish",
  discard: "Discard",
  starting: "Starting…",
  stopping: "Stopping…",
  speaker_edit: "Rename this speaker",
  speaker_name_field: "Speaker name",
  speaker_rename: "Rename",
  speaker_cancel: "Cancel",
  speakers_hint:
    "Click a name to rename it. It changes everywhere in this meeting. Give two speakers the same name and they become one.",
  speaker_editing_hint: "Give two speakers the same name and they merge into one.",
  line_speaker: "Change speaker",
  line_speaker_field: "Who spoke this line",
  new_speaker: "New speaker",
  owner_field: "Who will do this",
  owner_none: "No owner",
  import_heading: "Import a transcript",
  import_lede:
    "Bring in a transcript you exported from another app. It is kept here as a meeting with no recording.",
  import_button: "Import from Otter…",
  import_summary_with: "Its summary is written by {provider} as soon as it is in.",
  import_no_summary: "It is not summarised, because no summary provider is chosen.",
  cut_short_mark: "Cut short",
  voices_lost_mark: "Voices not told apart",
  cut_short: "This meeting was cut short: Macalla closed before it ended, so its last part may be missing.",
} satisfies LibraryWords;

/** The Meetings page's offer of the speaker labels model, as `library.rs`
 * words it: the size is the catalogue's (108 MB in the models list below). */
export const FIXTURE_SEPARATION_OFFER = {
  model: "nemotron-3-diarization",
  text: "Speaker labels need a 108 MB download.",
  download: "Download",
};

/** A time on a day `daysAgo` days back, in the browser's own zone. */
function libraryTime(daysAgo: number, hour: number, minute: number): number {
  const d = new Date();
  d.setDate(d.getDate() - daysAgo);
  d.setHours(hour, minute, 0, 0);
  return d.getTime();
}

function libraryTurn(speaker: string, start_ms: number, text: string) {
  const at = `${Math.floor(start_ms / 60000)}:${String(Math.floor(start_ms / 1000) % 60).padStart(2, "0")}`;
  return {
    speaker,
    label: speaker,
    start_ms,
    end_ms: start_ms + 8000,
    text,
    edit_label: `Edit what ${speaker} said at ${at}`,
    can_change_voice: false,
  };
}

/** A turn of Others' in a meeting with voices: `voice` is its number, or
 * `null` for a line left as Others. The mock rewrites its label and the
 * meeting's speakers whenever a voice or a name changes. */
export function othersTurn(start_ms: number, text: string) {
  return { ...libraryTurn("Others", start_ms, text), can_change_voice: true };
}

const noVoices = { voices: [] as (number | null)[], speakers: [] as LibrarySpeaker[] };

/** Filled by the mock from each meeting's lines, as the app does. */
const noOwners = { owner_choices: [] as LibraryOwnerChoice[] };

/** Two meetings in the preview's Trash, as the app's `library_trash` gives them. */
export const FIXTURE_TRASH = [
  {
    id: 101,
    started_ms: libraryTime(3, 10, 0),
    title: "Vendor call",
    days_left: 27,
  },
  {
    id: 102,
    started_ms: libraryTime(9, 15, 30),
    title: "Budget review",
    days_left: 1,
  },
];

/** A few meetings across days, invented, for the Meetings page. The one
 * with id 4 is the Files page's meeting (`FIXTURE_MEETING_CURRENT`), kept
 * without its summary, so Summarise can be tried. */
export const FIXTURE_LIBRARY = [
  {
    // Any text: the preview checks no mark.
    mark: "preview",
    // Shown cut short, so the preview carries the chip and the sentence.
    cut_short: true,
    imported: null,
    voices_lost: null,
    id: 1,
    started_ms: libraryTime(0, 14, 5),
    ended_ms: libraryTime(0, 14, 11),
    title: "Parser release and install guide",
    live: true,
    folder: "Releases" as string | null,
    people: ["You", "Aoife Byrne", "Brian Walsh"],
    turns: [
      libraryTurn("Aoife Byrne", 1000, "Thanks for joining. We have three things today: the parser release, the new install guide, and who looks after the support queue while Cian is away."),
      libraryTurn("You", 14000, "Before we start on the release, the test run finished last night. Every parser test passes now, including the three that kept failing on long files."),
      libraryTurn("Brian Walsh", 45000, "I found the cause, it is the way we quote the path before we hand it to the decoder, but the fix touches the installer too."),
      libraryTurn("Aoife Byrne", 64000, "Then the Windows build is not part of this release. We will ship macOS and Linux on the twentieth of October."),
      libraryTurn("Brian Walsh", 80000, "That works for me. I will write the release notes by Friday and send them to the whole team."),
    ],
    ...noVoices,
    notes: "Release notes: say Windows is later in the first paragraph.",
    summary_out_of_date: false,
    ...noOwners,
    summary: [
      {
        start_ms: 0,
        end_ms: 360000,
        key_points: [
          {
            text: "Every parser test passes now, including the three that failed on long files.",
            quote: "Every parser test passes now",
            owner: null,
            turn: 1,
            said: "You, 0:14",
            from_notes: false,
          },
          {
            text: "The release notes should say in the first paragraph that Windows comes later.",
            quote: "say Windows is later in the first paragraph",
            owner: null,
            turn: 0,
            said: "From your notes",
            from_notes: true,
          },
        ],
        decisions: [
          {
            text: "Windows is not part of this release. macOS and Linux ship on the twentieth of October.",
            quote: "the Windows build is not part of this release",
            owner: null,
            turn: 3,
            said: "Aoife Byrne, 1:04",
            from_notes: false,
          },
        ],
        action_items: [
          {
            text: "Write the release notes and send them to the team.",
            quote: "I will write the release notes by Friday",
            owner: "Brian Walsh",
            turn: 4,
            said: "Brian Walsh, 1:20",
            from_notes: false,
          },
        ],
        dropped: 0,
        notes_shortened: false,
        error: null,
      },
    ],
  },
  {
    mark: "preview",
    cut_short: false,
    imported: null,
    // Shown with its speaker labels lost, so the preview carries the list's
    // chip and the page's sentence.
    voices_lost:
      "Macalla could not tell the voices apart in this meeting, because this computer could not keep up. Everyone on the call shows as Others.",
    id: 2,
    started_ms: libraryTime(0, 9, 30),
    ended_ms: libraryTime(0, 9, 52),
    title: "Support rota while Cian is away",
    live: true,
    folder: "support" as string | null,
    people: ["Aoife Byrne", "Brian Walsh"],
    turns: [
      libraryTurn("Aoife Byrne", 2000, "I can take the queue in the mornings."),
      libraryTurn("Brian Walsh", 9000, "I will cover the afternoons from Thursday."),
    ],
    ...noVoices,
    notes: "",
    summary_out_of_date: false,
    ...noOwners,
    summary: null,
  },
  {
    mark: "preview",
    cut_short: false,
    imported: null,
    voices_lost: null,
    id: 3,
    started_ms: libraryTime(1, 16, 40),
    ended_ms: libraryTime(1, 17, 11),
    title: "Live meeting",
    live: true,
    folder: null,
    people: ["You", "Others"],
    turns: [
      libraryTurn("Others", 3000, "Do we keep the old parser around for a while?"),
      libraryTurn("You", 12000, "Yes, one month behind a setting and then we remove it."),
    ],
    ...noVoices,
    notes: "",
    summary_out_of_date: false,
    ...noOwners,
    summary: null,
  },
  {
    mark: "preview",
    cut_short: false,
    imported: null,
    voices_lost: null,
    id: 4,
    started_ms: libraryTime(3, 11, 0),
    ended_ms: libraryTime(3, 11, 14),
    title: "Team Sync - Q3 Planning.m4a",
    live: false,
    folder: null,
    people: ["Speaker 1", "Speaker 2"],
    turns: FIXTURE_MEETING_CURRENT.turns,
    ...noVoices,
    notes: "",
    summary_out_of_date: false,
    ...noOwners,
    summary: null,
  },
  {
    mark: "preview",
    cut_short: false,
    imported: null,
    voices_lost: null,
    id: 5,
    started_ms: libraryTime(40, 10, 0),
    ended_ms: libraryTime(40, 10, 45),
    title: "Docs review",
    live: true,
    folder: null,
    people: ["Aoife Byrne", "Brian Walsh"],
    turns: [libraryTurn("Aoife Byrne", 1000, "The screenshot shows a tab that was taken out in September.")],
    ...noVoices,
    notes: "",
    summary_out_of_date: false,
    ...noOwners,
    summary: null,
  },
  {
    mark: "preview",
    cut_short: false,
    imported: null,
    voices_lost: null,
    id: 6,
    started_ms: libraryTime(0, 11, 20),
    ended_ms: libraryTime(0, 11, 38),
    title: "Install guide walk-through",
    live: true,
    folder: null,
    people: ["You", "Speaker 1", "Speaker 2", "Others"],
    turns: [
      libraryTurn("You", 2000, "Thanks both for coming. I would like to hear where the install guide loses you."),
      othersTurn(9000, "The second step. It says to run the installer, but not which one."),
      othersTurn(21000, "Same for me, and the screenshot shows a button that is not there any more."),
      othersTurn(34000, "I can send you a list of every place the guide mentions it."),
      othersTurn(47000, "Mm, yes, sorry, that would help."),
    ],
    voices: [null, 1, 2, 1, null] as (number | null)[],
    speakers: [] as LibrarySpeaker[],
    notes: "",
    summary_out_of_date: false,
    ...noOwners,
    summary: null,
  },
  {
    mark: "preview",
    cut_short: false,
    // Imported from an Otter export, so the preview carries the page's line.
    imported: "Imported from Otter. There is no recording.",
    voices_lost: null,
    id: 7,
    started_ms: libraryTime(5, 15, 0),
    ended_ms: libraryTime(5, 15, 20),
    title: "Parser release",
    live: false,
    folder: null,
    people: ["Aoife Byrne", "Brian Walsh"],
    turns: [
      libraryTurn("Aoife Byrne", 0, "Today we need to agree the release date for the parser."),
      libraryTurn("Brian Walsh", 7000, "The parser passes every test now."),
    ],
    ...noVoices,
    notes: "",
    summary_out_of_date: false,
    ...noOwners,
    summary: null,
  },
] satisfies LibraryMeeting[];

/** The checklist's two model steps on a Mac, before anything is chosen: Apple
 * Speech proposed, and the Meetings step not skipped. The wording is
 * `onboarding_words.rs`'s, copied for the preview. */
export const FIXTURE_ONBOARDING_MODELS = {
  speech: {
    heading: "Speech model",
    question: "Which speech model do you want to use? You can change it later.",
    proposed: "apple-speech",
    proposal: "Use Apple Speech? It is ready now, with nothing to download.",
    use_proposed: "Use Apple Speech",
    choose_another: "Choose another model",
    use_label: "Use",
    download_label: "Download",
    decided: false,
    pending: null,
    pending_line: null,
  },
  meetings: {
    model: "nemotron-3-diarization",
    heading: "Meetings",
    about:
      "Macalla needs this model to tell speakers apart in meetings. It downloads in the background while you carry on.",
    size: "A 108 MB download.",
    skipped: false,
    skip: "Skip",
    skipped_line: "Skipped. You can download it later on the Models page.",
    download_label: "Download",
    retry_label: "Retry",
  },
} satisfies OnboardingModelsView;

/** The speed check's verdicts, as `onboarding.rs`'s `verdict_view` words them. */
export const FIXTURE_VERDICT_FITS = {
  live: "fits",
  line: "Ready. Speakers will be labelled live on this computer.",
} satisfies SeparationVerdictView;

export const FIXTURE_VERDICT_TOO_SLOW = {
  live: "too-slow",
  line: "Ready, but this computer is too slow to label speakers live, so the other side of a call shows as Others. Recordings are still separated.",
} satisfies SeparationVerdictView;

/**
 * Answers to a question about library meeting 1, shaped as `meeting-answer`
 * carries them, with the Rust catalogue's sentences copied
 * (`meetings_words.rs`). Which one a question gets is `askAnswer`'s rule.
 */
const ASK_BASE = {
  job: 9,
  question: "What was decided?",
  library_id: 1,
  message: null,
  partial: null,
  cut: null,
} satisfies Partial<MeetingAnswer>;

export const FIXTURE_ASK_ANSWERED: MeetingAnswer = {
  ...ASK_BASE,
  verdict: "answered",
  points: [
    {
      text: "Windows is not part of this release.",
      quote: "the Windows build is not part of this release",
      owner: null,
      turn: 3,
      said: "Aoife Byrne, 1:04",
      from_notes: false,
    },
    {
      text: "Brian will write the release notes and send them to the team by Friday.",
      quote: "I will write the release notes by Friday and send them to the whole team",
      owner: null,
      turn: 4,
      said: "Brian Walsh, 1:20",
      from_notes: false,
    },
  ],
};

export const FIXTURE_ASK_PARTIAL: MeetingAnswer = {
  ...ASK_BASE,
  verdict: "answered",
  points: [
    {
      text: "macOS and Linux ship on the twentieth of October.",
      quote: "We will ship macOS and Linux on the twentieth of October",
      owner: null,
      turn: 3,
      said: "Aoife Byrne, 1:04",
      from_notes: false,
    },
  ],
  partial: "Some parts of this meeting could not be asked, so there may be more.",
};

export const FIXTURE_ASK_NOT_ANSWERED: MeetingAnswer = {
  ...ASK_BASE,
  verdict: "not_answered",
  points: [],
  message: "This meeting doesn't seem to answer that.",
};

export const FIXTURE_ASK_NOT_KNOWN: MeetingAnswer = {
  ...ASK_BASE,
  verdict: "not_known",
  points: [],
  message: "Some parts of this meeting could not be asked, so it may still answer that.",
};

/** An answer across meetings that quotes two of the preview's meetings. */
export const FIXTURE_LIBRARY_ANSWERED: LibraryAnswer = {
  job: 20,
  question: "What was decided?",
  verdict: "answered",
  points: [
    {
      library_id: 1,
      meeting: "Release planning",
      text: "Windows is not part of this release.",
      quote: "the Windows build is not part of this release",
      turn: 3,
      said: "Aoife Byrne, 1:04",
    },
    {
      library_id: 2,
      meeting: "Weekly sync",
      text: "Brian will write the release notes by Friday.",
      quote: "I will write the release notes by Friday and send them to the whole team",
      turn: 4,
      said: "Brian Walsh, 1:20",
    },
  ],
  message: null,
  partial: null,
  cut: null,
  read: "Read these meetings:",
  read_meetings: [
    { library_id: 1, title: "Release planning" },
    { library_id: 2, title: "Weekly sync" },
    { library_id: 3, title: "Client call" },
  ],
};

/** No meeting held the question's words, so nothing was sent. */
export const FIXTURE_LIBRARY_NONE_FOUND: LibraryAnswer = {
  job: 20,
  question: "What about the budget?",
  verdict: "not_answered",
  points: [],
  message: "No meeting has the words in your question, so nothing was sent.",
  partial: null,
  cut: null,
  read: null,
  read_meetings: [],
};

/** The preview's rule for an answer across meetings: `budget` finds none. */
export function libraryAnswer(question: string): LibraryAnswer {
  return question.toLowerCase().includes("budget")
    ? { ...FIXTURE_LIBRARY_NONE_FOUND, question }
    : { ...FIXTURE_LIBRARY_ANSWERED, question };
}

/**
 * The preview's rule for which answer a question gets, by a word in it: none
 * of this is the app's. `budget` is not answered, `cost` is not known,
 * `date` or `deadline` is partial, anything else is answered.
 */
export function askAnswer(question: string): MeetingAnswer {
  const q = question.toLowerCase();
  if (q.includes("budget")) return FIXTURE_ASK_NOT_ANSWERED;
  if (q.includes("cost")) return FIXTURE_ASK_NOT_KNOWN;
  if (q.includes("date") || q.includes("deadline")) return FIXTURE_ASK_PARTIAL;
  return FIXTURE_ASK_ANSWERED;
}
