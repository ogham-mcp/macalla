// SPDX-License-Identifier: MIT
//! The app's setup, in two steps whose order is the point: every managed
//! state first, then the windows.
//!
//! The windows in `tauri.conf.json` are `create: false`. Tauri would
//! otherwise build them before setup runs, and a page that mounts at once
//! (the Meetings page asks whether a live meeting runs) would call a command
//! whose state is not managed yet, which fails with "state not managed". The
//! state's setup is slow on Windows, so the failure was seen there. Building
//! the windows last means no page can run before every command can answer.

use tauri::{App, Manager, Wry};

type Setup = Result<(), Box<dyn std::error::Error>>;

/// Setup for the Tauri builder: state, then windows, then what needs them.
pub fn setup(app: &mut App<Wry>) -> Setup {
    let chosen_engine = manage_state(app)?;
    build_windows(app)?;
    after_windows(app, chosen_engine.as_deref());
    Ok(())
}

/// Manage every state a command reads, start the dictation thread and build
/// the tray. Nothing here may look up a window: none exists yet. Returns the
/// engine the checklist asks about.
fn manage_state(app: &mut App<Wry>) -> Result<Option<String>, Box<dyn std::error::Error>> {
    use crate::{dictation, files, history, library, models, pill, tray};
    // History first, because the dictation thread records into it;
    // then the session and the shortcut, on their own threads. The
    // tray and the commands reach both through managed state.
    let history = history::HistoryHandle::open(app.handle());
    app.manage(history.clone());
    // Before anything can load a model: the engines fix their compute
    // backends at the first load, and on the graphics card this start is
    // counted and the fence keeper installed before then, so a driver crash
    // there is caught at the next start (`gpu.rs`).
    let launched = crate::gpu::at_launch(&history);
    macalla_engines::set_gpu_allowed(launched.allow);
    // The engines fence every model's first run on the card through it.
    if let Some(fences) = &launched.fences {
        macalla_engines::set_card_trial(fences.clone());
    }
    let on_card = launched.fences.is_some();
    if launched.start_clean_timer {
        crate::gpu::forget_unclean_soon(history.clone());
    }
    app.manage(crate::gpu::QuitFences(launched.fences));
    app.manage(models::Downloads::default());
    let meetings = files::Meetings::default();
    // The meetings library, before anything can make a meeting.
    let library = library::Library::open(app.handle());
    meetings.use_library(library.clone());
    crate::meeting_copy::start(history.clone(), library.clone());
    app.manage(library.clone());
    library::start_trash_purge(library, meetings.clone());
    // A live meeting the last quit held is offered back on the
    // Files page, until the person copies, saves or clears it.
    if let Ok(dir) = app.path().app_data_dir() {
        meetings.offer_held(&dir);
        // A live meeting's sound is kept here while it runs, so a crash
        // keeps what was said; one a crash left is kept below, once the
        // dictation thread can lend an engine to hear it.
        meetings.use_recordings(dir.join(files::RECORDINGS_FOLDER));
        // Whether the person keeps that sound after its pass, before
        // anything decides what becomes of it.
        meetings.set_keep_recordings(history.meeting_keep_audio());
        // Sound waiting for its pass goes on its date even if the app is
        // never closed.
        files::start_pass_expiry(meetings.clone());
    }
    app.manage(meetings);
    app.manage(files::ChosenFiles::default());
    // The translator for the Files page. Apple's is on-device: Apple
    // documents that every TranslationSession translation runs on
    // the device, and a whole meeting translated the same with the
    // network unplugged, so it needs no "leaves this Mac" label
    // (nothing leaves the machine unless turned on). A backend that sends text anywhere would.
    // Without the `translate-apple` feature, off macOS, or on an
    // older SDK, it reports itself unavailable and the page says so
    // (rule 4: the app is complete without it).
    app.manage(files::translation::Translation(std::sync::Arc::new(
        macalla_translators::apple::AppleTranslation::new(),
    )));
    app.manage(pill::Pill::default());
    // An engine left waiting on a model already here (the app quit
    // before its download's choice, or the CLI installed it) is
    // chosen before dictation opens one.
    models::choose_waiting_if_ready(&history, &models::engine_ready);
    // Read before the history moves into the dictation thread: the
    // checklist asks about the engine dictation will open.
    let chosen_engine = history.engine_choice();
    app.manage(dictation::start(
        app.handle().clone(),
        history.clone(),
        on_card,
    ));
    // The chosen cleanup models whose refusals are not known or are out of
    // date are asked once now, on a thread of their own, rather than at the
    // first dictation.
    dictation::warm_cleanup(history.clone());
    // After the last quit's held meeting, and with no window yet, so no live
    // meeting is running: any a crash left is heard again and kept.
    files::recover_at_launch(app.handle());
    // Once per build, on a thread of its own, after dictation's first open:
    // the speaker separator's first use after an update compiles its shaders
    // for seconds, paid then rather than in the first meeting's speed check.
    models::warm_separator_after_update(
        history,
        app.state::<models::Downloads>().inner().clone(),
        app.state::<dictation::Dictator>().inner().clone(),
        app.state::<files::Meetings>().inner().clone(),
    );
    tray::build(app.handle())?;
    // The menu bar while a window is in front: Tauri's default with
    // About and Help changed (`app_menu`).
    #[cfg(target_os = "macos")]
    {
        app.set_menu(crate::app_menu::build(app.handle())?)?;
        app.on_menu_event(crate::app_menu::on_menu_event);
    }
    Ok(chosen_engine)
}

/// Build the windows from the config, in its order, with exactly its
/// properties. Called after the last state is managed.
fn build_windows(app: &App<Wry>) -> tauri::Result<()> {
    for config in &app.config().app.windows {
        tauri::WebviewWindowBuilder::from_config(app.handle(), config)?.build()?;
    }
    Ok(())
}

/// What needs the windows to exist: the overlay and the pill move into their
/// panels on macOS, the pill follows live meetings, the checklist comes
/// forward when setup is not done, and the main window hides on close and
/// records its drops.
fn after_windows(app: &App<Wry>, chosen_engine: Option<&str>) {
    use crate::{commands, files, pill};
    // The overlay's web view moves into a non-activating panel on
    // macOS (`overlay_panel`). The shortcut is armed below, after both
    // installs, so no dictation can show the overlay window before it is in
    // its panel.
    #[cfg(target_os = "macos")]
    if let Some(overlay) = app.get_webview_window("overlay") {
        crate::overlay_panel::install(&overlay);
    }
    // The meeting pill's web view goes into a panel of its own the
    // same way, and the pill follows live meetings from here, so it
    // shows with the main window closed (`pill`).
    #[cfg(target_os = "macos")]
    if let Some(window) = app.get_webview_window(pill::LABEL) {
        pill::mac::install(&window);
    }
    pill::follow_live_meetings(app.handle());
    // Last of the installs, on every platform: the shortcut's thread waits
    // for this, so no dictation starts before the overlay and the main
    // window exist.
    app.state::<crate::dictation::Dictator>().arm_shortcut();

    // First launch, or a rebuild that lost its grants: the checklist
    // comes to the front until everything on it is done. A tray app
    // with nothing to say stays hidden.
    if commands::setup_is_complete(chosen_engine) {
        tracing::info!("setup complete; staying in the tray");
    } else if let Some(window) = app.get_webview_window("main") {
        tracing::info!("setup incomplete; showing the checklist");
        let _ = window.show();
        let _ = window.set_focus();
    }

    // A tray app: the window starts hidden (tauri.conf.json) and
    // closing it hides it rather than quitting, so "Open Macalla…"
    // and the tray icon stay meaningful.
    // Recorded here, from the window's own native drag-drop event,
    // rather than trusted from the page: only the main window's own
    // drops are recorded, never the overlay's, so `meeting_open_file`
    // and `meeting_batch_start` can trust a path that came from a
    // drop. The page then hears `files-dropped` with exactly the
    // paths recorded, and opens those: never a folder, or a path
    // that was not recorded, and only once they are recorded.
    if let Some(window) = app.get_webview_window("main") {
        let hide_on_close = window.clone();
        let drops_to = app.handle().clone();
        let chosen = app.state::<files::ChosenFiles>().inner().clone();
        window.on_window_event(move |event| match event {
            tauri::WindowEvent::CloseRequested { api, .. } => {
                api.prevent_close();
                if let Err(e) = hide_on_close.hide() {
                    tracing::info!("could not hide the main window: {e}");
                }
            }
            tauri::WindowEvent::DragDrop(tauri::DragDropEvent::Drop { paths, .. }) => {
                let recorded = chosen.record_dropped(paths);
                if !recorded.is_empty() {
                    use tauri::Emitter;
                    let _ = drops_to.emit_to("main", "files-dropped", recorded);
                }
            }
            _ => {}
        });
    }
}

#[cfg(test)]
mod tests {
    /// This file's code, without the tests.
    fn code() -> &'static str {
        let source = include_str!("startup.rs");
        &source[..source.find("#[cfg(test)]").expect("the tests module")]
    }

    #[test]
    fn every_window_in_the_config_is_built_by_setup_not_by_tauri() {
        let config: serde_json::Value =
            serde_json::from_str(include_str!("../tauri.conf.json")).expect("the Tauri config");
        let windows = config["app"]["windows"].as_array().expect("windows");
        assert!(!windows.is_empty());
        for window in windows {
            assert_eq!(
                window["create"], false,
                "{} is created early",
                window["label"]
            );
        }
        assert!(code().contains("WebviewWindowBuilder::from_config"));
    }

    /// Every type a command or the tray reads from `State<'_, T>`. A new one
    /// fails the test below until `manage_state` is checked to manage it and
    /// it is added here.
    const MANAGED: [&str; 8] = [
        "ChosenFiles",
        "Dictator",
        "Downloads",
        "HistoryHandle",
        "Library",
        "Meetings",
        "Pill",
        "Translation",
    ];

    fn rust_files(dir: &std::path::Path, found: &mut Vec<std::path::PathBuf>) {
        for entry in std::fs::read_dir(dir).expect("read the source directory") {
            let path = entry.expect("a directory entry").path();
            if path.is_dir() {
                rust_files(&path, found);
            } else if path.extension().is_some_and(|e| e == "rs") {
                found.push(path);
            }
        }
    }

    #[test]
    fn the_states_the_app_reads_are_the_states_manage_state_manages() {
        let mut files = Vec::new();
        rust_files(
            std::path::Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/src")),
            &mut files,
        );
        let mut read = std::collections::BTreeSet::new();
        for file in files.iter().filter(|f| !f.ends_with("startup.rs")) {
            let text = std::fs::read_to_string(file).expect("a source file");
            for (at, _) in text.match_indices("State<'_,") {
                let name: String = text[at + "State<'_,".len()..]
                    .trim_start()
                    .chars()
                    .take_while(|c| c.is_alphanumeric() || *c == '_' || *c == ':')
                    .collect();
                read.insert(name.rsplit("::").next().unwrap_or_default().to_string());
            }
        }
        let expected: std::collections::BTreeSet<String> =
            MANAGED.iter().map(|t| t.to_string()).collect();
        assert_eq!(
            read, expected,
            "a state type changed: make manage_state manage it, then update MANAGED"
        );
    }

    #[test]
    fn setup_starts_the_trash_purge_once_the_library_is_open() {
        let code = code();
        let open = code
            .find("library::Library::open(")
            .expect("the library opens");
        let purge = code
            .find("library::start_trash_purge(")
            .expect("the purge starts");
        assert!(open < purge);
    }

    #[test]
    fn setup_starts_expiring_meetings_sound_once_recordings_are_in_use() {
        let code = code();
        let used = code
            .find("meetings.use_recordings(")
            .expect("recordings are kept");
        let expiry = code
            .find("files::start_pass_expiry(")
            .expect("their sound is expired while the app runs");
        assert!(used < expiry);
    }

    #[test]
    fn setup_reads_whether_recordings_are_kept_before_their_sound_is_expired_or_heard() {
        let code = code();
        let kept = code
            .find("meetings.set_keep_recordings(history.meeting_keep_audio())")
            .expect("the setting is read");
        let expiry = code.find("files::start_pass_expiry(").unwrap();
        let recovery = code.find("files::recover_at_launch(").unwrap();
        assert!(kept < expiry && kept < recovery);
    }

    #[test]
    fn setup_says_whether_the_graphics_card_is_allowed_before_any_model_can_load() {
        let code = code();
        let said = code
            .find("macalla_engines::set_gpu_allowed(launched.allow)")
            .expect("the setting is read");
        for loads in [
            "models::choose_waiting_if_ready(",
            "app.manage(dictation::start(",
            "dictation::warm_cleanup(",
            "files::recover_at_launch(",
            "models::warm_separator_after_update(",
        ] {
            assert!(said < code.find(loads).expect(loads), "{loads}");
        }
    }

    #[test]
    fn the_fence_keeper_is_installed_before_any_model_can_load() {
        let code = code();
        let installed = code
            .find("macalla_engines::set_card_trial(fences.clone())")
            .expect("installed");
        assert!(installed < code.find("app.manage(dictation::start(").unwrap());
        assert!(installed < code.find("models::choose_waiting_if_ready(").unwrap());
    }

    #[test]
    fn setup_warms_the_separator_once_the_microphone_s_owner_exists() {
        let code = code();
        let started = code
            .find("app.manage(dictation::start(")
            .expect("the dictation thread starts");
        let warmed = code
            .find("models::warm_separator_after_update(")
            .expect("the separator is warmed after an update");
        assert!(started < warmed);
    }

    #[test]
    fn setup_manages_state_before_it_builds_windows() {
        let code = code();
        let setup = &code[code.find("pub fn setup").expect("setup")..];
        assert!(setup.find("manage_state(").unwrap() < setup.find("build_windows(").unwrap());
    }

    #[test]
    fn the_shortcut_is_armed_only_after_the_overlay_and_pill_are_installed() {
        let code = code();
        let after = &code[code.find("fn after_windows").expect("after_windows")..];
        let armed = after.find("arm_shortcut()").expect("arm_shortcut");
        for installed in ["overlay_panel::install(", "pill::mac::install("] {
            assert!(after.find(installed).unwrap() < armed, "{installed}");
        }
    }
}
