// SPDX-License-Identifier: MIT
//
// Hand-written mirrors of the response models in
// `src-tauri/src/commands.rs`. Tauri commands are the only bridge between
// the UI and the Rust core; no `specta` here, so this file and
// the Rust structs it mirrors have to be kept in sync by hand.

import { invoke } from "@tauri-apps/api/core";

/** Mirrors `src-tauri::commands::StepSummary`. */
export interface StepSummary {
  id: string;
  title: string;
  detail: string;
  state: "done" | "required" | "optional";
  action: string | null;
  /** A permission this platform asks for, rather than the rest of the list. */
  permission: boolean;
  /** The permission has an ask the page can offer (`requestPermission`). */
  ask: boolean;
  /** The permission has a settings pane the page can open (`openSettingsPane`). */
  settings: boolean;
}

/** Mirrors `src-tauri::models::ModelView`. */
export interface ModelView {
  id: string;
  name: string;
  megabytes: number;
  licence: string;
  attribution: string;
  state: "installed" | "partial" | "absent" | "downloading";
  bytes: number;
}

/** Mirrors `src-tauri::models::ProgressEvent`, on the `model-progress` event. */
export interface ModelProgress {
  id: string;
  bytes: number;
  total: number;
  phase: "downloading" | "reconnecting" | "verifying" | "preparing";
}

/** Mirrors `src-tauri::models::ModelError`, on the `model-error` event. */
export interface ModelError {
  id: string;
  message: string;
}

/**
 * Mirrors `src-tauri::dictation::LoudnessView`: which colour the overlay
 * draws a waveform bar in.
 */
export type LoudnessView = "normal" | "loud" | "near-clipping";

/**
 * Mirrors `src-tauri::dictation::DictationLevel`, on the `dictation-level`
 * event, once per poll: the loudness of the audio just captured.
 * `rms_dbfs` is the RMS in dBFS (0 at full scale, a large negative number
 * for silence), mapped to a bar's height by the overlay; `loudness` is the
 * colour that bar is drawn in.
 */
export interface DictationLevel {
  rms_dbfs: number;
  loudness: LoudnessView;
}

/**
 * Mirrors `src-tauri::dictation::CloudWaiting`, on the `dictation-cloud-waiting`
 * event: the recording is with a cloud provider and no answer has come yet.
 * `provider` is already the provider's display name, not its id.
 */
export interface CloudWaiting {
  provider: string;
  elapsed_ms: number;
  /** What this Mac heard is in History while the request is out. */
  in_history: boolean;
}

/**
 * Mirrors `src-tauri::dictation::EnhancingKind`: who Enhancement is with, on
 * the `Enhancing` and `EnhancementMissed` payloads.
 */
export type EnhancingKind = "apple-intelligence" | "server-on-this-computer" | "server" | "provider";

/**
 * Mirrors `src-tauri::dictation::Enhancing`, on the `dictation-enhancing`
 * event, about once a second: the paste is waiting on Enhancement.
 * `provider` is the provider's display name when `with` is "provider", and
 * null otherwise.
 */
export interface Enhancing {
  with: EnhancingKind;
  provider: string | null;
  elapsed_ms: number;
}

/**
 * Mirrors `src-tauri::dictation::EnhancementMissed`, on the
 * `dictation-enhancement-missed` event: the text was pasted without the
 * Enhancement it waited for. `in_history` is whether an enhanced text is
 * still on its way: if that request finishes, it replaces the text in History;
 * it can still time out or fail. `notice` is the whole sentence to show
 * instead when the provider refused the key, the account or its credit,
 * already worded by the Rust catalogue (`cloud_words.rs`); null otherwise.
 */
export interface EnhancementMissed {
  reason: "out-of-time" | "failed";
  with: EnhancingKind;
  provider: string | null;
  in_history: boolean;
  notice: string | null;
}

/**
 * Mirrors `src-tauri::dictation::EngineLoadingView`, on the
 * `dictation-loading` event: a press, a click or the tray started a
 * dictation that waits on an on-device model loading. `engine` is the
 * engine's display name; `reason` is "open" while a session opens on it
 * (at launch, after a switch) and "reload" after an idle unload.
 */
export interface EngineLoading {
  engine: string;
  reason: "open" | "reload";
}

/** Every speech model this build can fetch, and whether it is here. */
export function modelsList(): Promise<ModelView[]> {
  return invoke("models_list");
}

/** Where the model files are kept. */
export function modelsDir(): Promise<string> {
  return invoke("models_dir");
}

/** Start a download; progress and the end arrive as events. */
export function modelDownload(id: string): Promise<void> {
  return invoke("model_download", { id });
}

/** Stop a download. The partial file stays and the next download resumes it. */
export function modelCancel(id: string): Promise<void> {
  return invoke("model_cancel", { id });
}

export function modelRemove(id: string): Promise<void> {
  return invoke("model_remove", { id });
}

/**
 * The overlay's ×: throw the running dictation away, as Esc twice does.
 * Does nothing once it has ended. Only the overlay window may call it.
 */
export function dictationCancel(): Promise<void> {
  return invoke("dictation_cancel");
}

/**
 * The overlay's ✓: stop the running dictation and paste, as the tray's Stop
 * Dictation does. Does nothing once its recording has ended. Only the overlay
 * window may call it.
 */
export function dictationFinish(): Promise<void> {
  return invoke("dictation_finish");
}

/** Mirrors `src-tauri::onboarding::SpeechStepView`: the checklist's speech
 * model step. Every string is Rust's wording. */
export interface SpeechStepView {
  heading: string;
  question: string;
  /** The platform default's engine id, proposed until something is chosen. */
  proposed: string;
  proposal: string | null;
  use_proposed: string;
  choose_another: string;
  use_label: string;
  download_label: string;
  /** A stored engine choice, or one waiting on its download. */
  decided: boolean;
  /** The engine id chosen while its model downloads. */
  pending: string | null;
  pending_line: string | null;
}

/** Mirrors `src-tauri::onboarding::MeetingsStepView`. */
export interface MeetingsStepView {
  model: string;
  heading: string;
  about: string;
  size: string;
  skipped: boolean;
  skip: string;
  skipped_line: string;
  download_label: string;
  retry_label: string;
}

/** Mirrors `src-tauri::onboarding::OnboardingModelsView`. */
export interface OnboardingModelsView {
  speech: SpeechStepView;
  /** `null` where the Meetings step is not shown. */
  meetings: MeetingsStepView | null;
}

/** Mirrors `src-tauri::onboarding::SeparationVerdictView`. */
export interface SeparationVerdictView {
  live: "fits" | "too-slow" | "check-failed";
  line: string;
}

/** The checklist's speech model and Meetings steps. */
export function onboardingModels(): Promise<OnboardingModelsView> {
  return invoke("onboarding_models");
}

/** Choose a local engine from the checklist: at once if it can dictate,
 * otherwise once its download, started here, lands. */
export function engineChooseWhenReady(id: string): Promise<void> {
  return invoke("engine_choose_when_ready", { id });
}

/** The speaker separation model's speed check, once the model is here. */
export function separationVerdict(): Promise<SeparationVerdictView | null> {
  return invoke("separation_verdict");
}

/** The Meetings step is showing: Rust starts the download on the first
 * showing ever only, and says whether it did. */
export function separationOffer(): Promise<boolean> {
  return invoke("separation_offer");
}

/** Skip the Meetings step's download, or take the skip back. */
export function separationSkip(skipped: boolean): Promise<void> {
  return invoke("separation_skip", { skipped });
}

/** The onboarding checklist: what still stands between the user and dictating. */
export function setupSteps(): Promise<StepSummary[]> {
  return invoke("setup_steps");
}

/** The shortcut to hold, the way the key caps read. */
export function shortcut(): Promise<string> {
  return invoke("shortcut");
}

/** Mirrors `src-tauri::shortcut::ShortcutRow`: one choice in the Shortcut
 * card's list. `value` is what `shortcutChoose` takes. */
export interface ShortcutRow {
  label: string;
  value: string;
  note: string | null;
}

/** Mirrors `src-tauri::shortcut::ShortcutView`: the Shortcut card, every
 * sentence already composed in Rust. */
export interface ShortcutView {
  heading: string;
  about: string;
  rows: ShortcutRow[];
  chosen: string;
  record_option: string;
  press_the_keys: string;
  cancel: string;
}

/** The Shortcut card's list, the one in use, and its sentences. */
export function shortcutView(): Promise<ShortcutView> {
  return invoke("shortcut_view");
}

/** Use this shortcut from now on, in the form `Shortcut::parse` reads
 * ("Right Option", "shift+fn"). Rejects with a sentence if refused. */
export function shortcutChoose(text: string): Promise<void> {
  return invoke("shortcut_choose", { text });
}

/**
 * A key going down or up in this window, by `KeyboardEvent.code`. Windows calls
 * no keyboard hook while a Macalla window has focus, so the window passes its
 * keys to the shortcut itself. Does nothing off Windows.
 */
export function shortcutKey(code: string, down: boolean, repeat: boolean): Promise<void> {
  return invoke("shortcut_key", { code, down, repeat });
}

/**
 * This window lost focus with these keys (`KeyboardEvent.code`) still down by
 * its count. Each is let go unless it is still physically held. Does nothing
 * off Windows.
 */
export function shortcutFocusLost(codes: string[]): Promise<void> {
  return invoke("shortcut_focus_lost", { codes });
}

/** While recording, the current shortcut starts nothing. Always turn it back off. */
export function shortcutRecord(on: boolean): Promise<void> {
  return invoke("shortcut_record", { on });
}

/**
 * The input device the next dictation listens through, as the OS names it,
 * or null until a microphone has been opened. Changes arrive on the
 * `dictation-device` event with the same payload.
 */
export function inputDevice(): Promise<string | null> {
  return invoke("input_device");
}

/** Mirrors `src-tauri::commands::MicrophoneRow`: one `<option>` for the
 * Microphone card's `<select>`, its label already composed in Rust
 * (user-facing wording lives in one catalogue) so the card and the tray's Microphone submenu
 * never say the same row differently. `value` is `""` for the system
 * default row, matching the `<select>`'s own empty-value convention. */
export interface MicrophoneRow {
  value: string;
  label: string;
}

/** Mirrors `src-tauri::commands::MicrophoneView`. */
export interface MicrophoneView {
  names: string[];
  chosen: string | null;
  rows: MicrophoneRow[];
}

/** The microphones connected now, and which one is chosen. */
export function microphones(): Promise<MicrophoneView> {
  return invoke("microphones");
}

/** Listen through this microphone from now on; null follows the system default. */
export function microphoneChoose(name: string | null): Promise<void> {
  return invoke("microphone_choose", { name });
}

/** Mirrors `src-tauri::login::LaunchAtLoginView`: the General card. */
export interface LaunchAtLogin {
  heading: string;
  about: string;
  label: string;
  on: boolean;
}

export function launchAtLogin(): Promise<LaunchAtLogin> {
  return invoke("launch_at_login");
}

/** One page in the main window's sidebar: its id, which the tray's
 * `navigate` event also uses, its title, and the line under the title. */
export interface SidebarPage {
  id: string;
  label: string;
  lede: string;
}

/** A group of sidebar pages under a small heading. */
export interface SidebarGroup {
  heading: string;
  pages: SidebarPage[];
}

/** The sidebar's groups and pages, top to bottom, with their words. */
export function sidebar(): Promise<SidebarGroup[]> {
  return invoke("sidebar");
}

export function launchAtLoginSet(on: boolean): Promise<void> {
  return invoke("launch_at_login_set", { on });
}

/** Mirrors `src-tauri::meeting_copy::CardView`: the Markdown copy card. */
export interface MarkdownCopy {
  heading: string;
  about: string;
  on_label: string;
  on: boolean;
  folder: string | null;
  /** The whole folder line: the folder chosen, or that none is. */
  folder_line: string;
  choose: string;
  use_suggested: string | null;
  transcript_label: string;
  transcript: boolean;
  warning: string | null;
  synced: string | null;
  failure: string | null;
}

export function markdownCopy(): Promise<MarkdownCopy> {
  return invoke("markdown_copy");
}

export function markdownCopySet(on: boolean): Promise<void> {
  return invoke("markdown_copy_set", { on });
}

/** Ask for a folder with the system's panel and keep it; null when cancelled. */
export function markdownCopyChoose(): Promise<string | null> {
  return invoke("markdown_copy_choose");
}

/** Make and keep the suggested folder. */
export function markdownCopyUseSuggested(): Promise<string | null> {
  return invoke("markdown_copy_use_suggested");
}

export function markdownCopyTranscriptSet(on: boolean): Promise<void> {
  return invoke("markdown_copy_transcript_set", { on });
}

/** The page's offset from UTC in minutes, east positive, for the dates in a file. */
export function markdownCopyZone(minutes: number): Promise<void> {
  return invoke("markdown_copy_zone", { minutes });
}

/** Mirrors `src-tauri::commands::Attribution`. */
export interface Attribution {
  name: string;
  licence: string;
  notice: string;
  status: string;
}

/** Mirrors `src-tauri::commands::About`. */
export interface About {
  version: string;
  /** The version as the foot of the sidebar says it. */
  version_line: string;
  /** The short commit the build came from; `-dirty` or `unknown` possible. */
  commit: string;
  licence: string;
  attributions: Attribution[];
  links: Link[];
}

/** Mirrors `src-tauri::links::Link`: a page on the website. */
export interface Link {
  id: string;
  label: string;
  url: string;
}

/** Open one of the About screen's links, by id, in the default browser. */
export function openLink(id: string): Promise<void> {
  return invoke("open_link", { id });
}

/** Version, licence and model attributions for the About screen. */
export function about(): Promise<About> {
  return invoke("about");
}

/** Mirrors `src-tauri::commands::CrateNotice`. */
export interface CrateNotice {
  name: string;
  version: string;
  repository: string;
  copyright: string[];
}

/** Mirrors `src-tauri::commands::LicenseFamily`. */
export interface LicenseFamily {
  spdx: string;
  name: string;
  text: string;
  crates: CrateNotice[];
}

/** Third-party crate licences, grouped by SPDX family, for the About screen's
 * Open-source software page. */
export function licenses(): Promise<LicenseFamily[]> {
  return invoke("licenses");
}

/** Open the System Settings pane where a step's grant is made. */
export function openSettingsPane(step: string): Promise<void> {
  return invoke("open_settings_pane", { step });
}

/** Ask the OS to prompt for a step's permission, where a prompt exists. */
export function requestPermission(step: string): Promise<string> {
  return invoke("request_permission", { step });
}

/** Setup is done: put the window away. */
export function finishSetup(): Promise<void> {
  return invoke("finish_setup");
}

/** Mirrors `src-tauri::history::HistoryItem`. */
export interface HistoryItem {
  id: number;
  ts_ms: number;
  text: string;
  raw: string;
  /** Its recording is held after a failed cloud request, so it can be sent again. */
  send_again: boolean;
}

/** The most recent dictations, newest first. */
export function historyList(limit: number): Promise<HistoryItem[]> {
  return invoke("history_list", { limit });
}

/** Put a past dictation's text on the clipboard. */
export function historyCopy(id: number): Promise<void> {
  return invoke("history_copy", { id });
}

/** Forget a past dictation. */
export function historyDelete(id: number): Promise<void> {
  return invoke("history_delete", { id });
}

/**
 * Send a failed cloud dictation's recording to the provider again. The row is
 * named by its id and its time, as History lists it. The answer arrives on the
 * `history-sent-again` event.
 */
export function historySendAgain(id: number, tsMs: number): Promise<void> {
  return invoke("history_send_again", { id, tsMs });
}

/**
 * Mirrors `src-tauri::dictation::SentAgain`, on the `history-sent-again`
 * event: what sending a row's recording again came to.
 */
export interface SentAgain {
  id: number;
  /** Why the row's text was not replaced, in plain English; null when it was. */
  error: string | null;
}

/** Mirrors `src-tauri::commands::RetentionView`. */
export interface RetentionView {
  current: string;
  choices: { value: string; label: string }[];
}

/** How long history is kept, and the choices. */
export function historyRetention(): Promise<RetentionView> {
  return invoke("history_retention");
}

/** Change how long history is kept. Takes effect at once. */
export function historySetRetention(value: string): Promise<void> {
  return invoke("history_set_retention", { value });
}

/** Mirrors `src-tauri::commands::UnloadView`. */
export interface UnloadView {
  current: string;
  choices: { value: string; label: string }[];
}

/** How long an idle local engine stays loaded, and the choices. */
export function unloadChoice(): Promise<UnloadView> {
  return invoke("unload_choice");
}

/** Change how long an idle local engine stays loaded. Takes effect at once. */
export function unloadChoose(value: string): Promise<void> {
  return invoke("unload_choose", { value });
}

/** Mirrors `src-tauri::commands::CleanTranscriptView`: the Engine card's
 * switch for the model's own clean transcript. */
export interface CleanTranscriptView {
  offered: boolean;
  on: boolean;
  label: string;
  about: string;
}

/** Whether the chosen engine offers a clean transcript, and whether it is on. */
export function cleanTranscript(): Promise<CleanTranscriptView> {
  return invoke("clean_transcript");
}

/** Turn the model's own clean transcript on or off. */
export function cleanTranscriptSet(on: boolean): Promise<void> {
  return invoke("clean_transcript_set", { on });
}

/** Mirrors `src-tauri::dictionary::DictionaryInfo`. */
export interface DictionaryInfo {
  path: string;
  terms: number;
}

/** Where the dictionary is and how many terms it has. */
export function dictionaryInfo(): Promise<DictionaryInfo> {
  return invoke("dictionary_info");
}

/** Mirrors `src-tauri::dictionary::TermView`. */
export interface TermView {
  written: string;
  spoken: string[];
}

/** Every term, in file order. */
export function dictionaryTerms(): Promise<TermView[]> {
  return invoke("dictionary_terms");
}

/** Add spoken forms to a written form, creating the term if it is new. */
export function dictionaryAdd(written: string, spoken: string[]): Promise<boolean> {
  return invoke("dictionary_add", { written, spoken });
}

/** Replace one term, possibly renaming it. */
export function dictionaryUpdate(
  previous: string,
  written: string,
  spoken: string[],
): Promise<void> {
  return invoke("dictionary_update", { previous, written, spoken });
}

/** Forget a term. */
export function dictionaryRemove(written: string): Promise<void> {
  return invoke("dictionary_remove", { written });
}

/** Merge a shared JSON file in. Resolves to how many terms were added or changed. */
export function dictionaryImport(json: string): Promise<number> {
  return invoke("dictionary_import", { json });
}

/** Write a copy to Downloads. Resolves to its path. */
export function dictionaryExport(): Promise<string> {
  return invoke("dictionary_export");
}

/**
 * Mirrors `src-tauri::dictionary::DictionaryWordsView`, worded in Rust
 * (`dictionary_words.rs`). `added` and `updated` carry the named
 * placeholder `{written}`, for `fill`.
 */
export interface DictionaryWords {
  add_to_dictionary: string;
  added: string;
  updated: string;
}

/** The dictionary's own catalogue words: History's "Add to dictionary" button and its two notices. */
export function dictionaryWords(): Promise<DictionaryWords> {
  return invoke("dictionary_words");
}

/** Show a file in the file manager. */
export function revealPath(path: string): Promise<void> {
  return invoke("reveal_path", { path });
}

/** Mirrors `src-tauri::commands::ProviderKeyView`. */
export interface ProviderKeyView {
  id: string;
  name: string;
  kinds: string[];
  saved: boolean;
  /** Set when there IS a stored key but reading it failed (the OS access
   * prompt was denied, or the item does not decode) -- `saved` is false
   * alongside it, but this is not "no key", so do not offer "add a key"
   * here without saying it would overwrite one. */
  error: string | null;
}

/** Mirrors `src-tauri::commands::ProviderKeysView`. */
export interface ProviderKeysView {
  providers: ProviderKeyView[];
  /** Set, in place of every provider's own answer, when the key store itself
   * could not be reached. */
  store_unavailable: string | null;
}

/** Every provider this build knows about, and whether a key is stored for it. */
export function providerKeys(): Promise<ProviderKeysView> {
  return invoke("provider_keys");
}

/** Store a key for a provider, replacing whatever was there. */
export function providerKeySave(id: string, key: string): Promise<void> {
  return invoke("provider_key_save", { id, key });
}

/** Remove the stored key for a provider. */
export function providerKeyRemove(id: string): Promise<void> {
  return invoke("provider_key_remove", { id });
}

/** Mirrors `src-tauri::commands::TranscriptionStatus`. */
export type TranscriptionStatus =
  | "ready"
  | "needs-download"
  | "not-compiled-in"
  | "unavailable"
  | "needs-key"
  | "key-store-unavailable"
  | "key-unreadable";

/** Mirrors `src-tauri::commands::TranscriptionOptionView`. */
export interface TranscriptionOptionView {
  /** `"local"` or `"provider"`. */
  source: "local" | "provider";
  id: string;
  name: string;
  /** The maker, for a local engine; empty for a provider. */
  group: string;
  /** One sentence on what it is good for. Empty for a provider. */
  blurb: string;
  status: TranscriptionStatus;
  /** The download description, or the unavailable, needs-key or key-error reason. */
  detail: string | null;
  chosen: boolean;
  /** The catalogue id of the model a local engine runs on, or, for the chosen
   * provider, its own model id when the choice carries one (OpenRouter, or a
   * model from `models` other than the default). Null otherwise. */
  model: string | null;
  /**
   * Words wrong across the everyday, technical and clinical clips (174
   * words total, before the dictionary), or null when nobody has measured
   * this id.
   */
  measured_words_wrong: [number, number, number] | null;
  /** The models a provider offers by name, default first; empty for a local
   * engine and for a provider with one fixed model. */
  models: ProviderModelView[];
}

/** Mirrors `src-tauri::commands::ProviderModelView`. */
export interface ProviderModelView {
  id: string;
  name: string;
  measured_words_wrong: [number, number, number] | null;
}

/** Mirrors `src-tauri::commands::TranscriptionChoice`. */
export interface TranscriptionChoiceInput {
  source: "local" | "provider";
  id: string;
  /** An OpenRouter model id, or one of a provider's own `models`; leave it
   * out for the provider's default. Ignored for a local engine. */
  model?: string | null;
}

/**
 * Choose what every dictation transcribes on: a local engine, or a
 * provider's whole-recording request at key release. Refused unless the
 * choice is ready to use -- an engine that is not ready, a provider with no
 * saved key, or OpenRouter with no model chosen.
 */
export function transcriptionChoose(choice: TranscriptionChoiceInput): Promise<void> {
  return invoke("transcription_choose", { choice });
}

/** Mirrors `src-tauri::commands::KeyStateView`. */
export type KeyStateView = "saved" | "missing" | "store-unavailable" | "unreadable";

/** Mirrors `src-tauri::commands::CleanupOptionView`. */
export interface CleanupOptionView {
  /** `"off"`, `"apple-intelligence"`, `"local-server"` or `"provider"`. */
  kind: "off" | "apple-intelligence" | "local-server" | "provider";
  id: string;
  name: string;
  available: boolean;
  /** Apple's own explanation when unavailable, or a provider's key reason. */
  reason: string | null;
  /** The stored key's state, for a provider option only. */
  key: KeyStateView | null;
}

/** Mirrors `src-tauri::commands::PoolModelView`: one ticked model in a pool. */
export interface PoolModelView {
  provider: string;
  model: string;
}

/**
 * Mirrors `src-tauri::commands::CleanupChoiceView`: what the Enhancement section
 * saves and reads back -- off, Apple Intelligence, a person's own
 * OpenAI-compatible server reached with no key, or a pool of cloud models in
 * ticked order.
 */
export type CleanupChoiceView =
  | { kind: "off" }
  | { kind: "apple-intelligence" }
  | { kind: "server"; address: string; model: string }
  | { kind: "pool"; models: PoolModelView[] };

/** Mirrors `src-tauri::commands::PoolProviderView`. */
export interface PoolProviderView {
  id: string;
  name: string;
}

/**
 * Mirrors `src-tauri::commands::OpenedStatusView`: what dictation actually
 * opened with, next to the stored choice above -- which stays as it is when
 * a key goes missing, by design, so this is what says the truth.
 */
export interface OpenedStatusView {
  /** What transcribes right now: the cloud provider's name, or the local
   * engine's. */
  transcription: string;
  /** What Enhancement really sends the text to; `null` when nothing built,
   * or when it built but is not ready to serve yet. */
  enhancement: string | null;
  /** A short phrase naming why Enhancement is not doing what was chosen,
   * e.g. "Anthropic needs a key", "Apple Intelligence is not ready" -- the
   * pool panel's own "Saved" state reads this; its own reason line does
   * not repeat it (the Enhancement card's `enhancement_reason` does).
   * `null` when Enhancement is off, or opened exactly as chosen. */
  enhancement_issue: string | null;
  /** InUseCard's own sentence: the full fallback notice, when the stored
   * transcription choice could not be used. `null` when it opened as
   * chosen. */
  transcription_reason: string | null;
  /** The Enhancement card's own sentence: an existing wording -- the
   * cleanup notice's text, or the partial-pool sentence. `null` when
   * Enhancement opened exactly as chosen, or is off. */
  enhancement_reason: string | null;
}

/**
 * Tidy what you say with `choice` from now on. Refused when Apple
 * Intelligence is not available, a server choice is missing its address or
 * model, or a pool has no models, a provider it cannot hold, or a model
 * ticked twice.
 */
export function cleanupChoose(choice: CleanupChoiceView): Promise<void> {
  return invoke("cleanup_choose", { choice });
}

/** Mirrors `src-tauri::commands::ModelsOverview`. */
export interface ModelsOverview {
  transcription: TranscriptionOptionView[];
  cleanup: CleanupOptionView[];
  keys: ProviderKeysView;
  cloud_transcription_compiled_in: boolean;
  /** The local engine that shows the live preview while the person
   * speaks -- the stored engine choice, or the platform default -- so the
   * page never needs a second call to find it. */
  preview_engine_id: string;
  /** The saved cleanup choice, shown selected when the page opens. */
  cleanup_chosen: CleanupChoiceView;
  /** Providers a cleanup pool can take models from: those with a saved key. */
  pool_providers: PoolProviderView[];
  /** What dictation actually opened with, the truth next to `chosen` and
   * `cleanup_chosen` when a stored choice could not be fully used. `null`
   * before the dictation thread's first open. */
  in_use: OpenedStatusView | null;
  /** The Speaker separation card: an optional download, never an engine. */
  speaker_separation: SpeakerSeparationView;
  /** Models Macalla no longer offers whose files are still on this
   * computer, each a row the Transcription card offers to remove. */
  replaced: ReplacedModelView[];
  /** The Notes model card: a model on the person's own server for
   * summaries, never pulled by Macalla. */
  notes_model: NotesModelView;
}

/** Mirrors `src-tauri::commands::NotesChoiceView`. */
export interface NotesChoiceView {
  address: string;
  model: string;
}

/** Mirrors `src-tauri::commands::NotesModelRowView`. */
export interface NotesModelRowView {
  name: string;
  /** The tag it is pulled by; Copy sends it. */
  tag: string;
  /** Every exact name a server may list it under, the tag first: a listed
   * model with one of these ids is ready, and Use sends the listed name,
   * which is the one the server answers to. */
  listed_as: string[];
  /** Its size and licence, worded. */
  detail: string;
  /** The `ollama pull` line. */
  command: string;
  /** This machine is known to have less memory than this model needs when
   * it runs here. Under a checked loopback server the row shows
   * `words.needs_memory` and cannot be chosen; Rust refuses the choice too,
   * for a name that resolves here as well. */
  needs_more_memory_here: boolean;
}

/** Mirrors `src-tauri::commands::NotesWordsView`. */
export interface NotesWordsView {
  heading: string;
  about: string;
  needs_memory: string;
  how: string;
  address_label: string;
  check: string;
  copy: string;
  copied: string;
  check_first: string;
  ready: string;
  not_on_server: string;
  use_label: string;
  in_use: string;
  clear: string;
  remote: string;
}

/** Mirrors `src-tauri::commands::NotesModelView`. */
export interface NotesModelView {
  models: NotesModelRowView[];
  /** The notes model summaries use now; `null` for the Enhancement choice. */
  chosen: NotesChoiceView | null;
  /** The sentence naming `chosen`. */
  chosen_line: string | null;
  /** The server address the card starts with. */
  address: string;
  /** The chosen server is not this machine. */
  remote: boolean;
  words: NotesWordsView;
}

/** Write summaries with the notes model `choice`, or with the Enhancement
 * choice again for `null`. Dictation is not changed. */
export function notesModelChoose(choice: NotesChoiceView | null): Promise<void> {
  return invoke("notes_model_choose", { choice });
}

/** Put a notes model's `ollama pull` line on the clipboard. */
export function notesModelCopy(tag: string): Promise<void> {
  return invoke("notes_model_copy", { tag });
}

/** Mirrors `src-tauri::commands::SpeakerSeparationView`. Its download state
 * is the {@link ModelView} with the same id as `model`. */
export interface SpeakerSeparationView {
  model: string;
  name: string;
  heading: string;
  about: string;
  /** Why the model is wanted, under `about`. */
  needed: string;
  size: string;
}

/** Mirrors `src-tauri::models::ReplacedModelView`: a replaced model's file
 * still on this computer. While it is still the engine in use, the row
 * offers `replacement`'s download; otherwise {@link modelRemove} of `model`. */
export interface ReplacedModelView {
  model: string;
  name: string;
  /** The id of the model that took its place. */
  replacement: string;
  action: "download" | "remove";
  /** What took its place, and what is here. */
  line: string;
}

/**
 * Everything the Models page needs in one call: transcription options,
 * cleanup options and every provider's key state, so the page and the
 * Engine card can never disagree.
 */
export function modelsOverview(): Promise<ModelsOverview> {
  return invoke("models_overview");
}

/** Mirrors `src-tauri::commands::MeasuredCleanupView`. */
export interface MeasuredCleanupView {
  right: number;
  of: number;
  machine: string;
}

/** Mirrors `src-tauri::commands::ServerModelView`. */
export interface ServerModelView {
  id: string;
  size_bytes: number | null;
  parameter_size: string | null;
  quantization: string | null;
  capabilities: string[] | null;
  measured: MeasuredCleanupView | null;
}

/** Mirrors `src-tauri::commands::ServerModelsView`. */
export interface ServerModelsView {
  models: ServerModelView[];
  /** Whether `address` names this machine, so the page can label it "Local"
   * rather than "Your server". */
  loopback: boolean;
}

/**
 * Check a person's own OpenAI-compatible server: what it offers, and
 * whether it is this machine. A network call, so this can take a moment or
 * fail with the reason.
 */
export function serverModels(address: string): Promise<ServerModelsView> {
  return invoke("server_models", { address });
}

/** Mirrors `src-tauri::commands::ReasoningClassView`. */
export type ReasoningClassView = "no-reasoning" | "can-turn-off" | "minimal";

/** Mirrors `src-tauri::commands::OpenRouterCleanupOfferView`. */
export interface OpenRouterCleanupOfferView {
  id: string;
  name: string;
  reasoning: ReasoningClassView;
  measured: MeasuredCleanupView | null;
}

/** Mirrors `src-tauri::commands::MeasuredTranscriptionView`. */
export interface MeasuredTranscriptionView {
  /** Words wrong, in everyday/technical/clinical order. */
  words_wrong: [number, number, number];
  /** Each clip's own word count, in the same order (80/30/64). */
  clip_words: [number, number, number];
}

/** Mirrors `src-tauri::commands::OpenRouterTranscriptionOfferView`. */
export interface OpenRouterTranscriptionOfferView {
  id: string;
  name: string;
  measured: MeasuredTranscriptionView | null;
  also_runs_locally: boolean;
}

/**
 * Mirrors `src-tauri::commands::OpenRouterModelsView`: which kind was asked
 * for, its offers, when the underlying listing was fetched, and (when the
 * fetch failed and this is the last good cached copy instead) why.
 */
export type OpenRouterModelsView =
  | {
      kind: "text";
      offers: OpenRouterCleanupOfferView[];
      fetched_at_ms: number;
      stale_reason: string | null;
    }
  | {
      kind: "transcription";
      offers: OpenRouterTranscriptionOfferView[];
      fetched_at_ms: number;
      stale_reason: string | null;
    };

/**
 * List OpenRouter's models of one kind ("text" for cleanup, "transcription"
 * for STT), from the on-disk cache or fresh from OpenRouter.
 * `refresh: true` always fetches -- on Refresh and when a key is saved;
 * `false` fetches only when there is no cache or it is a week old or more --
 * when the page opens.
 */
export function openrouterModels(
  kind: "text" | "transcription",
  refresh: boolean,
): Promise<OpenRouterModelsView> {
  return invoke("openrouter_models", { kind, refresh });
}

/** Mirrors `src-tauri::commands::PoolOfferView`. */
export interface PoolOfferView {
  id: string;
  name: string;
  input_token_limit: number | null;
  /** "Made by …, served by Mistral." for another company's model; null for the provider's own. */
  served_by: string | null;
}

/** Mirrors `src-tauri::commands::PoolModelsView`. */
export interface PoolModelsView {
  provider: string;
  offers: PoolOfferView[];
  fetched_at_ms: number;
  stale_reason: string | null;
}

/**
 * List the models one provider offers a cleanup pool, with its saved key,
 * from the on-disk cache or fresh from the provider. `refresh` as for
 * `openrouterModels`.
 */
export function poolModels(provider: string, refresh: boolean): Promise<PoolModelsView> {
  return invoke("pool_models", { provider, refresh });
}

/** Mirrors `src-tauri::files::TurnView`. */
export interface MeetingTurn {
  /** The speaker as data, what Copy and Save as text give. */
  speaker: string | null;
  /** The speaker as the page shows them, worded in Rust. */
  label: string | null;
  start_ms: number;
  end_ms: number;
  text: string;
  /** The turn's Edit button as a screen reader names it, worded in Rust. */
  edit_label: string;
  /** Whether the person can say who spoke it: Others' turn, or one with no speaker. */
  can_change_voice: boolean;
}

/** Mirrors `src-tauri::files::TidiedView`: what tidying did. */
export interface MeetingTidied {
  destination: string;
  parts: number;
  /** Parts whose words came back as they were heard. */
  unchanged: number;
}

/**
 * Mirrors `src-tauri::files::ItemView`: a summary item, its quote, and where
 * the quote was said.
 */
export interface MeetingItem {
  text: string;
  quote: string;
  owner: string | null;
  /** The turn the quote was said in, by its index in the meeting's turns. */
  turn: number;
  /**
   * Who said it and when, worded in Rust (`meeting_words.rs`); for an item
   * from the person's notes, the words for that (`meetings_words.rs`).
   */
  said: string;
  /** The quote is in the person's notes, not the transcript: `turn` goes nowhere. */
  from_notes: boolean;
}

/** Mirrors `src-tauri::files::PartView`: one part of a summary. */
export interface MeetingPart {
  start_ms: number;
  end_ms: number;
  key_points: MeetingItem[];
  decisions: MeetingItem[];
  action_items: MeetingItem[];
  /** Reply lines the quote check left out. */
  dropped: number;
  /** The notes this part was written with were cut to fit. */
  notes_shortened: boolean;
  error: string | null;
}

/**
 * Mirrors `src-tauri::files::MeetingView`, on `meeting-transcript` and
 * `meeting-summary`. Kept in memory only, until cleared or the app quits.
 */
export interface MeetingView {
  job: number;
  /**
   * Raised each time this meeting changes after it is made. Of two views of
   * one job, the page keeps the one with the higher revision (`newer`).
   */
  revision: number;
  name: string;
  turns: MeetingTurn[];
  named_speakers: boolean;
  /** `null` for a transcript file, which has no audio. */
  audio_ms: number | null;
  tidied: MeetingTidied | null;
  summary: MeetingPart[] | null;
  /** Where the summary's transcript went, in cleanup's own words. */
  summary_by: string | null;
  /**
   * The transcript was corrected after the summary was written, so a quote
   * may no longer match its turn. The page says so above the summary.
   */
  summary_out_of_date: boolean;
  /**
   * The person's notes changed after the summary was written, so it does not
   * include them. The page says so above the summary.
   */
  summary_notes_changed: boolean;
  /** Why a live meeting stopped early and kept what it heard, a sentence. */
  ended_early: string | null;
  /** Why this meeting is here at launch: held from a quit, a sentence. */
  held: string | null;
  /** Macalla closed while it recorded, so its last part may be missing. */
  cut_short: boolean;
  /**
   * Why its voices were not told apart to its end, a sentence worded in Rust;
   * `null` when they were, or there were none to tell apart.
   */
  voices_lost: string | null;
  /** The meeting's id in the library, once it is kept there. */
  library_id: number | null;
}

/**
 * Mirrors `src-tauri::files::ProgressEvent`, on `meeting-progress`: `hearing`
 * counts milliseconds of audio, `tidying` counts parts.
 */
export interface MeetingProgress {
  job: number;
  phase: "hearing" | "tidying";
  done: number;
  of: number;
}

/**
 * Mirrors `src-tauri::files::SummaryProgressEvent`, on `summary-progress`: part
 * `part` of `of` has `started` or `finished`. `job` is the meeting's, as on
 * `meeting-summary`.
 */
export interface SummaryProgress {
  job: number;
  stage: "started" | "finished";
  part: number;
  of: number;
}

/**
 * Mirrors `src-tauri::files::RunningSummaryView`: a summary still running, for
 * a page that opens while it works.
 */
export interface RunningSummary {
  /** The summary's own job, as `meetingSummarise` returned it. */
  job: number;
  /** The meeting in the library it summarises, when it is kept there. */
  library_id: number | null;
  elapsed_ms: number;
  /** Whether Stop was pressed. */
  stopping: boolean;
  /** Where it sends the transcript once its summariser is built: what is running, whatever the settings say now. */
  destination: string | null;
  /** How long a part can take, when that was measured for its provider. */
  pace: string | null;
  /** The last `summary-progress` sent, once a part has started. */
  progress: SummaryProgress | null;
}

/** Mirrors `src-tauri::files::ErrorEvent`, on `meeting-error`. */
export interface MeetingError {
  job: number;
  message: string;
}

/** Mirrors `src-tauri::files::DestinationsView`: where the words would go. */
export interface MeetingDestinations {
  /** The engine's name, as the Engine card shows it; `null` with no session. */
  engine: string | null;
  tidy: string | null;
  /** The cleanup choice behind `tidy`, to pass back when opening a file. */
  tidy_choice: string | null;
  /** Why tidying is not offered with this provider, shown in place of the tick. */
  tidy_unavailable: string | null;
  summary: string | null;
  /** The cleanup choice behind `summary`, to pass back to Summarise. */
  summary_choice: string | null;
  /** How long a part of a summary can take, said while it runs; `null` when not measured. */
  summary_pace: string | null;
  /** Said when the summary choice changed after the page showed it; names neither choice. */
  summary_choice_changed: string;
  /** Shown when no summary can be built; worded for the choice in use. */
  summary_needs_provider: string;
}

/**
 * Hear or read a file; returns the job, results arrive as events. Tidied when
 * `tidyWith` is the `tidy_choice` the page showed, and refused with nothing
 * sent if the cleanup choice has changed since.
 */
export function meetingOpenFile(path: string, tidyWith: string | null): Promise<number> {
  return invoke("meeting_open_file", { path, tidyWith });
}

/**
 * Summarise the meeting kept in memory, only while the cleanup choice is still
 * `choice`, the `summary_choice` the page showed; the result arrives as
 * `meeting-summary`.
 */
export function meetingSummarise(choice: string): Promise<number> {
  return invoke("meeting_summarise", { choice });
}

/**
 * Summarise meeting `id` in the library, sending it only while the cleanup
 * choice is still `choice`. Ends as `meetingSummarise` does: the
 * `meeting-summary` event carries the meeting's `library_id`.
 */
export function librarySummarise(id: number, choice: string): Promise<number> {
  return invoke("library_summarise", { id, choice });
}

/**
 * Why the last summary of meeting `id` was refused, worded in Rust, if it was
 * and none has started since: a page that opens after `meeting-error` was
 * sent still says it.
 */
export function librarySummaryError(id: number): Promise<string | null> {
  return invoke("library_summary_error", { id });
}

/**
 * Mirrors `src-tauri::files::ask::AnswerView`, on `meeting-answer`: what a
 * question to a library meeting came to. Every sentence is worded in Rust.
 * Nothing is kept: the answer is gone when the person leaves the meeting.
 */
export interface MeetingAnswer {
  /** The job `libraryAsk` returned, as on the matching `ask-error`. */
  job: number;
  /** The question as it was sent. */
  question: string;
  /** The meeting that was asked. */
  library_id: number;
  verdict: "answered" | "not_answered" | "not_known";
  /** Up to five, each with its quote and where it was said, as a summary's items are. */
  points: MeetingItem[];
  /** In place of points: the meeting does not answer, or whether it does is not known. */
  message: string | null;
  /** After the points, when parts of the meeting could not be asked. */
  partial: string | null;
  /** After the points, when some that passed the check were left out. */
  cut: string | null;
}

/**
 * Ask `question` of meeting `id` in the library with the summary's provider,
 * sending it only while the cleanup choice is still `choice`, the
 * `summary_choice` the page showed. The answer arrives as `meeting-answer`,
 * progress as `ask-progress`, a failure or a stop as `ask-error`. Stop is
 * `meetingCancel`.
 */
export function libraryAsk(id: number, question: string, choice: string): Promise<number> {
  return invoke("library_ask", { id, question, choice });
}

/** One point of an answer across meetings: its meeting, its quote and where it was said. */
export interface LibraryItem {
  /** The meeting the quote was said in, for the page to open. */
  library_id: number;
  /** That meeting's title, as the library shows it. */
  meeting: string;
  text: string;
  quote: string;
  /** The turn in that meeting the quote was said in. */
  turn: number;
  /** Who said it and when. */
  said: string;
}

/**
 * Mirrors `src-tauri::files::ask_across::LibraryAnswerView`, on
 * `library-answer`: what a question across a folder or every meeting came to.
 * Every sentence is worded in Rust. Nothing is kept.
 */
export interface LibraryAnswer {
  /** The job `libraryAskAcross` returned, as on the matching `ask-error`. */
  job: number;
  /** The question as it was sent. */
  question: string;
  verdict: "answered" | "not_answered" | "not_known";
  /** Up to five, each naming its meeting. */
  points: LibraryItem[];
  /** In place of points: no meeting held the words, none answers, or it is not known. */
  message: string | null;
  /** After the points, when some meetings could not be asked. */
  partial: string | null;
  /** After the points, when some that passed the check were left out. */
  cut: string | null;
  /** One meeting read, by its title, or the lead-in to `read_meetings`. */
  read: string | null;
  /** The meetings read, in the order asked, each shown on its own and opened by a click. */
  read_meetings: { library_id: number; title: string }[];
}

/**
 * Mirrors `src-tauri::files::ask_across::LibraryErrorEvent`, on `ask-error`
 * for a question across meetings: why there is no answer, and the meetings
 * whose lines were sent before it failed or was stopped.
 */
export interface LibraryAskError extends MeetingError {
  read: string | null;
  read_meetings: { library_id: number; title: string }[];
}

/**
 * Ask `question` across `folder` (the sidebar's, by name), or every meeting
 * when it is `null`, with the summary's provider, sending only while the
 * choice is still `choice`. The library's keyword search picks the meetings
 * and lines sent. The answer arrives as `library-answer`, progress (one step a
 * meeting) as `ask-progress`, a failure or a stop as `ask-error`. Stop is
 * `meetingCancel`.
 */
export function libraryAskAcross(
  folder: string | null,
  question: string,
  choice: string,
  utcOffsetMinutes: number,
): Promise<number> {
  return invoke("library_ask_across", { folder, question, choice, utcOffsetMinutes });
}

/**
 * The system's open panel, for one file or several; their paths, or none if
 * the person cancelled. Rust opens the panel and records the chosen paths, so
 * they are ones `meeting_open_file` or `meeting_batch_start` will accept.
 */
export function meetingChooseFile(): Promise<string[]> {
  return invoke("meeting_choose_file");
}

/**
 * Stop the job running. With `job`, only that job: a page that started one and
 * is leaving stops it, and never another that took its place.
 */
export function meetingCancel(job?: number): Promise<void> {
  return invoke("meeting_cancel", { job });
}

/** The meeting kept in memory, if any. */
export function meetingCurrent(): Promise<MeetingView | null> {
  return invoke("meeting_current");
}

/** The summary running, if any, for the page to show again when it opens. */
export function meetingRunningSummary(): Promise<RunningSummary | null> {
  return invoke("meeting_running_summary");
}

/** Forget the meeting kept in memory. */
export function meetingClear(): Promise<void> {
  return invoke("meeting_clear");
}

/** Where hearing, tidying and a summary would send the words. */
export function meetingDestinations(): Promise<MeetingDestinations> {
  return invoke("meeting_destinations");
}

/** Put the meeting's text on the clipboard. */
export function meetingCopy(): Promise<void> {
  return invoke("meeting_copy");
}

/**
 * Correct turn `index` of meeting `job` by hand; returns the meeting as kept.
 * The turn keeps its time and speaker. `before` is the turn's words as the
 * Edit box opened on them. Refused, with a sentence, for words that are all
 * whitespace, a meeting no longer on the page, a turn it does not have, or a
 * turn whose words are no longer `before` (the meeting was heard again).
 */
export function meetingEditTurn(
  job: number,
  index: number,
  before: string,
  text: string,
): Promise<MeetingView> {
  return invoke("meeting_edit_turn", { job, index, before, text });
}

/** Mirrors `src-tauri::macalla_core::dictionary::Offer`: what a hand correction offers to teach the dictionary. */
export interface CorrectionOffer {
  heard: string;
  written: string;
}

/**
 * Whether the hand correction just saved for one turn looks like a single
 * mishearing worth offering to the dictionary, and if so, what to offer.
 * `old` is the turn's text as it was before the correction, held by the
 * page from before Save; `updated` is what `meetingEditTurn` returned for
 * that turn.
 */
export function meetingCorrectionOffer(old: string, updated: string): Promise<CorrectionOffer | null> {
  return invoke("meeting_correction_offer", { old, new: updated });
}

/**
 * Save the meeting to Downloads as `format` (a `SaveFormat.extension`);
 * returns where it went.
 */
export function meetingSave(format: string): Promise<string> {
  return invoke("meeting_save", { format });
}

/**
 * Mirrors `src-tauri::files::LiveProgressEvent`, on `live-meeting-progress`,
 * about once a second while a live meeting records. Every string is a
 * sentence worded in Rust (`meeting_words.rs`).
 */
export interface LiveProgress {
  job: number;
  heard_ms: number;
  heard: string;
  you: string;
  /** The call's line; `null` in a microphone-only meeting. */
  others: string | null;
  /** Whether `others` is the no-sound-from-the-call notice. */
  others_notice: boolean;
  /** Why the meeting hears the microphone alone, when it does. */
  microphone_only: string | null;
  /** That speaker labels stopped, and why, once they have. */
  separation_dropped: string | null;
  /** That the call's sound moved to another output and was followed, once it has. */
  call_audio_moved: string | null;
  /** That the meeting's sound stopped being saved as it goes, and why, once it has. */
  recording_stopped: string | null;
}

/** Mirrors `src-tauri::files::RunningLiveView`: a live meeting still running. */
export interface RunningLive {
  job: number;
  stopping: boolean;
  progress: LiveProgress | null;
  /** The committed lines last sent on `live-meeting-lines`. */
  lines: LiveLine[];
  /** Their `LiveLines.generation`, or 0 before any were sent. */
  generation: number;
  /** My notes as the meeting pill last sent them. */
  notes: string;
}

/** Mirrors `src-tauri::files::LiveLine`: one committed line of a live meeting. */
export interface LiveLine {
  /** `"You"`, `"Others"` as data, or `null` in a microphone-only meeting. */
  speaker: string | null;
  /** The voice told apart on the call's side, from 1. */
  voice: number | null;
  /** The speaker as the page shows them, worded in Rust. */
  label: string | null;
  start_ms: number;
  text: string;
}

/**
 * Mirrors `src-tauri::files::LiveLinesEvent`, on `live-meeting-lines`, to the
 * meeting pill, when a live meeting's committed lines change: all of them so
 * far.
 */
export interface LiveLines {
  job: number;
  /** Larger for lines assembled from more; an older one heard late is dropped. */
  generation: number;
  lines: LiveLine[];
}

/**
 * Mirrors `src-tauri::files::LiveWordsView`: the live meeting card's words,
 * a summary's three list headings, and saving's own words.
 */
export interface LiveWords {
  heading: string;
  /** Under a meeting Macalla closed on while it recorded. */
  cut_short: string;
  about: string;
  start: string;
  stop: string;
  discard: string;
  starting: string;
  stopping: string;
  /** Above a summary: what each quote promises. */
  summary_quotes: string;
  key_points: string;
  decisions: string;
  action_items: string;
  /**
   * The label beside the Files card's one choice of format, which the
   * current meeting's Save button and a batch both save in.
   */
  save_transcripts_as: string;
  /** The current meeting's Save button. */
  save: string;
  /** Below the current meeting, once it has a summary: which format keeps it too. */
  summary_gone_unless_markdown: string;
  /** Beside the format choice when SRT is chosen: SRT leaves the person's notes out. */
  srt_leaves_out_notes: string;
  /** Above a summary written before the transcript was corrected. */
  summary_out_of_date: string;
  /** Above a summary written before the person's notes last changed. */
  summary_notes_changed: string;
  /** Above a summary written from only the start of notes that were too long. */
  notes_shortened: string;
  /** Find in the transcript, and correcting a turn. */
  transcript: TranscriptWords;
  /** The batch card's heading, sentence and buttons. */
  batch_heading: string;
  batch_about: string;
  batch_stop: string;
  batch_clear: string;
  /** The formats a transcript can be saved in, the first the default. */
  formats: SaveFormat[];
}

/**
 * Mirrors `src-tauri::files::TranscriptWordsView`, worded in Rust
 * (`meeting_words.rs`). `count` carries the named placeholders `{current}`
 * and `{total}`, for `fill`. Each turn's Edit label comes with the turn.
 *
 * `correction_offer`, `add_to_dictionary`, `added` and `updated` are the
 * dictionary's own catalogue words (`dictionary_words.rs`), the same ones
 * History's own "Add to dictionary" reads through `dictionaryWords`.
 */
export interface TranscriptWords {
  find: string;
  count: string;
  none: string;
  previous: string;
  next: string;
  edit: string;
  field: string;
  save: string;
  cancel: string;
  /** The offer under a turn just corrected by hand. `{heard}`, `{written}`. */
  correction_offer: string;
  add_to_dictionary: string;
  /** After using the offer's button. `{written}`. */
  added: string;
  /** After using the offer's button. `{written}`. */
  updated: string;
}

/** Mirrors `src-tauri::files::FormatView`. */
export interface SaveFormat {
  /** Passed back to `meetingSave` and `meetingBatchStart`. */
  extension: string;
  label: string;
}

/** Mirrors `src-tauri::files::BatchRowView`: one file of a batch. */
export interface BatchRow {
  name: string;
  state: "waiting" | "hearing" | "done" | "failed" | "stopped";
  /** Where it has got, where it was saved, or why not, worded in Rust. */
  status: string;
  /** While heard: milliseconds of audio heard, of how many. */
  done: number;
  of: number;
  saved: string | null;
}

/**
 * Mirrors `src-tauri::files::BatchView`: several files heard in turn, each
 * saved to Downloads as it finishes. Also on `batch-ended`.
 */
export interface BatchView {
  job: number;
  running: boolean;
  stopping: boolean;
  /** How far it has got, or how it ended, worded in Rust. */
  summary: string;
  rows: BatchRow[];
}

/** Mirrors `src-tauri::files::BatchChangedEvent`, on `batch-changed`. */
export interface BatchChanged {
  index: number;
  batch: BatchView;
}

/**
 * Hear, or read, each of `paths` in turn and save each transcript to
 * Downloads as `format` (a `SaveFormat.extension`). Returns the batch, every
 * file waiting; changes arrive as `batch-changed` and the end as
 * `batch-ended`. Stop is `meetingCancel`.
 */
export function meetingBatchStart(paths: string[], format: string): Promise<BatchView> {
  return invoke("meeting_batch_start", { paths, format });
}

/** The last batch, running or ended, for the page to show again when it opens. */
export function meetingBatch(): Promise<BatchView | null> {
  return invoke("meeting_batch");
}

/** Take an ended batch's list off the page; its saved files stay. */
export function meetingBatchClear(): Promise<void> {
  return invoke("meeting_batch_clear");
}

/**
 * Start a live meeting; returns the job. Progress arrives as
 * `live-meeting-progress`, the meeting as `meeting-transcript`, and a discard
 * or a failure as `meeting-error`. Refused, with a sentence, while a
 * dictation or another job runs.
 */
export function meetingLiveStart(): Promise<number> {
  return invoke("meeting_live_start");
}

/** End the live meeting and keep what it heard. Discarding is `meetingCancel`. */
export function meetingLiveStop(): Promise<void> {
  return invoke("meeting_live_stop");
}

/** The live meeting running, if any, for the page to show again when it opens. */
export function meetingRunningLive(): Promise<RunningLive | null> {
  return invoke("meeting_running_live");
}

/**
 * Mirrors `src-tauri::files::RecoveryView`: a meeting Macalla closed on
 * being rebuilt at launch from its saved sound. Progress comes as
 * `meeting-progress`, and `meeting-recovery-ended` once it is over.
 */
export interface RunningRecovery {
  job: number;
  /** What is being worked on, a sentence, where a file's name would be. */
  name: string;
  done: number;
  of: number;
}

export function meetingRunningRecovery(): Promise<RunningRecovery | null> {
  return invoke("meeting_running_recovery");
}

/**
 * Mirrors `src-tauri::files::UnrecoveredView`: a meeting Macalla closed on
 * that could not be rebuilt. `sentence` has `{date}` for `deletes_on_ms`.
 */
export interface Unrecovered {
  id: string;
  started_ms: number;
  deletes_on_ms: number;
  sentence: string;
  delete: string;
}

export function meetingUnrecovered(): Promise<Unrecovered[]> {
  return invoke("meeting_unrecovered");
}

export function meetingUnrecoveredDelete(id: string): Promise<boolean> {
  return invoke("meeting_unrecovered_delete", { id });
}

/**
 * Mirrors `src-tauri::files::PassFailedView`: what a meeting's page says
 * about its recording. Hearing it again failed or has not run, or, while
 * recordings are kept, the recording is kept. `sentence` has `{date}` for
 * `deletes_on_ms` when there is one; a kept recording has none.
 */
export interface PassFailed {
  deletes_on_ms: number | null;
  /** Hearing it again failed or has not run: shown as a problem. */
  failed: boolean;
  sentence: string;
  delete: string;
}

/** Library meeting `id`'s recording line; `null` when it has none. */
export function meetingPassFailed(id: number): Promise<PassFailed | null> {
  return invoke("meeting_pass_failed", { id });
}

/** Delete the recording of library meeting `id`'s failed pass now. */
export function meetingPassDelete(id: number): Promise<boolean> {
  return invoke("meeting_pass_delete", { id });
}

/** Mirrors `src-tauri::files::KeepAudioView`: the meeting recordings card. */
export interface KeepAudio {
  heading: string;
  about: string;
  label: string;
  on: boolean;
  /** What turning it off does, shown while it is on. */
  off_note: string;
}

export function meetingKeepAudio(): Promise<KeepAudio> {
  return invoke("meeting_keep_audio");
}

export function meetingKeepAudioSet(on: boolean): Promise<void> {
  return invoke("meeting_keep_audio_set", { on });
}

/** Mirrors `src-tauri::gpu::GpuView`: the graphics card card. */
export interface Gpu {
  heading: string;
  about: string;
  label: string;
  note: string;
  on: boolean;
  /** Only a build with a graphics backend to switch off shows the card. */
  applies: boolean;
  /** Why the switch is off when Macalla turned it off itself: given once,
   * then null. */
  switched_back: string | null;
}

export function gpuAllowed(): Promise<Gpu> {
  return invoke("gpu_allowed");
}

export function gpuAllowedSet(on: boolean): Promise<void> {
  return invoke("gpu_allowed_set", { on });
}

/**
 * Keep My notes so far for live meeting `job`, the meeting pill's. Resolves
 * `false`, with nothing written, when `job` is not the live meeting running.
 */
export function meetingLiveSetNotes(job: number, notes: string): Promise<boolean> {
  return invoke("meeting_live_set_notes", { job, notes });
}

/** The live meeting card's words. */
export function meetingLiveWords(): Promise<LiveWords> {
  return invoke("meeting_live_words");
}

/**
 * Mirrors `src-tauri::files::translation::Said`: a catalogue sentence from
 * `translate_words.rs`, with the languages its `{source}` and `{target}` name,
 * as BCP-47 codes. The page names them (`languageName`) and fills the
 * sentence; a sentence with neither ignores them.
 */
export interface TranslationSaid {
  text: string;
  source: string;
  target: string;
}

/** Mirrors `src-tauri::files::translation::TranslationWordsView`. */
export interface TranslationWords {
  heading: string;
  about: string;
  into: string;
  translate: string;
  stop: string;
  /** `{current}` and `{total}`. */
  progress: string;
  stopping: string;
  /** `{source}` and `{target}`. */
  made: string;
  out_of_date: string;
  save: string;
  /** `{path}`. */
  saved: string;
  copy: string;
  copied: string;
}

/** Mirrors `src-tauri::files::translation::TranslationOptionsView`. */
export interface TranslationOptions {
  /** The language a translation translates from, a BCP-47 code. */
  source: string;
  /** The languages the translator lists, as codes; empty with no translator. */
  languages: string[];
  /**
   * The listed languages that match the system's preferred languages, in the
   * system's order, without the language translated from: offered first.
   */
  preferred: string[];
  /** Why there is no translator at all, when there is not. */
  unavailable: TranslationSaid | null;
  words: TranslationWords;
}

/** Mirrors `src-tauri::files::translation::TranslationView`: the translated copy. */
export interface TranslationView {
  /** The meeting it translates, as `MeetingView.job`. */
  job: number;
  source: string;
  target: string;
  meeting: MeetingView;
  /** A turn of the original was corrected after this was translated. */
  out_of_date: boolean;
}

/** Mirrors `src-tauri::files::translation::TranslationProgressEvent`, on `translation-progress`. */
export interface TranslationProgress {
  /** The translation's own job, as `meetingTranslate` returned it. */
  job: number;
  done: number;
  of: number;
}

/** Mirrors `src-tauri::files::translation::TranslationFailedEvent`, on `translation-error`. */
export interface TranslationFailed {
  job: number;
  said: TranslationSaid;
}

/** Mirrors `src-tauri::files::translation::RunningTranslationView`. */
export interface RunningTranslation {
  job: number;
  target: string;
  stopping: boolean;
  progress: TranslationProgress | null;
}

/** What the page needs to offer a translation of the current meeting. */
export function meetingTranslationOptions(): Promise<TranslationOptions> {
  return invoke("meeting_translation_options");
}

/** Whether the current meeting can be translated into `target`: `null` when it can. */
export function meetingTranslationCheck(target: string): Promise<TranslationSaid | null> {
  return invoke("meeting_translation_check", { target });
}

/**
 * Translate the current meeting into `target`; returns the job. The copy
 * arrives as `meeting-translation`, a failure or a stop as
 * `translation-error`, progress as `translation-progress`. Stopped by
 * `meetingCancel`.
 */
export function meetingTranslate(target: string): Promise<number> {
  return invoke("meeting_translate", { target });
}

/** The translated copy kept beside the current meeting, if any. */
export function meetingTranslation(): Promise<TranslationView | null> {
  return invoke("meeting_translation");
}

/** The translation running, if any, for the page to show again when it opens. */
export function meetingRunningTranslation(): Promise<RunningTranslation | null> {
  return invoke("meeting_running_translation");
}

/** Put the translated copy's plain text on the clipboard. */
export function meetingCopyTranslation(): Promise<void> {
  return invoke("meeting_copy_translation");
}

/** Save the translated copy to Downloads as `format`; returns where it went. */
export function meetingSaveTranslation(format: string): Promise<string> {
  return invoke("meeting_save_translation", { format });
}

/** Mirrors `src-tauri::library::ListingView`: a meeting as the library lists it. */
export interface LibraryListing {
  id: number;
  started_ms: number;
  /** `null` while the meeting is still being made. */
  ended_ms: number | null;
  /** The meeting's own title, or the catalogue's name for an untitled one. */
  title: string;
  live: boolean;
  folder: string | null;
  /** The speakers as the page shows them, worded in Rust. */
  people: string[];
  has_summary: boolean;
  /** Macalla closed while it recorded, so its last part may be missing. */
  cut_short: boolean;
  /** Its voices were not told apart to its end: the list marks it, its page says why. */
  voices_lost: boolean;
}

/** Mirrors `src-tauri::library::LibraryMeetingView`: one meeting, whole. */
export interface LibraryMeeting {
  id: number;
  started_ms: number;
  ended_ms: number | null;
  title: string;
  live: boolean;
  folder: string | null;
  people: string[];
  turns: MeetingTurn[];
  /** The voice number of each turn, beside `turns`; `null` where none was told apart. */
  voices: (number | null)[];
  /** The meeting's speakers, by voice number, each with what it is shown as. */
  speakers: LibrarySpeaker[];
  notes: string;
  summary: MeetingPart[] | null;
  /** The notes now are not the notes the summary was written from. */
  summary_out_of_date: boolean;
  /** Who an action item can be given to, besides nobody. */
  owner_choices: LibraryOwnerChoice[];
  /** Macalla closed while it recorded, so its last part may be missing. */
  cut_short: boolean;
  /**
   * Why its voices were not told apart to its end, a sentence worded in Rust;
   * `null` when they were, or there were none to tell apart.
   */
  voices_lost: string | null;
  /** Where an imported meeting came from, a sentence worded in Rust; `null` for every other. */
  imported: string | null;
  /**
   * The meeting's transcript mark as this view was read, sent back with each
   * change to who spoke: a meeting changed since refuses it.
   */
  mark: string;
}

/** Mirrors `src-tauri::library::OwnerChoiceView`: one owner an action item can be given. */
export interface LibraryOwnerChoice {
  /** As the summary keeps it, and as it is passed back. */
  owner: string;
  /** As the page shows it, worded in Rust. */
  label: string;
}

/** Mirrors `src-tauri::library::SpeakerView`: one voice of a meeting. */
export interface LibrarySpeaker {
  voice: number;
  /** Its name, else "Speaker {n}", worded in Rust. */
  label: string;
  /** The person has named it. */
  named: boolean;
}

/**
 * Mirrors `src-tauri::library::LibraryWordsView`: the Meetings page's words,
 * and the sidebar's Start meeting button's (`meetings_words.rs`). `minutes`
 * carries the named placeholder `{count}`, for `fill`.
 */
export interface LibraryWords {
  /** How a live meeting's own speakers are named, to tell them apart. */
  you: string;
  others: string;
  /** Beside a meeting cut short in the list, and on its page. */
  cut_short_mark: string;
  cut_short: string;
  /** Beside a meeting in the list whose voices were not told apart. */
  voices_lost_mark: string;
  start: string;
  recording: string;
  today: string;
  yesterday: string;
  empty: string;
  /** The search field's placeholder and label. */
  search_field: string;
  /** Under the field: what can be typed besides words. */
  search_hint: string;
  /** In place of the list when a search finds nothing. */
  search_none: string;
  /** The chip on a meeting in no folder. */
  folder_add: string;
  /** The folder choice's name, as a screen reader says it. */
  folder_field: string;
  /** The choice that takes a meeting out of its folder. */
  folder_none: string;
  /** The choice that asks for a folder that does not exist yet. */
  folder_new: string;
  /** The new folder's name box, as a screen reader says it. */
  folder_name_field: string;
  folder_save: string;
  folder_cancel: string;
  /** Under a folder's name, which heads the library showing only that folder. */
  folder_lede: string;
  minutes: string;
  loading: string;
  gone: string;
  back: string;
  title_field: string;
  tab_transcript: string;
  tab_notes: string;
  tab_summary: string;
  tab_ask: string;
  ask_lede: string;
  ask_field: string;
  /** The most characters a question holds, as a number in text. */
  ask_max_chars: string;
  /** `{provider}`. */
  ask_with: string;
  ask_needs_provider: string;
  ask_suggest_decided: string;
  ask_suggest_agreed: string;
  ask_suggest_open: string;
  ask_suggest_dates: string;
  asking: string;
  /** Under an answer with points. */
  ask_quotes: string;
  /** `{provider}`, `{part}` and `{of}`. */
  asking_part: string;
  ask_library_heading: string;
  ask_library_lede: string;
  /** `{folder}` and `{count}`; the library's lede has `{count}` too. */
  ask_folder_lede: string;
  /** The most meetings a question is sent, as the data for `{count}`. */
  ask_max_meetings: string;
  /** `{meeting}`, `{quote}` and `{said}`. */
  ask_library_point_source: string;
  /** `{provider}`, `{meeting}` and `{of}`. */
  asking_meeting: string;
  /** `{question}`: a question waiting for the one being answered. */
  ask_next: string;
  /** `{meeting}`. */
  ask_read_one: string;
  no_transcript: string;
  notes_field: string;
  no_summary: string;
  summarise: string;
  /** `{provider}`. */
  summarise_with: string;
  summarising: string;
  summarising_part: string;
  summary_stop: string;
  follow_up: string;
  follow_up_lede: string;
  follow_up_none: string;
  follow_up_field: string;
  none: string;
  /** Above a summary written before the person's notes last changed. */
  summary_notes_changed: string;
  /** Above a summary written from only the start of notes that were too long. */
  notes_shortened: string;
  summary_quotes: string;
  key_points: string;
  decisions: string;
  action_items: string;
  copy: string;
  copied: string;
  delete: string;
  delete_ask: string;
  delete_confirm: string;
  delete_keep: string;
  /** Whole days the Trash keeps a meeting: the data for `{days}`. */
  trash_days: string;
  trash: string;
  /** `{days}`. */
  trash_lede: string;
  trash_empty: string;
  trash_left_one: string;
  /** `{days}`. */
  trash_left_many: string;
  trash_left_none: string;
  trash_restore: string;
  trash_delete_now: string;
  trash_delete_ask: string;
  trash_delete_confirm: string;
  trash_empty_button: string;
  trash_empty_ask: string;
  trash_empty_confirm: string;
  finish: string;
  discard: string;
  starting: string;
  stopping: string;
  speaker_edit: string;
  speaker_name_field: string;
  speaker_rename: string;
  speaker_cancel: string;
  speakers_hint: string;
  speaker_editing_hint: string;
  line_speaker: string;
  line_speaker_field: string;
  new_speaker: string;
  /** The owner choice's name, as a screen reader says it. */
  owner_field: string;
  /** The owner choice for nobody. */
  owner_none: string;
  /** The Import card: its heading, its sentence and its button. */
  import_heading: string;
  import_lede: string;
  import_button: string;
  /** Where an imported meeting's summary goes: `{provider}`. */
  import_summary_with: string;
  /** Said instead when no summary provider is chosen. */
  import_no_summary: string;
}

/** Mirrors `src-tauri::library::SeparationOfferView`. */
export interface SeparationOffer {
  /** The model's catalogue id: its state and progress are the models list's. */
  model: string;
  text: string;
  download: string;
}

/** The offer to download the speaker separation model, or `null` where there is none to make. */
export function librarySeparationOffer(): Promise<SeparationOffer | null> {
  return invoke("library_separation_offer");
}

/** The Meetings page's words. */
export function libraryWords(): Promise<LibraryWords> {
  return invoke("library_words");
}

/** Every meeting kept, newest first. */
export function libraryList(): Promise<LibraryListing[]> {
  return invoke("library_list");
}

/**
 * The meetings a search finds, newest first, as `libraryList` gives them.
 * `utcOffsetMinutes` is the person's, east of UTC, for `before:` and `after:`.
 */
export function librarySearch(query: string, utcOffsetMinutes: number): Promise<LibraryListing[]> {
  return invoke("library_search", { query, utcOffsetMinutes });
}

/** One meeting, whole; `null` when it is no longer kept. */
export function libraryMeeting(id: number): Promise<LibraryMeeting | null> {
  return invoke("library_meeting", { id });
}

/** Rename a meeting; a blank title gives it back its default one. */
export function libraryRename(id: number, title: string): Promise<boolean> {
  return invoke("library_rename", { id, title });
}

/** The folders there are, sorted without regard to case. */
export function libraryFolders(): Promise<string[]> {
  return invoke("library_folders");
}

/**
 * Move a meeting into a folder, or out of its folder with `null` or a blank
 * name. A name that matches a folder in any case joins that folder.
 */
export function librarySetFolder(id: number, folder: string | null): Promise<boolean> {
  return invoke("library_set_folder", { id, folder });
}

/** Keep what the person typed in My notes. */
export function librarySetNotes(id: number, notes: string): Promise<boolean> {
  return invoke("library_set_notes", { id, notes });
}

/**
 * Name speaker `voice` of a meeting; a blank name gives back its number, and a
 * name another speaker has merges the two. Says what happened, as a sentence
 * worded in Rust; `null` when the meeting is gone.
 */
export function libraryNameSpeaker(
  id: number,
  voice: number,
  name: string,
  mark: string,
): Promise<string | null> {
  return invoke("library_name_speaker", { id, voice, name, mark });
}

/**
 * Change who said line `line`, shown saying `before`: speaker `voice`, or
 * Others with `null`. Refused when the line no longer says `before`.
 */
export function librarySetLineSpeaker(
  id: number,
  line: number,
  before: string,
  voice: number | null,
  mark: string,
): Promise<boolean> {
  return invoke("library_set_line_speaker", { id, line, before, voice, mark });
}

/**
 * Give line `line`, shown saying `before`, a speaker of its own: the next
 * number after the highest. Refused when the line no longer says `before`.
 */
export function librarySetLineNewSpeaker(
  id: number,
  line: number,
  before: string,
  mark: string,
): Promise<boolean> {
  return invoke("library_set_line_new_speaker", { id, line, before, mark });
}

/** Move a meeting to the Trash, where it stays until the Trash's term is up. */
export function libraryDelete(id: number): Promise<void> {
  return invoke("library_delete", { id });
}

/** Mirrors `src-tauri::library::TrashedView`: a meeting in the Trash. */
export interface LibraryTrashed {
  id: number;
  started_ms: number;
  title: string;
  /** Whole days before it is erased; the page picks the sentence. */
  days_left: number;
}

/** The Trash, most recently deleted first. */
export function libraryTrash(): Promise<LibraryTrashed[]> {
  return invoke("library_trash");
}

/** Bring a meeting back from the Trash; `false` when it is not there. */
export function libraryRestore(id: number): Promise<boolean> {
  return invoke("library_restore", { id });
}

/** Erase one meeting for good. */
export function libraryDeleteForever(id: number): Promise<void> {
  return invoke("library_delete_forever", { id });
}

/** Erase everything in the Trash for good. */
export function libraryEmptyTrash(): Promise<void> {
  return invoke("library_empty_trash");
}

/**
 * Give action item `item` of summary part `part` an owner, one of the
 * meeting's `owner_choices`, or nobody with `null`. `quote` is the item's
 * quote as shown, so a summary written again since is refused and not
 * changed. `false` when the meeting is no longer kept; a refusal rejects
 * with one sentence.
 */
export function librarySetActionOwner(
  id: number,
  part: number,
  item: number,
  quote: string,
  owner: string | null,
): Promise<boolean> {
  return invoke("library_set_action_owner", { id, part, item, quote, owner });
}

/** Mirrors `src-tauri::library::ImportView`: what importing a transcript came to. */
export interface LibraryImport {
  /** The meeting: the one just kept, or the one that already had the file. */
  id: number;
  /** Kept just now, so the page starts its summary; `false` when it was there already. */
  kept: boolean;
  /** What the page says under the button, worded in Rust. */
  notice: string | null;
}

/**
 * Choose an Otter transcript in the system's file panel and import it as a
 * meeting; `null` if the person cancelled. Rust opens the panel, so only a
 * file the person chose is read.
 */
export function libraryImportTranscript(): Promise<LibraryImport | null> {
  return invoke("library_import_transcript");
}

/** Put a kept meeting's transcript on the clipboard, as text. */
export function libraryCopy(id: number): Promise<void> {
  return invoke("library_copy", { id });
}

/**
 * The draft follow-up for a kept meeting, made from its kept decisions and
 * actions and worded in Rust, or `null` when it has none (or the meeting is
 * gone). Rebuilt from the stored summary on every call.
 */
export function libraryFollowUp(id: number): Promise<string | null> {
  return invoke("library_follow_up", { id });
}

/** Put a kept meeting's follow-up draft on the clipboard. */
export function libraryCopyFollowUp(id: number): Promise<void> {
  return invoke("library_copy_follow_up", { id });
}

/** Mirrors `src-tauri::pill::PillWordsView`: the meeting pill's words. */
export interface PillWords {
  you: string;
  others: string;
  /** The open panel's accessible name. */
  recording: string;
  finish: string;
  /** The My notes field's label. */
  notes: string;
  notes_placeholder: string;
  /** The collapsed pill's accessible name and tooltip. */
  show_transcript: string;
  /** The open panel's close button's. */
  hide_transcript: string;
}

/** The meeting pill's words. */
export function pillWords(): Promise<PillWords> {
  return invoke("pill_words");
}

/** Open the meeting pill's panel in place; `pill-open` follows. */
export function pillOpen(): Promise<void> {
  return invoke("pill_open");
}

/** Collapse the meeting pill's panel; `pill-open` follows. */
export function pillCollapse(): Promise<void> {
  return invoke("pill_collapse");
}

/**
 * Move the collapsed pill along its edge, `dy` points from where the drag
 * began; `done` on release, which remembers the height on this screen.
 */
export function pillDrag(dy: number, done: boolean): Promise<void> {
  return invoke("pill_drag", { dy, done });
}
