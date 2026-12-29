// SPDX-License-Identifier: MIT
import { useEffect, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import {
  dictionaryAdd,
  dictionaryWords,
  type DictionaryWords,
  historyCopy,
  historyDelete,
  historyList,
  historyRetention,
  historySendAgain,
  historySetRetention,
  type HistoryItem,
  type SentAgain,
  type RetentionView,
} from "../commands";
import { TermForm } from "../TermForm";
import { fill } from "../fill";

function when(tsMs: number): string {
  return new Date(tsMs).toLocaleString();
}

/** Which history item the current selection sits in, and what it says. */
function selectedInHistory(): { id: number; heard: string } | null {
  const selection = window.getSelection();
  if (!selection || selection.rangeCount === 0 || selection.isCollapsed) {
    return null;
  }
  const node = selection.getRangeAt(0).commonAncestorContainer;
  const element = node instanceof Element ? node : node.parentElement;
  const item = element?.closest<HTMLElement>("[data-history-id]");
  const id = Number(item?.dataset.historyId);
  const heard = selection.toString().trim();
  if (!item || !Number.isFinite(id) || heard === "") {
    return null;
  }
  return { id, heard };
}

/**
 * Said in place of the "Add to dictionary" form when `dictionaryWords`
 * itself could not be loaded. Deliberately lives only here, not in
 * `dictionary_words.rs` (which explains why in a comment where the
 * constant would otherwise be): it is shown exactly when the catalogue
 * that sentence would come from could not be fetched, so asking
 * `dictionaryWords` again would be the exact call that just failed. This
 * is the one sentence in the app with nowhere else to come from.
 */
const WORDS_NOT_LOADED =
  "Could not load the dictionary's own words, so Add to dictionary isn't available right now. Try again.";

/**
 * "Add to dictionary" from a dictation, prefilled with what the engine heard.
 * Select the misheard words in the item first and they arrive as the spoken
 * form; the written form is the one thing only the person knows. `words` is
 * the dictionary's own catalogue (`dictionaryWords`), shared with the Files
 * page's correction offer, so the button and the two notices read the same
 * everywhere.
 */
function AddFromHistory({
  heard,
  words,
  onDone,
}: {
  heard: string;
  words: DictionaryWords;
  onDone: (notice: string) => void;
}) {
  return (
    <TermForm
      initial={{ written: "", spoken: heard ? [heard] : [] }}
      submit={words.add_to_dictionary}
      onSubmit={(written, spoken) =>
        dictionaryAdd(written, spoken).then((created) =>
          onDone(fill(created ? words.added : words.updated, { written })),
        )
      }
      onCancel={() => onDone("")}
    />
  );
}

export function HistoryView() {
  const [items, setItems] = useState<HistoryItem[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [copied, setCopied] = useState<number | null>(null);
  const [adding, setAdding] = useState<{ id: number; heard: string } | null>(null);
  const [selected, setSelected] = useState<{ id: number; heard: string } | null>(null);
  const [notice, setNotice] = useState<string | null>(null);
  const [off, setOff] = useState(false);
  const [words, setWords] = useState<DictionaryWords | null>(null);
  const [wordsError, setWordsError] = useState<string | null>(null);

  useEffect(() => {
    historyRetention()
      .then((r) => setOff(r.current === "off"))
      .catch(() => setOff(false));
    dictionaryWords()
      .then((w) => {
        setWords(w);
        setWordsError(null);
      })
      .catch(() => {
        setWords(null);
        setWordsError(WORDS_NOT_LOADED);
      });
  }, []);

  // The "add" button only exists while words are selected inside an item:
  // a whole dictation is never a dictionary term, and a button on every
  // paragraph read as if it were.
  useEffect(() => {
    const onChange = () => setSelected(selectedInHistory());
    document.addEventListener("selectionchange", onChange);
    return () => document.removeEventListener("selectionchange", onChange);
  }, []);

  const refresh = () => {
    historyList(100)
      .then((list) => {
        setItems(list);
        setError(null);
      })
      .catch((e: unknown) => setError(String(e)));
  };

  useEffect(refresh, []);

  // The row whose recording is on its way to the provider again, and what
  // came of a send that did not replace the text.
  const [sending, setSending] = useState<number | null>(null);
  const [sendError, setSendError] = useState<{ id: number; message: string } | null>(null);

  // A recording held or let go, and a send that came back, change what the
  // page offers and what a row says.
  useEffect(() => {
    const subscriptions = [
      listen<number | null>("history-held", () => refresh()),
      listen<SentAgain>("history-sent-again", (e) => {
        setSending(null);
        setSendError(e.payload.error === null ? null : { id: e.payload.id, message: e.payload.error });
        refresh();
      }),
    ];
    return () => {
      subscriptions.forEach((s) => s.then((unlisten) => unlisten()));
    };
  }, []);

  const sendAgain = (id: number, tsMs: number) => {
    setSending(id);
    setSendError(null);
    historySendAgain(id, tsMs).catch((e: unknown) => {
      setSending(null);
      setSendError({ id, message: String(e) });
    });
  };

  const copy = (id: number) => {
    historyCopy(id)
      .then(() => setCopied(id))
      .catch((e: unknown) => setError(String(e)));
  };

  const remove = (id: number) => {
    historyDelete(id)
      .then(refresh)
      .catch((e: unknown) => setError(String(e)));
  };

  return (
    <main className="cards">
      <HistoryRetentionCard />
      {/* The page's title and its description are the shell's. */}
      {(error || notice || (items && items.length === 0)) && (
        <section className="card">
          {error && <p className="card-error">{error}</p>}
          {notice && <p className="card-meta">{notice}</p>}
          {items && items.length === 0 && (
            <p className="card-meta">
              {off
                ? "History is off, so nothing is kept. To turn it back on, change Keep for at the top of this page."
                : "Nothing yet."}
            </p>
          )}
        </section>
      )}
      {items &&
        items.map((item) => (
          <section className="card history-item" key={item.id} data-history-id={item.id}>
            <p className="history-text">{item.text}</p>
            {item.raw.trim() !== item.text.trim() && (
              <p className="history-raw">Heard: {item.raw}</p>
            )}
            {item.send_again && (
              <p className="card-meta">
                The provider did not transcribe this, so this is what this machine heard.
              </p>
            )}
            <div className="history-row">
              <span className="card-meta">{when(item.ts_ms)}</span>
              <span className="row-actions">
                {item.send_again && (
                  <button
                    type="button"
                    className="button"
                    disabled={sending === item.id}
                    onClick={() => sendAgain(item.id, item.ts_ms)}
                  >
                    {sending === item.id ? "Sending…" : "Send again"}
                  </button>
                )}
                {selected?.id === item.id && adding?.id !== item.id && (
                  <button
                    type="button"
                    className="button"
                    // Pressing the button must not collapse the selection
                    // it exists for.
                    onMouseDown={(e) => e.preventDefault()}
                    onClick={() => setAdding({ id: item.id, heard: selected.heard })}
                  >
                    Add selection to dictionary
                  </button>
                )}
                <button type="button" className="button" onClick={() => copy(item.id)}>
                  {copied === item.id ? "Copied" : "Copy"}
                </button>
                <button type="button" className="button" onClick={() => remove(item.id)}>
                  Delete
                </button>
              </span>
            </div>
            {sendError?.id === item.id && <p className="card-error">{sendError.message}</p>}
            {adding?.id === item.id &&
              (words ? (
                <AddFromHistory
                  heard={adding.heard}
                  words={words}
                  onDone={(text) => {
                    setAdding(null);
                    setNotice(text === "" ? null : text);
                  }}
                />
              ) : (
                wordsError && <p className="card-error">{wordsError}</p>
              ))}
          </section>
        ))}
    </main>
  );
}

function HistoryRetentionCard() {
  const [retention, setRetention] = useState<RetentionView | null>(null);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    historyRetention()
      .then(setRetention)
      .catch((e: unknown) => setError(String(e)));
  }, []);

  const choose = (value: string) => {
    historySetRetention(value)
      .then(() => historyRetention())
      .then((view) => {
        setRetention(view);
        setError(null);
      })
      .catch((e: unknown) => setError(String(e)));
  };

  return (
    // Sits under the page's title, History, so it carries no heading of
    // its own.
    <section className="card">
      <p>
        {retention?.current === "off"
          ? "History is off. Nothing you dictate is written to this machine, and what was kept before has been erased. Audio is never saved."
          : "What you dictated, kept in a file on this machine and never sent anywhere, for thirty days at most. Audio is never saved."}
      </p>
      {retention && (
        <label className="setting-row">
          <span>Keep for</span>
          <select
            className="select"
            value={retention.current}
            onChange={(e) => choose(e.target.value)}
          >
            {retention.choices.map((c) => (
              <option key={c.value} value={c.value}>
                {c.label}
              </option>
            ))}
          </select>
        </label>
      )}
      {retention && retention.current !== "off" && (
        <p className="card-meta">
          A shorter setting applies at once. Choosing "Not at all" erases everything kept so far.
        </p>
      )}
      {error && <p className="card-error">{error}</p>}
    </section>
  );
}
