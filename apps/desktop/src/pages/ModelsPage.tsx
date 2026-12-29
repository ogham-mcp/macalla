// SPDX-License-Identifier: MIT
import { Fragment, useEffect, useRef, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import {
  cleanupChoose,
  poolModels,
  modelCancel,
  modelsDir,
  modelDownload,
  modelRemove,
  modelsList,
  modelsOverview,
  notesModelChoose,
  notesModelCopy,
  openrouterModels,
  providerKeyRemove,
  providerKeySave,
  serverModels,
  transcriptionChoose,
  cleanTranscript,
  cleanTranscriptSet,
  gpuAllowed,
  gpuAllowedSet,
  revealPath,
  type CleanupChoiceView,
  type PoolModelView,
  type PoolModelsView,
  type PoolProviderView,
  type CleanupOptionView,
  type MeasuredCleanupView,
  type ModelsOverview,
  type NotesModelRowView,
  type NotesModelView,
  type OpenedStatusView,
  type OpenRouterTranscriptionOfferView,
  type ProviderKeyView,
  type ProviderKeysView,
  type ServerModelsView,
  type TranscriptionOptionView,
  type TranscriptionStatus,
  type ModelError,
  type ModelProgress,
  type ModelView,
  type Gpu,
  type CleanTranscriptView,
  type ReplacedModelView,
  type SpeakerSeparationView,
} from "../commands";

/** Which card the Models page should land on, set by the Engine and
 * Enhancement cards' buttons and consumed once by {@link ModelsView}. */
export type ModelsTarget = "transcription" | "enhancement" | null;

function transcriptionStatusLabel(status: TranscriptionStatus, detail: string | null): string {
  switch (status) {
    case "ready":
      return "Ready";
    case "not-compiled-in":
      return "Not compiled in";
    case "needs-download":
      return "Needs a download";
    case "needs-key":
      return "Add a key under Providers to use this.";
    case "key-store-unavailable":
      // Same plain sentence the Providers card's banner uses -- the raw OS
      // reason alone reads like a crash, not a fact about this machine.
      return `Macalla can't read the Keychain right now, so this can't be used.${detail ? ` (${detail})` : ""}`;
    case "key-unreadable":
    case "unavailable":
      return detail ?? "Not available";
  }
}

/** Words wrong across the everyday, technical and clinical clips, before the
 * dictionary. Up to 4%
 * five dots, 8% four, 12% three, more than that two; nobody measured gets
 * none. The one mapping function every accuracy mark on this page shares. */
function sttDots(wrong: readonly number[] | null, clipWords: number): number {
  if (!wrong) {
    return 0;
  }
  const p = wrong.reduce((a, b) => a + b, 0) / clipWords;
  return p <= 0.04 ? 5 : p <= 0.08 ? 4 : p <= 0.12 ? 3 : 2;
}

/** The everyday, technical and clinical clips a local engine or a named
 * provider is measured on (docs/benchmarks.md). OpenRouter's own offers
 * carry their own clip word count instead, since a model's `measured` there
 * can be another maker's own run. */
const CLIP_WORDS = 174;

function Pips({ wrong, clipWords = CLIP_WORDS }: { wrong: readonly number[] | null; clipWords?: number }) {
  const n = sttDots(wrong, clipWords);
  if (!n) {
    return <span className="pips-na">not measured</span>;
  }
  const sum = (wrong ?? []).reduce((a, b) => a + b, 0);
  const title = `Measured: ${sum} words wrong of ${clipWords}, before the dictionary`;
  return (
    <span className="pips" role="img" aria-label={`Accuracy ${n} of 5`} title={title}>
      {[1, 2, 3, 4, 5].map((i) => (
        <i key={i} className={i <= n ? "on" : undefined} />
      ))}
    </span>
  );
}

/** Right out of 20 fixtures, cleanup accuracy: mirrors the mockup's
 * `cleanDots` -- 18 or more of 20 five dots, 16-17 four, 13-15 three, fewer
 * two. A different scale from `sttDots`: 20 cleanup fixtures, not 174
 * transcription words. */
function cleanDots(right: number): number {
  return right >= 18 ? 5 : right >= 16 ? 4 : right >= 13 ? 3 : 2;
}

function CleanupPips({ measured }: { measured: MeasuredCleanupView | null }) {
  if (!measured) {
    return <span className="pips-na">not measured</span>;
  }
  const n = cleanDots(measured.right);
  const title = `Measured on ${measured.machine}: right ${measured.right} of ${measured.of}`;
  return (
    <span className="pips" role="img" aria-label={`Accuracy ${n} of 5`} title={title}>
      {[1, 2, 3, 4, 5].map((i) => (
        <i key={i} className={i <= n ? "on" : undefined} />
      ))}
    </span>
  );
}

/** The brand mark's geometry, cropped to the trail. Rendered once per page that uses
 * `RouteMark`; `<use href="#trail">` finds it by id wherever it sits in the
 * document. */
function RouteSymbol() {
  return (
    <svg width="0" height="0" style={{ position: "absolute" }} aria-hidden="true">
      <defs>
        <symbol id="trail" viewBox="0 0 820 512">
          <circle cx="196" cy="256" r="196" className="route-src" />
          <circle cx="484" cy="256" r="104" className="route-echo" style={{ opacity: "var(--m-e1, 1)" }} />
          <circle cx="658" cy="256" r="62" className="route-echo" style={{ opacity: "calc(0.6 * var(--m-e2, 1))" }} />
          <circle cx="772" cy="256" r="34" className="route-echo" style={{ opacity: "calc(0.32 * var(--m-e3, 1))" }} />
        </symbol>
      </defs>
    </svg>
  );
}

/** Where words go: the dot alone for `"mac"`, the whole trail for
 * `"provider"`. */
function RouteMark({ to, label }: { to: "mac" | "provider"; label: string }) {
  return (
    <span className="route" data-to={to}>
      <svg aria-hidden="true">
        <use href="#trail" />
      </svg>
      {label}
    </span>
  );
}

/** A model row's line while its file is checked, and while it is prepared. */
export const CHECKING_FILE = "Checking the file…";
export const PREPARING = "Preparing the model for this computer…";

/**
 * What a model row says, and the button it offers, while the file is on its
 * way or partly here: shared by the engine rows and the Speaker separation
 * row, so both say it the same way. `null` when the file is neither.
 */
export function downloadingState(
  model: ModelView,
  progress: ModelProgress | null,
  button: (label: string, run: () => Promise<void>) => React.ReactNode,
): { state: string; action: React.ReactNode } | null {
  if (progress?.phase === "reconnecting") {
    return {
      state: `The connection stalled. Reconnecting, ${Math.floor(progress.bytes / 1_000_000)} of ${model.megabytes} MB…`,
      action: button("Cancel", () => modelCancel(model.id)),
    };
  }
  if (progress || model.state === "downloading") {
    const bytes = progress?.bytes ?? model.bytes;
    const total = progress?.total ?? model.megabytes * 1_000_000;
    const pct = total > 0 ? Math.floor((bytes * 100) / total) : 0;
    return {
      state: `Downloading, ${Math.floor(bytes / 1_000_000)} of ${model.megabytes} MB (${pct}%)`,
      action: button("Cancel", () => modelCancel(model.id)),
    };
  }
  if (model.state === "partial") {
    return {
      state: `Partly downloaded, ${Math.floor(model.bytes / 1_000_000)} of ${model.megabytes} MB.`,
      action: button("Resume", () => modelDownload(model.id)),
    };
  }
  return null;
}

/**
 * One local engine on the Transcription card: its name, the line on what it
 * is good and weak at, its accuracy dots, where it stands, and the actions
 * that fit. Moved here from the old Engine card verbatim -- every behaviour
 * (download progress, reconnecting, preparing, resume, cancel, remove) is
 * unchanged, only reading from `modelsOverview` and choosing through
 * `transcriptionChoose` rather than the two engine-only commands this page
 * replaced.
 */
function LocalEngineRow({
  option,
  isPreview,
  model,
  progress,
  preparing,
  busy,
  runChoice,
  onChange,
}: {
  option: TranscriptionOptionView;
  /** This is the on-device engine showing the live preview while a cloud
   * provider transcribes the whole recording -- not "in use" for the
   * dictation's own text, but not idle either. */
  isPreview: boolean;
  model: ModelView | null;
  progress: ModelProgress | null;
  preparing: boolean;
  /** A choose is already in flight somewhere on the page -- disables every
   * Use button, not just this row's, so two overlapping chooses can never
   * race each other's write to the stored choice. */
  busy: boolean;
  runChoice: (run: () => Promise<void>) => Promise<void>;
  onChange: () => void;
}) {
  const [error, setError] = useState<string | null>(null);
  // Preparing can take a while for a large model, and a bare "Preparing…"
  // stops meaning anything after a few seconds. Say what it is doing once
  // it has run long enough to need saying.
  const isPreparing = progress?.phase === "preparing" || (preparing && option.chosen);
  const [preparingLong, setPreparingLong] = useState(false);
  useEffect(() => {
    if (!isPreparing) {
      setPreparingLong(false);
      return;
    }
    const timer = window.setTimeout(() => setPreparingLong(true), 3000);
    return () => window.clearTimeout(timer);
  }, [isPreparing]);
  const act = (run: () => Promise<void>) => {
    setError(null);
    runChoice(run)
      .then(onChange)
      .catch((e: unknown) => setError(String(e)));
  };
  const button = (label: string, run: () => Promise<void>, disabled = false) => (
    <button
      key={label}
      type="button"
      className="button"
      disabled={disabled}
      onClick={() => act(run)}
    >
      {label}
    </button>
  );
  let state: string | null = null;
  const actions: React.ReactNode[] = [];
  const downloading = model ? downloadingState(model, progress, button) : null;
  if (progress?.phase === "verifying") {
    state = CHECKING_FILE;
  } else if (isPreparing) {
    state = preparingLong
      ? `Loading ${option.name} into memory; this can take a moment.`
      : PREPARING;
  } else if (downloading) {
    state = downloading.state;
    actions.push(downloading.action);
  } else if (model && model.state === "absent" && option.status === "needs-download") {
    actions.push(button("Download", () => modelDownload(model.id)));
  } else if (option.status === "ready") {
    // The live-preview engine gets Use too: choosing it drops the cloud
    // provider and dictates on this engine alone. Remove stays off it while
    // it shows the preview.
    if (!option.chosen) {
      actions.push(
        button("Use", () => transcriptionChoose({ source: "local", id: option.id }), busy),
      );
    }
    if (!option.chosen && !isPreview) {
      if (model) {
        actions.push(button("Remove", () => modelRemove(model.id)));
      }
    }
  } else {
    state = transcriptionStatusLabel(option.status, option.detail);
  }
  return (
    <li className="engine-row">
      <div className="item-text">
        <span className="item-name">
          {option.name}
          {option.chosen && <span className="engine-in-use"> · in use</span>}
          {!option.chosen && isPreview && <span className="engine-in-use"> · live preview</span>}
        </span>
        <span className="item-status">{option.blurb}</span>
        <Pips wrong={option.measured_words_wrong} />
        {state && <span className="item-status">{state}</span>}
        {error && <span className="card-error">{error}</span>}
      </div>
      {actions.length > 0 && <div className="row-actions">{actions}</div>}
    </li>
  );
}

/**
 * A model Macalla no longer offers whose file is still on this computer: its
 * name and Rust's sentence. While it is still the engine in use, the row
 * offers its replacement's Download, and follows that download as the
 * replacement's own row does; otherwise it offers Remove. Never Use. Its words
 * come from Rust; the buttons' labels are the page's own, as on the other rows.
 */
function ReplacedModelRow({
  row,
  replacement,
  progress,
  onChange,
}: {
  row: ReplacedModelView;
  /** The replacement's download state, joined by `row.replacement`. */
  replacement: ModelView | null;
  progress: ModelProgress | null;
  onChange: () => void;
}) {
  const [error, setError] = useState<string | null>(null);
  const act = (run: () => Promise<void>) => {
    setError(null);
    run()
      .then(onChange)
      .catch((e: unknown) => setError(String(e)));
  };
  const button = (label: string, run: () => Promise<void>) => (
    <button key={label} type="button" className="button" onClick={() => act(run)}>
      {label}
    </button>
  );
  let state: string | null = null;
  let action: React.ReactNode = null;
  if (row.action === "remove") {
    action = button("Remove", () => modelRemove(row.model));
  } else if (progress?.phase === "verifying") {
    state = CHECKING_FILE;
  } else if (progress?.phase === "preparing") {
    state = PREPARING;
  } else {
    const downloading = replacement ? downloadingState(replacement, progress, button) : null;
    if (downloading) {
      state = downloading.state;
      action = downloading.action;
    } else if (replacement?.state !== "installed") {
      // Once it is here, dictation switches to it and the row offers Remove.
      action = button("Download", () => modelDownload(row.replacement));
    }
  }
  return (
    <li className="engine-row">
      <div className="item-text">
        <span className="item-name">
          {row.name}
          {row.action === "download" && <span className="engine-in-use"> · in use</span>}
        </span>
        <span className="item-status">{row.line}</span>
        {state && <span className="item-status">{state}</span>}
        {error && <span className="card-error">{error}</span>}
      </div>
      {action && <div className="row-actions">{action}</div>}
    </li>
  );
}

/** Options under their maker's heading, in the order the registry lists them. */
function byGroup<T extends { group: string }>(items: T[]): [string, T[]][] {
  const groups = new Map<string, T[]>();
  for (const item of items) {
    groups.set(item.group, [...(groups.get(item.group) ?? []), item]);
  }
  return Array.from(groups.entries());
}

/** Price lines, plain copy from each provider's published pricing. */
const PROVIDER_PRICES: Record<string, string> = {
  openai: "Transcription $0.0045 a minute; Enhancement priced per token",
  anthropic: "Enhancement priced per token",
  gemini: "Transcription about $0.005 a minute; Enhancement priced per token",
  mistral: "Transcription $0.0035 to $0.004 a minute; Enhancement priced per token",
  "ollama-cloud": "Priced per token, with a surcharge 12:00 to 18:00 UTC on weekdays",
  openrouter: "Priced per model; each reply reports its cost",
  elevenlabs: "Billed by the hour of audio",
  cohere: "Trial keys are free, five requests a minute",
};

/** A provider's default transcription model and blurb, from the mockup's
 * CLOUD_STT table. OpenRouter is not here: it has no single default model,
 * which is the whole point of its own "Choose model" row. */
const CLOUD_STT: Record<string, { model: string; blurb: string }> = {
  openai: {
    model: "gpt-transcribe",
    blurb: "Uses your Dictionary. Your text arrives shortly after you stop dictating.",
  },
  gemini: {
    model: "gemini-3.5-transcribe",
    blurb: "Uses your Dictionary. Your text takes several seconds to arrive after you stop dictating.",
  },
  mistral: {
    model: "voxtral-mini-transcribe-3",
    blurb: "Uses your Dictionary. Your text arrives shortly after you stop dictating.",
  },
  elevenlabs: {
    model: "scribe_v3",
    blurb:
      "Uses your Dictionary, which ElevenLabs charges extra for: see elevenlabs.io/pricing/api. Your text arrives shortly after you stop dictating.",
  },
  cohere: {
    model: "cohere-transcribe-2.0",
    blurb:
      "Your Dictionary corrects its text afterwards; your terms are not sent to Cohere. Your text arrives shortly after you stop dictating.",
  },
};

function providerNames(names: string[]): string {
  return names.length < 2 ? names.join("") : `${names.slice(0, -1).join(", ")} and ${names[names.length - 1]}`;
}

/** The wire kind ("text" / "transcription") as a person reads it. */
function kindLabel(kind: string): string {
  switch (kind) {
    case "text":
      return "Enhancement";
    case "transcription":
      return "Transcription";
    default:
      return kind;
  }
}

/** One line collapsing every provider that offers transcription but has no
 * saved key yet, with a link back to the Providers card. */
function CollapsedProvidersLine({ names, onJump }: { names: string[]; onJump: () => void }) {
  if (names.length === 0) {
    return null;
  }
  const verb = names.length === 1 ? "also transcribes" : "also transcribe";
  return (
    <p className="more-line">
      {providerNames(names)} {verb}.{" "}
      <button type="button" className="link" onClick={onJump}>
        Add a key under Providers
      </button>
      .
    </p>
  );
}

/** One provider with a saved key, under Transcription's "Your providers"
 * group: name, default model, blurb, dots and Use. */
function ProviderTranscriptionRow({
  option,
  busy,
  runChoice,
  onChange,
}: {
  option: TranscriptionOptionView;
  busy: boolean;
  runChoice: (run: () => Promise<void>) => Promise<void>;
  onChange: () => void;
}) {
  const [error, setError] = useState<string | null>(null);
  const info = CLOUD_STT[option.id];
  const models = option.models;
  // The model running now when this row is chosen: the stored one, or the
  // provider's default (first) when the choice carries none.
  const running = option.chosen ? (option.model ?? models[0]?.id ?? null) : null;
  const [picked, setPicked] = useState<string | null>(running ?? models[0]?.id ?? null);
  const pickedModel = models.find((m) => m.id === picked) ?? null;
  const use = () => {
    setError(null);
    // The default goes as no model, so a later change of default reaches it.
    const model = picked && picked !== models[0]?.id ? picked : undefined;
    runChoice(() => transcriptionChoose({ source: "provider", id: option.id, model }))
      .then(onChange)
      .catch((e: unknown) => setError(String(e)));
  };
  const shownModel = models.length > 0 ? picked : info?.model;
  const canUse = !option.chosen || (models.length > 0 && picked !== running);
  return (
    <li className="engine-row">
      <div className="item-text">
        <span className="item-name">
          {option.name}
          {shownModel && shownModel !== option.name && ` · ${shownModel}`}
          {option.chosen && picked === running && <span className="engine-in-use"> · in use</span>}
        </span>
        <span className="item-status">{info?.blurb ?? ""}</span>
        {models.length < 2 && (
          <Pips wrong={pickedModel?.measured_words_wrong ?? option.measured_words_wrong} />
        )}
        {models.length > 1 && (
          <div className="or-picker">
            {models.map((m) => (
              <label key={m.id} className="or-option">
                <input
                  type="radio"
                  name={`${option.id}-transcription-model`}
                  value={m.id}
                  checked={picked === m.id}
                  onChange={() => setPicked(m.id)}
                />
                <span>
                  {m.name}
                  <span className="or-sub">{m.id}</span>
                </span>
                <Pips wrong={m.measured_words_wrong} />
              </label>
            ))}
          </div>
        )}
        {error && <span className="card-error">{error}</span>}
      </div>
      {canUse && (
        <div className="row-actions">
          <button type="button" className="button" disabled={busy} onClick={use}>
            Use
          </button>
        </div>
      )}
    </li>
  );
}

/** OpenRouter's transcription row: collapsed it just says how many models
 * are behind the key; "Choose model" expands the list, fetched from
 * OpenRouter's own listing and grouped by maker. */
function OpenRouterTranscriptionRow({
  option,
  busy,
  runChoice,
  onChange,
}: {
  option: TranscriptionOptionView;
  busy: boolean;
  runChoice: (run: () => Promise<void>) => Promise<void>;
  onChange: () => void;
}) {
  const [open, setOpen] = useState(false);
  const [offers, setOffers] = useState<OpenRouterTranscriptionOfferView[] | null>(null);
  const [loading, setLoading] = useState(false);
  const [loadError, setLoadError] = useState<string | null>(null);
  // Seeded from the stored choice's own model id, when this row is the one
  // chosen -- reopening the page (or re-rendering after a Use elsewhere)
  // must not lose track of which OpenRouter model is actually running.
  const [model, setModel] = useState<string | null>(option.model);
  const [useError, setUseError] = useState<string | null>(null);

  const load = (refresh: boolean) => {
    setLoading(true);
    setLoadError(null);
    openrouterModels("transcription", refresh)
      .then((view) => {
        if (view.kind === "transcription") {
          setOffers(view.offers);
        }
      })
      .catch((e: unknown) => setLoadError(String(e)))
      .finally(() => setLoading(false));
  };

  const toggle = () => {
    const next = !open;
    setOpen(next);
    if (next && offers === null) {
      load(false);
    }
  };

  const use = () => {
    if (!model) {
      return;
    }
    setUseError(null);
    runChoice(() => transcriptionChoose({ source: "provider", id: "openrouter", model }))
      .then(onChange)
      .catch((e: unknown) => setUseError(String(e)));
  };

  const groups = byGroup(
    (offers ?? []).map((offer) => ({ ...offer, group: offer.name.split(":")[0] })),
  );

  return (
    <li className="engine-row or-row">
      <div className="item-text">
        <span className="item-name">
          OpenRouter
          {model && ` · ${model}`}
          {option.chosen && <span className="engine-in-use"> · in use</span>}
        </span>
        <span className="item-status">
          Many transcription models with one key; choose one. Marks show only for models Macalla
          measured.
        </span>
        {useError && <span className="card-error">{useError}</span>}
      </div>
      <div className="row-actions">
        {model && !option.chosen && (
          <button type="button" className="button" disabled={busy} onClick={use}>
            Use
          </button>
        )}
        <button type="button" className="button" onClick={toggle}>
          {open ? "Hide list" : "Choose model"}
        </button>
      </div>
      {open && (
        <div className="or-picker">
          {loading && <p className="card-meta">Loading…</p>}
          {loadError && <p className="card-error">{loadError}</p>}
          {offers && (
            <>
              <div className="or-meta">
                <span>From OpenRouter's own listing.</span>
                <button type="button" className="link" onClick={() => load(true)}>
                  Refresh
                </button>
              </div>
              {groups.map(([maker, models]) => (
                <div key={maker}>
                  <div className="pool-provider">{maker}</div>
                  {models.map((offer) => (
                    <label key={offer.id} className="or-option">
                      <input
                        type="radio"
                        name="openrouter-transcription-model"
                        value={offer.id}
                        checked={model === offer.id}
                        onChange={() => setModel(offer.id)}
                      />
                      <span>
                        {offer.name.split(": ").slice(1).join(": ")}
                        {offer.also_runs_locally && <span className="kind">Also runs locally</span>}
                        {offer.name.split(": ").slice(1).join(": ") !== offer.id && (
                          <span className="or-sub">{offer.id}</span>
                        )}
                      </span>
                      <Pips
                        wrong={offer.measured?.words_wrong ?? null}
                        clipWords={
                          offer.measured
                            ? offer.measured.clip_words.reduce((a, b) => a + b, 0)
                            : CLIP_WORDS
                        }
                      />
                    </label>
                  ))}
                </div>
              ))}
            </>
          )}
        </div>
      )}
    </li>
  );
}

/**
 * Provider keys, in one place. Only providers with a saved key appear under
 * Transcription; add one here and it appears there.
 */
function ProvidersCard({
  keys,
  onChange,
  cardRef,
}: {
  keys: ProviderKeysView;
  onChange: () => void;
  cardRef: React.RefObject<HTMLElement | null>;
}) {
  const [adding, setAdding] = useState("");
  const [addKey, setAddKey] = useState("");
  const [addBusy, setAddBusy] = useState(false);
  const [addError, setAddError] = useState<string | null>(null);
  const [replacing, setReplacing] = useState<string | null>(null);
  const [replaceKey, setReplaceKey] = useState("");
  const [replaceBusy, setReplaceBusy] = useState(false);
  const [replaceError, setReplaceError] = useState<string | null>(null);
  const [removeError, setRemoveError] = useState<string | null>(null);

  const keyed = keys.providers.filter((p) => p.saved);
  const unreadable = keys.providers.filter((p) => !p.saved && p.error);
  const missing = keys.providers.filter((p) => !p.saved && !p.error);

  useEffect(() => {
    if (missing.length > 0 && !missing.some((p) => p.id === adding)) {
      setAdding(missing[0].id);
    }
  }, [keys, adding, missing]);

  const saveNew = () => {
    setAddBusy(true);
    setAddError(null);
    providerKeySave(adding, addKey)
      .then(() => {
        setAddKey("");
        onChange();
      })
      .catch((e: unknown) => setAddError(String(e)))
      .finally(() => setAddBusy(false));
  };

  const saveReplace = (id: string) => {
    setReplaceBusy(true);
    setReplaceError(null);
    providerKeySave(id, replaceKey)
      .then(() => {
        setReplacing(null);
        setReplaceKey("");
        onChange();
      })
      .catch((e: unknown) => setReplaceError(String(e)))
      .finally(() => setReplaceBusy(false));
  };

  const remove = (id: string) => {
    setRemoveError(null);
    providerKeyRemove(id).then(onChange).catch((e: unknown) => setRemoveError(String(e)));
  };

  return (
    <section className="card" ref={cardRef}>
      <h2>Providers</h2>
      <p>
        Add a provider's key once, and it appears under Transcription. Keys stay in this machine's
        Keychain and are never shown again.
      </p>
      {keys.store_unavailable && (
        <p className="banner">
          Macalla can't read the Keychain right now, so no key can be added or used. (
          {keys.store_unavailable})
        </p>
      )}
      {removeError && <p className="card-error">{removeError}</p>}
      {keyed.length > 0 && (
        <ul className="engine-list">
          {keyed.map((p) => (
            <li className="engine-row" key={p.id}>
              <div className="item-text">
                <span className="item-name">
                  {p.name}
                  {p.kinds.map((k) => (
                    <span key={k} className="kind">
                      {kindLabel(k)}
                    </span>
                  ))}
                  <span className="chip">In Keychain</span>
                </span>
                <span className="item-status">{PROVIDER_PRICES[p.id] ?? ""}</span>
                {replacing === p.id && (
                  <div className="row-actions">
                    <input
                      className="field"
                      type="password"
                      autoComplete="off"
                      value={replaceKey}
                      onChange={(e) => setReplaceKey(e.target.value)}
                      placeholder={`Paste a new ${p.name} key`}
                    />
                    <button
                      type="button"
                      className="button"
                      disabled={replaceBusy || replaceKey.trim() === ""}
                      onClick={() => saveReplace(p.id)}
                    >
                      Save to Keychain
                    </button>
                    <button
                      type="button"
                      className="button"
                      onClick={() => {
                        setReplacing(null);
                        setReplaceKey("");
                      }}
                    >
                      Cancel
                    </button>
                  </div>
                )}
                {replacing === p.id && replaceError && <span className="card-error">{replaceError}</span>}
              </div>
              {replacing !== p.id && (
                <div className="row-actions">
                  <button
                    type="button"
                    className="button"
                    onClick={() => {
                      setReplacing(p.id);
                      setReplaceKey("");
                      setReplaceError(null);
                    }}
                  >
                    Replace
                  </button>
                  <button type="button" className="button" onClick={() => remove(p.id)}>
                    Remove
                  </button>
                </div>
              )}
            </li>
          ))}
        </ul>
      )}
      {unreadable.length > 0 && (
        <ul className="engine-list">
          {unreadable.map((p) => (
            <li className="engine-row" key={p.id}>
              <div className="item-text">
                <span className="item-name">{p.name}</span>
                <span className="card-error">{p.error}</span>
              </div>
            </li>
          ))}
        </ul>
      )}
      {!keys.store_unavailable && missing.length > 0 && (
        <div className="add-provider">
          {keyed.length === 0 && (
            <p className="card-meta">No provider keys yet. Everything below runs on this machine.</p>
          )}
          <label className="setting-row">
            <span>Provider</span>
            <select className="select" value={adding} onChange={(e) => setAdding(e.target.value)}>
              {missing.map((p) => (
                <option key={p.id} value={p.id}>
                  {`${p.name} · ${p.kinds.map(kindLabel).join(" and ")}`}
                </option>
              ))}
            </select>
          </label>
          <label className="setting-row">
            <span>Key</span>
            <input
              className="field"
              type="password"
              autoComplete="off"
              value={addKey}
              onChange={(e) => setAddKey(e.target.value)}
              placeholder="Paste the key"
            />
            <button
              type="button"
              className="button"
              disabled={addBusy || addKey.trim() === ""}
              onClick={saveNew}
            >
              Save to Keychain
            </button>
          </label>
          {addError && <p className="card-error">{addError}</p>}
          <p className="card-meta">{PROVIDER_PRICES[adding] ?? ""}</p>
        </div>
      )}
    </section>
  );
}

/** The model's own clean transcript, under the engine in use, shown only
 * when that engine offers one. Keyed by the chosen engine where it is drawn,
 * so choosing another engine asks again. */
function CleanTranscriptSwitch() {
  const [view, setView] = useState<CleanTranscriptView | null>(null);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    cleanTranscript()
      .then(setView)
      .catch(() => undefined);
  }, []);

  const change = (on: boolean) => {
    setError(null);
    cleanTranscriptSet(on)
      .then(() => cleanTranscript())
      .then(setView)
      .catch((e: unknown) => setError(String(e)));
  };

  if (!view?.offered) return null;
  return (
    <>
      <label className="setting-row">
        <input type="checkbox" checked={view.on} onChange={(e) => change(e.target.checked)} />
        <span>{view.label}</span>
      </label>
      <p className="card-meta">{view.about}</p>
      {error && <p className="card-error">{error}</p>}
    </>
  );
}

/** What is transcribing right now, and, when it is a provider, what shows
 * the words while the person is still speaking. */
function InUseCard({
  chosen,
  previewName,
  inUse,
  preparing,
}: {
  chosen: TranscriptionOptionView | null;
  previewName: string | null;
  /** What dictation actually opened with; `null` before the first open, in
   * which case `chosen` (the stored choice) is shown with no caveat. */
  inUse: OpenedStatusView | null;
  /** A dictation just asked to open is still loading, so `inUse` may
   * already be stale for it. */
  preparing: boolean;
}) {
  return (
    <section className="card">
      <h2>In use</h2>
      {chosen ? (
        <dl className="in-use">
          <dt>Transcription</dt>
          <dd>
            <b>
              {chosen.name}
              {chosen.model && ` · ${chosen.model}`}
            </b>
            <RouteMark
              to={chosen.source === "provider" ? "provider" : "mac"}
              label={chosen.source === "provider" ? `Sent to ${chosen.name}` : "Local"}
            />
            {chosen.source === "provider" && (
              <span className="card-meta">
                {previewName
                  ? `${previewName} shows the words as you speak.`
                  : "Apple Speech shows the words as you speak."}
              </span>
            )}
          </dd>
        </dl>
      ) : (
        <p className="card-meta">Loading…</p>
      )}
      {chosen && <CleanTranscriptSwitch key={`${chosen.source}:${chosen.id}`} />}
      {/* Outside the `chosen` branch: the stored transcription id can
       * match no option at all (a provider or a local engine not in
       * this build), leaving `chosen` `null` and the card showing
       * "Loading…" forever -- the fallback reason still belongs on the
       * page then, since it is the only place a person would see it. */}
      {!preparing && inUse?.transcription_reason && (
        <p className="card-error">{inUse.transcription_reason}</p>
      )}
    </section>
  );
}

/** The models directory path, able to wrap only after a separator ("/",
 * or "\\" on Windows). A plain string either overflows the card or (with
 * `overflow-wrap: anywhere`) breaks mid-word inside a folder name; a `<wbr>`
 * after each separator gives the browser a wrap point there and nowhere
 * else. */
function PathWithBreaks({ path }: { path: string }) {
  // Each piece keeps its trailing separator, if it has one. Spaces become
  // no-break spaces, so "Application Support" does not wrap in the middle
  // either; the text is for reading, and "Show in Finder" opens the folder.
  const pieces = (path.match(/[^/\\]*[/\\]|[^/\\]+$/g) ?? [path]).map((piece) =>
    piece.replace(/ /g, "\u00a0"),
  );
  return (
    <>
      {pieces.map((piece, i) => (
        <Fragment key={i}>
          {piece}
          {i < pieces.length - 1 && <wbr />}
        </Fragment>
      ))}
    </>
  );
}

/**
 * Transcription: the local engines (moved here from the old Engine card),
 * every provider with a saved key, and OpenRouter's own row.
 */
function TranscriptionCard({
  local,
  providers,
  openrouter,
  compiledIn,
  previewId,
  models,
  replaced,
  dir,
  progress,
  preparing,
  busy,
  runChoice,
  onChange,
  onJumpToProviders,
  cardRef,
}: {
  local: TranscriptionOptionView[];
  providers: TranscriptionOptionView[];
  openrouter: TranscriptionOptionView | null;
  compiledIn: boolean;
  previewId: string;
  models: ModelView[];
  replaced: ReplacedModelView[];
  dir: string | null;
  progress: Record<string, ModelProgress>;
  preparing: boolean;
  busy: boolean;
  runChoice: (run: () => Promise<void>) => Promise<void>;
  onChange: () => void;
  onJumpToProviders: () => void;
  cardRef: React.RefObject<HTMLElement | null>;
}) {
  const ready = providers.filter((p) => p.status === "ready");
  const keyless = providers.filter((p) => p.status !== "ready");
  const openrouterReady = openrouter?.status === "ready";
  const missingNames = [
    ...keyless.map((p) => p.name),
    ...(openrouter && !openrouterReady ? [openrouter.name] : []),
  ];
  const previewName = local.find((e) => e.id === previewId)?.name ?? "Apple Speech";

  return (
    <section className="card" ref={cardRef}>
      <h2>Transcription</h2>
      <p>One engine turns your voice into text. Choosing another replaces it.</p>
      <h3 className="engine-group-name">Local</h3>
      <ul className="engine-list">
        {local.map((option) => (
          <LocalEngineRow
            key={option.id}
            option={option}
            isPreview={previewId === option.id && !option.chosen}
            model={models.find((m) => m.id === option.model) ?? null}
            progress={option.model ? (progress[option.model] ?? null) : null}
            preparing={preparing}
            busy={busy}
            runChoice={runChoice}
            onChange={onChange}
          />
        ))}
        {replaced.map((row) => (
          <ReplacedModelRow
            key={row.model}
            row={row}
            replacement={models.find((m) => m.id === row.replacement) ?? null}
            progress={progress[row.replacement] ?? null}
            onChange={onChange}
          />
        ))}
      </ul>
      {dir && (
        <p className="model-dir">
          Models are kept in{" "}
          <code>
            <PathWithBreaks path={dir} />
          </code>
          .{" "}
          <button type="button" className="link" onClick={() => revealPath(dir)}>
            Show in Finder
          </button>
        </p>
      )}
      {!compiledIn ? (
        <p className="more-line">
          This copy of Macalla was built without cloud transcription, so only local engines are
          available.
        </p>
      ) : (
        <>
          {ready.length > 0 && (
            <>
              <h3 className="engine-group-name">Your providers</h3>
              <p className="card-meta">
                The whole recording goes to the provider when you stop dictating. {previewName}{" "}
                still shows your words while you speak.
              </p>
              <ul className="engine-list">
                {ready.map((option) => (
                  <ProviderTranscriptionRow
                    key={option.id}
                    option={option}
                    busy={busy}
                    runChoice={runChoice}
                    onChange={onChange}
                  />
                ))}
              </ul>
            </>
          )}
          {openrouterReady && openrouter && (
            <ul className="engine-list">
              <OpenRouterTranscriptionRow
                option={openrouter}
                busy={busy}
                runChoice={runChoice}
                onChange={onChange}
              />
            </ul>
          )}
          <CollapsedProvidersLine names={missingNames} onJump={onJumpToProviders} />
        </>
      )}
    </section>
  );
}

/**
 * Speaker separation: an optional download that tells a meeting's other
 * voices apart. Not an engine, so it has no Use and is never "in use"; its
 * words come from Rust, its state from the models list.
 */
function SpeakerSeparationCard({
  view,
  model,
  progress,
  onChange,
}: {
  view: SpeakerSeparationView;
  model: ModelView | null;
  progress: ModelProgress | null;
  onChange: () => void;
}) {
  const [error, setError] = useState<string | null>(null);
  const act = (run: () => Promise<void>) => {
    setError(null);
    run()
      .then(onChange)
      .catch((e: unknown) => setError(String(e)));
  };
  const button = (label: string, run: () => Promise<void>) => (
    <button key={label} type="button" className="button" onClick={() => act(run)}>
      {label}
    </button>
  );
  let state: string | null = null;
  const actions: React.ReactNode[] = [];
  const downloading = model ? downloadingState(model, progress, button) : null;
  if (progress?.phase === "verifying") {
    state = CHECKING_FILE;
  } else if (progress?.phase === "preparing") {
    state = PREPARING;
  } else if (downloading) {
    state = downloading.state;
    actions.push(downloading.action);
  } else if (model?.state === "absent") {
    actions.push(button("Download", () => modelDownload(model.id)));
  } else if (model?.state === "installed") {
    actions.push(button("Remove", () => modelRemove(model.id)));
  }
  return (
    <section className="card">
      <h2>{view.heading}</h2>
      <p>{view.about}</p>
      <p className="card-meta">{view.needed}</p>
      <ul className="engine-list">
        <li className="engine-row">
          <div className="item-text">
            <span className="item-name">{view.name}</span>
            <span className="item-status">{view.size}</span>
            {state && <span className="item-status">{state}</span>}
            {error && <span className="card-error">{error}</span>}
          </div>
          {actions.length > 0 && <div className="row-actions">{actions}</div>}
        </li>
      </ul>
    </section>
  );
}

/**
 * Whether speech models may run on the graphics card. Drawn only where the
 * build has one to switch off; read back after every change, as the meeting
 * recordings card is.
 */
function GpuCard() {
  const [view, setView] = useState<Gpu | null>(null);
  const [error, setError] = useState<string | null>(null);
  // Given by one read only, so kept from that read until the page closes.
  const [switchedBack, setSwitchedBack] = useState<string | null>(null);

  const refresh = () => {
    gpuAllowed()
      .then((next) => {
        setView(next);
        if (next.switched_back) setSwitchedBack(next.switched_back);
      })
      .catch((e: unknown) => setError(String(e)));
  };

  useEffect(refresh, []);

  const change = (on: boolean) => {
    setError(null);
    setSwitchedBack(null);
    gpuAllowedSet(on)
      .catch((e: unknown) => setError(String(e)))
      .finally(refresh);
  };

  if (!view?.applies) return null;
  return (
    <section className="card">
      <h2>{view.heading}</h2>
      <p>{view.about}</p>
      {switchedBack && <p className="card-meta">{switchedBack}</p>}
      <label className="setting-row">
        <input type="checkbox" checked={view.on} onChange={(e) => change(e.target.checked)} />
        <span>{view.label}</span>
      </label>
      <p className="card-meta">{view.note}</p>
      {error && <p className="card-error">{error}</p>}
    </section>
  );
}

/** A model's size and quantisation, when Ollama's own routes gave them
 * (another OpenAI-compatible
 * server lists names only). */
function serverModelDetail(model: { parameter_size: string | null; quantization: string | null; size_bytes: number | null }): string | null {
  const parts: string[] = [];
  if (model.parameter_size) {
    parts.push(model.parameter_size);
  }
  if (model.quantization) {
    parts.push(model.quantization);
  }
  if (model.size_bytes) {
    parts.push(`${(model.size_bytes / 1_000_000_000).toFixed(1)} GB`);
  }
  return parts.length > 0 ? parts.join(" · ") : null;
}

/** The server cleanup option's own panel: the address, Check, and once
 * checked, the model list. Choosing a model is what actually saves the
 * choice -- the radio above only opens this panel. */
function ServerCleanupPanel({
  saved,
  busy,
  runChoice,
  onChange,
}: {
  /** The saved choice's own address and model, when it names a server. */
  saved: { address: string; model: string } | null;
  busy: boolean;
  runChoice: (run: () => Promise<void>) => Promise<void>;
  onChange: () => void;
}) {
  const [address, setAddress] = useState(saved?.address ?? "");
  const [checking, setChecking] = useState(false);
  const [checkError, setCheckError] = useState<string | null>(null);
  const [result, setResult] = useState<ServerModelsView | null>(null);
  // The address `result` (or `checkError`) actually answers, trimmed the
  // same way `check` trims before sending. `null` until a check completes,
  // or once the address changes out from under it -- the guard against the
  // MAJOR review finding: showing or choosing from a list fetched for an
  // address that is no longer what is typed.
  const [checkedAddress, setCheckedAddress] = useState<string | null>(null);
  const [useError, setUseError] = useState<string | null>(null);
  // Bumped on every `check()`; a response is applied only while it is still
  // the most recent one. Guards the other race the review named: a second
  // Check (same or different address) started before the first's response
  // arrived, where comparing addresses alone would not catch a same-address
  // reorder.
  const requestSeq = useRef(0);

  const changeAddress = (value: string) => {
    setAddress(value);
    // The previous check no longer answers for what is now typed; clear it
    // rather than let a stale list or error sit under a changed address.
    setResult(null);
    setCheckError(null);
    setCheckedAddress(null);
  };

  const check = () => {
    const trimmed = address.trim();
    const id = ++requestSeq.current;
    setChecking(true);
    setCheckError(null);
    setResult(null);
    setCheckedAddress(null);
    serverModels(trimmed)
      .then((view) => {
        if (id !== requestSeq.current) {
          return; // superseded by a later Check before this one answered
        }
        setResult(view);
        setCheckedAddress(trimmed);
      })
      .catch((e: unknown) => {
        if (id !== requestSeq.current) {
          return;
        }
        setCheckError(String(e));
      })
      .finally(() => {
        if (id === requestSeq.current) {
          setChecking(false);
        }
      });
  };

  const choose = (model: string) => {
    setUseError(null);
    // Trimmed, as `check` sent it: a model is only offered while the list
    // answers this trimmed address, so that is the address to save.
    runChoice(() => cleanupChoose({ kind: "server", address: address.trim(), model }))
      .then(onChange)
      .catch((e: unknown) => setUseError(String(e)));
  };

  // Belt and braces alongside clearing on every edit above: even if a stale
  // response ever slipped past `requestSeq`, nothing renders unless the
  // address it answered for still matches what is typed now.
  const listCurrent = checkedAddress !== null && checkedAddress === address.trim();

  return (
    <div className="choice-more">
      <div className="inline-field">
        <span>Server address</span>
        <input
          className="field mono"
          placeholder="http://localhost:11434"
          aria-label="Server address"
          value={address}
          onChange={(e) => changeAddress(e.target.value)}
        />
        <button
          type="button"
          className="button"
          disabled={checking || address.trim().length === 0}
          onClick={check}
        >
          Check
        </button>
      </div>
      <span className="card-meta">
        Ollama on this computer answers here unless you changed it. On another computer, Mac,
        Windows or Linux, use its name or address with the same port, 11434.
      </span>
      {saved && (
        <span className="card-meta">
          In use: <span className="mono">{saved.model}</span> at <span className="mono">{saved.address}</span>
        </span>
      )}
      {!checking && checkedAddress === null && !checkError && (
        <p className="card-meta">Check this address to see its models.</p>
      )}
      {checkError && <p className="card-error">{checkError}</p>}
      {listCurrent && result && result.models.length === 0 && (
        <p className="card-meta">Your server has no text models.</p>
      )}
      {listCurrent && result && result.models.length > 0 && (
        <>
          <div className="or-meta">
            <span>{result.models.length} models on your server</span>
            {result.loopback && <span className="chip">Local</span>}
          </div>
          <ul className="pool">
            {result.models.map((model) => (
              <li key={model.id}>
                <label>
                  <input
                    type="radio"
                    name="cleanup-server-model"
                    disabled={busy}
                    checked={saved?.address === address && saved?.model === model.id}
                    onChange={() => choose(model.id)}
                  />
                  <span>
                    <span className="mono">{model.id}</span>
                    {serverModelDetail(model) && (
                      <span className="or-sub">{serverModelDetail(model)}</span>
                    )}
                  </span>
                  <CleanupPips measured={model.measured} />
                </label>
              </li>
            ))}
          </ul>
          {!result.loopback && (
            <p className="card-meta">
              Your words are sent to this server once they are ready.
            </p>
          )}
        </>
      )}
      {useError && <p className="card-error">{useError}</p>}
    </div>
  );
}

/** Whether two ticked lists name the same models in the same order. */
function samePool(a: PoolModelView[], b: PoolModelView[]): boolean {
  return (
    a.length === b.length &&
    a.every((m, i) => m.provider === b[i].provider && m.model === b[i].model)
  );
}

/** The name a person sees for one pool model: the provider's own name, plus
 * the model's display name when its list has loaded and offers one -- never
 * a raw id. `providers` is the keyed-only list a pool can pick new models
 * from; a provider whose key was just removed drops out of it, so
 * `allProviders` (every provider this build knows, keyed or not) is the
 * fallback that still finds its name, and "a provider" only when neither
 * does. */
function poolModelName(
  providers: PoolProviderView[],
  allProviders: { id: string; name: string }[],
  lists: Record<string, PoolModelsView>,
  model: PoolModelView,
): string {
  const provider =
    providers.find((p) => p.id === model.provider)?.name ??
    allProviders.find((p) => p.id === model.provider)?.name ??
    "a provider";
  const offer = lists[model.provider]?.offers.find((o) => o.id === model.model);
  // A saved model the fetched list no longer offers (a dated snapshot the
  // list hides) is still named by its id: settings pages show the model,
  // not only the provider.
  return `${provider} ${offer?.name ?? model.model}`;
}

/** What dictation uses now: unset while the ticks differ from what is saved
 * (including when nothing is saved as a pool yet), otherwise the saved
 * models in order, mirroring the "first, falling back to second[ and N
 * more]" shape `macalla-session`'s `pool_label` gives the dictation
 * destination label. Only a guess at what is really running -- it assumes
 * every ticked model built; [`poolInUseStatus`] is the authoritative
 * version, used once dictation has actually opened. */
function poolInUseLine(
  ticked: PoolModelView[],
  saved: PoolModelView[] | null,
  name: (model: PoolModelView) => string,
): string {
  if (saved === null || !samePool(ticked, saved)) {
    return "Not in use yet: press Use these models";
  }
  // A name that repeats (two models from one provider whose list has not
  // loaded) is said once, as `pool_label` does.
  const names = saved.map(name).filter((n, at, all) => all.indexOf(n) === at);
  if (names.length === 1) {
    return `In use: ${names[0]}`;
  }
  if (names.length === 2) {
    return `In use: ${names[0]}, falling back to ${names[1]}`;
  }
  return `In use: ${names[0]}, falling back to ${names[1]} and ${names.length - 2} more`;
}

/** The authoritative version of [`poolInUseLine`]: once dictation has
 * actually opened with this saved pool, `status` (`OpenedStatusView`) says
 * what really built. `poolInUseLine`'s own guess assumes every ticked
 * model built, model names and all; that stays true, and reads better,
 * whenever nothing was actually skipped (`enhancement_issue` unset), so
 * this only overrides it once something was -- `status.enhancement` is
 * only ever a provider's name, from `macalla_session::cleanup::pool_label`,
 * not a model's, so the line falls back to naming providers alone there.
 * Falls back to the guess before the first open, while the ticks differ
 * from what is saved, or while a dictation is still opening (`preparing`)
 * and `status` may already be stale. The not-built case says only "Not in
 * use": the Enhancement card's own line already gives the reason
 * (`enhancement_reason`), so the pool line does not repeat it beside a
 * button that already reads "Saved" for the same fact. */
function poolInUseStatus(
  ticked: PoolModelView[],
  saved: PoolModelView[] | null,
  name: (model: PoolModelView) => string,
  status: OpenedStatusView | null,
  preparing: boolean,
): string {
  if (preparing || saved === null || !samePool(ticked, saved) || !status) {
    return poolInUseLine(ticked, saved, name);
  }
  // Nothing is running for the saved pool (nothing built, or nothing can
  // dictate at all): the button already reads "Saved", so this line must
  // not claim "In use" beside it.
  if (!status.enhancement) {
    return "Not in use";
  }
  if (!status.enhancement_issue) {
    return poolInUseLine(ticked, saved, name);
  }
  return `In use: ${status.enhancement}`;
}

/** The cloud pool's own panel: every model the providers with a saved key
 * offer, listed from each provider's own model list. Ticking adds a model to
 * the end of the order; Save keeps that order. The first model is asked
 * first, and the next takes over when one fails. No model is suggested:
 * none of these has been measured on Macalla's cleanup fixtures yet. */
function PoolCleanupPanel({
  providers,
  allProviders,
  saved,
  busy,
  preparing,
  runChoice,
  onChange,
  inUse,
}: {
  providers: PoolProviderView[];
  allProviders: { id: string; name: string }[];
  /** The saved pool's models, when the saved choice is a pool. */
  saved: PoolModelView[] | null;
  busy: boolean;
  /** A dictation just asked to open is still loading, so `inUse` may
   * already be stale for it. */
  preparing: boolean;
  runChoice: (run: () => Promise<void>) => Promise<void>;
  onChange: () => void;
  /** What dictation actually opened with, when the saved choice is a pool;
   * `null` before the first open or when a pool is not the saved choice. */
  inUse: OpenedStatusView | null;
}) {
  const [ticked, setTicked] = useState<PoolModelView[]>(saved ?? []);
  const [lists, setLists] = useState<Record<string, PoolModelsView>>({});
  const [loadErrors, setLoadErrors] = useState<Record<string, string>>({});
  const [loading, setLoading] = useState(false);
  const [saveError, setSaveError] = useState<string | null>(null);
  // Bumped on every load; only the latest load's answers are shown, the
  // same guard the server panel uses against an earlier reply landing last.
  const requestSeq = useRef(0);

  const load = (refresh: boolean) => {
    const id = ++requestSeq.current;
    setLoading(true);
    Promise.allSettled(providers.map((p) => poolModels(p.id, refresh))).then((results) => {
      if (id !== requestSeq.current) {
        return;
      }
      const nextLists: Record<string, PoolModelsView> = {};
      const nextErrors: Record<string, string> = {};
      results.forEach((result, i) => {
        const provider = providers[i].id;
        if (result.status === "fulfilled") {
          nextLists[provider] = result.value;
        } else {
          nextErrors[provider] = String(result.reason);
        }
      });
      setLists(nextLists);
      setLoadErrors(nextErrors);
      setLoading(false);
    });
  };

  const providerIds = providers.map((p) => p.id).join(",");
  useEffect(() => {
    load(false);
    // Loads again only when the set of providers with a key changes.
  }, [providerIds]);

  const providerName = (id: string) =>
    providers.find((p) => p.id === id)?.name ??
    allProviders.find((p) => p.id === id)?.name ??
    "a provider";
  const position = (provider: string, model: string) =>
    ticked.findIndex((t) => t.provider === provider && t.model === model);

  const toggle = (provider: string, model: string) => {
    setSaveError(null);
    setTicked((current) =>
      current.some((t) => t.provider === provider && t.model === model)
        ? current.filter((t) => !(t.provider === provider && t.model === model))
        : [...current, { provider, model }],
    );
  };

  const save = () => {
    setSaveError(null);
    runChoice(() => cleanupChoose({ kind: "pool", models: ticked }))
      .then(onChange)
      .catch((e: unknown) => setSaveError(String(e)));
  };

  const unsaved = saved === null || !samePool(ticked, saved);
  const name = (model: PoolModelView) => poolModelName(providers, allProviders, lists, model);
  const inUseLine = poolInUseStatus(ticked, saved, name, inUse, preparing);
  // "Saved" when the pool matches what was saved but `enhancement` is not
  // set: nothing built (a removed key, most often), or nothing can dictate
  // at all (no on-device engine to preview with). Both are true of what was
  // asked for, not of what is running, which "In use" would claim.
  const buttonLabel = unsaved
    ? "Use these models"
    : inUse && !preparing && !inUse.enhancement
      ? "Saved"
      : "In use";

  const order = ticked.length > 0 && (
    <ol className="pool pool-order">
      {ticked.map((t) => (
        <li key={`${t.provider}/${t.model}`}>
          <span>
            <span className="mono">{t.model}</span>
            <span className="or-sub">{providerName(t.provider)}</span>
          </span>
          <button
            type="button"
            className="link"
            disabled={busy}
            onClick={() => toggle(t.provider, t.model)}
          >
            Remove
          </button>
        </li>
      ))}
    </ol>
  );

  if (providers.length === 0) {
    // A saved pool whose providers have all lost their keys still shows its
    // order, so a model can be removed without saving a key first.
    return (
      <div className="choice-more">
        {order}
        {order && (
          <div className="inline-field">
            <button
              type="button"
              className="button"
              disabled={busy || ticked.length === 0 || !unsaved}
              onClick={save}
            >
              {buttonLabel}
            </button>
          </div>
        )}
        {order && <span className="card-meta">{inUseLine}</span>}
        {saveError && <p className="card-error">{saveError}</p>}
        <p className="card-meta">
          Save a key for OpenAI, Anthropic, Gemini or Mistral on this page to choose their models.
        </p>
      </div>
    );
  }

  return (
    <div className="choice-more">
      <span className="card-meta">
        Your words are sent over the internet to the provider of each model you tick. The first
        is asked first; if it fails, the next takes over.
      </span>
      {order}
      <div className="inline-field">
        <button
          type="button"
          className="button"
          disabled={busy || ticked.length === 0 || !unsaved}
          onClick={save}
        >
          {buttonLabel}
        </button>
        <button type="button" className="link" disabled={loading} onClick={() => load(true)}>
          Refresh lists
        </button>
      </div>
      <span className="card-meta">{inUseLine}</span>
      {saveError && <p className="card-error">{saveError}</p>}
      <div className="or-picker">
        {loading && <p className="card-meta">Loading…</p>}
        {providers.map((provider) => {
          const list = lists[provider.id];
          const error = loadErrors[provider.id];
          return (
            <div key={provider.id}>
              <div className="pool-provider">{provider.name}</div>
              {error && <p className="card-error">{error}</p>}
              {list?.stale_reason && (
                <p className="card-meta">
                  Showing the last list saved, because fetching a new one failed: {list.stale_reason}
                </p>
              )}
              {list && list.offers.length === 0 && (
                <p className="card-meta">No text models in this provider's list.</p>
              )}
              {list?.offers.map((offer) => {
                const at = position(provider.id, offer.id);
                return (
                  <label key={offer.id} className="or-option">
                    <input
                      type="checkbox"
                      disabled={busy}
                      checked={at >= 0}
                      onChange={() => toggle(provider.id, offer.id)}
                    />
                    <span>
                      {offer.name}
                      {offer.name !== offer.id && <span className="or-sub">{offer.id}</span>}
                      {offer.served_by && <span className="or-sub">{offer.served_by}</span>}
                    </span>
                    {at >= 0 && <span className="kind">{at + 1}</span>}
                  </label>
                );
              })}
            </div>
          );
        })}
      </div>
    </div>
  );
}

/**
 * Enhancement: off, Apple Intelligence, a person's own OpenAI-compatible server,
 * or a pool of cloud models. Radio rows, one open at a time; the server and
 * pool rows expand their own panels rather than saving on their own click,
 * since each needs more before the choice means anything. A server that is
 * not this machine is sent a dictation's text when the key is let go; the
 * panel says so where that applies.
 */
function CleanupCard({
  options,
  chosen,
  poolProviders,
  allProviders,
  busy,
  preparing,
  runChoice,
  onChange,
  cardRef,
  inUse,
}: {
  options: CleanupOptionView[];
  chosen: CleanupChoiceView;
  poolProviders: PoolProviderView[];
  /** Every provider this build knows about, for naming a pool model whose
   * provider has lost its key and so dropped out of `poolProviders`. */
  allProviders: ProviderKeyView[];
  busy: boolean;
  /** A dictation just asked to open is still loading, so the last open's
   * `inUse` may already be stale -- the pool panel falls back to its own
   * ticked/saved guess while this is true. */
  preparing: boolean;
  runChoice: (run: () => Promise<void>) => Promise<void>;
  onChange: () => void;
  cardRef: React.RefObject<HTMLElement | null>;
  /** What dictation actually opened with; `null` before the first open. */
  inUse: OpenedStatusView | null;
}) {
  const apple = options.find((o) => o.kind === "apple-intelligence") ?? null;
  const [open, setOpen] = useState<"off" | "apple-intelligence" | "server" | "pool">(chosen.kind);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    setOpen(chosen.kind);
  }, [chosen.kind]);

  const chooseSimple = (kind: "off" | "apple-intelligence") => {
    setOpen(kind);
    setError(null);
    runChoice(() => cleanupChoose({ kind }))
      .then(onChange)
      .catch((e: unknown) => setError(String(e)));
  };

  return (
    <section className="card" ref={cardRef}>
      <h2>Enhancement</h2>
      <p>
        Optional. Tidies punctuation and capitals after the dictionary has fixed your words. The
        paste waits up to 5 seconds for the tidied text.
      </p>
      {!preparing && inUse?.enhancement_reason && (
        <p className="card-error">{inUse.enhancement_reason}</p>
      )}
      <div className="choices" role="radiogroup" aria-label="Enhancement">
        <label className="choice-head">
          <input
            type="radio"
            name="cleanup"
            checked={open === "off"}
            disabled={busy}
            onChange={() => chooseSimple("off")}
          />
          <span className="choice-body">
            <span className="radio" />
            <span>
              <span className="choice-title">
                <b>Off</b>
              </span>
              <span className="card-meta">
                Only the dictionary and Macalla's own tidying. Nothing is sent anywhere.
              </span>
            </span>
          </span>
        </label>
        <label className="choice-head">
          <input
            type="radio"
            name="cleanup"
            checked={open === "apple-intelligence"}
            disabled={busy || !apple?.available}
            onChange={() => chooseSimple("apple-intelligence")}
          />
          <span className="choice-body">
            <span className="radio" />
            <span>
              <span className="choice-title">
                <b>Apple Intelligence</b>
              </span>
              <span className="card-meta">
                {apple?.available
                  ? "Tidies what you say, locally."
                  : (apple?.reason ?? "Not available.")}
              </span>
            </span>
          </span>
        </label>
        <div className="choice">
          <label className="choice-head">
            <input
              type="radio"
              name="cleanup"
              checked={open === "server"}
              disabled={busy}
              onChange={() => setOpen("server")}
            />
            <span className="choice-body">
              <span className="radio" />
              <span>
                <span className="choice-title">
                  <b>Ollama or another server</b>
                </span>
                <span className="card-meta">
                  A machine on your own network can tidy what you say.
                </span>
              </span>
            </span>
          </label>
          {open === "server" && (
            <ServerCleanupPanel
              saved={chosen.kind === "server" ? { address: chosen.address, model: chosen.model } : null}
              busy={busy}
              runChoice={runChoice}
              onChange={onChange}
            />
          )}
        </div>
        <div className="choice">
          <label className="choice-head">
            <input
              type="radio"
              name="cleanup"
              checked={open === "pool"}
              disabled={busy}
              onChange={() => setOpen("pool")}
            />
            <span className="choice-body">
              <span className="radio" />
              <span>
                <span className="choice-title">
                  <b>Cloud models</b>
                </span>
                <span className="card-meta">
                  Models from the providers you have saved a key for. Your words are sent to them.
                </span>
              </span>
            </span>
          </label>
          {open === "pool" && (
            <PoolCleanupPanel
              providers={poolProviders}
              allProviders={allProviders}
              saved={chosen.kind === "pool" ? chosen.models : null}
              busy={busy}
              preparing={preparing}
              runChoice={runChoice}
              onChange={onChange}
              inUse={chosen.kind === "pool" ? inUse : null}
            />
          )}
        </div>
      </div>
      {error && <p className="card-error">{error}</p>}
    </section>
  );
}

/**
 * The Notes model card: a model on the person's own Ollama server that
 * writes meeting summaries in place of the Enhancement choice. Macalla never
 * pulls one: each row shows its `ollama pull` line to copy, and Check lists
 * what the server has (the same `serverModels` the Enhancement server panel
 * uses). A model listed under exactly its tag is ready and can be chosen.
 * Words and data come from Rust.
 */
function NotesModelCard({
  view,
  busy,
  runChoice,
  onChange,
}: {
  view: NotesModelView;
  busy: boolean;
  runChoice: (run: () => Promise<void>) => Promise<void>;
  onChange: () => void;
}) {
  const words = view.words;
  const [address, setAddress] = useState(view.address);
  const [checking, setChecking] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [result, setResult] = useState<ServerModelsView | null>(null);
  // The trimmed address `result` answers, so a list is never shown or
  // chosen from under an address that has since changed.
  const [checkedAddress, setCheckedAddress] = useState<string | null>(null);
  const [copied, setCopied] = useState<string | null>(null);
  // Bumped on every Check; only the latest answer is applied.
  const requestSeq = useRef(0);

  const changeAddress = (value: string) => {
    setAddress(value);
    setResult(null);
    setCheckedAddress(null);
    setError(null);
  };

  const check = () => {
    const trimmed = address.trim();
    const id = ++requestSeq.current;
    setChecking(true);
    setError(null);
    setResult(null);
    setCheckedAddress(null);
    serverModels(trimmed)
      .then((found) => {
        if (id === requestSeq.current) {
          setResult(found);
          setCheckedAddress(trimmed);
        }
      })
      .catch((e: unknown) => {
        if (id === requestSeq.current) {
          setError(String(e));
        }
      })
      .finally(() => {
        if (id === requestSeq.current) {
          setChecking(false);
        }
      });
  };

  const copy = (tag: string) => {
    setError(null);
    notesModelCopy(tag)
      .then(() => setCopied(tag))
      .catch((e: unknown) => setError(String(e)));
  };

  const choose = (model: string | null) => {
    setError(null);
    runChoice(() =>
      notesModelChoose(model === null ? null : { address: address.trim(), model }),
    )
      .then(onChange)
      .catch((e: unknown) => setError(String(e)));
  };

  const listCurrent =
    result !== null && checkedAddress !== null && checkedAddress === address.trim();
  // The name the checked server lists this model under, if it does: the tag
  // or an alias, which Rust supplies. That listed name is the one to keep.
  const listedName = (model: NotesModelRowView) =>
    listCurrent ? result.models.find((m) => model.listed_as.includes(m.id))?.id : undefined;
  const inUse = (model: NotesModelRowView) =>
    view.chosen !== null &&
    model.listed_as.includes(view.chosen.model) &&
    view.chosen.address === address.trim();
  // A checked server on this Mac, and a model Rust says needs more memory
  // than this Mac has: the row is shown but cannot be chosen.
  const tooBigHere = (model: NotesModelRowView) =>
    listCurrent && result.loopback && model.needs_more_memory_here;

  return (
    <section className="card">
      <h2>{words.heading}</h2>
      <p>{words.about}</p>
      <p className="card-meta">{words.how}</p>
      {view.chosen_line && (
        <div className="or-meta">
          <span>{view.chosen_line}</span>
          {view.remote && <span className="card-meta">{words.remote}</span>}
          <button
            type="button"
            className="button"
            disabled={busy}
            onClick={() => choose(null)}
          >
            {words.clear}
          </button>
        </div>
      )}
      <div className="inline-field">
        <span>{words.address_label}</span>
        <input
          className="field mono"
          placeholder="http://localhost:11434"
          aria-label={words.address_label}
          value={address}
          onChange={(e) => changeAddress(e.target.value)}
        />
        <button
          type="button"
          className="button"
          disabled={checking || address.trim().length === 0}
          onClick={check}
        >
          {words.check}
        </button>
      </div>
      {!checking && !listCurrent && !error && <p className="card-meta">{words.check_first}</p>}
      <ul className="engine-list">
        {view.models.map((model) => (
          <li key={model.tag} className="engine-row">
            <div className="item-text">
              <span className="item-name">{model.name}</span>
              <span className="item-status">{model.detail}</span>
              <span className="item-status mono">{model.command}</span>
              {listCurrent && (
                <span className="item-status">
                  {listedName(model) !== undefined ? words.ready : words.not_on_server}
                </span>
              )}
              {tooBigHere(model) && <span className="item-status">{words.needs_memory}</span>}
            </div>
            <div className="row-actions">
              {copied === model.tag && <span className="item-status">{words.copied}</span>}
              <button type="button" className="button" onClick={() => copy(model.tag)}>
                {words.copy}
              </button>
              {inUse(model) ? (
                <span className="chip">{words.in_use}</span>
              ) : (
                listedName(model) !== undefined && (
                  <button
                    type="button"
                    className="button"
                    disabled={busy || tooBigHere(model)}
                    onClick={() => choose(listedName(model) ?? model.tag)}
                  >
                    {words.use_label}
                  </button>
                )
              )}
            </div>
          </li>
        ))}
      </ul>
      {listCurrent && !result.loopback && <p className="card-meta">{words.remote}</p>}
      {error && <p className="card-error">{error}</p>}
    </section>
  );
}

/**
 * The Models page: what is in use, provider keys, and every transcription
 * and cleanup choice. Reached from the Engine card's "Open Transcription on
 * Models" button and the Enhancement card's "Open Enhancement on Models"
 * button, each scrolling to its own card on arrival.
 */
export function ModelsView({
  target,
  onTargetReached,
  notice,
}: {
  target: ModelsTarget;
  onTargetReached: () => void;
  /** The main window's notice, shown here too: a press with no speech model
   * opens this page, and the notice saying why was sent before the page was
   * mounted to hear it. */
  notice: string | null;
}) {
  const [overview, setOverview] = useState<ModelsOverview | null>(null);
  const [models, setModels] = useState<ModelView[]>([]);
  const [dir, setDir] = useState<string | null>(null);
  const [progress, setProgress] = useState<Record<string, ModelProgress>>({});
  const [preparing, setPreparing] = useState(false);
  const [error, setError] = useState<string | null>(null);
  // One flag for the whole page: two overlapping "Use" clicks racing each
  // other's write to the stored choice is the problem, not any one button.
  const [busy, setBusy] = useState(false);
  const providersCard = useRef<HTMLElement | null>(null);
  const transcriptionCard = useRef<HTMLElement | null>(null);
  const enhancementCard = useRef<HTMLElement | null>(null);
  // Set from `dictation-status`'s own payload, just before any
  // `dictation-error` a reopen or an in-place Enhancement swap sends for
  // the same fact: InUseCard and
  // CleanupCard already show `transcription_reason`/`enhancement_reason`
  // once `refresh` (on the `idle` right after) picks them up, so this
  // page's own top-of-page `error` does not need to repeat one. Kept as
  // the reasons themselves, not a plain flag: a `Ready` session with a
  // partial pool sets `enhancement_reason` but sends no `dictation-error`
  // at all (dictation.rs's `notices_for`, `Ready` arm reads
  // `cleanup_error`, `None` for a partial pool that built), so an
  // unrelated error arriving before the next `idle` must still show --
  // matching only the exact notice a reopen would have sent for these
  // reasons (see the `dictation-error` listener below) tells the two
  // apart; a bare boolean could not.
  const expectedDuplicateReasons = useRef<{
    transcription: string | null;
    enhancement: string | null;
  }>({ transcription: null, enhancement: null });

  const runChoice = (run: () => Promise<void>): Promise<void> => {
    setError(null);
    setBusy(true);
    return run().finally(() => setBusy(false));
  };

  const refresh = () => {
    modelsOverview()
      .then(setOverview)
      .catch((e: unknown) => setError(String(e)));
    modelsList()
      .then(setModels)
      .catch((e: unknown) => setError(String(e)));
    modelsDir()
      .then(setDir)
      .catch(() => setDir(null));
  };

  useEffect(() => {
    refresh();
    const subscriptions = [
      listen<ModelProgress>("model-progress", (e) => {
        setProgress((prev) => ({ ...prev, [e.payload.id]: e.payload }));
      }),
      listen<string>("model-ready", (e) => {
        setProgress((prev) => {
          const next = { ...prev };
          delete next[e.payload];
          return next;
        });
        refresh();
      }),
      listen<ModelError>("model-error", (e) => {
        setProgress((prev) => {
          const next = { ...prev };
          delete next[e.payload.id];
          return next;
        });
        setError(e.payload.message);
        refresh();
      }),
      // `idle` follows every reopen (a key saved or removed for the
      // transcription choice sends `SwitchEngine`, so the "in use" truth on
      // this page never lags behind the keychain), every in-place
      // Enhancement swap (`SwitchCleanup` -- taken while idle, at the end
      // of a Send-again wait, or applied after a dictation that had one
      // pending; a pool-only key save or removal sends this, not
      // `SwitchEngine`) and every finished dictation -- every place a
      // keychain-backed `refresh` is worth its cost; `dictation-status`
      // (`OpenedStatusShared::set`) only ever fires on the first two of those,
      // just before this same `idle` every time, reopen or swap, so
      // reading it here for a second `refresh` would only run it twice for
      // the one case, not cover a case this does not already -- it is read
      // once below instead, for `expectedDuplicateReasons`.
      listen<string>("dictation-state", (e) => {
        setPreparing(e.payload === "preparing");
        if (e.payload === "idle") {
          // Reset regardless of whether a `dictation-error` actually
          // followed the status this dictation opened with (a `Ready`
          // session with nothing to report sends none): reasons left
          // armed would wrongly swallow the next unrelated error.
          expectedDuplicateReasons.current = { transcription: null, enhancement: null };
          refresh();
        }
      }),
      // What dictation actually opened with just changed: a reopen's own
      // `dictation-error`, if it sends one, is about to repeat
      // `transcription_reason`/`enhancement_reason` in this same payload,
      // which the cards below already show once `refresh` (on the `idle`
      // that always follows) has them.
      listen<{ transcription_reason: string | null; enhancement_reason: string | null } | null>(
        "dictation-status",
        (e) => {
          expectedDuplicateReasons.current = {
            transcription: e.payload?.transcription_reason ?? null,
            enhancement: e.payload?.enhancement_reason ?? null,
          };
        },
      ),
      // What open_session could not do, said on the page that just asked it
      // to open something. Cleared on the next choose or download, same as
      // the model-error line above. Skipped only when the payload is
      // exactly the notice dictation.rs's `notices_for` builds for the
      // reasons above -- `enhancement_reason` alone (the `Ready` arm), or
      // starting with `transcription_reason` (`LocalFallback`, which
      // appends the enhancement one after a space when both apply,
      // `PreviewMissing` and `Failed`, which are `transcription_reason`
      // alone) -- so a genuinely different error occurring at the same
      // moment is never hidden.
      listen<string>("dictation-error", (e) => {
        const { transcription, enhancement } = expectedDuplicateReasons.current;
        const isDuplicate =
          (enhancement !== null && e.payload === enhancement) ||
          (transcription !== null && e.payload.startsWith(transcription));
        if (isDuplicate) {
          return;
        }
        setError(e.payload);
      }),
    ];
    return () => {
      subscriptions.forEach((s) => s.then((unlisten) => unlisten()));
    };
  }, []);

  // Land on the card whose button opened this page, once its content has
  // loaded, then forget the target -- Back and a later return should not
  // re-scroll on their own.
  useEffect(() => {
    if (!overview || !target) {
      return;
    }
    const card = target === "transcription" ? transcriptionCard : enhancementCard;
    card.current?.scrollIntoView({ behavior: "smooth", block: "start" });
    onTargetReached();
  }, [overview, target, onTargetReached]);

  const jumpToProviders = () => {
    providersCard.current?.scrollIntoView({ behavior: "smooth", block: "start" });
  };

  const local = overview?.transcription.filter((t) => t.source === "local") ?? [];
  const providerOptions =
    overview?.transcription.filter((t) => t.source === "provider" && t.id !== "openrouter") ?? [];
  const openrouter = overview?.transcription.find((t) => t.id === "openrouter") ?? null;
  const chosen = overview?.transcription.find((t) => t.chosen) ?? null;

  return (
    <main className="cards">
      {notice && <p className="notice-bar">{notice}</p>}
      <RouteSymbol />
      {error && <p className="card-error">{error}</p>}
      <InUseCard
        chosen={chosen}
        previewName={
          overview ? (local.find((e) => e.id === overview.preview_engine_id)?.name ?? null) : null
        }
        inUse={overview?.in_use ?? null}
        preparing={preparing}
      />
      {overview && (
        <ProvidersCard keys={overview.keys} onChange={refresh} cardRef={providersCard} />
      )}
      {overview && (
        <TranscriptionCard
          local={local}
          providers={providerOptions}
          openrouter={openrouter}
          compiledIn={overview.cloud_transcription_compiled_in}
          previewId={overview.preview_engine_id}
          models={models}
          replaced={overview.replaced}
          dir={dir}
          progress={progress}
          preparing={preparing}
          busy={busy}
          runChoice={runChoice}
          onChange={refresh}
          onJumpToProviders={jumpToProviders}
          cardRef={transcriptionCard}
        />
      )}
      {overview && (
        <SpeakerSeparationCard
          view={overview.speaker_separation}
          model={models.find((m) => m.id === overview.speaker_separation.model) ?? null}
          progress={progress[overview.speaker_separation.model] ?? null}
          onChange={refresh}
        />
      )}
      <GpuCard />
      {overview && (
        <CleanupCard
          options={overview.cleanup}
          chosen={overview.cleanup_chosen}
          poolProviders={overview.pool_providers}
          allProviders={overview.keys.providers}
          busy={busy}
          preparing={preparing}
          runChoice={runChoice}
          onChange={refresh}
          cardRef={enhancementCard}
          inUse={overview.in_use ?? null}
        />
      )}
      {overview && (
        <NotesModelCard
          view={overview.notes_model}
          busy={busy}
          runChoice={runChoice}
          onChange={refresh}
        />
      )}
    </main>
  );
}
