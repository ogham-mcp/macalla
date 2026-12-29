// SPDX-License-Identifier: MIT
//
// What the meeting pill draws, from what it is given: the collapsed pill (a
// recording dot and the elapsed time) and the open panel (the live
// transcript, My notes and Finish). No Tauri call is made here; `pill.tsx`
// gives these the live meeting and its commands, and the browser preview
// (`preview/pillPreview.ts`) gives them fixed data. Every word comes in
// `words`, from Rust's catalogue.

import { useEffect, useLayoutEffect, useRef } from "react";
import type { PillWords } from "./commands";

export interface PillLine {
  /**
   * `"you"`, `"others"`, or a speaker's name as it is shown; none in a
   * microphone-only meeting, whose lines name no speaker.
   */
  speaker?: string;
  text: string;
  /** The line still being heard. */
  partial?: boolean;
}

/** mm:ss, or hh:mm:ss past the hour. */
export function clock(ms: number): string {
  const total = Math.max(0, Math.floor(ms / 1000));
  const two = (n: number) => String(n).padStart(2, "0");
  const h = Math.floor(total / 3600);
  const m = Math.floor(total / 60) % 60;
  const s = total % 60;
  return h > 0 ? `${two(h)}:${two(m)}:${two(s)}` : `${two(m)}:${two(s)}`;
}

function speakerName(speaker: string, words: PillWords): string {
  return speaker === "you" ? words.you : speaker === "others" ? words.others : speaker;
}

/** How far a press may wander, in points, and still be a click, not a drag. */
const DRAG_SLOP = 3;

/**
 * The collapsed pill. A click opens the panel; a press that moves up or down
 * drags the pill along its edge (`onDrag`, `dy` from where the press began,
 * `done` on release).
 */
export function Collapsed({
  words,
  elapsedMs,
  onOpen,
  onDrag,
}: {
  words: PillWords;
  elapsedMs: number;
  onOpen: () => void;
  onDrag: (dy: number, done: boolean) => void;
}) {
  const press = useRef<{ y: number; moved: boolean } | null>(null);
  // A drag's release is followed by a click, which must not open the panel.
  const dragged = useRef(false);
  const release = (screenY: number) => {
    const held = press.current;
    press.current = null;
    if (held?.moved) {
      dragged.current = true;
      onDrag(screenY - held.y, true);
    }
  };
  return (
    <button
      type="button"
      className="pill"
      aria-label={words.show_transcript}
      title={words.show_transcript}
      onPointerDown={(e) => {
        if (e.button !== 0) {
          return;
        }
        e.currentTarget.setPointerCapture(e.pointerId);
        press.current = { y: e.screenY, moved: false };
      }}
      onPointerMove={(e) => {
        const held = press.current;
        if (!held) {
          return;
        }
        const dy = e.screenY - held.y;
        if (!held.moved && Math.abs(dy) < DRAG_SLOP) {
          return;
        }
        held.moved = true;
        onDrag(dy, false);
      }}
      onPointerUp={(e) => release(e.screenY)}
      onPointerCancel={(e) => release(e.screenY)}
      onClick={() => {
        if (dragged.current) {
          dragged.current = false;
          return;
        }
        onOpen();
      }}
    >
      <span className="pill-dot" aria-hidden="true" />
      <span className="pill-time">{clock(elapsedMs)}</span>
    </button>
  );
}

/** How close to the bottom, in points, still counts as at the bottom. */
const BOTTOM_SLOP = 4;

/**
 * The live transcript: lines from the top, the newest at the bottom. Once
 * they overflow it follows the newest line, until the person scrolls up, and
 * again once they scroll back down.
 */
function Transcript({ lines, words }: { lines: PillLine[]; words: PillWords }) {
  const box = useRef<HTMLDivElement>(null);
  const following = useRef(true);
  useLayoutEffect(() => {
    const el = box.current;
    if (el && following.current) {
      el.scrollTop = el.scrollHeight;
    }
  }, [lines]);
  return (
    <div
      className="transcript"
      tabIndex={0}
      ref={box}
      onScroll={(e) => {
        const el = e.currentTarget;
        following.current = el.scrollTop + el.clientHeight >= el.scrollHeight - BOTTOM_SLOP;
      }}
    >
      {lines.map((line, i) => (
        <p key={i} className={line.partial ? "line partial" : "line"}>
          {line.speaker !== undefined && <span className="who">{speakerName(line.speaker, words)}</span>}
          {line.text}
        </p>
      ))}
    </div>
  );
}

/**
 * My notes. Without `onChange` the field is shown with its placeholder and
 * takes nothing; with it, it takes typing, and `onChange` is told each
 * change.
 */
export interface Notes {
  value: string;
  onChange?: (value: string) => void;
}

/** The open panel. Esc or the × collapses it. */
export function Panel({
  words,
  elapsedMs,
  lines,
  notice,
  stopping,
  notes,
  onFinish,
  onCollapse,
}: {
  words: PillWords;
  elapsedMs: number;
  lines: PillLine[];
  /** The speaker-labels-stopped sentence, or null. */
  notice: string | null;
  /** Finish was pressed and the meeting is ending: My notes takes nothing. */
  stopping: boolean;
  notes: Notes;
  onFinish: () => void;
  onCollapse: () => void;
}) {
  const panel = useRef<HTMLElement>(null);
  const field = useRef<HTMLTextAreaElement>(null);
  const editable = notes.onChange !== undefined && !stopping;
  // Focus goes to My notes as the panel opens, or, while it takes nothing,
  // as once Finish is pressed, to the panel itself, so Esc is heard.
  useEffect(() => {
    (editable ? field.current : panel.current)?.focus();
  }, [editable]);
  return (
    <section
      className="panel"
      aria-label={words.recording}
      tabIndex={-1}
      ref={panel}
      onKeyDown={(e) => {
        if (e.key === "Escape") {
          e.preventDefault();
          onCollapse();
        }
      }}
    >
      <header className="panel-head">
        <span className="panel-status">
          <span className="pill-dot" aria-hidden="true" />
          <span className="pill-time">{clock(elapsedMs)}</span>
        </span>
        <span className="panel-buttons">
          <button type="button" className="panel-button primary" disabled={stopping} onClick={onFinish}>
            {words.finish}
          </button>
          <button
            type="button"
            className="panel-close"
            aria-label={words.hide_transcript}
            title={words.hide_transcript}
            onClick={onCollapse}
          >
            <svg width="10" height="10" viewBox="0 0 10 10" aria-hidden="true">
              <path d="M2 2 8 8M8 2 2 8" stroke="currentColor" strokeWidth="1.4" strokeLinecap="round" />
            </svg>
          </button>
        </span>
      </header>
      {notice && <p className="panel-notice">{notice}</p>}
      <Transcript lines={lines} words={words} />
      <label className="notes">
        <span className="notes-label">{words.notes}</span>
        <textarea
          ref={field}
          placeholder={words.notes_placeholder}
          value={notes.value}
          disabled={!editable}
          onChange={(e) => notes.onChange?.(e.target.value)}
          rows={3}
        />
      </label>
    </section>
  );
}
