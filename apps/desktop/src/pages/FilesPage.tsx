// SPDX-License-Identifier: MIT
import { Fragment, useEffect, useMemo, useRef, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import {
  dictionaryAdd,
  meetingCancel,
  meetingChooseFile,
  meetingClear,
  meetingCopy,
  meetingCurrent,
  meetingEditTurn,
  meetingCorrectionOffer,
  type CorrectionOffer,
  meetingRunningSummary,
  meetingDestinations,
  meetingBatch,
  meetingBatchClear,
  meetingBatchStart,
  meetingOpenFile,
  meetingSave,
  meetingSaveTranslation,
  meetingCopyTranslation,
  meetingSummarise,
  meetingTranslate,
  meetingTranslation,
  meetingTranslationCheck,
  meetingTranslationOptions,
  meetingRunningTranslation,
  meetingLiveWords,
  meetingRunningLive,
  meetingRunningRecovery,
  meetingUnrecovered,
  meetingUnrecoveredDelete,
  type Unrecovered,
  type BatchChanged,
  type BatchView,
  type LiveProgress,
  type LiveWords,
  type RunningLive,
  type MeetingDestinations,
  type MeetingError,
  type MeetingItem,
  type MeetingTurn,
  type MeetingProgress,
  type SummaryProgress,
  type MeetingView,
  type TranscriptWords,
  type RunningTranslation,
  type TranslationFailed,
  type TranslationOptions,
  type TranslationProgress,
  type TranslationSaid,
  type TranslationView,
} from "../commands";
import { TermForm } from "../TermForm";
import { fill } from "../fill";

/** A length of audio as minutes and seconds. */
function minutes(ms: number): string {
  const total = Math.round(ms / 1000);
  return `${Math.floor(total / 60)}:${String(total % 60).padStart(2, "0")}`;
}

/**
 * A job's bar across the card: `done` of `of` fills it, and `busy` slides a
 * band along the part not yet filled while a step with no count of its own
 * runs, such as one part of a summary. `label` names the bar and `status`,
 * the line shown beside it, is what a screen reader says for its value.
 */
function WorkBar({
  label,
  status,
  done,
  of,
  busy,
}: {
  label: string;
  status: string;
  done: number;
  of: number;
  busy: boolean;
}) {
  const percent = of > 0 ? Math.min(100, (done / of) * 100) : 0;
  return (
    <div
      className="work-bar"
      role="progressbar"
      aria-label={label}
      aria-valuetext={status}
      aria-valuemin={0}
      aria-valuemax={of > 0 ? of : undefined}
      aria-valuenow={busy ? undefined : done}
    >
      <div className="work-bar-fill" style={{ width: `${percent}%` }} />
      {busy && <div className="work-bar-rest" style={{ left: `${percent}%` }} />}
    </div>
  );
}

/** How far a summary's progress has got, to tell the newer of two apart. */
function progressRank(progress: SummaryProgress): number {
  return progress.part * 2 + (progress.stage === "finished" ? 1 : 0);
}

/**
 * One list of a summary. Each quote is followed by who said it and when, a
 * button that goes to that turn in the transcript (`onGoTo`).
 */
function SummaryList({
  heading,
  items,
  onGoTo,
}: {
  heading: string;
  items: MeetingItem[];
  onGoTo: (turn: number) => void;
}) {
  return (
    <>
      <p className="item-name">{heading}</p>
      {items.length === 0 ? (
        <p className="card-meta">None.</p>
      ) : (
        <ul>
          {items.map((item, i) => (
            <li key={i}>
              {item.owner ? `${item.owner}: ` : ""}
              {item.text} “{item.quote}”{" "}
              {item.from_notes ? (
                // From the notes, so there is no turn to go to.
                <span className="quote-said">{item.said}</span>
              ) : (
                <button type="button" className="link quote-said" onClick={() => onGoTo(item.turn)}>
                  {item.said}
                </button>
              )}
            </li>
          ))}
        </ul>
      )}
    </>
  );
}

/**
 * Of the meeting on the page and a view of a meeting just heard of, the one
 * to show: the view, when it is of the same meeting and at least as recent.
 * A correction's reply and a summary's event can arrive in either order; the
 * app raises `revision` under its lock with each change, so the later change
 * wins whichever arrives last.
 */
function newer(shown: MeetingView | null, view: MeetingView): MeetingView | null {
  return shown && shown.job === view.job && view.revision >= shown.revision ? view : shown;
}

/**
 * The meeting to show once the page's first `meetingCurrent()` reply comes
 * back, given what an event may already have put on the page. The reply was
 * built when it was asked for, so it can be older than an event that
 * overtook it: it wins only when it is of a later meeting, or of the same
 * meeting and at least as recent.
 */
function firstLoad(shown: MeetingView | null, reply: MeetingView | null): MeetingView | null {
  if (shown === null) return reply;
  if (reply === null) return shown;
  if (reply.job !== shown.job) return reply.job > shown.job ? reply : shown;
  return reply.revision >= shown.revision ? reply : shown;
}

/** One match of a find in the transcript: its turn, and where in that turn's words. */
interface FindMatch {
  turn: number;
  start: number;
  end: number;
}

/**
 * Every match of `query` in the turns' words, in reading order, ignoring
 * case. The query is matched as typed, not as a pattern. A query that is
 * only whitespace matches nothing. Speakers' names are not searched: a match
 * is shown in the words it was found in.
 */
function findMatches(turns: MeetingTurn[], query: string): FindMatch[] {
  if (query.trim() === "") {
    return [];
  }
  const pattern = new RegExp(query.replace(/[.*+?^${}()|[\]\\]/g, "\\$&"), "giu");
  const found: FindMatch[] = [];
  turns.forEach((turn, i) => {
    for (const match of turn.text.matchAll(pattern)) {
      const start = match.index ?? 0;
      found.push({ turn: i, start, end: start + match[0].length });
    }
  });
  return found;
}

/**
 * A turn's words with its find matches marked, the current one distinct.
 * `first` is the index, among all matches, of this turn's first; `markRef`
 * receives the current match's element, for the page to scroll to.
 */
function TurnWords({
  text,
  matches,
  first,
  current,
  markRef,
}: {
  text: string;
  matches: FindMatch[];
  first: number;
  current: number;
  markRef: (element: HTMLElement | null) => void;
}) {
  if (matches.length === 0) {
    return <>{text}</>;
  }
  const pieces: React.ReactNode[] = [];
  let at = 0;
  matches.forEach((match, i) => {
    if (match.start > at) {
      pieces.push(text.slice(at, match.start));
    }
    const isCurrent = first + i === current;
    pieces.push(
      <mark
        key={i}
        className={isCurrent ? "find-match find-current" : "find-match"}
        ref={isCurrent ? markRef : undefined}
      >
        {text.slice(match.start, match.end)}
      </mark>,
    );
    at = match.end;
  });
  if (at < text.length) {
    pieces.push(text.slice(at));
  }
  return <>{pieces}</>;
}

/**
 * The transcript's turns, with find above them and a way to correct each
 * turn by hand. Find is the page's own: every match highlighted, the current
 * one distinct, Next and Previous (Enter and Shift-Enter in the box), and a
 * count. A correction goes to the app (`meetingEditTurn`), which keeps it and
 * returns the meeting, passed to `onEdited`. In the text area, Enter saves
 * and Escape cancels. Every word here comes from Rust, through `words`.
 * `turnRefs` and `shownTurn` are the page's, for a summary quote to go to a
 * turn.
 *
 * A correction that looks like one mishearing is offered as one
 * quiet line under the turn just saved (`meetingCorrectionOffer`), with a
 * button that opens History's own form, pre-filled, and ends in History's
 * own notices. The offer goes when another turn is edited, this meeting is
 * left for another, or the button is used.
 */
function Transcript({
  meeting,
  words,
  turnRefs,
  shownTurn,
  onEdited,
}: {
  meeting: MeetingView;
  words: TranscriptWords;
  turnRefs: React.RefObject<(HTMLElement | null)[]>;
  shownTurn: number | null;
  onEdited: (view: MeetingView) => void;
}) {
  const [query, setQuery] = useState("");
  const [current, setCurrent] = useState(0);
  // `before` is the turn's text as it stood the moment Edit was pressed,
  // not whatever `meeting.turns[turn].text` says by the time Save runs --
  // the two usually agree, but capturing it at the click makes that not
  // something `save` has to get right by coincidence.
  const [editing, setEditing] = useState<{ turn: number; text: string; before: string } | null>(
    null,
  );
  const [saving, setSaving] = useState(false);
  const [editError, setEditError] = useState<string | null>(null);
  // The turn whose Edit button takes focus back once its editing ends.
  const [returnTo, setReturnTo] = useState<number | null>(null);
  const currentMark = useRef<HTMLElement | null>(null);
  const editButtons = useRef<(HTMLButtonElement | null)[]>([]);

  // The offer to add a hand correction to the dictionary, shown under the
  // turn just saved: the run Macalla heard and the run it was
  // corrected to. `addingOffer` is the same offer once its button opened
  // History's form; `addNotice` is what that form's submit said. All three
  // go away when another turn is edited, a new meeting opens, or the page
  // is left -- see the effect below and the Edit button's own click.
  const [offer, setOffer] = useState<({ turn: number } & CorrectionOffer) | null>(null);
  const [addingOffer, setAddingOffer] = useState<({ turn: number } & CorrectionOffer) | null>(
    null,
  );
  const [addNotice, setAddNotice] = useState<{ turn: number; text: string } | null>(null);
  // Bumped by anything that makes an in-flight `meetingCorrectionOffer`
  // reply stale -- starting a new edit, or a new meeting -- so a late
  // reply for an edit already superseded, or for a meeting already left,
  // is dropped instead of resurrecting an offer for the wrong turn.
  const offerRequest = useRef(0);

  const matches = useMemo(() => findMatches(meeting.turns, query), [meeting.turns, query]);
  const shown = matches.length === 0 ? -1 : Math.min(current, matches.length - 1);
  const byTurn = useMemo(() => {
    const grouped = new Map<number, { first: number; matches: FindMatch[] }>();
    matches.forEach((match, i) => {
      const group = grouped.get(match.turn);
      if (group) {
        group.matches.push(match);
      } else {
        grouped.set(match.turn, { first: i, matches: [match] });
      }
    });
    return grouped;
  }, [matches]);

  // Each turn's span and speaker, which a correction never changes and a
  // pass that heard the meeting again does: the editor's turn number names
  // another line once they change.
  const turnSpans = useMemo(
    () => meeting.turns.map((t) => `${t.start_ms}:${t.end_ms}:${t.speaker ?? ""}`).join("|"),
    [meeting.turns],
  );

  // Another meeting, or its turns replaced: whatever was being corrected, or
  // offered, belonged to the turns before. The app refuses a correction
  // made to words no longer there too (`before`).
  useEffect(() => {
    setEditing(null);
    setEditError(null);
    setOffer(null);
    setAddingOffer(null);
    setAddNotice(null);
    offerRequest.current += 1;
  }, [meeting.job, turnSpans]);

  // The current match is brought into view as it moves, and as the query
  // changes, as a browser's find does. A match in the turn being corrected
  // has no mark while its text area is open, so that turn's row is brought
  // into view instead.
  const shownTurnOfMatch = shown < 0 ? null : matches[shown].turn;
  const inEdited = editing !== null && shownTurnOfMatch === editing.turn;
  useEffect(() => {
    if (shown < 0) {
      return;
    }
    const still = window.matchMedia("(prefers-reduced-motion: reduce)").matches;
    const target = inEdited && shownTurnOfMatch !== null ? turnRefs.current[shownTurnOfMatch] : currentMark.current;
    target?.scrollIntoView({ behavior: still ? "auto" : "smooth", block: "nearest" });
  }, [shown, query, inEdited]);

  useEffect(() => {
    if (returnTo === null || editing !== null) {
      return;
    }
    editButtons.current[returnTo]?.focus();
    setReturnTo(null);
  }, [returnTo, editing]);

  const go = (step: number) => {
    if (matches.length === 0) {
      return;
    }
    setCurrent((((shown < 0 ? 0 : shown) + step) % matches.length + matches.length) % matches.length);
  };
  const cancel = () => {
    if (editing) {
      setReturnTo(editing.turn);
    }
    setEditing(null);
    setEditError(null);
  };
  const save = () => {
    if (!editing || saving) {
      return;
    }
    const { turn, text, before } = editing;
    // Captured before `meetingEditTurn` is even sent, so a meeting change
    // that lands while it is still in flight is caught the moment its
    // reply arrives, not only once the correction-offer request after it
    // is sent.
    const requestId = ++offerRequest.current;
    setSaving(true);
    meetingEditTurn(meeting.job, turn, before, text)
      .then((view) => {
        if (offerRequest.current !== requestId) {
          return; // a later edit, or another meeting, already superseded this save
        }
        onEdited(view);
        setEditing(null);
        setEditError(null);
        setReturnTo(turn);
        setAddingOffer(null);
        setAddNotice(null);
        const after = view.turns[turn]?.text ?? "";
        // `before` is this turn's text as it was when Edit was pressed for
        // THIS correction. Correcting the same turn a second time in a row
        // means `before` is the person's own first correction, not what
        // the engine originally heard -- so the offer's "Macalla heard"
        // names that first correction. Accepted: `TermForm` shows the
        // exact words before anything is saved, so it costs a look, not a
        // wrong entry.
        meetingCorrectionOffer(before, after)
          .then((found) => {
            if (offerRequest.current !== requestId) {
              return; // superseded by a later edit, or another meeting
            }
            setOffer(found ? { turn, heard: found.heard, written: found.written } : null);
          })
          .catch(() => {
            if (offerRequest.current === requestId) {
              setOffer(null);
            }
          });
      })
      .catch((e: unknown) => setEditError(String(e)))
      .finally(() => setSaving(false));
  };

  return (
    <>
      {meeting.turns.length > 0 && (
        <div className="find-row">
          <input
            type="search"
            className="field"
            placeholder={words.find}
            aria-label={words.find}
            value={query}
            onChange={(e) => {
              setQuery(e.target.value);
              setCurrent(0);
            }}
            onKeyDown={(e) => {
              if (e.key === "Enter" && !e.nativeEvent.isComposing) {
                e.preventDefault();
                go(e.shiftKey ? -1 : 1);
              }
            }}
          />
          {/* Always there, and empty with no query, so a screen reader
              announces the first count as well as later ones. */}
          <span className="card-meta find-count" role="status">
            {query.trim() === ""
              ? ""
              : matches.length === 0
                ? words.none
                : fill(words.count, { current: shown + 1, total: matches.length })}
          </span>
          <button
            type="button"
            className="button"
            disabled={matches.length === 0}
            onClick={() => go(-1)}
          >
            {words.previous}
          </button>
          <button
            type="button"
            className="button"
            disabled={matches.length === 0}
            onClick={() => go(1)}
          >
            {words.next}
          </button>
        </div>
      )}
      <div className="history-text">
        {meeting.turns.map((turn, i) => {
          const setRef = (element: HTMLElement | null) => {
            turnRefs.current[i] = element;
          };
          const className = shownTurn === i ? "turn-shown" : undefined;
          const label = turn.label ? <strong>{turn.label}: </strong> : null;
          if (editing?.turn === i) {
            return (
              <div key={i} ref={setRef} tabIndex={-1} className={`turn-editing ${className ?? ""}`}>
                {label}
                <textarea
                  className="field turn-field"
                  aria-label={words.field}
                  value={editing.text}
                  rows={Math.max(2, Math.ceil(editing.text.length / 70))}
                  autoFocus
                  disabled={saving}
                  onChange={(e) => setEditing({ turn: i, text: e.target.value, before: editing.before })}
                  onKeyDown={(e) => {
                    if (e.key === "Escape") {
                      e.preventDefault();
                      cancel();
                    } else if (e.key === "Enter" && !e.shiftKey && !e.nativeEvent.isComposing) {
                      e.preventDefault();
                      save();
                    }
                  }}
                />
                <div className="button-row">
                  <button type="button" className="button" disabled={saving} onClick={save}>
                    {words.save}
                  </button>
                  <button type="button" className="button" disabled={saving} onClick={cancel}>
                    {words.cancel}
                  </button>
                </div>
                {editError && <p className="card-error">{editError}</p>}
              </div>
            );
          }
          const found = byTurn.get(i);
          return (
            <Fragment key={i}>
              <p ref={setRef} tabIndex={-1} className={className}>
                {label}
                <TurnWords
                  text={turn.text}
                  matches={found?.matches ?? []}
                  first={found?.first ?? 0}
                  current={shown}
                  markRef={(element) => {
                    currentMark.current = element;
                  }}
                />{" "}
                <button
                  type="button"
                  className="link turn-edit"
                  ref={(element) => {
                    editButtons.current[i] = element;
                  }}
                  disabled={editing !== null}
                  aria-label={turn.edit_label}
                  onClick={() => {
                    setEditError(null);
                    // Another turn is edited: whatever this turn was
                    // offering goes away too, and any correction-offer
                    // reply still in flight for a previous edit is now
                    // stale.
                    setOffer(null);
                    setAddingOffer(null);
                    setAddNotice(null);
                    offerRequest.current += 1;
                    setEditing({ turn: i, text: turn.text, before: turn.text });
                  }}
                >
                  {words.edit}
                </button>
              </p>
              {offer?.turn === i && (
                <p className="card-meta correction-offer">
                  {fill(words.correction_offer, { heard: offer.heard, written: offer.written })}{" "}
                  <button
                    type="button"
                    className="link"
                    onClick={() => {
                      setAddingOffer(offer);
                      setOffer(null);
                    }}
                  >
                    {words.add_to_dictionary}
                  </button>
                </p>
              )}
              {addingOffer?.turn === i && (
                <TermForm
                  initial={{ written: addingOffer.written, spoken: [addingOffer.heard] }}
                  submit={words.add_to_dictionary}
                  onSubmit={(written, spoken) =>
                    dictionaryAdd(written, spoken).then((created) => {
                      setAddNotice({
                        turn: i,
                        text: fill(created ? words.added : words.updated, { written }),
                      });
                      setAddingOffer(null);
                    })
                  }
                  onCancel={() => setAddingOffer(null)}
                />
              )}
              {addNotice?.turn === i && <p className="card-meta">{addNotice.text}</p>}
            </Fragment>
          );
        })}
      </div>
    </>
  );
}

/**
 * The batch card: several files heard in turn, one row each, with where the
 * file has got, where its transcript was saved, or why not; Stop while it
 * runs, and Clear list once it has ended. Every word on it comes from Rust
 * (`meeting_words.rs`), through `words` and the batch itself.
 */
function BatchCard({
  words,
  batch,
  onStop,
  onClear,
}: {
  words: LiveWords;
  batch: BatchView;
  onStop: () => void;
  onClear: () => void;
}) {
  return (
    <section className="card">
      <h2>{words.batch_heading}</h2>
      <p>{words.batch_about}</p>
      <div className="status-row">
        <p className="card-meta" role="status">
          {batch.summary}
        </p>
        {batch.running ? (
          <button type="button" className="button" disabled={batch.stopping} onClick={onStop}>
            {words.batch_stop}
          </button>
        ) : (
          <button type="button" className="button" onClick={onClear}>
            {words.batch_clear}
          </button>
        )}
      </div>
      <ul className="batch-list">
        {batch.rows.map((row, i) => (
          <li key={i} className={`batch-row batch-${row.state}`}>
            <div className="item-text">
              <span className="item-name">{row.name}</span>
              <span className={row.state === "failed" ? "card-error" : "item-status"}>
                {row.status}
              </span>
            </div>
            {row.state === "hearing" && (
              <WorkBar
                label={row.name}
                status={row.status}
                done={row.done}
                of={row.of}
                busy={row.of === 0}
              />
            )}
          </li>
        ))}
      </ul>
    </section>
  );
}

/** A job the page is waiting on: which file, and how far it has got. */
interface Working {
  job: number;
  name: string;
  phase: MeetingProgress["phase"];
  done: number;
  of: number;
}

/** Said when the Enhancement choice changed after the page showed where text goes. */
const CHOICE_CHANGED =
  "Your Enhancement choice changed after this page showed where the text would go, so nothing was sent. Check the page, then try again.";

/**
 * What a drop, or a pick in the open panel, opens: one file opens as the
 * current meeting, several start a batch, and every path is used. Both give
 * only the paths the app recorded (`files-dropped`, from `files.rs`'s
 * `ChosenFiles::record_dropped`, and `meetingChooseFile`), so a folder is
 * never counted. `null` for none. Pure, so it is checked without a real OS
 * drop.
 */
const dropTargets = (
  paths: string[],
): { kind: "one"; path: string } | { kind: "batch"; paths: string[] } | null =>
  paths.length === 0
    ? null
    : paths.length === 1
      ? { kind: "one", path: paths[0] }
      : { kind: "batch", paths };

/**
 * A language's name in the person's own language, from its BCP-47 code: the
 * web view's `Intl.DisplayNames`, which follows the system's language. Names
 * are data; the sentences around them come from Rust. The code itself when
 * the web view has no name for it.
 */
function languageName(code: string): string {
  try {
    return new Intl.DisplayNames(undefined, { type: "language" }).of(code) ?? code;
  } catch {
    return code;
  }
}

/** A translation sentence from Rust, its languages named. */
function sayTranslation(said: TranslationSaid): string {
  return fill(said.text, { source: languageName(said.source), target: languageName(said.target) });
}

/**
 * The translation card, under the transcript: a copy of the current meeting
 * in another language, translated on this Mac, with its own Save. Every
 * sentence on it comes from Rust (`translate_words.rs`); only language names
 * are the page's own, from `languageName`. The choice of language lists what
 * the translator lists; where there is no translator at all, the card says
 * why and offers nothing. A pair that cannot be translated says why under
 * the choice, before anything is sent.
 *
 * `blocked` is another job running; `onRunning` tells the page whether a
 * translation is, so the page's other buttons wait for it too. `saveFormat`
 * is the Files card's one choice of format.
 */
function TranslationCard({
  meeting,
  blocked,
  saveFormat,
  onRunning,
}: {
  meeting: MeetingView;
  blocked: boolean;
  saveFormat: string | null;
  onRunning: (running: boolean) => void;
}) {
  const [options, setOptions] = useState<TranslationOptions | null>(null);
  const [target, setTarget] = useState<string | null>(null);
  // Why the chosen pair cannot be translated, or `null` when it can; and
  // which target that answer is for, so a late one is not shown for another.
  const [check, setCheck] = useState<{ target: string; said: TranslationSaid | null } | null>(null);
  const [running, setRunning] = useState<RunningTranslation | null>(null);
  const [copy, setCopy] = useState<TranslationView | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [notice, setNotice] = useState<string | null>(null);
  const ended = useRef(new Set<number>());

  useEffect(() => {
    onRunning(running !== null);
  }, [running]);

  useEffect(() => {
    meetingTranslationOptions()
      .then(setOptions)
      .catch((e: unknown) => setError(String(e)));
  }, []);

  // The languages to offer, without the one translated from in any region:
  // first those the system prefers, in its order (Rust matches them), then
  // the rest by name.
  const languages = useMemo(() => {
    if (!options) {
      return [];
    }
    const base = (code: string) => code.split("-")[0].toLowerCase();
    const from = base(options.source);
    const offered = options.languages.filter((code) => base(code) !== from);
    const first = options.preferred.filter((code) => offered.includes(code));
    const rest = offered
      .filter((code) => !first.includes(code))
      .map((code) => ({ code, name: languageName(code) }))
      .sort((a, b) => a.name.localeCompare(b.name));
    return [...first.map((code) => ({ code, name: languageName(code) })), ...rest];
  }, [options]);
  const chosen = target ?? languages[0]?.code ?? null;

  // Asked again when the window comes back, as well as on a new choice: the
  // person may have just added the language in System Settings, which is
  // what the card tells them to do.
  const [returned, setReturned] = useState(0);
  useEffect(() => {
    const back = () => {
      if (document.visibilityState === "visible") {
        setReturned((n) => n + 1);
      }
    };
    window.addEventListener("focus", back);
    document.addEventListener("visibilitychange", back);
    return () => {
      window.removeEventListener("focus", back);
      document.removeEventListener("visibilitychange", back);
    };
  }, []);

  useEffect(() => {
    if (chosen === null) {
      return;
    }
    let open = true;
    meetingTranslationCheck(chosen)
      .then((said) => open && setCheck({ target: chosen, said }))
      .catch((e: unknown) => open && setError(String(e)));
    return () => {
      open = false;
    };
  }, [chosen, returned]);

  // The copy kept for this meeting, again whenever the meeting changes: a
  // new meeting drops it, and a correction marks it out of date.
  useEffect(() => {
    meetingTranslation()
      .then((found) => setCopy(found && found.job === meeting.job ? found : null))
      .catch((e: unknown) => setError(String(e)));
  }, [meeting.job, meeting.revision]);

  useEffect(() => {
    const subscriptions = [
      listen<TranslationProgress>("translation-progress", (e) => {
        setRunning((r) => (r && r.job === e.payload.job ? { ...r, progress: e.payload } : r));
      }),
      listen<TranslationView>("meeting-translation", (e) => {
        setRunning(null);
        setCopy(e.payload);
        setError(null);
      }),
      listen<TranslationFailed>("translation-error", (e) => {
        ended.current.add(e.payload.job);
        setRunning((r) => (r && r.job !== e.payload.job ? r : null));
        setError(sayTranslation(e.payload.said));
      }),
      listen<number>("translation-ended", (e) => {
        ended.current.add(e.payload);
        setRunning((r) => (r && r.job !== e.payload ? r : null));
      }),
    ];
    let open = true;
    Promise.all(subscriptions)
      .then(() => meetingRunningTranslation())
      .then((found) => {
        if (open && found && !ended.current.has(found.job)) {
          setRunning((r) => r ?? found);
        }
      })
      .catch((e: unknown) => open && setError(String(e)));
    return () => {
      open = false;
      subscriptions.forEach((sub) => sub.then((unlisten) => unlisten()));
    };
  }, []);

  if (!options) {
    return null;
  }
  const words = options.words;
  const pairSaid = check && check.target === chosen ? check.said : null;
  const ready = chosen !== null && check?.target === chosen && check.said === null;
  const translate = () => {
    if (chosen === null) {
      return;
    }
    setError(null);
    setNotice(null);
    meetingTranslate(chosen)
      .then((job) => {
        if (!ended.current.has(job)) {
          setRunning((r) => r ?? { job, target: chosen, stopping: false, progress: null });
        }
      })
      .catch((e: unknown) => setError(String(e)));
  };
  const progress = running?.progress ?? null;
  const status = running
    ? running.stopping
      ? words.stopping
      : fill(words.progress, {
          current: progress ? Math.min(progress.done + 1, progress.of) : 1,
          total: progress?.of ?? meeting.turns.length,
        })
    : "";

  return (
    <section className="card">
      <h2>{words.heading}</h2>
      <p>{words.about}</p>
      {options.unavailable ? (
        <p className="card-meta">{sayTranslation(options.unavailable)}</p>
      ) : running ? (
        <>
          <WorkBar
            label={words.heading}
            status={status}
            done={progress?.done ?? 0}
            of={progress?.of ?? 0}
            busy={!progress || progress.done < progress.of}
          />
          <div className="status-row">
            <p className="card-meta">{status}</p>
            <button
              type="button"
              className="button"
              disabled={running.stopping}
              onClick={() => {
                setRunning((r) => r && { ...r, stopping: true });
                meetingCancel().catch((e: unknown) => {
                  setRunning((r) => r && { ...r, stopping: false });
                  setError(String(e));
                });
              }}
            >
              {words.stop}
            </button>
          </div>
        </>
      ) : (
        <>
          <div className="setting-row">
            <label htmlFor="translate-into">{words.into}</label>
            <select
              id="translate-into"
              className="select"
              value={chosen ?? ""}
              onChange={(e) => setTarget(e.target.value)}
            >
              {languages.map((l) => (
                <option key={l.code} value={l.code}>
                  {l.name}
                </option>
              ))}
            </select>
            <button type="button" className="button" disabled={!ready || blocked} onClick={translate}>
              {words.translate}
            </button>
          </div>
          {pairSaid && <p className="card-meta">{sayTranslation(pairSaid)}</p>}
        </>
      )}
      {error && <p className="card-error">{error}</p>}
      {copy && (
        <>
          <p className="card-meta">
            {fill(words.made, {
              source: languageName(copy.source),
              target: languageName(copy.target),
            })}
          </p>
          {copy.out_of_date && <p className="summary-stale">{words.out_of_date}</p>}
          <div className="history-text" lang={copy.target}>
            {copy.meeting.turns.map((turn, i) => (
              <p key={i}>
                {turn.label ? <strong>{turn.label}: </strong> : null}
                {turn.text}
              </p>
            ))}
          </div>
          <div className="button-row">
            <button
              type="button"
              className="button"
              onClick={() =>
                meetingCopyTranslation()
                  .then(() => setNotice(words.copied))
                  .catch((e: unknown) => setError(String(e)))
              }
            >
              {words.copy}
            </button>
            <button
              type="button"
              className="button"
              disabled={saveFormat === null}
              onClick={() => {
                if (saveFormat === null) {
                  return;
                }
                meetingSaveTranslation(saveFormat)
                  .then((path) => setNotice(fill(words.saved, { path })))
                  .catch((e: unknown) => setError(String(e)));
              }}
            >
              {words.save}
            </button>
          </div>
          {notice && <p className="card-meta">{notice}</p>}
        </>
      )}
    </section>
  );
}

export function FilesView() {
  const [meeting, setMeeting] = useState<MeetingView | null>(null);
  const [working, setWorking] = useState<Working | null>(null);
  // Meetings Macalla closed on that could not be rebuilt, until their sound
  // is deleted.
  const [unrecovered, setUnrecovered] = useState<Unrecovered[]>([]);
  const [summarising, setSummarising] = useState(false);
  // While a summary runs: when it was asked for, the part it is on, and the
  // time now, ticked every second so one long part still visibly moves.
  const [summaryStarted, setSummaryStarted] = useState(0);
  const [summaryProgress, setSummaryProgress] = useState<SummaryProgress | null>(null);
  const [now, setNow] = useState(() => Date.now());
  // Stop was pressed: the part in hand still has to come back before the
  // summary ends.
  const [stopping, setStopping] = useState(false);
  // The summary's job, once the app has started it. Until then there is no
  // job for Stop to reach, so Stop waits for it.
  const [summaryJob, setSummaryJob] = useState<number | null>(null);
  // Where the running summary sends the transcript, and how long a part can
  // take: as the page showed them when Summarise was pressed, or as the
  // summary itself reports them when the page reopens while it runs.
  const [summaryBy, setSummaryBy] = useState<string | null>(null);
  const [summaryPace, setSummaryPace] = useState<string | null>(null);
  // Which press of Summarise is current, so a job number that comes back late
  // from an earlier one is not taken for this one's.
  const summaryRun = useRef(0);
  // The job of the summary this page started, so a summary found running
  // keeps this page's provider label only when it is that same summary.
  const pressedJob = useRef<number | null>(null);
  const [destinations, setDestinations] = useState<MeetingDestinations | null>(null);
  // The catalogue's words for this page, and the live meeting recording, if
  // any: it is shown on the Meetings page, and here it only keeps the page
  // from starting other work.
  const [liveWords, setLiveWords] = useState<LiveWords | null>(null);
  const [live, setLive] = useState<RunningLive | null>(null);
  // The last batch, running or ended, and the Files card's one choice of
  // format, by its extension: what the current meeting's Save button writes
  // and what the next batch saves in. `null` means the first format Rust
  // offers.
  const [batch, setBatch] = useState<BatchView | null>(null);
  const [format, setFormat] = useState<string | null>(null);
  const [tidy, setTidy] = useState(false);
  // A translation of the current meeting is running (`TranslationCard`).
  const [translating, setTranslating] = useState(false);
  // The transcript's turns, for a summary quote to go to, and the turn gone
  // to last, highlighted briefly. `n` tells two presses on one turn apart.
  const turnRefs = useRef<(HTMLElement | null)[]>([]);
  const [shownTurn, setShownTurn] = useState<{ turn: number; n: number } | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [notice, setNotice] = useState<string | null>(null);
  // Jobs that have already sent their result or error. A fast job, such as a
  // transcript file, can end before its number comes back from the open call,
  // and must not then be shown as running.
  const ended = useRef(new Set<number>());
  // Jobs ended since the page opened, counted so a summary found running is
  // not shown as running after it has ended.
  const endings = useRef(0);

  // Whether the first `meetingCurrent()` reply has come back. Until it has,
  // the page has nothing to compare a summary's event with, and `newer`
  // would drop it.
  const loaded = useRef(false);

  useEffect(() => {
    meetingCurrent()
      .then((view) => {
        loaded.current = true;
        setMeeting((m) => firstLoad(m, view));
      })
      .catch((e: unknown) => {
        loaded.current = true;
        setError(String(e));
      });
    meetingDestinations()
      .then(setDestinations)
      .catch(() => setDestinations(null));
    meetingLiveWords()
      .then(setLiveWords)
      .catch(() => setLiveWords(null));
  }, []);

  useEffect(() => {
    const subscriptions = [
      // Every open of the speech engine ends in `idle`, after the engine it
      // opened is lent to this page, and so does every dictation. Asking
      // again then keeps the engine line true: an engine chosen, downloaded
      // or still loading when the page opened shows once it is ready, and
      // the not-ready line comes back if an open fails.
      listen<string>("dictation-state", (e) => {
        if (e.payload === "idle") {
          meetingDestinations()
            .then(setDestinations)
            .catch(() => setDestinations(null));
        }
      }),
      // A meeting Macalla closed on, rebuilt at launch, has ended: it is no
      // longer shown as working, and one it could not rebuild is listed.
      listen<number>("meeting-recovery-ended", (e) => {
        setWorking((w) => (w && w.job === e.payload ? null : w));
        meetingUnrecovered()
          .then(setUnrecovered)
          .catch(() => undefined);
      }),
      listen<MeetingProgress>("meeting-progress", (e) => {
        setWorking((w) =>
          w && w.job === e.payload.job
            ? { ...w, phase: e.payload.phase, done: e.payload.done, of: e.payload.of }
            : w,
        );
      }),
      listen<SummaryProgress>("summary-progress", (e) => {
        setSummaryProgress(e.payload);
      }),
      listen<LiveProgress>("live-meeting-progress", (e) => {
        setLive((l) => (l && l.job === e.payload.job ? { ...l, progress: e.payload } : l));
      }),
      listen<MeetingView>("meeting-transcript", (e) => {
        ended.current.add(e.payload.job);
        setWorking((w) => (w && w.job !== e.payload.job ? w : null));
        setLive((l) => (l && l.job !== e.payload.job ? l : null));
        // A later meeting replaces the one shown. The same meeting again
        // (heard again after its Finish) replaces it only when it is at
        // least as recent, by `newer`, so a late event never undoes a
        // correction made since; an earlier meeting never comes back.
        setMeeting((m) => (m === null || e.payload.job > m.job ? e.payload : newer(m, e.payload)));
        setError(null);
      }),
      listen<MeetingView>("meeting-summary", (e) => {
        endings.current += 1;
        setSummarising(false);
        // Only for the meeting still on the page: never one cleared, or
        // replaced, while its summary was being written. Nor over a
        // correction made after the summary was kept: `newer`. Before the
        // first load there is nothing on the page yet to be cleared, so the
        // event is kept, and `firstLoad` weighs the reply against it. Read
        // now, not in the updater: the reply can set it before this
        // updater runs.
        const early = !loaded.current;
        setMeeting((m) => (early && m === null ? e.payload : newer(m, e.payload)));
        setError(null);
      }),
      listen<BatchChanged>("batch-changed", (e) => {
        const changed = e.payload.batch;
        // An older batch's late event never replaces a newer batch.
        setBatch((b) => (b && b.job > changed.job ? b : changed));
      }),
      listen<BatchView>("batch-ended", (e) => {
        setBatch((b) => (b && b.job > e.payload.job ? b : e.payload));
      }),
      listen<MeetingError>("meeting-error", (e) => {
        endings.current += 1;
        ended.current.add(e.payload.job);
        setWorking((w) => (w && w.job !== e.payload.job ? w : null));
        setLive((l) => (l && l.job !== e.payload.job ? l : null));
        setSummarising(false);
        setError(e.payload.message);
      }),
    ];
    // A summary still running from before the page was left is shown again,
    // with Stop, once the events that end it are being heard. One that ends
    // while it is being asked about is not.
    let open = true;
    // A live meeting still recording from before the page was left is shown
    // again, with its buttons, once the events that end it are being heard.
    // The last batch, running or ended, once the events that change it are
    // being heard. One heard since the page opened is newer and stays.
    Promise.all(subscriptions)
      .then(() => meetingBatch())
      .then((found) => {
        if (open && found) {
          setBatch((b) => (b && b.job >= found.job ? b : found));
        }
      })
      .catch((e: unknown) => {
        if (open) {
          setError(String(e));
        }
      });
    Promise.all(subscriptions)
      .then(() => meetingUnrecovered())
      .then((failed) => {
        if (open) {
          setUnrecovered(failed);
        }
      })
      .catch(() => undefined);
    Promise.all(subscriptions)
      .then(() => meetingRunningRecovery())
      .then((running) => {
        if (open && running && !ended.current.has(running.job)) {
          setWorking(
            (w) =>
              w ?? {
                job: running.job,
                name: running.name,
                phase: "hearing",
                done: running.done,
                of: running.of,
              },
          );
        }
      })
      .catch(() => undefined);
    Promise.all(subscriptions)
      .then(() => meetingRunningLive())
      .then((running) => {
        if (open && running && !ended.current.has(running.job)) {
          setLive((l) => l ?? running);
        }
      })
      .catch((e: unknown) => {
        if (open) {
          setError(String(e));
        }
      });
    Promise.all(subscriptions)
      .then(() => {
        const before = endings.current;
        return meetingRunningSummary().then((running) => {
          if (!open || !running || endings.current !== before) {
            return;
          }
          const at = Date.now();
          const found = running.progress;
          summaryRun.current += 1;
          setSummaryStarted(at - running.elapsed_ms);
          setNow(at);
          // A progress event heard since the page opened can be newer than
          // the reply, so the further on of the two is kept.
          setSummaryProgress((heard) =>
            heard &&
            (!found || (heard.job === found.job && progressRank(heard) >= progressRank(found)))
              ? heard
              : found,
          );
          // Before its summariser is built the summary has no name for where
          // it sends the transcript. The label this page showed is kept only
          // for the summary this page started; any other says no name rather
          // than one that may be wrong.
          const ours = running.job === pressedJob.current;
          setSummaryBy((shown) => running.destination ?? (ours ? shown : null));
          setSummaryPace((shown) => running.pace ?? (ours ? shown : null));
          setStopping(running.stopping);
          setSummaryJob(running.job);
          setSummarising(true);
          setError(null);
        });
      })
      .catch((e: unknown) => {
        if (open) {
          setError(String(e));
        }
      });
    return () => {
      open = false;
      subscriptions.forEach((s) => s.then((unlisten) => unlisten()));
    };
  }, []);

  useEffect(() => {
    if (!summarising) {
      return;
    }
    const tick = window.setInterval(() => setNow(Date.now()), 1000);
    return () => window.clearInterval(tick);
  }, [summarising]);

  // A file dropped anywhere on the window, or chosen in the open panel. Each
  // carries the cleanup choice behind the tidy destination the person can
  // see, and the app refuses to tidy with any other.
  const tidyWith =
    tidy && destinations?.tidy_choice && !destinations.tidy_unavailable
      ? destinations.tidy_choice
      : null;
  // Read by the drop listener, which is not subscribed again on every
  // progress event: a drop while a file or a summary runs is ignored.
  const batchRunning = batch !== null && batch.running;
  const busy = useRef(false);
  busy.current = working !== null || summarising || live !== null || batchRunning || translating;
  const saveFormat = format ?? liveWords?.formats[0]?.extension ?? null;
  const openPath = (path: string) => {
    if (busy.current) {
      return;
    }
    const name = path.split(/[\\/]/).pop() ?? path;
    const shown = tidyWith;
    setError(null);
    setNotice(null);
    // Asked again first, so an engine that finished loading after the page
    // opened is seen, and a tidy choice that changed is refused here.
    meetingDestinations()
      .then((fresh) => {
        setDestinations(fresh);
        if (shown !== null && fresh.tidy_choice !== shown) {
          setError(CHOICE_CHANGED);
          return;
        }
        const sent = meetingOpenFile(path, shown);
        // Tidying is for this file only: the next one starts unticked.
        setTidy(false);
        return sent.then((job) => {
          if (!ended.current.has(job)) {
            setWorking({ job, name, phase: "hearing", done: 0, of: 0 });
          }
        });
      })
      .catch((err: unknown) => setError(String(err)));
  };
  // Several files at once: each heard in turn and saved to Downloads, never
  // tidied, and never the current meeting.
  const startBatch = (paths: string[]) => {
    if (busy.current || saveFormat === null) {
      return;
    }
    setError(null);
    setNotice(null);
    meetingBatchStart(paths, saveFormat)
      .then((started) =>
        // An event heard before the reply is newer than it.
        setBatch((b) => (b && b.job >= started.job ? b : started)),
      )
      .catch((e: unknown) => setError(String(e)));
  };
  const openTargets = (paths: string[]) => {
    const targets = dropTargets(paths);
    if (targets?.kind === "one") {
      openPath(targets.path);
    } else if (targets?.kind === "batch") {
      startBatch(targets.paths);
    }
  };
  const chooseFile = () => {
    meetingChooseFile()
      .then(openTargets)
      .catch((e: unknown) => setError(String(e)));
  };
  // Subscribed again when the tick or the destination changes, so a drop
  // never carries a stale choice.
  useEffect(() => {
    // The paths the app recorded from the drop, not the drop's own: a
    // folder, or a path that could not be recorded, is already left out.
    const unlisten = listen<string[]>("files-dropped", (e) => {
      openTargets(e.payload);
    });
    return () => {
      unlisten.then((stop) => stop());
    };
  }, [tidyWith, saveFormat]);

  // A summary quote's button: scroll its turn into view, move focus there so
  // the keyboard carries on from it, and highlight it briefly.
  const goToTurn = (turn: number) => {
    const element = turnRefs.current[turn];
    if (!element) {
      return;
    }
    const still = window.matchMedia("(prefers-reduced-motion: reduce)").matches;
    element.scrollIntoView({ behavior: still ? "auto" : "smooth", block: "center" });
    element.focus({ preventScroll: true });
    setShownTurn((shown) => ({ turn, n: (shown?.n ?? 0) + 1 }));
  };
  useEffect(() => {
    if (shownTurn === null) {
      return;
    }
    const timer = window.setTimeout(() => setShownTurn(null), 2000);
    return () => window.clearTimeout(timer);
  }, [shownTurn]);

  // Save the kept meeting in the Files card's one choice of format.
  const saveMeeting = () => {
    if (saveFormat === null) {
      return;
    }
    meetingSave(saveFormat)
      .then((path) => setNotice(`Saved to ${path}.`))
      .catch((e: unknown) => setError(String(e)));
  };

  const summarise = () => {
    const shown = destinations?.summary_choice;
    if (!shown) {
      return;
    }
    const run = ++summaryRun.current;
    const started = Date.now();
    setSummaryStarted(started);
    setNow(started);
    setSummaryProgress(null);
    setStopping(false);
    setSummaryJob(null);
    setSummaryBy(destinations?.summary ?? null);
    setSummaryPace(destinations?.summary_pace ?? null);
    setSummarising(true);
    setError(null);
    meetingDestinations()
      .then((fresh) => {
        setDestinations(fresh);
        if (fresh.summary_choice !== shown) {
          // As in the catch below: never hide a summary found running since.
          if (run === summaryRun.current) {
            setSummarising(false);
          }
          setError(fresh.summary_choice_changed);
          return;
        }
        return meetingSummarise(shown).then((job) => {
          if (run === summaryRun.current) {
            pressedJob.current = job;
            setSummaryJob(job);
          }
        });
      })
      .catch((e: unknown) => {
        // A refusal for a press that a summary found running has since
        // replaced must not hide that summary.
        if (run === summaryRun.current) {
          setSummarising(false);
        }
        setError(String(e));
      });
  };

  // Progress for the meeting on the page only, matched on its job as
  // `meeting-summary` is.
  const shownProgress =
    summaryProgress && meeting && summaryProgress.job === meeting.job ? summaryProgress : null;
  // The status lines beside each bar. Tidying names the part in hand: the
  // first report comes as tidying starts, before any part is answered.
  const workingStatus = !working
    ? ""
    : working.phase === "tidying"
      ? `Tidying, part ${Math.min(working.done + 1, working.of)} of ${working.of}`
      : working.of > 0
        ? `${minutes(working.done)} of ${minutes(working.of)} heard`
        : "Opening…";
  const summaryStatus = stopping
    ? shownProgress
      ? "Stopping when this part comes back"
      : "Stopping"
    : `Summarising with ${summaryBy ?? "your Enhancement provider"}${
        shownProgress ? `, part ${shownProgress.part} of ${shownProgress.of}` : ""
      }`;

  return (
    <main className="cards">
      {/* The page's title and its description are the shell's. */}
      <section className="card">
        {working ? (
          <>
            <p className="card-meta">{working.name}</p>
            <WorkBar
              label="File progress"
              status={workingStatus}
              done={working.done}
              of={working.of}
              busy={working.of === 0 || (working.phase === "tidying" && working.done < working.of)}
            />
            <div className="status-row">
              <p className="card-meta">{workingStatus}</p>
              <button
                type="button"
                className="button"
                onClick={() => meetingCancel().catch((e: unknown) => setError(String(e)))}
              >
                Stop
              </button>
            </div>
          </>
        ) : (
          <>
            <p className="card-meta">
              Drop an audio or video file here, or a transcript file you already have (.vtt, .srt or .txt).{" "}
              {destinations?.engine
                ? `Recordings are heard on this machine by ${destinations.engine}.`
                : "No speech engine is ready, so only transcripts can be opened."}
            </p>
            {destinations?.tidy_unavailable && (
              <p className="card-meta">{destinations.tidy_unavailable}</p>
            )}
            {unrecovered.map((failed) => (
              <div className="status-row" key={failed.id}>
                <p className="card-error">
                  {failed.sentence.replace(
                    "{date}",
                    new Date(failed.deletes_on_ms).toLocaleDateString(),
                  )}
                </p>
                <button
                  type="button"
                  className="button"
                  onClick={() =>
                    void meetingUnrecoveredDelete(failed.id)
                      .then(() => meetingUnrecovered())
                      .then(setUnrecovered)
                      .catch((e: unknown) => setError(String(e)))
                  }
                >
                  {failed.delete}
                </button>
              </div>
            ))}
            {destinations?.tidy && !destinations.tidy_unavailable && (
              <label className="setting-row">
                <input type="checkbox" checked={tidy} onChange={(e) => setTidy(e.target.checked)} />
                <span>
                  Tidy this file with {destinations.tidy}. It sends the transcript there in parts.
                </span>
              </label>
            )}
            {/* Open while a batch runs: a batch looks its format up once, when
                it starts (`meeting_batch_start` in files.rs), and keeps it, so
                a change here moves only the current meeting's Save and the
                next batch. */}
            {liveWords && liveWords.formats.length > 0 && (
              <label className="setting-row">
                <span>{liveWords.save_transcripts_as}</span>
                <select
                  className="select"
                  value={saveFormat ?? ""}
                  onChange={(e) => setFormat(e.target.value)}
                >
                  {liveWords.formats.map((f) => (
                    <option key={f.extension} value={f.extension}>
                      {f.label}
                    </option>
                  ))}
                </select>
              </label>
            )}
            {saveFormat === "srt" && liveWords && (
              <p className="card-meta">{liveWords.srt_leaves_out_notes}</p>
            )}
            <div className="button-row">
              <button
                type="button"
                className="button"
                disabled={summarising || live !== null || batchRunning || translating}
                onClick={chooseFile}
              >
                Choose a file…
              </button>
            </div>
          </>
        )}
        {error && <p className="card-error">{error}</p>}
        {notice && <p className="card-meta">{notice}</p>}
      </section>
      {liveWords && batch && (
        <BatchCard
          words={liveWords}
          batch={batch}
          onStop={() => {
            setBatch((b) => b && { ...b, stopping: true });
            meetingCancel().catch((e: unknown) => {
              setBatch((b) => b && { ...b, stopping: false });
              setError(String(e));
            });
          }}
          onClear={() =>
            meetingBatchClear()
              .then(() => setBatch(null))
              .catch((e: unknown) => setError(String(e)))
          }
        />
      )}
      {/* A finished summary waits for the catalogue's words: without them an
          out of date one would look current. A running summary's progress
          and Stop need none of them. */}
      {meeting && (summarising || (meeting.summary && liveWords)) && (
        <section className="card">
          <h2>Summary</h2>
          {summarising ? (
            <>
              <WorkBar
                label="Summary progress"
                status={summaryStatus}
                done={
                  shownProgress
                    ? shownProgress.stage === "finished"
                      ? shownProgress.part
                      : shownProgress.part - 1
                    : 0
                }
                of={shownProgress?.of ?? 0}
                busy={!shownProgress || shownProgress.stage === "started"}
              />
              <div className="status-row">
                <div>
                  <p className="card-meta">{summaryStatus}</p>
                  <p className="card-meta">{minutes(Math.max(0, now - summaryStarted))} so far</p>
                </div>
                <button
                  type="button"
                  className="button"
                  disabled={stopping || summaryJob === null}
                  onClick={() => {
                    setStopping(true);
                    meetingCancel().catch((e: unknown) => {
                      setStopping(false);
                      setError(String(e));
                    });
                  }}
                >
                  Stop
                </button>
              </div>
              {summaryPace && <p className="card-meta">{summaryPace}</p>}
            </>
          ) : (
            meeting.summary &&
            liveWords && (
              <>
                {meeting.summary_out_of_date && (
                  <p className="summary-stale">{liveWords.summary_out_of_date}</p>
                )}
                {meeting.summary_notes_changed && (
                  <p className="summary-stale">{liveWords.summary_notes_changed}</p>
                )}
                {meeting.summary.some((part) => part.notes_shortened) && (
                  <p className="card-meta">{liveWords.notes_shortened}</p>
                )}
                <p>
                  {liveWords.summary_quotes} Written by{" "}
                  {meeting.summary_by ?? "your Enhancement provider"}.
                </p>
                {meeting.summary.map((part, i) => (
                  <div key={i}>
                    {meeting.summary && meeting.summary.length > 1 && (
                      <p className="card-meta">
                        Part {i + 1}, {minutes(part.start_ms)} to {minutes(part.end_ms)}
                      </p>
                    )}
                    {part.error ? (
                      <p className="card-error">{part.error}</p>
                    ) : (
                      <>
                        <SummaryList
                          heading={liveWords?.key_points ?? ""}
                          items={part.key_points}
                          onGoTo={goToTurn}
                        />
                        <SummaryList
                          heading={liveWords?.decisions ?? ""}
                          items={part.decisions}
                          onGoTo={goToTurn}
                        />
                        <SummaryList
                          heading={liveWords?.action_items ?? ""}
                          items={part.action_items}
                          onGoTo={goToTurn}
                        />
                        {part.dropped > 0 && (
                          <p className="card-meta">
                            {part.dropped === 1
                              ? "1 line was left out because it did not quote the file."
                              : `${part.dropped} lines were left out because they did not quote the file.`}
                          </p>
                        )}
                      </>
                    )}
                  </div>
                ))}
              </>
            )
          )}
        </section>
      )}
      {meeting && (
        <section className="card">
          <h2>Transcript</h2>
          <p className="card-meta">
            {meeting.name}
            {meeting.audio_ms !== null ? `, ${minutes(meeting.audio_ms)} of audio` : ""},{" "}
            {meeting.turns.length} {meeting.turns.length === 1 ? "turn" : "turns"}
            {meeting.tidied
              ? `. Tidied by ${meeting.tidied.destination}${
                  meeting.tidied.unchanged > 0
                    ? `; ${meeting.tidied.unchanged} of ${meeting.tidied.parts} parts kept as heard`
                    : ""
                }`
              : ""}
            .
          </p>
          {meeting.held && <p className="card-meta">{meeting.held}</p>}
          {meeting.cut_short && !meeting.held && liveWords && (
            <p className="card-meta">{liveWords.cut_short}</p>
          )}
          {meeting.ended_early && <p className="card-error">{meeting.ended_early}</p>}
          {meeting.voices_lost && <p className="card-meta">{meeting.voices_lost}</p>}
          {liveWords ? (
            <Transcript
              meeting={meeting}
              words={liveWords.transcript}
              turnRefs={turnRefs}
              shownTurn={shownTurn?.turn ?? null}
              onEdited={(view) => setMeeting((m) => newer(m, view))}
            />
          ) : (
            <div className="history-text">
              {meeting.turns.map((turn, i) => (
                <p
                  key={i}
                  ref={(element) => {
                    turnRefs.current[i] = element;
                  }}
                  tabIndex={-1}
                  className={shownTurn?.turn === i ? "turn-shown" : undefined}
                >
                  {turn.label ? <strong>{turn.label}: </strong> : null}
                  {turn.text}
                </p>
              ))}
            </div>
          )}
          <div className="button-row">
            <button
              type="button"
              className="button"
              onClick={() =>
                meetingCopy()
                  .then(() => setNotice("Copied."))
                  .catch((e: unknown) => setError(String(e)))
              }
            >
              Copy
            </button>
            <button
              type="button"
              className="button"
              disabled={saveFormat === null}
              onClick={saveMeeting}
            >
              {liveWords?.save ?? ""}
            </button>
            <button
              type="button"
              className="button"
              disabled={
                !destinations?.summary ||
                summarising ||
                working !== null ||
                live !== null ||
                batchRunning ||
                translating
              }
              onClick={summarise}
            >
              {summarising
                ? "Summarising…"
                : destinations?.summary
                  ? `Summarise with ${destinations.summary}`
                  : "Summarise"}
            </button>
            <button
              type="button"
              className="button"
              disabled={
                working !== null || summarising || live !== null || batchRunning || translating
              }
              onClick={() =>
                meetingClear()
                  .then(() => setMeeting(null))
                  .catch((e: unknown) => setError(String(e)))
              }
            >
              Clear
            </button>
          </div>
          {/* The meeting, and its summary with it, is kept in memory only, not
              in History (src-tauri/src/files.rs, `Meetings`). Save writes the
              Files card's one choice of format. Text, SRT and WebVTT all
              write the transcript without the summary (`transcript_text` /
              `vtt_turns`, as Copy does); only Markdown also writes the
              summary (`meeting_markdown`). My notes go with the transcript
              in Text, WebVTT and Markdown; SRT leaves them out, and says so
              beside the format choice (`srt_leaves_out_notes`). The with-a-summary line is new
              wording, so it is a catalogue entry
              (`summary_gone_unless_markdown`); the no-summary line predates
              the wording rule and stays inline, unchanged. A summary whose
              every part failed or came back empty writes nothing to Markdown
              (`meeting_markdown` leaves out an empty list and its heading),
              so it gets the no-summary line. */}
          <p className="card-meta">
            {meeting.summary?.some(
              (part) =>
                part.key_points.length + part.decisions.length + part.action_items.length > 0,
            )
              ? (liveWords?.summary_gone_unless_markdown ?? "")
              : "The transcript is gone when you quit, unless you save it."}
          </p>
          {destinations && !destinations.summary && (
            <p className="card-meta">{destinations.summary_needs_provider}</p>
          )}
        </section>
      )}
      {meeting && (
        <TranslationCard
          meeting={meeting}
          blocked={working !== null || summarising || live !== null || batchRunning}
          saveFormat={saveFormat}
          onRunning={setTranslating}
        />
      )}
    </main>
  );
}
