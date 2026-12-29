# Browser preview (dev only)

A way to work on the settings UI in an ordinary browser, without the Tauri
app running. **Dev only -- never present in a release build**, see "Leak
guard" below.

## Run it

```sh
cd apps/desktop && npx vite
```

Then open <http://localhost:1420/?preview> (the port is fixed by
`vite.config.ts`'s `server.port`, not Vite's usual 5173). The main settings
page, the Models page, the History page, the Dictionary page and the Files
page render with realistic fake data.

The overlay has one too, at <http://localhost:1420/overlay.html?preview>:
`overlayPreview.ts` plays the events of a dictation waiting on a model
loading, `&loading=open` (the default) or `&loading=reload`, then, after
`&for=` milliseconds (3000 by default; `0` stays put), the events that
start it listening. `&scenario=enhancement-missed` instead plays a dictation
pasted without Enhancement because the provider refused it, with the
refusal's notice; `&refused=` `key` (the default), `account` or `credit`
picks the reason sentence, `credit` being the longest. Size the browser to
the overlay's 360 by 96 to see it as it is drawn.

The meeting pill has one at <http://localhost:1420/pill.html?preview>:
`pillPreview.ts` draws the pill's own components (`pillView.tsx`) with fixed
data, and copies of the Rust catalogue's words for it. `&state=` is
`collapsed` (the default), `open` (the panel, 360 by 440, with a long call),
`few` (the panel with two lines, which start right under the header),
`dropped` (the panel with the speaker-labels notice) or `desk` (a fake 1440
by 900 screen at half size with the pill on the right edge and a static
lookalike of the dictation overlay at bottom-centre; `&pill=open` opens the
pill there). A click on the pill opens it; Esc or the × collapses it. My
notes takes typing and keeps it in the page. The clock and the partial line move each second;
`&hold` stops them.

Without `?preview`, or outside a dev server (`import.meta.env.DEV` false),
the app behaves exactly as it does today: the first Tauri call throws
"Cannot read properties of undefined (reading 'invoke')".

## What is mocked

`mockTauri.ts` intercepts IPC with `@tauri-apps/api/mocks`' `mockIPC`
(`shouldMockEvents: true`, so `listen()` calls resolve instead of hitting the
"not in preview" path) and `mockWindows("main")` (`App.tsx` calls
`getCurrentWebview()` for the Files page's file drops).

Covered: every command the main settings page, the Models page, the History
page, the Dictionary page and the Files page call when they load --
`shortcut`, `setup_steps`, `dictionary_info`, `history_retention`,
`input_device`, `microphones`, `models_overview`, `models_list`,
`models_dir`, `history_list`, `dictionary_terms`, `meeting_current`,
`meeting_destinations`, `meeting_running_summary`, `meeting_live_words`,
`meeting_running_live`, `meeting_batch`, and the translation card's
`meeting_translation_options`, `meeting_translation_check`,
`meeting_translation` and `meeting_running_translation`.

The Meetings page has its own: `library_words`, `library_list`,
`library_meeting`, `library_rename`, `library_set_notes`, `library_delete`
and `library_copy`, over a few invented meetings across days that live in
memory for the session. The sidebar's Start meeting button runs a fake live
meeting (`meeting_live_start`, with progress each second); Finish keeps it
in the library and opens it, Discard drops it. The meeting named "Team Sync"
is the Files page's meeting, kept without a summary, so Summarise on its
page can be tried.

The translation card's state comes from the URL: `?preview&translation=`
`available` (the default), `not-installed`, `unsupported`, `unavailable` or
`done`, as `mockTauri.ts` describes.

The onboarding checklist's platform and state come from the URL too:
`?preview&os=` `macos` (the default), `windows` or `linux`, and `&setup=`
`done` (the default) or `pending`, as `mockTauri.ts` describes. With
`&engine=loading` the speech engine is still opening when the Files page first
asks and opens two seconds later, followed by `dictation-state: idle`, so the Files
page's engine line can be watched catching up.
The checklist's two model steps (with `&setup=pending`, so the checklist
shows) take `&speech=` `start` (the default: Apple Speech proposed) or
`downloading` (another model chosen and on its way), and `&meetings=`
`start` (the default), `downloading`, `live`, `slow`, `failed` or
`skipped`, as `mockTauri.ts` describes. `model_download`, `model_cancel`,
`engine_choose_when_ready`, `separation_offer` and `separation_skip` answer
and keep nothing:
the URL sets the state.
With `&meeting=early-summary` the Files page opens while a summary runs: the
summary's `meeting-summary` event arrives at 300 ms, before the page's first
`meeting_current` reply at 1.2 s, which is the meeting without its summary.
The summary should stay on the page.

Not covered: anything reachable only from a click on one of those pages --
adding, editing, deleting or importing/exporting a dictionary term; copying,
deleting or resending a history item; choosing or opening a file, summarising
it, starting or ending a live meeting, or stopping any job. Those reject with an `Error` whose message starts
`not in preview: <command>`, so a card visibly says so instead of silently
doing nothing.

## Fixture data

`fixtures.ts` holds the fake data, each export typed with `satisfies
<Interface>` against `../commands.ts`, so a payload shape change fails `tsc`
here too. Nothing in it is real: paths use the shape
`~/Library/Application Support/dev.macalla.desktop/...`, written with `~` so
no fixture looks like a real home directory, no key is
a real key (only a `saved: true` flag), and model names/sizes are shaped
like `crates/macalla-engines/src/models.rs`'s real catalogue without copying
its licence text.

**Adding a fixture:** add a `case` to `mockTauri.ts`'s `mockIPC` switch and
an export in `fixtures.ts`, typed with `satisfies` against the matching
interface in `commands.ts`. That way a change to the real payload's shape
breaks the build here rather than silently drifting.

## Leak guard

Nothing above may reach a release build. Two things enforce that:

1. The `if (import.meta.env.DEV && ...)` guard in `main.tsx`, and the same
   one in `overlay.tsx` and `pill.tsx` -- Vite strips a `false` `import.meta.env.DEV`
   branch (and therefore these modules) out of a production build entirely.
2. `scripts/check-no-preview.mjs`, run in CI (`ci.yml`'s `desktop ui` job)
   right after `npm run build`: it fails if the built `dist` contains
   `mockTauri.ts`'s marker string, or if any built file's name contains
   "preview". Run it yourself with `npm run check:no-preview`.
