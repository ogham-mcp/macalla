// SPDX-License-Identifier: MIT
import { useEffect, useRef, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import {
  meetingCancel,
  meetingLiveStart,
  meetingLiveStop,
  meetingRunningLive,
  type LiveProgress,
  type MeetingError,
  type MeetingView,
  type RunningLive,
} from "./commands";

/**
 * The live meeting that records, if any: shared by the sidebar's Start
 * meeting button and the Meetings page's recording, so both follow the same
 * meeting. `onKept` is told the library id of a live meeting once it has
 * ended and been kept, for the window to open it.
 */
export function useLiveMeeting(onKept: (libraryId: number) => void) {
  const [live, setLive] = useState<RunningLive | null>(null);
  // A sentence from the app for a meeting that was discarded or failed.
  const [error, setError] = useState<string | null>(null);
  const current = useRef<RunningLive | null>(null);
  current.current = live;
  const kept = useRef(onKept);
  kept.current = onKept;
  // Jobs that have already ended: a fast one can end before its number comes
  // back from the start call, and must not then be shown as recording.
  const ended = useRef(new Set<number>());

  useEffect(() => {
    const subscriptions = [
      listen<LiveProgress>("live-meeting-progress", (e) => {
        setLive((l) => (l && l.job === e.payload.job ? { ...l, progress: e.payload } : l));
      }),
      // Any job's transcript ends the meeting recording; only the live
      // meeting's own opens its page, so a file opened on the Files page
      // leaves the window where it is.
      listen<MeetingView>("meeting-transcript", (e) => {
        ended.current.add(e.payload.job);
        const ours = current.current?.job === e.payload.job;
        setLive((l) => (l && l.job !== e.payload.job ? l : null));
        if (ours && e.payload.library_id !== null) {
          kept.current(e.payload.library_id);
        }
      }),
      listen<MeetingError>("meeting-error", (e) => {
        ended.current.add(e.payload.job);
        if (current.current?.job === e.payload.job) {
          setError(e.payload.message);
        }
        setLive((l) => (l && l.job !== e.payload.job ? l : null));
      }),
    ];
    // A meeting still recording from before the window was reloaded, once
    // the events that end it are being heard.
    let open = true;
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
    return () => {
      open = false;
      subscriptions.forEach((s) => s.then((unlisten) => unlisten()));
    };
  }, []);

  const start = () => {
    if (current.current) {
      return;
    }
    setError(null);
    meetingLiveStart()
      .then((job) => {
        if (!ended.current.has(job)) {
          setLive((l) => l ?? {
            job,
            stopping: false,
            progress: null,
            lines: [],
            generation: 0,
            notes: "",
          });
        }
      })
      .catch((e: unknown) => setError(String(e)));
  };
  const end = (how: () => Promise<void>) => {
    setLive((l) => l && { ...l, stopping: true });
    how().catch((e: unknown) => {
      setLive((l) => l && { ...l, stopping: false });
      setError(String(e));
    });
  };
  return {
    live,
    error,
    start,
    finish: () => end(meetingLiveStop),
    discard: () => end(meetingCancel),
  };
}
