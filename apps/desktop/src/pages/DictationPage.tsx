// SPDX-License-Identifier: MIT
import { useEffect, useRef, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import {
  dictionaryInfo,
  finishSetup,
  inputDevice,
  microphoneChoose,
  microphones,
  type MicrophoneView,
  modelsOverview,
  historyRetention,
  unloadChoice,
  unloadChoose,
  openSettingsPane,
  requestPermission,
  setupSteps,
  shortcutChoose,
  shortcutRecord,
  shortcutView,
  type ShortcutView,
  type ModelsOverview,
  type UnloadView,
  type StepSummary,
} from "../commands";
import { MeetingsStep, SpeechModelStep, useOnboardingModels } from "./OnboardingSteps";

/** The Engine card, kept as a settings section but no longer holding the
 * download machinery: it is one line, from the same `modelsOverview` call
 * the Models page makes, so the two can never disagree. */
export function EngineCard({ onOpenModels }: { onOpenModels: () => void }) {
  const [overview, setOverview] = useState<ModelsOverview | null>(null);
  const [unload, setUnload] = useState<UnloadView | null>(null);
  const [unloadError, setUnloadError] = useState<string | null>(null);

  useEffect(() => {
    const refresh = () => modelsOverview().then(setOverview).catch(() => undefined);
    refresh();
    unloadChoice().then(setUnload).catch(() => undefined);
    const subscription = listen<string>("dictation-state", (e) => {
      if (e.payload === "idle") {
        refresh();
      }
    });
    return () => {
      subscription.then((unlisten) => unlisten());
    };
  }, []);

  const chooseUnload = (value: string) => {
    unloadChoose(value)
      .then(() => unloadChoice())
      .then((view) => {
        setUnload(view);
        setUnloadError(null);
      })
      .catch((e: unknown) => setUnloadError(String(e)));
  };

  const chosen = overview?.transcription.find((t) => t.chosen) ?? null;
  const summary = !chosen
    ? "Choose the engine that turns your voice into text."
    : chosen.source === "local"
      ? `${chosen.name}, running locally.`
      : `${chosen.name} writes the text from your recording, sent when you stop dictating.`;

  return (
    <section className="card">
      <h2>Engine</h2>
      <p>{summary}</p>
      <button type="button" className="button" onClick={onOpenModels}>
        Open Transcription on Models
      </button>
      <p>
        Free the model's memory when you haven't dictated for a while. It loads
        again on your next dictation.
      </p>
      {unload && (
        <label className="setting-row">
          <span>Unload model</span>
          <select
            className="select"
            value={unload.current}
            onChange={(e) => chooseUnload(e.target.value)}
          >
            {unload.choices.map((c) => (
              <option key={c.value} value={c.value}>
                {c.label}
              </option>
            ))}
          </select>
        </label>
      )}
      <p className="card-meta">
        Only downloaded engines are unloaded. Apple Speech is built into macOS,
        with nothing to free.
      </p>
      {unloadError && <p className="card-error">{unloadError}</p>}
    </section>
  );
}

function stepMark(state: StepSummary["state"]): string {
  switch (state) {
    case "done":
      return "\u2713";
    case "required":
      return "\u25cb";
    case "optional":
      return "\u2013";
  }
}

/**
 * How long the words get to appear in the box after Macalla announces them.
 * The paste keystroke is sent before that announcement, and the clipboard is
 * restored 150 ms after the keystroke, so this only has to cover the window
 * handling a paste it has already been given.
 */
const TRY_IT_GRACE_MS = 1500;

type TryIt =
  | { kind: "waiting" }
  | { kind: "listening" }
  | { kind: "worked" }
  | { kind: "not-pasted" }
  | { kind: "wrong-paste" }
  | { kind: "nothing-heard" }
  | { kind: "failed"; message: string };

const squash = (s: string) => s.replace(/\s+/g, " ").trim();

function tryItDetail(result: TryIt, hold: string, historyOn: boolean): string {
  switch (result.kind) {
    case "waiting":
      return `Click the box, ${hold}, and say something.`;
    case "listening":
      return "Listening…";
    case "worked":
      return "It works. Your words will appear like this in any app you type in.";
    case "not-pasted":
      return "Macalla heard you but could not paste into that app. Try again.";
    case "wrong-paste":
      return `Macalla heard you, but something else pasted instead of your words. That is a fault in Macalla, not a setting.${historyOn ? " Your words are in History." : ""}`;
    case "nothing-heard":
      return "Nothing was heard. Check the microphone named below, then try again.";
    case "failed":
      return result.message;
  }
}

function termsLine(terms: number): string {
  if (terms === 0) {
    return "Your dictionary is empty. You can add words Macalla gets wrong from History.";
  }
  return `Your dictionary has ${terms} ${terms === 1 ? "term" : "terms"}.`;
}

/**
 * The checklist's last row: prove it works without leaving the window. Click
 * into the box, hold the shortcut, speak, and the words paste here, which
 * exercises the microphone, the shortcut, the engine and paste in one go.
 *
 * The verdict joins two separate signals, and keeping them apart is the
 * point. The "dictation" event says what Macalla heard; the box says what
 * landed. Heard but nothing landed points at Accessibility. Nothing heard
 * points at the microphone or the engine. Something landed that is not the
 * words means the clipboard was read after it was restored, which is our bug
 * and must not be blamed on a setting. Only a dictation that starts while the
 * box has focus counts, so dictating into another app with this window open
 * does not tick it.
 */
function TryItStep({
  shortcutName,
  onOpenAccessibility,
}: {
  shortcutName: string | null;
  /** Opens Accessibility's pane, where this platform has one; `null` where
   * it does not, and then there is no button. */
  onOpenAccessibility: (() => void) | null;
}) {
  const box = useRef<HTMLTextAreaElement | null>(null);
  // Refs rather than state: the listeners are registered once and must read
  // the current values, not the ones from the render that registered them.
  const armed = useRef(false);
  const landing = useRef(false);
  const heard = useRef("");
  const before = useRef("");
  const graceTimer = useRef<number | undefined>(undefined);
  const [result, setResult] = useState<TryIt>({ kind: "waiting" });
  const [terms, setTerms] = useState<number | null>(null);
  // Off until known: the message must not point at History that is not kept.
  const [historyOn, setHistoryOn] = useState(false);

  const landed = () => heard.current !== "" && squash(box.current?.value ?? "").includes(heard.current);

  useEffect(() => {
    dictionaryInfo()
      .then((info) => setTerms(info.terms))
      .catch(() => setTerms(null));
    historyRetention()
      .then((r) => setHistoryOn(r.current !== "off"))
      .catch(() => setHistoryOn(false));
    const settle = (next: TryIt) => {
      armed.current = false;
      landing.current = false;
      window.clearTimeout(graceTimer.current);
      setResult(next);
    };
    const subscriptions = [
      listen<string>("dictation-state", (e) => {
        if (e.payload === "listening" && box.current && document.activeElement === box.current) {
          armed.current = true;
          landing.current = false;
          heard.current = "";
          before.current = squash(box.current.value);
          window.clearTimeout(graceTimer.current);
          setResult({ kind: "listening" });
        }
      }),
      listen<string>("dictation", (e) => {
        if (!armed.current || squash(e.payload) === "") {
          return;
        }
        heard.current = squash(e.payload);
        if (landed()) {
          settle({ kind: "worked" });
          return;
        }
        armed.current = false;
        landing.current = true;
        graceTimer.current = window.setTimeout(() => {
          if (!landing.current) {
            return;
          }
          const changed = squash(box.current?.value ?? "") !== before.current;
          settle({ kind: changed ? "wrong-paste" : "not-pasted" });
        }, TRY_IT_GRACE_MS);
      }),
      listen<null>("dictation-empty", () => {
        if (armed.current) {
          settle({ kind: "nothing-heard" });
        }
      }),
      listen<string>("dictation-error", (e) => {
        if (armed.current) {
          settle({ kind: "failed", message: e.payload });
        }
      }),
      listen<null>("dictation-discarded", () => {
        if (armed.current) {
          settle({ kind: "waiting" });
        }
      }),
    ];
    return () => {
      window.clearTimeout(graceTimer.current);
      subscriptions.forEach((s) => s.then((unlisten) => unlisten()));
    };
  }, []);

  const onInput = () => {
    if (landing.current && landed()) {
      landing.current = false;
      window.clearTimeout(graceTimer.current);
      setResult({ kind: "worked" });
    }
  };

  const worked = result.kind === "worked";
  const trouble =
    result.kind === "not-pasted" ||
    result.kind === "wrong-paste" ||
    result.kind === "nothing-heard" ||
    result.kind === "failed";
  const hold = shortcutName ? `hold ${shortcutName}` : "hold the shortcut";
  return (
    <li className={`step ${worked ? "step-done" : "step-required"}`}>
      <span className="step-mark">{worked ? "✓" : "○"}</span>
      <div className="step-body">
        <span className="step-title">Try it</span>{" "}
        <span className={trouble ? "card-error" : "step-detail"}>{tryItDetail(result, hold, historyOn)}</span>
        <textarea
          ref={box}
          className="try-box"
          aria-label="Try dictating here"
          rows={2}
          onInput={onInput}
        />
        {result.kind === "not-pasted" && onOpenAccessibility && (
          <div className="button-row">
            <button type="button" className="button" onClick={onOpenAccessibility}>
              Open System Settings
            </button>
          </div>
        )}
        {terms !== null && <p className="step-action">{termsLine(terms)}</p>}
      </div>
    </li>
  );
}

// The first-launch checklist: a checklist, plain English, no modals, one Continue. The
// list re-reads itself every two seconds while something is not done, so a
// tick appears as soon as a grant lands in System Settings, without a
// relaunch. Once everything is done it says so and offers to get out of the
// way; after that it is not worth a card. "After that" outlasts the page: a
// setup already complete on the first read, at launch, was finished in an
// earlier run, so "You're all set" is not shown again every launch. A step
// that stops being done -- a permission revoked -- brings the card back.
export function SetupCard({
  shortcutName,
  onOpenModels,
}: {
  shortcutName: string | null;
  onOpenModels: () => void;
}) {
  const [steps, setSteps] = useState<StepSummary[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [dismissed, setDismissed] = useState(false);
  const firstRead = useRef(true);
  const [models, refreshModels] = useOnboardingModels();

  const refresh = () => {
    setupSteps()
      .then((read) => {
        if (firstRead.current) {
          firstRead.current = false;
          if (read.every((s) => s.state !== "required")) setDismissed(true);
        }
        setSteps(read);
      })
      .catch((e: unknown) => setError(String(e)));
  };

  useEffect(() => {
    refresh();
    const timer = window.setInterval(refresh, 2000);
    return () => window.clearInterval(timer);
  }, []);

  const ask = (id: string) => {
    requestPermission(id)
      .then(refresh)
      .catch((e: unknown) => setError(String(e)));
  };

  const open = (id: string) => {
    openSettingsPane(id).catch((e: unknown) => setError(String(e)));
  };

  const done = () => {
    setDismissed(true);
    finishSetup().catch((e: unknown) => setError(String(e)));
  };

  if (!steps || (dismissed && steps.every((s) => s.state !== "required"))) {
    return null;
  }
  // Which steps are this platform's permissions, and which of them can be
  // asked for or have a pane, is the platform's answer (`StepSummary`'s
  // flags): the page never decides which OS it is on.
  const needs = steps.filter((s) => s.permission);
  const also = steps.filter((s) => !s.permission);
  // The rest of the list, less the engine row where the speech model step
  // below stands in for it.
  const rest = also.filter((s) => !(s.id === "engine" && models));
  const granted = needs.filter((s) => s.state === "done").length;
  const missing = needs.filter((s) => s.state !== "done").map((s) => s.title);
  // Setup is done when nothing required is left, as the core's
  // `Checklist::is_ready` says: an optional step's state is "optional", never
  // "done", so waiting for every step to be "done" never let Continue show.
  const allDone = steps.every((s) => s.state !== "required");
  return (
    <section className="card">
      <h2>
        {allDone ? "You're all set" : "Getting started"}
        {/* Only a platform with permissions to grant counts them; Windows
            and Linux send none. */}
        {needs.length > 0 && (
          <span className="progress">
            {granted} of {needs.length} permissions
          </span>
        )}
      </h2>
      {allDone ? (
        <p>{shortcutName ? `Hold ${shortcutName} to dictate.` : "Hold the shortcut to dictate."}</p>
      ) : (
        needs.length > 0 && (
          <p>
            {missing.length > 0
              ? `Still needed from macOS: ${missing.join(", ")}.`
              : "Macalla needs a few things from macOS before it can hear you and type for you."}
          </p>
        )
      )}
      {error && <p className="card-error">{error}</p>}
      {needs.length > 0 && (
      <ul className="steps">
        {needs.map((s) => (
          <li key={s.id} className={`step step-${s.state}`}>
            <span className="step-mark">{stepMark(s.state)}</span>
            <div className="step-body">
              <span className="step-title">{s.title}</span>{" "}
              <span className="step-detail">{s.detail}</span>
              {s.action && s.state !== "done" && (
                <p className="step-action">{s.action}</p>
              )}
              {s.state !== "done" && (
                <div className="button-row">
                  {s.ask && (
                    <button type="button" className="button" onClick={() => ask(s.id)}>
                      Ask
                    </button>
                  )}
                  {s.settings && (
                    <button type="button" className="button" onClick={() => open(s.id)}>
                      Open System Settings
                    </button>
                  )}
                </div>
              )}
            </div>
          </li>
        ))}
      </ul>
      )}
      {rest.length > 0 && (
        <ul className="steps steps-also">
          {rest.map((s) => (
            <li key={s.id} className={`step step-${s.state}`}>
              <span className="step-mark">{stepMark(s.state)}</span>
              <div className="step-body">
                <span className="step-title">{s.title}</span>{" "}
                <span className="step-detail">{s.detail}</span>
                {s.action && s.state !== "done" && (
                  <p className="step-action">{s.action}</p>
                )}
                {s.id === "engine" && s.state !== "done" && (
                  <div className="button-row">
                    <button type="button" className="button" onClick={onOpenModels}>
                      Open Models
                    </button>
                  </div>
                )}
              </div>
            </li>
          ))}
        </ul>
      )}
      {/* The engine row becomes the speech model step once its view is
          here; until then, and if it cannot be read, it is the row above.
          A choice to make, so not muted like the rows above it. */}
      {models && (
        <ul className="steps steps-models">
          {also
            .filter((s) => s.id === "engine")
            .map((s) => (
              <SpeechModelStep
                key={s.id}
                summary={s}
                view={models.speech}
                onChanged={() => {
                  refreshModels();
                  refresh();
                }}
              />
            ))}
          {models.meetings && <MeetingsStep view={models.meetings} onChanged={refreshModels} />}
        </ul>
      )}
      {/* Hearing a dictation needs the microphone and the key, not
          Accessibility. Without Accessibility the words still arrive, and
          saying they could not be pasted is the most useful thing this row
          can do. Waiting for all three made that message unreachable: the
          two-second re-read took the row away as soon as the grant went.
          It waits for an engine too: where there are no permissions to
          grant, the check above passes on the first launch, before the
          default model has downloaded. */}
      {needs.filter((s) => s.id !== "accessibility").every((s) => s.state === "done") &&
        steps.every((s) => s.id !== "engine" || s.state !== "required") && (
        <ul className="steps steps-try">
          <TryItStep
            shortcutName={shortcutName}
            onOpenAccessibility={
              needs.some((s) => s.id === "accessibility" && s.settings)
                ? () => open("accessibility")
                : null
            }
          />
        </ul>
      )}
      {allDone && (
        <button type="button" className="button" onClick={done}>
          Continue
        </button>
      )}
    </section>
  );
}

/**
 * Which microphone is being listened through, and which to use. It changes
 * underneath the person -- a headset connects, a dock is unplugged -- and
 * "dictation does not work" is how the wrong one presents, so the card
 * follows the dictation thread's announcements rather than asking once, and
 * lists the devices again whenever the one in use changes or the window
 * comes back.
 */
export function MicrophoneCard() {
  const [device, setDevice] = useState<string | null>(null);
  const [view, setView] = useState<MicrophoneView | null>(null);
  const [error, setError] = useState<string | null>(null);

  const refresh = () => {
    microphones()
      .then(setView)
      .catch((e: unknown) => setError(String(e)));
  };

  useEffect(() => {
    inputDevice()
      .then(setDevice)
      .catch(() => setDevice(null));
    refresh();
    const subscription = listen<string | null>("dictation-device", (e) => {
      setDevice(e.payload);
      refresh();
    });
    // A microphone plugged in while the window was away.
    window.addEventListener("focus", refresh);
    return () => {
      subscription.then((unlisten) => unlisten());
      window.removeEventListener("focus", refresh);
    };
  }, []);

  const choose = (value: string) => {
    setError(null);
    microphoneChoose(value === "" ? null : value)
      .then(refresh)
      .catch((e: unknown) => setError(String(e)));
  };

  const chosen = view?.chosen ?? null;
  const connected = chosen !== null && view !== null && view.names.includes(chosen);

  let status: string;
  if (chosen !== null && view !== null && !connected) {
    status = device
      ? `${chosen} is not connected, so Macalla is listening through ${device}.`
      : `${chosen} is not connected.`;
  } else if (!device) {
    status = "No microphone has been opened yet.";
  } else if (chosen !== null && device !== chosen) {
    status = `Switching to ${chosen}.`;
  } else {
    status = `Listening through ${device}.`;
  }

  return (
    <section className="card">
      <h2>Microphone</h2>
      <p>{status}</p>
      {view && (
        <label className="setting-row">
          <span>Use</span>
          <select className="select" value={chosen ?? ""} onChange={(e) => choose(e.target.value)}>
            {view.rows.map((row) => (
              <option key={row.value} value={row.value}>
                {row.label}
              </option>
            ))}
          </select>
        </label>
      )}
      {error && <p className="card-error">{error}</p>}
    </section>
  );
}

const RECORD_VALUE = "\u0000record";

/**
 * The Parse syntax for one non-modifier keydown, or null when the key pressed
 * is itself a modifier (those are captured on release, see the recorder).
 * Letters and digits by their physical key, so Option+D is "d" and not the
 * "∂" it types. Such a key is held with a modifier only to show the person it
 * is refused: the keyboard tap does not swallow it, so it would type.
 */
function chordFrom(e: KeyboardEvent): string | null {
  if (["Meta", "Control", "Alt", "Shift", "Fn", "CapsLock"].includes(e.key)) return null;
  let key = e.code.toLowerCase();
  if (e.code.startsWith("Key")) key = e.code.slice(3).toLowerCase();
  else if (e.code.startsWith("Digit")) key = e.code.slice(5);
  const parts: string[] = [];
  if (e.metaKey) parts.push("cmd");
  if (e.ctrlKey) parts.push("ctrl");
  if (e.altKey) parts.push("option");
  if (e.shiftKey) parts.push("shift");
  parts.push(key);
  return parts.join("+");
}

/**
 * The Parse syntax for a modifier key by its physical code, with its side, or
 * null for any other key. A single modifier held on its own is the only custom
 * shortcut the recorder can set: a printing key would type, a two-modifier
 * chord is ambiguous for a hold, and the webview never sees the Fn key (it is
 * offered as a preset on macOS instead).
 */
function sidedModifier(code: string): string | null {
  const m = /^(Shift|Control|Alt|Meta)(Left|Right)$/.exec(code);
  if (!m) return null;
  const word = { Shift: "shift", Control: "control", Alt: "alt", Meta: "meta" }[m[1]];
  return `${m[2].toLowerCase()} ${word}`;
}

export function ShortcutCard({ onChanged }: { onChanged: () => void }) {
  const [view, setView] = useState<ShortcutView | null>(null);
  const [recording, setRecording] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const refresh = () => {
    shortcutView()
      .then(setView)
      .catch((e: unknown) => setError(String(e)));
  };

  useEffect(refresh, []);

  // The recorder pauses the listener for exactly as long as it is open, so
  // every way out -- a key, Cancel, Esc, leaving the page -- unpauses it. A
  // single modifier held on its own is captured on release; a printing key is
  // sent at once so the Rust side can say it would type.
  useEffect(() => {
    if (!recording) return;
    shortcutRecord(true).catch((e: unknown) => setError(String(e)));

    const held = new Set<string>();
    const seen: string[] = [];
    let sawPrintingKey = false;
    let done = false;

    const commit = (text: string) => {
      // One choice per recording: a second keydown before the first reply
      // lands must not fire shortcutChoose again.
      if (done) return;
      done = true;
      shortcutChoose(text)
        .then(() => {
          setError(null);
          refresh();
          onChanged();
        })
        .catch((err: unknown) => setError(String(err)))
        .finally(() => setRecording(false));
    };

    const onKeyDown = (e: KeyboardEvent) => {
      e.preventDefault();
      if (e.repeat) return;
      if (e.key === "Escape") {
        setRecording(false);
        return;
      }
      const mod = sidedModifier(e.code);
      if (mod) {
        held.add(e.code);
        seen.push(mod);
        return;
      }
      // A non-modifier key: send it so a refusal (it would type) is shown.
      const chord = chordFrom(e);
      if (chord === null) return;
      sawPrintingKey = true;
      commit(chord);
    };

    const onKeyUp = (e: KeyboardEvent) => {
      if (!sidedModifier(e.code)) return;
      e.preventDefault();
      held.delete(e.code);
      if (held.size > 0 || sawPrintingKey) return;
      // Everything is released and no printing key was pressed. One modifier
      // held on its own is the shortcut; two or more is sent so the Rust side
      // refuses it rather than guessing which one is the trigger.
      const unique = Array.from(new Set(seen));
      commit(unique.length === 1 ? unique[0] : unique.join("+"));
    };

    // If focus leaves mid-press (Cmd+Tab, say) the key-ups never arrive, so
    // forget what was held rather than wait on a release that cannot come.
    const onBlur = () => {
      held.clear();
      seen.length = 0;
    };

    window.addEventListener("keydown", onKeyDown, true);
    window.addEventListener("keyup", onKeyUp, true);
    window.addEventListener("blur", onBlur);
    return () => {
      window.removeEventListener("keydown", onKeyDown, true);
      window.removeEventListener("keyup", onKeyUp, true);
      window.removeEventListener("blur", onBlur);
      shortcutRecord(false).catch(() => undefined);
    };
  }, [recording]);

  const choose = (value: string) => {
    setError(null);
    if (value === RECORD_VALUE) {
      setRecording(true);
      return;
    }
    shortcutChoose(value)
      .then(() => {
        refresh();
        onChanged();
      })
      .catch((e: unknown) => setError(String(e)));
  };

  if (!view) return null;
  const note = view.rows.find((row) => row.value === view.chosen)?.note ?? null;
  return (
    <section className="card">
      <h2>{view.heading}</h2>
      <p>{view.about}</p>
      <label className="setting-row">
        <select
          className="select"
          value={view.chosen}
          disabled={recording}
          onChange={(e) => choose(e.target.value)}
        >
          {view.rows.map((row) => (
            <option key={row.value} value={row.value}>
              {row.label}
            </option>
          ))}
          <option value={RECORD_VALUE}>{view.record_option}</option>
        </select>
      </label>
      {recording && (
        <div className="setting-row">
          <span>{view.press_the_keys}</span>
          <button type="button" className="button" onClick={() => setRecording(false)}>
            {view.cancel}
          </button>
        </div>
      )}
      {note && <p className="card-meta">{note}</p>}
      {error && <p className="card-error">{error}</p>}
    </section>
  );
}
