// SPDX-License-Identifier: MIT
//
// Dev-only: plays the overlay's events in a browser, so its states can be
// looked at with `npx vite` and no Tauri app running. Imported only from
// overlay.tsx, only when `import.meta.env.DEV` is true and the page URL has
// `?preview` -- see ./README.md. Never imported by a release build.
//
// `overlay.html?preview&loading=open` (the default) or `&loading=reload`:
// a press waiting on a model loading, the way the dictation thread sends it
// (an open's `dictation-state: preparing` first), then, after `&for=`
// milliseconds (3000 by default), the open's `idle` and, a second later,
// the press's `listening`. `&for=0` stays on the loading state.
//
// `overlay.html?preview&scenario=enhancement-missed`: a dictation pasted
// without Enhancement because the provider refused it, carrying the
// refusal's `notice`, to check that it fits. `&refused=` `key` (the
// default), `account` or `credit` picks the reason sentence; `credit` is the
// longest. The notice stays up: nothing here sends the overlay-hidden event.

import "./mockTauri";
import { emit } from "@tauri-apps/api/event";
import type { EngineLoading, EnhancementMissed, Enhancing } from "../commands";

const params = new URLSearchParams(window.location.search);
const reason: EngineLoading["reason"] = params.get("loading") === "reload" ? "reload" : "open";
const holdFor = Number(params.get("for") ?? "3000");

// Copies of `src-tauri/src/cloud_words.rs`'s `ENHANCEMENT_REFUSED` lead and
// the reason sentences it is followed by, for the preview only: the app
// sends the notice already worded.
const refusedLead = "Mistral refused Enhancement, so your words were pasted without it.";
const refusedWhy: Record<string, string> = {
  key: "It did not accept the key. Check the key under Providers on the Models page.",
  account: "It refused this account. Check the account on the provider's website.",
  credit:
    "The account is out of credit or over its spending limit. Add credit or raise the limit on the provider's website.",
};

function enhancementMissed(): void {
  const why = refusedWhy[params.get("refused") ?? "key"] ?? refusedWhy.key;
  void emit("dictation-state", "listening");
  void emit("dictation-partial", "ship the parser by friday");
  window.setTimeout(() => {
    void emit("dictation-enhancing", {
      with: "provider",
      provider: "Mistral",
      elapsed_ms: 400,
    } satisfies Enhancing);
    window.setTimeout(() => {
      void emit("dictation-enhancement-missed", {
        reason: "failed",
        with: "provider",
        provider: "Mistral",
        in_history: false,
        notice: `${refusedLead} ${why}`,
      } satisfies EnhancementMissed);
    }, 600);
  }, 1000);
}

// Long enough for the overlay's `listen` calls, made as it mounts, to be in.
window.setTimeout(() => {
  if (params.get("scenario") === "enhancement-missed") {
    enhancementMissed();
    return;
  }
  if (reason === "open") {
    void emit("dictation-state", "preparing");
  }
  void emit("dictation-loading", { engine: "Parakeet", reason } satisfies EngineLoading);
  if (holdFor > 0) {
    // The open's `idle`, and a second later -- drawn out, so the overlay
    // can be seen to keep the loading line through it -- the press's
    // `listening`.
    const listening = reason === "open" ? 1000 : 0;
    window.setTimeout(() => {
      if (reason === "open") {
        void emit("dictation-state", "idle");
      }
      window.setTimeout(() => void emit("dictation-state", "listening"), listening);
    }, holdFor);
  }
}, 300);
