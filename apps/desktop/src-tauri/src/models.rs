// SPDX-License-Identifier: MIT
//! Model downloads for the Engine card: list, download with progress and
//! cancel, remove. Humble: the store and the download are the engines
//! crate's; this maps them to commands and events.

use crate::command_error::{CommandError, OrSay};
use crate::dictation::{Command, Dictator, MicrophoneOwner};
use crate::history::HistoryHandle;
use macalla_engines::models::{self, ModelStatus, Progress, Store};
use macalla_engines::registry::{self, Availability};
use macalla_session::separation::{LiveSeparation, WarmUp};
use serde::Serialize;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Instant;
use tauri::{AppHandle, Emitter, State, Wry};

/// The downloads in flight, by model id, each with its cancel flag, and the
/// gate around warm-up ([`WarmUpGate`]) so quitting can wait for one already
/// running rather than race it for the Metal buffers it opens.
#[derive(Clone, Default)]
pub struct Downloads {
    active: Arc<Mutex<HashMap<String, Arc<AtomicBool>>>>,
    warm_up: Arc<WarmUpGate>,
    /// The speaker separation model's last speed check, from the warm-up
    /// after its download or from [`separation_verdict`]. Cleared when the
    /// model is downloaded again or removed.
    verdict: Arc<Mutex<Option<LiveSeparation>>>,
}

/// Keeps a warm-up ([`models::warm`], which opens a model and drops it) from
/// starting once the app is quitting, and lets quitting wait for one already
/// under way: `models::warm` opens the same ggml engine dictation does, so a
/// live one at exit trips the same Metal assert
/// (`crates/macalla-engines/src/transcribe.rs`, `Worker`) freeing the
/// dictation thread's own model guards against.
#[derive(Default)]
struct WarmUpGate {
    state: Mutex<GateState>,
    changed: Condvar,
}

#[derive(Default)]
struct GateState {
    quitting: bool,
    warming: usize,
}

impl WarmUpGate {
    /// Count a warm-up starting, unless quitting has begun. Returns whether
    /// it may go ahead.
    fn enter(&self) -> bool {
        let mut state = self.state.lock().unwrap_or_else(|p| p.into_inner());
        if state.quitting {
            return false;
        }
        state.warming += 1;
        true
    }

    /// [`WarmUpGate::enter`], but only when no other warm-up is counted in,
    /// decided under the same lock, so nothing can enter between the look
    /// and the count.
    fn enter_alone(&self) -> bool {
        let mut state = self.state.lock().unwrap_or_else(|p| p.into_inner());
        if state.quitting || state.warming > 0 {
            return false;
        }
        state.warming += 1;
        true
    }

    /// A warm-up has ended, whichever way -- called only by
    /// [`WarmUpGuard`]'s drop. Wakes anything in [`WarmUpGate::wait_until`].
    fn leave(&self) {
        let mut state = self.state.lock().unwrap_or_else(|p| p.into_inner());
        state.warming = state.warming.saturating_sub(1);
        self.changed.notify_all();
    }

    /// Stop any further warm-up from starting, without waiting. The "set
    /// stop" half of the app's quit sequence, pulled apart from
    /// [`WarmUpGate::wait_until`] so every stop -- Files, the dictation
    /// thread, this gate -- goes out before anything waits on one.
    fn begin_quitting(&self) {
        self.state
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .quitting = true;
    }

    /// Wait until `deadline` for a warm-up already running -- as of
    /// whenever quitting began -- to finish. Returns whether it did.
    fn wait_until(&self, deadline: Instant) -> bool {
        let mut state = self.state.lock().unwrap_or_else(|p| p.into_inner());
        while state.warming > 0 {
            let Some(left) = deadline.checked_duration_since(Instant::now()) else {
                return false;
            };
            let (guard, timeout) = self
                .changed
                .wait_timeout(state, left)
                .unwrap_or_else(|p| p.into_inner());
            state = guard;
            if timeout.timed_out() && state.warming > 0 {
                return false;
            }
        }
        true
    }
}

/// A warm-up counted in ([`WarmUpGate::enter`]). Its drop counts it back out
/// ([`WarmUpGate::leave`]) on every path out of scope, including a panic
/// unwinding out of `models::warm` -- so a warm-up that panics cannot leave
/// the gate counting one that no longer exists, which would hang every
/// later quit until its deadline.
struct WarmUpGuard(Arc<WarmUpGate>);

impl Drop for WarmUpGuard {
    fn drop(&mut self) {
        self.0.leave();
    }
}

/// One model as the Engine card shows it.
#[derive(Debug, Clone, Serialize)]
pub struct ModelView {
    pub id: String,
    pub name: String,
    pub megabytes: u64,
    pub licence: String,
    pub attribution: String,
    /// `installed`, `partial`, `absent`, or `downloading`.
    pub state: String,
    /// Bytes on disk, for a partial or a download in progress.
    pub bytes: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct ProgressEvent {
    pub id: String,
    pub bytes: u64,
    pub total: u64,
    /// `downloading`, `reconnecting`, `verifying` or `preparing`.
    pub phase: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct ModelError {
    pub id: String,
    pub message: String,
}

/// What a download's `model-error` says: cancelled, from the flag the
/// thread already holds, or a real failure. Cancelling really does resume
/// next time -- `macalla_engines::models::download` appends to the partial
/// file and its own cancelled-download error says so ("it will resume from
/// N MB next time"), which this does not repeat, only the fact of it.
fn download_outcome_message(cancelled: bool) -> &'static str {
    if cancelled {
        "Download stopped. It will pick up where it left off next time."
    } else {
        "That model could not be downloaded. Try again on the Models page."
    }
}

impl Downloads {
    /// Count a warm-up starting, unless quitting has begun. `None` if it may
    /// not go ahead; otherwise a guard that counts it back out when dropped.
    fn enter_warm_up(&self) -> Option<WarmUpGuard> {
        self.warm_up
            .enter()
            .then(|| WarmUpGuard(Arc::clone(&self.warm_up)))
    }

    /// [`Downloads::enter_warm_up`], but only when no other warm-up is
    /// counted in ([`WarmUpGate::enter_alone`]).
    fn enter_warm_up_alone(&self) -> Option<WarmUpGuard> {
        self.warm_up
            .enter_alone()
            .then(|| WarmUpGuard(Arc::clone(&self.warm_up)))
    }

    /// Stop any further warm-up from starting, without waiting. Called
    /// alongside `Meetings::stop_now`, before the app's quit sequence
    /// computes its shared deadline and asks the dictation thread to end
    /// (`Dictator::shut_down`).
    pub fn begin_quitting(&self) {
        self.warm_up.begin_quitting();
    }

    /// Wait until `deadline` for a warm-up already running to finish.
    /// Returns whether it did.
    pub fn wait_until(&self, deadline: Instant) -> bool {
        self.warm_up.wait_until(deadline)
    }

    /// Whether `engine`'s model is downloading, or any landed model is being
    /// warmed and its engine not yet chosen: the download's own thread then
    /// owns the choice ([`landed_command`]).
    ///
    /// Read in the opposite order to [`finish_active`](Self::finish_active)'s
    /// writes: the download first, then the warm-up. A hand-off between the
    /// two reads has already counted its warm-up in by the time the download
    /// is found gone.
    fn landing_or_downloading(&self, engine: &str) -> bool {
        let downloading = models::catalogue()
            .iter()
            .filter(|spec| is_engine_model(spec) && spec.engine == engine)
            .any(|spec| {
                self.active
                    .lock()
                    .is_ok_and(|active| active.contains_key(spec.id))
            });
        downloading || self.warming()
    }

    /// A download of model `id` has ended: a `landed` one is counted in as
    /// warming up before it stops counting as active, so
    /// [`landing_or_downloading`](Self::landing_or_downloading) never finds
    /// it idle in between. The guard is `None` when it did not land, or once
    /// quitting (no warm-up then).
    fn finish_active(&self, id: &str, landed: bool) -> Option<WarmUpGuard> {
        self.hand_off(id, landed, &|| {})
    }

    /// [`finish_active`](Self::finish_active), with `between` run between
    /// its two steps, where a test looks.
    fn hand_off(&self, id: &str, landed: bool, between: &dyn Fn()) -> Option<WarmUpGuard> {
        let warming = landed.then(|| self.enter_warm_up()).flatten();
        between();
        if let Ok(mut active) = self.active.lock() {
            active.remove(id);
        }
        warming
    }

    /// Whether a warm-up is counted in now.
    fn warming(&self) -> bool {
        self.warm_up
            .state
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .warming
            > 0
    }

    fn verdict(&self) -> Option<LiveSeparation> {
        *self.verdict.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn set_verdict(&self, verdict: Option<LiveSeparation>) {
        *self.verdict.lock().unwrap_or_else(|p| p.into_inner()) = verdict;
    }
}

fn views(downloads: &Downloads) -> Vec<ModelView> {
    let store = Store::shared();
    let active = downloads
        .active
        .lock()
        .map(|d| d.clone())
        .unwrap_or_default();
    models::catalogue()
        .iter()
        .map(|m| {
            let (state, bytes) = if active.contains_key(m.id) {
                ("downloading", 0)
            } else {
                match store.status(m) {
                    ModelStatus::Installed(_) => ("installed", m.bytes),
                    ModelStatus::Partial { bytes } => ("partial", bytes),
                    ModelStatus::Absent => ("absent", 0),
                }
            };
            ModelView {
                id: m.id.to_string(),
                name: m.name.to_string(),
                megabytes: m.megabytes(),
                licence: m.licence.to_string(),
                attribution: m.attribution.to_string(),
                state: state.to_string(),
                bytes,
            }
        })
        .collect()
}

/// A model Macalla no longer offers whose file, or part of one, is still
/// in the store: shown on the Transcription card. While it is still the
/// engine in use (its replacement not downloaded yet), the row offers the
/// replacement's download; otherwise it offers to remove the old file.
/// Nothing is downloaded or removed by itself.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct ReplacedModelView {
    /// The replaced model's id, for [`model_remove`].
    pub model: String,
    /// Its name, as data.
    pub name: String,
    /// The id of the model that took its place, for [`model_download`].
    pub replacement: String,
    /// The one action the row offers.
    pub action: ReplacedAction,
    /// The row's sentence: what took its place, and what is here.
    pub line: String,
}

/// What a [`ReplacedModelView`] row offers.
#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum ReplacedAction {
    /// Download the replacement: the old model is still the one in use.
    Download,
    /// Remove the old file or part file.
    Remove,
}

/// The replaced models with anything left in `store`, in
/// [`models::REPLACED`]'s order. `running` is the local engine dictation
/// runs on now, as [`HistoryHandle::engine_choice`] reads it, or the
/// platform default.
pub(crate) fn replaced_views(store: &Store, running: &str) -> Vec<ReplacedModelView> {
    replaced_views_among(store, models::REPLACED, running)
}

/// [`replaced_views`] over `table`, for a test.
fn replaced_views_among(
    store: &Store,
    table: &'static [models::Replaced],
    running: &str,
) -> Vec<ReplacedModelView> {
    use crate::engine_words::{
        replaced_model_in_use, replaced_model_on_disk, replaced_model_partial,
    };
    table
        .iter()
        .filter_map(|r| {
            let (action, line) = match store.status(&r.old) {
                ModelStatus::Absent => return None,
                ModelStatus::Partial { bytes } => (
                    ReplacedAction::Remove,
                    replaced_model_partial(r.old.engine_name, r.by.engine_name, bytes / 1_000_000),
                ),
                ModelStatus::Installed(_) if running == r.old.engine => (
                    ReplacedAction::Download,
                    replaced_model_in_use(r.old.engine_name, r.by.engine_name, r.by.megabytes()),
                ),
                ModelStatus::Installed(_) => (
                    ReplacedAction::Remove,
                    replaced_model_on_disk(r.old.engine_name, r.by.engine_name, r.old.megabytes()),
                ),
            };
            Some(ReplacedModelView {
                model: r.old.id.to_string(),
                name: r.old.engine_name.to_string(),
                replacement: r.by.id.to_string(),
                action,
                line,
            })
        })
        .collect()
}

/// [`models::REPLACED`]'s one entry with sizes of a few kB, so a test's
/// files are small, and an empty store of its own named `name`.
#[cfg(test)]
pub(crate) fn small_replaced(
    name: &str,
) -> (&'static [models::Replaced], Store, std::path::PathBuf) {
    use macalla_engines::models::{ModelSpec, Replaced, WHISPER_LARGE_V3_TURBO, WHISPER_MEDIUM};
    let table: &'static [Replaced] = Box::leak(Box::new([Replaced {
        old: ModelSpec {
            bytes: 4096,
            ..WHISPER_MEDIUM
        },
        by: ModelSpec {
            bytes: 4096,
            ..WHISPER_LARGE_V3_TURBO
        },
    }]));
    let dir = std::env::temp_dir().join(format!("macalla-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    (table, Store::at(dir.clone()), dir)
}

/// The model `id` names for removal: one the catalogue offers, or one it
/// replaced, whose file may still be on disk. Download goes through
/// [`models::find`] alone, so a replaced model is never fetched again.
fn removable(id: &str) -> Option<&'static models::ModelSpec> {
    models::find(id).or_else(|| models::replaced(id).map(|r| &r.old))
}

#[tauri::command]
pub fn models_list(downloads: State<'_, Downloads>) -> Vec<ModelView> {
    views(&downloads)
}

/// Start a download on its own thread. Progress arrives as `model-progress`
/// events; the end as `model-ready` or `model-error`. When it lands, the
/// dictation thread is told to open its engine again, which is what turns a
/// fresh install into a working one without a relaunch.
#[tauri::command]
pub fn model_download(
    app: AppHandle<Wry>,
    downloads: State<'_, Downloads>,
    dictator: State<'_, Dictator>,
    history: State<'_, HistoryHandle>,
    id: String,
) -> Result<(), CommandError> {
    let spec = models::find(&id)
        .ok_or_else(|| CommandError::from("That is not a model Macalla knows about."))?;
    start_download(app, &downloads, &dictator, &history, spec)
}

/// [`model_download`]'s work, for it, [`engine_choose_when_ready`] and the
/// Meetings step's first showing. When an engine waits on this model
/// (History's pending engine), it is chosen as the model lands, before
/// `model-ready`, so the page reading the choice on that event sees it; a
/// cancelled download stops it waiting, a failed one does not.
pub(crate) fn start_download(
    app: AppHandle<Wry>,
    downloads: &Downloads,
    dictator: &Dictator,
    history: &HistoryHandle,
    spec: &'static models::ModelSpec,
) -> Result<(), CommandError> {
    let id = spec.id.to_string();
    let cancel = Arc::new(AtomicBool::new(false));
    {
        let mut active = downloads.active.lock().map_err(|_| {
            CommandError::from("Could not start the download. Restart Macalla, then try again.")
        })?;
        if active.contains_key(&id) {
            return Ok(()); // already on its way
        }
        active.insert(id.clone(), cancel.clone());
    }
    if spec.purpose() == models::Purpose::SpeakerSeparation {
        downloads.set_verdict(None);
    }
    let downloads = downloads.clone();
    let dictator = dictator.clone();
    let history = history.clone();
    std::thread::Builder::new()
        .name(format!("macalla-download-{id}"))
        .spawn(move || {
            let store = Store::shared();
            let mut last_reported = 0u64;
            let mut on_progress = |p: Progress| {
                let event = match p {
                    Progress::Received { bytes, total } => {
                        // At most one event per megabyte: the card cannot
                        // draw faster than that and the bridge should not try.
                        if bytes / 1_000_000 == last_reported / 1_000_000 && bytes != total {
                            return;
                        }
                        last_reported = bytes;
                        ProgressEvent {
                            id: spec.id.to_string(),
                            bytes,
                            total,
                            phase: "downloading".into(),
                        }
                    }
                    // Always sent: a stall is the moment the card most needs to
                    // say something.
                    Progress::Reconnecting { bytes, total } => ProgressEvent {
                        id: spec.id.to_string(),
                        bytes,
                        total,
                        phase: "reconnecting".into(),
                    },
                    Progress::Verifying => ProgressEvent {
                        id: spec.id.to_string(),
                        bytes: spec.bytes,
                        total: spec.bytes,
                        phase: "verifying".into(),
                    },
                };
                let _ = app.emit("model-progress", event);
            };
            let result = models::download(spec, &store, None, &mut on_progress, &cancel);
            // Counted in before the download stops counting as active, and
            // held until the waiting engine is chosen, so the setup
            // checklist never finds this model idle and chooses it itself
            // ([`choose_waiting_unless_busy`]). `None` once quitting: no
            // warm-up then.
            let warming = downloads.finish_active(spec.id, result.is_ok());
            match result {
                Ok(path) => {
                    tracing::info!(model = spec.id, path = %path.display(), "model installed");
                    // The first load on this build compiles shaders for
                    // seconds. Under the card's "preparing" line now, not
                    // on the first keypress.
                    let _ = app.emit(
                        "model-progress",
                        ProgressEvent {
                            id: spec.id.to_string(),
                            bytes: spec.bytes,
                            total: spec.bytes,
                            phase: "preparing".into(),
                        },
                    );
                    // Skipped once the app is quitting: opening a model this
                    // late would only be one more thing the quit sequence
                    // has to wait on, or race, before the process exits.
                    // Still counted in, on a guard, while it runs, so a
                    // quit that starts mid-warm-up waits for it.
                    if warming.is_some() {
                        if let Some(verdict) = warm(spec, &path, dictator.microphone()) {
                            downloads.set_verdict(Some(verdict));
                        }
                    }
                    let command = landed_command(&history, spec, &engine_ready);
                    drop(warming);
                    let _ = app.emit("model-ready", spec.id);
                    if let Some(command) = command {
                        dictator.send(command);
                    }
                }
                Err(e) => {
                    tracing::warn!(model = spec.id, error = %e, "model download did not finish");
                    after_failed_download(&history, spec, cancel.load(Ordering::Relaxed));
                    let _ = app.emit(
                        "model-error",
                        ModelError {
                            id: spec.id.to_string(),
                            message: download_outcome_message(cancel.load(Ordering::Relaxed))
                                .to_string(),
                        },
                    );
                }
            }
        })
        .or_say("Could not start the download. Try again.")?;
    Ok(())
}

/// Stop a download. The partial file stays, and the next download resumes it.
#[tauri::command]
pub fn model_cancel(downloads: State<'_, Downloads>, id: String) {
    if let Ok(active) = downloads.active.lock() {
        if let Some(flag) = active.get(&id) {
            flag.store(true, Ordering::Relaxed);
        }
    }
}

/// Where the model files are kept, for the card and for a person who wants
/// to clean up by hand.
#[tauri::command]
pub fn models_dir() -> String {
    Store::shared().dir().display().to_string()
}

/// Delete a model, unless dictation runs on it, or a live meeting is
/// separating voices with it: removing either would pull it from under the
/// one using it, so the person chooses another engine, or ends the meeting,
/// first.
#[tauri::command]
pub fn model_remove(
    history: State<'_, crate::history::HistoryHandle>,
    downloads: State<'_, Downloads>,
    dictator: State<'_, Dictator>,
    id: String,
) -> Result<(), CommandError> {
    let spec = removable(&id)
        .ok_or_else(|| CommandError::from("That is not a model Macalla knows about."))?;
    let chosen = history.engine_choice();
    let live = dictator.status().and_then(|status| status.local_engine());
    if let Some(refusal) = removal_refusal(spec, chosen.as_deref(), live, false) {
        return Err(refusal.into());
    }
    let path = Store::shared().path_for(spec);
    for step in removal_steps(spec) {
        match step {
            // Let go of the loaded separator first, in the same lock that
            // finds it unused: the model maps its file, and on Windows a
            // mapped file cannot be removed. If removing fails anyway, the
            // next meeting loads it again.
            Step::ForgetSeparatorUnlessInUse => {
                if !macalla_session::separation::forget_unless_in_use(&path) {
                    if let Some(refusal) = in_use(spec, chosen.as_deref(), true) {
                        return Err(refusal.into());
                    }
                }
            }
            // Not `or_say`: the log line keeps which model it was.
            Step::RemoveFile => Store::shared().remove(spec).map_err(|error| {
                tracing::warn!(model = spec.id, %error, "could not remove a model file");
                CommandError::from("Could not remove the model file. Try again on the Models page.")
            })?,
            Step::ForgetSeparator | Step::PreloadSeparator | Step::WarmEngine => {}
        }
    }
    after_remove(&history, &downloads, spec)
}

/// What removing `spec`'s file changes beyond the file: the separation
/// model's verdict goes, and it counts as skipped, so the setup checklist
/// does not fetch it again; an engine's model stops anything waiting on it.
fn after_remove(
    history: &HistoryHandle,
    downloads: &Downloads,
    spec: &models::ModelSpec,
) -> Result<(), CommandError> {
    match spec.purpose() {
        models::Purpose::SpeakerSeparation => {
            downloads.set_verdict(None);
            history.set_separation_skipped(true)
        }
        models::Purpose::Transcription => history.forget_pending(spec.engine),
    }
}

/// What a download of `spec` that did not finish changes: stopped by the
/// person (`cancelled`), whatever engine waited on it no longer does. A
/// failure keeps it waiting for a retry.
fn after_failed_download(history: &HistoryHandle, spec: &models::ModelSpec, cancelled: bool) {
    if cancelled && is_engine_model(spec) {
        if let Err(error) = history.forget_pending(spec.engine) {
            tracing::warn!(?error, "could not forget the waiting engine");
        }
    }
}

/// One thing done to a model's file and what is loaded from it, in the order
/// [`removal_steps`] and [`warm_steps`] give.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Step {
    /// Let go of the cached separator unless a meeting is using it, or refuse.
    ForgetSeparatorUnlessInUse,
    /// Let go of the cached separator, whatever was loaded from the old file.
    ForgetSeparator,
    /// Load and speed-check the separator into the cache meetings ask.
    PreloadSeparator,
    /// Open an engine's model once and drop it, to pay its first load now.
    WarmEngine,
    RemoveFile,
}

/// What removing `spec` does, in order.
fn removal_steps(spec: &models::ModelSpec) -> &'static [Step] {
    match spec.purpose() {
        models::Purpose::SpeakerSeparation => &[Step::ForgetSeparatorUnlessInUse, Step::RemoveFile],
        models::Purpose::Transcription => &[Step::RemoveFile],
    }
}

/// What a landed `spec` is warmed with, in order.
fn warm_steps(spec: &models::ModelSpec) -> &'static [Step] {
    match spec.purpose() {
        models::Purpose::SpeakerSeparation => &[Step::ForgetSeparator, Step::PreloadSeparator],
        models::Purpose::Transcription => &[Step::WarmEngine],
    }
}

/// Whether a model landing should make the dictation thread open its engine
/// again: only one an engine runs on.
fn reopens_engine(spec: &models::ModelSpec) -> bool {
    spec.purpose() == models::Purpose::Transcription
}

/// Pay a landed model's first load now, under the card's "preparing" line,
/// rather than on a keypress or at a meeting's start. The speaker separation
/// model is loaded and speed-checked into the cache every session asks, in
/// place of any copy loaded before; an engine's model is opened and dropped.
/// The separator's speed check is skipped while the microphone is in use
/// ([`check_when_idle`]), and then left for [`separation_verdict`] to run
/// later.
fn warm(
    spec: &models::ModelSpec,
    path: &std::path::Path,
    microphone: &MicrophoneOwner,
) -> Option<LiveSeparation> {
    let mut checked = None;
    for step in warm_steps(spec) {
        match step {
            Step::ForgetSeparator => macalla_session::separation::forget(path),
            Step::PreloadSeparator => {
                checked = check_separator(path, microphone);
                tracing::info!(model = spec.id, ?checked, "separator checked");
            }
            Step::WarmEngine => {
                if let Err(e) = models::warm(spec) {
                    tracing::warn!(model = spec.id, error = %e, "could not warm the model");
                }
            }
            Step::ForgetSeparatorUnlessInUse | Step::RemoveFile => {}
        }
    }
    checked
}

/// Load and speed-check the separator on `path`, unless the microphone is in
/// use ([`check_when_idle`]).
fn check_separator(path: &std::path::Path, microphone: &MicrophoneOwner) -> Option<LiveSeparation> {
    check_separator_on(path, microphone, macalla_session::separation::preload)
}

/// [`check_separator`], loading and checking with `load_and_check`: the
/// preload a landed download keeps resident, or the warm-up after an update
/// that keeps only the verdict ([`warm_new_build`]).
fn check_separator_on(
    path: &std::path::Path,
    microphone: &MicrophoneOwner,
    load_and_check: impl FnOnce(&std::path::Path) -> Option<LiveSeparation>,
) -> Option<LiveSeparation> {
    check_when_idle(
        microphone,
        || landed_verdict(load_and_check(path)),
        || {
            // The process's cache keeps what preload measured, and meetings
            // trust it: let go of it so the next ask measures again. A
            // meeting already streaming on it keeps it.
            macalla_session::separation::forget_unless_in_use(path);
        },
    )
}

/// The History setting naming the last build that paid the speaker
/// separator's first use ([`warm_new_build`]).
const SEPARATOR_WARMED_SETTING: &str = "separator_warmed_build";

/// This build, as [`SEPARATOR_WARMED_SETTING`] names it: the version and the
/// commit, so a development build on a new commit warms again too.
const THIS_BUILD: &str = concat!(env!("CARGO_PKG_VERSION"), "+", env!("MACALLA_COMMIT"));

/// How long the warm-up waits for the dictation thread's first open before
/// giving up until the next launch.
const WARM_UP_WAITS_FOR_THE_ENGINE: std::time::Duration = std::time::Duration::from_secs(60);

/// After launch, on a thread of its own: pay the speaker separator's first
/// use once per build ([`warm_new_build`]). The first use after an update
/// compiles the model's GPU shaders for seconds; paid here, it lands neither
/// in a meeting nor in the speed check. It waits for the dictation thread's
/// first open to finish ([`Dictator::status`]), so it neither competes with
/// an engine compiling its own shaders nor holds the separator open in the
/// first seconds after launch, when a quit is likeliest to meet it. It is
/// skipped while the Files page rebuilds a meeting a crash left. Says
/// nothing to the person.
pub(crate) fn warm_separator_after_update(
    history: HistoryHandle,
    downloads: Downloads,
    dictator: Dictator,
    meetings: crate::files::Meetings,
) {
    let spawned = std::thread::Builder::new()
        .name("macalla-separator-warm".into())
        .spawn(move || {
            if !wait_until_open(|| dictator.status().is_some(), WARM_UP_WAITS_FOR_THE_ENGINE) {
                tracing::info!("speaker separator warm-up skipped: dictation never opened");
                return;
            }
            warm_new_build(
                &history,
                &downloads,
                dictator.microphone(),
                THIS_BUILD,
                models::separator_model,
                // The only job the Files page lets anyone read is the
                // rebuilding of a meeting a crash left, the one launch
                // starts.
                || meetings.running_recovery().is_some(),
                macalla_session::separation::warm,
            );
        });
    if let Err(error) = spawned {
        tracing::warn!(%error, "could not start the speaker separator's warm-up");
    }
}

/// Warm the speaker separator on the model `find` gives, with `warm`, unless
/// `build` already has, or a meeting job is `busy`: through
/// [`check_separator_on`], so never while the microphone is in use, and
/// counted in at the warm-up gate, so quitting waits for it. `warm` keeps
/// the verdict and lets go of the weights, so the separator is not left
/// resident.
///
/// The stamp is written once a warm-up measured anything but a failure:
/// one skipped, refused or failed leaves it, and the next launch tries
/// again, and so does one that started a meeting job or found the model in
/// use, so could not let go of it. A slow reading is stamped, because the
/// compile was paid, but not kept: launch work may have slowed it, so the
/// first meeting measures again ([`macalla_session::separation::warm`]).
/// A fitting one is kept for the checklist only if `find` still gives the
/// same model, so a removal or a new download meanwhile leaves no verdict
/// behind. Returns whether it warmed.
fn warm_new_build(
    history: &HistoryHandle,
    downloads: &Downloads,
    microphone: &MicrophoneOwner,
    build: &str,
    find: impl Fn() -> Option<std::path::PathBuf>,
    busy: impl Fn() -> bool,
    warm: impl FnOnce(&std::path::Path) -> WarmUp,
) -> bool {
    if history.setting(SEPARATOR_WARMED_SETTING).as_deref() == Some(build) {
        return false;
    }
    let Some(path) = find() else {
        return false;
    };
    if busy() {
        tracing::info!("speaker separator warm-up skipped: a meeting job is running");
        return false;
    }
    let Some(_warming) = downloads.enter_warm_up() else {
        return false;
    };
    let mut let_go = true;
    let checked = check_separator_on(&path, microphone, |path| {
        let warmed = warm(path);
        let_go = warmed.let_go;
        warmed.verdict
    });
    let verdict = match checked {
        None => {
            tracing::info!("speaker separator warm-up skipped: the microphone is in use");
            return false;
        }
        Some(LiveSeparation::CheckFailed) => {
            tracing::warn!("speaker separator warm-up failed; the next launch tries again");
            return false;
        }
        Some(verdict) => verdict,
    };
    if busy() {
        // Measured under a meeting job's load: thrown away, as an
        // overlapping dictation's is.
        macalla_session::separation::forget_unless_in_use(&path);
        tracing::info!("speaker separator warm-up thrown away: a meeting job started");
        return false;
    }
    if !let_go {
        tracing::info!(
            "speaker separator warm-up left the model loaded: it is in use, so a slow reading stays cached for this run; the next launch tries again"
        );
        return false;
    }
    // A slow reading is not kept: the session crate let go of it, so the
    // first meeting measures again.
    if verdict.is_live() && find().as_deref() == Some(path.as_path()) {
        downloads.set_verdict(Some(verdict));
    }
    if let Err(error) = history.set_setting(SEPARATOR_WARMED_SETTING, build) {
        tracing::warn!(?error, "could not record the speaker separator's warm-up");
    }
    tracing::info!(build, ?verdict, "speaker separator warmed for this build");
    true
}

/// Wait until `opened` says the dictation thread's first open has finished,
/// for at most `give_up_after`. Returns whether it did.
fn wait_until_open(opened: impl Fn() -> bool, give_up_after: std::time::Duration) -> bool {
    let deadline = Instant::now() + give_up_after;
    while !opened() {
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
    true
}

/// Run the speed check only while nothing else is running: `None`, and
/// nothing run, while a dictation or a live meeting has the `microphone`,
/// and `None` with the result thrown away (`discard`) if one started while
/// the check ran, because a time measured under that load says nothing
/// about this computer. The caller asks again later. Every speed check goes
/// through here, so none can be timed under load.
fn check_when_idle(
    microphone: &MicrophoneOwner,
    check: impl FnOnce() -> LiveSeparation,
    discard: impl FnOnce(),
) -> Option<LiveSeparation> {
    if microphone.in_use() {
        return None;
    }
    let verdict = check();
    if microphone.in_use() {
        discard();
        return None;
    }
    Some(verdict)
}

/// Whether `spec` is a model an engine runs on.
fn is_engine_model(spec: &models::ModelSpec) -> bool {
    spec.purpose() == models::Purpose::Transcription
}

/// What a preload says about live meetings: a separator that would not load
/// is kept from them, as one whose check failed is.
fn landed_verdict(preloaded: Option<LiveSeparation>) -> LiveSeparation {
    preloaded.unwrap_or(LiveSeparation::CheckFailed)
}

/// Whether engine `engine` can dictate now: its model is here, in a build
/// that runs it.
pub(crate) fn engine_ready(engine: &str) -> bool {
    registry::find(engine).is_some_and(|info| info.availability.is_ready())
}

/// What the dictation thread is told once `spec` has landed: switch to the
/// engine that waited on it ([`choose_landed`]), or to `spec`'s engine when
/// it replaced the one the stored choice names ([`replaces_the_choice`]),
/// or open an engine's model again, or nothing for a model no engine runs
/// on.
fn landed_command(
    history: &HistoryHandle,
    spec: &models::ModelSpec,
    ready: &dyn Fn(&str) -> bool,
) -> Option<Command> {
    if choose_landed(history, spec, ready) || replaces_the_choice(history, spec) {
        Some(Command::SwitchEngine)
    } else if reopens_engine(spec) {
        Some(Command::ReopenEngine)
    } else {
        None
    }
}

/// Whether `spec` replaced the model of the engine the stored choice names,
/// as written: that choice ran the old model until now and reads as `spec`'s
/// engine from this landing on, so the session must switch to it. A plain
/// reopen would not: it only reopens a session that cannot dictate, and
/// this one can, on the old model.
fn replaces_the_choice(history: &HistoryHandle, spec: &models::ModelSpec) -> bool {
    let Some(stored) = history.engine_choice_with(&|id| id.to_string()) else {
        return false;
    };
    models::REPLACED
        .iter()
        .any(|r| r.by.id == spec.id && r.old.engine == stored)
}

/// Choose the engine waiting on `spec` now its model has landed, if one
/// waits and it is `ready`. Returns whether it was chosen.
fn choose_landed(
    history: &HistoryHandle,
    spec: &models::ModelSpec,
    ready: &dyn Fn(&str) -> bool,
) -> bool {
    let engine = spec.engine;
    if !is_engine_model(spec) || history.pending_engine().as_deref() != Some(engine) {
        return false;
    }
    // Unexpected after a landing, unlike while it downloads.
    if !ready(engine) {
        tracing::warn!(
            engine,
            "the engine waiting on its download is still not ready"
        );
        return false;
    }
    choose_now(history, engine)
}

/// Choose the engine waiting on its download if its model is already here:
/// the app quit between the download landing and the choice, or the CLI
/// installed it. Returns whether it was chosen, so the caller tells the
/// dictation thread to switch.
pub(crate) fn choose_waiting_if_ready(
    history: &HistoryHandle,
    ready: &dyn Fn(&str) -> bool,
) -> bool {
    history
        .pending_engine()
        .filter(|engine| ready(engine))
        .is_some_and(|engine| choose_now(history, &engine))
}

/// [`choose_waiting_if_ready`] for the setup checklist, which asks again and
/// again: left alone while the waiting engine's model downloads or a landed
/// model warms up, so a choice made here can never switch dictation onto a
/// model the warm-up still holds open. The download's thread chooses it
/// then.
pub(crate) fn choose_waiting_unless_busy(
    history: &HistoryHandle,
    downloads: &Downloads,
    ready: &dyn Fn(&str) -> bool,
) -> bool {
    let busy = history
        .pending_engine()
        .is_some_and(|engine| downloads.landing_or_downloading(&engine));
    !busy && choose_waiting_if_ready(history, ready)
}

/// Choose `engine` if it is still the one waiting
/// ([`HistoryHandle::choose_pending`]). Returns whether it was chosen.
fn choose_now(history: &HistoryHandle, engine: &str) -> bool {
    match history.choose_pending(engine) {
        Ok(chose) => {
            if chose {
                tracing::info!(engine, "chose the engine that was waiting on its download");
            }
            chose
        }
        Err(error) => {
            tracing::warn!(
                engine,
                ?error,
                "could not choose the engine that was waiting"
            );
            false
        }
    }
}

/// What choosing an engine from the setup checklist does.
#[derive(Debug, PartialEq, Eq)]
enum Plan {
    /// It can dictate now: choose it.
    Now,
    /// Its model is missing: download it, and choose it when it lands.
    Download(&'static models::ModelSpec),
}

/// How to choose engine `id`, or why it cannot be: the refusal is
/// [`crate::commands::ready_local_engine`]'s own.
fn plan_choice(id: &str) -> Result<Plan, CommandError> {
    let refusal = match crate::commands::ready_local_engine(id) {
        Ok(_) => return Ok(Plan::Now),
        Err(refusal) => refusal,
    };
    let downloadable = registry::find(id)
        .filter(|info| matches!(info.availability, Availability::NeedsDownload { .. }))
        .and_then(|info| info.model)
        .and_then(models::find);
    downloadable.map(Plan::Download).ok_or(refusal)
}

/// The setup checklist's choice of speech model: an engine that can dictate
/// is chosen at once; one whose model is missing starts its download and is
/// chosen when it lands, while whatever dictates now carries on.
#[tauri::command(async)]
pub fn engine_choose_when_ready(
    app: AppHandle<Wry>,
    downloads: State<'_, Downloads>,
    dictator: State<'_, Dictator>,
    history: State<'_, HistoryHandle>,
    id: String,
) -> Result<(), CommandError> {
    match plan_choice(&id)? {
        // Clears any engine waiting, in the same lock.
        Plan::Now => {
            history.choose_local(&id)?;
            dictator.send(Command::SwitchEngine);
            Ok(())
        }
        Plan::Download(spec) => {
            history.set_pending_engine(&id)?;
            start_download(app, &downloads, &dictator, &history, spec)
        }
    }
}

/// The speaker separation model's speed check, for the setup checklist's
/// Meetings step once the model is here: the one its warm-up ran, or, for a
/// model downloaded in an earlier run or whose warm-up found a dictation or
/// meeting running, a check run now, on a blocking thread, as the warm-up
/// would have. `None` with no model installed, in a build that cannot run
/// it, while quitting, and while a dictation or a live meeting runs
/// ([`check_when_idle`]), so the page asks again later.
#[tauri::command]
pub async fn separation_verdict(
    downloads: State<'_, Downloads>,
    dictator: State<'_, Dictator>,
) -> Result<Option<crate::onboarding::SeparationVerdictView>, CommandError> {
    if let Some(verdict) = downloads.verdict() {
        return Ok(Some(crate::onboarding::verdict_view(verdict)));
    }
    let downloads = downloads.inner().clone();
    let microphone = dictator.microphone().clone();
    let verdict = tauri::async_runtime::spawn_blocking(move || {
        check_for_checklist(&downloads, models::separator_model, |path| {
            check_separator(path, &microphone)
        })
    })
    .await
    // A check that did not finish has no verdict; the page asks again.
    .unwrap_or_else(|error| {
        tracing::warn!(%error, "the separation check's thread did not finish");
        None
    });
    Ok(verdict.map(crate::onboarding::verdict_view))
}

/// [`separation_verdict`]'s check, on the model `find` gives, with `check`,
/// keeping what it measured. `None`, and nothing run, while a warm-up is
/// counted in, such as the one after an update ([`warm_new_build`]).
fn check_for_checklist(
    downloads: &Downloads,
    find: impl FnOnce() -> Option<std::path::PathBuf>,
    check: impl FnOnce(&std::path::Path) -> Option<LiveSeparation>,
) -> Option<LiveSeparation> {
    // A warm-up under way publishes its own reading when it ends; the page
    // asks again. Looked at and counted in under one lock.
    let path = find()?;
    let _guard = downloads.enter_warm_up_alone()?;
    let verdict = check(&path)?;
    downloads.set_verdict(Some(verdict));
    Some(verdict)
}

/// Why `spec`'s file cannot be removed now, or `None`: [`in_use`] for the
/// stored choice, `chosen`, and again for `live`, the local engine the open
/// session actually runs, when one is open. The two differ just after a
/// replacement lands, before the session has switched to it: the choice
/// already reads as the replacement while the old model is still loaded.
fn removal_refusal(
    spec: &models::ModelSpec,
    chosen: Option<&str>,
    live: Option<&str>,
    meeting_holds: bool,
) -> Option<String> {
    in_use(spec, chosen, meeting_holds)
        .or_else(|| live.and_then(|live| in_use(spec, Some(live), meeting_holds)))
}

/// The local engine dictation runs on, for the replaced rows: the open
/// session's own (`live`) when there is one, else the stored choice as
/// read now (`preview`), which is also what the next open will run.
pub(crate) fn running_engine<'a>(live: Option<&'a str>, preview: &'a str) -> &'a str {
    live.unwrap_or(preview)
}

/// Why a model cannot be removed now, or `None` when it can. With nothing
/// chosen, the platform's default is the engine in use. A model no engine
/// runs on is never the one dictation is using; the separation model is in
/// use while `meeting_holds` it ([`held_by_a_meeting`]).
fn in_use(spec: &models::ModelSpec, chosen: Option<&str>, meeting_holds: bool) -> Option<String> {
    match spec.purpose() {
        models::Purpose::Transcription => {}
        models::Purpose::SpeakerSeparation => {
            return meeting_holds.then(|| crate::engine_words::separation_in_use(spec.name));
        }
    }
    let in_use = chosen.unwrap_or(macalla_engines::default_engine_id());
    (spec.engine == in_use).then(|| {
        format!(
            "{} is in use. Choose another engine first, then remove it.",
            spec.engine_name
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use macalla_engines::models::{PARAKEET_TDT_V3, WHISPER_SMALL_EN};

    #[test]
    fn a_cancelled_download_says_it_will_resume_and_a_real_failure_says_try_again() {
        assert_eq!(
            download_outcome_message(true),
            "Download stopped. It will pick up where it left off next time."
        );
        assert_eq!(
            download_outcome_message(false),
            "That model could not be downloaded. Try again on the Models page."
        );
    }

    /// Put `spec`'s whole file in `store`, at its (small) size.
    fn place(store: &Store, spec: &models::ModelSpec) {
        std::fs::write(store.path_for(spec), vec![0u8; spec.bytes as usize]).unwrap();
    }

    #[test]
    fn a_replaced_model_in_use_offers_its_replacements_download_then_its_own_removal() {
        let (table, store, dir) = small_replaced("replaced-rows");
        let (old, by) = (&table[0].old, &table[0].by);
        let rows = |running: &str| replaced_views_among(&store, table, running);
        assert!(rows("whisper-medium").is_empty(), "nothing on disk");

        // The old file whole and still the engine in use: get turbo first.
        place(&store, old);
        let views = rows("whisper-medium");
        assert_eq!(
            views,
            [ReplacedModelView {
                model: "whisper-medium".into(),
                name: old.engine_name.into(),
                replacement: "whisper-large-v3-turbo".into(),
                action: ReplacedAction::Download,
                line: crate::engine_words::replaced_model_in_use(
                    old.engine_name,
                    by.engine_name,
                    by.megabytes()
                ),
            }]
        );
        // Not the engine in use: it can go.
        let views = rows("parakeet-tdt-v3");
        assert_eq!(views[0].action, ReplacedAction::Remove);
        assert_eq!(
            views[0].line,
            crate::engine_words::replaced_model_on_disk(
                old.engine_name,
                by.engine_name,
                old.megabytes()
            )
        );
        // Turbo downloaded: the stored choice runs turbo, so the old file
        // can go even for someone who chose it.
        place(&store, by);
        assert_eq!(
            rows("whisper-large-v3-turbo")[0].action,
            ReplacedAction::Remove
        );
        store.remove(old).unwrap();
        assert!(rows("whisper-large-v3-turbo").is_empty(), "removed");

        // Part of a download of it: said as the part, with its own size.
        std::fs::write(dir.join(format!("{}.part", old.file)), vec![0u8; 2_500_000]).unwrap();
        let views = rows("whisper-large-v3-turbo");
        assert_eq!(views[0].action, ReplacedAction::Remove);
        assert_eq!(
            views[0].line,
            crate::engine_words::replaced_model_partial(old.engine_name, by.engine_name, 2)
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_replaced_model_can_be_removed_but_never_downloaded() {
        use macalla_engines::models::{WHISPER_LARGE_V3_TURBO, WHISPER_MEDIUM};
        assert_eq!(removable("whisper-medium"), Some(&WHISPER_MEDIUM));
        assert_eq!(models::find("whisper-medium"), None);
        assert_eq!(removable("no-such-model"), None);
        assert_eq!(
            removable("whisper-large-v3-turbo"),
            Some(&WHISPER_LARGE_V3_TURBO)
        );
    }

    #[test]
    fn a_stored_choice_of_the_replaced_model_still_running_keeps_its_file() {
        let (table, store, dir) = small_replaced("replaced-in-use");
        let (old, by) = (&table[0].old, &table[0].by);
        let history = HistoryHandle::in_memory_for_test();
        history.choose_local("whisper-medium").unwrap();
        let resolve = |id: &str| models::current_engine_among(id, &store, table).to_string();
        place(&store, old);
        let chosen = history.engine_choice_with(&resolve);
        assert!(
            in_use(old, chosen.as_deref(), false).is_some(),
            "{chosen:?} still runs on it"
        );
        place(&store, by);
        let chosen = history.engine_choice_with(&resolve);
        assert!(
            in_use(old, chosen.as_deref(), false).is_none(),
            "{chosen:?}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_model_dictation_runs_on_cannot_be_removed_from_under_it() {
        assert!(in_use(&PARAKEET_TDT_V3, Some(PARAKEET_TDT_V3.engine), false).is_some());
        assert!(in_use(&PARAKEET_TDT_V3, Some(WHISPER_SMALL_EN.engine), false).is_none());
        // Nothing chosen: whatever the platform defaults to is in use.
        let default_is_parakeet = macalla_engines::default_engine_id() == PARAKEET_TDT_V3.engine;
        assert_eq!(
            in_use(&PARAKEET_TDT_V3, None, false).is_some(),
            default_is_parakeet
        );
        assert!(in_use(&WHISPER_SMALL_EN, None, false).is_none());
    }

    #[test]
    fn removing_the_separation_model_forgets_it_unless_in_use_then_removes_the_file() {
        assert_eq!(
            removal_steps(&models::NEMOTRON_DIARIZATION),
            [Step::ForgetSeparatorUnlessInUse, Step::RemoveFile]
        );
        assert_eq!(removal_steps(&PARAKEET_TDT_V3), [Step::RemoveFile]);
    }

    #[test]
    fn a_landed_separation_model_is_forgotten_then_preloaded() {
        assert_eq!(
            warm_steps(&models::NEMOTRON_DIARIZATION),
            [Step::ForgetSeparator, Step::PreloadSeparator]
        );
        assert_eq!(warm_steps(&PARAKEET_TDT_V3), [Step::WarmEngine]);
    }

    #[test]
    fn the_engine_in_use_sentence_is_unchanged() {
        assert_eq!(
            in_use(&PARAKEET_TDT_V3, Some(PARAKEET_TDT_V3.engine), true).as_deref(),
            Some("Parakeet is in use. Choose another engine first, then remove it."),
            "a meeting's hold changes nothing for an engine"
        );
    }

    #[test]
    fn the_speaker_separation_model_cannot_be_removed_while_a_meeting_streams_on_it() {
        let separation = models::NEMOTRON_DIARIZATION;
        assert_eq!(
            in_use(&separation, None, true).as_deref(),
            Some(
                "Nemotron 3 Diarization is in use by a meeting. End the meeting first, then \
                 remove it."
            )
        );
        assert!(in_use(&separation, Some(""), true).is_some());
        // The stream dropped, or the model only cached between meetings.
        assert!(in_use(&separation, None, false).is_none());
    }

    #[test]
    fn the_speaker_separation_model_is_never_the_one_dictation_runs_on() {
        let separation = models::NEMOTRON_DIARIZATION;
        assert!(in_use(&separation, None, false).is_none());
        assert!(in_use(&separation, Some(""), false).is_none());
        assert!(!reopens_engine(&separation));
        assert!(reopens_engine(&PARAKEET_TDT_V3));
    }

    #[test]
    fn the_speed_check_runs_only_while_nothing_else_does() {
        let ran = std::cell::Cell::new(false);
        let dropped = std::cell::Cell::new(false);
        let fits = LiveSeparation::Fits { rtf: 0.03 };

        let microphone = crate::dictation::MicrophoneOwner::default();
        let idle = check_when_idle(
            &microphone,
            || {
                ran.set(true);
                fits
            },
            || dropped.set(true),
        );
        assert_eq!(idle, Some(fits));
        assert!(ran.get() && !dropped.get());

        ran.set(false);
        let _meeting = microphone.for_meeting().expect("free");
        let busy = check_when_idle(
            &microphone,
            || {
                ran.set(true);
                fits
            },
            || dropped.set(true),
        );
        assert_eq!(busy, None, "asked again later");
        assert!(!ran.get(), "nothing loaded or timed while busy");
    }

    #[test]
    fn a_check_that_a_dictation_overlapped_is_thrown_away() {
        let microphone = crate::dictation::MicrophoneOwner::default();
        let dropped = std::cell::Cell::new(false);
        let mut claim = None;
        let verdict = check_when_idle(
            &microphone,
            || {
                // A dictation starts while the check runs.
                claim = Some(microphone.for_dictation().expect("free"));
                LiveSeparation::TooSlow { rtf: 0.2 }
            },
            || dropped.set(true),
        );
        assert_eq!(verdict, None, "never kept");
        assert!(dropped.get(), "and the cached measurement let go");
        drop(claim);
    }

    /// The model path a warm-up test finds: never loaded by any cache.
    fn warm_test_model() -> Option<std::path::PathBuf> {
        Some(std::path::PathBuf::from(
            "test-separator/desktop-warm-up.gguf",
        ))
    }

    /// A warm-up that measured `verdict` and let go of the model.
    fn let_go(verdict: Option<LiveSeparation>) -> WarmUp {
        WarmUp {
            verdict,
            let_go: true,
        }
    }

    #[test]
    fn a_warm_up_that_could_not_let_go_writes_no_stamp() {
        let history = HistoryHandle::in_memory_for_test();
        let (downloads, microphone) = (Downloads::default(), MicrophoneOwner::default());
        let warmed = warm_new_build(
            &history,
            &downloads,
            &microphone,
            "0.2.0+abc1234",
            warm_test_model,
            || false,
            // A recording's pass at launch holds the model.
            |_| WarmUp {
                verdict: Some(LiveSeparation::Fits { rtf: 0.03 }),
                let_go: false,
            },
        );
        assert!(!warmed);
        assert_eq!(
            history.setting(SEPARATOR_WARMED_SETTING),
            None,
            "tried again"
        );
        assert_eq!(downloads.verdict(), None);
    }

    #[test]
    fn a_meeting_job_that_starts_during_the_warm_up_writes_no_stamp() {
        let history = HistoryHandle::in_memory_for_test();
        let (downloads, microphone) = (Downloads::default(), MicrophoneOwner::default());
        let started = std::cell::Cell::new(false);
        let warmed = warm_new_build(
            &history,
            &downloads,
            &microphone,
            "0.2.0+abc1234",
            warm_test_model,
            || started.get(),
            |_| {
                started.set(true);
                let_go(Some(LiveSeparation::Fits { rtf: 0.03 }))
            },
        );
        assert!(!warmed);
        assert_eq!(
            history.setting(SEPARATOR_WARMED_SETTING),
            None,
            "tried again"
        );
        assert_eq!(downloads.verdict(), None, "measured under load");
    }

    #[test]
    fn the_checklist_waits_for_a_warm_up_in_progress() {
        let downloads = Downloads::default();
        let checked = std::cell::Cell::new(false);
        let check = |_: &std::path::Path| {
            checked.set(true);
            Some(LiveSeparation::Fits { rtf: 0.03 })
        };
        let warming = downloads.enter_warm_up().expect("not quitting");
        assert_eq!(
            check_for_checklist(&downloads, warm_test_model, check),
            None
        );
        assert!(!checked.get(), "asks again later");
        drop(warming);

        let fits = Some(LiveSeparation::Fits { rtf: 0.03 });
        assert_eq!(
            check_for_checklist(&downloads, warm_test_model, |_| fits),
            fits
        );
        assert_eq!(downloads.verdict(), fits);
    }

    /// [`warm_new_build`] for `build`, warming with a fake that answers
    /// `verdict` and counts its calls in `warms`.
    fn warm_as(
        history: &HistoryHandle,
        downloads: &Downloads,
        microphone: &MicrophoneOwner,
        build: &str,
        verdict: Option<LiveSeparation>,
        warms: &std::cell::Cell<usize>,
    ) -> bool {
        warm_new_build(
            history,
            downloads,
            microphone,
            build,
            warm_test_model,
            || false,
            |_| {
                warms.set(warms.get() + 1);
                let_go(verdict)
            },
        )
    }

    #[test]
    fn a_new_build_warms_the_separator_once() {
        let history = HistoryHandle::in_memory_for_test();
        history
            .set_setting(SEPARATOR_WARMED_SETTING, "0.1.0+0000000")
            .unwrap();
        let (downloads, microphone) = (Downloads::default(), MicrophoneOwner::default());
        let warms = std::cell::Cell::new(0);
        let fits = Some(LiveSeparation::Fits { rtf: 0.03 });

        assert!(warm_as(
            &history,
            &downloads,
            &microphone,
            "0.2.0+abc1234",
            fits,
            &warms
        ));
        assert_eq!(warms.get(), 1);
        assert_eq!(
            history.setting(SEPARATOR_WARMED_SETTING).as_deref(),
            Some("0.2.0+abc1234")
        );
        assert_eq!(downloads.verdict(), fits, "kept for the checklist");

        assert!(!warm_as(
            &history,
            &downloads,
            &microphone,
            "0.2.0+abc1234",
            fits,
            &warms
        ));
        assert_eq!(warms.get(), 1, "once");
    }

    #[test]
    fn the_same_build_does_not_warm_again() {
        let history = HistoryHandle::in_memory_for_test();
        history
            .set_setting(SEPARATOR_WARMED_SETTING, "0.2.0+abc1234")
            .unwrap();
        let (downloads, microphone) = (Downloads::default(), MicrophoneOwner::default());
        let warms = std::cell::Cell::new(0);
        let found = std::cell::Cell::new(false);
        let warmed = warm_new_build(
            &history,
            &downloads,
            &microphone,
            "0.2.0+abc1234",
            || {
                found.set(true);
                warm_test_model()
            },
            || false,
            |_| {
                warms.set(1);
                let_go(Some(LiveSeparation::Fits { rtf: 0.03 }))
            },
        );
        assert!(!warmed);
        assert_eq!(warms.get(), 0);
        assert!(!found.get(), "not even the model is looked for");
        assert_eq!(downloads.verdict(), None);
    }

    #[test]
    fn no_warm_while_the_microphone_is_in_use() {
        let history = HistoryHandle::in_memory_for_test();
        let (downloads, microphone) = (Downloads::default(), MicrophoneOwner::default());
        let warms = std::cell::Cell::new(0);
        let fits = Some(LiveSeparation::Fits { rtf: 0.03 });
        let meeting = microphone.for_meeting().expect("free");

        assert!(!warm_as(
            &history,
            &downloads,
            &microphone,
            "0.2.0+abc1234",
            fits,
            &warms
        ));
        assert_eq!(warms.get(), 0, "nothing loaded or timed");
        assert_eq!(
            history.setting(SEPARATOR_WARMED_SETTING),
            None,
            "tried again"
        );

        drop(meeting);
        assert!(warm_as(
            &history,
            &downloads,
            &microphone,
            "0.2.0+abc1234",
            fits,
            &warms
        ));
        assert_eq!(warms.get(), 1);
    }

    #[test]
    fn a_warm_up_that_fails_writes_no_stamp() {
        let history = HistoryHandle::in_memory_for_test();
        let (downloads, microphone) = (Downloads::default(), MicrophoneOwner::default());
        let warms = std::cell::Cell::new(0);
        for failed in [None, Some(LiveSeparation::CheckFailed)] {
            assert!(!warm_as(
                &history,
                &downloads,
                &microphone,
                "0.2.0+abc1234",
                failed,
                &warms
            ));
            assert_eq!(
                history.setting(SEPARATOR_WARMED_SETTING),
                None,
                "{failed:?}"
            );
            assert_eq!(downloads.verdict(), None);
        }
        assert_eq!(warms.get(), 2);
    }

    #[test]
    fn a_slow_reading_at_launch_is_stamped_but_not_kept() {
        // Launch work can slow the check on a fast computer: the compile was
        // paid, so the build is stamped, but the first meeting measures again.
        let history = HistoryHandle::in_memory_for_test();
        let (downloads, microphone) = (Downloads::default(), MicrophoneOwner::default());
        let warms = std::cell::Cell::new(0);
        let slow = Some(LiveSeparation::TooSlow { rtf: 0.125 });
        assert!(warm_as(
            &history,
            &downloads,
            &microphone,
            "0.2.0+abc1234",
            slow,
            &warms
        ));
        assert_eq!(
            history.setting(SEPARATOR_WARMED_SETTING).as_deref(),
            Some("0.2.0+abc1234")
        );
        assert_eq!(downloads.verdict(), None, "not kept for the checklist");
    }

    #[test]
    fn a_verdict_for_a_model_gone_meanwhile_is_not_kept() {
        let history = HistoryHandle::in_memory_for_test();
        let (downloads, microphone) = (Downloads::default(), MicrophoneOwner::default());
        let asked = std::cell::Cell::new(0);
        // Found for the warm-up, then removed while it ran.
        let find = || {
            asked.set(asked.get() + 1);
            (asked.get() == 1).then(|| warm_test_model().unwrap())
        };
        let warmed = warm_new_build(
            &history,
            &downloads,
            &microphone,
            "0.2.0+abc1234",
            find,
            || false,
            |_| let_go(Some(LiveSeparation::Fits { rtf: 0.03 })),
        );
        assert!(warmed, "the compile was paid");
        assert_eq!(downloads.verdict(), None);
    }

    #[test]
    fn no_warm_while_a_meeting_job_runs() {
        let history = HistoryHandle::in_memory_for_test();
        let (downloads, microphone) = (Downloads::default(), MicrophoneOwner::default());
        let warms = std::cell::Cell::new(0);
        let warmed = warm_new_build(
            &history,
            &downloads,
            &microphone,
            "0.2.0+abc1234",
            warm_test_model,
            || true,
            |_| {
                warms.set(1);
                let_go(Some(LiveSeparation::Fits { rtf: 0.03 }))
            },
        );
        assert!(!warmed);
        assert_eq!(warms.get(), 0, "nothing loaded or timed");
        assert_eq!(
            history.setting(SEPARATOR_WARMED_SETTING),
            None,
            "tried again"
        );
    }

    #[test]
    fn a_microphone_claimed_during_the_warm_up_writes_no_stamp() {
        let history = HistoryHandle::in_memory_for_test();
        let (downloads, microphone) = (Downloads::default(), MicrophoneOwner::default());
        let mut claim = None;
        let warmed = warm_new_build(
            &history,
            &downloads,
            &microphone,
            "0.2.0+abc1234",
            warm_test_model,
            || false,
            |_| {
                claim = Some(microphone.for_dictation().expect("free"));
                let_go(Some(LiveSeparation::Fits { rtf: 0.03 }))
            },
        );
        assert!(!warmed);
        assert_eq!(history.setting(SEPARATOR_WARMED_SETTING), None);
        assert_eq!(downloads.verdict(), None);
        drop(claim);
    }

    #[test]
    fn the_warm_up_waits_for_the_engine_to_open() {
        let opened = Arc::new(AtomicBool::new(false));
        let flip = Arc::clone(&opened);
        let flipper = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(60));
            flip.store(true, Ordering::SeqCst);
        });
        let started = Instant::now();
        assert!(wait_until_open(
            || opened.load(Ordering::SeqCst),
            std::time::Duration::from_secs(5)
        ));
        assert!(
            started.elapsed() >= std::time::Duration::from_millis(50),
            "returned before the engine opened"
        );
        flipper.join().unwrap();
    }

    #[test]
    fn the_warm_up_gives_up_waiting_for_an_engine_that_never_opens() {
        let started = Instant::now();
        assert!(!wait_until_open(
            || false,
            std::time::Duration::from_millis(60)
        ));
        assert!(started.elapsed() >= std::time::Duration::from_millis(50));
    }

    #[test]
    fn no_warm_without_the_model_or_once_quitting() {
        let history = HistoryHandle::in_memory_for_test();
        let (downloads, microphone) = (Downloads::default(), MicrophoneOwner::default());
        let warms = std::cell::Cell::new(0);
        let warm = |_: &std::path::Path| {
            warms.set(warms.get() + 1);
            let_go(Some(LiveSeparation::Fits { rtf: 0.03 }))
        };
        assert!(!warm_new_build(
            &history,
            &downloads,
            &microphone,
            "b",
            || None,
            || false,
            warm
        ));
        downloads.begin_quitting();
        let fits = Some(LiveSeparation::Fits { rtf: 0.03 });
        assert!(!warm_as(
            &history,
            &downloads,
            &microphone,
            "b",
            fits,
            &warms
        ));
        assert_eq!(warms.get(), 0);
        assert_eq!(history.setting(SEPARATOR_WARMED_SETTING), None);
    }

    #[test]
    fn turbo_landing_while_medium_runs_switches_to_it() {
        use macalla_engines::models::WHISPER_LARGE_V3_TURBO;
        let ready = |_: &str| true;
        let history = HistoryHandle::in_memory_for_test();
        history.choose_local("whisper-medium").unwrap();
        assert_eq!(
            landed_command(&history, &WHISPER_LARGE_V3_TURBO, &ready),
            Some(Command::SwitchEngine)
        );
        // Anyone else is only told to open their engine again, as before.
        history.choose_local(PARAKEET_TDT_V3.engine).unwrap();
        assert_eq!(
            landed_command(&history, &WHISPER_LARGE_V3_TURBO, &ready),
            Some(Command::ReopenEngine)
        );
        let none = HistoryHandle::in_memory_for_test();
        assert_eq!(
            landed_command(&none, &WHISPER_LARGE_V3_TURBO, &ready),
            Some(Command::ReopenEngine)
        );
    }

    #[test]
    fn a_model_the_live_session_runs_on_is_never_removed() {
        use macalla_engines::models::WHISPER_MEDIUM;
        // Turbo installed, so the choice reads as turbo, but the session
        // has not switched yet and still has medium loaded.
        assert!(removal_refusal(
            &WHISPER_MEDIUM,
            Some("whisper-large-v3-turbo"),
            Some("whisper-medium"),
            false
        )
        .is_some());
        assert!(removal_refusal(
            &WHISPER_MEDIUM,
            Some("whisper-large-v3-turbo"),
            Some("whisper-large-v3-turbo"),
            false
        )
        .is_none());
        // Before the first open, the choice alone decides, as before.
        assert!(removal_refusal(&WHISPER_MEDIUM, Some("whisper-medium"), None, false).is_some());
        assert!(
            removal_refusal(&PARAKEET_TDT_V3, Some(WHISPER_SMALL_EN.engine), None, false).is_none()
        );
    }

    #[test]
    fn the_replaced_row_follows_the_engine_the_live_session_runs() {
        let (table, store, dir) = small_replaced("replaced-live");
        let (old, by) = (&table[0].old, &table[0].by);
        place(&store, old);
        place(&store, by);
        // The choice reads as turbo, but medium is what is loaded.
        assert_eq!(
            replaced_views_among(
                &store,
                table,
                running_engine(Some("whisper-medium"), "whisper-large-v3-turbo")
            )[0]
            .action,
            ReplacedAction::Download
        );
        assert_eq!(
            replaced_views_among(
                &store,
                table,
                running_engine(None, "whisper-large-v3-turbo")
            )[0]
            .action,
            ReplacedAction::Remove
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn landing_chooses_only_the_engine_waiting_on_that_model() {
        let history = HistoryHandle::in_memory_for_test();
        let ready = |_: &str| true;
        assert!(
            !choose_landed(&history, &PARAKEET_TDT_V3, &ready),
            "none waits"
        );
        history.set_pending_engine(PARAKEET_TDT_V3.engine).unwrap();
        assert!(!choose_landed(&history, &WHISPER_SMALL_EN, &ready));
        assert!(!choose_landed(
            &history,
            &models::NEMOTRON_DIARIZATION,
            &ready
        ));
        assert_eq!(
            history.pending_engine().as_deref(),
            Some(PARAKEET_TDT_V3.engine),
            "another model landing leaves it waiting"
        );
    }

    #[test]
    fn a_held_microphone_claim_stops_the_check_before_it_runs() {
        let microphone = crate::dictation::MicrophoneOwner::default();
        let _meeting = microphone.for_meeting().expect("free");
        let ran = std::cell::Cell::new(false);
        let verdict = check_when_idle(
            &microphone,
            || {
                ran.set(true);
                LiveSeparation::Fits { rtf: 0.03 }
            },
            || {},
        );
        assert_eq!(verdict, None, "asked again later");
        assert!(
            !ran.get(),
            "nothing loaded or timed while a meeting records"
        );
    }

    #[test]
    fn removing_the_separation_model_counts_as_a_skip_and_drops_its_verdict() {
        let history = HistoryHandle::in_memory_for_test();
        let downloads = Downloads::default();
        downloads.set_verdict(Some(LiveSeparation::Fits { rtf: 0.03 }));
        after_remove(&history, &downloads, &models::NEMOTRON_DIARIZATION).unwrap();
        assert!(
            history.separation_skipped(),
            "the checklist must not fetch it again"
        );
        assert_eq!(downloads.verdict(), None);
    }

    #[test]
    fn removing_an_engines_model_stops_only_that_engine_waiting() {
        let history = HistoryHandle::in_memory_for_test();
        let downloads = Downloads::default();
        history.set_pending_engine(PARAKEET_TDT_V3.engine).unwrap();
        after_remove(&history, &downloads, &WHISPER_SMALL_EN).unwrap();
        assert_eq!(
            history.pending_engine().as_deref(),
            Some(PARAKEET_TDT_V3.engine)
        );
        after_remove(&history, &downloads, &PARAKEET_TDT_V3).unwrap();
        assert_eq!(history.pending_engine(), None);
        assert!(!history.separation_skipped());
    }

    #[test]
    fn a_stopped_download_stops_the_engine_waiting_and_a_failed_one_keeps_it() {
        let history = HistoryHandle::in_memory_for_test();
        history.set_pending_engine(PARAKEET_TDT_V3.engine).unwrap();
        after_failed_download(&history, &PARAKEET_TDT_V3, false);
        assert_eq!(
            history.pending_engine().as_deref(),
            Some(PARAKEET_TDT_V3.engine),
            "kept for a retry"
        );
        after_failed_download(&history, &PARAKEET_TDT_V3, true);
        assert_eq!(history.pending_engine(), None);
    }

    #[test]
    fn the_waiting_engines_model_landing_chooses_it_and_switches_to_it() {
        let history = HistoryHandle::in_memory_for_test();
        history.set_pending_engine(PARAKEET_TDT_V3.engine).unwrap();
        assert_eq!(
            landed_command(&history, &PARAKEET_TDT_V3, &|_| false),
            Some(Command::ReopenEngine),
            "not ready: nothing chosen"
        );
        assert_eq!(
            history.pending_engine().as_deref(),
            Some(PARAKEET_TDT_V3.engine)
        );
        assert_eq!(
            landed_command(&history, &PARAKEET_TDT_V3, &|engine| {
                engine == PARAKEET_TDT_V3.engine
            }),
            Some(Command::SwitchEngine)
        );
        assert_eq!(
            history.engine_choice().as_deref(),
            Some(PARAKEET_TDT_V3.engine)
        );
        assert_eq!(history.pending_engine(), None);
        assert_eq!(
            landed_command(&history, &models::NEMOTRON_DIARIZATION, &|_| true),
            None
        );
    }

    #[test]
    fn an_engine_left_waiting_on_a_model_already_here_is_chosen() {
        let history = HistoryHandle::in_memory_for_test();
        assert!(!choose_waiting_if_ready(&history, &|_| true), "none waits");
        history.set_pending_engine(PARAKEET_TDT_V3.engine).unwrap();
        assert!(!choose_waiting_if_ready(&history, &|_| false));
        assert_eq!(
            history.pending_engine().as_deref(),
            Some(PARAKEET_TDT_V3.engine),
            "still downloading: it keeps waiting"
        );
        assert!(choose_waiting_if_ready(&history, &|engine| {
            engine == PARAKEET_TDT_V3.engine
        }));
        assert_eq!(
            history.engine_choice().as_deref(),
            Some(PARAKEET_TDT_V3.engine)
        );
        assert_eq!(history.pending_engine(), None);
        assert!(!choose_waiting_if_ready(&history, &|_| true), "chosen once");
    }

    #[test]
    fn the_checklist_leaves_a_landing_model_to_its_own_download() {
        let history = HistoryHandle::in_memory_for_test();
        history.set_pending_engine(PARAKEET_TDT_V3.engine).unwrap();
        let downloads = Downloads::default();
        let ready = |_: &str| true;

        let warming = downloads.enter_warm_up().expect("not quitting");
        assert!(
            !choose_waiting_unless_busy(&history, &downloads, &ready),
            "a warm-up is counted in"
        );
        drop(warming);
        let flag = || Arc::new(AtomicBool::new(false));
        downloads
            .active
            .lock()
            .unwrap()
            .insert(PARAKEET_TDT_V3.id.to_string(), flag());
        assert!(
            !choose_waiting_unless_busy(&history, &downloads, &ready),
            "its download is still active"
        );
        assert_eq!(
            history.pending_engine().as_deref(),
            Some(PARAKEET_TDT_V3.engine)
        );

        let mut active = downloads.active.lock().unwrap();
        active.clear();
        active.insert(WHISPER_SMALL_EN.id.to_string(), flag());
        drop(active);
        assert!(
            choose_waiting_unless_busy(&history, &downloads, &ready),
            "another model's download does not hold it"
        );
        assert_eq!(
            history.engine_choice().as_deref(),
            Some(PARAKEET_TDT_V3.engine)
        );
        assert_eq!(history.pending_engine(), None);
    }

    #[test]
    fn a_landed_download_stays_busy_across_its_hand_off_to_the_warm_up() {
        let downloads = Downloads::default();
        let engine = PARAKEET_TDT_V3.engine;
        downloads.active.lock().unwrap().insert(
            PARAKEET_TDT_V3.id.to_string(),
            Arc::new(AtomicBool::new(false)),
        );
        assert!(downloads.landing_or_downloading(engine), "before");
        let between = std::cell::Cell::new(None);
        let warming = downloads
            .hand_off(PARAKEET_TDT_V3.id, true, &|| {
                between.set(Some(downloads.landing_or_downloading(engine)));
            })
            .expect("not quitting");
        assert_eq!(between.get(), Some(true), "between its two steps");
        assert!(!downloads
            .active
            .lock()
            .unwrap()
            .contains_key(PARAKEET_TDT_V3.id));
        assert!(
            downloads.landing_or_downloading(engine),
            "right after, while the warm-up is held"
        );
        drop(warming);
        assert!(!downloads.landing_or_downloading(engine), "once it is done");
    }

    #[test]
    fn a_download_that_did_not_land_hands_off_to_no_warm_up() {
        let downloads = Downloads::default();
        downloads.active.lock().unwrap().insert(
            PARAKEET_TDT_V3.id.to_string(),
            Arc::new(AtomicBool::new(false)),
        );
        assert!(downloads.finish_active(PARAKEET_TDT_V3.id, false).is_none());
        assert!(!downloads.landing_or_downloading(PARAKEET_TDT_V3.engine));
    }

    /// What `run` logs, at the app's default level.
    fn captured_logs(run: impl FnOnce()) -> String {
        #[derive(Clone, Default)]
        struct Buffer(Arc<Mutex<Vec<u8>>>);
        impl std::io::Write for Buffer {
            fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
                self.0.lock().unwrap().extend_from_slice(bytes);
                Ok(bytes.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        let buffer = Buffer::default();
        let writer = buffer.clone();
        let subscriber = tracing_subscriber::fmt()
            .with_writer(move || writer.clone())
            .with_ansi(false)
            .finish();
        tracing::subscriber::with_default(subscriber, run);
        let bytes = buffer.0.lock().unwrap().clone();
        String::from_utf8(bytes).unwrap()
    }

    #[test]
    fn only_a_landed_model_that_is_not_ready_is_warned_about() {
        let history = HistoryHandle::in_memory_for_test();
        history.set_pending_engine(PARAKEET_TDT_V3.engine).unwrap();
        let asked = captured_logs(|| assert!(!choose_waiting_if_ready(&history, &|_| false)));
        assert!(
            !asked.contains("still not ready"),
            "asked while downloading: {asked}"
        );
        let landed = captured_logs(|| {
            assert!(!choose_landed(&history, &PARAKEET_TDT_V3, &|_| false));
        });
        assert!(landed.contains("still not ready"), "landed: {landed}");
    }

    #[test]
    fn a_separator_that_would_not_load_counts_as_a_failed_check() {
        assert_eq!(landed_verdict(None), LiveSeparation::CheckFailed);
        assert_eq!(
            landed_verdict(Some(LiveSeparation::TooSlow { rtf: 0.125 })),
            LiveSeparation::TooSlow { rtf: 0.125 }
        );
    }

    #[test]
    fn the_last_verdict_is_kept_until_cleared() {
        let downloads = Downloads::default();
        assert_eq!(downloads.verdict(), None);
        downloads.set_verdict(Some(LiveSeparation::Fits { rtf: 0.03 }));
        assert_eq!(
            downloads.clone().verdict(),
            Some(LiveSeparation::Fits { rtf: 0.03 }),
            "shared by every clone of the managed state"
        );
        downloads.set_verdict(None);
        assert_eq!(downloads.verdict(), None);
    }

    #[test]
    fn an_unknown_engine_is_refused_with_the_models_pages_own_sentence() {
        let refused = plan_choice("no-such-engine").expect_err("not an engine");
        assert_eq!(
            refused,
            CommandError::from("That is not an engine Macalla knows about.")
        );
    }

    #[test]
    fn an_engine_with_no_model_to_fetch_is_never_planned_as_a_download() {
        // Apple Speech needs no download: chosen now where it runs, refused
        // where it does not, never downloaded.
        assert!(!matches!(
            plan_choice("apple-speech"),
            Ok(Plan::Download(_))
        ));
    }

    #[test]
    fn quitting_waits_for_a_warm_up_in_progress() {
        let downloads = Downloads::default();
        let guard = downloads.enter_warm_up().expect("nothing is quitting yet");
        let done = Arc::new(AtomicBool::new(false));
        let thread = {
            let done = Arc::clone(&done);
            std::thread::spawn(move || {
                std::thread::sleep(std::time::Duration::from_millis(20));
                // Stored before the guard drops: `wait_until` waking because
                // the drop counted the warm-up out must always see this
                // already true, never race it.
                done.store(true, Ordering::Relaxed);
                drop(guard);
            })
        };

        downloads.begin_quitting();
        let started = Instant::now();
        let finished = downloads.wait_until(started + std::time::Duration::from_secs(1));
        let elapsed = started.elapsed();

        assert!(finished);
        assert!(done.load(Ordering::Relaxed));
        // A `wait_until` that (wrongly) returned immediately could still
        // find `done` already true, and this test would pass for the wrong
        // reason, if the assertions above it happened to run more than
        // 20 ms after the thread was spawned. This is the check that
        // `wait_until` actually waited for the warm-up rather than racing
        // it: 15 ms gives margin under the real 20 ms sleep without making
        // the test flake on its own.
        assert!(
            elapsed >= std::time::Duration::from_millis(15),
            "wait_until returned too fast to have actually waited: {elapsed:?}"
        );
        thread.join().unwrap();
    }

    #[test]
    fn a_warm_up_alone_enters_only_when_none_is_counted_in() {
        let downloads = Downloads::default();
        let other = downloads.enter_warm_up().expect("not quitting");
        assert!(
            downloads.enter_warm_up_alone().is_none(),
            "one is counted in"
        );
        drop(other);

        let alone = downloads.enter_warm_up_alone().expect("none counted in");
        assert!(downloads.warming());
        assert!(
            downloads.enter_warm_up_alone().is_none(),
            "it counts itself"
        );
        drop(alone);
        assert!(!downloads.warming());

        downloads.begin_quitting();
        assert!(
            downloads.enter_warm_up_alone().is_none(),
            "nor once quitting"
        );
    }

    #[test]
    fn a_warm_up_starting_after_quitting_is_skipped() {
        let downloads = Downloads::default();

        downloads.begin_quitting();
        assert!(downloads.wait_until(Instant::now() + std::time::Duration::from_secs(1)));
        assert!(downloads.enter_warm_up().is_none());
    }

    #[test]
    fn quitting_gives_up_at_the_deadline_on_a_warm_up_that_never_ends() {
        let downloads = Downloads::default();
        let guard = downloads.enter_warm_up().expect("nothing is quitting yet");

        downloads.begin_quitting();
        let finished = downloads.wait_until(Instant::now() + std::time::Duration::from_millis(50));

        assert!(!finished);
        drop(guard); // let the gate go so nothing else hangs
    }
}
