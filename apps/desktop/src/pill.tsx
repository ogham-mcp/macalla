// SPDX-License-Identifier: MIT
//
// The meeting pill: a small pill on the screen edge while a live meeting
// records and, when it is clicked, a panel with the live transcript, My notes
// and Finish. Rust shows, places and hides the window (`src-tauri/src/pill.rs`)
// and says when the panel is open (`pill-open`); this page draws the live
// meeting's own events, the ones the Meetings page hears, and the committed
// lines sent to it alone (`live-meeting-lines`). My notes go to Rust as they
// are written (`meeting_live_set_notes`), which keeps them with the meeting;
// its Finish is the Meetings page's own `meeting_live_stop`. A pill loaded
// mid-meeting reads all of it back (`meeting_running_live`). Every word
// comes from Rust.
//
// What is drawn is in `pillView.tsx`; the browser preview draws the same
// components with fixed data (`?preview`, dev only; see ./preview/README.md).

import React, { useEffect, useRef, useState } from "react";
import ReactDOM from "react-dom/client";
import { listen } from "@tauri-apps/api/event";
import {
  meetingLiveSetNotes,
  meetingLiveStop,
  meetingRunningLive,
  pillCollapse,
  pillDrag,
  pillOpen,
  pillWords,
  type LiveLine,
  type LiveLines,
  type LiveProgress,
  type PillWords,
} from "./commands";
import { forwardKeysOnWindows } from "./forwardKeys";
import { Collapsed, Panel, type PillLine } from "./pillView";
import "./pill.css";

/** A committed line as the panel draws it: its speaker as Rust words them. */
function pillLine(line: LiveLine): PillLine {
  return line.label === null ? { text: line.text } : { speaker: line.label, text: line.text };
}

function Pill() {
  const [words, setWords] = useState<PillWords | null>(null);
  const [open, setOpen] = useState(false);
  const [progress, setProgress] = useState<LiveProgress | null>(null);
  const [lines, setLines] = useState<PillLine[]>([]);
  const [notes, setNotes] = useState("");
  const [stopping, setStopping] = useState(false);
  // The live meeting shown. Lines for any other job are ignored.
  const job = useRef<number | null>(null);
  // The newest lines' generation for that meeting. Lines are sent from more
  // than one thread in Rust, so older ones can arrive after newer ones, and
  // are dropped.
  const newest = useRef(-1);
  // My notes go to Rust on every change, with no wait, so no way the meeting
  // ends can lose a word of them. Rust runs them in the order they are sent;
  // this is the last one, which Finish waits for.
  const lastSent = useRef<Promise<unknown>>(Promise.resolve());
  // Whether My notes was written in for this meeting, so the read of a
  // meeting already running does not write over it.
  const edited = useRef(false);

  useEffect(() => {
    // Whether lines of `generation` are new enough to draw, kept if so.
    const fresh = (generation: number) => {
      if (generation < newest.current) {
        return false;
      }
      newest.current = generation;
      return true;
    };
    // Nothing shown of any meeting.
    const reset = () => {
      edited.current = false;
      newest.current = -1;
      setLines([]);
      setNotes("");
      setStopping(false);
    };
    // A meeting other than the one shown: start afresh for it.
    const follow = (next: number) => {
      if (job.current !== next) {
        job.current = next;
        reset();
      }
    };
    pillWords()
      .then(setWords)
      .catch(() => setWords(null));
    const subscriptions = [
      listen<boolean>("pill-open", (e) => setOpen(e.payload)),
      listen<LiveProgress>("live-meeting-progress", (e) => {
        follow(e.payload.job);
        setProgress(e.payload);
      }),
      listen<LiveLines>("live-meeting-lines", (e) => {
        if (e.payload.job === job.current && fresh(e.payload.generation)) {
          setLines(e.payload.lines.map(pillLine));
        }
      }),
      // However the meeting ended: Rust hides the window on the same event,
      // and has already kept, held or dropped the notes it was sent.
      listen<number>("live-meeting-ended", (e) => {
        if (job.current !== null && e.payload !== job.current) {
          return;
        }
        job.current = null;
        reset();
        setProgress(null);
        setOpen(false);
      }),
    ];
    // A meeting already recording when this page loaded, read once the
    // events that follow it are heard.
    let mounted = true;
    Promise.all(subscriptions)
      .then(() => meetingRunningLive())
      .then((running) => {
        if (!mounted || !running || (job.current !== null && job.current !== running.job)) {
          return;
        }
        follow(running.job);
        if (running.progress) {
          setProgress((p) => p ?? running.progress);
        }
        // Only if no lines as new have been heard meanwhile.
        if (running.generation > newest.current) {
          newest.current = running.generation;
          setLines(running.lines.map(pillLine));
        }
        if (!edited.current) {
          setNotes(running.notes);
        }
      })
      .catch(() => undefined);
    return () => {
      mounted = false;
      subscriptions.forEach((s) => void s.then((unlisten) => unlisten()));
    };
  }, []);

  if (!words || !progress) {
    return null;
  }
  if (!open) {
    return (
      <Collapsed
        words={words}
        elapsedMs={progress.heard_ms}
        onOpen={() => void pillOpen().catch(() => undefined)}
        onDrag={(dy, done) => void pillDrag(dy, done).catch(() => undefined)}
      />
    );
  }
  return (
    <Panel
      words={words}
      elapsedMs={progress.heard_ms}
      lines={lines}
      // Sound no longer saved matters more during a call than speaker
      // labels, and both matter more than a call that moved and was followed,
      // so that is shown only when nothing else is.
      notice={
        progress.recording_stopped ?? progress.separation_dropped ?? progress.call_audio_moved
      }
      stopping={stopping}
      notes={{
        value: notes,
        onChange: (value) => {
          setNotes(value);
          edited.current = true;
          const current = job.current;
          if (current === null) {
            return;
          }
          lastSent.current = meetingLiveSetNotes(current, value).catch(() => undefined);
        },
      }}
      onFinish={() => {
        setStopping(true);
        // After the last of My notes, so the meeting is kept with every word
        // of it; the field takes nothing more meanwhile.
        lastSent.current
          .then(() => meetingLiveStop())
          // Finish can be pressed again.
          .catch(() => setStopping(false));
      }}
      onCollapse={() => void pillCollapse().catch(() => undefined)}
    />
  );
}

const root = document.getElementById("root");
if (!root) {
  throw new Error("missing #root element");
}

// Dev-only browser preview (see src/preview/README.md): with `?preview` on
// the URL in a dev server, draw the pill's components with fixed data.
// `import.meta.env.DEV` is false in a release build, so this branch and
// everything it imports are gone from `dist`; scripts/check-no-preview.mjs
// checks that.
if (import.meta.env.DEV && new URLSearchParams(window.location.search).has("preview")) {
  const { mountPillPreview } = await import("./preview/pillPreview");
  mountPillPreview(root);
} else {
  // The open panel takes focus for My notes, so on Windows it passes its
  // keys to the shortcut, or a push-to-talk key released here would not be
  // heard (see forwardKeys).
  forwardKeysOnWindows();
  // The page fills the window, whose shape is the pill's or the panel's.
  document.body.classList.add("in-window");
  ReactDOM.createRoot(root).render(
    <React.StrictMode>
      <Pill />
    </React.StrictMode>,
  );
}
