// SPDX-License-Identifier: MIT
//
// Dev-only: draws the meeting pill's real components (`../pillView`) with
// fixed data in a browser, so every state can be looked at with `npx vite`
// and no Tauri app running. Imported only from pill.tsx, only when
// `import.meta.env.DEV` is true and the page URL has `?preview` -- see
// ./README.md. Never imported by a release build.
//
// `pill.html?preview&state=` one of `collapsed` (the default), `open` (the
// panel with a long call), `few` (the panel with two lines, so the
// transcript's start can be seen under the header), `dropped` (the panel
// with the speaker-labels notice) or `desk` (a fake screen with the pill on
// its right edge and a static lookalike of the dictation overlay at
// bottom-centre; add `&pill=open` to show the pill open there). A click on
// the pill opens it, and Esc or the × collapses it. The clock runs and the
// partial line grows a word a second; `&hold` stops both, for screenshots.
// My notes takes typing, as the app's does, and keeps it in the page.
//
// Written with `createElement` rather than JSX so it stays a `.ts` file.

import { createElement as h, useEffect, useState } from "react";
import ReactDOM from "react-dom/client";
import type { PillWords } from "../commands";
import { overlayWords } from "../overlayWords";
import { Collapsed, Panel, type PillLine } from "../pillView";
import "../overlay.css";
import "./pillPreview.css";

/**
 * Copies of the Rust catalogue's entries (`pill_words`), for the preview
 * only: the app reads them from Rust.
 */
const WORDS = {
  you: "You",
  others: "Others",
  recording: "Recording",
  finish: "Finish",
  notes: "My notes",
  notes_placeholder: "Write anything you want to keep from this call.",
  show_transcript: "Show the live transcript",
  hide_transcript: "Hide the live transcript",
} as const satisfies PillWords;

/** The live meeting's notice, as `meeting_words.rs` words it. */
const LABELS_DROPPED =
  "Speaker labels stopped because this computer could not keep up with telling the voices apart. Everyone on the call now shows as Others.";

// Obviously fake dialogue.
const AOIFE = "Aoife Byrne";
const BRIAN = "Brian Walsh";
const LONG: PillLine[] = [
  { speaker: AOIFE, text: "Thanks for joining. First item is the release date." },
  { speaker: "you", text: "The test run passed last night, so I think Friday is realistic." },
  { speaker: BRIAN, text: "Works for me. I will write the notes and send them round." },
  { speaker: AOIFE, text: "Good. Then the only open question is the Windows build." },
  { speaker: "you", text: "It built on the second try. The first one ran out of disk." },
  { speaker: BRIAN, text: "Can we clear the cache on that machine before Friday?" },
  { speaker: AOIFE, text: "I can do that this afternoon." },
  { speaker: "you", text: "Then I will start the release build on Thursday evening." },
  { speaker: BRIAN, text: "And the notes go out once it is up." },
];
const FEW: PillLine[] = LONG.slice(0, 2);
const DROPPED: PillLine[] = LONG.slice(0, 4).map((line, i) =>
  i >= 2 ? { ...line, speaker: "others" } : line,
);
const PARTIAL = "Brian, can you check whether that build still fails on long";

const params = new URLSearchParams(window.location.search);
const state = params.get("state") ?? "collapsed";
const hold = params.has("hold");
const START_MS = 12 * 60_000 + 34_000;

function linesFor(words: number): PillLine[] {
  const partial = PARTIAL.split(" ").slice(0, words).join(" ");
  if (state === "few") {
    return FEW;
  }
  const finished = state === "dropped" ? DROPPED : LONG;
  return [...finished, { speaker: state === "dropped" ? "others" : BRIAN, text: partial, partial: true }];
}

function PreviewPill() {
  const [open, setOpen] = useState(
    state === "open" ||
      state === "few" ||
      state === "dropped" ||
      (state === "desk" && params.get("pill") === "open"),
  );
  const [elapsed, setElapsed] = useState(START_MS);
  const [words, setWords] = useState(9);
  const [stopping, setStopping] = useState(false);
  const [notes, setNotes] = useState("");
  useEffect(() => {
    if (hold) {
      return;
    }
    const timer = window.setInterval(() => {
      setElapsed((e) => e + 1000);
      setWords((w) => (w >= PARTIAL.split(" ").length ? 3 : w + 1));
    }, 1000);
    return () => window.clearInterval(timer);
  }, []);
  return open
    ? h(Panel, {
        words: WORDS,
        elapsedMs: elapsed,
        lines: linesFor(words),
        notice: state === "dropped" ? LABELS_DROPPED : null,
        stopping,
        notes: { value: notes, onChange: setNotes },
        onFinish: () => setStopping(true),
        onCollapse: () => setOpen(false),
      })
    : h(Collapsed, {
        words: WORDS,
        elapsedMs: elapsed,
        onOpen: () => setOpen(true),
        onDrag: () => undefined,
      });
}

const BAR_HEIGHTS = [0.2, 0.35, 0.5, 0.3, 0.7, 0.9, 0.6, 0.4, 0.55, 0.8, 0.45, 0.25];

/** A static lookalike of the dictation overlay: see overlay.tsx for the real one. */
function OverlayLookalike() {
  const bars = Array.from({ length: 48 }, (_, i) =>
    h("span", { key: i, style: { height: `${Math.round(BAR_HEIGHTS[i % BAR_HEIGHTS.length] * 100)}%` } }),
  );
  return h(
    "div",
    { className: "overlay lookalike" },
    h(
      "div",
      { className: "top" },
      h("div", { className: "waveform lookalike-wave", "aria-hidden": true }, bars),
      h(
        "div",
        { className: "overlay-buttons" },
        h("button", { type: "button", className: "overlay-button cancel", "aria-label": overlayWords.cancelDictation }),
        h("button", { type: "button", className: "overlay-button finish", "aria-label": overlayWords.finishDictation }),
      ),
    ),
    h("p", { className: "partial" }, "Can you send the invoice to Aoife before lunch"),
    h("p", { className: "hint" }, h("span", { className: "left" }, "Listening…")),
  );
}

// The fake screen is drawn at its real size and scaled down as one piece, so
// every size in it is the real one.
const SCREEN = { width: 1440, height: 900, scale: 0.5 };

function Desk() {
  return h(
    "div",
    { className: "desk-frame", style: { width: SCREEN.width * SCREEN.scale, height: SCREEN.height * SCREEN.scale } },
    h(
      "div",
      {
        className: "desk",
        style: { width: SCREEN.width, height: SCREEN.height, transform: `scale(${SCREEN.scale})` },
      },
      h("div", { className: "desk-menubar" }),
      h("div", { className: "desk-window" }),
      h("div", { className: "desk-pill" }, h(PreviewPill)),
      h("div", { className: "desk-overlay" }, h(OverlayLookalike)),
    ),
  );
}

export function mountPillPreview(root: HTMLElement): void {
  document.body.classList.add("preview");
  ReactDOM.createRoot(root).render(state === "desk" ? h(Desk) : h(PreviewPill));
}
