// SPDX-License-Identifier: MIT
//! "Save meetings as Markdown": a copy of each kept meeting as a file in a
//! folder the person chose. Off until they turn it on and choose a folder.
//!
//! The library stays the one source of truth. This module owns the card's
//! settings (in History's `meta` table, like the other choices), the
//! triggers, and the translation of typed reasons into the catalogue's words
//! (`meeting_copy_words.rs`). The file's format is
//! `macalla_core::meeting_file` and finding, merging and writing it is
//! `macalla_session::meeting_copy`; neither is repeated here.
//!
//! Nothing here waits on a disk. A trigger ([`changed`]) only puts the
//! meeting's id on the session's queue; one background thread then reads the
//! meeting from the library (taking its lock for that read alone), renders it
//! and writes the file, so a folder on a sync service or a network volume
//! that stalls holds up the copy and nothing else. A failed write is kept as
//! a typed reason for the card and touches nothing in the library.

use macalla_core::meetings::{Meeting, Origin};
use macalla_session::meeting_copy::{Copier, CopyError, Job, Persisted, Saved, Source, Step};
use serde::Serialize;
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};
use tauri::{AppHandle, Manager, State, Wry};
use tauri_plugin_dialog::DialogExt;

use crate::command_error::{CommandError, OrSay};
use crate::files::{kept_part_views, turn_views};
use crate::history::HistoryHandle;
use crate::library::Library;
use crate::meeting_copy_words as words;

/// A change to a meeting is written once this long has passed, whatever
/// number of changes it was.
const WINDOW: Duration = Duration::from_secs(2);
/// Quitting waits no longer than this on the copy.
const QUIT_BOUND: Duration = Duration::from_secs(2);

const ON_SETTING: &str = "meeting_copy";
const FOLDER_SETTING: &str = "meeting_copy_folder";
const TRANSCRIPT_SETTING: &str = "meeting_copy_transcript";
const OFFSET_SETTING: &str = "meeting_copy_offset";
/// The meetings queued and not yet written, as ids joined by commas.
const PENDING_SETTING: &str = "meeting_copy_pending";
/// Every meeting was being written and not all were yet.
const PENDING_ALL_SETTING: &str = "meeting_copy_pending_all";
/// The folder, the library and where each meeting's file was last seen.
const PATHS_SETTING: &str = "meeting_copy_paths";

/// The suggested folder's name, inside Documents.
const SUGGESTED_NAME: &str = "Macalla Meetings";

static COPIER: OnceLock<Copier> = OnceLock::new();
/// When quitting began.
static QUIT_BEGUN: OnceLock<Instant> = OnceLock::new();

/// How long to wait for the copy at quit: to the quit's own deadline, but no
/// later than [`QUIT_BOUND`] after the copy was told to stop.
pub(crate) fn quit_wait_until(deadline: Instant, begun: Option<Instant>) -> Instant {
    begun.map_or(deadline, |at| deadline.min(at + QUIT_BOUND))
}
static FAILURES: Mutex<Failures> = Mutex::new(Failures {
    count: 0,
    by_meeting: BTreeMap::new(),
});

/// Why each meeting's last save failed, in the order they failed: a meeting
/// that saves again is no longer failing, and the card tells of the latest.
struct Failures {
    count: u64,
    by_meeting: BTreeMap<i64, (u64, CopyError)>,
}

fn failures() -> std::sync::MutexGuard<'static, Failures> {
    FAILURES.lock().unwrap_or_else(|p| p.into_inner())
}

fn latest_failure() -> Option<CopyError> {
    let failures = failures();
    failures
        .by_meeting
        .values()
        .max_by_key(|(order, _)| *order)
        .map(|(_, error)| error.clone())
}

fn record_outcome(id: i64, error: Option<CopyError>) {
    let mut failures = failures();
    match error {
        None => {
            failures.by_meeting.remove(&id);
        }
        Some(error) => {
            failures.count += 1;
            let order = failures.count;
            failures.by_meeting.insert(id, (order, error));
        }
    }
}

fn clear_failures() {
    failures().by_meeting.clear();
}

// Where a test sends triggers: the copier it started, on its own thread, so
// no other test's library reaches it.
#[cfg(test)]
thread_local! {
    static TEST_COPIER: std::cell::RefCell<Option<Arc<Copier>>> = const { std::cell::RefCell::new(None) };
}

/// Start the copy's thread. It idles until a meeting changes.
pub(crate) fn start(history: HistoryHandle, library: Library) {
    let copier = Copier::start(Arc::new(Live::new(history, library)), WINDOW);
    if COPIER.set(copier).is_err() {
        tracing::warn!("the meeting copy was started twice");
    }
}

/// Meeting `id` was kept or changed: copy it soon. Queues and returns, from
/// any thread, whatever lock the caller holds; nothing happens while the
/// copy is off.
pub(crate) fn changed(id: i64) {
    #[cfg(test)]
    if let Some(copier) = TEST_COPIER.with(|c| c.borrow().clone()) {
        copier.changed(id);
        return;
    }
    if let Some(copier) = COPIER.get() {
        copier.changed(id);
    }
}

fn copy_everything() {
    if let Some(copier) = COPIER.get() {
        copier.copy_all();
    }
}

/// Start stopping the copy for quitting, and return at once: saves already
/// waiting are written, the rest stays queued for the next launch, and all of
/// it ends within [`QUIT_BOUND`] whatever the disk does.
pub(crate) fn begin_shutdown() {
    let _ = QUIT_BEGUN.set(Instant::now());
    if let Some(copier) = COPIER.get() {
        copier.begin_shutdown(QUIT_BOUND);
    }
}

/// Wait for the copy to stop, no later than `deadline`. False when it was
/// still writing then; true when it stopped, or never started.
pub(crate) fn wait_for_shutdown(deadline: Instant) -> bool {
    let Some(copier) = COPIER.get() else {
        return true;
    };
    let until = quit_wait_until(deadline, QUIT_BEGUN.get().copied());
    let stopped = copier.wait(until);
    if !stopped {
        tracing::warn!("the meeting copy was still writing when Macalla quit");
    }
    stopped
}

/// What the background thread asks of the app.
struct Live {
    history: HistoryHandle,
    library: Library,
    library_id: OnceLock<String>,
}

impl Live {
    fn new(history: HistoryHandle, library: Library) -> Self {
        Self {
            history,
            library,
            library_id: OnceLock::new(),
        }
    }

    fn library_id(&self) -> Option<&str> {
        if self.library_id.get().is_none() {
            self.library_id.set(self.library.library_id()?).ok();
        }
        self.library_id.get().map(String::as_str)
    }
}

impl Source for Live {
    fn folder(&self) -> Option<PathBuf> {
        Settings::read(&self.history).target()
    }

    fn render(&self, id: i64) -> Option<Job> {
        let settings = Settings::read(&self.history);
        let library_id = self.library_id()?;
        // The library's lock is held for this read and no longer.
        let meeting = self.library.meeting(id).ok().flatten()?;
        render_meeting(
            &meeting,
            library_id,
            settings.transcript,
            settings.utc_offset_minutes,
        )
    }

    fn all(&self) -> Vec<i64> {
        self.library.kept_ids()
    }

    fn outcome(&self, id: i64, result: Result<Saved, CopyError>) {
        if let Err(error) = &result {
            tracing::warn!(%error, "a meeting could not be copied to its folder");
        }
        record_outcome(id, result.err());
    }

    fn load(&self) -> Persisted {
        let pending = self
            .history
            .setting(PENDING_SETTING)
            .map(|ids| ids.split(',').filter_map(|id| id.parse().ok()).collect())
            .unwrap_or_default();
        let paths = self
            .history
            .setting(PATHS_SETTING)
            .and_then(|json| serde_json::from_str::<KeptPaths>(&json).ok())
            .map(|kept| {
                let paths = kept
                    .paths
                    .into_iter()
                    .filter_map(|(id, path)| Some((id.parse().ok()?, PathBuf::from(path))))
                    .collect();
                (PathBuf::from(kept.folder), kept.library, paths)
            });
        Persisted {
            pending,
            all: self.history.setting(PENDING_ALL_SETTING).as_deref() == Some("on"),
            paths,
        }
    }

    fn store_pending(&self, ids: &[i64], all: bool) {
        let ids: Vec<String> = ids.iter().map(i64::to_string).collect();
        let kept = self
            .history
            .set_setting(PENDING_SETTING, &ids.join(","))
            .and_then(|()| {
                self.history
                    .set_setting(PENDING_ALL_SETTING, if all { "on" } else { "" })
            });
        if let Err(error) = kept {
            tracing::warn!(%error, "the meetings still to copy were not kept");
        }
    }

    fn store_paths(&self, folder: &Path, library: &str, paths: &HashMap<i64, PathBuf>) {
        let kept = KeptPaths {
            folder: folder.to_string_lossy().into_owned(),
            library: library.to_string(),
            // A name that is not text cannot be kept; its file is found by a scan.
            paths: paths
                .iter()
                .filter_map(|(id, path)| Some((id.to_string(), path.to_str()?.to_string())))
                .collect(),
        };
        if let Ok(json) = serde_json::to_string(&kept) {
            if let Err(error) = self.history.set_setting(PATHS_SETTING, &json) {
                tracing::warn!(%error, "where meeting files are was not kept");
            }
        }
    }
}

/// Where each meeting's file was last seen, as kept.
#[derive(serde::Serialize, serde::Deserialize)]
struct KeptPaths {
    folder: String,
    library: String,
    paths: BTreeMap<String, String>,
}

/// The card's choices.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Settings {
    pub on: bool,
    pub folder: Option<PathBuf>,
    pub transcript: bool,
    /// The person's offset from UTC, as the page last said it, for the
    /// dates in a file.
    pub utc_offset_minutes: i32,
}

impl Settings {
    pub(crate) fn from_meta(get: &dyn Fn(&str) -> Option<String>) -> Self {
        Self {
            on: get(ON_SETTING).as_deref() == Some("on"),
            folder: get(FOLDER_SETTING)
                .filter(|folder| !folder.is_empty())
                .map(PathBuf::from),
            // On until the person turns it off.
            transcript: get(TRANSCRIPT_SETTING).as_deref() != Some("off"),
            utc_offset_minutes: get(OFFSET_SETTING)
                .and_then(|minutes| minutes.parse().ok())
                .unwrap_or(0),
        }
    }

    fn read(history: &HistoryHandle) -> Self {
        Self::from_meta(&|key| history.setting(key))
    }

    /// The folder to write to: set only when the copy is on and has one.
    pub(crate) fn target(&self) -> Option<PathBuf> {
        self.folder.clone().filter(|_| self.on)
    }
}

/// A service that keeps a folder's files in the cloud.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Synced {
    ICloud,
    OneDrive,
    /// Another provider's folder under macOS's `CloudStorage`.
    Other,
}

/// `path` in lower case with `/` between its parts and none at the end, so
/// a Windows path and a macOS one compare the same way on any host.
fn plain(path: &str) -> String {
    path.replace('\\', "/")
        .to_lowercase()
        .trim_end_matches('/')
        .to_string()
}

/// The part of `path` below `root`, when it is in it.
fn below<'a>(path: &'a str, root: &str) -> Option<&'a str> {
    if root.is_empty() {
        return None;
    }
    let rest = path.strip_prefix(root)?;
    match rest.strip_prefix('/') {
        Some(inside) => Some(inside),
        None if rest.is_empty() => Some(""),
        None => None,
    }
}

/// The sync service `path` is in, when it can be told: below
/// `~/Library/Mobile Documents` (iCloud Drive) or `~/Library/CloudStorage/*`
/// on macOS, or below one of the `OneDrive`, `OneDriveConsumer` or
/// `OneDriveCommercial` folders `env` names on Windows. `home` is the
/// person's home folder and `env` reads an environment variable.
pub(crate) fn synced_service(
    path: &Path,
    home: Option<&Path>,
    env: &dyn Fn(&str) -> Option<String>,
) -> Option<Synced> {
    let path = plain(&path.to_string_lossy());
    if path.is_empty() {
        return None;
    }
    if let Some(home) = home.map(|home| plain(&home.to_string_lossy())) {
        if below(&path, &format!("{home}/library/mobile documents")).is_some() {
            return Some(Synced::ICloud);
        }
        let storage = below(&path, &format!("{home}/library/cloudstorage"));
        if let Some(provider) = storage.and_then(|inside| inside.split('/').next()) {
            if provider.starts_with("onedrive") {
                return Some(Synced::OneDrive);
            }
            if !provider.is_empty() {
                return Some(Synced::Other);
            }
        }
    }
    ["OneDrive", "OneDriveConsumer", "OneDriveCommercial"]
        .into_iter()
        .filter_map(env)
        .any(|root| below(&path, &plain(&root)).is_some())
        .then_some(Synced::OneDrive)
}

/// The folder the card suggests: `Macalla Meetings` in Documents, or in
/// `Documents` under the home folder where the system has no documents
/// folder (Linux with `XDG_DOCUMENTS_DIR` unset).
pub(crate) fn suggested_folder(
    documents: Option<PathBuf>,
    home: Option<PathBuf>,
) -> Option<PathBuf> {
    documents
        .or_else(|| home.map(|home| home.join("Documents")))
        .map(|documents| documents.join(SUGGESTED_NAME))
}

/// `meeting` rendered as a file, or `None` while it has not ended: a meeting
/// is never copied while it records.
pub(crate) fn render_meeting(
    meeting: &Meeting,
    library: &str,
    include_transcript: bool,
    utc_offset_minutes: i32,
) -> Option<Job> {
    use crate::meeting_words as w;
    use macalla_core::markdown::{DocItem, DocSummary, DocTurn, Document, Words};
    let ended_ms = meeting.ended_ms?;
    let live = meeting.origin == Origin::Live;
    let turns = turn_views(
        meeting.turns.clone(),
        &meeting.voices,
        &meeting.voice_names,
        live,
    );
    let people: Vec<String> =
        macalla_core::meetings::people(turns.iter().filter_map(|turn| turn.label.as_deref()))
            .into_iter()
            .map(str::to_string)
            .collect();
    let title = crate::library::title(&meeting.title, &meeting.origin);
    let items = |pick: fn(&crate::files::PartView) -> &Vec<crate::files::ItemView>,
                 parts: &[crate::files::PartView]| {
        parts
            .iter()
            .flat_map(pick)
            .map(|item| DocItem {
                text: item.text.clone(),
                owner: item.owner.clone(),
                quote: item.quote.clone(),
                said: item.said.clone(),
            })
            .collect()
    };
    let body = Document {
        title: title.clone(),
        notes: meeting.notes.clone(),
        summary: meeting.summary.as_deref().map(|parts| {
            let parts = kept_part_views(parts, &turns);
            DocSummary {
                key_points: items(|p| &p.key_points, &parts),
                decisions: items(|p| &p.decisions, &parts),
                action_items: items(|p| &p.action_items, &parts),
            }
        }),
        summary_out_of_date: meeting.summary.as_deref().is_some_and(|parts| {
            macalla_core::meetings::summary_notes_out_of_date(parts, &meeting.notes)
        }),
        turns: turns
            .iter()
            .map(|turn| DocTurn {
                speaker: turn.label.clone().or_else(|| turn.speaker.clone()),
                start_ms: turn.start_ms,
                text: turn.text.clone(),
            })
            .collect(),
    };
    let rendered = macalla_core::meeting_file::render(
        &macalla_core::meeting_file::MeetingFile {
            id: meeting.id,
            library,
            title: &title,
            started_ms: meeting.started_ms,
            ended_ms: Some(ended_ms),
            utc_offset_minutes,
            people: &people,
            folder: meeting.folder.as_deref(),
            body: &body,
            include_transcript,
        },
        &Words {
            key_points: w::KEY_POINTS,
            decisions: w::DECISIONS,
            action_items: w::ACTION_ITEMS,
            notes: w::MY_NOTES,
            transcript: w::MARKDOWN_TRANSCRIPT,
            summary_out_of_date: crate::meetings_words::SUMMARY_NOTES_CHANGED,
        },
    );
    Some(Job {
        library: library.to_string(),
        date: macalla_core::meeting_file::day(meeting.started_ms, utc_offset_minutes),
        title,
        rendered,
    })
}

/// A copy's failure in the catalogue's words.
pub(crate) fn failure_words(error: &CopyError) -> String {
    match error {
        CopyError::FolderMissing => words::FOLDER_MISSING.to_string(),
        CopyError::Io {
            step: Step::Write, ..
        } => words::COULD_NOT_WRITE.to_string(),
        CopyError::Io {
            step: Step::Read, ..
        } => words::COULD_NOT_READ_FILE.to_string(),
        CopyError::Io { .. } => words::COULD_NOT_READ.to_string(),
        CopyError::Unmergeable(path) => words::LEFT_ALONE.replace(
            "{file}",
            &path
                .file_name()
                .map_or_else(String::new, |name| name.to_string_lossy().into_owned()),
        ),
    }
}

/// What the card draws: its words, its choices and what it has to say.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct CardView {
    pub heading: &'static str,
    pub about: &'static str,
    pub on_label: &'static str,
    pub on: bool,
    /// The chosen folder; `None` until there is one.
    pub folder: Option<String>,
    /// The folder line, whole: the chosen folder, or that there is none.
    pub folder_line: String,
    pub choose: &'static str,
    /// The button that takes the suggested folder, while none is chosen.
    pub use_suggested: Option<String>,
    pub transcript_label: &'static str,
    pub transcript: bool,
    /// Shown while no folder is chosen: where a file can end up.
    pub warning: Option<&'static str>,
    /// Shown when the chosen folder is in a sync service.
    pub synced: Option<&'static str>,
    /// The last copy that failed.
    pub failure: Option<String>,
}

pub(crate) fn card_view(
    settings: &Settings,
    suggestion: Option<&Path>,
    synced: Option<Synced>,
    failure: Option<&CopyError>,
) -> CardView {
    CardView {
        heading: words::HEADING,
        about: words::ABOUT,
        on_label: words::ON,
        on: settings.on && settings.folder.is_some(),
        folder: settings
            .folder
            .as_ref()
            .map(|folder| folder.display().to_string()),
        folder_line: match &settings.folder {
            Some(folder) => words::FOLDER.replace("{folder}", &folder.display().to_string()),
            None => words::NO_FOLDER.to_string(),
        },
        choose: words::CHOOSE,
        use_suggested: suggestion
            .filter(|_| settings.folder.is_none())
            .map(|path| words::USE_SUGGESTED.replace("{folder}", &path.display().to_string())),
        transcript_label: words::TRANSCRIPT,
        transcript: settings.transcript,
        warning: settings.folder.is_none().then_some(words::SYNC_WARNING),
        synced: synced.map(|service| match service {
            Synced::ICloud => words::SYNCED_ICLOUD,
            Synced::OneDrive => words::SYNCED_ONEDRIVE,
            Synced::Other => words::SYNCED_OTHER,
        }),
        failure: failure.map(failure_words),
    }
}

fn suggestion(app: &AppHandle<Wry>) -> Option<PathBuf> {
    let path = app.path();
    suggested_folder(path.document_dir().ok(), path.home_dir().ok())
}

/// The Markdown copy card.
#[tauri::command]
pub fn markdown_copy(app: AppHandle<Wry>, history: State<'_, HistoryHandle>) -> CardView {
    let settings = Settings::read(&history);
    let home = app.path().home_dir().ok();
    let synced = settings.folder.as_deref().and_then(|folder| {
        synced_service(folder, home.as_deref(), &|name| std::env::var(name).ok())
    });
    card_view(
        &settings,
        suggestion(&app).as_deref(),
        synced,
        latest_failure().as_ref(),
    )
}

/// Turn the copy on or off. On needs a folder, and writes every kept meeting
/// once, in the background.
#[tauri::command]
pub fn markdown_copy_set(history: State<'_, HistoryHandle>, on: bool) -> Result<(), CommandError> {
    if on && Settings::read(&history).folder.is_none() {
        return Err(words::NEEDS_FOLDER.into());
    }
    history.set_setting(ON_SETTING, if on { "on" } else { "" })?;
    clear_failures();
    if on {
        copy_everything();
    }
    Ok(())
}

/// Keep `folder` as the one to copy into.
fn adopt_folder(history: &HistoryHandle, folder: &Path) -> Result<String, CommandError> {
    let text = folder
        .to_str()
        .ok_or(CommandError::from(words::FOLDER_NOT_USABLE))?;
    history.set_setting(FOLDER_SETTING, text)?;
    clear_failures();
    if Settings::read(history).on {
        copy_everything();
    }
    Ok(text.to_string())
}

/// Ask for a folder with the system's panel, starting at the suggestion (or
/// the nearest folder of it that exists), and keep it. `None` when the
/// person cancels. `async`, as the Files page's panel is, so the panel never
/// blocks the main thread.
#[tauri::command(async)]
pub async fn markdown_copy_choose(
    app: AppHandle<Wry>,
    history: State<'_, HistoryHandle>,
) -> Result<Option<String>, CommandError> {
    let current = Settings::read(&history)
        .folder
        .filter(|folder| folder.is_dir());
    let start = current.or_else(|| {
        suggestion(&app)
            .and_then(|path| path.ancestors().find(|a| a.is_dir()).map(Path::to_path_buf))
    });
    let (tx, mut rx) = tauri::async_runtime::channel(1);
    let mut panel = app.dialog().file().set_title(words::CHOOSE_TITLE);
    if let Some(start) = start {
        panel = panel.set_directory(start);
    }
    panel.pick_folder(move |picked| {
        let _ = tx.blocking_send(picked);
    });
    let Some(picked) = rx.recv().await.flatten() else {
        return Ok(None);
    };
    let Ok(folder) = picked.into_path() else {
        return Ok(None);
    };
    adopt_folder(&history, &folder).map(Some)
}

/// Make the suggested folder, if it is not there, and keep it. `async`, so
/// making a folder on a slow volume never holds up the main thread.
#[tauri::command(async)]
pub fn markdown_copy_use_suggested(
    app: AppHandle<Wry>,
    history: State<'_, HistoryHandle>,
) -> Result<Option<String>, CommandError> {
    let Some(folder) = suggestion(&app) else {
        return Ok(None);
    };
    std::fs::create_dir_all(&folder).or_say(words::COULD_NOT_MAKE_FOLDER)?;
    adopt_folder(&history, &folder).map(Some)
}

/// Include the transcript in each file, or leave it out. The files already
/// written are brought up to date.
#[tauri::command]
pub fn markdown_copy_transcript_set(
    history: State<'_, HistoryHandle>,
    on: bool,
) -> Result<(), CommandError> {
    history.set_setting(TRANSCRIPT_SETTING, if on { "on" } else { "off" })?;
    if Settings::read(&history).target().is_some() {
        copy_everything();
    }
    Ok(())
}

/// The page's offset from UTC in minutes (east positive), which the dates in
/// a file are written in. Kept only when it changed.
#[tauri::command]
pub fn markdown_copy_zone(history: State<'_, HistoryHandle>, minutes: i32) {
    if !(-14 * 60..=14 * 60).contains(&minutes)
        || Settings::read(&history).utc_offset_minutes == minutes
    {
        return;
    }
    if let Err(error) = history.set_setting(OFFSET_SETTING, &minutes.to_string()) {
        tracing::warn!(%error, "the time zone for meeting files was not kept");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use macalla_core::meetings::Origin;
    use macalla_core::vtt::Turn;
    use std::collections::BTreeMap;

    fn no_env(_: &str) -> Option<String> {
        None
    }

    #[test]
    fn a_synced_folder_is_named_when_it_can_be_told() {
        let home = Path::new("/Users/ann");
        let env = |name: &str| match name {
            "OneDrive" => Some("C:\\Users\\ann\\OneDrive".to_string()),
            "OneDriveCommercial" => Some("C:\\Users\\ann\\OneDrive - Acme".to_string()),
            "OneDriveConsumer" => Some(String::new()),
            _ => None,
        };
        let case = |path: &str, home: Option<&Path>, env: &dyn Fn(&str) -> Option<String>| {
            synced_service(Path::new(path), home, env)
        };
        let some_home = Some(home);
        assert_eq!(
            case(
                "/Users/ann/Library/Mobile Documents/com~apple~CloudDocs/Meetings",
                some_home,
                &no_env
            ),
            Some(Synced::ICloud)
        );
        assert_eq!(
            case("/Users/ann/Library/Mobile Documents", some_home, &no_env),
            Some(Synced::ICloud)
        );
        assert_eq!(
            case(
                "/Users/ann/Library/CloudStorage/OneDrive-Acme/Notes",
                some_home,
                &no_env
            ),
            Some(Synced::OneDrive)
        );
        assert_eq!(
            case(
                "/Users/ann/Library/CloudStorage/Dropbox/Notes",
                some_home,
                &no_env
            ),
            Some(Synced::Other)
        );
        // The folder CloudStorage itself holds no files of anyone's.
        assert_eq!(
            case("/Users/ann/Library/CloudStorage", some_home, &no_env),
            None
        );
        assert_eq!(
            case("/Users/ann/Documents/Macalla Meetings", some_home, &no_env),
            None
        );
        assert_eq!(
            case("/Users/bob/Library/Mobile Documents/x", some_home, &no_env),
            None
        );
        assert_eq!(
            case("/Users/ann/Library/Mobile Documents/x", None, &no_env),
            None
        );
        // Windows: the OneDrive folders the system names, compared without
        // regard to case, and an empty variable names nothing.
        assert_eq!(
            case("C:\\Users\\ann\\OneDrive\\Meetings", None, &env),
            Some(Synced::OneDrive)
        );
        assert_eq!(
            case("c:\\users\\ann\\onedrive - acme\\Meetings", None, &env),
            Some(Synced::OneDrive)
        );
        assert_eq!(case("C:\\Users\\ann\\OneDriveOther", None, &env), None);
        assert_eq!(case("C:\\Users\\ann\\Documents", None, &env), None);
        assert_eq!(case("", None, &env), None);
    }

    #[test]
    fn the_suggested_folder_is_in_documents_and_falls_back_to_the_home_folder() {
        assert_eq!(
            suggested_folder(Some("/home/ann/Dokumente".into()), Some("/home/ann".into())),
            Some(PathBuf::from("/home/ann/Dokumente/Macalla Meetings"))
        );
        // No documents folder (Linux with XDG_DOCUMENTS_DIR unset).
        assert_eq!(
            suggested_folder(None, Some("/home/ann".into())),
            Some(PathBuf::from("/home/ann/Documents/Macalla Meetings"))
        );
        assert_eq!(suggested_folder(None, None), None);
    }

    #[test]
    fn the_copy_is_off_by_default_and_the_transcript_on() {
        let none = |_: &str| None;
        let settings = Settings::from_meta(&none);
        assert_eq!(
            settings,
            Settings {
                on: false,
                folder: None,
                transcript: true,
                utc_offset_minutes: 0
            }
        );
        let kept = |key: &str| {
            Some(
                match key {
                    "meeting_copy" => "on",
                    "meeting_copy_folder" => "/tmp/x",
                    "meeting_copy_transcript" => "off",
                    "meeting_copy_offset" => "-330",
                    _ => return None,
                }
                .to_string(),
            )
        };
        let settings = Settings::from_meta(&kept);
        assert_eq!(settings.folder, Some(PathBuf::from("/tmp/x")));
        assert!(settings.on && !settings.transcript);
        assert_eq!(settings.utc_offset_minutes, -330);
        // On without a folder is not on.
        let no_folder = |key: &str| (key == "meeting_copy").then(|| "on".to_string());
        assert_eq!(Settings::from_meta(&no_folder).target(), None);
        assert_eq!(settings.target(), Some(PathBuf::from("/tmp/x")));
    }

    fn live_meeting(ended: Option<u64>) -> Meeting {
        let turn = |who: &str, at: u64, text: &str| Turn {
            speaker: Some(who.to_string()),
            start_ms: at,
            end_ms: at + 500,
            text: text.to_string(),
        };
        Meeting {
            id: 31,
            started_ms: 1_797_517_800_000,
            ended_ms: ended,
            title: String::new(),
            origin: Origin::Live,
            folder: Some("Work".to_string()),
            turns: vec![turn("You", 0, "Hello."), turn("Others", 2000, "Hi.")],
            voices: vec![None, Some(1)],
            voice_names: BTreeMap::from([(1, "Dana".to_string())]),
            notes: "My point".to_string(),
            summary: None,
            cut_short: false,
            voices_lost: None,
        }
    }

    #[test]
    fn a_kept_meeting_is_rendered_through_the_catalogue_and_a_running_one_is_not() {
        assert!(render_meeting(&live_meeting(None), "lib-1", true, 0).is_none());
        let job = render_meeting(
            &live_meeting(Some(1_797_517_800_000 + 120_000)),
            "lib-1",
            true,
            60,
        )
        .unwrap();
        assert_eq!(job.date, "2026-12-17");
        assert_eq!(job.title, crate::meeting_words::NAME);
        assert!(
            job.rendered.contains("macalla-id: 31\n"),
            "{}",
            job.rendered
        );
        assert!(job.rendered.contains("macalla-library: \"lib-1\"\n"));
        assert_eq!(job.library, "lib-1");
        assert!(job.rendered.contains("length: 2\n"));
        assert!(job.rendered.contains("+01:00"));
        assert!(job.rendered.contains("folder: \"Work\""));
        // Who spoke, as the page shows them.
        assert!(job.rendered.contains("  - \"Dana\""), "{}", job.rendered);
        assert!(job.rendered.contains("## My notes"));
        assert!(job.rendered.contains("## Transcript"));
        assert!(job.rendered.contains("Hello."));
        let without =
            render_meeting(&live_meeting(Some(1_797_517_860_000)), "lib-1", false, 0).unwrap();
        assert!(
            !without.rendered.contains("Hello.") && !without.rendered.contains("## Transcript")
        );
    }

    #[test]
    fn every_reason_a_copy_fails_has_its_own_words() {
        use macalla_session::meeting_copy::{CopyError, Step};
        let kind = std::io::ErrorKind::PermissionDenied;
        let all = [
            failure_words(&CopyError::FolderMissing),
            failure_words(&CopyError::Io {
                step: Step::Scan,
                kind,
            }),
            failure_words(&CopyError::Io {
                step: Step::Write,
                kind,
            }),
            failure_words(&CopyError::Io {
                step: Step::Read,
                kind,
            }),
            failure_words(&CopyError::Unmergeable(PathBuf::from("/dir/a.md"))),
        ];
        let mut distinct = all.to_vec();
        distinct.sort_unstable();
        distinct.dedup();
        assert_eq!(distinct.len(), 5);
        // The file is named, not where it is.
        assert!(all[4].contains("a.md") && !all[4].contains("/dir"));
        assert!(all.iter().all(|w| !w.is_empty() && !w.contains('{')));
    }

    #[test]
    fn the_card_suggests_a_folder_until_one_is_chosen_and_names_a_synced_one() {
        let off = Settings::from_meta(&|_| None);
        let card = card_view(
            &off,
            Some(Path::new("/h/Documents/Macalla Meetings")),
            None,
            None,
        );
        assert!(!card.on && card.folder.is_none());
        assert_eq!(card.folder_line, crate::meeting_copy_words::NO_FOLDER);
        assert_eq!(
            card.use_suggested.as_deref(),
            Some("Use /h/Documents/Macalla Meetings")
        );
        assert_eq!(card.synced, None);
        assert!(card.warning.is_some());

        let chosen = Settings {
            on: true,
            folder: Some("/h/x".into()),
            transcript: true,
            utc_offset_minutes: 0,
        };
        let failure = macalla_session::meeting_copy::CopyError::FolderMissing;
        let card = card_view(
            &chosen,
            Some(Path::new("/h/Documents/Macalla Meetings")),
            Some(Synced::ICloud),
            Some(&failure),
        );
        assert!(card.on && card.use_suggested.is_none() && card.warning.is_none());
        assert_eq!(card.folder.as_deref(), Some("/h/x"));
        assert_eq!(card.folder_line, "Folder: /h/x");
        assert_eq!(card.synced, Some(crate::meeting_copy_words::SYNCED_ICLOUD));
        assert_eq!(
            card.failure.as_deref(),
            Some(crate::meeting_copy_words::FOLDER_MISSING)
        );
    }

    #[test]
    fn kept_meetings_are_copied_by_the_worker_from_the_library_and_the_settings() {
        let dir = std::env::temp_dir().join(format!(
            "macalla-desktop-copy-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let history = HistoryHandle::in_memory_for_test();
        let library = Library::in_memory_for_test();
        let turn = |text: &str| Turn {
            speaker: Some("You".to_string()),
            start_ms: 0,
            end_ms: 500,
            text: text.to_string(),
        };
        let kept: Vec<i64> = ["first", "second"]
            .iter()
            .map(|text| {
                library
                    .keep(
                        Origin::Live,
                        1_797_517_800_000,
                        1_797_517_860_000,
                        &[turn(text)],
                        &[],
                    )
                    .unwrap()
            })
            .collect();
        let copier = Copier::start(
            Arc::new(Live::new(history.clone(), library.clone())),
            Duration::ZERO,
        );
        // Off: nothing is written.
        copier.copy_all();
        std::thread::sleep(Duration::from_millis(200));
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);
        // On, with a folder: every kept meeting is.
        history
            .set_setting(FOLDER_SETTING, dir.to_str().unwrap())
            .unwrap();
        history.set_setting(ON_SETTING, "on").unwrap();
        copier.copy_all();
        // Read only the meeting files, never a temporary one a write is still
        // filling, and wait until every kept meeting is in one.
        let texts = || -> Vec<String> {
            std::fs::read_dir(&dir)
                .unwrap()
                .filter_map(|e| {
                    let path = e.ok()?.path();
                    (path.extension()? == "md")
                        .then(|| std::fs::read_to_string(&path).ok())
                        .flatten()
                })
                .collect()
        };
        let all_there = |texts: &[String]| {
            kept.iter().all(|id| {
                texts
                    .iter()
                    .any(|t| t.contains(&format!("macalla-id: {id}\n")))
            })
        };
        let until = std::time::Instant::now() + Duration::from_secs(10);
        while !all_there(&texts()) {
            assert!(
                std::time::Instant::now() < until,
                "timed out: {:?}",
                texts()
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(copier.shutdown(Duration::from_secs(2)));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn each_meetings_failure_is_kept_until_that_meeting_saves() {
        let (a, b) = (9_000_001, 9_000_002);
        record_outcome(a, Some(CopyError::FolderMissing));
        record_outcome(b, Some(CopyError::Unmergeable(PathBuf::from("/d/b.md"))));
        assert_eq!(
            latest_failure(),
            Some(CopyError::Unmergeable(PathBuf::from("/d/b.md")))
        );
        record_outcome(b, None);
        assert_eq!(latest_failure(), Some(CopyError::FolderMissing));
        record_outcome(a, None);
        assert_ne!(latest_failure(), Some(CopyError::FolderMissing));
    }

    #[test]
    fn a_change_to_a_meeting_in_the_library_rewrites_its_file_through_a_running_copier() {
        let dir = std::env::temp_dir().join(format!(
            "macalla-desktop-copy-live-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        // A save the copier has in flight, as a read can catch one: not a
        // copy of a meeting.
        std::fs::write(
            dir.join(format!(".macalla-{}-999999.tmp", std::process::id())),
            "---\nhalf written",
        )
        .unwrap();
        let history = HistoryHandle::in_memory_for_test();
        history
            .set_setting(FOLDER_SETTING, dir.to_str().unwrap())
            .unwrap();
        history.set_setting(ON_SETTING, "on").unwrap();
        let library = Library::in_memory_for_test();
        let copier = Arc::new(Copier::start(
            Arc::new(Live::new(history.clone(), library.clone())),
            Duration::ZERO,
        ));
        // Triggers from this thread's library calls reach this copier alone.
        TEST_COPIER.with(|c| *c.borrow_mut() = Some(Arc::clone(&copier)));
        let turn = Turn {
            speaker: Some("You".to_string()),
            start_ms: 0,
            end_ms: 500,
            text: "Hello.".to_string(),
        };
        let id = library
            .keep(
                Origin::Live,
                1_797_517_800_000,
                1_797_517_860_000,
                &[turn],
                &[],
            )
            .unwrap();
        // The copies, and not a save in flight: the copier writes each to a
        // `.macalla-<pid>-<n>.tmp` file first, and renames it into place.
        let read = || {
            std::fs::read_dir(&dir)
                .unwrap()
                .map(|e| e.unwrap().path())
                .filter(|path| {
                    let name = path.file_name().unwrap().to_string_lossy();
                    !name.starts_with(".macalla-") && !name.ends_with(".tmp")
                })
                .filter_map(|path| std::fs::read_to_string(path).ok())
                .collect::<Vec<_>>()
        };
        let wait = |what: &str, done: &dyn Fn(&[String]) -> bool| {
            let until = std::time::Instant::now() + Duration::from_secs(10);
            while !done(&read()) {
                assert!(std::time::Instant::now() < until, "timed out: {what}");
                std::thread::sleep(Duration::from_millis(10));
            }
        };
        wait("the first file", &|files| files.len() == 1);
        assert!(library.set_notes(id, "Notes typed afterwards"));
        wait("the notes in the file", &|files| {
            files.len() == 1 && files[0].contains("Notes typed afterwards")
        });
        assert!(crate::library::move_to_folder(&library, id, Some("Clients")).unwrap());
        wait("the folder in the file", &|files| {
            files.len() == 1 && files[0].contains("folder: \"Clients\"")
        });
        TEST_COPIER.with(|c| *c.borrow_mut() = None);
        assert!(copier.shutdown(Duration::from_secs(2)));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_work_still_to_do_and_the_files_seen_are_kept_in_the_history_file() {
        let history = HistoryHandle::in_memory_for_test();
        let live = Live::new(history, Library::in_memory_for_test());
        assert_eq!(live.load(), Persisted::default());
        live.store_pending(&[3, 1], true);
        live.store_paths(
            Path::new("/m"),
            "lib",
            &HashMap::from([(1, PathBuf::from("/m/a.md"))]),
        );
        let loaded = live.load();
        assert_eq!((loaded.pending, loaded.all), (vec![3, 1], true));
        assert_eq!(
            loaded.paths,
            Some((
                PathBuf::from("/m"),
                "lib".to_string(),
                HashMap::from([(1, PathBuf::from("/m/a.md"))])
            ))
        );
        live.store_pending(&[], false);
        assert_eq!(live.load().pending, Vec::<i64>::new());
    }

    #[test]
    fn the_wait_at_quit_is_the_deadline_or_the_bound_after_it_began_whichever_is_first() {
        let begun = Instant::now();
        let late = begun + Duration::from_secs(5);
        let early = begun + Duration::from_millis(500);
        assert_eq!(quit_wait_until(late, Some(begun)), begun + QUIT_BOUND);
        assert_eq!(quit_wait_until(early, Some(begun)), early);
        assert_eq!(quit_wait_until(late, None), late);
    }

    /// Tests never start the app's own copier (they use `TEST_COPIER`), so
    /// here it was never started, as when the app quits before startup got
    /// that far: nothing is writing, so quit has nothing to wait for.
    #[test]
    fn the_wait_at_quit_counts_as_finished_when_the_copy_never_started() {
        assert!(COPIER.get().is_none());
        assert!(wait_for_shutdown(Instant::now()));
    }
}
