// SPDX-License-Identifier: MIT
//! The meeting pill: a small pill on the right edge of the screen while a
//! live meeting records, which a click opens into a panel with the live
//! transcript, My notes and Finish.
//!
//! A delivery detail of this app, with no meeting logic of its own. It is
//! shown on a live meeting's first `live-meeting-progress` and hidden on its
//! `live-meeting-ended`, heard here in Rust so it works with the main window
//! closed; the page (`src/pill.tsx`) draws the same events the Meetings page
//! does, and the committed lines the live job sends it alone while the
//! panel is open (`live-meeting-lines`), and its Finish calls the Meetings page's own
//! `meeting_live_stop`. My notes are kept by the live job's state in
//! `files.rs` (`meeting_live_set_notes`), not here, so they end with the
//! meeting however it ends.
//!
//! Where it goes is `pill_place`'s, as plain arithmetic. This module holds
//! the one pill's state, turns a monitor into the rectangles `pill_place`
//! takes, keeps a dragged height per screen in History's settings, and
//! shows, moves and hides the window: on macOS a non-activating panel that
//! may become key while open (`native_panel`), so typing in it leaves
//! Macalla and its main window where they are; on Windows a window that
//! takes no activation while collapsed, which takes focus itself when
//! opened and gives the foreground back as it collapses (`pill_focus`).
//!
//! Everything here runs on the main thread: the commands are synchronous,
//! which Tauri runs there, and the event listeners post their work there.
//! A live meeting's thread, which emits the events, never waits on it.

use crate::files::Meetings;
use crate::history::HistoryHandle;
use crate::pill_place::{self, Change, Rect, Shown, Size, COLLAPSED, OPEN};
use serde::Serialize;
use std::sync::Mutex;
use tauri::{AppHandle, Emitter, Listener, Manager, Monitor, State, Wry};

/// The pill window's label in `tauri.conf.json` and its capability.
pub(crate) const LABEL: &str = "pill";

/// The pill's state, managed by the app.
#[derive(Default)]
pub(crate) struct Pill(Mutex<Inner>);

impl Pill {
    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.0.lock().unwrap_or_else(|p| p.into_inner())
    }
}

/// The screen the pill is on, as `pill_place` takes it.
#[derive(Debug, Clone, PartialEq)]
struct Screen {
    /// Its key for a remembered top (`pill_place::screen_key`).
    key: String,
    /// Its work area.
    area: Rect,
    /// The dictation overlay's rectangle, which the pill keeps clear of.
    clear: Option<Rect>,
}

/// What the pill knows between events.
#[derive(Debug, Default)]
struct Inner {
    /// Which live meeting it is shown for.
    shown: Shown,
    /// The screen it is on, from the moment it is shown.
    screen: Option<Screen>,
    /// The top it was dragged to on that screen, or `None` for the default.
    top: Option<f64>,
    /// Whether the panel is open.
    open: bool,
    /// The top a drag began at, while one runs.
    drag_from: Option<f64>,
    /// The window to give the foreground back to when the panel collapses.
    #[cfg(target_os = "windows")]
    focus: crate::pill_focus::FocusReturn,
}

/// A top to remember: under which settings key, and the top.
type Remember = (String, f64);

impl Inner {
    /// The pill's size, collapsed or open.
    fn size(&self) -> Size {
        if self.open {
            OPEN
        } else {
            COLLAPSED
        }
    }

    /// Where the pill goes now, once it has a screen.
    fn frame(&self) -> Option<Rect> {
        let screen = self.screen.as_ref()?;
        Some(pill_place::frame(
            screen.area,
            self.size(),
            screen.clear,
            self.top,
        ))
    }

    /// Shown on `screen` for a new meeting, collapsed, at `remembered`.
    fn show_on(&mut self, screen: Screen, remembered: Option<f64>) {
        self.screen = Some(screen);
        self.top = remembered;
        self.open = false;
        self.drag_from = None;
    }

    /// Open or collapse the panel, keeping the top. Returns the new frame.
    fn set_open(&mut self, open: bool) -> Option<Rect> {
        self.open = open;
        self.drag_from = None;
        self.frame()
    }

    /// A vertical drag of the collapsed pill, `dy` points from where it
    /// began; `done` on the pointer's release. Returns the new frame and, on
    /// release, the top to remember. Nothing while the panel is open, which
    /// is not dragged.
    fn drag(&mut self, dy: f64, done: bool) -> Option<(Rect, Option<Remember>)> {
        if self.open {
            return None;
        }
        let start = self.frame()?;
        let screen = self.screen.as_ref()?;
        let from = *self.drag_from.get_or_insert(start.y - screen.area.y);
        let top = pill_place::dragged_top(screen.area, COLLAPSED, screen.clear, from, dy);
        let remember = done.then(|| (pill_place::setting_key(&screen.key), top));
        self.top = Some(top);
        if done {
            self.drag_from = None;
        }
        Some((self.frame()?, remember))
    }

    /// Hidden at the meeting's end: collapsed, with no drag running.
    fn hidden(&mut self) {
        self.open = false;
        self.drag_from = None;
    }
}

/// The pill's words, from `pill_words`: reused from the Meetings page where
/// it has them, and the pill's own otherwise. The page writes none.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PillWordsView {
    pub you: String,
    pub others: String,
    /// The open panel's accessible name.
    pub recording: &'static str,
    pub finish: &'static str,
    /// The My notes field's label.
    pub notes: &'static str,
    pub notes_placeholder: &'static str,
    /// The collapsed pill's accessible name and tooltip.
    pub show_transcript: &'static str,
    /// The open panel's close button's.
    pub hide_transcript: &'static str,
}

/// The pill's words.
#[tauri::command]
pub fn pill_words() -> PillWordsView {
    use crate::meetings_words as w;
    use macalla_session::live_meeting::{OTHERS, YOU};
    PillWordsView {
        you: crate::meeting_words::speaker(YOU),
        others: crate::meeting_words::speaker(OTHERS),
        recording: w::RECORDING,
        finish: w::FINISH,
        notes: w::NOTES_FIELD,
        notes_placeholder: w::PILL_NOTES_PLACEHOLDER,
        show_transcript: w::PILL_SHOW_TRANSCRIPT,
        hide_transcript: w::PILL_HIDE_TRANSCRIPT,
    }
}

/// Open the panel, in place, give it the keyboard, and send it every
/// committed line so far; it is sent each change from then on.
#[tauri::command]
pub fn pill_open(app: AppHandle<Wry>, pill: State<'_, Pill>, meetings: State<'_, Meetings>) {
    let frame = pill.lock().set_open(true);
    if let Some(frame) = frame {
        present(&app, frame, true);
    }
    crate::files::pill_opened(&app, &meetings);
}

/// Collapse the panel back into the pill, which is sent no lines until it
/// opens again.
#[tauri::command]
pub fn pill_collapse(app: AppHandle<Wry>, pill: State<'_, Pill>, meetings: State<'_, Meetings>) {
    crate::files::pill_collapsed(&meetings);
    let frame = pill.lock().set_open(false);
    if let Some(frame) = frame {
        present(&app, frame, false);
    }
}

/// Move the collapsed pill up or down its edge, `dy` points from where the
/// drag began, and on release (`done`) remember where it ended on this
/// screen.
#[tauri::command]
pub fn pill_drag(
    app: AppHandle<Wry>,
    pill: State<'_, Pill>,
    history: State<'_, HistoryHandle>,
    dy: f64,
    done: bool,
) {
    let moved = pill.lock().drag(dy, done);
    let Some((frame, remember)) = moved else {
        return;
    };
    present(&app, frame, false);
    if let Some((key, top)) = remember {
        if let Err(e) = history.set_pill_top(&key, top) {
            tracing::info!("could not remember the pill's height: {e:?}");
        }
    }
}

/// The job a `live-meeting-progress` payload is for.
fn progress_job(payload: &str) -> Option<u64> {
    serde_json::from_str::<serde_json::Value>(payload)
        .ok()?
        .get("job")?
        .as_u64()
}

/// The job a `live-meeting-ended` payload names.
fn ended_job(payload: &str) -> Option<u64> {
    serde_json::from_str(payload).ok()
}

/// Show the pill while a live meeting records and hide it when the meeting
/// ends, however it ended. Call once at setup.
pub(crate) fn follow_live_meetings(app: &AppHandle<Wry>) {
    let on_progress = app.clone();
    app.listen_any("live-meeting-progress", move |event| {
        if let Some(job) = progress_job(event.payload()) {
            on_main_thread(&on_progress, move |app| {
                let change = app.state::<Pill>().lock().shown.on_progress(job);
                if change == Change::Show {
                    show(app);
                }
            });
        }
    });
    let on_ended = app.clone();
    app.listen_any("live-meeting-ended", move |event| {
        if let Some(job) = ended_job(event.payload()) {
            on_main_thread(&on_ended, move |app| {
                let change = app.state::<Pill>().lock().shown.on_ended(job);
                if change == Change::Hide {
                    hide(app);
                }
            });
        }
    });
}

/// Run `f` on the main thread, without waiting for it.
fn on_main_thread(app: &AppHandle<Wry>, f: impl FnOnce(&AppHandle<Wry>) + Send + 'static) {
    let target = app.clone();
    if let Err(e) = app.run_on_main_thread(move || f(&target)) {
        tracing::info!("could not update the meeting pill: {e}");
    }
}

/// A logical rectangle from a monitor's physical one.
fn logical(position: (f64, f64), size: (f64, f64), scale: f64) -> Rect {
    Rect {
        x: position.0 / scale,
        y: position.1 / scale,
        width: size.0 / scale,
        height: size.1 / scale,
    }
}

/// The screen the main window is on, or the primary one, as `pill_place`
/// takes it.
fn current_screen(app: &AppHandle<Wry>) -> Option<Screen> {
    let main = app.get_webview_window("main");
    let monitor = main
        .as_ref()
        .and_then(|w| w.current_monitor().ok().flatten())
        .or_else(|| app.primary_monitor().ok().flatten())?;
    let primary = app.primary_monitor().ok().flatten();
    Some(screen_of(&monitor, primary.as_ref()))
}

/// `monitor` as `pill_place` takes it, with the dictation overlay where it
/// shows: bottom-centre on the `primary` monitor.
fn screen_of(monitor: &Monitor, primary: Option<&Monitor>) -> Screen {
    let scale = monitor.scale_factor();
    let work = monitor.work_area();
    let area = logical(
        (f64::from(work.position.x), f64::from(work.position.y)),
        (f64::from(work.size.width), f64::from(work.size.height)),
        scale,
    );
    let whole = logical(
        (
            f64::from(monitor.position().x),
            f64::from(monitor.position().y),
        ),
        (
            f64::from(monitor.size().width),
            f64::from(monitor.size().height),
        ),
        scale,
    );
    let clear = primary.map(|primary| {
        let scale = primary.scale_factor();
        let screen = logical(
            (
                f64::from(primary.position().x),
                f64::from(primary.position().y),
            ),
            (
                f64::from(primary.size().width),
                f64::from(primary.size().height),
            ),
            scale,
        );
        pill_place::overlay_rect(
            screen,
            Size {
                width: crate::dictation::OVERLAY_WIDTH,
                height: crate::dictation::OVERLAY_HEIGHT,
            },
            crate::dictation::OVERLAY_BOTTOM_MARGIN,
        )
    });
    Screen {
        key: pill_place::screen_key(
            monitor.name().map(String::as_str),
            Size {
                width: whole.width,
                height: whole.height,
            },
        ),
        area,
        clear,
    }
}

/// Show the pill, collapsed, for a meeting that has just started, on the
/// screen the main window is on and at the height remembered there.
fn show(app: &AppHandle<Wry>) {
    let Some(screen) = current_screen(app) else {
        tracing::info!("no screen to show the meeting pill on");
        return;
    };
    let remembered = app
        .state::<HistoryHandle>()
        .pill_top(&pill_place::setting_key(&screen.key));
    let frame = {
        let pill = app.state::<Pill>();
        let mut inner = pill.lock();
        inner.show_on(screen, remembered);
        inner.frame()
    };
    if let Some(frame) = frame {
        present(app, frame, false);
    }
}

/// Put the pill at `frame` and show it, open or collapsed, and tell the page.
fn present(app: &AppHandle<Wry>, frame: Rect, open: bool) {
    let _ = app.emit_to(LABEL, "pill-open", open);
    #[cfg(target_os = "macos")]
    if mac::present(frame, open) {
        return;
    }
    let Some(window) = app.get_webview_window(LABEL) else {
        return;
    };
    let _ = window.set_size(tauri::LogicalSize::new(frame.width, frame.height));
    let _ = window.set_position(tauri::LogicalPosition::new(frame.x, frame.y));
    // Without the panel: shown without being made key, and given focus only
    // when opened, which activates Macalla (`native_panel`'s fallback).
    #[cfg(target_os = "macos")]
    mac::show_window(&window, open);
    #[cfg(target_os = "windows")]
    on_windows::present(app, &window, open);
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        let _ = window.show();
        if open {
            let _ = window.set_focus();
        }
    }
}

/// Hide the pill at the meeting's end.
fn hide(app: &AppHandle<Wry>) {
    app.state::<Pill>().lock().hidden();
    let _ = app.emit_to(LABEL, "pill-open", false);
    #[cfg(target_os = "macos")]
    if mac::hide() {
        return;
    }
    let Some(window) = app.get_webview_window(LABEL) else {
        return;
    };
    #[cfg(target_os = "windows")]
    on_windows::hide(app, &window);
    #[cfg(not(target_os = "windows"))]
    let _ = window.hide();
}

/// The pill's window on Windows: shown and clicked without taking focus
/// while collapsed, and given the keyboard while open, then handing the
/// foreground back as it collapses or hides. What to do, and in what order,
/// is `pill_focus`'s; these make the calls, through `overlay_windows`.
#[cfg(target_os = "windows")]
mod on_windows {
    use super::Pill;
    use crate::overlay_windows as win;
    use crate::pill_focus::{self, Handle, Step};
    use tauri::{AppHandle, Manager, WebviewWindow, Wry};

    /// Show the pill open, with the keyboard, or collapsed, without it.
    pub(super) fn present(app: &AppHandle<Wry>, window: &WebviewWindow<Wry>, open: bool) {
        let Some(pill) = win::handle(window) else {
            return;
        };
        let steps = if open {
            pill_focus::opening()
        } else {
            pill_focus::collapsing()
        };
        run(app, window, pill, steps);
    }

    /// Hide the pill, giving the foreground back if the open panel had it,
    /// and leave it taking no activation for the next meeting's show.
    pub(super) fn hide(app: &AppHandle<Wry>, window: &WebviewWindow<Wry>) {
        match win::handle(window) {
            Some(pill) => run(app, window, pill, pill_focus::hiding()),
            None => win::hide(window),
        }
    }

    /// Make each of `steps`' calls on the pill's window, in order.
    fn run(app: &AppHandle<Wry>, window: &WebviewWindow<Wry>, pill: Handle, steps: &[Step]) {
        for step in steps {
            match step {
                Step::Remember => {
                    // Read before the lock is taken: it asks Windows.
                    let foreground = win::foreground();
                    app.state::<Pill>().lock().focus.opened(foreground, pill);
                }
                Step::AllowActivation => win::set_no_activate(pill, false),
                Step::ForegroundPill => {
                    // Refused if Windows thinks another app has the input
                    // now. Then the panel opens without the keyboard until
                    // it is clicked again; nothing is retried or forced.
                    if !win::bring_forward(pill) {
                        tracing::debug!("the meeting pill could not take the foreground");
                    }
                }
                Step::GiveBack => give_back(app, pill),
                Step::TakeNoActivation => win::set_no_activate(pill, true),
                Step::Show => win::show(window),
                Step::Hide => win::hide(window),
            }
        }
    }

    /// The foreground back to the window that had it when the panel
    /// opened, while the pill still has it to give.
    fn give_back(app: &AppHandle<Wry>, pill: Handle) {
        // Read before the lock is taken: it asks Windows.
        let foreground = win::foreground();
        let back = app
            .state::<Pill>()
            .lock()
            .focus
            .collapsed(foreground, pill, win::exists);
        if let Some(back) = back {
            if !win::bring_forward(back) {
                tracing::debug!("the meeting pill could not give the foreground back");
            }
        }
    }
}

/// The pill's panel on macOS: placed in AppKit's coordinates, with rounded
/// corners, made key only while open.
#[cfg(target_os = "macos")]
pub(crate) mod mac {
    use super::Rect;
    use crate::native_panel::{self, Kind};
    use crate::pill_place;
    use objc2::msg_send;
    use objc2::rc::Retained;
    use objc2::runtime::AnyObject;
    use objc2_app_kit::{NSColor, NSPanel, NSScreen};
    use tauri::{WebviewWindow, Wry};

    /// The collapsed pill's corner radius: half its height.
    const PILL_RADIUS: f64 = 14.0;
    /// The open panel's.
    const PANEL_RADIUS: f64 = 12.0;

    /// Move the pill's web view into its panel, and let the panel's corners
    /// show what is behind it. Call once, at setup, on the main thread.
    pub(crate) fn install(window: &WebviewWindow<Wry>) {
        native_panel::install(Kind::Pill, window);
        native_panel::now(Kind::Pill, |panel, _| {
            panel.setOpaque(false);
            panel.setBackgroundColor(Some(&NSColor::clearColor()));
        });
    }

    /// Round the panel's content, so the window is the pill's shape.
    fn round(panel: &NSPanel, radius: f64) {
        let Some(view) = panel.contentView() else {
            return;
        };
        view.setWantsLayer(true);
        // SAFETY: NSView.h declares `layer` as a `CALayer *` property, and
        // CALayer.h declares `cornerRadius` (a CGFloat, an f64 here) and
        // `masksToBounds` (a BOOL); a layer-backed view has a layer.
        unsafe {
            let layer: Option<Retained<AnyObject>> = msg_send![&*view, layer];
            if let Some(layer) = layer {
                let _: () = msg_send![&*layer, setCornerRadius: radius];
                let _: () = msg_send![&*layer, setMasksToBounds: true];
            }
        }
        panel.invalidateShadow();
    }

    /// Place the panel at `frame` and show it; when `open`, make it key so
    /// My notes takes typing, without activating Macalla. Says whether there
    /// was a panel to show.
    pub(crate) fn present(frame: Rect, open: bool) -> bool {
        native_panel::now(Kind::Pill, |panel, mtm| {
            let Some(primary) = NSScreen::screens(mtm).firstObject() else {
                return;
            };
            let (x, y) = pill_place::appkit_origin(primary.frame().size.height, frame);
            native_panel::set_pill_open(open);
            // Collapsing gives the keyboard back to the app in front: a
            // panel that may no longer become key is taken off screen and
            // put back.
            if !open && panel.isKeyWindow() {
                panel.orderOut(None);
            }
            let mut rect = panel.frame();
            rect.origin.x = x;
            rect.origin.y = y;
            rect.size.width = frame.width;
            rect.size.height = frame.height;
            panel.setFrame_display(rect, true);
            round(panel, if open { PANEL_RADIUS } else { PILL_RADIUS });
            panel.orderFrontRegardless();
            if open {
                panel.makeKeyWindow();
            }
        })
    }

    /// Hide the panel. Says whether there was one.
    pub(crate) fn hide() -> bool {
        native_panel::now(Kind::Pill, |panel, _| {
            native_panel::set_pill_open(false);
            panel.orderOut(None);
        })
    }

    /// Tauri's own window, when the panel could not be made: shown without
    /// being made key, and focused when open.
    pub(crate) fn show_window(window: &WebviewWindow<Wry>, open: bool) {
        if open {
            let _ = window.show();
            let _ = window.set_focus();
            return;
        }
        if let Some(mtm) = objc2::MainThreadMarker::new() {
            if let Some(ns) = native_panel::ns_window(window, mtm) {
                ns.orderFrontRegardless();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const AREA: Rect = Rect {
        x: 0.0,
        y: 25.0,
        width: 1440.0,
        height: 875.0,
    };

    fn screen() -> Screen {
        Screen {
            key: "Monitor #41@1440x900".into(),
            area: AREA,
            clear: None,
        }
    }

    fn shown(remembered: Option<f64>) -> Inner {
        let mut inner = Inner::default();
        inner.show_on(screen(), remembered);
        inner
    }

    #[test]
    fn a_shown_pill_is_collapsed_at_the_remembered_top_or_the_default() {
        assert_eq!(
            shown(None).frame(),
            Some(pill_place::frame(AREA, COLLAPSED, None, None))
        );
        let at = shown(Some(200.0)).frame().expect("a frame");
        assert_eq!((at.y, at.width, at.height), (225.0, 100.0, 28.0));
        assert_eq!(Inner::default().frame(), None, "no screen yet");
    }

    #[test]
    fn opening_and_collapsing_keep_the_top_and_the_right_edge() {
        let mut inner = shown(Some(200.0));
        let collapsed = inner.frame().expect("a frame");
        let open = inner.set_open(true).expect("a frame");
        assert_eq!(
            (open.y, open.x + open.width),
            (collapsed.y, collapsed.x + collapsed.width)
        );
        assert_eq!((open.width, open.height), (360.0, 440.0));
        assert_eq!(inner.set_open(false), Some(collapsed));
    }

    #[test]
    fn a_drag_moves_from_where_it_began_and_is_remembered_on_release() {
        let mut inner = shown(Some(200.0));
        let (moved, remember) = inner.drag(10.0, false).expect("a move");
        assert_eq!((moved.y, remember), (235.0, None));
        // `dy` is from where the drag began, not from the last move.
        let (moved, remember) = inner.drag(30.0, true).expect("a move");
        assert_eq!(moved.y, 255.0);
        assert_eq!(
            remember,
            Some(("pill_top:Monitor #41@1440x900".into(), 230.0))
        );
        // The next drag begins where that one ended.
        let (moved, _) = inner.drag(-30.0, false).expect("a move");
        assert_eq!(moved.y, 225.0);
    }

    #[test]
    fn a_drag_from_the_default_starts_at_the_default_and_stays_on_screen() {
        let mut inner = shown(None);
        let (moved, remember) = inner.drag(5000.0, true).expect("a move");
        assert_eq!(moved.y, 25.0 + 875.0 - 28.0);
        assert_eq!(remember.map(|(_, top)| top), Some(847.0));
    }

    #[test]
    fn the_open_panel_is_not_dragged() {
        let mut inner = shown(Some(200.0));
        inner.set_open(true);
        assert_eq!(inner.drag(40.0, true), None);
        assert_eq!(inner.set_open(false).map(|f| f.y), Some(225.0));
    }

    #[test]
    fn a_new_meeting_shows_the_pill_collapsed_even_if_it_was_left_open() {
        let mut inner = shown(Some(200.0));
        inner.set_open(true);
        inner.hidden();
        assert!(!inner.open);
        inner.show_on(screen(), Some(300.0));
        let frame = inner.frame().expect("a frame");
        assert_eq!((frame.y, frame.height), (325.0, 28.0));
    }

    #[test]
    fn the_events_name_their_job() {
        assert_eq!(
            progress_job(r#"{"job":7,"heard_ms":1000,"heard":"1 second","you":"x"}"#),
            Some(7)
        );
        assert_eq!(progress_job("7"), None);
        assert_eq!(progress_job("not json"), None);
        assert_eq!(ended_job("7"), Some(7));
        assert_eq!(ended_job(r#"{"job":7}"#), None);
    }

    #[test]
    fn the_pill_reuses_the_meetings_words_and_adds_only_its_own() {
        let words = pill_words();
        assert_eq!(words.you, "You");
        assert_eq!(words.others, "Others");
        assert_eq!(words.finish, crate::meetings_words::FINISH);
        assert_eq!(words.notes, crate::meetings_words::NOTES_FIELD);
        assert_eq!(
            words.notes_placeholder,
            "Write anything you want to keep from this call."
        );
        assert_eq!(words.show_transcript, "Show the live transcript");
        assert_eq!(words.hide_transcript, "Hide the live transcript");
        // The page's words, and only those: `PillWords` in commands.ts
        // mirrors these keys.
        let value = serde_json::to_value(&words).expect("the words as JSON");
        let mut keys: Vec<&str> = value
            .as_object()
            .expect("an object")
            .keys()
            .map(String::as_str)
            .collect();
        keys.sort_unstable();
        assert_eq!(
            keys,
            [
                "finish",
                "hide_transcript",
                "notes",
                "notes_placeholder",
                "others",
                "recording",
                "show_transcript",
                "you"
            ]
        );
    }
}
