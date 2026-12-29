// SPDX-License-Identifier: MIT
import { useEffect, useRef, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import {
  libraryCopy,
  libraryCopyFollowUp,
  libraryAsk,
  libraryAskAcross,
  libraryFollowUp,
  libraryDelete,
  libraryDeleteForever,
  libraryEmptyTrash,
  libraryRestore,
  libraryTrash,
  libraryFolders,
  libraryImportTranscript,
  libraryList,
  librarySearch,
  libraryMeeting,
  libraryNameSpeaker,
  libraryRename,
  librarySeparationOffer,
  librarySetLineNewSpeaker,
  librarySetFolder,
  librarySetLineSpeaker,
  librarySetNotes,
  librarySetActionOwner,
  meetingDestinations,
  librarySummarise,
  librarySummaryError,
  meetingCancel,
  meetingPassDelete,
  meetingPassFailed,
  meetingRunningSummary,
  modelDownload,
  modelsList,
  type LibraryListing,
  type LibraryMeeting,
  type LibraryOwnerChoice,
  type LibraryTrashed,
  type LibrarySpeaker,
  type LibraryWords,
  type MeetingDestinations,
  type MeetingAnswer,
  type LibraryAnswer,
  type LibraryAskError,
  type MeetingError,
  type PassFailed,
  type MeetingItem,
  type MeetingPart,
  type MeetingView,
  type ModelError,
  type ModelProgress,
  type ModelView,
  type RunningLive,
  type SeparationOffer,
  type SummaryProgress,
} from "../commands";
import { fill } from "../fill";
import { CHECKING_FILE, PREPARING, downloadingState } from "./ModelsPage";

/** A time into a meeting as minutes and seconds. */
function clock(ms: number): string {
  const total = Math.floor(ms / 1000);
  return `${Math.floor(total / 60)}:${String(total % 60).padStart(2, "0")}`;
}

/** Whole minutes of a meeting, at least one. */
function lengthMinutes(startedMs: number, endedMs: number): number {
  return Math.max(1, Math.round((endedMs - startedMs) / 60000));
}

/** The value of the line choice that gives the line a speaker of its own. */
const NEW_SPEAKER = "new";

const timeOfDay = new Intl.DateTimeFormat(undefined, { hour: "2-digit", minute: "2-digit" });
const dateAndTime = new Intl.DateTimeFormat(undefined, { dateStyle: "medium", timeStyle: "short" });

function startOfDay(ms: number): number {
  const d = new Date(ms);
  return new Date(d.getFullYear(), d.getMonth(), d.getDate()).getTime();
}

/** A day heading's text: the catalogue's for today and yesterday, else the date. */
function dayHeading(day: number, today: number, words: LibraryWords): string {
  const yesterday = startOfDay(today - 1);
  if (day === today) return words.today;
  if (day === yesterday) return words.yesterday;
  const sameYear = new Date(day).getFullYear() === new Date(today).getFullYear();
  return new Intl.DateTimeFormat(
    undefined,
    sameYear
      ? { weekday: "long", day: "numeric", month: "long" }
      : { weekday: "long", day: "numeric", month: "long", year: "numeric" },
  ).format(day);
}

/** The listings, newest first, in groups of one local day each. */
function byDay(listings: LibraryListing[]): { day: number; meetings: LibraryListing[] }[] {
  const groups: { day: number; meetings: LibraryListing[] }[] = [];
  for (const meeting of listings) {
    const day = startOfDay(meeting.started_ms);
    const last = groups[groups.length - 1];
    if (last && last.day === day) {
      last.meetings.push(meeting);
    } else {
      groups.push({ day, meetings: [meeting] });
    }
  }
  return groups;
}

/** A person's initials: the first letters of their first two words. */
function initials(name: string): string {
  return name
    .split(/\s+/)
    .filter(Boolean)
    .slice(0, 2)
    .map((word) => [...word][0].toUpperCase())
    .join("");
}

function People({ people, words }: { people: string[]; words: LibraryWords }) {
  return (
    <span className="avatars">
      {people.map((name) => (
        <span
          key={name}
          title={name}
          className={name === words.you ? "avatar you" : name === words.others ? "avatar other" : "avatar"}
        >
          {initials(name)}
        </span>
      ))}
    </span>
  );
}

/** The recording: how much was heard, each source's line, Finish and Discard. */
function Recording({
  words,
  live,
  error,
  onFinish,
  onDiscard,
}: {
  words: LibraryWords;
  live: RunningLive;
  error: string | null;
  onFinish: () => void;
  onDiscard: () => void;
}) {
  const progress = live.progress;
  return (
    <main className="cards">
      <section className="card">
        <div className="status-row">
          <span className="recording-mark">
            <span className="recording-dot" aria-hidden="true" />
            {words.recording}
          </span>
          <div className="button-row">
            <button type="button" className="button primary" disabled={live.stopping} onClick={onFinish}>
              {words.finish}
            </button>
            <button type="button" className="button" disabled={live.stopping} onClick={onDiscard}>
              {words.discard}
            </button>
          </div>
        </div>
        <p className="card-meta">
          {live.stopping ? words.stopping : progress ? progress.heard : words.starting}
        </p>
        {progress?.microphone_only && <p className="card-meta">{progress.microphone_only}</p>}
        {progress && <p className="card-meta">{progress.you}</p>}
        {progress?.others && (
          <p className={progress.others_notice ? "card-error" : "card-meta"}>{progress.others}</p>
        )}
        {progress?.separation_dropped && <p className="card-meta">{progress.separation_dropped}</p>}
        {progress?.call_audio_moved && <p className="card-meta">{progress.call_audio_moved}</p>}
        {progress?.recording_stopped && <p className="card-error">{progress.recording_stopped}</p>}
        {error && <p className="card-error">{error}</p>}
      </section>
    </main>
  );
}

/**
 * One line, while the model that tells voices apart is not installed: what it
 * costs and a Download button. The download, its progress and its failure are
 * the Models page's own (`downloadingState`), and the line goes once the
 * model is installed. Nothing at all where there is no offer to make.
 */
function SpeakerLabelsOffer() {
  const [offer, setOffer] = useState<SeparationOffer | null>(null);
  const [model, setModel] = useState<ModelView | null>(null);
  const [progress, setProgress] = useState<ModelProgress | null>(null);
  const [error, setError] = useState<string | null>(null);
  const modelId = offer?.model ?? null;
  const refresh = (id: string) =>
    modelsList()
      .then((all) => setModel(all.find((m) => m.id === id) ?? null))
      .catch(() => setModel(null));
  useEffect(() => {
    librarySeparationOffer()
      .then((found) => {
        setOffer(found);
        if (found) {
          void refresh(found.model);
        }
      })
      .catch(() => setOffer(null));
  }, []);
  useEffect(() => {
    if (modelId === null) {
      return;
    }
    const subscriptions = [
      listen<ModelProgress>("model-progress", (e) => {
        if (e.payload.id === modelId) {
          setProgress(e.payload);
        }
      }),
      listen<string>("model-ready", (e) => {
        if (e.payload === modelId) {
          setProgress(null);
          void refresh(modelId);
        }
      }),
      listen<ModelError>("model-error", (e) => {
        if (e.payload.id === modelId) {
          setProgress(null);
          setError(e.payload.message);
          void refresh(modelId);
        }
      }),
    ];
    return () => {
      subscriptions.forEach((s) => s.then((unlisten) => unlisten()));
    };
  }, [modelId]);
  if (!offer || !model || model.state === "installed") {
    return null;
  }
  const act = (run: () => Promise<void>) => {
    setError(null);
    run()
      .then(() => refresh(model.id))
      .catch((e: unknown) => setError(String(e)));
  };
  const button = (label: string, run: () => Promise<void>) => (
    <button key={label} type="button" className="button" onClick={() => act(run)}>
      {label}
    </button>
  );
  let state: string | null = null;
  let action: React.ReactNode = null;
  const downloading = downloadingState(model, progress, button);
  if (progress?.phase === "verifying") {
    state = CHECKING_FILE;
  } else if (progress?.phase === "preparing") {
    state = PREPARING;
  } else if (downloading) {
    state = downloading.state;
    action = downloading.action;
  } else {
    action = button(offer.download, () => modelDownload(model.id));
  }
  return (
    <div className="status-row">
      <p className="card-meta">{state ?? offer.text}</p>
      {action}
      {error && <p className="card-error">{error}</p>}
    </div>
  );
}

/**
 * The Import card: one button that opens the file panel for an Otter `.txt`.
 * Before anything is chosen it says where the summary will go, from the same
 * destinations the meeting page shows. A meeting just kept has its summary
 * started at once with that choice, through the meeting page's own path, so
 * with no provider chosen there is no summary; then its page opens, where the
 * summary shows as it runs, and a refusal is said there. A file kept already
 * is not summarised again.
 */
function ImportCard({
  words,
  onImported,
}: {
  words: LibraryWords;
  /** A meeting was kept: open it, saying `notice` when there is one. */
  onImported: (id: number, notice: string | null) => void;
}) {
  const [destinations, setDestinations] = useState<MeetingDestinations | null>(null);
  const [destinationsError, setDestinationsError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [notice, setNotice] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  useEffect(() => {
    let open = true;
    meetingDestinations()
      .then((found) => open && setDestinations(found))
      .catch((e: unknown) => open && setDestinationsError(String(e)));
    return () => {
      open = false;
    };
  }, []);
  // The choice the card names, and the only one a summary is started with.
  const choice = destinations?.summary_choice ?? null;
  const start = () => {
    setBusy(true);
    setNotice(null);
    setError(null);
    libraryImportTranscript()
      .then(async (imported) => {
        if (!imported) {
          return;
        }
        if (!imported.kept) {
          setNotice(imported.notice);
          return;
        }
        // The meeting is kept whatever the summary does; a refusal, worded
        // in Rust, is said on its page.
        const refused = choice
          ? await librarySummarise(imported.id, choice).then(
              () => null,
              (e: unknown) => String(e),
            )
          : null;
        onImported(imported.id, refused ?? destinationsError);
      })
      .catch((e: unknown) => setError(String(e)))
      .finally(() => setBusy(false));
  };
  const ready = destinations !== null || destinationsError !== null;
  return (
    <section className="card">
      <h2>{words.import_heading}</h2>
      <p>{words.import_lede}</p>
      {destinations && (
        <p className="card-meta">
          {choice
            ? fill(words.import_summary_with, { provider: destinations.summary ?? "" })
            : words.import_no_summary}
        </p>
      )}
      {destinationsError && <p className="card-error">{destinationsError}</p>}
      <div className="button-row">
        <button type="button" className="button" disabled={busy || !ready} onClick={start}>
          {words.import_button}
        </button>
      </div>
      {notice && <p className="card-meta">{notice}</p>}
      {error && <p className="card-error">{error}</p>}
    </section>
  );
}

/** The library: every meeting kept, grouped by the day it started. */
function Library({
  words,
  error,
  onOpen,
  onImported,
  query,
  onQuery,
  folder,
}: {
  words: LibraryWords;
  error: string | null;
  onOpen: (id: number) => void;
  /** A transcript was imported as meeting `id`: open it, saying `notice`. */
  onImported: (id: number, notice: string | null) => void;
  /** Only this folder's meetings (any case), or every meeting when `null`. */
  folder: string | null;
  /** The search field's text, kept by the page's owner so it survives opening a meeting. */
  query: string;
  onQuery: (query: string) => void;
}) {
  // The listings with the text they answered: the sentence for an empty list
  // follows that text, not the field, which may already have moved on.
  const [answered, setAnswered] = useState<{ query: string; listings: LibraryListing[] } | null>(
    null,
  );
  const [failed, setFailed] = useState<string | null>(null);
  const [focused, setFocused] = useState(false);
  const searching = query.trim() !== "";
  const wanted = folder?.toLowerCase();
  const listings =
    answered?.listings.filter((m) => wanted === undefined || m.folder?.toLowerCase() === wanted) ??
    null;
  const first = useRef(true);
  // An empty field is the whole library; anything else asks Rust, 150 ms after
  // the last key. A reply that arrives after the text moved on is dropped.
  useEffect(() => {
    let current = true;
    // Coming back to a kept search asks at once; typing waits for a pause.
    const wait = first.current ? 0 : 150;
    first.current = false;
    const ask = () =>
      (searching ? librarySearch(query, -new Date().getTimezoneOffset()) : libraryList())
        .then((found) => current && (setFailed(null), setAnswered({ query, listings: found })))
        .catch((e: unknown) => current && setFailed(String(e)));
    if (!searching) {
      void ask();
      return () => {
        current = false;
      };
    }
    const timer = window.setTimeout(() => void ask(), wait);
    return () => {
      current = false;
      window.clearTimeout(timer);
    };
  }, [query, searching]);
  const shownError = failed ?? error;
  const today = startOfDay(Date.now());
  return (
    <main className="cards">
      <SpeakerLabelsOffer />
      <ImportCard words={words} onImported={onImported} />
      <LibraryAskPanel words={words} folder={folder} onOpen={onOpen} />
      {shownError && <p className="card-error">{shownError}</p>}
      <div className="library-search">
        <input
          type="search"
          value={query}
          placeholder={words.search_field}
          aria-label={words.search_field}
          spellCheck={false}
          onChange={(e) => onQuery(e.target.value)}
          onFocus={() => setFocused(true)}
          onBlur={() => setFocused(false)}
        />
        {focused && !searching && <p className="card-meta">{words.search_hint}</p>}
      </div>
      {listings === null && !failed && <p className="card-meta">{words.loading}</p>}
      {listings !== null && listings.length === 0 && (
        <p className="card-meta">
          {answered?.query.trim() !== "" || folder !== null ? words.search_none : words.empty}
        </p>
      )}
      {listings !== null &&
        byDay(listings).map((group) => (
          <section key={group.day} className="day-group">
            <h2 className="day-heading">{dayHeading(group.day, today, words)}</h2>
            {group.meetings.map((m) => (
              <button type="button" key={m.id} className="meeting-row" onClick={() => onOpen(m.id)}>
                <span className="meeting-when">
                  {timeOfDay.format(m.started_ms)}
                  {m.ended_ms !== null && (
                    <>
                      <br />
                      {fill(words.minutes, { count: lengthMinutes(m.started_ms, m.ended_ms) })}
                    </>
                  )}
                </span>
                <span className="meeting-title">{m.title}</span>
                {m.cut_short && <span className="meeting-chip">{words.cut_short_mark}</span>}
                {m.voices_lost && <span className="meeting-chip">{words.voices_lost_mark}</span>}
                <People people={m.people} words={words} />
              </button>
            ))}
          </section>
        ))}
    </main>
  );
}

/** A value no folder can have (names are trimmed), for the choice of a new folder. */
const NEW_FOLDER = "\n";

/**
 * The folder chip: the meeting's folder, or "Add to a folder". Pressed, it is
 * a choice of No folder, a folder there is, or a new one named in a box.
 * Choosing moves the meeting at once; Escape leaves it as it was.
 */
function FolderChip({
  words,
  id,
  folder,
  onMoved,
  onError,
}: {
  words: LibraryWords;
  id: number;
  folder: string | null;
  onMoved: () => void;
  onError: (message: string) => void;
}) {
  const [step, setStep] = useState<"closed" | "choose" | "name">("closed");
  const [folders, setFolders] = useState<string[]>([]);
  const [name, setName] = useState("");
  const move = (to: string | null) =>
    librarySetFolder(id, to)
      .then(() => {
        setStep("closed");
        onMoved();
      })
      .catch((e: unknown) => onError(String(e)));
  if (step === "closed") {
    return (
      <button
        type="button"
        className="meeting-chip meeting-chip-button"
        onClick={() =>
          libraryFolders()
            .then((found) => {
              setFolders(found);
              setStep("choose");
            })
            .catch((e: unknown) => onError(String(e)))
        }
      >
        {folder ?? words.folder_add}
      </button>
    );
  }
  if (step === "choose") {
    return (
      <select
        className="meeting-chip meeting-chip-select"
        aria-label={words.folder_field}
        autoFocus
        value={folder ?? ""}
        onChange={(e) => {
          if (e.target.value === NEW_FOLDER) {
            setName("");
            setStep("name");
          } else {
            void move(e.target.value === "" ? null : e.target.value);
          }
        }}
        onBlur={() => setStep((s) => (s === "choose" ? "closed" : s))}
        onKeyDown={(e) => e.key === "Escape" && setStep("closed")}
      >
        <option value="">{words.folder_none}</option>
        {folders.map((f) => (
          <option key={f} value={f}>
            {f}
          </option>
        ))}
        <option value={NEW_FOLDER}>{words.folder_new}</option>
      </select>
    );
  }
  return (
    <span className="meeting-chip-edit">
      <input
        className="meeting-chip-input"
        aria-label={words.folder_name_field}
        autoFocus
        value={name}
        spellCheck={false}
        onChange={(e) => setName(e.target.value)}
        onKeyDown={(e) => {
          if (e.key === "Enter" && name.trim() !== "") {
            void move(name);
          } else if (e.key === "Escape") {
            setStep("closed");
          }
        }}
      />
      <button
        type="button"
        className="button"
        disabled={name.trim() === ""}
        onClick={() => void move(name)}
      >
        {words.folder_save}
      </button>
      <button type="button" className="button" onClick={() => setStep("closed")}>
        {words.folder_cancel}
      </button>
    </span>
  );
}

type Tab = "transcript" | "notes" | "summary" | "ask";

/**
 * The owners an action item can be given, for its choice: the meeting's, and
 * `onChange(index, owner)` with the item's index in the list and `null` for
 * nobody.
 */
interface OwnerEdit {
  choices: LibraryOwnerChoice[];
  field: string;
  none: string;
  /** A summary is being made: its items are about to be replaced, so none can be changed. */
  disabled: boolean;
  onChange: (index: number, owner: string | null) => void;
}

/**
 * An action item's owner as a plain choice. An owner kept before a speaker
 * was renamed is no longer among the choices, so it is offered as it was.
 */
function OwnerChoice({ owner, edit, index }: { owner: string | null; edit: OwnerEdit; index: number }) {
  const stray = owner !== null && !edit.choices.some((c) => c.owner === owner) ? owner : null;
  return (
    <select
      className="select owner-select"
      aria-label={edit.field}
      disabled={edit.disabled}
      value={owner ?? ""}
      onChange={(e) => edit.onChange(index, e.target.value === "" ? null : e.target.value)}
    >
      <option value="">{edit.none}</option>
      {stray !== null && <option value={stray}>{stray}</option>}
      {edit.choices.map((c) => (
        <option key={c.owner} value={c.owner}>
          {c.label}
        </option>
      ))}
    </select>
  );
}

/** One list of a summary. A quote's chip goes to its turn in the transcript. */
function SummaryList({
  heading,
  none,
  items,
  onGoTo,
  owners,
}: {
  heading: string;
  none: string;
  items: MeetingItem[];
  onGoTo: (turn: number) => void;
  /** Action items only: each item's owner becomes a choice. */
  owners?: OwnerEdit;
}) {
  return (
    <>
      {heading && <h3 className="summary-heading">{heading}</h3>}
      {items.length === 0 ? (
        <p className="card-meta">{none}</p>
      ) : (
        <ul className="summary-items">
          {items.map((item, i) => (
            <li key={i}>
              <span>{item.text}</span>
              {owners ? (
                <OwnerChoice owner={item.owner} edit={owners} index={i} />
              ) : (
                item.owner && <span className="summary-owner"> {item.owner}</span>
              )}
              <br />
              {item.from_notes ? (
                // From the notes, so there is no turn to go to.
                <span className="quote-chip quote-chip-note">
                  “{item.quote}” · {item.said}
                </span>
              ) : (
                <button type="button" className="quote-chip" onClick={() => onGoTo(item.turn)}>
                  “{item.quote}” · {item.said}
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
 * A speaker's name turned into a box in place: the names already in the
 * meeting are offered, and giving a name one of them has merges the two.
 * Enter or Rename saves; Escape or Cancel leaves it as it was.
 */
function SpeakerEditor({
  words,
  speaker,
  others,
  onName,
  onClose,
}: {
  words: LibraryWords;
  speaker: LibrarySpeaker;
  others: LibrarySpeaker[];
  onName: (name: string) => void;
  onClose: () => void;
}) {
  const [name, setName] = useState(speaker.label);
  const list = `speaker-names-${speaker.voice}`;
  return (
    <span
      className="editor"
      onKeyDown={(e) => {
        if (e.key === "Escape") {
          e.stopPropagation();
          onClose();
        }
      }}
    >
      <input
        type="text"
        aria-label={words.speaker_name_field}
        list={list}
        value={name}
        maxLength={60}
        spellCheck={false}
        autoFocus
        onFocus={(e) => e.currentTarget.select()}
        onChange={(e) => setName(e.target.value)}
        onKeyDown={(e) => {
          if (e.key === "Enter") {
            onName(name);
          }
        }}
      />
      <datalist id={list}>
        {others.map((other) => (
          <option key={other.voice} value={other.label} />
        ))}
      </datalist>
      <button type="button" className="button primary" onClick={() => onName(name)}>
        {words.speaker_rename}
      </button>
      <button type="button" className="button ghost" onClick={onClose}>
        {words.speaker_cancel}
      </button>
    </span>
  );
}

/** One meeting: its title, chips, and the Transcript, My notes and Summary tabs. */
function MeetingPage({
  words,
  id,
  onBack,
  onFoldersChanged,
  openedWith,
}: {
  words: LibraryWords;
  id: number;
  onBack: () => void;
  /** A meeting moved into or out of a folder, so the sidebar's list may have changed. */
  onFoldersChanged: () => void;
  /** Said as the page opens: why an import's summary did not start. */
  openedWith: string | null;
}) {
  const [meeting, setMeeting] = useState<LibraryMeeting | null>(null);
  const [missing, setMissing] = useState(false);
  const [tab, setTab] = useState<Tab | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [notice, setNotice] = useState<string | null>(openedWith);
  const [confirming, setConfirming] = useState(false);
  // Who is being edited in the transcript: a speaker's name box under the
  // line `line`, or the choice of speaker for that one line. One at a time.
  const [editing, setEditing] = useState<
    { kind: "speaker"; line: number; voice: number } | { kind: "line"; line: number } | null
  >(null);
  // What the last speaker edit did, in the note under the transcript.
  const [speakerNote, setSpeakerNote] = useState<string | null>(null);
  // What becomes of the meeting's recording: hearing it again failed or
  // has not run (until when it stays), or it is kept; and the button that
  // deletes it now.
  const [passFailed, setPassFailed] = useState<PassFailed | null>(null);

  const reload = () => {
    void meetingPassFailed(id)
      .then(setPassFailed)
      .catch(() => setPassFailed(null));
    return libraryMeeting(id)
      .then((found) => {
        if (found) {
          setMeeting(found);
          setTab((t) => t ?? (found.summary ? "summary" : "transcript"));
        } else {
          setMissing(true);
        }
      })
      .catch((e: unknown) => setError(String(e)));
  };
  useEffect(() => {
    void reload();
    // Heard again from its recording: the turns, or the failure, changed.
    // The lines may be others now, so a line's open editor closes.
    const ended = listen<number[]>("meeting-pass-ended", () => {
      setEditing(null);
      void reload();
    });
    return () => {
      void ended.then((unlisten) => unlisten());
    };
  }, [id]);

  // The title: saved on Enter and on leaving the box, put back on Escape.
  const [draft, setDraft] = useState("");
  const cancelled = useRef(false);
  useEffect(() => setDraft(meeting?.title ?? ""), [meeting?.title]);
  const saveTitle = () => {
    if (cancelled.current) {
      cancelled.current = false;
      return;
    }
    if (!meeting || draft === meeting.title) {
      return;
    }
    libraryRename(id, draft)
      .then(reload)
      .catch((e: unknown) => setError(String(e)));
  };

  // My notes: saved on leaving the box and after a short pause in typing,
  // and once more if the page is left with a change still waiting.
  const [notes, setNotes] = useState("");
  const savedNotes = useRef("");
  const latestNotes = useRef("");
  useEffect(() => {
    if (meeting) {
      setNotes(meeting.notes);
      savedNotes.current = meeting.notes;
      latestNotes.current = meeting.notes;
    }
  }, [meeting?.id]);
  const saveNotes = () => {
    const text = latestNotes.current;
    if (text === savedNotes.current) {
      return;
    }
    savedNotes.current = text;
    // The reply is read again so a summary written from other notes shows as
    // out of date.
    librarySetNotes(id, text)
      .then(reload)
      .catch((e: unknown) => setError(String(e)));
  };
  useEffect(() => {
    if (notes === savedNotes.current) {
      return;
    }
    const timer = window.setTimeout(saveNotes, 800);
    return () => window.clearTimeout(timer);
  }, [notes]);
  useEffect(() => saveNotes, [id]);

  // A summary quote's chip: show its turn in the transcript, with focus
  // and a brief highlight.
  const turnRefs = useRef<(HTMLElement | null)[]>([]);
  const [shown, setShown] = useState<{ turn: number; n: number } | null>(null);
  const goTo = (turn: number) => {
    setTab("transcript");
    setShown((s) => ({ turn, n: (s?.n ?? 0) + 1 }));
  };
  useEffect(() => {
    if (shown === null) {
      return;
    }
    const element = turnRefs.current[shown.turn];
    if (element) {
      const still = window.matchMedia("(prefers-reduced-motion: reduce)").matches;
      element.scrollIntoView({ behavior: still ? "auto" : "smooth", block: "center" });
      element.focus({ preventScroll: true });
    }
    const timer = window.setTimeout(() => setShown(null), 2000);
    return () => window.clearTimeout(timer);
  }, [shown]);

  // Summarise any meeting without a summary. One job runs at a time, so
  // progress that arrives while this page is summarising is its own.
  const [destinations, setDestinations] = useState<MeetingDestinations | null>(null);
  const [summarising, setSummarising] = useState(false);
  const [stopping, setStopping] = useState(false);
  const [progress, setProgress] = useState<SummaryProgress | null>(null);
  const [summaryBy, setSummaryBy] = useState<string | null>(null);
  // The Ask tab is built the first time it is shown, since building it asks
  // where the text would go, and kept after, so an answer stays.
  const [askOpened, setAskOpened] = useState(false);
  useEffect(() => {
    if (tab === "ask") {
      setAskOpened(true);
    }
  }, [tab]);
  const summarisingNow = useRef(false);
  summarisingNow.current = summarising;
  // A question being asked from the Ask tab: one job runs at a time, so a
  // summary and a question are never started over each other.
  const [asking, setAsking] = useState(false);
  const busy = summarising || asking;
  // The summary job this page started, so another job's error is not its own.
  const summaryJob = useOwnJob<MeetingError>((e) => {
    setError(e.message);
    summaryJob.end();
    endSummary();
  });
  const endSummary = () => {
    setSummarising(false);
    setStopping(false);
    setProgress(null);
  };
  // Once no summary of this meeting runs, any refusal Rust kept for it is
  // said, even if its `meeting-error` came before this page was listening.
  const recheckSummary = () => {
    meetingRunningSummary()
      .then((running) => {
        if (running && running.library_id === id) {
          return;
        }
        // Only a job whose number is known has ended: one still starting
        // keeps its own refusal and replays it once it has a number.
        if (summarisingNow.current && summaryJob.job() !== null) {
          summaryJob.end();
          endSummary();
        }
        return librarySummaryError(id).then((refused) => refused && setError(refused));
      })
      .catch(() => undefined);
  };
  const noSummary = meeting !== null && meeting.summary === null;
  // A summary written from other notes is offered again as one with none is.
  const needsSummary = noSummary || (meeting !== null && meeting.summary_out_of_date);
  useEffect(() => {
    if (!needsSummary) {
      return;
    }
    let open = true;
    meetingDestinations()
      .then((d) => open && setDestinations(d))
      .catch(() => open && setDestinations(null));
    // A summary of this meeting already running, started before the page opened.
    meetingRunningSummary()
      .then((running) => {
        if (open && running && running.library_id === id) {
          setSummarising(true);
          setStopping(running.stopping);
          setProgress(running.progress);
          setSummaryBy(running.destination);
          summaryJob.started(running.job);
        }
      })
      .catch(() => undefined);
    return () => {
      open = false;
    };
  }, [id, needsSummary]);
  useEffect(() => {
    const subscriptions = [
      listen<SummaryProgress>("summary-progress", (e) => {
        if (summarisingNow.current) {
          setProgress(e.payload);
        }
      }),
      listen<MeetingView>("meeting-summary", (e) => {
        if (e.payload.library_id === id) {
          summaryJob.end();
          endSummary();
          void reload();
        }
      }),
      listen<MeetingError>("meeting-error", (e) => {
        summaryJob.offer(e.payload);
        // Another job's error is no news about this meeting's summary.
        if (summarisingNow.current) {
          recheckSummary();
        }
      }),
    ];
    // A summary that ended, or was refused, before these were listening sent
    // its end to no one: ask once they are. This is the one read of a refusal
    // kept from before the page opened.
    void Promise.all(subscriptions).then(recheckSummary);
    return () => {
      subscriptions.forEach((s) => s.then((unlisten) => unlisten()));
    };
  }, [id]);
  const summarise = () => {
    const shownChoice = destinations?.summary_choice;
    if (!shownChoice || busy) {
      return;
    }
    setSummarising(true);
    setSummaryBy(destinations?.summary ?? null);
    setError(null);
    summaryJob.begin();
    meetingDestinations()
      .then((fresh) => {
        setDestinations(fresh);
        if (fresh.summary_choice !== shownChoice) {
          summaryJob.end();
          endSummary();
          setError(fresh.summary_choice_changed);
          return;
        }
        return librarySummarise(id, shownChoice).then((job) => summaryJob.started(job));
      })
      .catch((e: unknown) => {
        summaryJob.end();
        endSummary();
        setError(String(e));
      });
  };
  const stopSummary = () => {
    setStopping(true);
    meetingCancel(summaryJob.job() ?? undefined).catch((e: unknown) => {
      setStopping(false);
      setError(String(e));
    });
  };
  const summaryStatus = stopping
    ? words.stopping
    : progress
      ? fill(words.summarising_part, {
          provider: summaryBy ?? "",
          part: String(progress.part),
          of: String(progress.of),
        })
      : words.summarising;

  if (missing) {
    return (
      <main className="cards">
        <button type="button" className="button" onClick={onBack}>
          {words.back}
        </button>
        <p className="card-meta">{words.gone}</p>
      </main>
    );
  }
  if (!meeting || tab === null) {
    return (
      <main className="cards">
        <button type="button" className="button" onClick={onBack}>
          {words.back}
        </button>
        {error ? <p className="card-error">{error}</p> : <p className="card-meta">{words.loading}</p>}
      </main>
    );
  }

  const tabs: { id: Tab; label: string }[] = [
    { id: "transcript", label: words.tab_transcript },
    { id: "notes", label: words.tab_notes },
    { id: "summary", label: words.tab_summary },
    { id: "ask", label: words.tab_ask },
  ];
  // Who spoke can be changed once the meeting has ended.
  const editable = meeting.ended_ms !== null;
  // A name that is refused keeps its box open, with the reason, to try another.
  const changeSpeakers = (change: Promise<boolean | string | null>, keepOpenOnError = false) =>
    change
      .then((result) => {
        setEditing(null);
        setError(null);
        setSpeakerNote(typeof result === "string" ? result : null);
        return reload();
      })
      .catch((e: unknown) => {
        if (!keepOpenOnError) {
          setEditing(null);
        }
        setError(String(e));
        void reload();
      });
  const parts = meeting.summary ?? [];
  const lists = (pick: (p: (typeof parts)[number]) => MeetingItem[]) =>
    parts.flatMap((p) => (p.error ? [] : pick(p)));
  // Where each action item of the flattened list is kept: its part, its
  // place in that part's action items, and the quote it showed, so a summary
  // written again since is not changed by mistake.
  const actionAt = parts.flatMap((p, part) =>
    p.error ? [] : p.action_items.map((a, item) => ({ part, item, quote: a.quote })),
  );
  const owners: OwnerEdit = {
    choices: meeting.owner_choices,
    field: words.owner_field,
    none: words.owner_none,
    disabled: summarising,
    onChange: (index, owner) => {
      const at = actionAt[index];
      if (!at) {
        return;
      }
      librarySetActionOwner(id, at.part, at.item, at.quote, owner)
        .then(() => {
          setError(null);
          return reload();
        })
        .catch((e: unknown) => {
          setError(String(e));
          void reload();
        });
    },
  };
  return (
    <main className="cards">
      <button type="button" className="button" onClick={onBack}>
        {words.back}
      </button>
      <div className="meeting-head">
        <input
          className="meeting-title-input"
          aria-label={words.title_field}
          value={draft}
          spellCheck={false}
          onChange={(e) => setDraft(e.target.value)}
          onBlur={saveTitle}
          onKeyDown={(e) => {
            if (e.key === "Enter") {
              e.currentTarget.blur();
            } else if (e.key === "Escape") {
              cancelled.current = true;
              setDraft(meeting.title);
              e.currentTarget.blur();
            }
          }}
        />
        <div className="button-row">
          {confirming ? (
            <>
              <button
                type="button"
                className="button danger"
                onClick={() =>
                  libraryDelete(id)
                    .then(onBack)
                    .catch((e: unknown) => setError(String(e)))
                }
              >
                {words.delete_confirm}
              </button>
              <button type="button" className="button" onClick={() => setConfirming(false)}>
                {words.delete_keep}
              </button>
            </>
          ) : (
            <>
              <button
                type="button"
                className="button"
                onClick={() =>
                  libraryCopy(id)
                    .then(() => setNotice(words.copied))
                    .catch((e: unknown) => setError(String(e)))
                }
              >
                {words.copy}
              </button>
              <button type="button" className="button" onClick={() => setConfirming(true)}>
                {words.delete}
              </button>
            </>
          )}
        </div>
      </div>
      {confirming && (
        <p className="card-meta">{fill(words.delete_ask, { days: words.trash_days })}</p>
      )}
      <div className="meeting-chips">
        <span className="meeting-chip">{dateAndTime.format(meeting.started_ms)}</span>
        {meeting.ended_ms !== null && (
          <span className="meeting-chip">
            {fill(words.minutes, { count: lengthMinutes(meeting.started_ms, meeting.ended_ms) })}
          </span>
        )}
        {meeting.people.map((name) => (
          <span key={name} className="meeting-chip">
            {name}
          </span>
        ))}
        <FolderChip
          words={words}
          id={id}
          folder={meeting.folder}
          onMoved={() => {
            void reload();
            onFoldersChanged();
          }}
          onError={setError}
        />
      </div>
      {meeting.cut_short && <p className="card-meta">{words.cut_short}</p>}
      {meeting.voices_lost && <p className="card-meta">{meeting.voices_lost}</p>}
      {meeting.imported && <p className="card-meta">{meeting.imported}</p>}
      {passFailed && (
        <div className="status-row">
          <p className={passFailed.failed ? "card-error" : "card-meta"}>
            {passFailed.deletes_on_ms === null
              ? passFailed.sentence
              : passFailed.sentence.replace(
                  "{date}",
                  new Date(passFailed.deletes_on_ms).toLocaleDateString(),
                )}
          </p>
          <button
            type="button"
            className="button"
            onClick={() =>
              void meetingPassDelete(id)
                .then(() => meetingPassFailed(id))
                .then(setPassFailed)
                .catch((e: unknown) => setError(String(e)))
            }
          >
            {passFailed.delete}
          </button>
        </div>
      )}
      {error && <p className="card-error">{error}</p>}
      {notice && <p className="card-meta">{notice}</p>}
      <div className="tabs" role="tablist">
        {tabs.map((t) => (
          <button
            type="button"
            role="tab"
            key={t.id}
            aria-selected={tab === t.id}
            className={tab === t.id ? "tab on" : "tab"}
            onClick={() => setTab(t.id)}
          >
            {t.label}
          </button>
        ))}
      </div>
      {tab === "transcript" &&
        (meeting.turns.length === 0 ? (
          <p className="card-meta">{words.no_transcript}</p>
        ) : (
          <div className="transcript">
            {meeting.turns.map((turn, i) => {
              const voice = meeting.voices[i] ?? null;
              const speaker = meeting.speakers.find((s) => s.voice === voice);
              const lineEditing = editing?.kind === "line" && editing.line === i;
              return (
                <div
                  key={i}
                  ref={(element) => {
                    turnRefs.current[i] = element;
                  }}
                  tabIndex={-1}
                  className={shown?.turn === i ? "line hit" : "line"}
                >
                  <span className="line-time">{clock(turn.start_ms)}</span>
                  <p>
                    {turn.label &&
                      (editable && speaker ? (
                        <button
                          type="button"
                          className="who who-button"
                          title={words.speaker_edit}
                          aria-expanded={editing?.kind === "speaker" && editing.line === i}
                          onClick={() => {
                            setSpeakerNote(null);
                            setEditing(
                              editing?.kind === "speaker" && editing.line === i
                                ? null
                                : { kind: "speaker", line: i, voice: speaker.voice },
                            );
                          }}
                        >
                          {turn.label}
                        </button>
                      ) : (
                        <strong className={turn.label === words.you ? "who you" : "who"}>
                          {turn.label}
                        </strong>
                      ))}
                    {turn.text}
                  {editable && turn.can_change_voice && (
                    <span className="line-action">
                      {lineEditing ? (
                        <select
                          className="select speaker-select"
                          aria-label={words.line_speaker_field}
                          value={voice === null ? "" : String(voice)}
                          autoFocus
                          onChange={(e) =>
                            void changeSpeakers(
                              e.target.value === NEW_SPEAKER
                                ? librarySetLineNewSpeaker(id, i, turn.text, meeting.mark)
                                : librarySetLineSpeaker(
                                    id,
                                    i,
                                    turn.text,
                                    e.target.value === "" ? null : Number(e.target.value),
                                    meeting.mark,
                                  ),
                            )
                          }
                          onBlur={() => setEditing(null)}
                          onKeyDown={(e) => {
                            if (e.key === "Escape") {
                              e.stopPropagation();
                              setEditing(null);
                            }
                          }}
                        >
                          <option value="">{words.others}</option>
                          {meeting.speakers.map((s) => (
                            <option key={s.voice} value={s.voice}>
                              {s.label}
                            </option>
                          ))}
                          <option value={NEW_SPEAKER}>{words.new_speaker}</option>
                        </select>
                      ) : (
                        <button
                          type="button"
                          className="link-button"
                          onClick={() => setEditing({ kind: "line", line: i })}
                        >
                          {words.line_speaker}
                        </button>
                      )}
                    </span>
                  )}
                  </p>
                  {editing?.kind === "speaker" && editing.line === i && speaker && (
                    <div className="line-editor">
                      <SpeakerEditor
                        words={words}
                        speaker={speaker}
                        others={meeting.speakers.filter((s) => s.voice !== speaker.voice)}
                        onName={(name) =>
                          void changeSpeakers(libraryNameSpeaker(id, speaker.voice, name, meeting.mark), true)
                        }
                        onClose={() => setEditing(null)}
                      />
                    </div>
                  )}
                </div>
              );
            })}
          </div>
        ))}
      {tab === "transcript" && editable && meeting.speakers.length > 0 && (
        <p className="mergenote" role="status">
          {speakerNote ??
            (editing?.kind === "speaker" ? words.speaker_editing_hint : words.speakers_hint)}
        </p>
      )}
      {tab === "notes" && (
        <textarea
          className="notes-area"
          aria-label={words.notes_field}
          value={notes}
          onChange={(e) => {
            latestNotes.current = e.target.value;
            setNotes(e.target.value);
          }}
          onBlur={saveNotes}
        />
      )}
      {(tab === "ask" || askOpened) && (
        <div hidden={tab !== "ask"}>
          <AskPanel
            key={id}
            id={id}
            words={words}
            busy={summarising}
            onAsking={setAsking}
            onGoTo={goTo}
          />
        </div>
      )}
      {tab === "summary" &&
        (meeting.summary ? (
          <section className="summary">
            {meeting.summary_out_of_date &&
              (summarising ? (
                <div className="status-row">
                  <p className="card-meta" role="status">
                    {summaryStatus}
                  </p>
                  <button type="button" className="button" disabled={stopping} onClick={stopSummary}>
                    {words.summary_stop}
                  </button>
                </div>
              ) : (
                <>
                  <p className="summary-stale">{words.summary_notes_changed}</p>
                  {destinations?.summary_choice && (
                    <div className="button-row">
                      <button type="button" className="button" disabled={busy} onClick={summarise}>
                        {fill(words.summarise_with, { provider: destinations.summary ?? "" })}
                      </button>
                    </div>
                  )}
                </>
              ))}
            {parts.some((p) => p.notes_shortened) && (
              <p className="card-meta">{words.notes_shortened}</p>
            )}
            <p className="card-meta">{words.summary_quotes}</p>
            {parts.map(
              (p, i) =>
                p.error && (
                  <p key={i} className="card-error">
                    {p.error}
                  </p>
                ),
            )}
            <SummaryList
              heading={words.key_points}
              none={words.none}
              items={lists((p) => p.key_points)}
              onGoTo={goTo}
            />
            <SummaryList
              heading={words.decisions}
              none={words.none}
              items={lists((p) => p.decisions)}
              onGoTo={goTo}
            />
            <SummaryList
              heading={words.action_items}
              none={words.none}
              items={lists((p) => p.action_items)}
              onGoTo={goTo}
              owners={owners}
            />
            <FollowUp id={id} words={words} summary={meeting.summary} />
          </section>
        ) : (
          <section className="summary">
            <p className="card-meta">{words.no_summary}</p>
            {summarising ? (
              <div className="status-row">
                <p className="card-meta" role="status">
                  {summaryStatus}
                </p>
                <button type="button" className="button" disabled={stopping} onClick={stopSummary}>
                  {words.summary_stop}
                </button>
              </div>
            ) : destinations?.summary_choice ? (
              <div className="button-row">
                <button type="button" className="button" disabled={busy} onClick={summarise}>
                  {fill(words.summarise_with, { provider: destinations.summary ?? "" })}
                </button>
              </div>
            ) : (
              destinations && <p className="card-meta">{destinations.summary_needs_provider}</p>
            )}
          </section>
        ))}
    </main>
  );
}

/**
 * The Summary tab's Follow-up: a draft message the app words in Rust from the
 * summary's kept decisions and actions, shown read-only to copy. Nothing is
 * kept: it is asked for again whenever the summary or an owner changes.
 */
function FollowUp({
  id,
  words,
  summary,
}: {
  id: number;
  words: LibraryWords;
  /** Read only to know when to ask again. */
  summary: MeetingPart[] | null;
}) {
  const [open, setOpen] = useState(false);
  const [draft, setDraft] = useState<string | null | undefined>(undefined);
  const [notice, setNotice] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const panel = `follow-up-panel-${id}`;
  useEffect(() => {
    if (!open) {
      return;
    }
    let current = true;
    // A draft from the summary before this one is never shown beside the new
    // draft's error, nor copied while it is being asked for again.
    setDraft(undefined);
    setNotice(null);
    setError(null);
    libraryFollowUp(id)
      .then((text) => current && (setError(null), setDraft(text)))
      .catch((e: unknown) => {
        if (current) {
          setDraft(undefined);
          setError(String(e));
        }
      });
    return () => {
      current = false;
    };
  }, [open, id, summary]);
  const copy = () => {
    setError(null);
    setNotice(null);
    libraryCopyFollowUp(id)
      .then(() => setNotice(words.copied))
      .catch((e: unknown) => setError(String(e)));
  };
  return (
    <div className="follow-up">
      <div className="button-row">
        <button
          type="button"
          className="button"
          aria-expanded={open}
          aria-controls={panel}
          onClick={() => {
            if (open) {
              // Reopening starts from nothing, not from the last draft.
              setDraft(undefined);
              setNotice(null);
              setError(null);
            }
            setOpen(!open);
          }}
        >
          {words.follow_up}
        </button>
      </div>
      <div id={panel} hidden={!open}>
        {open && error && (
          <p className="card-error" role="alert">
            {error}
          </p>
        )}
        {open && draft === null && <p className="card-meta">{words.follow_up_none}</p>}
        {open && draft !== null && (
          <>
            <p className="card-meta">{words.follow_up_lede}</p>
            <textarea
              className="notes-area follow-up-draft"
              aria-label={words.follow_up_field}
              readOnly
              value={draft ?? ""}
            />
            <div className="button-row">
              <button type="button" className="button" disabled={draft === undefined} onClick={copy}>
                {words.copy}
              </button>
              <span className="card-meta" role="status">
                {notice}
              </span>
            </div>
          </>
        )}
      </div>
    </div>
  );
}

/**
 * The job one page started, for matching the events that end it. The id comes
 * back when the invoke returns, and an event can beat it, so an event that
 * arrives while the job is still starting is held and handled once the id is
 * known. An event for any other job is not this page's and is dropped.
 */
function useOwnJob<T extends { job: number }>(handle: (event: T) => void) {
  const state = useRef<{ job: number | null; starting: boolean; held: T[] }>({
    job: null,
    starting: false,
    held: [],
  });
  const handler = useRef(handle);
  handler.current = handle;
  return {
    /** The job's number, once known. */
    job: () => state.current.job,
    /** About to invoke: hold events until `started`. */
    begin: () => {
      state.current = { job: null, starting: true, held: [] };
    },
    /** The invoke returned `job`. */
    started: (job: number) => {
      const { held } = state.current;
      state.current = { job, starting: false, held: [] };
      held.filter((e) => e.job === job).forEach((e) => handler.current(e));
    },
    /** The invoke failed, or the job ended: nothing is owned any more. */
    end: () => {
      state.current = { job: null, starting: false, held: [] };
    },
    offer: (event: T) => {
      const current = state.current;
      if (current.starting) {
        current.held.push(event);
      } else if (current.job !== null && event.job === current.job) {
        handler.current(event);
      }
    },
  };
}

/**
 * The Ask tab: one question about this meeting, answered in up to five points
 * that each quote what was said. It sends with the summary's provider, shows
 * where before anything is sent, and keeps nothing: the answer is gone when
 * the person leaves the meeting. It stays mounted, hidden, while another tab
 * shows, so a question in flight and its answer survive a look at the
 * transcript. `busy` is another job (a summary) running; `onAsking` tells the
 * page when this one is, so neither starts over the other.
 */
function AskPanel({
  id,
  words,
  busy,
  onAsking,
  onGoTo,
}: {
  id: number;
  words: LibraryWords;
  busy: boolean;
  onAsking: (asking: boolean) => void;
  onGoTo: (turn: number) => void;
}) {
  const [question, setQuestion] = useState("");
  const [destinations, setDestinations] = useState<MeetingDestinations | null>(null);
  const [asking, setAsking] = useState(false);
  const [stopping, setStopping] = useState(false);
  const [progress, setProgress] = useState<SummaryProgress | null>(null);
  const [askedBy, setAskedBy] = useState<string | null>(null);
  const [answer, setAnswer] = useState<MeetingAnswer | null>(null);
  const [error, setError] = useState<string | null>(null);
  const askingNow = useRef(false);
  askingNow.current = asking;
  const mounted = useRef(true);
  const stopWanted = useRef(false);
  const field = useRef<HTMLInputElement>(null);
  const result = useRef<HTMLDivElement>(null);
  const endAsk = () => {
    setAsking(false);
    setStopping(false);
    setProgress(null);
    stopWanted.current = false;
  };
  // An answer and an error end this page's job, and only this page's.
  const own = useOwnJob<MeetingAnswer | MeetingError>((event) => {
    if ("verdict" in event) {
      setAnswer(event);
    } else {
      setError(event.message);
    }
    own.end();
    endAsk();
  });
  useEffect(() => {
    onAsking(asking);
  }, [asking]);
  useEffect(() => {
    let open = true;
    meetingDestinations()
      .then((d) => open && setDestinations(d))
      .catch(() => open && setDestinations(null));
    return () => {
      open = false;
    };
  }, []);
  useEffect(() => {
    const subscriptions = [
      listen<SummaryProgress>("ask-progress", (e) => {
        if (askingNow.current && e.payload.job === own.job()) {
          setProgress(e.payload);
        }
      }),
      listen<MeetingAnswer>("meeting-answer", (e) => {
        if (e.payload.library_id === id) {
          own.offer(e.payload);
        }
      }),
      listen<MeetingError>("ask-error", (e) => own.offer(e.payload)),
    ];
    return () => {
      subscriptions.forEach((s) => s.then((unlisten) => unlisten()));
    };
  }, [id]);
  // Leaving the meeting ends the question this page started, and only that
  // one: another job that took its place is not this page's to stop.
  useEffect(() => {
    mounted.current = true;
    return () => {
      mounted.current = false;
      const job = own.job();
      if (job !== null) {
        meetingCancel(job).catch(() => undefined);
      }
    };
  }, []);
  // What landed is read out and found: focus goes to it.
  useEffect(() => {
    if (answer || error) {
      result.current?.focus();
    }
  }, [answer, error]);
  const text = question.trim();
  const ask = () => {
    const shownChoice = destinations?.summary_choice;
    if (!shownChoice || text === "" || asking || busy) {
      return;
    }
    setAsking(true);
    setAskedBy(destinations?.summary ?? null);
    setAnswer(null);
    setError(null);
    own.begin();
    meetingDestinations()
      .then((fresh) => {
        setDestinations(fresh);
        if (fresh.summary_choice !== shownChoice) {
          own.end();
          endAsk();
          setError(fresh.summary_choice_changed);
          return;
        }
        // Gone while the choice was checked: nothing is sent.
        if (!mounted.current) {
          own.end();
          return;
        }
        return libraryAsk(id, text, shownChoice).then((job) => {
          own.started(job);
          // Left, or Stop pressed, before the job was known.
          if (!mounted.current || stopWanted.current) {
            meetingCancel(job).catch(() => undefined);
          }
        });
      })
      .catch((e: unknown) => {
        own.end();
        endAsk();
        setError(String(e));
      });
  };
  const stop = () => {
    if (stopping) {
      return;
    }
    setStopping(true);
    const job = own.job();
    if (job === null) {
      // Not started yet: it is stopped the moment its number is known.
      stopWanted.current = true;
      return;
    }
    meetingCancel(job).catch((e: unknown) => {
      setStopping(false);
      setError(String(e));
    });
  };
  const status = stopping
    ? words.stopping
    : progress
      ? fill(words.asking_part, {
          provider: askedBy ?? "",
          part: String(progress.part),
          of: String(progress.of),
        })
      : words.asking;
  const suggestions = [
    words.ask_suggest_decided,
    words.ask_suggest_agreed,
    words.ask_suggest_open,
    words.ask_suggest_dates,
  ];
  return (
    <section className="summary ask">
      <p className="card-meta">{words.ask_lede}</p>
      <form
        className="ask-row"
        onSubmit={(e) => {
          e.preventDefault();
          ask();
        }}
      >
        <input
          ref={field}
          type="text"
          className="ask-field"
          aria-label={words.ask_field}
          value={question}
          maxLength={Number(words.ask_max_chars)}
          readOnly={asking}
          aria-disabled={asking}
          onChange={(e) => setQuestion(e.target.value)}
        />
        {destinations?.summary_choice && (
          <button
            type="submit"
            className="button primary"
            disabled={text === "" || busy}
            aria-disabled={asking}
          >
            {fill(words.ask_with, { provider: destinations.summary ?? "" })}
          </button>
        )}
      </form>
      <div className="button-row">
        {suggestions.map((s) => (
          <button
            type="button"
            key={s}
            className="button ghost"
            aria-disabled={asking}
            onClick={() => {
              if (!asking) {
                setQuestion(s);
                field.current?.focus();
              }
            }}
          >
            {s}
          </button>
        ))}
      </div>
      {destinations && !destinations.summary_choice && (
        <p className="card-meta">{words.ask_needs_provider}</p>
      )}
      <div className="status-row">
        <p className="card-meta" role="status">
          {asking ? status : ""}
        </p>
        {asking && (
          <button type="button" className="button" aria-disabled={stopping} onClick={stop}>
            {words.summary_stop}
          </button>
        )}
      </div>
      {(answer || error) && (
        <div ref={result} tabIndex={-1} className="ask-result" role="region" aria-label={words.tab_ask}>
          {error && <p className="card-error">{error}</p>}
          {answer && (
            <>
              <p className="ask-question">{answer.question}</p>
              {answer.points.length > 0 ? (
                <>
                  <SummaryList heading="" none={words.none} items={answer.points} onGoTo={onGoTo} />
                  {answer.cut && <p className="card-meta">{answer.cut}</p>}
                  {answer.partial && <p className="card-meta">{answer.partial}</p>}
                  <p className="card-meta">{words.ask_quotes}</p>
                </>
              ) : (
                answer.message && <p className="card-meta">{answer.message}</p>
              )}
            </>
          )}
        </div>
      )}
    </section>
  );
}

/**
 * A question sent from the library's Ask card, with the choice shown and the
 * folder in view when it was sent: it is asked of that folder, whatever the
 * sidebar shows by the time its turn comes.
 */
type Waiting = { question: string; choice: string; folder: string | null };

/** One finished question on the library's Ask card: its answer, or why there is none. */
type AskedEntry =
  | { answer: LibraryAnswer }
  | { question: string; error: string; read?: string | null; read_meetings?: LibraryReadMeeting[] };

/** A meeting a question across meetings sent its lines to. */
type LibraryReadMeeting = { library_id: number; title: string };

/**
 * The meetings a question was sent, each opening its meeting: one meeting as
 * its whole sentence, several after the lead-in, each title on its own.
 */
function ReadMeetings({
  read,
  meetings,
  onOpen,
}: {
  read: string | null | undefined;
  meetings: LibraryReadMeeting[] | undefined;
  onOpen: (id: number) => void;
}) {
  if (!read || !meetings || meetings.length === 0) {
    return null;
  }
  if (meetings.length === 1) {
    return (
      <p className="card-meta">
        <button type="button" className="quote-chip" onClick={() => onOpen(meetings[0].library_id)}>
          {read}
        </button>
      </p>
    );
  }
  return (
    <p className="card-meta">
      {read}{" "}
      {meetings.map((m) => (
        <button type="button" key={m.library_id} className="quote-chip" onClick={() => onOpen(m.library_id)}>
          {m.title}
        </button>
      ))}
    </p>
  );
}
type Asked = AskedEntry & { key: number };

/**
 * The library's Ask card: a question across the folder the sidebar shows, or
 * across every meeting. The library's keyword search, in Rust, picks the
 * meetings and lines sent, with the summary's provider, as one meeting's Ask
 * sends. A question sent while another is being answered waits and is asked
 * next, with the choice that was shown when it was sent; Stop stops only the
 * one being answered. Answers are kept on the card, oldest first, until the
 * person leaves the library. Each point names its meeting, which opens it.
 */
function LibraryAskPanel({
  words,
  folder,
  onOpen,
}: {
  words: LibraryWords;
  folder: string | null;
  onOpen: (id: number) => void;
}) {
  const [question, setQuestion] = useState("");
  const [destinations, setDestinations] = useState<MeetingDestinations | null>(null);
  const [asking, setAsking] = useState<string | null>(null);
  const [waiting, setWaiting] = useState<Waiting[]>([]);
  const waitingNow = useRef<Waiting[]>([]);
  waitingNow.current = waiting;
  const [stopping, setStopping] = useState(false);
  const [progress, setProgress] = useState<SummaryProgress | null>(null);
  const [askedBy, setAskedBy] = useState<string | null>(null);
  const [asked, setAsked] = useState<Asked[]>([]);
  const nextKey = useRef(0);
  const askingNow = useRef<string | null>(null);
  askingNow.current = asking;
  const mounted = useRef(true);
  const stopWanted = useRef(false);
  const field = useRef<HTMLInputElement>(null);
  const add = (entry: AskedEntry) =>
    setAsked((all) => [...all, { ...entry, key: nextKey.current++ }]);
  const endAsk = () => {
    setAsking(null);
    setStopping(false);
    setProgress(null);
    stopWanted.current = false;
  };
  const own = useOwnJob<LibraryAnswer | LibraryAskError>((event) => {
    if ("verdict" in event) {
      add({ answer: event });
    } else {
      add({
        question: askingNow.current ?? "",
        error: event.message,
        read: event.read,
        read_meetings: event.read_meetings,
      });
    }
    own.end();
    endAsk();
  });
  useEffect(() => {
    let open = true;
    meetingDestinations()
      .then((d) => open && setDestinations(d))
      .catch(() => open && setDestinations(null));
    return () => {
      open = false;
    };
  }, []);
  useEffect(() => {
    const subscriptions = [
      listen<SummaryProgress>("ask-progress", (e) => {
        if (askingNow.current !== null && e.payload.job === own.job()) {
          setProgress(e.payload);
        }
      }),
      listen<LibraryAnswer>("library-answer", (e) => own.offer(e.payload)),
      listen<LibraryAskError>("ask-error", (e) => own.offer(e.payload)),
    ];
    return () => {
      subscriptions.forEach((s) => s.then((unlisten) => unlisten()));
    };
  }, []);
  // Leaving the library ends the question this card started, and only that
  // one; the ones waiting are dropped with the card.
  useEffect(() => {
    mounted.current = true;
    return () => {
      mounted.current = false;
      const job = own.job();
      if (job !== null) {
        meetingCancel(job).catch(() => undefined);
      }
    };
  }, []);
  const start = (next: Waiting) => {
    setAsking(next.question);
    setAskedBy(destinations?.summary ?? null);
    own.begin();
    meetingDestinations()
      .then((fresh) => {
        setDestinations(fresh);
        if (fresh.summary_choice !== next.choice) {
          // Nothing waiting goes to a provider the person was not shown:
          // each question dropped says so in its own entry.
          own.end();
          endAsk();
          add({ question: next.question, error: fresh.summary_choice_changed });
          waitingNow.current.forEach((w) =>
            add({ question: w.question, error: fresh.summary_choice_changed }),
          );
          setWaiting([]);
          return;
        }
        if (!mounted.current) {
          own.end();
          return;
        }
        return libraryAskAcross(next.folder, next.question, next.choice, -new Date().getTimezoneOffset()).then(
          (job) => {
            own.started(job);
            if (!mounted.current || stopWanted.current) {
              meetingCancel(job).catch(() => undefined);
            }
          },
        );
      })
      .catch((e: unknown) => {
        own.end();
        endAsk();
        add({ question: next.question, error: String(e) });
      });
  };
  // Once nothing is being answered, the next question waiting is asked.
  useEffect(() => {
    if (asking === null && waiting.length > 0) {
      const [next, ...rest] = waiting;
      setWaiting(rest);
      start(next);
    }
  }, [asking, waiting]);
  const text = question.trim();
  const ask = () => {
    const shownChoice = destinations?.summary_choice;
    if (!shownChoice || text === "") {
      return;
    }
    setQuestion("");
    if (asking !== null) {
      setWaiting((all) => [...all, { question: text, choice: shownChoice, folder }]);
      return;
    }
    start({ question: text, choice: shownChoice, folder });
  };
  const stop = () => {
    if (stopping) {
      return;
    }
    setStopping(true);
    const job = own.job();
    if (job === null) {
      stopWanted.current = true;
      return;
    }
    meetingCancel(job).catch((e: unknown) => {
      setStopping(false);
      add({ question: askingNow.current ?? "", error: String(e) });
    });
  };
  const status = stopping
    ? words.stopping
    : progress
      ? fill(words.asking_meeting, {
          provider: askedBy ?? "",
          meeting: String(progress.part),
          of: String(progress.of),
        })
      : words.asking;
  return (
    <section className="card summary ask">
      <h2>{words.ask_library_heading}</h2>
      <p>
        {folder === null
          ? fill(words.ask_library_lede, { count: words.ask_max_meetings })
          : fill(words.ask_folder_lede, { folder, count: words.ask_max_meetings })}
      </p>
      {asked.map((entry) => (
        <div key={entry.key} className="ask-result">
          {"error" in entry ? (
            <>
              <p className="ask-question">{entry.question}</p>
              <p className="card-error">{entry.error}</p>
              <ReadMeetings read={entry.read} meetings={entry.read_meetings} onOpen={onOpen} />
            </>
          ) : (
            <>
              <p className="ask-question">{entry.answer.question}</p>
              {entry.answer.points.length > 0 ? (
                <>
                  <ul className="summary-items">
                    {entry.answer.points.map((item, i) => (
                      <li key={i}>
                        <span>{item.text}</span>
                        <br />
                        <button type="button" className="quote-chip" onClick={() => onOpen(item.library_id)}>
                          {fill(words.ask_library_point_source, {
                            meeting: item.meeting,
                            quote: item.quote,
                            said: item.said,
                          })}
                        </button>
                      </li>
                    ))}
                  </ul>
                  {entry.answer.cut && <p className="card-meta">{entry.answer.cut}</p>}
                  {entry.answer.partial && <p className="card-meta">{entry.answer.partial}</p>}
                  <p className="card-meta">{words.ask_quotes}</p>
                </>
              ) : (
                entry.answer.message && <p className="card-meta">{entry.answer.message}</p>
              )}
              <ReadMeetings read={entry.answer.read} meetings={entry.answer.read_meetings} onOpen={onOpen} />
            </>
          )}
        </div>
      ))}
      <form
        className="ask-row"
        onSubmit={(e) => {
          e.preventDefault();
          ask();
        }}
      >
        <input
          ref={field}
          type="text"
          className="ask-field"
          aria-label={words.ask_field}
          value={question}
          maxLength={Number(words.ask_max_chars)}
          onChange={(e) => setQuestion(e.target.value)}
        />
        {destinations?.summary_choice && (
          <button type="submit" className="button primary" disabled={text === ""}>
            {fill(words.ask_with, { provider: destinations.summary ?? "" })}
          </button>
        )}
      </form>
      {destinations && !destinations.summary_choice && (
        <p className="card-meta">{words.ask_needs_provider}</p>
      )}
      <div className="status-row">
        <p className="card-meta" role="status">
          {asking !== null ? status : ""}
        </p>
        {asking !== null && (
          <button type="button" className="button" aria-disabled={stopping} onClick={stop}>
            {words.summary_stop}
          </button>
        )}
      </div>
      {waiting.map((w, i) => (
        <p key={i} className="card-meta">
          {fill(words.ask_next, { question: w.question })}
        </p>
      ))}
    </section>
  );
}

/** What a trashed meeting says about the time it has left. */
function trashLeft(days: number, words: LibraryWords): string {
  if (days <= 0) return words.trash_left_none;
  if (days === 1) return words.trash_left_one;
  return fill(words.trash_left_many, { days });
}

/**
 * The Trash: each deleted meeting with the days it has left, to restore or
 * erase now, and Empty Trash. Erasing asks beside the button, as a meeting's
 * Delete does.
 */
function Trash({
  words,
  onChanged,
}: {
  words: LibraryWords;
  /** Something was restored or erased, so the sidebar's Trash entry may change. */
  onChanged: () => void;
}) {
  const [trashed, setTrashed] = useState<LibraryTrashed[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  // The meeting whose Delete now is asked about, or "all" for Empty Trash.
  const [confirming, setConfirming] = useState<number | "all" | null>(null);
  const load = () =>
    libraryTrash()
      .then((found) => (setError(null), setTrashed(found)))
      .catch((e: unknown) => setError(String(e)));
  useEffect(() => {
    void load();
  }, []);
  const act = (change: Promise<unknown>) =>
    change
      .then(() => {
        setConfirming(null);
        onChanged();
        return load();
      })
      .catch((e: unknown) => setError(String(e)));
  return (
    <main className="cards">
      {error && <p className="card-error">{error}</p>}
      {trashed === null && !error && <p className="card-meta">{words.loading}</p>}
      {trashed !== null && trashed.length === 0 && (
        <p className="card-meta">{words.trash_empty}</p>
      )}
      {trashed !== null && trashed.length > 0 && (
        <div className="button-row">
          {confirming === "all" ? (
            <>
              <button
                type="button"
                className="button danger"
                onClick={() => void act(libraryEmptyTrash())}
              >
                {words.trash_empty_confirm}
              </button>
              <button type="button" className="button" onClick={() => setConfirming(null)}>
                {words.delete_keep}
              </button>
              <p className="card-meta">{words.trash_empty_ask}</p>
            </>
          ) : (
            <button type="button" className="button" onClick={() => setConfirming("all")}>
              {words.trash_empty_button}
            </button>
          )}
        </div>
      )}
      {trashed?.map((m) => (
        <div key={m.id} className="trash-row">
          <span className="meeting-when">{dateAndTime.format(m.started_ms)}</span>
          <span className="meeting-title">{m.title}</span>
          <span className="card-meta">{trashLeft(m.days_left, words)}</span>
          <div className="button-row">
            {confirming === m.id ? (
              <>
                <button
                  type="button"
                  className="button danger"
                  onClick={() => void act(libraryDeleteForever(m.id))}
                >
                  {words.trash_delete_confirm}
                </button>
                <button type="button" className="button" onClick={() => setConfirming(null)}>
                  {words.delete_keep}
                </button>
              </>
            ) : (
              <>
                <button
                  type="button"
                  className="button"
                  onClick={() => void act(libraryRestore(m.id))}
                >
                  {words.trash_restore}
                </button>
                <button type="button" className="button" onClick={() => setConfirming(m.id)}>
                  {words.trash_delete_now}
                </button>
              </>
            )}
          </div>
          {confirming === m.id && <p className="card-meta">{words.trash_delete_ask}</p>}
        </div>
      ))}
    </main>
  );
}

/**
 * The Meetings page: the recording while a meeting runs, else one meeting's
 * page when `openId` names it, else the library. Every word comes from
 * Rust (`meetings_words.rs`).
 */
export function MeetingsView({
  words,
  openId,
  onOpen,
  query,
  onQuery,
  folder,
  trash,
  onFoldersChanged,
  live,
  liveError,
  onFinish,
  onDiscard,
}: {
  words: LibraryWords | null;
  openId: number | null;
  onOpen: (id: number | null) => void;
  query: string;
  onQuery: (query: string) => void;
  /** The folder the library is limited to, chosen in the sidebar. */
  folder: string | null;
  /** The Trash is chosen in the sidebar, in place of the library. */
  trash: boolean;
  onFoldersChanged: () => void;
  live: RunningLive | null;
  liveError: string | null;
  onFinish: () => void;
  onDiscard: () => void;
}) {
  // What the meeting page opened by an import says, for that meeting only.
  const [opened, setOpened] = useState<{ id: number; notice: string } | null>(null);
  // Said once: Back, or opening a meeting from the list, forgets it, so it
  // is not said again when that meeting is opened later.
  if (!words) {
    return <main className="cards" />;
  }
  if (live) {
    return (
      <Recording
        words={words}
        live={live}
        error={liveError}
        onFinish={onFinish}
        onDiscard={onDiscard}
      />
    );
  }
  if (openId !== null) {
    return (
      <MeetingPage
        key={openId}
        words={words}
        id={openId}
        onBack={() => {
          setOpened(null);
          onOpen(null);
        }}
        onFoldersChanged={onFoldersChanged}
        openedWith={opened?.id === openId ? opened.notice : null}
      />
    );
  }
  if (trash) {
    return <Trash words={words} onChanged={onFoldersChanged} />;
  }
  return (
    <Library
      words={words}
      error={liveError}
      onOpen={(id) => {
        setOpened(null);
        onOpen(id);
      }}
      onImported={(id, notice) => {
        setOpened(notice === null ? null : { id, notice });
        onOpen(id);
      }}
      query={query}
      onQuery={onQuery}
      folder={folder}
    />
  );
}
