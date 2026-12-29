// SPDX-License-Identifier: MIT
//! The history store, as the app holds it.
//!
//! One SQLite file under the app-data directory, behind a mutex so the
//! dictation thread can record into it and a command on the UI thread can
//! list from it. Recording happens after the paste and never before it
//! (the paste comes first): the paste is what the user is waiting for,
//! and a slow disk must not be in front of it.

use crate::command_error::{CommandError, OrSay};
use macalla_core::history::{self, HistoryStore, Moment, Retention};
use macalla_session::history::{entry_from, SqliteHistory};
use macalla_session::Dictation;
use serde::{Deserialize, Serialize};
use std::sync::{Arc, Mutex};
use tauri::{AppHandle, Manager, Wry};

/// The file name inside the app-data directory.
pub const FILE_NAME: &str = "history.sqlite";

/// A safety net under the time rule: however busy a month, the list stays
/// a list. The rule people set is [`Retention`], by age, capped at 30 days.
const KEEP: usize = 500;

/// Said when the store could not be opened at launch ([`HistoryHandle::open`],
/// the only place that opens it) and a setting that lives in it is asked
/// for. Restarting really is the fix: nothing here reopens it later.
/// Deliberately not "History is off", which the History card already uses
/// for the "Keep for: Not at all" retention choice -- a different thing a
/// person chose, not a failure at launch.
const HISTORY_OFF: &str =
    "History could not be opened when Macalla started, so nothing is kept. Restart Macalla to \
     try again.";

/// The same, when what was asked for was saving a choice rather than reading
/// one.
const HISTORY_OFF_CHOICE: &str = "History could not be opened when Macalla started, so this \
                                   choice could not be saved. Restart Macalla to try again.";

/// Shared access to the store. `None` when it could not be opened, in which
/// case dictation carries on and the History view says so.
#[derive(Clone)]
pub struct HistoryHandle(Arc<Mutex<Option<SqliteHistory>>>);

/// The settings key for the chosen engine id.
const ENGINE_SETTING: &str = "engine";

/// The settings key for the chosen input device, by name. Empty means the
/// system default, because the store has no way to remove a key.
const DEVICE_SETTING: &str = "device";

/// The settings key for asking a model that offers it for its own clean
/// transcript (Cohere Transcribe 2). `"on"` when the person turned it on;
/// anything else, including never set, is off.
const CLEAN_TRANSCRIPT_SETTING: &str = "clean_transcript";

/// The settings key for keeping a live meeting's recording after its pass:
/// `"on"` when the person turned it on; anything else, including never set,
/// is off, and the sound goes once the pass is done.
const MEETING_KEEP_AUDIO_SETTING: &str = "meeting_keep_audio";

/// The settings key for running speech models on the graphics card: `"on"`
/// once the person turned it on; anything else, including never set, is off.
const GPU_ALLOWED_SETTING: &str = "gpu_allowed";

/// The settings key for the graphics card's open fences (`gpu.rs`): the
/// models, comma-separated and in order, that began loading on the card and
/// whose first run there has not returned. Empty when none. Found non-empty
/// at the next start, it means a model never got that far.
const GPU_TRIAL_SETTING: &str = "gpu_trial";

/// The settings key for the Models page's one sentence that Macalla turned
/// the graphics card off itself: why (`gpu.rs`'s reasons; `"on"` from an
/// earlier build) until the card has said it once, then empty.
const GPU_SWITCHED_BACK_SETTING: &str = "gpu_switched_back";

/// The settings key for how many starts on the graphics card in a row have
/// not ended cleanly yet (`gpu.rs`): counted at each such start, back to 0
/// at a clean quit and after ten minutes running.
const GPU_UNCLEAN_STARTS_SETTING: &str = "gpu_unclean_starts";

/// The settings key for the setup checklist's Meetings step: `"on"` once the
/// person skipped the speaker separation download there, so it is not
/// started again at the next launch. Anything else, including never set, is
/// not skipped. The Models page can still download it.
const SEPARATION_SKIPPED_SETTING: &str = "separation_skipped";

/// The settings key for whether the setup checklist's Meetings step has had
/// its one automatic start: `"on"` from the first time it was shown, so the
/// download starts by itself in the first onboarding only. After that it
/// waits for the step's Download button.
const SEPARATION_OFFERED_SETTING: &str = "separation_offered";

/// The settings key for the engine id chosen on the setup checklist while
/// its model downloads: chosen when that model lands, in this run or a
/// later one. Empty when none waits. Any other transcription choice clears
/// it in the same lock that writes that choice.
const PENDING_ENGINE_SETTING: &str = "pending_engine";

/// The settings key for how long an idle local engine stays loaded before it
/// is dropped to free its memory (a resident Parakeet is ~900 MB; SPEC §7's
/// idle budget is 400 MB): a number of minutes, or `"indefinite"` to keep it
/// loaded. Empty (before anyone has chosen) reads as the default. Only the
/// desktop app's long-running dictation loop acts on it; the CLI is one-shot.
const UNLOAD_SETTING: &str = "unload_after";

/// The default idle minutes before a local engine is unloaded, when nobody has
/// chosen. The feature exists for the idle-memory budget, so the default frees
/// the model rather than keeping it resident forever.
const UNLOAD_DEFAULT_MINUTES: u64 = 5;

/// The choices the Engine card offers: the stored value and the label a person
/// reads, in the order the card lists them. The one place this wording lives,
/// like the rest of the card's copy; [`HistoryHandle::set_unload_choice`]
/// accepts only these values.
pub(crate) const UNLOAD_OPTIONS: &[(&str, &str)] = &[
    ("2", "2 minutes"),
    ("5", "5 minutes"),
    ("15", "15 minutes"),
    ("30", "30 minutes"),
    ("60", "1 hour"),
    ("indefinite", "Keep loaded"),
];

/// The settings key for the chosen push-to-talk shortcut, as the
/// `Shortcut`'s own `Display` text, which `Shortcut::parse` reads back.
const SHORTCUT_SETTING: &str = "shortcut";

/// The settings key for a chosen cloud transcription provider id. Beside
/// [`ENGINE_SETTING`], not instead of it: choosing a provider does not
/// forget the local engine, which keeps showing the live preview while the
/// provider transcribes the whole recording. Empty means no
/// cloud choice -- the same convention [`DEVICE_SETTING`] uses, because the
/// store has no way to remove a key.
const CLOUD_PROVIDER_SETTING: &str = "cloud_provider";

/// The settings key for the chosen provider's model, when one is needed
/// (OpenRouter, which offers many). Empty means none chosen.
const CLOUD_MODEL_SETTING: &str = "cloud_model";

/// A stored cloud transcription choice.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CloudChoice {
    pub provider: String,
    pub model: Option<String>,
}

/// The settings key for the cleanup choice's kind: `"off"`,
/// `"apple-intelligence"`, `"server"` or `"pool"`. Empty (before anyone has
/// chosen) is read as `Off`, the same convention [`CLOUD_PROVIDER_SETTING`]
/// uses.
const CLEANUP_KIND_SETTING: &str = "cleanup_kind";

/// The settings key for a server choice's address. Empty for every other kind.
const CLEANUP_ADDRESS_SETTING: &str = "cleanup_address";

/// The settings key for a server choice's model. Empty for every other kind.
const CLEANUP_MODEL_SETTING: &str = "cleanup_model";

/// The settings key for a pool choice's ticked models, as a JSON list in
/// ticked order. Empty for every other kind.
const CLEANUP_POOL_SETTING: &str = "cleanup_pool";

/// The settings key for the notes model's server address: summaries are
/// written there instead of by the cleanup choice. Empty is no notes model,
/// the same convention [`CLOUD_PROVIDER_SETTING`] uses.
const NOTES_ADDRESS_SETTING: &str = "notes_address";

/// The settings key for the notes model's tag. Empty with the address.
const NOTES_MODEL_SETTING: &str = "notes_model";

/// A stored notes model choice: the server, and the model's exact tag on it.
/// Kept apart from [`CleanupChoice`] and never changed by it: it is the
/// summary choice alone.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotesModelChoice {
    pub address: String,
    pub model: String,
}

/// One ticked model in a stored pool: a provider id and that provider's own
/// model id.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PoolEntry {
    pub provider: String,
    pub model: String,
}

/// A stored cleanup choice, mirroring
/// [`macalla_session::choice::CleanupChoice`] as its own type -- kept apart
/// for the same reason [`CloudChoice`] is kept apart from
/// [`macalla_session::choice::CloudTranscription`]: what this module
/// persists and what a use case builds from can change independently.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CleanupChoice {
    Off,
    AppleIntelligence,
    Server {
        address: String,
        model: String,
    },
    /// Models from cloud providers, in ticked order.
    Pool {
        models: Vec<PoolEntry>,
    },
}

/// The row a dictation was kept in: its id and the time it was recorded at.
/// Both, because the store gives a deleted newest row's id to the next
/// dictation, and late cleanup must land on the dictation it cleaned.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Recorded {
    pub id: i64,
    pub ts_ms: u64,
}

/// One row as the History view shows it.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct HistoryItem {
    pub id: i64,
    pub ts_ms: u64,
    /// What was pasted.
    pub text: String,
    /// What the engine heard, before the dictionary and Tier 0. Shown beside
    /// the text so a mishearing can be recognised and added to the
    /// dictionary later.
    pub raw: String,
    /// This row's recording is held after its cloud request failed, so the
    /// page offers to send it to the provider again. Only ever one row: see
    /// [`offer_send_again`]. False as [`HistoryHandle::list`] reads it.
    pub send_again: bool,
}

impl HistoryHandle {
    /// Open the app's history file, or log why not and carry on without.
    pub fn open(app: &AppHandle<Wry>) -> Self {
        let store = app
            .path()
            .app_data_dir()
            .map_err(|e| e.to_string())
            .and_then(|dir| SqliteHistory::open(&dir.join(FILE_NAME)).map_err(|e| e.to_string()));
        match store {
            Ok(store) => {
                macalla_session::learned::load(&store);
                let handle = Self::from_store_with(store, &engine_model_installed);
                handle.purge(Moment::Launch);
                handle
            }
            Err(e) => {
                tracing::error!(error = %e, "history is off: the store could not be opened");
                Self(Arc::new(Mutex::new(None)))
            }
        }
    }

    /// A store with no model on disk beside it, for tests.
    #[cfg(test)]
    fn from_store(store: SqliteHistory) -> Self {
        Self::from_store_with(store, &|| false)
    }

    /// [`from_store`](Self::from_store), told whether an engine's model is
    /// already on disk ([`mark_existing_install`]).
    fn from_store_with(
        mut store: SqliteHistory,
        engine_model_installed: &dyn Fn() -> bool,
    ) -> Self {
        if let Err(error) = mark_existing_install(&mut store, engine_model_installed) {
            tracing::warn!(%error, "could not check for an earlier install");
        }
        Self(Arc::new(Mutex::new(Some(store))))
    }

    /// An in-memory store, for other modules' tests (`commands.rs`'s
    /// `transcription_choose` tests need one and cannot reach this module's
    /// own private `handle()` helper). Production code always goes through
    /// [`HistoryHandle::open`].
    #[cfg(test)]
    pub(crate) fn in_memory_for_test() -> Self {
        Self::from_store(SqliteHistory::in_memory().unwrap())
    }

    /// Every row as stored, newest first, for tests that check which engine
    /// a row names and what it heard, which [`HistoryItem`] does not carry.
    #[cfg(test)]
    pub(crate) fn entries_for_test(&self) -> Vec<history::Entry> {
        let guard = self.0.lock().unwrap_or_else(|p| p.into_inner());
        guard
            .as_ref()
            .map(|store| store.list(KEEP).unwrap())
            .unwrap_or_default()
    }

    /// [`HistoryHandle::save_learned`], skipped when History is busy, so the
    /// caller is never held up: the quit path.
    pub fn save_learned_if_free(&self) {
        let Ok(mut guard) = self.0.try_lock() else {
            return;
        };
        if let Some(store) = guard.as_mut() {
            macalla_session::learned::save(store);
        }
    }

    /// Keep what endpoints have refused so far. A no-op when the History
    /// file could not be opened; the History setting governs dictations, not
    /// this.
    pub fn save_learned(&self) {
        let mut guard = self.0.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(store) = guard.as_mut() {
            macalla_session::learned::save(store);
        }
    }

    /// Keep a dictation, and say which row it is in so cleanup that finishes
    /// after the paste can replace its text. `None` when nothing was kept.
    /// Errors are logged, never returned: by the time this runs the text is
    /// already in front of the user.
    pub fn record(&self, dictation: &Dictation, engine: &str) -> Option<Recorded> {
        let mut guard = self.0.lock().unwrap_or_else(|p| p.into_inner());
        let store = guard.as_mut()?;
        let ts_ms = now_ms();
        let entry = entry_from(dictation, engine, ts_ms);
        // Through the core's gate, not store.record: with history off the
        // text must never reach the file, and "written then purged" is not
        // that. The CLI goes through the same function.
        let id = match history::record_if_kept(store, entry) {
            Ok(Some(id)) => {
                tracing::debug!(id, "recorded in history");
                Some(Recorded { id, ts_ms })
            }
            Ok(None) => {
                tracing::debug!("history is off; nothing recorded");
                None
            }
            Err(e) => {
                tracing::error!(error = %e, "could not record in history");
                None
            }
        };
        if let Err(e) = store.prune(KEEP) {
            tracing::error!(error = %e, "could not prune history");
        }
        drop(guard);
        self.purge(Moment::AfterDictation);
        id
    }

    /// Put the cleaned document in place of the text a dictation was pasted
    /// with, once Enhancement that missed the paste has come back. Errors
    /// are logged: the pasted text is still there, and still what was said.
    /// Whether the row was there to take it: false when it was deleted or
    /// purged in the meantime, when History is off, or on an error.
    pub fn replace_document(
        &self,
        row: Recorded,
        document: &macalla_core::block::Document,
    ) -> bool {
        let mut guard = self.0.lock().unwrap_or_else(|p| p.into_inner());
        let Some(store) = guard.as_mut() else {
            return false;
        };
        let id = row.id;
        match store.replace_document(row.id, row.ts_ms, document) {
            Ok(true) => {
                tracing::debug!(id, "late cleanup reached history");
                true
            }
            Ok(false) => {
                tracing::debug!(id, "late cleanup came back for a row that has gone");
                false
            }
            Err(e) => {
                tracing::error!(error = %e, "could not put late cleanup in history");
                false
            }
        }
    }

    /// Put a finished dictation in place of the row kept while its cloud
    /// request was out: the text, and the engine and what it heard with it,
    /// so the row never names the preview engine for the provider's words.
    /// Whether the row was there to take it: false when it was deleted or
    /// purged in the meantime, when History is off, or on an error, which is
    /// logged.
    pub fn replace_entry(&self, row: Recorded, dictation: &Dictation, engine: &str) -> bool {
        let mut guard = self.0.lock().unwrap_or_else(|p| p.into_inner());
        let Some(store) = guard.as_mut() else {
            return false;
        };
        let entry = entry_from(dictation, engine, row.ts_ms);
        match replace_in(store, row, &entry) {
            Ok(replaced) => {
                if !replaced {
                    tracing::debug!(id = row.id, "the row to replace has gone");
                }
                replaced
            }
            Err(e) => {
                tracing::error!(error = %e, "could not replace a dictation in history");
                false
            }
        }
    }

    /// Put what Send again brought back in place of row `row`: the cloud
    /// engine's words, under that engine and with what it heard, as a
    /// dictation it transcribed is kept. The time, the app and the timing
    /// stay as the dictation recorded them. Whether the row was there to take
    /// it: false when it was deleted or purged in the meantime, when History
    /// is off, or on an error, which is logged.
    pub fn replace_sent_again(
        &self,
        row: Recorded,
        engine: &str,
        transcripts: &[macalla_core::stt::Transcript],
        document: &macalla_core::block::Document,
    ) -> bool {
        let mut guard = self.0.lock().unwrap_or_else(|p| p.into_inner());
        let Some(store) = guard.as_mut() else {
            return false;
        };
        let kept = match store.get(row.id) {
            Ok(Some(entry)) if entry.ts_ms == row.ts_ms => entry,
            Ok(_) => {
                tracing::debug!(id = row.id, "the row to replace has gone");
                return false;
            }
            Err(e) => {
                tracing::error!(error = %e, "could not read a dictation's row");
                return false;
            }
        };
        let entry = history::NewEntry {
            ts_ms: kept.ts_ms,
            app_id: kept.app_id,
            engine: engine.to_string(),
            raw: macalla_core::stt::final_text(transcripts),
            enhanced: document.to_plain(),
            document: document.clone(),
            schema_version: document.schema_version,
            latency: kept.latency,
            audio_path: kept.audio_path,
        };
        match replace_in(store, row, &entry) {
            Ok(replaced) => replaced,
            Err(e) => {
                tracing::error!(error = %e, "could not replace a dictation in history");
                false
            }
        }
    }

    /// Remove the row a dictation was kept in, matched on its time as well as
    /// its id, as [`HistoryHandle::replace_document`] is: a dictation thrown
    /// away after its row was written is never kept, and a row that has since
    /// taken the id is not this one. Errors are logged.
    pub fn forget(&self, row: Recorded) {
        let mut guard = self.0.lock().unwrap_or_else(|p| p.into_inner());
        let Some(store) = guard.as_mut() else {
            return;
        };
        let deleted = match store.get(row.id) {
            Ok(Some(entry)) if entry.ts_ms == row.ts_ms => store.delete(row.id).map(|()| true),
            Ok(_) => Ok(false),
            Err(e) => Err(e),
        };
        match deleted {
            Ok(true) => tracing::debug!(id = row.id, "forgot a discarded dictation's row"),
            Ok(false) => tracing::debug!(id = row.id, "the row to forget has already gone"),
            Err(e) => tracing::error!(error = %e, "could not remove a discarded dictation's row"),
        }
    }

    /// Whether the row a dictation was kept in is still there, matched on its
    /// time as well as its id. False with History off, and on an error, which
    /// is logged.
    pub fn holds(&self, row: Recorded) -> bool {
        let guard = self.0.lock().unwrap_or_else(|p| p.into_inner());
        let Some(store) = guard.as_ref() else {
            return false;
        };
        match store.get(row.id) {
            Ok(entry) => entry.is_some_and(|entry| entry.ts_ms == row.ts_ms),
            Err(e) => {
                tracing::error!(error = %e, "could not read a dictation's row");
                false
            }
        }
    }

    /// Apply the retention rule now. Errors are logged: a purge that failed
    /// is retried at the next moment, and there is always a next moment.
    pub fn purge(&self, moment: Moment) {
        let mut guard = self.0.lock().unwrap_or_else(|p| p.into_inner());
        let Some(store) = guard.as_mut() else {
            return;
        };
        match history::purge(store, moment, now_ms()) {
            Ok(0) => {}
            Ok(n) => tracing::info!(removed = n, ?moment, "history purged"),
            Err(e) => tracing::error!(error = %e, ?moment, "could not purge history"),
        }
    }

    /// The engine the person chose, by id, or `None` for the platform's
    /// default. Kept beside the retention rule: the history file is the
    /// one settings store there is. A choice of an engine whose model the
    /// catalogue replaced reads as the engine to run now
    /// ([`stored_engine`], [`shared_engine`]).
    pub fn engine_choice(&self) -> Option<String> {
        self.engine_choice_with(&shared_engine)
    }

    /// [`HistoryHandle::engine_choice`], reading a stored id through
    /// `resolve`.
    pub(crate) fn engine_choice_with(&self, resolve: Resolve<'_>) -> Option<String> {
        let guard = self.0.lock().unwrap_or_else(|p| p.into_inner());
        let store = guard.as_ref()?;
        stored_engine(store, ENGINE_SETTING, resolve).ok().flatten()
    }

    /// Dictate on local engine `id` from now on, clearing any stored cloud
    /// choice in the same lock -- the write [`transcription_choose`]'s local
    /// arm needs, so a `cloud_choice()` read between "the engine changed"
    /// and "the cloud choice is cleared" can never land in between and see
    /// both at once.
    ///
    /// [`transcription_choose`]: crate::commands::transcription_choose
    pub fn choose_local(&self, id: &str) -> Result<(), CommandError> {
        let mut guard = self.0.lock().unwrap_or_else(|p| p.into_inner());
        let Some(store) = guard.as_mut() else {
            return Err(HISTORY_OFF_CHOICE.into());
        };
        // The waiting choice goes first: a model landing late must never
        // undo this one.
        store.set_setting(PENDING_ENGINE_SETTING, "")?;
        store.set_setting(ENGINE_SETTING, id)?;
        store.set_setting(CLOUD_PROVIDER_SETTING, "")?;
        Ok(store.set_setting(CLOUD_MODEL_SETTING, "")?)
    }

    /// The engine waiting on its download, by id, if any.
    pub fn pending_engine(&self) -> Option<String> {
        self.pending_engine_with(&shared_engine)
    }

    /// [`HistoryHandle::pending_engine`], reading the stored id through
    /// `resolve`.
    pub(crate) fn pending_engine_with(&self, resolve: Resolve<'_>) -> Option<String> {
        let guard = self.0.lock().unwrap_or_else(|p| p.into_inner());
        guard
            .as_ref()
            .and_then(|store| {
                stored_engine(store, PENDING_ENGINE_SETTING, resolve)
                    .ok()
                    .flatten()
            })
            .filter(|id| !id.is_empty())
    }

    /// Choose `engine` once its model lands. The stored choice is untouched
    /// until then.
    pub fn set_pending_engine(&self, engine: &str) -> Result<(), CommandError> {
        let mut guard = self.0.lock().unwrap_or_else(|p| p.into_inner());
        let Some(store) = guard.as_mut() else {
            return Err(HISTORY_OFF_CHOICE.into());
        };
        Ok(store.set_setting(PENDING_ENGINE_SETTING, engine)?)
    }

    /// Choose `engine` now its model has landed, only if it is still the one
    /// waiting: checked and written in one lock, so a choice made in between
    /// wins. Returns whether it was chosen.
    pub fn choose_pending(&self, engine: &str) -> Result<bool, CommandError> {
        self.choose_pending_with(engine, &shared_engine)
    }

    /// [`HistoryHandle::choose_pending`], reading the waiting id through
    /// `resolve`.
    pub(crate) fn choose_pending_with(
        &self,
        engine: &str,
        resolve: Resolve<'_>,
    ) -> Result<bool, CommandError> {
        let mut guard = self.0.lock().unwrap_or_else(|p| p.into_inner());
        let Some(store) = guard.as_mut() else {
            return Err(HISTORY_OFF_CHOICE.into());
        };
        let waiting = stored_engine(store, PENDING_ENGINE_SETTING, resolve)?;
        if engine.is_empty() || waiting.as_deref() != Some(engine) {
            return Ok(false);
        }
        store.set_setting(PENDING_ENGINE_SETTING, "")?;
        store.set_setting(ENGINE_SETTING, engine)?;
        store.set_setting(CLOUD_PROVIDER_SETTING, "")?;
        store.set_setting(CLOUD_MODEL_SETTING, "")?;
        Ok(true)
    }

    /// Stop waiting for `engine`, if it is the one waiting: its download was
    /// cancelled, or its model removed.
    pub fn forget_pending(&self, engine: &str) -> Result<(), CommandError> {
        self.forget_pending_with(engine, &shared_engine)
    }

    /// [`HistoryHandle::forget_pending`], reading the waiting id through
    /// `resolve`.
    pub(crate) fn forget_pending_with(
        &self,
        engine: &str,
        resolve: Resolve<'_>,
    ) -> Result<(), CommandError> {
        let mut guard = self.0.lock().unwrap_or_else(|p| p.into_inner());
        let Some(store) = guard.as_mut() else {
            return Err(HISTORY_OFF_CHOICE.into());
        };
        if !engine.is_empty()
            && stored_engine(store, PENDING_ENGINE_SETTING, resolve)?.as_deref() == Some(engine)
        {
            store.set_setting(PENDING_ENGINE_SETTING, "")?;
        }
        Ok(())
    }

    /// The microphone the person chose, by name, or `None` for the system
    /// default. Kept beside the engine choice, for the same reason.
    pub fn device_choice(&self) -> Option<String> {
        let guard = self.0.lock().unwrap_or_else(|p| p.into_inner());
        let store = guard.as_ref()?;
        store
            .setting(DEVICE_SETTING)
            .ok()
            .flatten()
            .filter(|name| !name.is_empty())
    }

    pub fn set_device_choice(&self, name: Option<&str>) -> Result<(), CommandError> {
        let mut guard = self.0.lock().unwrap_or_else(|p| p.into_inner());
        let Some(store) = guard.as_mut() else {
            return Err(HISTORY_OFF_CHOICE.into());
        };
        Ok(store.set_setting(DEVICE_SETTING, name.unwrap_or(""))?)
    }

    /// How long an idle local engine stays loaded before the dictation loop
    /// drops it, or `None` to keep it loaded. Unset reads as the default
    /// (5 minutes). Means nothing to the CLI, which is one-shot.
    pub fn unload_after(&self) -> Option<std::time::Duration> {
        match self.unload_choice().as_str() {
            "indefinite" => None,
            minutes => Some(std::time::Duration::from_secs(
                minutes.parse::<u64>().unwrap_or(UNLOAD_DEFAULT_MINUTES) * 60,
            )),
        }
    }

    /// The stored unload choice as the Engine card shows it: a number of
    /// minutes, or `"indefinite"`. The default (5) when unset, so the card has
    /// a value selected on a fresh install.
    pub fn unload_choice(&self) -> String {
        let guard = self.0.lock().unwrap_or_else(|p| p.into_inner());
        guard
            .as_ref()
            .and_then(|store| store.setting(UNLOAD_SETTING).ok().flatten())
            .filter(|v| !v.is_empty())
            .unwrap_or_else(|| UNLOAD_DEFAULT_MINUTES.to_string())
    }

    /// Whether the person asked for the model's own clean transcript, where
    /// the engine offers one. Off until they turn it on.
    pub fn clean_transcript_choice(&self) -> bool {
        let guard = self.0.lock().unwrap_or_else(|p| p.into_inner());
        guard
            .as_ref()
            .and_then(|store| store.setting(CLEAN_TRANSCRIPT_SETTING).ok().flatten())
            .is_some_and(|v| v == "on")
    }

    /// Whether the person keeps live meetings' recordings after their pass:
    /// off until they turn it on, and `None` when History cannot say (it
    /// never opened, or the read failed), which a caller must not take as
    /// off, since off lets kept recordings go.
    pub fn meeting_keep_audio(&self) -> Option<bool> {
        let guard = self.0.lock().unwrap_or_else(|p| p.into_inner());
        let value = guard.as_ref()?.setting(MEETING_KEEP_AUDIO_SETTING).ok()?;
        Some(value.is_some_and(|v| v == "on"))
    }

    /// Keep live meetings' recordings after their pass, or stop keeping them.
    pub fn set_meeting_keep_audio(&self, on: bool) -> Result<(), CommandError> {
        self.set_setting(MEETING_KEEP_AUDIO_SETTING, if on { "on" } else { "" })
    }

    /// Whether speech models may run on the graphics card: not until the
    /// person turns it on, and not when nothing can be read.
    pub fn gpu_allowed(&self) -> bool {
        self.setting(GPU_ALLOWED_SETTING).as_deref() == Some("on")
    }

    /// Allow speech models on the graphics card, or stop allowing it.
    pub fn set_gpu_allowed(&self, allowed: bool) -> Result<(), CommandError> {
        self.set_setting(GPU_ALLOWED_SETTING, if allowed { "on" } else { "" })
    }

    /// The models whose first run on the graphics card has not returned
    /// yet (`gpu.rs`), in order, one entry per loaded instance. Empty when
    /// none, and when nothing can be read.
    pub fn gpu_fences(&self) -> Vec<String> {
        self.setting(GPU_TRIAL_SETTING)
            .unwrap_or_default()
            .split(',')
            .filter(|model| !model.is_empty())
            .map(str::to_string)
            .collect()
    }

    /// Keep the open fences, replacing what was kept. An autocommitted
    /// write: once this returns the row is in the database's write-ahead
    /// log, which a crash of this process does not lose. The log is synced
    /// at each commit too (SQLite's default `synchronous = FULL`, which
    /// libsqlite3-sys 0.41's bundled build leaves as it is), so an OS crash
    /// or power loss does not lose it either.
    pub fn set_gpu_fences(&self, open: &[String]) -> Result<(), CommandError> {
        self.set_setting(GPU_TRIAL_SETTING, &open.join(","))
    }

    /// Keep that Macalla turned the graphics card off itself, and why
    /// (`gpu.rs` names the reasons), for the Models page to say once.
    pub fn set_gpu_switched_back(&self, reason: &str) -> Result<(), CommandError> {
        self.set_setting(GPU_SWITCHED_BACK_SETTING, reason)
    }

    /// Why Macalla turned the graphics card off itself, if it has not said
    /// so yet, clearing it: given once per switch-back. A clear that fails is
    /// logged, and the sentence may show again.
    pub fn take_gpu_switched_back(&self) -> Option<String> {
        let reason = self
            .setting(GPU_SWITCHED_BACK_SETTING)
            .filter(|r| !r.is_empty())?;
        if let Err(error) = self.set_setting(GPU_SWITCHED_BACK_SETTING, "") {
            tracing::warn!(%error, "could not clear the graphics card switch-back");
        }
        Some(reason)
    }

    /// How many starts on the graphics card in a row have not ended
    /// cleanly so far (`gpu.rs`). None when unset or unreadable.
    pub fn gpu_unclean_starts(&self) -> u32 {
        self.setting(GPU_UNCLEAN_STARTS_SETTING)
            .and_then(|count| count.parse().ok())
            .unwrap_or(0)
    }

    /// Keep that count, durably, as the fences are.
    pub fn set_gpu_unclean_starts(&self, count: u32) -> Result<(), CommandError> {
        self.set_setting(GPU_UNCLEAN_STARTS_SETTING, &count.to_string())
    }

    /// Turn the model's own clean transcript on or off.
    pub fn set_clean_transcript_choice(&self, on: bool) -> Result<(), CommandError> {
        let mut guard = self.0.lock().unwrap_or_else(|p| p.into_inner());
        let Some(store) = guard.as_mut() else {
            return Err(HISTORY_OFF_CHOICE.into());
        };
        Ok(store.set_setting(CLEAN_TRANSCRIPT_SETTING, if on { "on" } else { "" })?)
    }

    /// The meeting pill's remembered top on one screen, kept under `key`
    /// (`pill_place::setting_key`), or `None` until it is dragged there.
    pub fn pill_top(&self, key: &str) -> Option<f64> {
        let guard = self.0.lock().unwrap_or_else(|p| p.into_inner());
        let stored = guard.as_ref()?.setting(key).ok().flatten()?;
        crate::pill_place::parse_top(&stored)
    }

    /// Remember the meeting pill's top on one screen.
    pub fn set_pill_top(&self, key: &str, top: f64) -> Result<(), CommandError> {
        let mut guard = self.0.lock().unwrap_or_else(|p| p.into_inner());
        let Some(store) = guard.as_mut() else {
            return Err(HISTORY_OFF_CHOICE.into());
        };
        Ok(store.set_setting(key, &top.to_string())?)
    }

    /// Whether the person skipped the speaker separation download on the
    /// setup checklist. Not skipped until they do.
    pub fn separation_skipped(&self) -> bool {
        let guard = self.0.lock().unwrap_or_else(|p| p.into_inner());
        guard
            .as_ref()
            .and_then(|store| store.setting(SEPARATION_SKIPPED_SETTING).ok().flatten())
            .is_some_and(|v| v == "on")
    }

    /// Whether this is the Meetings step's first showing, marking it shown:
    /// true once ever, false from then on. Checked and written in one lock.
    pub fn take_separation_offer(&self) -> Result<bool, CommandError> {
        let mut guard = self.0.lock().unwrap_or_else(|p| p.into_inner());
        let Some(store) = guard.as_mut() else {
            return Err(HISTORY_OFF_CHOICE.into());
        };
        if store.setting(SEPARATION_OFFERED_SETTING)?.as_deref() == Some("on") {
            return Ok(false);
        }
        store.set_setting(SEPARATION_OFFERED_SETTING, "on")?;
        Ok(true)
    }

    /// A setting kept in the history file's `meta` table under `key`, for a
    /// module that owns its own keys, or `None` when it was never set (or
    /// History is off).
    pub fn setting(&self, key: &str) -> Option<String> {
        let guard = self.0.lock().unwrap_or_else(|p| p.into_inner());
        guard.as_ref()?.setting(key).ok().flatten()
    }

    /// Keep `value` under `key`; see [`HistoryHandle::setting`].
    pub fn set_setting(&self, key: &str, value: &str) -> Result<(), CommandError> {
        let mut guard = self.0.lock().unwrap_or_else(|p| p.into_inner());
        let Some(store) = guard.as_mut() else {
            return Err(HISTORY_OFF_CHOICE.into());
        };
        Ok(store.set_setting(key, value)?)
    }

    /// Skip the speaker separation download on the setup checklist, or take
    /// the skip back.
    pub fn set_separation_skipped(&self, skipped: bool) -> Result<(), CommandError> {
        let mut guard = self.0.lock().unwrap_or_else(|p| p.into_inner());
        let Some(store) = guard.as_mut() else {
            return Err(HISTORY_OFF_CHOICE.into());
        };
        Ok(store.set_setting(SEPARATION_SKIPPED_SETTING, if skipped { "on" } else { "" })?)
    }

    /// Set how long an idle local engine stays loaded: one of
    /// [`UNLOAD_CHOICES`]. An unknown value is refused rather than stored, so
    /// a bad call cannot leave the loop reading a garbage timeout.
    pub fn set_unload_choice(&self, value: &str) -> Result<(), CommandError> {
        if !UNLOAD_OPTIONS.iter().any(|(v, _)| *v == value) {
            return Err(format!("not an unload choice: {value:?}").into());
        }
        let mut guard = self.0.lock().unwrap_or_else(|p| p.into_inner());
        let Some(store) = guard.as_mut() else {
            return Err(HISTORY_OFF_CHOICE.into());
        };
        Ok(store.set_setting(UNLOAD_SETTING, value)?)
    }

    /// The push-to-talk shortcut the person chose, as text, or `None` until
    /// they choose one. Beside the microphone choice, for the same reason.
    pub fn shortcut_choice(&self) -> Option<String> {
        let guard = self.0.lock().unwrap_or_else(|p| p.into_inner());
        let store = guard.as_ref()?;
        store
            .setting(SHORTCUT_SETTING)
            .ok()
            .flatten()
            .filter(|text| !text.is_empty())
    }

    pub fn set_shortcut_choice(&self, text: &str) -> Result<(), CommandError> {
        let mut guard = self.0.lock().unwrap_or_else(|p| p.into_inner());
        let Some(store) = guard.as_mut() else {
            return Err(HISTORY_OFF_CHOICE.into());
        };
        Ok(store.set_setting(SHORTCUT_SETTING, text)?)
    }

    /// The cloud transcription provider chosen, and its model where one
    /// applies, or `None` when dictations run on the local engine alone.
    pub fn cloud_choice(&self) -> Option<CloudChoice> {
        let guard = self.0.lock().unwrap_or_else(|p| p.into_inner());
        let store = guard.as_ref()?;
        let provider = store.setting(CLOUD_PROVIDER_SETTING).ok().flatten()?;
        if provider.is_empty() {
            return None;
        }
        let model = store
            .setting(CLOUD_MODEL_SETTING)
            .ok()
            .flatten()
            .filter(|m| !m.is_empty());
        Some(CloudChoice { provider, model })
    }

    /// Dictate through `provider` from now on, with `model` where the
    /// provider needs one (OpenRouter).
    pub fn set_cloud_choice(
        &self,
        provider: &str,
        model: Option<&str>,
    ) -> Result<(), CommandError> {
        let mut guard = self.0.lock().unwrap_or_else(|p| p.into_inner());
        let Some(store) = guard.as_mut() else {
            return Err(HISTORY_OFF_CHOICE.into());
        };
        store.set_setting(PENDING_ENGINE_SETTING, "")?;
        store.set_setting(CLOUD_PROVIDER_SETTING, provider)?;
        Ok(store.set_setting(CLOUD_MODEL_SETTING, model.unwrap_or(""))?)
    }

    /// The cleanup choice in force: `Off` before anyone has chosen, or when
    /// history is off (there is nowhere to have kept a different answer).
    pub fn cleanup_choice(&self) -> CleanupChoice {
        // A stored choice that cannot be read (from a later shape, or
        // damaged) cleans nothing rather than guessing at a pool.
        self.cleanup_choice_as_stored()
            .unwrap_or(CleanupChoice::Off)
    }

    /// [`HistoryHandle::cleanup_choice`], but `None` when what is stored is
    /// not a choice at all -- a pool that cannot be parsed, or a kind this
    /// build does not know -- so a caller comparing a new choice with the
    /// stored one never takes a damaged row for `Off` and skips rewriting it.
    pub fn cleanup_choice_as_stored(&self) -> Option<CleanupChoice> {
        let guard = self.0.lock().unwrap_or_else(|p| p.into_inner());
        let Some(store) = guard.as_ref() else {
            return Some(CleanupChoice::Off);
        };
        match store
            .setting(CLEANUP_KIND_SETTING)
            .ok()
            .flatten()
            .as_deref()
        {
            None | Some("") => Some(CleanupChoice::Off),
            Some("apple-intelligence") => Some(CleanupChoice::AppleIntelligence),
            Some("server") => Some(CleanupChoice::Server {
                address: store
                    .setting(CLEANUP_ADDRESS_SETTING)
                    .ok()
                    .flatten()
                    .unwrap_or_default(),
                model: store
                    .setting(CLEANUP_MODEL_SETTING)
                    .ok()
                    .flatten()
                    .unwrap_or_default(),
            }),
            Some("pool") => store
                .setting(CLEANUP_POOL_SETTING)
                .ok()
                .flatten()
                .and_then(|json| serde_json::from_str::<Vec<PoolEntry>>(&json).ok())
                .map(|models| CleanupChoice::Pool { models }),
            Some(_) => None,
        }
    }

    /// Store `kind` and `pool` as they are, unchecked, for tests of a
    /// damaged stored choice.
    #[cfg(test)]
    pub(crate) fn set_raw_cleanup_for_test(&self, kind: &str, pool: &str) {
        let mut guard = self.0.lock().unwrap_or_else(|p| p.into_inner());
        let store = guard.as_mut().expect("an open store");
        store.set_setting(CLEANUP_KIND_SETTING, kind).unwrap();
        store.set_setting(CLEANUP_POOL_SETTING, pool).unwrap();
    }

    /// A handle whose store never opened, as when History fails at start.
    #[cfg(test)]
    pub(crate) fn unopened_for_test() -> Self {
        Self(Arc::new(Mutex::new(None)))
    }

    /// Tidy with `choice` from now on. One lock, four settings written
    /// together, so a read landing mid-write can never see a `"server"` or
    /// `"pool"` kind with the previous choice's address, model or pool still
    /// in place.
    pub fn set_cleanup_choice(&self, choice: &CleanupChoice) -> Result<(), CommandError> {
        let pool = match choice {
            CleanupChoice::Pool { models } => {
                serde_json::to_string(models).or_say("That Enhancement pool could not be saved.")?
            }
            _ => String::new(),
        };
        let mut guard = self.0.lock().unwrap_or_else(|p| p.into_inner());
        let Some(store) = guard.as_mut() else {
            return Err(HISTORY_OFF_CHOICE.into());
        };
        let (kind, address, model) = match choice {
            CleanupChoice::Off => ("", "", ""),
            CleanupChoice::AppleIntelligence => ("apple-intelligence", "", ""),
            CleanupChoice::Server { address, model } => {
                ("server", address.as_str(), model.as_str())
            }
            CleanupChoice::Pool { .. } => ("pool", "", ""),
        };
        store.set_setting(CLEANUP_KIND_SETTING, kind)?;
        store.set_setting(CLEANUP_ADDRESS_SETTING, address)?;
        store.set_setting(CLEANUP_MODEL_SETTING, model)?;
        Ok(store.set_setting(CLEANUP_POOL_SETTING, &pool)?)
    }

    /// The notes model summaries use, or `None` when they use the cleanup
    /// choice: before anyone chose one, after it was cleared, or when
    /// History is off.
    pub fn notes_model_choice(&self) -> Option<NotesModelChoice> {
        let guard = self.0.lock().unwrap_or_else(|p| p.into_inner());
        let store = guard.as_ref()?;
        let read = |key| store.setting(key).ok().flatten().unwrap_or_default();
        let (address, model) = (read(NOTES_ADDRESS_SETTING), read(NOTES_MODEL_SETTING));
        (!address.is_empty() && !model.is_empty()).then_some(NotesModelChoice { address, model })
    }

    /// Write summaries with `choice` from now on, or with the cleanup choice
    /// again for `None`. Both settings in one lock, so a read never pairs one
    /// choice's address with another's model.
    pub fn set_notes_model_choice(
        &self,
        choice: Option<&NotesModelChoice>,
    ) -> Result<(), CommandError> {
        let mut guard = self.0.lock().unwrap_or_else(|p| p.into_inner());
        let Some(store) = guard.as_mut() else {
            return Err(HISTORY_OFF_CHOICE.into());
        };
        let (address, model) = choice.map_or(("", ""), |c| (c.address.as_str(), c.model.as_str()));
        store.set_setting(NOTES_ADDRESS_SETTING, address)?;
        Ok(store.set_setting(NOTES_MODEL_SETTING, model)?)
    }

    /// The rule in force, as its stored form.
    pub fn retention(&self) -> Result<Retention, CommandError> {
        let guard = self.0.lock().unwrap_or_else(|p| p.into_inner());
        let Some(store) = guard.as_ref() else {
            return Err(HISTORY_OFF.into());
        };
        Ok(history::retention_of(store)?)
    }

    /// Whether a dictation that finishes now would be kept: History is on,
    /// under any rule but "Not at all". False when the store could not be
    /// opened, or its rule not read, since nothing could be kept then either.
    pub fn keeps_dictations(&self) -> bool {
        self.retention()
            .is_ok_and(|rule| !matches!(rule, Retention::Off))
    }

    /// Change the rule and apply it at once, as after a dictation: a shorter
    /// rule takes effect immediately, and "until quit" keeps this session's
    /// rows until it quits.
    pub fn set_retention(&self, retention: Retention) -> Result<(), CommandError> {
        {
            let mut guard = self.0.lock().unwrap_or_else(|p| p.into_inner());
            let Some(store) = guard.as_mut() else {
                return Err(HISTORY_OFF_CHOICE.into());
            };
            store.set_setting(Retention::SETTING, &retention.to_string())?;
        }
        self.purge(Moment::AfterDictation);
        Ok(())
    }

    pub fn list(&self, limit: usize) -> Result<Vec<HistoryItem>, CommandError> {
        let guard = self.0.lock().unwrap_or_else(|p| p.into_inner());
        let Some(store) = guard.as_ref() else {
            return Err(HISTORY_OFF.into());
        };
        let entries = store.list(limit)?;
        Ok(entries
            .into_iter()
            .map(|e| HistoryItem {
                id: e.id,
                ts_ms: e.ts_ms,
                text: e.enhanced,
                raw: e.raw,
                send_again: false,
            })
            .collect())
    }

    pub fn text_of(&self, id: i64) -> Result<Option<String>, CommandError> {
        let guard = self.0.lock().unwrap_or_else(|p| p.into_inner());
        let Some(store) = guard.as_ref() else {
            return Err(HISTORY_OFF.into());
        };
        Ok(store.get(id)?.map(|e| e.enhanced))
    }

    pub fn delete(&self, id: i64) -> Result<(), CommandError> {
        let mut guard = self.0.lock().unwrap_or_else(|p| p.into_inner());
        let Some(store) = guard.as_mut() else {
            return Err(HISTORY_OFF.into());
        };
        Ok(store.delete(id)?)
    }
}

/// [`SqliteHistory::replace_entry`] for `row`. A test can make it fail as an
/// SQLite error would ([`HistoryHandle::fail_replaces_for_test`]), which no
/// real input can, before anything is written.
fn replace_in(
    store: &mut SqliteHistory,
    row: Recorded,
    entry: &history::NewEntry,
) -> macalla_core::Result<bool> {
    #[cfg(test)]
    if REPLACE_FAILS.with(std::cell::Cell::get) {
        return Err(macalla_core::Error::History(
            "made to fail by a test".into(),
        ));
    }
    store.replace_entry(row.id, row.ts_ms, entry)
}

#[cfg(test)]
thread_local! {
    /// Set by [`HistoryHandle::fail_replaces_for_test`]. Per thread, so tests
    /// running alongside are not affected.
    static REPLACE_FAILS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

#[cfg(test)]
impl HistoryHandle {
    /// Make every replace on this thread fail as an SQLite error would, or
    /// stop doing so.
    pub(crate) fn fail_replaces_for_test(fail: bool) {
        REPLACE_FAILS.with(|fails| fails.set(fail));
    }
}

/// Offer Send again on the row whose recording the session holds, and on no
/// other. Matched on the time as well as the id, because a row that took a
/// deleted row's id is another dictation. `held` is
/// [`crate::dictation::Dictator::held_row`].
pub fn offer_send_again(items: &mut [HistoryItem], held: Option<Recorded>) {
    for item in items {
        item.send_again = held.is_some_and(|row| row.id == item.id && row.ts_ms == item.ts_ms);
    }
}

/// How a stored engine id is read as the engine to run now.
pub(crate) type Resolve<'a> = &'a dyn Fn(&str) -> String;

/// The engine to run now for stored engine id `id`, by the machine's model
/// store: one whose model the catalogue replaced keeps running while its
/// file is whole and its replacement's is not, and is the replacement from
/// the moment that is downloaded
/// (`macalla_engines::models::current_engine_in`). The store is looked at
/// only for a replaced id.
fn shared_engine(id: &str) -> String {
    macalla_engines::models::current_engine_in(id, &macalla_engines::models::Store::shared())
        .to_string()
}

/// The engine id stored under `key`, read through `resolve`. Mapped on
/// every read rather than rewritten once: there is no migration to run,
/// order or record, a store that cannot be written still reads right, the
/// same stored value follows the model files as they change, and the value
/// as the person chose it stays where it was. History rows keep the engine
/// that produced them; only these settings are read this way.
fn stored_engine(
    store: &SqliteHistory,
    key: &str,
    resolve: Resolve<'_>,
) -> macalla_core::Result<Option<String>> {
    Ok(store.setting(key)?.map(|id| resolve(&id)))
}

/// Settings only a person's own choice writes. Any one stored, even empty
/// (the device card's way of storing the system default), means this
/// install was used before.
const USER_STATE_SETTINGS: &[&str] = &[
    ENGINE_SETTING,
    DEVICE_SETTING,
    SHORTCUT_SETTING,
    Retention::SETTING,
    CLOUD_PROVIDER_SETTING,
    CLEANUP_KIND_SETTING,
    UNLOAD_SETTING,
    CLEAN_TRANSCRIPT_SETTING,
];

/// Mark the Meetings step's one automatic start as had when this install
/// was used before: the store holds a kept dictation or a choice in
/// [`USER_STATE_SETTINGS`], or an engine's model is already on disk
/// (`engine_model_installed`). The start belongs to the first onboarding
/// only, and someone who used Macalla before the step existed has had
/// theirs; a checklist that comes back for them (a permission reset) must
/// not start a download by itself. An empty store is left as it is.
///
/// It errs toward not downloading: a reinstall that wiped Macalla's data
/// but kept its permission grants can be marked as used on its second
/// launch, and then waits for the step's Download button. That is accepted.
fn mark_existing_install(
    store: &mut SqliteHistory,
    engine_model_installed: &dyn Fn() -> bool,
) -> macalla_core::Result<()> {
    if store.setting(SEPARATION_OFFERED_SETTING)?.is_some() {
        return Ok(());
    }
    let mut used = !store.list(1)?.is_empty();
    for key in USER_STATE_SETTINGS {
        used = used || store.setting(key)?.is_some();
    }
    // Last: the only check that looks outside the store.
    used = used || engine_model_installed();
    if used {
        store.set_setting(SEPARATION_OFFERED_SETTING, "on")?;
    }
    Ok(())
}

/// Whether any engine's model is installed in the shared model store. The
/// speaker separation model does not count: the Meetings step never starts
/// its download when it is already here.
fn engine_model_installed() -> bool {
    use macalla_engines::models::{Store, REPLACED};
    engine_model_installed_in(&Store::shared(), REPLACED)
}

/// [`engine_model_installed`] for `store`: a catalogue engine's model, or a
/// replaced one's (`replaced`) left from before, whole.
fn engine_model_installed_in(
    store: &macalla_engines::models::Store,
    replaced: &[macalla_engines::models::Replaced],
) -> bool {
    use macalla_engines::models::{self, ModelStatus, Purpose};
    models::catalogue()
        .iter()
        .chain(replaced.iter().map(|r| &r.old))
        .filter(|spec| spec.purpose() == Purpose::Transcription)
        .any(|spec| matches!(store.status(spec), ModelStatus::Installed(_)))
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use macalla_core::block::{Block, Document};
    use macalla_core::latency;
    use macalla_core::stt::Transcript;

    fn dictation(text: &str) -> Dictation {
        let t = Transcript {
            text: text.to_string(),
            is_final: true,
            start_ms: 0,
            end_ms: 500,
        };
        Dictation {
            document: Document::new(vec![Block::Paragraph {
                text: text.to_string(),
            }]),
            transcripts: vec![t],
            timing: latency::Dictation::default(),
            device: "Fake Microphone".into(),
            device_fault: None,
            engine_fault: None,
            stream_warnings: 0,
            heard_speech: None,
            cloud: None,
            local_document: None,
            front_app: None,
            late_cleanup: None,
            enhancement: None,
            discarded: false,
        }
    }

    fn handle() -> HistoryHandle {
        HistoryHandle::from_store(SqliteHistory::in_memory().unwrap())
    }

    #[test]
    fn the_pills_top_is_remembered_per_screen() {
        let h = handle();
        assert_eq!(h.pill_top("pill_top:A@1512x982"), None);
        h.set_pill_top("pill_top:A@1512x982", 312.5).unwrap();
        h.set_pill_top("pill_top:B@2560x1440", 90.0).unwrap();
        assert_eq!(h.pill_top("pill_top:A@1512x982"), Some(312.5));
        assert_eq!(h.pill_top("pill_top:B@2560x1440"), Some(90.0));
        h.set_pill_top("pill_top:A@1512x982", 40.0).unwrap();
        assert_eq!(h.pill_top("pill_top:A@1512x982"), Some(40.0));
    }

    #[test]
    fn the_pills_top_is_not_kept_without_a_store() {
        let h = HistoryHandle::unopened_for_test();
        assert_eq!(h.pill_top("pill_top:A@1512x982"), None);
        assert!(h.set_pill_top("pill_top:A@1512x982", 1.0).is_err());
    }

    #[test]
    fn the_separation_skip_is_off_until_set_and_can_be_taken_back() {
        let h = handle();
        assert!(!h.separation_skipped());
        h.set_separation_skipped(true).unwrap();
        assert!(h.separation_skipped());
        h.set_separation_skipped(false).unwrap();
        assert!(!h.separation_skipped());
    }

    #[test]
    fn meeting_recordings_are_not_kept_until_turned_on_and_can_be_turned_off() {
        let h = handle();
        assert_eq!(h.setting("meeting_keep_audio"), None, "never set");
        assert_eq!(h.meeting_keep_audio(), Some(false));
        h.set_meeting_keep_audio(true).unwrap();
        assert_eq!(h.meeting_keep_audio(), Some(true));
        assert_eq!(h.setting("meeting_keep_audio").as_deref(), Some("on"));
        h.set_meeting_keep_audio(false).unwrap();
        assert_eq!(h.meeting_keep_audio(), Some(false));
        assert!(HistoryHandle::unopened_for_test()
            .set_meeting_keep_audio(true)
            .is_err());
        assert_eq!(
            HistoryHandle::unopened_for_test().meeting_keep_audio(),
            None,
            "a History that cannot say is not off"
        );
    }

    #[test]
    fn the_graphics_card_is_not_used_until_turned_on_and_can_be_turned_off_again() {
        let h = handle();
        assert_eq!(h.setting("gpu_allowed"), None, "never set");
        assert!(!h.gpu_allowed());
        h.set_gpu_allowed(true).unwrap();
        assert!(h.gpu_allowed());
        assert_eq!(h.setting("gpu_allowed").as_deref(), Some("on"));
        h.set_gpu_allowed(false).unwrap();
        assert!(!h.gpu_allowed());
        let unopened = HistoryHandle::unopened_for_test();
        assert!(unopened.set_gpu_allowed(true).is_err());
        assert!(
            !unopened.gpu_allowed(),
            "nothing stored reads as not allowed"
        );
    }

    #[test]
    fn the_graphics_card_fences_are_kept_as_a_list() {
        let h = handle();
        assert!(h.gpu_fences().is_empty(), "never set");
        h.set_gpu_fences(&["nemotron-3-diarization".into(), "parakeet".into()])
            .unwrap();
        assert_eq!(h.gpu_fences(), ["nemotron-3-diarization", "parakeet"]);
        assert_eq!(
            h.setting("gpu_trial").as_deref(),
            Some("nemotron-3-diarization,parakeet")
        );
        h.set_gpu_fences(&[]).unwrap();
        assert!(h.gpu_fences().is_empty());
        h.set_setting("gpu_trial", "pending").unwrap();
        assert_eq!(
            h.gpu_fences(),
            ["pending"],
            "an earlier build's marker is open too"
        );
        let unopened = HistoryHandle::unopened_for_test();
        assert!(
            unopened.set_gpu_fences(&["parakeet".into()]).is_err(),
            "a fence that cannot be kept says so"
        );
        assert!(unopened.gpu_fences().is_empty());
    }

    /// The fences are there for a process that never closed its store: one
    /// that crashed. The first handle is leaked, not dropped, so SQLite never
    /// closes or checkpoints it, and the second reads what the first wrote.
    #[test]
    fn the_graphics_card_fences_outlive_a_process_that_never_closed_its_store() {
        let dir = std::env::temp_dir().join(format!(
            "macalla-gpu-trial-{}-{}",
            std::process::id(),
            now_ms()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(FILE_NAME);
        let crashed = HistoryHandle::from_store(SqliteHistory::open(&path).unwrap());
        crashed.set_gpu_allowed(true).unwrap();
        crashed.set_gpu_fences(&["parakeet".into()]).unwrap();
        std::mem::forget(crashed);
        let next = HistoryHandle::from_store(SqliteHistory::open(&path).unwrap());
        assert!(next.gpu_allowed());
        assert_eq!(next.gpu_fences(), ["parakeet"]);
        drop(next);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_graphics_card_switch_back_is_said_once_with_its_reason() {
        let h = handle();
        assert_eq!(h.take_gpu_switched_back(), None, "never switched back");
        h.set_gpu_switched_back("unclean").unwrap();
        assert_eq!(h.take_gpu_switched_back().as_deref(), Some("unclean"));
        assert_eq!(h.take_gpu_switched_back(), None, "said once");
        assert_eq!(
            HistoryHandle::unopened_for_test().take_gpu_switched_back(),
            None
        );
    }

    #[test]
    fn the_unclean_starts_on_the_graphics_card_are_counted() {
        let h = handle();
        assert_eq!(h.gpu_unclean_starts(), 0, "never set");
        h.set_gpu_unclean_starts(2).unwrap();
        assert_eq!(h.gpu_unclean_starts(), 2);
        assert_eq!(h.setting("gpu_unclean_starts").as_deref(), Some("2"));
        h.set_setting("gpu_unclean_starts", "x").unwrap();
        assert_eq!(h.gpu_unclean_starts(), 0, "unreadable reads as none");
        assert!(HistoryHandle::unopened_for_test()
            .set_gpu_unclean_starts(1)
            .is_err());
    }

    #[test]
    fn the_separation_offer_is_taken_once_ever() {
        let h = handle();
        assert!(h.take_separation_offer().unwrap());
        assert!(!h.take_separation_offer().unwrap());
        assert!(!h.take_separation_offer().unwrap());
    }

    #[test]
    fn an_install_with_an_earlier_dictation_never_has_the_first_offer() {
        let mut store = SqliteHistory::in_memory().unwrap();
        store
            .record(entry_from(&dictation("before"), "apple-speech", now_ms()))
            .unwrap();
        let h = HistoryHandle::from_store(store);
        assert!(!h.take_separation_offer().unwrap());
    }

    #[test]
    fn an_install_with_a_stored_choice_never_has_the_first_offer() {
        for key in [
            ENGINE_SETTING,
            DEVICE_SETTING,
            SHORTCUT_SETTING,
            Retention::SETTING,
            CLOUD_PROVIDER_SETTING,
            CLEANUP_KIND_SETTING,
            UNLOAD_SETTING,
            CLEAN_TRANSCRIPT_SETTING,
        ] {
            let mut store = SqliteHistory::in_memory().unwrap();
            // Empty counts: it is how the device card stores the default.
            store.set_setting(key, "").unwrap();
            let h = HistoryHandle::from_store(store);
            assert!(!h.take_separation_offer().unwrap(), "{key}");
        }
    }

    #[test]
    fn an_install_with_an_engine_model_on_disk_never_has_the_first_offer() {
        let store = SqliteHistory::in_memory().unwrap();
        let h = HistoryHandle::from_store_with(store, &|| true);
        assert!(!h.take_separation_offer().unwrap());
        let store = SqliteHistory::in_memory().unwrap();
        let h = HistoryHandle::from_store_with(store, &|| false);
        assert!(
            h.take_separation_offer().unwrap(),
            "nothing on disk: a fresh install"
        );
    }

    #[test]
    fn a_fresh_install_has_the_first_offer_once_even_after_choosing() {
        let h = handle();
        h.choose_local("apple-speech").unwrap();
        assert!(h.take_separation_offer().unwrap());
        assert!(!h.take_separation_offer().unwrap());
    }

    #[test]
    fn a_pending_engine_is_kept_and_chosen_once_when_its_own_model_lands() {
        let h = handle();
        assert_eq!(h.pending_engine(), None);
        h.set_pending_engine("parakeet").unwrap();
        assert_eq!(h.pending_engine().as_deref(), Some("parakeet"));
        assert!(
            !h.choose_pending("whisper").unwrap(),
            "another model landed"
        );
        assert_eq!(h.engine_choice(), None);
        assert!(h.choose_pending("parakeet").unwrap());
        assert_eq!(h.engine_choice().as_deref(), Some("parakeet"));
        assert_eq!(h.pending_engine(), None);
        assert!(!h.choose_pending("parakeet").unwrap(), "chosen once");
        assert!(
            !h.choose_pending("").unwrap(),
            "no engine runs on that model"
        );
    }

    #[test]
    fn a_pending_engine_outlives_the_handle_that_set_it() {
        let dir = std::env::temp_dir().join(format!(
            "macalla-pending-{}-{}",
            std::process::id(),
            now_ms()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(FILE_NAME);
        HistoryHandle::from_store(SqliteHistory::open(&path).unwrap())
            .set_pending_engine("parakeet")
            .unwrap();
        let later = HistoryHandle::from_store(SqliteHistory::open(&path).unwrap());
        assert_eq!(later.pending_engine().as_deref(), Some("parakeet"));
        assert!(later.choose_pending("parakeet").unwrap());
        drop(later);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn any_other_choice_clears_the_pending_engine_so_a_late_landing_changes_nothing() {
        let h = handle();
        h.set_pending_engine("parakeet").unwrap();
        h.choose_local("apple-speech").unwrap();
        assert_eq!(h.pending_engine(), None);
        assert!(!h.choose_pending("parakeet").unwrap());
        assert_eq!(h.engine_choice().as_deref(), Some("apple-speech"));

        h.set_pending_engine("parakeet").unwrap();
        h.set_cloud_choice("openai", None).unwrap();
        assert_eq!(h.pending_engine(), None);
    }

    /// The raw value stored under `key`, as written.
    fn stored(h: &HistoryHandle, key: &str) -> Option<String> {
        let guard = h.0.lock().unwrap();
        guard.as_ref().unwrap().setting(key).unwrap()
    }

    #[test]
    fn a_stored_choice_of_a_replaced_model_runs_it_until_its_replacement_is_here() {
        let (table, store, dir) = crate::models::small_replaced("history-replaced");
        let (old, by) = (&table[0].old, &table[0].by);
        let resolve =
            |id: &str| macalla_engines::models::current_engine_among(id, &store, table).to_string();
        let h = handle();
        h.choose_local("whisper-medium").unwrap();
        // No file of either: the replacement, which needs its download.
        assert_eq!(
            h.engine_choice_with(&resolve).as_deref(),
            Some("whisper-large-v3-turbo")
        );
        std::fs::write(store.path_for(old), vec![0u8; old.bytes as usize]).unwrap();
        assert_eq!(
            h.engine_choice_with(&resolve).as_deref(),
            Some("whisper-medium"),
            "kept running"
        );
        std::fs::write(store.path_for(by), vec![0u8; by.bytes as usize]).unwrap();
        assert_eq!(
            h.engine_choice_with(&resolve).as_deref(),
            Some("whisper-large-v3-turbo")
        );
        assert_eq!(
            stored(&h, ENGINE_SETTING).as_deref(),
            Some("whisper-medium"),
            "never rewritten"
        );
        // Any other engine id reads as itself.
        h.choose_local("whisper-medium.en").unwrap();
        assert_eq!(
            h.engine_choice_with(&resolve).as_deref(),
            Some("whisper-medium.en")
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_replaced_model_left_waiting_waits_as_its_replacement() {
        let (table, store, dir) = crate::models::small_replaced("history-pending");
        let resolve =
            |id: &str| macalla_engines::models::current_engine_among(id, &store, table).to_string();
        let h = handle();
        h.set_pending_engine("whisper-medium").unwrap();
        assert_eq!(
            h.pending_engine_with(&resolve).as_deref(),
            Some("whisper-large-v3-turbo")
        );
        assert!(h
            .choose_pending_with("whisper-large-v3-turbo", &resolve)
            .unwrap());
        assert_eq!(
            h.engine_choice_with(&resolve).as_deref(),
            Some("whisper-large-v3-turbo")
        );
        assert_eq!(h.pending_engine_with(&resolve), None);

        h.set_pending_engine("whisper-medium").unwrap();
        h.forget_pending_with("whisper-large-v3-turbo", &resolve)
            .unwrap();
        assert_eq!(h.pending_engine_with(&resolve), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_leftover_replaced_model_file_counts_as_an_engine_model_on_disk() {
        let (table, store, dir) = crate::models::small_replaced("history-installed");
        assert!(!engine_model_installed_in(&store, table));
        let old = &table[0].old;
        std::fs::write(store.path_for(old), vec![0u8; old.bytes as usize]).unwrap();
        assert!(engine_model_installed_in(&store, table));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_dictation_kept_under_a_replaced_model_keeps_its_engine() {
        let h = handle();
        h.record(&dictation("before"), "whisper-medium");
        let engines: Vec<String> = h.entries_for_test().into_iter().map(|e| e.engine).collect();
        assert_eq!(engines, ["whisper-medium"]);
    }

    #[test]
    fn forgetting_a_pending_engine_touches_only_that_engine() {
        let h = handle();
        h.set_pending_engine("parakeet").unwrap();
        h.forget_pending("whisper").unwrap();
        assert_eq!(h.pending_engine().as_deref(), Some("parakeet"));
        h.forget_pending("parakeet").unwrap();
        assert_eq!(h.pending_engine(), None);
    }

    #[test]
    fn a_recorded_dictation_is_listed_newest_first_with_its_text() {
        let h = handle();
        h.record(&dictation("first"), "fake");
        h.record(&dictation("second"), "fake");
        let items = h.list(10).unwrap();
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].text.trim(), "second");
        assert_eq!(items[0].raw, "second");
    }

    #[test]
    fn copy_reads_the_text_back_and_delete_removes_it() {
        let h = handle();
        h.record(&dictation("keep me"), "fake");
        let id = h.list(1).unwrap()[0].id;
        assert_eq!(h.text_of(id).unwrap().unwrap().trim(), "keep me");
        h.delete(id).unwrap();
        assert!(h.list(10).unwrap().is_empty());
        assert_eq!(h.text_of(id).unwrap(), None);
    }

    #[test]
    fn late_cleanup_replaces_the_row_it_was_recorded_as_and_no_other() {
        let h = handle();
        let row = h
            .record(&dictation("kubectl ran"), "fake")
            .expect("history keeps 30 days until someone chooses");
        let other = h.record(&dictation("another one"), "fake").unwrap();
        let cleaned = Document::new(vec![Block::Paragraph {
            text: "kubectl ran.".into(),
        }]);
        h.replace_document(row, &cleaned);
        assert_eq!(h.text_of(row.id).unwrap().as_deref(), Some("kubectl ran."));
        assert_eq!(h.text_of(other.id).unwrap().as_deref(), Some("another one"));

        // The same id recorded at another time is another dictation.
        h.delete(other.id).unwrap();
        let reused = h.record(&dictation("a third one"), "fake").unwrap();
        assert_eq!(reused.id, other.id, "the id was given out again");
        h.replace_document(
            Recorded {
                ts_ms: reused.ts_ms.wrapping_sub(1),
                ..reused
            },
            &cleaned,
        );
        assert_eq!(
            h.text_of(reused.id).unwrap().as_deref(),
            Some("a third one")
        );

        h.set_retention(Retention::Off).unwrap();
        assert_eq!(
            h.record(&dictation("not kept"), "fake"),
            None,
            "no row, so nothing for late cleanup to replace"
        );
    }

    #[test]
    fn send_again_is_offered_on_the_held_row_and_no_other() {
        let h = handle();
        let failed = h.record(&dictation("what this Mac heard"), "fake").unwrap();
        h.record(&dictation("a later one"), "fake").unwrap();
        let offered = |held: Option<Recorded>| {
            let mut items = h.list(10).unwrap();
            offer_send_again(&mut items, held);
            items
                .into_iter()
                .filter(|item| item.send_again)
                .map(|item| item.id)
                .collect::<Vec<_>>()
        };
        assert_eq!(offered(Some(failed)), [failed.id]);
        assert!(offered(None).is_empty(), "nothing held, nothing offered");
        assert!(
            offered(Some(Recorded {
                ts_ms: failed.ts_ms.wrapping_sub(1),
                ..failed
            }))
            .is_empty(),
            "the same id at another time is another dictation"
        );
        assert!(
            h.list(10).unwrap().iter().all(|item| !item.send_again),
            "never offered by listing alone"
        );
    }

    #[test]
    fn forgetting_a_row_removes_that_dictation_and_never_the_one_that_took_its_id() {
        let h = handle();
        let first = h.record(&dictation("thrown away"), "fake").unwrap();
        h.forget(first);
        assert!(h.list(10).unwrap().is_empty());
        h.forget(first); // already gone: nothing to do, and no error

        let kept = h.record(&dictation("kept"), "fake").unwrap();
        assert_eq!(kept.id, first.id, "the id was given out again");
        h.forget(Recorded {
            ts_ms: kept.ts_ms.wrapping_sub(1),
            ..kept
        });
        assert_eq!(h.text_of(kept.id).unwrap().as_deref(), Some("kept"));
    }

    #[test]
    fn a_chosen_microphone_is_kept_and_going_back_to_the_default_forgets_it() {
        let h = handle();
        assert_eq!(h.device_choice(), None, "the default until someone chooses");
        h.set_device_choice(Some("USB Microphone")).unwrap();
        assert_eq!(h.device_choice().as_deref(), Some("USB Microphone"));
        h.set_device_choice(None).unwrap();
        assert_eq!(h.device_choice(), None);
    }

    #[test]
    fn a_chosen_shortcut_is_kept() {
        let h = handle();
        assert_eq!(
            h.shortcut_choice(),
            None,
            "the default until someone chooses"
        );
        h.set_shortcut_choice("Ctrl+Option+Space").unwrap();
        assert_eq!(h.shortcut_choice().as_deref(), Some("Ctrl+Option+Space"));
    }

    #[test]
    fn a_cloud_choice_is_kept_and_choosing_local_again_clears_it() {
        let h = handle();
        assert_eq!(
            h.cloud_choice(),
            None,
            "local until someone chooses a provider"
        );
        h.set_cloud_choice("elevenlabs", None).unwrap();
        assert_eq!(
            h.cloud_choice(),
            Some(CloudChoice {
                provider: "elevenlabs".to_string(),
                model: None,
            })
        );
        h.choose_local("apple-speech").unwrap();
        assert_eq!(h.cloud_choice(), None);
    }

    #[test]
    fn a_cloud_choice_with_a_model_keeps_the_model_too() {
        let h = handle();
        h.set_cloud_choice("openrouter", Some("openai/gpt-transcribe"))
            .unwrap();
        assert_eq!(
            h.cloud_choice(),
            Some(CloudChoice {
                provider: "openrouter".to_string(),
                model: Some("openai/gpt-transcribe".to_string()),
            })
        );
    }

    #[test]
    fn a_notes_model_is_unset_until_chosen_and_clearing_it_forgets_it() {
        let h = handle();
        assert_eq!(h.notes_model_choice(), None);
        let choice = NotesModelChoice {
            address: "http://localhost:11434".to_string(),
            model: "hf.co/unsloth/Qwen3.5-4B-GGUF:Q4_K_M".to_string(),
        };
        h.set_notes_model_choice(Some(&choice)).unwrap();
        assert_eq!(h.notes_model_choice(), Some(choice));
        // Its own keys: the cleanup choice is not touched.
        assert_eq!(h.cleanup_choice(), CleanupChoice::Off);
        h.set_notes_model_choice(None).unwrap();
        assert_eq!(h.notes_model_choice(), None);
    }

    #[test]
    fn a_notes_model_choice_and_a_cleanup_choice_are_kept_apart() {
        let h = handle();
        h.set_cleanup_choice(&CleanupChoice::Server {
            address: "http://localhost:11434".to_string(),
            model: "granite4.1:3b".to_string(),
        })
        .unwrap();
        let notes = NotesModelChoice {
            address: "http://192.0.2.10:11434".to_string(),
            model: "hf.co/google/gemma-4-E4B-it-qat-q4_0-gguf:latest".to_string(),
        };
        h.set_notes_model_choice(Some(&notes)).unwrap();
        assert_eq!(
            h.cleanup_choice(),
            CleanupChoice::Server {
                address: "http://localhost:11434".to_string(),
                model: "granite4.1:3b".to_string(),
            }
        );
        h.set_cleanup_choice(&CleanupChoice::Off).unwrap();
        assert_eq!(h.notes_model_choice(), Some(notes));
    }

    #[test]
    fn an_unopened_history_has_no_notes_model_and_cannot_keep_one() {
        let h = HistoryHandle::unopened_for_test();
        assert_eq!(h.notes_model_choice(), None);
        assert!(h.set_notes_model_choice(None).is_err());
    }

    #[test]
    fn a_cleanup_choice_is_off_until_someone_chooses() {
        let h = handle();
        assert_eq!(h.cleanup_choice(), CleanupChoice::Off);
    }

    #[test]
    fn a_cleanup_choice_round_trips_and_choosing_off_again_clears_it() {
        let h = handle();
        h.set_cleanup_choice(&CleanupChoice::AppleIntelligence)
            .unwrap();
        assert_eq!(h.cleanup_choice(), CleanupChoice::AppleIntelligence);

        h.set_cleanup_choice(&CleanupChoice::Server {
            address: "http://localhost:11434".to_string(),
            model: "granite4.1:3b".to_string(),
        })
        .unwrap();
        assert_eq!(
            h.cleanup_choice(),
            CleanupChoice::Server {
                address: "http://localhost:11434".to_string(),
                model: "granite4.1:3b".to_string(),
            }
        );

        h.set_cleanup_choice(&CleanupChoice::Off).unwrap();
        assert_eq!(h.cleanup_choice(), CleanupChoice::Off);
    }

    #[test]
    fn a_pool_choice_round_trips_in_ticked_order_and_another_choice_clears_it() {
        let entry = |provider: &str, model: &str| PoolEntry {
            provider: provider.to_string(),
            model: model.to_string(),
        };
        let h = handle();
        let pool = CleanupChoice::Pool {
            models: vec![
                entry("mistral", "mistral-test"),
                entry("openai", "gpt-test"),
            ],
        };
        h.set_cleanup_choice(&pool).unwrap();
        assert_eq!(h.cleanup_choice(), pool);

        h.set_cleanup_choice(&CleanupChoice::Server {
            address: "http://localhost:11434".to_string(),
            model: "granite4.1:3b".to_string(),
        })
        .unwrap();
        let stored_pool =
            h.0.lock()
                .unwrap()
                .as_ref()
                .unwrap()
                .setting(CLEANUP_POOL_SETTING)
                .unwrap()
                .unwrap_or_default();
        assert_eq!(stored_pool, "", "choosing a server clears the pool");

        h.set_cleanup_choice(&CleanupChoice::Pool {
            models: vec![entry("anthropic", "claude-test")],
        })
        .unwrap();
        assert_eq!(
            h.cleanup_choice(),
            CleanupChoice::Pool {
                models: vec![entry("anthropic", "claude-test")],
            }
        );
    }

    #[test]
    fn a_stored_pool_that_cannot_be_read_cleans_nothing() {
        let h = handle();
        {
            let mut guard = h.0.lock().unwrap();
            let store = guard.as_mut().unwrap();
            store.set_setting(CLEANUP_KIND_SETTING, "pool").unwrap();
            store.set_setting(CLEANUP_POOL_SETTING, "not json").unwrap();
        }
        assert_eq!(h.cleanup_choice(), CleanupChoice::Off);
    }

    #[test]
    fn a_cleanup_choice_survives_reopening_the_database() {
        let dir = std::env::temp_dir().join(format!(
            "macalla-desktop-history-cleanup-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let db_path = dir.join("history.sqlite");

        {
            let h = HistoryHandle::from_store(SqliteHistory::open(&db_path).unwrap());
            h.set_cleanup_choice(&CleanupChoice::Server {
                address: "http://localhost:11434".to_string(),
                model: "granite4.1:3b".to_string(),
            })
            .unwrap();
        }

        {
            let h = HistoryHandle::from_store(SqliteHistory::open(&db_path).unwrap());
            assert_eq!(
                h.cleanup_choice(),
                CleanupChoice::Server {
                    address: "http://localhost:11434".to_string(),
                    model: "granite4.1:3b".to_string(),
                }
            );
        }

        std::fs::remove_dir_all(&dir).expect("clean up the temp dir");
    }

    #[test]
    fn with_no_store_recording_is_silent_and_listing_says_why() {
        // Dictation must not fail because history could not open.
        let h = HistoryHandle(Arc::new(Mutex::new(None)));
        h.record(&dictation("lost"), "fake");
        let err = h.list(10).unwrap_err();
        assert_eq!(err.to_string(), HISTORY_OFF);
    }
}
