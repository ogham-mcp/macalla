// SPDX-License-Identifier: MIT
//
// Dev-only: a browser stand-in for the Tauri backend, so the settings UI can
// be worked on with `npx vite` and no Tauri app running. Imported only from
// main.tsx, only when `import.meta.env.DEV` is true and the page URL has
// `?preview` -- see ./README.md. Never imported by a release build.

import { emit } from "@tauri-apps/api/event";
import { mockIPC, mockWindows } from "@tauri-apps/api/mocks";
import {
  FIXTURE_DICTIONARY_INFO,
  FIXTURE_DICTIONARY_TERMS,
  FIXTURE_DICTIONARY_WORDS,
  FIXTURE_EDIT_REFUSALS,
  FIXTURE_HISTORY,
  FIXTURE_HISTORY_RETENTION,
  FIXTURE_UNLOAD,
  FIXTURE_CLEAN_TRANSCRIPT,
  FIXTURE_INPUT_DEVICE,
  FIXTURE_MEETING_BATCH,
  FIXTURE_MEETING_CURRENT,
  FIXTURE_MEETING_DESTINATIONS,
  FIXTURE_MEETING_LIVE_WORDS,
  FIXTURE_MEETING_RUNNING_LIVE,
  FIXTURE_MEETING_RUNNING_SUMMARY,
  FIXTURE_LAUNCH_AT_LOGIN,
  FIXTURE_KEEP_AUDIO,
  FIXTURE_GPU,
  FIXTURE_MARKDOWN_COPY,
  FIXTURE_LIBRARY,
  FIXTURE_LIBRARY_WORDS,
  askAnswer,
  libraryAnswer,
  FIXTURE_TRASH,
  FIXTURE_OWNER_NOT_CHANGED,
  FIXTURE_SEPARATION_OFFER,
  FIXTURE_MICROPHONES,
  FIXTURE_MODELS_DIR_PATH,
  FIXTURE_MODELS_LIST,
  FIXTURE_MODELS_OVERVIEW,
  FIXTURE_SERVER_MODELS,
  FIXTURE_ONBOARDING_MODELS,
  FIXTURE_VERDICT_FITS,
  FIXTURE_VERDICT_TOO_SLOW,
  FIXTURE_SETUP_STEPS,
  FIXTURE_SETUP_STEPS_ELSEWHERE_DONE,
  FIXTURE_SETUP_STEPS_ELSEWHERE_PENDING,
  FIXTURE_SETUP_STEPS_MACOS_PENDING,
  FIXTURE_SHORTCUT,
  FIXTURE_SHORTCUT_VIEW,
  FIXTURE_TRANSLATION_COPY,
  FIXTURE_TRANSLATION_NOT_INSTALLED,
  FIXTURE_TRANSLATION_OPTIONS,
  FIXTURE_TRANSLATION_OPTIONS_UNAVAILABLE,
  FIXTURE_TRANSLATION_UNSUPPORTED,
} from "./fixtures";
import type {
  LibraryMeeting,
  LiveProgress,
  MeetingView,
  ModelView,
  OnboardingModelsView,
  TermView,
} from "../commands";

// Punctuation stripped from a word's, or a run's, own two edges, mirroring
// the core's own `EDGE_PUNCTUATION` and `EDGE_PUNCTUATION_UNICODE`
// (`crates/macalla-core/src/dictionary/mod.rs`): the ASCII set, plus curly
// quotes, guillemets, the ellipsis character and the dash family.
const EDGE_PUNCTUATION =
  /^[.,;:!?"'()‘’“”‹›«»…–—―−]+|[.,;:!?"'()‘’“”‹›«»…–—―−]+$/g;
const stripped = (word: string) => word.replace(EDGE_PUNCTUATION, "");

// Mirrors the core's own `MAX_OFFER_WORDS` and `MAX_OFFER_CHARS`.
const MAX_OFFER_WORDS = 3;
const MAX_OFFER_CHARS = 40;

/**
 * Mirrors `macalla_core::dictionary::correction_offer` for the preview,
 * which has no Rust to ask: trim the common prefix and suffix by word, each
 * pair compared with its own edge punctuation stripped -- which is also
 * what refuses a punctuation-only difference, since step trims it away as
 * common -- then reject an empty run or a run over the word cap. What is
 * offered is each run joined and then stripped of its own edge punctuation
 * only -- "quarter." offers "quarter", but "Mr. Bob" keeps its internal
 * period -- and rejected if, after that stripping, it is over the
 * character cap or has nothing alphanumeric left in it. Deliberately does
 * not try to detect a turn edited in two places: the person confirms the
 * offer in TermForm before anything is saved.
 */
function correctionOffer(old: string, updated: string): { heard: string; written: string } | null {
  const a = old.split(/\s+/).filter(Boolean);
  const b = updated.split(/\s+/).filter(Boolean);
  let start = 0;
  while (start < a.length && start < b.length && stripped(a[start]) === stripped(b[start])) {
    start++;
  }
  let aEnd = a.length;
  let bEnd = b.length;
  while (aEnd > start && bEnd > start && stripped(a[aEnd - 1]) === stripped(b[bEnd - 1])) {
    aEnd--;
    bEnd--;
  }
  const heardWords = a.slice(start, aEnd);
  const writtenWords = b.slice(start, bEnd);
  if (heardWords.length === 0 || writtenWords.length === 0) {
    return null;
  }
  if (heardWords.length > MAX_OFFER_WORDS || writtenWords.length > MAX_OFFER_WORDS) {
    return null;
  }
  const heard = stripped(heardWords.join(" "));
  const written = stripped(writtenWords.join(" "));
  if ([...heard].length > MAX_OFFER_CHARS || [...written].length > MAX_OFFER_CHARS) {
    return null;
  }
  if (!/\p{L}|\p{N}/u.test(heard) || !/\p{L}|\p{N}/u.test(written)) {
    return null;
  }
  return { heard, written };
}

/**
 * Unique marker for the leak guard (scripts/check-no-preview.mjs): a release
 * build must never contain this string. Referenced in a log line below so it
 * is not tree-shaken out of this module.
 */
export const MACALLA_BROWSER_PREVIEW_MARKER_7f3c = "MACALLA_BROWSER_PREVIEW_MARKER_7f3c";

// A mocked main window, so any window call the pages make resolves outside
// Tauri. Drops arrive as the app's own `files-dropped` event.
mockWindows("main");

/**
 * Every command the main settings page, the Models page, the History page,
 * the Dictionary page and the Files page call when they load, with invented,
 * realistic data (see fixtures.ts). Everything else -- every command
 * reachable only from a click -- rejects with a message starting
 * "not in preview: <command>" so a card visibly says so rather than
 * silently doing nothing.
 */
// The Files page's meeting, as the preview keeps it: a copy of the fixture,
// so a correction (`meeting_edit_turn`) shows, marks the summary out of date
// as the app does, and is gone on reload.
let previewMeeting: MeetingView = structuredClone(FIXTURE_MEETING_CURRENT);
// The timers of a question being asked, so Stop can end it.
let askTimers: number[] = [];
/** The running question across meetings, and its job: each one has a new number. */
let acrossTimers: number[] = [];
let acrossJob = 20;

// The meetings library, as the preview keeps it: a copy of the fixtures, so
// a rename, notes, a deletion and a live meeting finished with Finish all
// show, and are gone on reload.
let previewLibrary: LibraryMeeting[] = structuredClone(FIXTURE_LIBRARY);
let previewTrash = structuredClone(FIXTURE_TRASH);
let nextLibraryId = 100;

// The models list as the preview keeps it, so a download started here lands.
const previewModels: ModelView[] = structuredClone(FIXTURE_MODELS_LIST);

// The names the person gave voices in a library meeting, by meeting and
// voice, as the store keeps them; gone on reload.
const previewVoiceNames = new Map<number, Map<number, string>>();

/** A library meeting as the app words it: each turn with a voice by its
 * name or "Speaker {n}", the meeting's speakers listed, as `library.rs` does. */
function withSpeakers(meeting: LibraryMeeting): LibraryMeeting {
  const names = previewVoiceNames.get(meeting.id) ?? new Map<number, string>();
  const turns = meeting.turns.map((turn, i) => {
    const voice = meeting.voices[i] ?? null;
    return voice === null ? { ...turn, label: turn.speaker } : { ...turn, label: names.get(voice) ?? `Speaker ${voice}` };
  });
  const voices = [...new Set(meeting.voices.filter((v): v is number => v !== null))].sort((a, b) => a - b);
  const speakers = voices.map((voice) => ({
    voice,
    label: names.get(voice) ?? `Speaker ${voice}`,
    named: names.has(voice),
  }));
  const people = [...new Set(turns.flatMap((t) => (t.label ? [t.label] : [])))];
  // As `library.rs` offers them: the people but Others, then You.
  const owners = [...people.filter((p) => p !== "Others"), "You"];
  const owner_choices = [...new Set(owners)].map((owner) => ({ owner, label: owner }));
  return { ...meeting, turns, speakers, people, owner_choices };
}

/** Drop the names of voices no turn has any more, as the store does. */
function pruneNames(meeting: LibraryMeeting) {
  const names = previewVoiceNames.get(meeting.id);
  names?.forEach((_name, voice) => {
    if (!meeting.voices.includes(voice)) {
      names.delete(voice);
    }
  });
}

// A live meeting started from the preview: its job, and the clock that
// sends its progress each second.
const PREVIEW_LIVE_JOB = 7;
let liveTick: number | null = null;
let liveStartedAt = 0;
function stopLiveTick() {
  if (liveTick !== null) {
    window.clearInterval(liveTick);
    liveTick = null;
  }
}
function liveProgress(): LiveProgress {
  const heard_ms = Date.now() - liveStartedAt;
  const total = Math.floor(heard_ms / 1000);
  return {
    job: PREVIEW_LIVE_JOB,
    heard_ms,
    heard: `${Math.floor(total / 60)}:${String(total % 60).padStart(2, "0")} heard`,
    you: "Your microphone is picking up sound.",
    others: "The call is being heard.",
    others_notice: false,
    microphone_only: null,
    // A few seconds in, as a computer that could not keep up would say it, so the
    // notice can be seen in the preview.
    separation_dropped:
      heard_ms >= 3000
        ? "Speaker labels stopped because this computer could not keep up with telling the voices apart. Everyone on the call now shows as Others."
        : null,
    // Later still, as a call whose sound moved to another output would say it.
    call_audio_moved:
      heard_ms >= 6000
        ? "The call's sound moved to another output, and Macalla followed it."
        : null,
    recording_stopped: null,
  };
}

// The dictionary, as the preview keeps it: a copy of the fixture, so
// `dictionary_add` (from History, or from the correction offer) actually
// adds a term and `meeting_correction_offer` can see it, and is gone on
// reload.
let previewDictionary: TermView[] = structuredClone(FIXTURE_DICTIONARY_TERMS);

/** Whether the preview dictionary already maps `heard` to `written`, folding
 * case the way `dictionary.rs`'s `already_has_pair` does for a term that is
 * not case-sensitive -- every preview term is. */
function alreadyHasPair(written: string, heard: string): boolean {
  const term = previewDictionary.find(
    (t) => t.written.trim().toLowerCase() === written.trim().toLowerCase(),
  );
  if (!term) {
    return false;
  }
  const target = heard.trim().toLowerCase();
  return term.spoken.some((s) => s.trim().toLowerCase() === target);
}

// Which state the Files page's translation card shows, from the URL:
// `?preview&translation=` `available` (the default: every pair installed),
// `not-installed` (no pair is on this Mac yet), `unsupported` (Irish, the
// one language offered), `unavailable` (no translator at all), or `done` (a
// German copy is kept).
const translationState = new URLSearchParams(window.location.search).get("translation") ?? "available";

// Which platform's onboarding checklist `setup_steps` answers with, from the
// URL: `?preview&os=` `macos` (the default), `windows` or `linux`, and
// `&setup=` `done` (the default) or `pending`. Windows and Linux send the
// same list, since neither has a permission step.
const previewParams = new URLSearchParams(window.location.search);
const setupOs = previewParams.get("os") ?? "macos";
const setupPending = previewParams.get("setup") === "pending";
function setupSteps() {
  if (setupOs === "windows" || setupOs === "linux") {
    return setupPending ? FIXTURE_SETUP_STEPS_ELSEWHERE_PENDING : FIXTURE_SETUP_STEPS_ELSEWHERE_DONE;
  }
  return setupPending ? FIXTURE_SETUP_STEPS_MACOS_PENDING : FIXTURE_SETUP_STEPS;
}

// The checklist's two model steps, from the URL (with `&setup=pending`, so
// the checklist shows): `&speech=` `start` (the default: Apple Speech
// proposed) or `downloading` (Nemotron chosen and on its way, Apple Speech
// in use until then), and `&meetings=` `start` (the default: nothing yet;
// the step's own start is a no-op here), `downloading`, `live` (done, fast
// enough), `slow` (done, too slow), `failed` (stopped part way, with the
// download's error) or `skipped`.
const speechState = previewParams.get("speech") ?? "start";
const meetingsState = previewParams.get("meetings") ?? "start";
const SPEECH_PENDING = "nemotron-3.5-streaming";
const SPEECH_PENDING_MODEL = "nemotron-3.5-asr-streaming-0.6b";
const SEPARATION_MODEL = "nemotron-3-diarization";

function onboardingModels(): OnboardingModelsView {
  const pending = speechState === "downloading";
  return {
    speech: {
      ...FIXTURE_ONBOARDING_MODELS.speech,
      decided: pending,
      pending: pending ? SPEECH_PENDING : null,
      pending_line: pending
        ? "Nemotron will be used once it has downloaded. Until then, Apple Speech is used."
        : null,
    },
    meetings: { ...FIXTURE_ONBOARDING_MODELS.meetings, skipped: meetingsState === "skipped" },
  };
}

function modelsList(): ModelView[] {
  return previewModels.map((m): ModelView => {
    if (m.id === SPEECH_PENDING_MODEL && speechState === "downloading") {
      return { ...m, state: "downloading", bytes: 312_000_000 };
    }
    if (m.id !== SEPARATION_MODEL) return m;
    switch (meetingsState) {
      case "downloading":
        return { ...m, state: "downloading", bytes: 41_000_000 };
      case "live":
      case "slow":
        return { ...m, state: "installed", bytes: 108_000_000 };
      case "failed":
        return { ...m, state: "partial", bytes: 63_000_000 };
      default:
        return m;
    }
  });
}

if (meetingsState === "failed") {
  window.setTimeout(() => {
    void emit("model-error", {
      id: SEPARATION_MODEL,
      message: "That model could not be downloaded. Try again on the Models page.",
    });
  }, 800);
}

// `?preview&engine=loading`: the speech engine is still opening when the
// Files page first asks, so `meeting_destinations` names none, and two
// seconds later it is open and the app says `dictation-state: idle`, as the
// dictation thread does after every open. The page's engine line should
// follow.
let engineOpen = previewParams.get("engine") !== "loading";
let engineOpening = false;
function destinations() {
  if (!engineOpen && !engineOpening) {
    engineOpening = true;
    window.setTimeout(() => {
      engineOpen = true;
      void emit("dictation-state", "idle");
    }, 2000);
  }
  return engineOpen ? FIXTURE_MEETING_DESTINATIONS : { ...FIXTURE_MEETING_DESTINATIONS, engine: null };
}

// `?preview&meeting=early-summary`: the Files page opens while a summary
// runs, and the summary's event overtakes the page's first
// `meeting_current` reply, which was built before the summary was kept. The
// page should show the summary, not the older reply without it.
const earlySummary = previewParams.get("meeting") === "early-summary";

mockIPC((cmd, payload) => {
  switch (cmd) {
    // App.tsx itself, on mount.
    case "shortcut":
      return FIXTURE_SHORTCUT;

    // ShortcutCard. A choice is not kept: the preview has no listener.
    case "shortcut_view":
      return FIXTURE_SHORTCUT_VIEW;
    case "shortcut_choose":
    case "shortcut_record":
      return null;

    // SetupCard, polled every two seconds.
    case "setup_steps":
      return setupSteps();

    // DictionaryCard (and TryItStep's own read of the same numbers).
    case "dictionary_info":
      return FIXTURE_DICTIONARY_INFO;

    // HistoryCard (and TryItStep's own read of the same setting).
    case "history_retention":
      return FIXTURE_HISTORY_RETENTION;

    // EngineCard's idle-unload setting.
    case "unload_choice":
      return FIXTURE_UNLOAD;
    case "unload_choose":
      FIXTURE_UNLOAD.current = (payload as { value: string }).value;
      return undefined;

    // EngineCard's clean-transcript switch.
    case "clean_transcript":
      // A copy, as a real invoke returns a fresh object each time.
      return { ...FIXTURE_CLEAN_TRANSCRIPT };
    case "clean_transcript_set":
      FIXTURE_CLEAN_TRANSCRIPT.on = (payload as { on: boolean }).on;
      return undefined;

    // MicrophoneCard.
    case "input_device":
      return FIXTURE_INPUT_DEVICE;
    case "microphones":
      return FIXTURE_MICROPHONES;

    // The sidebar, as sidebar.rs and sidebar_words.rs give it.
    case "sidebar":
      return [
        {
          heading: "Your words",
          pages: [
            {
              id: "meetings",
              label: "Meetings",
              lede: "Everything you have recorded or imported, newest first.",
            },
            {
              id: "history",
              label: "History",
              lede: "What you dictated, newest first. Select a misheard word to add it to the dictionary.",
            },
            {
              id: "files",
              label: "Files",
              lede: "Turn a recording, or a transcript you received, into text you can copy. The file stays on this machine.",
            },
            {
              id: "dictionary",
              label: "Dictionary",
              lede: "Words and phrases that should always come out right, and how they sound when spoken. When a dictation gets one wrong, add it here. The same list works with every engine.",
            },
          ],
        },
        {
          heading: "Setup",
          pages: [
            {
              id: "dictation",
              label: "Dictation",
              lede: "Hold a key, speak, and the words land where you were typing.",
            },
            {
              id: "models",
              label: "Models",
              lede: "What turns your voice into text. Nothing leaves this machine until you choose something that does, and the mark beside it says where it goes.",
            },
            {
              id: "general",
              label: "General",
              lede: "How Macalla starts and behaves.",
            },
            {
              id: "about",
              label: "About",
              lede: "Which version this is, its licence, and the models and code it is built on.",
            },
          ],
        },
      ];

    // The About page, and the version at the foot of the sidebar.
    case "about":
      return {
        version: "0.2.9",
        version_line: "Macalla 0.2.9",
        commit: "preview",
        licence: "MIT",
        attributions: [],
        links: [{ id: "website", label: "Macalla's website", url: "https://macalla.dev" }],
      };

    // GeneralCard. The switch holds for the session, as the system would.
    case "launch_at_login":
      return FIXTURE_LAUNCH_AT_LOGIN;
    case "launch_at_login_set":
      FIXTURE_LAUNCH_AT_LOGIN.on = (payload as { on: boolean }).on;
      return null;

    // KeepAudioCard. The switch holds for the session.
    case "meeting_keep_audio":
      return FIXTURE_KEEP_AUDIO;
    case "meeting_keep_audio_set":
      FIXTURE_KEEP_AUDIO.on = (payload as { on: boolean }).on;
      return null;

    // GpuCard. The switch holds for the session.
    case "gpu_allowed":
      return FIXTURE_GPU;
    case "gpu_allowed_set":
      FIXTURE_GPU.on = (payload as { on: boolean }).on;
      return null;

    // MarkdownCopyCard. Choosing a folder gives the suggested one; the
    // synced note shows for a folder under iCloud Drive, as the real one does.
    case "markdown_copy":
      return FIXTURE_MARKDOWN_COPY;
    case "markdown_copy_set":
      FIXTURE_MARKDOWN_COPY.on = (payload as { on: boolean }).on;
      return null;
    case "markdown_copy_choose":
    case "markdown_copy_use_suggested": {
      const folder = "/Users/you/Documents/Macalla Meetings";
      FIXTURE_MARKDOWN_COPY.folder = folder;
      FIXTURE_MARKDOWN_COPY.folder_line = `Folder: ${folder}`;
      FIXTURE_MARKDOWN_COPY.use_suggested = null;
      FIXTURE_MARKDOWN_COPY.warning = null;
      return folder;
    }
    case "markdown_copy_transcript_set":
      FIXTURE_MARKDOWN_COPY.transcript = (payload as { on: boolean }).on;
      return null;
    case "markdown_copy_zone":
      return null;

    // EngineCard on the settings page, and ModelsView on the Models page --
    // the same call, by design, so the two pages can never disagree.
    case "models_overview":
      return FIXTURE_MODELS_OVERVIEW;

    // The Notes model card and the Enhancement server panel's Check, which
    // list the same server; a choice or a copy keeps nothing here.
    case "server_models":
      return FIXTURE_SERVER_MODELS;
    case "notes_model_choose":
    case "notes_model_copy":
      return null;

    // ModelsView, on load, and the checklist's model steps.
    case "models_list":
      return modelsList();

    // The checklist's speech model and Meetings steps. Choosing, starting,
    // stopping and skipping keep nothing: the URL sets the state.
    case "onboarding_models":
      return onboardingModels();
    case "separation_verdict":
      return meetingsState === "live"
        ? FIXTURE_VERDICT_FITS
        : meetingsState === "slow"
          ? FIXTURE_VERDICT_TOO_SLOW
          : null;
    case "separation_offer":
      return false;
    case "engine_choose_when_ready":
    case "separation_skip":
    case "model_cancel":
      return null;
    // A download, as the Models page and the Meetings page's offer start
    // one: progress for two seconds, then the file is installed.
    case "model_download": {
      const { id } = payload as { id: string };
      const found = previewModels.find((m) => m.id === id);
      if (found) {
        found.state = "downloading";
        const total = found.megabytes * 1_000_000;
        [0.25, 0.6, 0.9].forEach((part, step) =>
          window.setTimeout(
            () =>
              void emit("model-progress", {
                id,
                bytes: Math.floor(total * part),
                total,
                phase: "downloading",
              }),
            500 * (step + 1),
          ),
        );
        window.setTimeout(() => {
          found.state = "installed";
          found.bytes = total;
          void emit("model-ready", id);
        }, 2200);
      }
      return undefined;
    }
    case "models_dir":
      return FIXTURE_MODELS_DIR_PATH;

    // Not called on load by either page (History's own list lives on the
    // History page, reached by a click), but cheap and asked for by name in
    // the preview brief, so it is mocked too.
    case "history_list":
      return FIXTURE_HISTORY;

    // DictionaryView, on load, and re-read after an add or an edit.
    case "dictionary_terms":
      return previewDictionary;
    // History's "Add to dictionary" button, and the Files page's offer.
    case "dictionary_words":
      return FIXTURE_DICTIONARY_WORDS;
    // Adding a term: the same rule as `TermFile::add` -- new spoken forms on
    // an existing written form, or a new term -- and returns whether it was
    // new, the same as the real command.
    case "dictionary_add": {
      const { written, spoken } = payload as { written: string; spoken: string[] };
      const key = written.trim().toLowerCase();
      const existing = previewDictionary.find((t) => t.written.trim().toLowerCase() === key);
      const forms = spoken.map((s) => s.trim()).filter(Boolean);
      if (existing) {
        const have = new Set(existing.spoken.map((s) => s.toLowerCase()));
        for (const form of forms) {
          if (!have.has(form.toLowerCase())) {
            existing.spoken.push(form);
            have.add(form.toLowerCase());
          }
        }
        return false;
      }
      previewDictionary.push({ written: written.trim(), spoken: forms });
      return true;
    }

    // FilesView, on load: the meeting kept in memory (if any), where hearing,
    // tidying and summarising would send the words, and whether a summary is
    // still running from before the page was left.
    case "meeting_current":
      if (earlySummary) {
        const before: MeetingView = { ...previewMeeting, summary: null, summary_by: null };
        const after: MeetingView = { ...previewMeeting, revision: previewMeeting.revision + 1 };
        window.setTimeout(() => void emit("meeting-summary", after), 300);
        return new Promise((resolve) => window.setTimeout(() => resolve(before), 1200));
      }
      return previewMeeting;
    // A correction to a turn: the same rules as `Meetings::correct_turn`, in
    // short, with the catalogue's refusal for an empty turn.
    case "meeting_edit_turn": {
      const { job, index, text } = payload as { job: number; index: number; text: string };
      const words = text.split(/\s+/).filter(Boolean).join(" ");
      if (words === "") {
        throw FIXTURE_EDIT_REFUSALS.empty;
      }
      if (job !== previewMeeting.job) {
        throw FIXTURE_EDIT_REFUSALS.stale;
      }
      if (!previewMeeting.turns[index]) {
        throw FIXTURE_EDIT_REFUSALS.noSuchTurn;
      }
      if (previewMeeting.turns[index].text !== words) {
        const turns = previewMeeting.turns.map((t, i) => (i === index ? { ...t, text: words } : t));
        previewMeeting = {
          ...previewMeeting,
          turns,
          revision: previewMeeting.revision + 1,
          summary_out_of_date: previewMeeting.summary_out_of_date || previewMeeting.summary !== null,
        };
      }
      return previewMeeting;
    }
    // The offer to add a turn's hand correction to the dictionary: the
    // core's own rule, then whether the preview dictionary already has the
    // pair (`correctionOffer`, `alreadyHasPair`).
    case "meeting_correction_offer": {
      const { old, new: updated } = payload as { old: string; new: string };
      const found = correctionOffer(old, updated);
      if (!found || alreadyHasPair(found.written, found.heard)) {
        return null;
      }
      return found;
    }
    case "meeting_destinations":
      return destinations();
    case "meeting_running_recovery":
      return null;
    case "meeting_unrecovered":
      // One meeting that could not be rebuilt, so the preview shows the notice.
      return [
        {
          id: "1765900000000",
          started_ms: Date.now() - 2 * 86_400_000,
          deletes_on_ms: Date.now() + 5 * 86_400_000,
          sentence:
            "A meeting Macalla was recording when it closed could not be rebuilt. Its sound stays on this computer until {date}, then it is deleted.",
          delete: "Delete now",
        },
      ];
    case "meeting_unrecovered_delete":
      return false;
    // A meeting's recording line: kept while the card's switch is on, as a
    // pass done leaves it then.
    case "meeting_pass_failed":
      return FIXTURE_KEEP_AUDIO.on
        ? {
            deletes_on_ms: null,
            failed: false,
            sentence:
              "This meeting's recording is kept on this computer until you delete the meeting for good.",
            delete: "Delete the recording now",
          }
        : null;
    case "meeting_pass_delete":
      return false;
    case "meeting_running_summary":
      return FIXTURE_MEETING_RUNNING_SUMMARY;
    // The Meetings page: its words, the library, and a meeting in it.
    case "library_words":
      return FIXTURE_LIBRARY_WORDS;
    case "library_list":
      return [...previewLibrary]
        .sort((a, b) => b.started_ms - a.started_ms)
        .map((meeting) => {
          const { turns: _turns, notes: _notes, summary, voices_lost, ...listing } = meeting;
          return {
            ...listing,
            people: withSpeakers(meeting).people,
            has_summary: summary !== null,
            voices_lost: voices_lost !== null,
          };
        });
    case "library_search": {
      // The preview's stand-in: words only, in titles and notes. The real
      // query language is Rust's (`meeting_search.rs`).
      const { query } = payload as { query: string };
      const words = query.toLowerCase().split(/\s+/).filter(Boolean);
      return [...previewLibrary]
        .filter((m) => words.every((w) => `${m.title} ${m.notes}`.toLowerCase().includes(w)))
        .sort((a, b) => b.started_ms - a.started_ms)
        .map((meeting) => {
          const { turns: _turns, notes: _notes, summary, voices_lost, ...listing } = meeting;
          return {
            ...listing,
            people: withSpeakers(meeting).people,
            has_summary: summary !== null,
            voices_lost: voices_lost !== null,
          };
        });
    }
    case "library_meeting": {
      const { id } = payload as { id: number };
      const found = previewLibrary.find((m) => m.id === id);
      return found ? structuredClone(withSpeakers(found)) : null;
    }
    case "library_separation_offer":
      return FIXTURE_SEPARATION_OFFER;
    case "library_name_speaker": {
      const { id, voice, name } = payload as { id: number; voice: number; name: string };
      const found = previewLibrary.find((m) => m.id === id);
      if (!found || !found.voices.includes(voice)) {
        throw "That change to who spoke could not be made. Open the meeting again and try once more.";
      }
      const names = previewVoiceNames.get(id) ?? new Map<number, string>();
      const label = (v: number) => names.get(v) ?? `Speaker ${v}`;
      const old = label(voice);
      const trimmed = name.split(/\s+/).filter(Boolean).join(" ");
      previewVoiceNames.set(id, names);
      if (trimmed === "") {
        names.delete(voice);
        return `The name is cleared. This speaker is Speaker ${voice} again, everywhere in this meeting.`;
      }
      const kinds = ["you", "others", ...found.turns.flatMap((t) => (t.speaker ? [t.speaker.toLowerCase()] : []))];
      if (kinds.includes(trimmed.toLowerCase())) {
        throw "That name is already used for another kind of speaker. Choose a different name.";
      }
      const twin = [...new Set(found.voices)]
        .filter((v): v is number => v !== null && v !== voice)
        .find((v) => label(v).toLowerCase() === trimmed.toLowerCase());
      if (twin !== undefined) {
        const kept = label(twin);
        found.voices = found.voices.map((v) => (v === voice ? twin : v));
        pruneNames(found);
        return `${kept} is already in this meeting, so ${old} and ${kept} are now one speaker.`;
      }
      names.set(voice, trimmed);
      return `${old} is now ${trimmed}, everywhere in this meeting.`;
    }
    case "library_set_line_speaker": {
      const { id, line, voice } = payload as { id: number; line: number; voice: number | null };
      const found = previewLibrary.find((m) => m.id === id);
      if (
        !found ||
        !found.turns[line]?.can_change_voice ||
        (voice !== null && !found.voices.includes(voice))
      ) {
        throw "That change to who spoke could not be made. Open the meeting again and try once more.";
      }
      found.voices[line] = voice;
      pruneNames(found);
      return true;
    }
    case "library_set_line_new_speaker": {
      const { id, line } = payload as { id: number; line: number };
      const found = previewLibrary.find((m) => m.id === id);
      const top = Math.max(0, ...(found?.voices ?? []).filter((v): v is number => v !== null));
      if (!found || !found.turns[line]?.can_change_voice || top >= 255) {
        throw "That change to who spoke could not be made. Open the meeting again and try once more.";
      }
      found.voices[line] = top + 1;
      pruneNames(found);
      return true;
    }
    case "library_set_action_owner": {
      const { id, part, item, quote, owner } = payload as {
        id: number;
        part: number;
        item: number;
        quote: string;
        owner: string | null;
      };
      const found = previewLibrary.find((m) => m.id === id);
      if (!found) {
        return false;
      }
      const action = found.summary?.[part]?.action_items[item];
      if (!action || action.quote !== quote || (owner !== null && !withSpeakers(found).owner_choices.some((c) => c.owner === owner))) {
        throw FIXTURE_OWNER_NOT_CHANGED;
      }
      action.owner = owner;
      return true;
    }
    case "library_folders": {
      // As the app does: each once however spelled, sorted without regard to case.
      const seen = new Map<string, string>();
      for (const m of [...previewLibrary].sort((a, b) => b.started_ms - a.started_ms)) {
        if (m.folder && !seen.has(m.folder.toLowerCase())) {
          seen.set(m.folder.toLowerCase(), m.folder);
        }
      }
      return [...seen.entries()].sort(([a], [b]) => (a < b ? -1 : a > b ? 1 : 0)).map(([, name]) => name);
    }
    case "library_set_folder": {
      const { id, folder } = payload as { id: number; folder: string | null };
      const found = previewLibrary.find((m) => m.id === id);
      if (found) {
        const typed = (folder ?? "").trim();
        const same = previewLibrary.find((m) => m.folder?.toLowerCase() === typed.toLowerCase());
        found.folder = typed === "" ? null : (same?.folder ?? typed);
      }
      return found !== undefined;
    }
    case "library_rename": {
      const { id, title } = payload as { id: number; title: string };
      const found = previewLibrary.find((m) => m.id === id);
      if (found) {
        found.title = title.trim() === "" ? "Live meeting" : title.trim();
      }
      return found !== undefined;
    }
    case "library_set_notes": {
      const { id, notes } = payload as { id: number; notes: string };
      const found = previewLibrary.find((m) => m.id === id);
      if (found) {
        // As the app does: a summary written from other notes is out of date.
        if (found.summary !== null && found.notes.trim() !== notes.trim()) {
          found.summary_out_of_date = true;
        }
        found.notes = notes;
      }
      return found !== undefined;
    }
    case "library_delete": {
      const { id } = payload as { id: number };
      const gone = previewLibrary.find((m) => m.id === id);
      if (gone) {
        previewTrash = [
          { id, started_ms: gone.started_ms, title: gone.title, days_left: 30 },
          ...previewTrash,
        ];
      }
      previewLibrary = previewLibrary.filter((m) => m.id !== id);
      return undefined;
    }
    case "library_trash":
      return structuredClone(previewTrash);
    case "library_restore": {
      // The preview's trashed meetings have no words to bring back; only the Trash changes.
      const { id } = payload as { id: number };
      const found = previewTrash.some((t) => t.id === id);
      previewTrash = previewTrash.filter((t) => t.id !== id);
      return found;
    }
    case "library_delete_forever": {
      const { id } = payload as { id: number };
      previewTrash = previewTrash.filter((t) => t.id !== id);
      return undefined;
    }
    case "library_empty_trash":
      previewTrash = [];
      return undefined;
    case "library_copy":
    case "library_copy_follow_up":
      return undefined;
    // The preview has no file panel: as if the person cancelled it.
    case "library_import_transcript":
      return null;
    case "library_summary_error":
      return null;
    case "library_follow_up": {
      // The same layout the app words in Rust, for the preview only: kept
      // items in meeting order, a repeat once, a block only when it has items.
      const { id } = payload as { id: number };
      const parts = previewLibrary.find((m) => m.id === id)?.summary ?? [];
      // Decisions repeat by text; actions by owner and text, as in Rust.
      const once = <T,>(items: T[], key: (item: T) => string) =>
        items.filter((item, i) => items.findIndex((o) => key(o) === key(item)) === i);
      const decisions = once(parts.flatMap((p) => p.decisions), (d) => d.text.trim());
      const actions = once(
        parts.flatMap((p) => p.action_items),
        (a) => `${a.owner?.trim() ?? ""}\u0000${a.text.trim()}`,
      );
      if (decisions.length === 0 && actions.length === 0) {
        return null;
      }
      const blocks = ["Thanks for today. Here is what we agreed."];
      if (decisions.length > 0) {
        blocks.push(["Decided", ...decisions.map((d) => `- ${d.text.trim()}`)].join("\n"));
      }
      if (actions.length > 0) {
        blocks.push(
          ["Actions", ...actions.map((a) => `- ${a.owner ? `${a.owner}: ` : ""}${a.text.trim()}`)].join("\n"),
        );
      }
      return blocks.join("\n\n") + "\n";
    }
    // Summarise on a meeting page: the Files page's meeting is library
    // meeting 4, and its summary arrives a moment later, as an event.
    case "meeting_summarise":
      window.setTimeout(() => {
        const found = previewLibrary.find((m) => m.id === 4);
        if (found && previewMeeting.summary) {
          found.summary = structuredClone(previewMeeting.summary);
        }
        void emit("meeting-summary", previewMeeting);
      }, 1200);
      return 8;
    // Summarise any library meeting: two parts, a second each, then the
    // Files page's summary as this meeting's, as an event.
    case "library_summarise": {
      const { id } = payload as { id: number };
      const job = 9;
      void emit("summary-progress", { job, stage: "started", part: 1, of: 2 });
      window.setTimeout(() => void emit("summary-progress", { job, stage: "started", part: 2, of: 2 }), 1000);
      window.setTimeout(() => {
        const found = previewLibrary.find((m) => m.id === id);
        if (found && previewMeeting.summary) {
          found.summary = structuredClone(previewMeeting.summary);
          found.summary_out_of_date = false;
        }
        void emit("meeting-summary", { ...previewMeeting, job, library_id: id });
      }, 2000);
      return job;
    }
    // Ask a library meeting a question: two parts, a second each, then an
    // answer that `askAnswer` picks by a word in the question, as an event.
    // Stop (`meeting_cancel`) ends it as the app does, and nothing is kept.
    case "library_ask": {
      const { id, question } = payload as { id: number; question: string };
      const job = 10;
      const timers = [
        window.setTimeout(() => void emit("ask-progress", { job, stage: "started", part: 1, of: 2 }), 0),
        window.setTimeout(() => void emit("ask-progress", { job, stage: "started", part: 2, of: 2 }), 1000),
        window.setTimeout(() => {
          askTimers = [];
          void emit("meeting-answer", { ...askAnswer(question), job, library_id: id, question });
        }, 2000),
      ];
      askTimers = timers;
      return job;
    }
    // Ask across meetings: three meetings, a second each, then the answer
    // `libraryAnswer` picks. Each question has its own job, so one waiting
    // for another is told apart, and Stop ends only the one running.
    case "library_ask_across": {
      const { question } = payload as { question: string };
      const job = ++acrossJob;
      const timers = [1, 2, 3].map((meeting) =>
        window.setTimeout(
          () => void emit("ask-progress", { job, stage: "started", part: meeting, of: 3 }),
          (meeting - 1) * 1000,
        ),
      );
      timers.push(
        window.setTimeout(() => {
          acrossTimers = [];
          void emit("library-answer", { ...libraryAnswer(question), job });
        }, 3000),
      );
      acrossTimers = timers;
      return job;
    }
    // A live meeting: started from the sidebar's button, it sends progress
    // each second until Finish keeps it or Discard drops it.
    case "meeting_live_start":
      liveStartedAt = Date.now();
      stopLiveTick();
      liveTick = window.setInterval(() => void emit("live-meeting-progress", liveProgress()), 1000);
      return PREVIEW_LIVE_JOB;
    case "meeting_live_stop": {
      stopLiveTick();
      const id = nextLibraryId++;
      previewLibrary.push({
        id,
        mark: "preview",
        cut_short: false,
        voices_lost: null,
        imported: null,
        started_ms: liveStartedAt,
        ended_ms: Date.now(),
        title: "Live meeting",
        live: true,
        folder: null,
        people: ["You", "Others"],
        turns: [
          {
            speaker: "You",
            label: "You",
            start_ms: 1000,
            end_ms: 4000,
            text: "A line from the meeting just kept.",
            edit_label: "Edit what You said at 0:01",
            can_change_voice: false,
          },
        ],
        voices: [null],
        speakers: [],
        notes: "",
        summary: null,
        summary_out_of_date: false,
        owner_choices: [],
      });
      window.setTimeout(
        () => void emit("meeting-transcript", { ...previewMeeting, job: PREVIEW_LIVE_JOB, library_id: id }),
        300,
      );
      return undefined;
    }
    case "meeting_cancel":
      if (acrossTimers.length > 0 && (payload as { job?: number } | undefined)?.job === acrossJob) {
        const job = acrossJob;
        acrossTimers.forEach((t) => window.clearTimeout(t));
        acrossTimers = [];
        window.setTimeout(() => void emit("ask-error", { job, message: "The question was stopped." }), 300);
        return undefined;
      }
      // With a job, only that job is stopped (the question's is 10).
      if (askTimers.length > 0 && ((payload as { job?: number } | undefined)?.job ?? 10) === 10) {
        askTimers.forEach((t) => window.clearTimeout(t));
        askTimers = [];
        window.setTimeout(
          () => void emit("ask-error", { job: 10, message: "The question was stopped." }),
          300,
        );
        return undefined;
      }
      stopLiveTick();
      window.setTimeout(
        () => void emit("meeting-error", { job: PREVIEW_LIVE_JOB, message: "Discarded." }),
        300,
      );
      return undefined;
    // The live meeting card: its words, and whether one is recording.
    case "meeting_live_words":
      return FIXTURE_MEETING_LIVE_WORDS;
    case "meeting_running_live":
      return FIXTURE_MEETING_RUNNING_LIVE;
    // The batch card: a batch part-way through, so each row state shows.
    case "meeting_batch":
      return FIXTURE_MEETING_BATCH;
    // The translation card: see `translationState` above.
    case "meeting_translation_options":
      if (translationState === "unavailable") {
        return FIXTURE_TRANSLATION_OPTIONS_UNAVAILABLE;
      }
      // Apple does not list Irish; the preview does, to show the sentence.
      if (translationState === "unsupported") {
        return { ...FIXTURE_TRANSLATION_OPTIONS, languages: ["en-US", "ga"] };
      }
      return FIXTURE_TRANSLATION_OPTIONS;
    case "meeting_translation_check": {
      const { target } = payload as { target: string };
      if (translationState === "not-installed") {
        return { ...FIXTURE_TRANSLATION_NOT_INSTALLED, target };
      }
      if (translationState === "unsupported") {
        return FIXTURE_TRANSLATION_UNSUPPORTED;
      }
      return null;
    }
    case "meeting_translation":
      return translationState === "done" ? FIXTURE_TRANSLATION_COPY : null;
    case "meeting_running_translation":
      return null;

    // AboutView's Open-source software page. A representative slice, not the
    // full 445-crate list the real command compiles in.
    case "licenses":
      return [
        {
          spdx: "BSD-2-Clause",
          name: 'BSD 2-Clause "Simplified" License',
          text: 'Redistribution and use in source and binary forms, with or without modification, are permitted provided that the following conditions are met:\n\n1. Redistributions of source code must retain the above copyright notice…',
          crates: [
            {
              name: "comrak",
              version: "0.55.0",
              repository: "https://github.com/kivikakk/comrak",
              copyright: ["Copyright (c) 2017–2025, Comrak contributors"],
            },
          ],
        },
        {
          spdx: "MIT",
          name: "MIT License",
          text: "Permission is hereby granted, free of charge, to any person obtaining a copy of this software and associated documentation files (the \"Software\")…",
          crates: [
            {
              name: "serde",
              version: "1.0.219",
              repository: "https://github.com/serde-rs/serde",
              copyright: ["Copyright (c) 2014 The serde Developers"],
            },
            {
              name: "transcribe-cpp",
              version: "0.2.3",
              repository: "https://github.com/handy-computer/transcribe.cpp",
              copyright: ["Copyright (c) 2026 The transcribe.cpp authors"],
            },
            {
              name: "tauri",
              version: "2.11.6",
              repository: "https://github.com/tauri-apps/tauri",
              copyright: [],
            },
          ],
        },
      ];

    default:
      throw new Error(`not in preview: ${cmd}`);
  }
}, { shouldMockEvents: true });

console.info(
  `[macalla] browser preview active (${MACALLA_BROWSER_PREVIEW_MARKER_7f3c}) -- dev only, fake data`,
);
