// SPDX-License-Identifier: MIT
import { Fragment, useEffect, useRef, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import { fill } from "./fill";
import { about, libraryFolders, libraryTrash, libraryWords, markdownCopyZone, shortcut, sidebar, type LibraryWords, type SidebarGroup } from "./commands";
import { SetupCard, ShortcutCard, MicrophoneCard, EngineCard } from "./pages/DictationPage";
import { DictionaryView } from "./pages/DictionaryPage";
import { HistoryView } from "./pages/HistoryPage";
import { FilesView } from "./pages/FilesPage";
import { MeetingsView } from "./pages/MeetingsPage";
import { useLiveMeeting } from "./useLiveMeeting";
import { GeneralCard, KeepAudioCard, MarkdownCopyCard, AboutView, LicensesView } from "./pages/GeneralPage";
import { ModelsView, type ModelsTarget } from "./pages/ModelsPage";

/** What the window is showing: a page in the sidebar, or the licences,
 * which open from About and sit under it. The tray picks with a `navigate`
 * event; the page follows. */
type View =
  | "dictation"
  | "meetings"
  | "history"
  | "files"
  | "dictionary"
  | "models"
  | "general"
  | "about"
  | "licenses";

interface PlaceholderCard {
  title: string;
  detail: string;
  /** A button under the sentence -- the Enhancement card's own way onto the
   * Models page, beside the Engine card's. */
  button?: { label: string; onClick: () => void };
}

function PlaceholderSection({ title, detail, button }: PlaceholderCard) {
  return (
    <section className="card">
      <h2>{title}</h2>
      <p>{detail}</p>
      {button && (
        <button type="button" className="button" onClick={button.onClick}>
          {button.label}
        </button>
      )}
    </section>
  );
}

function isView(value: unknown): value is View {
  return (
    value === "dictation" ||
    value === "meetings" ||
    value === "history" ||
    value === "files" ||
    value === "dictionary" ||
    value === "models" ||
    value === "general" ||
    value === "about" ||
    value === "licenses"
  );
}

/** The sidebar entry a view sits under: the licences under About. */
function sidebarEntry(view: View): View {
  return view === "licenses" ? "about" : view;
}

/** The pages on the left, in the groups and order the app's `sidebar`
 * command gives, with their words, under the button that starts a meeting
 * (or, while one records, goes to it). */
function Sidebar({
  groups,
  current,
  onChoose,
  words,
  folders,
  folder,
  onChooseFolder,
  trashCount,
  trash,
  onChooseTrash,
  recording,
  onStart,
  versionLine,
}: {
  groups: SidebarGroup[];
  current: View;
  onChoose: (view: View) => void;
  words: LibraryWords | null;
  /** The folders meetings are in, listed under Meetings; none, none shown. */
  folders: string[];
  /** The folder the Meetings library is limited to. */
  folder: string | null;
  onChooseFolder: (folder: string) => void;
  /** Meetings in the Trash; the entry shows only when there are some. */
  trashCount: number;
  /** The Trash is what the Meetings page shows. */
  trash: boolean;
  onChooseTrash: () => void;
  recording: boolean;
  onStart: () => void;
  /** The version at the foot, which opens About. */
  versionLine: string | null;
}) {
  return (
    <nav className="sidebar">
      {words && (
        <button type="button" className="sidebar-start" onClick={onStart}>
          <span className="sidebar-start-dot" aria-hidden="true" />
          {recording ? words.recording : words.start}
        </button>
      )}
      {groups.map((group) => (
        <div className="sidebar-group" key={group.heading}>
          <h2 className="sidebar-heading">{group.heading}</h2>
          {group.pages.map((page) =>
            isView(page.id) ? (
              <Fragment key={page.id}>
                <button
                  type="button"
                  className={
                    page.id === current && !(page.id === "meetings" && (folder !== null || trash))
                      ? "sidebar-page on"
                      : "sidebar-page"
                  }
                  aria-current={
                    page.id === current && !(page.id === "meetings" && (folder !== null || trash))
                      ? "page"
                      : undefined
                  }
                  onClick={() => onChoose(page.id as View)}
                >
                  {page.label}
                </button>
                {page.id === "meetings" &&
                  folders.map((name) => {
                    const on =
                      current === "meetings" && !trash && folder?.toLowerCase() === name.toLowerCase();
                    return (
                      <button
                        type="button"
                        key={name}
                        className={on ? "sidebar-page sidebar-folder on" : "sidebar-page sidebar-folder"}
                        aria-current={on ? "page" : undefined}
                        title={name}
                        onClick={() => onChooseFolder(name)}
                      >
                        {name}
                      </button>
                    );
                  })}
                {page.id === "meetings" && words && (trashCount > 0 || (trash && current === "meetings")) && (
                  <button
                    type="button"
                    className={
                      current === "meetings" && trash
                        ? "sidebar-page sidebar-folder on"
                        : "sidebar-page sidebar-folder"
                    }
                    aria-current={current === "meetings" && trash ? "page" : undefined}
                    onClick={onChooseTrash}
                  >
                    {words.trash}
                  </button>
                )}
              </Fragment>
            ) : null,
          )}
        </div>
      ))}
      {versionLine && (
        <button type="button" className="sidebar-version" onClick={() => onChoose("about")}>
          {versionLine}
        </button>
      )}
    </nav>
  );
}

export default function App() {
  const [view, setView] = useState<View>("dictation");
  const [groups, setGroups] = useState<SidebarGroup[]>([]);
  const [shortcutName, setShortcutName] = useState<string | null>(null);
  const [notice, setNotice] = useState<string | null>(null);
  // The last dictation refusal shown, so the live meeting's end clears that
  // notice and no other.
  const refused = useRef<string | null>(null);
  const [modelsTarget, setModelsTarget] = useState<ModelsTarget>(null);
  // The Meetings page: the meeting open on it, if any, and its words. The
  // live meeting is held here so the Start meeting button and the page
  // follow the same one.
  const [openMeeting, setOpenMeeting] = useState<number | null>(null);
  // Lives here with `openMeeting`, so Back from a result finds the search as it was left.
  const [meetingsQuery, setMeetingsQuery] = useState("");
  const [meetingsWords, setMeetingsWords] = useState<LibraryWords | null>(null);
  // The folders meetings are in, and the one the library is limited to. A
  // folder is only a value on its meetings, so it leaves this list, and the
  // sidebar, when its last meeting does.
  const [folders, setFolders] = useState<string[]>([]);
  const [meetingsFolder, setMeetingsFolder] = useState<string | null>(null);
  const [foldersAsked, setFoldersAsked] = useState(0);
  // The Trash is chosen in the sidebar after the folders, shown only while it holds something.
  const [meetingsTrash, setMeetingsTrash] = useState(false);
  const [trashCount, setTrashCount] = useState(0);
  const [versionLine, setVersionLine] = useState<string | null>(null);
  const liveMeeting = useLiveMeeting((id) => {
    setMeetingsFolder(null);
    setMeetingsTrash(false);
    setOpenMeeting(id);
    setView("meetings");
  });
  const startMeeting = () => {
    // A finished meeting opens in the whole library, not in a folder it is not in.
    setMeetingsFolder(null);
    setMeetingsTrash(false);
    setOpenMeeting(null);
    setView("meetings");
    liveMeeting.start();
  };

  // Asked again whenever the page shown changes, a meeting is opened or left
  // (deleting one leaves it), or a meeting is moved.
  useEffect(() => {
    let current = true;
    libraryFolders()
      .then((found) => {
        if (!current) {
          return;
        }
        setFolders(found);
        setMeetingsFolder((chosen) =>
          chosen !== null && found.some((f) => f.toLowerCase() === chosen.toLowerCase())
            ? chosen
            : null,
        );
      })
      .catch(() => {
        if (current) {
          setFolders([]);
          setMeetingsFolder(null);
        }
      });
    return () => {
      current = false;
    };
  }, [view, openMeeting, foldersAsked]);

  // The Trash is asked about with the folders. Empty, it leaves the sidebar
  // and the page, which then shows the library.
  useEffect(() => {
    let current = true;
    libraryTrash()
      .then((found) => {
        if (!current) {
          return;
        }
        setTrashCount(found.length);
        if (found.length === 0) {
          setMeetingsTrash(false);
        }
      })
      .catch(() => {
        if (current) {
          setTrashCount(0);
          setMeetingsTrash(false);
        }
      });
    return () => {
      current = false;
    };
  }, [view, openMeeting, foldersAsked]);

  useEffect(() => {
    sidebar()
      .then(setGroups)
      .catch(() => setGroups([]));
    libraryWords()
      .then(setMeetingsWords)
      .catch(() => setMeetingsWords(null));
    about()
      .then((a) => setVersionLine(a.version_line))
      .catch(() => setVersionLine(null));
  }, []);
  useEffect(() => {
    // The dates in a Markdown copy of a meeting are in the person's own
    // offset, which only the page knows; say it now and when the window
    // comes back, so a change of zone or of daylight saving follows.
    const say = () => {
      markdownCopyZone(-new Date().getTimezoneOffset()).catch(() => undefined);
    };
    say();
    window.addEventListener("focus", say);
    return () => window.removeEventListener("focus", say);
  }, []);
  useEffect(() => {
    // What the dictation thread could not do, said where the person is
    // looking. Cleared on the next successful dictation.
    const subscriptions = [
      listen<string>("dictation-error", (e) => setNotice(e.payload)),
      listen<string>("dictation", () => setNotice(null)),
      // A dictation refused while a live meeting records: said until the
      // meeting ends, and then gone, since dictation works again.
      listen<string>("dictation-refused", (e) => {
        refused.current = e.payload;
        setNotice(e.payload);
      }),
      listen<number>("live-meeting-ended", () => {
        const said = refused.current;
        refused.current = null;
        setNotice((n) => (n !== null && n === said ? null : n));
      }),
    ];
    return () => {
      subscriptions.forEach((s) => s.then((unlisten) => unlisten()));
    };
  }, []);

  const refreshShortcutName = () => {
    shortcut()
      .then(setShortcutName)
      .catch(() => setShortcutName(null));
  };

  useEffect(refreshShortcutName, []);

  useEffect(() => {
    const subscription = listen<string>("navigate", (e) => {
      // A press with no speech model lands on the Models page with
      // Transcription in view, as the Engine card's button does.
      if (e.payload === "models-transcription") {
        setModelsTarget("transcription");
        setView("models");
      } else if (e.payload === "settings") {
        // The tray's "Open Macalla" and a press that needs setting up.
        setView("dictation");
      } else if (isView(e.payload)) {
        setView(e.payload);
      }
    });
    return () => {
      subscription.then((unlisten) => unlisten());
    };
  }, []);

  const openTranscription = () => {
    setModelsTarget("transcription");
    setView("models");
  };

  const page = (() => {
    switch (view) {
      case "about":
        return (
          <AboutView onOpenLicences={() => setView("licenses")} />
        );
      case "licenses":
        return <LicensesView onBack={() => setView("about")} />;
      case "meetings":
        return (
          <MeetingsView
            words={meetingsWords}
            openId={openMeeting}
            onOpen={setOpenMeeting}
            query={meetingsQuery}
            onQuery={setMeetingsQuery}
            folder={meetingsFolder}
            trash={meetingsTrash}
            onFoldersChanged={() => setFoldersAsked((n) => n + 1)}
            live={liveMeeting.live}
            liveError={liveMeeting.error}
            onFinish={liveMeeting.finish}
            onDiscard={liveMeeting.discard}
          />
        );
      case "history":
        return <HistoryView />;
      case "files":
        return <FilesView />;
      case "dictionary":
        return <DictionaryView />;
      case "models":
        return (
          <ModelsView
            target={modelsTarget}
            onTargetReached={() => setModelsTarget(null)}
            notice={notice}
          />
        );
      case "general":
        return (
          <main className="cards">
            <GeneralCard />
            <MarkdownCopyCard />
            <KeepAudioCard />
          </main>
        );
      case "dictation":
        return (
          <main className="cards">
            {notice && <p className="notice-bar">{notice}</p>}
            <SetupCard shortcutName={shortcutName} onOpenModels={openTranscription} />
            <ShortcutCard onChanged={refreshShortcutName} />
            <MicrophoneCard />
            <EngineCard onOpenModels={openTranscription} />
            <PlaceholderSection
              title="Enhancement"
              detail="What Enhancement does with what you say."
              button={{
                label: "Open Enhancement on Models",
                onClick: () => {
                  setModelsTarget("enhancement");
                  setView("models");
                },
              }}
            />
          </main>
        );
    }
  })();

  // A sidebar page's title and the line under it. About and its licences
  // carry their own heading and a Back button instead.
  // A meeting's own page, and the recording, carry their own heading.
  const head =
    view === sidebarEntry(view) &&
    !(view === "meetings" && (openMeeting !== null || liveMeeting.live !== null))
      ? groups.flatMap((g) => g.pages).find((p) => p.id === view)
      : undefined;
  // A folder's own view is headed by the folder, not by Meetings.
  const heading =
    head && view === "meetings" && meetingsTrash && meetingsWords
      ? {
          label: meetingsWords.trash,
          lede: fill(meetingsWords.trash_lede, { days: meetingsWords.trash_days }),
        }
      : head && view === "meetings" && meetingsFolder !== null && meetingsWords
        ? { label: meetingsFolder, lede: meetingsWords.folder_lede }
        : head;

  return (
    <div className="shell">
      <Sidebar
        groups={groups}
        current={sidebarEntry(view)}
        onChoose={(next) => {
          // The Meetings entry, chosen again, goes back to the library.
          if (next === "meetings") {
            setOpenMeeting(null);
            setMeetingsFolder(null);
            setMeetingsTrash(false);
          }
          setView(next);
        }}
        words={meetingsWords}
        folders={folders}
        folder={meetingsFolder}
        onChooseFolder={(name) => {
          setOpenMeeting(null);
          setMeetingsFolder(name);
          setMeetingsTrash(false);
          setView("meetings");
        }}
        trashCount={trashCount}
        trash={meetingsTrash}
        onChooseTrash={() => {
          setOpenMeeting(null);
          setMeetingsFolder(null);
          setMeetingsTrash(true);
          setView("meetings");
        }}
        recording={liveMeeting.live !== null}
        onStart={startMeeting}
        versionLine={versionLine}
      />
      <div className="page">
        {heading && (
          <header className="page-head">
            <h1>{heading.label}</h1>
            <p>{heading.lede}</p>
          </header>
        )}
        {page}
      </div>
    </div>
  );
}
