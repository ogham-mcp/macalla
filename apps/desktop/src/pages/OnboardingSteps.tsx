// SPDX-License-Identifier: MIT
import { useEffect, useRef, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import {
  engineChooseWhenReady,
  modelCancel,
  modelDownload,
  modelsList,
  modelsOverview,
  onboardingModels,
  separationOffer,
  separationSkip,
  separationVerdict,
  type MeetingsStepView,
  type ModelError,
  type ModelProgress,
  type ModelView,
  type OnboardingModelsView,
  type SeparationVerdictView,
  type SpeechStepView,
  type StepSummary,
  type TranscriptionOptionView,
} from "../commands";
import { CHECKING_FILE, PREPARING, downloadingState } from "./ModelsPage";

/**
 * The models list and every download's progress and failure, kept current
 * from the same events the Models page follows. `onReady` hears a model
 * landing, after its warm-up, as `model-ready` says.
 */
function useModelDownloads(onReady: (id: string) => void) {
  const [models, setModels] = useState<ModelView[]>([]);
  const [progress, setProgress] = useState<Record<string, ModelProgress>>({});
  const [errors, setErrors] = useState<Record<string, string>>({});
  const ready = useRef(onReady);
  ready.current = onReady;

  const refresh = () => {
    modelsList()
      .then(setModels)
      .catch(() => undefined);
  };

  useEffect(() => {
    refresh();
    const drop = <T,>(record: Record<string, T>, id: string) => {
      const next = { ...record };
      delete next[id];
      return next;
    };
    const subscriptions = [
      listen<ModelProgress>("model-progress", (e) => {
        setProgress((prev) => ({ ...prev, [e.payload.id]: e.payload }));
        setErrors((prev) => drop(prev, e.payload.id));
      }),
      listen<string>("model-ready", (e) => {
        setProgress((prev) => drop(prev, e.payload));
        refresh();
        ready.current(e.payload);
      }),
      listen<ModelError>("model-error", (e) => {
        setProgress((prev) => drop(prev, e.payload.id));
        setErrors((prev) => ({ ...prev, [e.payload.id]: e.payload.message }));
        refresh();
      }),
    ];
    return () => {
      subscriptions.forEach((s) => s.then((unlisten) => unlisten()));
    };
  }, []);

  const clearError = (id: string) => setErrors((prev) => {
    const next = { ...prev };
    delete next[id];
    return next;
  });

  return { models, progress, errors, refresh, clearError };
}

/** A row's line and its one button while a model is on its way, checked or
 * prepared, as the Models page words it; `null` when it is none of those. */
function onTheWay(
  model: ModelView | null,
  progress: ModelProgress | null,
  button: (label: string, run: () => Promise<void>) => React.ReactNode,
): { state: string; action: React.ReactNode | null } | null {
  if (progress?.phase === "verifying") return { state: CHECKING_FILE, action: null };
  if (progress?.phase === "preparing") return { state: PREPARING, action: null };
  return model ? downloadingState(model, progress, button) : null;
}

function stepClass(state: StepSummary["state"] | "done"): string {
  return `step step-${state}`;
}

function mark(state: StepSummary["state"]): string {
  return state === "done" ? "✓" : state === "required" ? "○" : "–";
}

/**
 * The checklist's speech model step, in place of the engine row. Until the
 * person chooses, it asks which model, and proposes the platform's default:
 * Apple Speech on a Mac, ready now, or Parakeet elsewhere, a download.
 * Choosing one that needs a download starts it here and waits on it
 * (`engineChooseWhenReady`), with what dictates until then said under it.
 * The step's mark and the "is it ready" line are the engine step's own
 * (`summary`), so the checklist's gate is unchanged.
 */
export function SpeechModelStep({
  summary,
  view,
  onChanged,
}: {
  summary: StepSummary;
  view: SpeechStepView;
  onChanged: () => void;
}) {
  const [options, setOptions] = useState<TranscriptionOptionView[]>([]);
  const [open, setOpen] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const readOptions = () => {
    modelsOverview()
      .then((o) => setOptions(o.transcription.filter((t) => t.source === "local")))
      .catch(() => undefined);
  };
  const downloads = useModelDownloads(() => {
    readOptions();
    onChanged();
  });
  useEffect(readOptions, []);

  const choose = (id: string, model: string | null) => {
    setError(null);
    if (model) downloads.clearError(model);
    engineChooseWhenReady(id)
      .then(() => {
        setOpen(false);
        readOptions();
        downloads.refresh();
        onChanged();
      })
      .catch((e: unknown) => setError(String(e)));
  };
  const button = (label: string, run: () => Promise<void>) => (
    <button
      key={label}
      type="button"
      className="button"
      onClick={() => {
        setError(null);
        run()
          .then(downloads.refresh)
          .catch((e: unknown) => setError(String(e)));
      }}
    >
      {label}
    </button>
  );

  const optionFor = (id: string | null) => options.find((o) => o.id === id) ?? null;
  const modelFor = (option: TranscriptionOptionView | null) =>
    downloads.models.find((m) => m.id === option?.model) ?? null;
  const offered = options.filter((o) => o.status === "ready" || o.status === "needs-download");
  const chosenLocal = options.find((o) => o.chosen) ?? null;
  // The one model the step is about, when there is one to show: the choice
  // waiting on its download, or a stored choice that still needs one.
  const focus = view.pending
    ? optionFor(view.pending)
    : view.decided && summary.state !== "done"
      ? chosenLocal
      : null;
  const focusModel = modelFor(focus);
  const focusWay = focus
    ? onTheWay(focusModel, focus.model ? (downloads.progress[focus.model] ?? null) : null, button)
    : null;
  const focusError = focus?.model ? (downloads.errors[focus.model] ?? null) : null;

  return (
    <li className={stepClass(summary.state)}>
      <span className="step-mark">{mark(summary.state)}</span>
      <div className="step-body">
        <span className="step-title">{view.heading}</span>{" "}
        <span className="step-detail">
          {view.decided && summary.state === "done" && !view.pending ? summary.detail : view.question}
        </span>
        {!view.decided && view.proposal && (
          <>
            <p className="step-action">{view.proposal}</p>
            <div className="button-row">
              <button
                type="button"
                className="button"
                onClick={() => choose(view.proposed, optionFor(view.proposed)?.model ?? null)}
              >
                {view.use_proposed}
              </button>
              {!open && (
                <button type="button" className="button" onClick={() => setOpen(true)}>
                  {view.choose_another}
                </button>
              )}
            </div>
          </>
        )}
        {focus && (
          <ul className="engine-list">
            <li className="engine-row">
              <div className="item-text">
                <span className="item-name">{focus.name}</span>
                {view.pending_line && <span className="item-status">{view.pending_line}</span>}
                {!view.pending && summary.action && (
                  <span className="item-status">{summary.action}</span>
                )}
                {focusWay && <span className="item-status">{focusWay.state}</span>}
                {focusError && <span className="card-error">{focusError}</span>}
              </div>
              <div className="row-actions">
                {focusWay?.action}
                {!focusWay && focusModel?.state === "absent" &&
                  button(view.download_label, () => engineChooseWhenReady(focus.id))}
              </div>
            </li>
          </ul>
        )}
        {view.decided && !open && (
          <div className="button-row">
            <button type="button" className="button" onClick={() => setOpen(true)}>
              {view.choose_another}
            </button>
          </div>
        )}
        {open && (
          <ul className="engine-list">
            {offered
              .filter((o) => o.id !== focus?.id)
              .map((option) => {
                const model = modelFor(option);
                const way = onTheWay(
                  model,
                  option.model ? (downloads.progress[option.model] ?? null) : null,
                  button,
                );
                const rowError = option.model ? (downloads.errors[option.model] ?? null) : null;
                return (
                  <li key={option.id} className="engine-row">
                    <div className="item-text">
                      <span className="item-name">{option.name}</span>
                      <span className="item-status">{option.blurb}</span>
                      {way && <span className="item-status">{way.state}</span>}
                      {rowError && <span className="card-error">{rowError}</span>}
                    </div>
                    <div className="row-actions">
                      {way?.action}
                      {!way && !option.chosen && (
                        <button
                          type="button"
                          className="button"
                          onClick={() => choose(option.id, option.model)}
                        >
                          {option.status === "ready" ? view.use_label : view.download_label}
                        </button>
                      )}
                    </div>
                  </li>
                );
              })}
          </ul>
        )}
        {error && <p className="card-error">{error}</p>}
      </div>
    </li>
  );
}

/** How often the Meetings step asks again for a speed check that waited
 * on a dictation or a meeting. */
const VERDICT_RETRY_MS = 5000;

/**
 * The checklist's Meetings step: the speaker separation model, downloaded in
 * the background. Rust decides whether it starts by itself
 * (`separationOffer`: the first showing ever, an absent model, not skipped);
 * every later showing waits for Download. Never required: dictation does not
 * wait on it. Once it lands, the step says what the speed check means here
 * (`separationVerdict`), asking again every few seconds while the check
 * waits for a dictation or a meeting to end. A failed or stopped download
 * offers Retry, never retries by itself.
 */
export function MeetingsStep({
  view,
  onChanged,
}: {
  view: MeetingsStepView;
  onChanged: () => void;
}) {
  const [verdict, setVerdict] = useState<SeparationVerdictView | null>(null);
  const [error, setError] = useState<string | null>(null);
  const offered = useRef(false);
  const asking = useRef(false);
  const readVerdict = () => {
    if (asking.current) return;
    asking.current = true;
    separationVerdict()
      .then(setVerdict)
      .catch(() => setVerdict(null))
      .finally(() => {
        asking.current = false;
      });
  };
  const downloads = useModelDownloads((id) => {
    if (id === view.model) readVerdict();
  });
  const model = downloads.models.find((m) => m.id === view.model) ?? null;
  const progress = downloads.progress[view.model] ?? null;
  const installed = model?.state === "installed" && !progress;

  useEffect(() => {
    if (offered.current) return;
    offered.current = true;
    separationOffer()
      .then((started) => {
        if (started) downloads.refresh();
      })
      .catch((e: unknown) => setError(String(e)));
  }, []);

  useEffect(() => {
    if (!installed || verdict) return;
    readVerdict();
    const timer = window.setInterval(readVerdict, VERDICT_RETRY_MS);
    return () => window.clearInterval(timer);
  }, [installed, verdict]);

  const act = (run: () => Promise<void>) => {
    setError(null);
    downloads.clearError(view.model);
    run()
      .then(() => {
        downloads.refresh();
        onChanged();
      })
      .catch((e: unknown) => setError(String(e)));
  };
  const button = (label: string, run: () => Promise<void>) => (
    <button key={label} type="button" className="button" onClick={() => act(run)}>
      {label}
    </button>
  );
  const active = progress !== null || model?.state === "downloading";
  // The skip is written first, so a stopped download's error is already not
  // news when it arrives, and a skip that could not be written leaves the
  // download running.
  const skip = () =>
    separationSkip(true).then(() => (active ? modelCancel(view.model) : undefined));
  const download = () => separationSkip(false).then(() => modelDownload(view.model));

  const failure = view.skipped ? null : (downloads.errors[view.model] ?? error);
  const way = installed ? null : onTheWay(model, progress, button);

  let line: string | null = null;
  const actions: React.ReactNode[] = [];
  if (installed) {
    line = verdict?.line ?? PREPARING;
  } else if (view.skipped && !active) {
    line = view.skipped_line;
    actions.push(button(view.download_label, download));
  } else if (failure && !active) {
    line = way?.state ?? null;
    actions.push(button(view.retry_label, download));
    actions.push(button(view.skip, skip));
  } else if (way) {
    line = way.state;
    if (way.action) actions.push(way.action);
    actions.push(button(view.skip, skip));
  } else if (model?.state === "absent") {
    actions.push(button(view.download_label, download));
    actions.push(button(view.skip, skip));
  }

  return (
    <li className={stepClass(installed ? "done" : "optional")}>
      <span className="step-mark">{installed ? "\u2713" : "\u2013"}</span>
      <div className="step-body">
        <span className="step-title">{view.heading}</span>{" "}
        <span className="step-detail">{view.about}</span>
        {!installed && !view.skipped && <p className="step-action">{view.size}</p>}
        {line && <p className="step-action">{line}</p>}
        {failure && <p className="card-error">{failure}</p>}
        {actions.length > 0 && <div className="button-row">{actions}</div>}
      </div>
    </li>
  );
}

/** Both model steps' views, read again whenever either changes. */
export function useOnboardingModels(): [OnboardingModelsView | null, () => void] {
  const [view, setView] = useState<OnboardingModelsView | null>(null);
  const refresh = () => {
    onboardingModels()
      .then(setView)
      .catch(() => undefined);
  };
  useEffect(refresh, []);
  return [view, refresh];
}
