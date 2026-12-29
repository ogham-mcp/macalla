// SPDX-License-Identifier: MIT
//! The Tauri shell: tray, settings window, installers.
//!
//! The core is callable without the hotkey or the UI: if a feature only works from the tray, it is in the
//! wrong crate. Nothing here does dictation, engine selection or history --
//! that lives in `macalla-session` and the crates beneath it, and this crate
//! only calls it. This module wires the window and the tray; the commands are
//! in [`commands`] and the trigger in [`dictation`].

mod about_words;
#[cfg(target_os = "macos")]
mod app_menu;
mod cloud_words;
mod command_error;
mod commands;
mod dictation;
mod dictionary;
mod dictionary_words;
mod engine_words;
mod enhancement_words;
mod files;
mod gpu;
mod history;
mod library;
mod links;
mod logging;
mod login;
mod login_words;
mod meeting_copy;
mod meeting_copy_words;
mod meeting_words;
mod meetings_words;
mod microphone_words;
mod models;
#[cfg(target_os = "macos")]
mod native_panel;
mod notes_words;
mod onboarding;
mod onboarding_words;
#[cfg(target_os = "macos")]
mod overlay_panel;
#[cfg(target_os = "windows")]
mod overlay_windows;
mod paste_words;
mod pill;
mod pill_focus;
mod pill_place;
mod quit;
mod say;
mod shortcut;
mod shortcut_words;
mod sidebar;
mod sidebar_words;
mod single;
mod startup;
mod translate_words;
mod tray;
mod tray_words;

use tauri::Manager;

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    logging::init();

    tauri::Builder::default()
        // First, so a second copy exits before it sets anything up.
        .plugin(single::plugin())
        .plugin(tauri_plugin_dialog::init())
        .plugin(login::plugin())
        // Read as text by `command_scopes::registered` below and kept in step
        // with `app_commands.rs`: leave it a plain comma-separated list of
        // paths, with no attributes or comments inside.
        .invoke_handler(tauri::generate_handler![
            commands::transcription_choose,
            commands::setup_steps,
            shortcut::shortcut,
            shortcut::shortcut_view,
            shortcut::shortcut_choose,
            shortcut::shortcut_record,
            shortcut::shortcut_key,
            shortcut::shortcut_focus_lost,
            commands::input_device,
            commands::microphones,
            commands::microphone_choose,
            commands::unload_choice,
            commands::unload_choose,
            commands::clean_transcript,
            commands::clean_transcript_set,
            gpu::gpu_allowed,
            gpu::gpu_allowed_set,
            commands::about,
            commands::licenses,
            commands::dictionary_info,
            commands::dictionary_terms,
            commands::dictionary_add,
            commands::dictionary_update,
            commands::dictionary_remove,
            commands::dictionary_import,
            commands::dictionary_export,
            commands::dictionary_words,
            commands::reveal_path,
            commands::history_list,
            commands::history_copy,
            commands::history_delete,
            commands::history_send_again,
            commands::history_retention,
            commands::history_set_retention,
            commands::open_settings_pane,
            commands::request_permission,
            commands::finish_setup,
            commands::provider_keys,
            commands::provider_key_save,
            commands::provider_key_remove,
            commands::models_overview,
            commands::cleanup_choose,
            commands::server_models,
            commands::notes_model_choose,
            commands::notes_model_copy,
            commands::openrouter_models,
            commands::pool_models,
            models::models_list,
            models::model_download,
            models::model_cancel,
            models::model_remove,
            models::models_dir,
            models::engine_choose_when_ready,
            models::separation_verdict,
            onboarding::onboarding_models,
            onboarding::separation_skip,
            onboarding::separation_offer,
            files::meeting_choose_file,
            files::meeting_open_file,
            files::meeting_summarise,
            files::meeting_cancel,
            files::meeting_current,
            files::meeting_running_summary,
            files::meeting_clear,
            files::meeting_destinations,
            files::meeting_copy,
            files::meeting_save,
            files::meeting_edit_turn,
            files::meeting_correction_offer,
            files::meeting_live_start,
            files::meeting_live_stop,
            files::meeting_live_set_notes,
            files::meeting_running_live,
            files::meeting_running_recovery,
            files::meeting_unrecovered,
            files::meeting_unrecovered_delete,
            files::meeting_pass_failed,
            files::meeting_pass_delete,
            files::meeting_keep_audio,
            files::meeting_keep_audio_set,
            files::meeting_live_words,
            files::meeting_batch_start,
            files::meeting_batch,
            files::meeting_batch_clear,
            files::translation::meeting_translation_options,
            files::translation::meeting_translation_check,
            files::translation::meeting_translate,
            files::translation::meeting_translation,
            files::translation::meeting_running_translation,
            files::translation::meeting_save_translation,
            files::translation::meeting_copy_translation,
            commands::dictation_cancel,
            commands::dictation_finish,
            login::launch_at_login,
            login::launch_at_login_set,
            meeting_copy::markdown_copy,
            meeting_copy::markdown_copy_set,
            meeting_copy::markdown_copy_choose,
            meeting_copy::markdown_copy_use_suggested,
            meeting_copy::markdown_copy_transcript_set,
            meeting_copy::markdown_copy_zone,
            sidebar::sidebar,
            library::library_list,
            library::library_search,
            library::library_folders,
            library::library_set_folder,
            library::library_meeting,
            library::library_rename,
            library::library_set_notes,
            library::library_separation_offer,
            library::library_name_speaker,
            library::library_set_line_speaker,
            library::library_set_line_new_speaker,
            library::library_delete,
            library::library_trash,
            library::library_restore,
            library::library_delete_forever,
            library::library_empty_trash,
            library::library_words,
            library::library_copy,
            library::library_import_transcript,
            library::library_follow_up,
            library::library_copy_follow_up,
            library::library_set_action_owner,
            files::library_summarise,
            files::library_summary_error,
            files::ask::library_ask,
            files::ask_across::library_ask_across,
            links::open_link,
            pill::pill_words,
            pill::pill_open,
            pill::pill_collapse,
            pill::pill_drag
        ])
        .setup(startup::setup)
        .build(tauri::generate_context!())
        .expect("error while building tauri application")
        .run(|app, event| {
            // A borrowed model, or the dictation thread's own, still open at
            // exit finds ggml's own teardown mid-free and aborts on the
            // Metal assert every model on this Mac shares one device's
            // buffers under (`crates/macalla-engines/src/transcribe.rs`'s
            // `Worker` doc; `Dictator::shut_down`). Files' stop and the
            // warm-up gate's quitting flag are set here, before the shared
            // deadline below is even computed; `Dictator::shut_down` sets
            // its own quitting flag and sends `Command::Shutdown` as the
            // first thing it does, before its own wait -- so the stop or
            // flag each wait below depends on is always set before that
            // wait can block. The dictation thread rereads its flag at
            // several points before it would start a fresh warm-up, borrow
            // or dictation (`idle_step`, and again right before the overlay
            // in `run`), which closes the window down to a handful of
            // instructions rather than closing it outright -- there is no
            // single point that serialises the dictation thread against
            // this one.
            // Also forget any path the panel or a drop gave that was never
            // opened, though the process exiting would free it regardless.
            if let tauri::RunEvent::Exit = event {
                app.state::<files::ChosenFiles>().clear();

                let files = app.state::<files::Meetings>();
                let downloads = app.state::<models::Downloads>();
                let dictator = app.state::<dictation::Dictator>();
                files.stop_now();
                // The Markdown copy starts stopping here, after the Files
                // jobs have been told to stop, and is waited for at the end
                // within the same deadline (at most two seconds): what it
                // does not write stays queued for the next launch.
                meeting_copy::begin_shutdown();
                downloads.begin_quitting();

                // One deadline shared by every wait below: a model still
                // compiling its first Metal shaders (about ten seconds on a
                // fresh install, or in the speaker separator's warm-up after
                // an update, which starts once dictation has opened) can
                // still outlast it -- known, not fixed here.
                let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
                let total_started = std::time::Instant::now();

                // If a dictation was still in progress, `shut_down` waits out
                // more than just the thread joining: a local one delivers
                // what is ready, without waiting on Enhancement, and pastes
                // inside this same wait (`dictation.rs`'s `give_up_on`), so
                // this is also that dictation's paste deadline. A cloud
                // request is given up rather than waited for;
                // the on-device engine finishing still counts in either case.
                // A miss below means the paste, if any, did not make it, the
                // same as any other quit deadline miss.
                let dictation_started = std::time::Instant::now();
                let dictation_finished = dictator.shut_down(deadline);
                let dictation_ms = dictation_started.elapsed().as_millis() as u64;
                if !dictation_finished {
                    tracing::warn!("the dictation thread did not end before the quit deadline");
                }

                // What endpoints refused during this run, for the next one.
                // Skipped if History is busy: the dictation thread saves
                // after its own row anyway, and quit is never held up.
                app.state::<history::HistoryHandle>().save_learned_if_free();

                let warm_up_started = std::time::Instant::now();
                let warm_up_finished = downloads.wait_until(deadline);
                let warm_up_ms = warm_up_started.elapsed().as_millis() as u64;
                if !warm_up_finished {
                    tracing::warn!("a model warm-up did not finish before the quit deadline");
                }

                // A live meeting that was recording is stopped, not
                // discarded (`stop_now`): held for the next launch, whole if
                // it finishes inside this wait, or as far as it had
                // committed if it does not. Only text, and a few
                // milliseconds' write after the wait.
                let files_started = std::time::Instant::now();
                let files_finished =
                    files.finish_for_quit(deadline, app.path().app_data_dir().ok().as_deref());
                let files_ms = files_started.elapsed().as_millis() as u64;
                if !files_finished {
                    tracing::warn!("a Files job did not finish before the quit deadline");
                }

                // After the dictation, whose paste may have just paused
                // Espanso: its resume timer would die with the process.
                macalla_platform::paste::resume_paused_now();

                let meeting_copy_finished = meeting_copy::wait_for_shutdown(deadline);

                // Last, once the meetings, Files jobs and warm-up that use
                // it have ended: the speaker separator's process-wide cache
                // holds ggml's Metal resources, and left to the C++ static
                // destructors at exit they are freed after the Metal device
                // and abort the process. A miss leaves the model in use
                // loaded, and the process then ends at once below, without
                // the static destructors.
                // This wait can run past the deadline by the time a model
                // takes to free, which happens after its last hold ends.
                let separator_started = std::time::Instant::now();
                let separator_finished =
                    macalla_session::separation::release_all_for_quit(deadline);
                let separator_ms = separator_started.elapsed().as_millis() as u64;
                if !separator_finished {
                    tracing::warn!("the speaker separator was still in use at the quit deadline");
                }

                // How long quit spent on each part,
                // at `info` rather than only the `warn` lines above, which
                // fire only on a miss. `dictation_ms` covers a local
                // dictation's finish-and-paste as well as the thread joining;
                // the dictation thread's own log says whether it pasted, and
                // whether the app was closing when it did.
                tracing::info!(
                    dictation_ms,
                    dictation_finished,
                    warm_up_ms,
                    warm_up_finished,
                    files_ms,
                    files_finished,
                    meeting_copy_finished,
                    separator_ms,
                    separator_finished,
                    total_ms = total_started.elapsed().as_millis() as u64,
                    "quit: released the speech engine and stopped background work"
                );

                // A miss may leave a model alive, which the C++ static
                // destructors would then free after ggml's Metal device and
                // abort on. `quit::end_now` says what it skips, and why
                // nothing is lost.
                let exit = quit::QuitWaits {
                    dictation: dictation_finished,
                    warm_up: warm_up_finished,
                    files: files_finished,
                    meeting_copy: meeting_copy_finished,
                    separator: separator_finished,
                }
                .exit();
                // Every wait finished, so nothing is still running a model
                // and the process did not crash: no graphics card fence it
                // leaves open means a driver crash (`gpu.rs`). A missed
                // wait may be a model hung on the card, so its fences stay.
                if exit == quit::QuitExit::Normal {
                    if let Some(fences) = app.state::<gpu::QuitFences>().0.as_ref() {
                        gpu::close_at_quit(fences);
                    }
                }
                #[cfg(unix)]
                if exit == quit::QuitExit::Immediately {
                    tracing::warn!("quit: a wait missed its deadline, so ending the process now");
                    quit::end_now(app);
                }
                // Windows exits the usual way: see `quit::end_now`.
                #[cfg(not(unix))]
                let _ = exit;
            }
        });
}

/// Which window may call which app command. `build.rs` hands the list in
/// `app_commands.rs` to tauri-build, which then allows a command only where a
/// capability grants its `allow-` permission; these check that list against
/// `generate_handler!` above and against every capability file.
#[cfg(test)]
mod command_scopes {
    include!("app_commands.rs");

    /// The command names `generate_handler!` in this file registers.
    fn registered() -> Vec<String> {
        let source = include_str!("lib.rs");
        let open = "generate_handler![";
        let start = source.find(open).expect("a handler list") + open.len();
        let end = start + source[start..].find(']').expect("the list's end");
        source[start..end]
            .split(',')
            .map(str::trim)
            .filter(|path| !path.is_empty())
            .map(|path| path.rsplit("::").next().unwrap_or(path).to_string())
            .collect()
    }

    /// Each capability in `capabilities/`: its file name, the windows and
    /// webviews it names (Tauri grants a capability to either), and the
    /// identifiers of the permissions it grants.
    fn capabilities() -> Vec<(String, Vec<String>, Vec<String>)> {
        // A capability written inline in tauri.conf.json would not be read
        // here, and listing any there would also switch off every file in
        // `capabilities/` it leaves out, so none may be listed.
        let config: serde_json::Value =
            serde_json::from_str(include_str!("../tauri.conf.json")).expect("the Tauri config");
        assert!(
            config["app"]["security"]["capabilities"].is_null(),
            "tauri.conf.json lists capabilities, which these checks do not read"
        );
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("capabilities");
        let mut found = Vec::new();
        for entry in std::fs::read_dir(&dir).expect("the capabilities directory") {
            let path = entry.expect("a directory entry").path();
            let name = path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            // A TOML capability would not be checked here, so none may exist.
            assert!(
                name.ends_with(".json"),
                "{name}: only JSON capabilities are checked"
            );
            let text = std::fs::read_to_string(&path).expect("a readable capability");
            let json: serde_json::Value = serde_json::from_str(&text).expect("a JSON capability");
            let strings = |key: &str| -> Vec<String> {
                json[key]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|value| value.as_str().or_else(|| value["identifier"].as_str()))
                    .map(str::to_string)
                    .collect()
            };
            let mut targets = strings("windows");
            targets.extend(strings("webviews"));
            found.push((name, targets, strings("permissions")));
        }
        found
    }

    /// The permission tauri-build generates to allow `command`.
    fn allow(command: &str) -> String {
        format!("allow-{}", command.replace('_', "-"))
    }

    /// Whether a capability's window or webview pattern takes in `label`.
    /// Tauri matches full globs; this reads a plain label or one ending in
    /// `*`, and fails on any other pattern rather than matching it wrongly.
    fn names_window(pattern: &str, label: &str) -> bool {
        assert!(
            !pattern.contains(['?', '[']) && !pattern.trim_end_matches('*').contains('*'),
            "{pattern}: a pattern these checks cannot read"
        );
        match pattern.strip_suffix('*') {
            Some(prefix) => label.starts_with(prefix),
            None => pattern == label,
        }
    }

    #[test]
    fn every_registered_command_is_in_the_app_manifest() {
        let listed: Vec<String> = APP_COMMANDS.iter().map(|c| c.to_string()).collect();
        assert_eq!(registered(), listed);
    }

    /// The app commands the overlay may call, and the only ones: its cancel
    /// and finish buttons'. No other window may call them.
    const OVERLAY_COMMANDS: &[&str] = &["dictation_cancel", "dictation_finish"];
    /// Commands every window may call: the two that pass the shortcut a
    /// window's own keys on Windows, where a focused Macalla window hides
    /// them from the keyboard hook (`src/forwardKeys.ts`). The meeting
    /// pill's open panel takes focus for My notes, so a push-to-talk key
    /// released there is heard only through these.
    const SHARED_COMMANDS: &[&str] = &["shortcut_key", "shortcut_focus_lost"];

    /// The app commands only the meeting pill may call: its words, opening,
    /// collapsing and dragging it, and keeping My notes during the call.
    const PILL_COMMANDS: &[&str] = &[
        "pill_words",
        "pill_open",
        "pill_collapse",
        "pill_drag",
        "meeting_live_set_notes",
    ];
    /// The Meetings page's own Finish, which the pill's Finish calls too,
    /// and the live meeting running, which a pill opened mid-meeting reads.
    const PILL_SHARED_COMMANDS: &[&str] = &["meeting_live_stop", "meeting_running_live"];

    #[test]
    fn the_main_window_may_call_every_app_command_but_the_overlays_and_the_pills() {
        let granted: Vec<String> = capabilities()
            .into_iter()
            .filter(|(_, windows, _)| windows.iter().any(|w| names_window(w, "main")))
            .flat_map(|(_, _, permissions)| permissions)
            .collect();
        for command in APP_COMMANDS {
            if OVERLAY_COMMANDS.contains(command) || PILL_COMMANDS.contains(command) {
                assert!(
                    !granted.contains(&allow(command)),
                    "the main window can call another window's {command}"
                );
            } else {
                assert!(
                    granted.contains(&allow(command)),
                    "the main window cannot call {command}"
                );
            }
        }
    }

    #[test]
    fn every_window_in_the_config_is_named_by_a_capability() {
        // A window no capability names gets no permission at all, not even
        // the core defaults, and fails only when its page calls something.
        let config: serde_json::Value =
            serde_json::from_str(include_str!("../tauri.conf.json")).expect("the Tauri config");
        let labels: Vec<&str> = config["app"]["windows"]
            .as_array()
            .expect("the config's windows")
            .iter()
            .filter_map(|window| window["label"].as_str())
            .collect();
        assert!(!labels.is_empty(), "the config names no windows");
        let capabilities = capabilities();
        for label in labels {
            assert!(
                capabilities
                    .iter()
                    .any(|(_, windows, _)| windows.iter().any(|w| names_window(w, label))),
                "no capability names the {label} window"
            );
        }
    }

    #[test]
    fn the_overlay_may_call_only_its_own_commands_so_no_meeting_or_history_command() {
        let allowed: Vec<String> = OVERLAY_COMMANDS
            .iter()
            .chain(SHARED_COMMANDS)
            .map(|c| allow(c))
            .collect();
        for command in OVERLAY_COMMANDS.iter().chain(SHARED_COMMANDS) {
            assert!(
                APP_COMMANDS.contains(command),
                "{command} is not a registered app command"
            );
        }
        let mut granted = Vec::new();
        for (file, windows, permissions) in capabilities() {
            if !windows.iter().any(|w| names_window(w, "overlay")) {
                continue;
            }
            // Core and plugin permissions carry a prefix ("core:default");
            // an app command's permission does not.
            let app: Vec<&String> = permissions
                .iter()
                .filter(|p| !p.contains(':') && !allowed.contains(p))
                .collect();
            assert!(app.is_empty(), "{file} lets the overlay call {app:?}");
            granted.extend(permissions.iter().filter(|p| allowed.contains(p)).cloned());
            for command in APP_COMMANDS
                .iter()
                .filter(|c| c.starts_with("meeting_") || c.starts_with("history_"))
            {
                assert!(!permissions.contains(&allow(command)), "{file}: {command}");
            }
        }
        for permission in &allowed {
            assert!(
                granted.contains(permission),
                "the overlay cannot call {permission}"
            );
        }
    }

    #[test]
    fn the_pill_may_call_only_its_own_commands_the_meetings_finish_and_the_shortcuts_keys() {
        let allowed: Vec<String> = PILL_COMMANDS
            .iter()
            .chain(PILL_SHARED_COMMANDS)
            .chain(SHARED_COMMANDS)
            .map(|c| allow(c))
            .collect();
        for command in PILL_COMMANDS
            .iter()
            .chain(PILL_SHARED_COMMANDS)
            .chain(SHARED_COMMANDS)
        {
            assert!(
                APP_COMMANDS.contains(command),
                "{command} is not a registered app command"
            );
        }
        let mut granted = Vec::new();
        let mut named = false;
        for (file, windows, permissions) in capabilities() {
            if !windows.iter().any(|w| names_window(w, "pill")) {
                continue;
            }
            named = true;
            let app: Vec<&String> = permissions
                .iter()
                .filter(|p| !p.contains(':') && !allowed.contains(p))
                .collect();
            assert!(app.is_empty(), "{file} lets the pill call {app:?}");
            granted.extend(permissions.iter().filter(|p| allowed.contains(p)).cloned());
        }
        assert!(named, "no capability names the pill window");
        for permission in &allowed {
            assert!(
                granted.contains(permission),
                "the pill cannot call {permission}"
            );
        }
    }

    /// The core permissions the pill's page needs, and the only ones: it
    /// listens to events (`listen`, and `unlisten` as it unmounts) and calls
    /// app commands, which need no core permission. No window, webview,
    /// path, menu, tray or app API; Rust shows, moves and hides the window.
    const PILL_CORE: &[&str] = &["core:event:default"];

    #[test]
    fn the_pill_has_only_the_core_permissions_its_page_uses() {
        for (file, windows, permissions) in capabilities() {
            if !windows.iter().any(|w| names_window(w, "pill")) {
                continue;
            }
            let core: Vec<&str> = permissions
                .iter()
                .map(String::as_str)
                .filter(|p| p.contains(':'))
                .collect();
            assert_eq!(core, PILL_CORE, "{file}");
        }
    }

    #[test]
    fn only_the_pill_may_call_the_pills_commands() {
        for (file, windows, permissions) in capabilities() {
            if windows.iter().any(|w| names_window(w, "pill")) {
                continue;
            }
            for command in PILL_COMMANDS {
                assert!(
                    !permissions.contains(&allow(command)),
                    "{file} lets another window call {command}"
                );
            }
        }
    }

    #[test]
    fn only_the_overlay_may_call_the_overlays_commands() {
        for (file, windows, permissions) in capabilities() {
            if windows.iter().any(|w| names_window(w, "overlay")) {
                continue;
            }
            for command in OVERLAY_COMMANDS {
                assert!(
                    !permissions.contains(&allow(command)),
                    "{file} lets another window call {command}"
                );
            }
        }
    }
}

/// Pins the overlay window's focus settings in `tauri.conf.json`, which has
/// no comment syntax. `focus: false` only says the window is not focused when
/// it is created (tauri-utils' `WindowConfig::focus`); `focusable: false` is
/// what makes tao's window answer no to `canBecomeKeyWindow`, so a click on
/// the overlay's cancel button never makes it the key window. Without
/// `acceptFirstMouse`, a click while another app is in front only activates
/// Macalla, and the button never sees it. Neither setting stops macOS
/// activating the app on that click: tao makes a plain `NSWindow`. On macOS
/// the web view moves into a non-activating panel at setup (`overlay_panel`);
/// `acceptFirstMouse` belongs to the web view and goes with it, and
/// `focusable` still keeps Tauri's hidden window from becoming key, and
/// matters again if the panel could not be set up. Check a change here by
/// clicking the button in a built app while typing in another one.
#[cfg(test)]
mod overlay_window {
    #[test]
    fn the_overlay_never_becomes_key_and_takes_the_first_click() {
        let config: serde_json::Value =
            serde_json::from_str(include_str!("../tauri.conf.json")).expect("the Tauri config");
        let overlay = config["app"]["windows"]
            .as_array()
            .expect("the config's windows")
            .iter()
            .find(|window| window["label"] == "overlay")
            .expect("the overlay window");
        assert_eq!(overlay["focus"], false);
        assert_eq!(overlay["focusable"], false);
        assert_eq!(overlay["acceptFirstMouse"], true);
    }
}

/// Pins the meeting pill window's settings in `tauri.conf.json`. It starts
/// hidden and is shown only while a live meeting runs (`pill`); it is not
/// focused when made and takes the first click while another app is in
/// front. Unlike the overlay it is `focusable`: the open panel's My notes
/// takes typing, and on macOS, where its web view moves into a panel that
/// may become key (`native_panel`), this matters only if that panel could
/// not be set up.
#[cfg(test)]
mod pill_window {
    #[test]
    fn the_pill_starts_hidden_unfocused_and_takes_the_first_click() {
        let config: serde_json::Value =
            serde_json::from_str(include_str!("../tauri.conf.json")).expect("the Tauri config");
        let pill = config["app"]["windows"]
            .as_array()
            .expect("the config's windows")
            .iter()
            .find(|window| window["label"] == "pill")
            .expect("the pill window");
        assert_eq!(pill["url"], "pill.html");
        assert_eq!(pill["visible"], false);
        assert_eq!(pill["focus"], false);
        assert_eq!(pill["acceptFirstMouse"], true);
        assert_eq!(pill["decorations"], false);
        assert_eq!(pill["alwaysOnTop"], true);
        assert_eq!(pill["skipTaskbar"], true);
    }
}

/// Pins the CSP in `tauri.conf.json`, so a change to it is a deliberate edit
/// here, not silent. Checked only against the config's own JSON: `tauri dev`
/// serves pages straight from Vite with no CSP applied at all
/// (Tauri's documentation on CSP), so a change to this value needs an
/// on-screen pass of a *built* app -- the settings window, the overlay, and
/// the Files page's Choose a file button and file drop -- not just `tauri
/// dev`.
#[cfg(test)]
mod csp {
    #[test]
    fn the_content_security_policy_is_the_one_the_inventory_allows() {
        let config: serde_json::Value =
            serde_json::from_str(include_str!("../tauri.conf.json")).expect("the Tauri config");
        assert_eq!(
            config["app"]["security"]["csp"],
            serde_json::json!({
                "default-src": "'self'",
                "script-src": "'self'",
                "style-src": "'self'",
                "connect-src": "ipc: http://ipc.localhost",
                "object-src": "'none'",
                "base-uri": "'none'",
                "frame-ancestors": "'none'",
                "form-action": "'none'"
            })
        );
    }
}
