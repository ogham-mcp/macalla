// SPDX-License-Identifier: MIT
import { useState } from "react";
import {
  type TermView,
} from "./commands";

/** "neeve, neev" as the form takes it, into the list the file keeps. */
function splitSpoken(text: string): string[] {
  return text
    .split(/[,\n]/)
    .map((s) => s.trim())
    .filter((s) => s.length > 0);
}

interface TermFormProps {
  /** What the term is now; empty for a new one. */
  initial: TermView;
  /** The button's label. */
  submit: string;
  onSubmit: (written: string, spoken: string[]) => Promise<void>;
  onCancel?: () => void;
}

/**
 * One form for adding and editing: the written form, and how it gets heard.
 * The spoken forms are what makes a correction fire, so they are never hidden.
 */
export function TermForm({ initial, submit, onSubmit, onCancel }: TermFormProps) {
  const [written, setWritten] = useState(initial.written);
  const [spoken, setSpoken] = useState(initial.spoken.join(", "));
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);

  const save = () => {
    setBusy(true);
    onSubmit(written.trim(), splitSpoken(spoken))
      .then(() => {
        setError(null);
        if (!onCancel) {
          setWritten("");
          setSpoken("");
        }
      })
      .catch((e: unknown) => setError(String(e)))
      .finally(() => setBusy(false));
  };

  return (
    <div className="term-form">
      <label className="term-field">
        <span>Comes out as</span>
        <input
          value={written}
          onChange={(e) => setWritten(e.target.value)}
          placeholder="Niamh"
          autoFocus={initial.written === ""}
        />
      </label>
      <label className="term-field">
        <span>Heard as</span>
        <input
          value={spoken}
          onChange={(e) => setSpoken(e.target.value)}
          placeholder="neeve, neev"
        />
      </label>
      {error && <p className="card-error">{error}</p>}
      <div className="button-row">
        <button type="button" className="button" onClick={save} disabled={busy || written.trim() === ""}>
          {submit}
        </button>
        {onCancel && (
          <button type="button" className="button" onClick={onCancel}>
            Cancel
          </button>
        )}
      </div>
    </div>
  );
}
