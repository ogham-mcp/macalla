// SPDX-License-Identifier: MIT
//! A copy of each meeting as a Markdown file in a folder the person chose.
//! The meetings database is the one source of truth; this is the I/O that
//! keeps a copy of it, and the file's format is `macalla_core::meeting_file`.
//!
//! [`save`] writes one meeting. It finds the meeting's file by the
//! `macalla-library` and `macalla-id` in its frontmatter, anywhere under the
//! folder, so a file the person renamed or moved is still found; merges into
//! it, keeping the properties they added; or makes `YYYY-MM-DD Title.md`. It
//! never renames a file, never writes over one that is not this library's, and
//! writes through a temporary file in the same folder and a rename, so a
//! reader never sees half a file. A file that carries this meeting's id and
//! library but cannot be read as Macalla's is never replaced and never
//! duplicated: it is [`CopyError::Unmergeable`]. Its results and its errors
//! are typed ([`Saved`], [`CopyError`]); the apps word them.
//!
//! A folder can hold thousands of notes, so the ids found are kept in an
//! [`Index`]: one scan of the folder, reading only the head of each `.md`
//! file (and nothing of a file a sync service has not downloaded), skipping
//! hidden folders, and a cached path after that. The cache is checked on use
//! (the file must still be there and still carry the id); a stale entry, or
//! a first sight of a meeting after the scan has gone old, rescans. The map
//! is handed to the owner to keep ([`Source::store_paths`]) so the next run
//! starts from it.
//!
//! [`Copier`] is the one background thread that does all of it, so no caller
//! waits on a disk, a sync service or a network volume. Triggers only queue.
//! What is queued and not yet written is handed to the owner to keep too
//! ([`Source::store_pending`]), so a quit, a crash, an unplugged drive or a
//! write a program has open all leave the meeting to be written later.

use macalla_core::meeting_file;
use std::collections::{HashMap, HashSet, VecDeque};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// How much of a file's start is read to look for its id.
const HEAD_BYTES: usize = 8 * 1024;
/// How much of it is read when the frontmatter is still open at
/// [`HEAD_BYTES`] and no id has shown.
const LONG_HEAD_BYTES: usize = 64 * 1024;
/// How deep under the folder a scan looks.
const MAX_DEPTH: usize = 16;
/// The most of a title that goes in a file name, in bytes: with the date and
/// a counter the whole name stays under the 255 bytes systems allow.
const MAX_TITLE_BYTES: usize = 120;
/// How long a scan is trusted when a meeting it did not find is saved.
const RESCAN_AFTER: Duration = Duration::from_secs(30);
/// How long a failed save waits before it is tried again.
const BACKOFF: Duration = Duration::from_secs(60);
/// A temporary file of another run is taken for a leftover after this long.
const STALE_TEMP: Duration = Duration::from_secs(60);

/// A meeting rendered and ready to write.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Job {
    /// The library the meeting is from, as written in the file.
    pub library: String,
    /// The day it started, `YYYY-MM-DD`, for a new file's name.
    pub date: String,
    pub title: String,
    /// The whole file, from `macalla_core::meeting_file::render`.
    pub rendered: String,
}

/// What [`save`] did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Saved {
    Created(PathBuf),
    Updated(PathBuf),
    /// The file already held exactly this: nothing was written.
    Unchanged(PathBuf),
}

/// Why [`save`] could not.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum CopyError {
    /// The folder is not there (an unplugged drive, a deleted folder).
    #[error("the folder is not there")]
    FolderMissing,
    #[error("could not {step:?} in the folder: {kind}")]
    Io {
        step: Step,
        kind: std::io::ErrorKind,
    },
    /// A file carries this meeting's id and library but is not a file
    /// Macalla can merge into. It is left as it is.
    #[error("{} has this meeting's id but cannot be updated safely", .0.display())]
    Unmergeable(PathBuf),
}

impl CopyError {
    /// Whether another try later can succeed with nothing changed here: the
    /// folder came back, the disk answers, the program closed the file.
    pub fn is_temporary(&self) -> bool {
        !matches!(self, CopyError::Unmergeable(_))
    }

    /// Whether the whole folder is the trouble, not one file.
    fn is_folder_wide(&self) -> bool {
        matches!(
            self,
            CopyError::FolderMissing
                | CopyError::Io {
                    step: Step::Scan,
                    ..
                }
        )
    }
}

/// Where in [`save`] an I/O error came.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    Scan,
    Read,
    Write,
}

/// The `.md` files of a folder by the meeting id they carry, for one
/// library.
#[derive(Debug)]
pub struct Index {
    folder: Option<PathBuf>,
    library: Option<String>,
    paths: HashMap<i64, PathBuf>,
    scanned: Option<Instant>,
    scans: u32,
    rescan_after: Duration,
    /// The map changed since [`Index::take_changed`] was last asked.
    changed: bool,
    /// Whether the file at a path is only a placeholder for one in the cloud;
    /// a test swaps it.
    placeholder: fn(&Path) -> bool,
}

/// Whether the file at `path` is only a placeholder for one in the cloud.
fn real_placeholder(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|meta| is_placeholder(&meta))
}

impl Default for Index {
    fn default() -> Self {
        Self {
            folder: None,
            library: None,
            paths: HashMap::new(),
            scanned: None,
            scans: 0,
            rescan_after: RESCAN_AFTER,
            changed: false,
            placeholder: real_placeholder,
        }
    }
}

impl Index {
    /// An index that starts from a map kept earlier for `folder` and
    /// `library`. Nothing is scanned until a meeting is not in it, or its
    /// file is no longer where the map says.
    pub fn seeded(folder: PathBuf, library: String, paths: HashMap<i64, PathBuf>) -> Self {
        Self {
            folder: Some(folder),
            library: Some(library),
            paths,
            ..Self::default()
        }
    }

    #[cfg(test)]
    fn with_placeholder_check(mut self, check: fn(&Path) -> bool) -> Self {
        self.placeholder = check;
        self
    }

    /// How many times the folder has been scanned.
    pub fn scans(&self) -> u32 {
        self.scans
    }

    /// Whether the map changed since it was last asked, and the map to keep
    /// if it did.
    pub fn take_changed(&mut self) -> Option<(&Path, &str, &HashMap<i64, PathBuf>)> {
        if !std::mem::take(&mut self.changed) {
            return None;
        }
        Some((
            self.folder.as_deref()?,
            self.library.as_deref()?,
            &self.paths,
        ))
    }

    fn scan(&mut self, folder: &Path, library: &str) -> Result<(), CopyError> {
        self.scans += 1;
        let cached = std::mem::take(&mut self.paths);
        let by_path: HashMap<PathBuf, i64> = cached
            .iter()
            .map(|(id, path)| (path.clone(), *id))
            .collect();
        self.scanned = Some(Instant::now());
        self.changed = true;
        let mut stack = vec![(folder.to_path_buf(), 0usize)];
        while let Some((dir, depth)) = stack.pop() {
            let entries = match std::fs::read_dir(&dir) {
                Ok(entries) => entries,
                Err(e) if depth == 0 && e.kind() == std::io::ErrorKind::NotFound => {
                    return Err(CopyError::FolderMissing)
                }
                Err(e) if depth == 0 => {
                    return Err(CopyError::Io {
                        step: Step::Scan,
                        kind: e.kind(),
                    })
                }
                // A subfolder that cannot be read is skipped.
                Err(_) => continue,
            };
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().into_owned();
                // Not followed: a link cannot loop the scan or leave the folder.
                let Ok(kind) = entry.file_type() else {
                    continue;
                };
                if name.starts_with('.') {
                    if kind.is_file() {
                        remove_if_left_over(&entry.path(), &name);
                    }
                    continue;
                }
                let path = entry.path();
                if kind.is_dir() {
                    if depth < MAX_DEPTH {
                        stack.push((path, depth + 1));
                    }
                } else if kind.is_file() && is_markdown(&path) {
                    if (self.placeholder)(&path) {
                        // Not opened: opening it downloads it. A meeting's
                        // file that is one now is still that meeting's.
                        if let Some(id) = by_path.get(&path) {
                            self.keep_one(*id, path, cached.get(id));
                        }
                    } else if let Some(identity) = head_identity(&path) {
                        if identity.library.as_deref() == Some(library) {
                            self.keep_one(identity.id, path, cached.get(&identity.id));
                        }
                    }
                }
            }
        }
        Ok(())
    }

    /// Record `path` for `id`. When another file already carries the id: the
    /// one the cache had, if it still does, else the one modified longest ago.
    fn keep_one(&mut self, id: i64, path: PathBuf, cached: Option<&PathBuf>) {
        let Some(kept) = self.paths.get(&id) else {
            self.paths.insert(id, path);
            return;
        };
        let modified = |p: &Path| {
            std::fs::metadata(p)
                .and_then(|m| m.modified())
                .unwrap_or(std::time::SystemTime::UNIX_EPOCH)
        };
        let chosen_is_new = if cached == Some(&path) {
            true
        } else if cached == Some(kept) {
            false
        } else {
            (modified(&path), &path) < (modified(kept), kept)
        };
        tracing::warn!(
            id,
            "two files in the meetings folder carry one meeting's id"
        );
        if chosen_is_new {
            self.paths.insert(id, path);
        }
    }
}

/// Delete a temporary file another run of Macalla left, once it is old
/// enough that its writer is surely gone.
fn remove_if_left_over(path: &Path, name: &str) {
    let Some(rest) = name
        .strip_prefix(".macalla-")
        .and_then(|rest| rest.strip_suffix(".tmp"))
    else {
        return;
    };
    let Some(pid) = rest
        .split_once('-')
        .and_then(|(pid, _)| pid.parse::<u32>().ok())
    else {
        return;
    };
    let old = std::fs::metadata(path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|at| at.elapsed().ok())
        .is_some_and(|age| age >= STALE_TEMP);
    if pid != std::process::id() && old {
        let _ = std::fs::remove_file(path);
    }
}

fn is_markdown(path: &Path) -> bool {
    path.extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("md"))
}

/// macOS marks a file a sync service has not downloaded `SF_DATALESS`;
/// opening it downloads it.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn dataless_flags(st_flags: u32) -> bool {
    st_flags & 0x4000_0000 != 0
}

/// Windows marks one `RECALL_ON_DATA_ACCESS`, `RECALL_ON_OPEN` or `OFFLINE`.
#[cfg_attr(not(windows), allow(dead_code))]
fn offline_attributes(attributes: u32) -> bool {
    attributes & (0x40_0000 | 0x4_0000 | 0x1000) != 0
}

/// Whether the file is only a placeholder for one in the cloud.
#[cfg(target_os = "macos")]
fn is_placeholder(meta: &std::fs::Metadata) -> bool {
    use std::os::macos::fs::MetadataExt;
    dataless_flags(meta.st_flags())
}

/// Whether the file is only a placeholder for one in the cloud.
#[cfg(windows)]
fn is_placeholder(meta: &std::fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    offline_attributes(meta.file_attributes())
}

/// Whether the file is only a placeholder for one in the cloud.
#[cfg(not(any(target_os = "macos", windows)))]
fn is_placeholder(_meta: &std::fs::Metadata) -> bool {
    false
}

/// Whose file the one at `path` says it is, from its head alone; `None` for
/// anything that is not frontmatter with a `macalla-id`. A placeholder is not
/// opened, and is none of ours.
fn head_identity(path: &Path) -> Option<meeting_file::Identity> {
    let mut file = std::fs::File::open(path).ok()?;
    // Three bytes say whether it can be frontmatter at all (after a BOM).
    let mut head = vec![0u8; 3];
    file.read_exact(&mut head).ok()?;
    if head == [0xEF, 0xBB, 0xBF] {
        head.resize(6, 0);
        file.read_exact(&mut head[3..]).ok()?;
    }
    if !head.ends_with(b"---") {
        return None;
    }
    read_up_to(&mut file, &mut head, HEAD_BYTES).ok()?;
    let mut scan = meeting_file::scan_head(&String::from_utf8_lossy(&head));
    if scan.identity.is_none() && scan.open && head.len() >= HEAD_BYTES {
        read_up_to(&mut file, &mut head, LONG_HEAD_BYTES).ok()?;
        scan = meeting_file::scan_head(&String::from_utf8_lossy(&head));
    }
    scan.identity
}

/// Read from `file` into `buf` until it is `len` long or the file ends.
fn read_up_to(file: &mut std::fs::File, buf: &mut Vec<u8>, len: usize) -> std::io::Result<()> {
    let have = buf.len();
    file.take((len.saturating_sub(have)) as u64)
        .read_to_end(buf)?;
    Ok(())
}

/// The name, without its extension, of a new file for a meeting that began on
/// `date`: the date, then the title with what a system forbids in a name
/// taken out, and kept short. No name ends in a dot or a space.
pub fn file_stem(date: &str, title: &str) -> String {
    let clean = |text: &str| -> String {
        let spaced: String = text
            .chars()
            .map(|c| {
                if c.is_control() || "/\\:*?\"<>|".contains(c) {
                    ' '
                } else {
                    c
                }
            })
            .collect();
        spaced.split_whitespace().collect::<Vec<_>>().join(" ")
    };
    let mut title = clean(title);
    if title.len() > MAX_TITLE_BYTES {
        let mut end = MAX_TITLE_BYTES;
        while !title.is_char_boundary(end) {
            end -= 1;
        }
        title.truncate(end);
    }
    let title = title.trim_end_matches([' ', '.']);
    let date = clean(date);
    if title.is_empty() {
        date
    } else {
        format!("{date} {title}")
    }
}

/// Write `job` as meeting `id`'s file in `folder`, using and updating
/// `index`.
pub fn save(folder: &Path, index: &mut Index, id: i64, job: &Job) -> Result<Saved, CopyError> {
    if !folder.is_dir() {
        return Err(CopyError::FolderMissing);
    }
    if index.folder.as_deref() != Some(folder) || index.library.as_deref() != Some(&job.library) {
        index.folder = Some(folder.to_path_buf());
        index.library = Some(job.library.clone());
        index.paths.clear();
        index.scanned = None;
        index.changed = true;
    }
    let mut found = None;
    let mut stale = false;
    if let Some(path) = index.paths.get(&id) {
        match std::fs::symlink_metadata(path) {
            // Opening it would download it; the merge will, and must.
            Ok(_) if (index.placeholder)(path) => found = Some(path.clone()),
            Ok(_) => match head_identity(path) {
                Some(who) if who.id == id && who.library.as_deref() == Some(&job.library) => {
                    found = Some(path.clone());
                }
                _ => stale = true,
            },
            Err(_) => stale = true,
        }
    }
    if found.is_none() {
        let old = index
            .scanned
            .is_none_or(|at| at.elapsed() >= index.rescan_after);
        if stale || old {
            index.scan(folder, &job.library)?;
            found = index.paths.get(&id).cloned();
        }
    }
    match found {
        Some(path) => update(&path, job),
        None => {
            let path = create(folder, job)?;
            index.paths.insert(id, path.clone());
            index.changed = true;
            Ok(Saved::Created(path))
        }
    }
}

fn io_error(step: Step, e: &std::io::Error) -> CopyError {
    CopyError::Io {
        step,
        kind: e.kind(),
    }
}

fn update(path: &Path, job: &Job) -> Result<Saved, CopyError> {
    let bytes = std::fs::read(path).map_err(|e| io_error(Step::Read, &e))?;
    let Ok(existing) = String::from_utf8(bytes) else {
        return Err(CopyError::Unmergeable(path.to_path_buf()));
    };
    match meeting_file::merge(&existing, &job.rendered) {
        meeting_file::Merged::NotMacalla => Err(CopyError::Unmergeable(path.to_path_buf())),
        meeting_file::Merged::Text(text) if text == existing => {
            Ok(Saved::Unchanged(path.to_path_buf()))
        }
        meeting_file::Merged::Text(text) => {
            let permissions = std::fs::metadata(path).ok().map(|m| m.permissions());
            let temp = write_temp(path.parent().unwrap_or(Path::new(".")), &text, permissions)
                .map_err(|e| io_error(Step::Write, &e))?;
            if let Err(e) = std::fs::rename(&temp, path) {
                let _ = std::fs::remove_file(&temp);
                return Err(io_error(Step::Write, &e));
            }
            Ok(Saved::Updated(path.to_path_buf()))
        }
    }
}

fn create(folder: &Path, job: &Job) -> Result<PathBuf, CopyError> {
    let stem = file_stem(&job.date, &job.title);
    let temp = write_temp(folder, &job.rendered, None).map_err(|e| io_error(Step::Write, &e))?;
    for n in 1..=10_000u32 {
        let path = if n == 1 {
            folder.join(format!("{stem}.md"))
        } else {
            folder.join(format!("{stem} ({n}).md"))
        };
        match place_new(&temp, &path) {
            Ok(true) => return Ok(path),
            Ok(false) => continue,
            Err(e) => {
                let _ = std::fs::remove_file(&temp);
                return Err(io_error(Step::Write, &e));
            }
        }
    }
    let _ = std::fs::remove_file(&temp);
    Err(CopyError::Io {
        step: Step::Write,
        kind: std::io::ErrorKind::AlreadyExists,
    })
}

/// Give the finished file `temp` the name `path` if nothing has it, without
/// replacing anything: `Ok(false)` when something does. A hard link fails
/// when the name is taken, even if it was taken a moment ago; where links are
/// not offered (some network and removable volumes) a rename follows a look.
fn place_new(temp: &Path, path: &Path) -> std::io::Result<bool> {
    match std::fs::hard_link(temp, path) {
        Ok(()) => {
            let _ = std::fs::remove_file(temp);
            Ok(true)
        }
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Ok(false),
        Err(_) if path.exists() => Ok(false),
        Err(_) => std::fs::rename(temp, path).map(|()| true),
    }
}

/// Make `text` a finished file in `dir` under a hidden temporary name, its
/// data on disk before it is given its real name.
fn write_temp(
    dir: &Path,
    text: &str,
    permissions: Option<std::fs::Permissions>,
) -> std::io::Result<PathBuf> {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let temp = dir.join(format!(
        ".macalla-{}-{}.tmp",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    let written = (|| {
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp)?;
        file.write_all(text.as_bytes())?;
        if let Some(permissions) = permissions {
            file.set_permissions(permissions)?;
        }
        sync(&file)
    })();
    match written {
        Ok(()) => Ok(temp),
        Err(e) => {
            let _ = std::fs::remove_file(&temp);
            Err(e)
        }
    }
}

/// Put the file's data on disk before it is renamed into place, so a crash
/// never leaves a file whose name is new and whose text is not.
///
/// On macOS this is plain `fsync`, not std's `sync_all`: that one is
/// `F_FULLFSYNC`, which also empties the drive's own write cache and costs
/// about 5 ms a file, for a copy the database still holds.
#[cfg(target_os = "macos")]
fn sync(file: &std::fs::File) -> std::io::Result<()> {
    use std::os::fd::AsRawFd;
    // SAFETY: the descriptor belongs to `file`, which outlives the call.
    if unsafe { libc::fsync(file.as_raw_fd()) } == 0 {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error())
    }
}

/// Put the file's data on disk before it is renamed into place.
#[cfg(not(target_os = "macos"))]
fn sync(file: &std::fs::File) -> std::io::Result<()> {
    file.sync_all()
}

/// What the owner kept from an earlier run.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Persisted {
    /// Meetings queued and not yet written.
    pub pending: Vec<i64>,
    /// Every meeting was being written and not all were yet.
    pub all: bool,
    /// The folder, the library and the map [`Index::take_changed`] gave.
    pub paths: Option<(PathBuf, String, HashMap<i64, PathBuf>)>,
}

/// What the background worker asks of its owner. Each call is made on the
/// worker's own thread, never the caller's of [`Copier::changed`].
pub trait Source: Send + Sync + 'static {
    /// The folder to copy into now, or `None` while the copy is off.
    fn folder(&self) -> Option<PathBuf>;
    /// Meeting `id` as a snapshot, rendered; `None` when it is gone or not
    /// finished. A lock the owner takes to read it is its own to release
    /// before this returns: file I/O happens after.
    fn render(&self, id: i64) -> Option<Job>;
    /// Every meeting kept.
    fn all(&self) -> Vec<i64>;
    /// What a save of meeting `id` came to.
    fn outcome(&self, id: i64, result: Result<Saved, CopyError>);
    /// What was kept by [`Source::store_pending`] and
    /// [`Source::store_paths`], when the worker starts.
    fn load(&self) -> Persisted {
        Persisted::default()
    }
    /// Keep what is queued and not yet written.
    fn store_pending(&self, _ids: &[i64], _all: bool) {}
    /// Keep the map of ids to files for `folder` and `library`.
    fn store_paths(&self, _folder: &Path, _library: &str, _paths: &HashMap<i64, PathBuf>) {}
}

struct Queue {
    due: HashMap<i64, Instant>,
    /// Meetings in `due` only because their last save failed.
    retrying: HashSet<i64>,
    /// When to start writing every meeting.
    all_at: Option<Instant>,
    /// Quitting: the moment everything stops.
    quit: Option<Instant>,
    /// A save failed because of the folder, not the one file: any save that
    /// goes through brings the failed ones forward.
    wide_failure: bool,
    /// When failed saves were last brought forward.
    last_pull: Option<Instant>,
}

struct Shared {
    queue: Mutex<Queue>,
    /// The worker stopped with meetings of a full copy still unwritten.
    all_left: AtomicBool,
    wake: Condvar,
    done: Mutex<bool>,
    done_wake: Condvar,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|p| p.into_inner())
}

/// The one thread that writes the copies, and its queue.
pub struct Copier {
    shared: Arc<Shared>,
    source: Arc<dyn Source>,
    window: Duration,
    /// The thread started; if it did not, every call does nothing.
    alive: bool,
}

impl Copier {
    /// Start the worker. A meeting triggered with [`Copier::changed`] is
    /// written once `window` has passed, from a snapshot taken then, however
    /// many times it was triggered meanwhile.
    pub fn start(source: Arc<dyn Source>, window: Duration) -> Copier {
        Self::start_with(source, window, BACKOFF)
    }

    /// [`Copier::start`], with how long a failed save waits to be tried again.
    pub fn start_with(source: Arc<dyn Source>, window: Duration, backoff: Duration) -> Copier {
        let shared = Arc::new(Shared {
            queue: Mutex::new(Queue {
                due: HashMap::new(),
                retrying: HashSet::new(),
                all_at: None,
                quit: None,
                wide_failure: false,
                last_pull: None,
            }),
            all_left: AtomicBool::new(false),
            wake: Condvar::new(),
            done: Mutex::new(false),
            done_wake: Condvar::new(),
        });
        let worker = Arc::clone(&shared);
        let owner = Arc::clone(&source);
        let alive = std::thread::Builder::new()
            .name("meeting-copy".into())
            .spawn(move || {
                run(&worker, source.as_ref(), backoff);
                *lock(&worker.done) = true;
                worker.done_wake.notify_all();
            })
            .map_err(|error| tracing::error!(%error, "the meeting copy could not start"))
            .is_ok();
        Copier {
            shared,
            source: owner,
            window,
            alive,
        }
    }

    /// Meeting `id` changed: write its file soon. Only queues, so it returns
    /// at once from any thread. The worker is woken only when the meeting was
    /// not queued, or was queued for later.
    pub fn changed(&self, id: i64) {
        if !self.alive {
            return;
        }
        let due = Instant::now() + self.window;
        let mut queue = lock(&self.shared.queue);
        let wake = match queue.due.get_mut(&id) {
            None => {
                queue.due.insert(id, due);
                true
            }
            Some(at) if *at > due => {
                *at = due;
                true
            }
            Some(_) => false,
        };
        if wake {
            queue.retrying.remove(&id);
            drop(queue);
            self.shared.wake.notify_one();
        }
    }

    /// Write every meeting kept, one at a time, behind any single save.
    pub fn copy_all(&self) {
        if !self.alive {
            return;
        }
        lock(&self.shared.queue)
            .all_at
            .get_or_insert_with(Instant::now);
        self.shared.wake.notify_one();
    }

    /// Begin stopping, and return at once. Saves already waiting are written
    /// without their wait and every other meeting is left (it stays kept as
    /// pending); all of it stops after `bound`.
    pub fn begin_shutdown(&self, bound: Duration) {
        if !self.alive {
            return;
        }
        lock(&self.shared.queue)
            .quit
            .get_or_insert(Instant::now() + bound);
        self.shared.wake.notify_all();
    }

    /// Wait for the worker to finish, until `until` at the longest. Whether
    /// it did: if not, it is left to end by itself after the write in flight.
    pub fn wait(&self, until: Instant) -> bool {
        if !self.alive {
            return true;
        }
        let done = lock(&self.shared.done);
        let ended = *self
            .shared
            .done_wake
            .wait_timeout_while(done, until.saturating_duration_since(Instant::now()), |d| {
                !*d
            })
            .unwrap_or_else(|p| p.into_inner())
            .0;
        if ended {
            // What was triggered after the worker ended, a summary finishing
            // as the app quits, has no worker: it is kept for the next run.
            let (ids, all) = {
                let queue = lock(&self.shared.queue);
                snapshot(&queue, self.shared.all_left.load(Ordering::SeqCst), None)
            };
            self.source.store_pending(&ids, all);
        }
        ended
    }

    /// [`Copier::begin_shutdown`] and [`Copier::wait`] in one, for `bound`.
    pub fn shutdown(&self, bound: Duration) -> bool {
        self.begin_shutdown(bound);
        self.wait(Instant::now() + bound)
    }
}

enum Next {
    One(i64),
    Refill,
    Bulk,
    Stop,
}

/// What is queued: every meeting waiting for its turn (and `extra`, the one
/// being written), and whether every meeting is still being written.
fn snapshot(queue: &Queue, bulk_left: bool, extra: Option<i64>) -> (Vec<i64>, bool) {
    let mut ids: Vec<i64> = queue.due.keys().copied().chain(extra).collect();
    ids.sort_unstable();
    ids.dedup();
    (ids, bulk_left || queue.all_at.is_some())
}

fn run(shared: &Shared, source: &dyn Source, backoff: Duration) {
    let mut index = Index::default();
    let mut bulk: VecDeque<i64> = VecDeque::new();
    let mut stored: (Vec<i64>, bool) = (Vec::new(), false);
    // What an earlier run left: resumed if the copy is on, dropped if not.
    let persisted = source.load();
    if let Some(folder) = source.folder() {
        let now = Instant::now();
        let mut queue = lock(&shared.queue);
        for id in &persisted.pending {
            queue.due.entry(*id).or_insert(now);
        }
        if persisted.all {
            queue.all_at.get_or_insert(now);
        }
        drop(queue);
        if let Some((kept_folder, library, paths)) = persisted.paths {
            if kept_folder == folder {
                index = Index::seeded(kept_folder, library, paths);
            }
        }
    }
    stored.0 = persisted.pending;
    stored.1 = persisted.all;
    let remember = |stored: &mut (Vec<i64>, bool), now: (Vec<i64>, bool)| {
        if *stored != now {
            source.store_pending(&now.0, now.1);
            *stored = now;
        }
    };
    let queued = snapshot(&lock(&shared.queue), false, None);
    remember(&mut stored, queued);
    loop {
        let (next, before) = {
            let mut queue = lock(&shared.queue);
            loop {
                let now = Instant::now();
                if let Some(deadline) = queue.quit {
                    let single = queue
                        .due
                        .keys()
                        .find(|id| !queue.retrying.contains(id))
                        .copied();
                    break match single {
                        Some(id) if now < deadline => {
                            queue.due.remove(&id);
                            (Next::One(id), snapshot(&queue, !bulk.is_empty(), Some(id)))
                        }
                        _ => {
                            shared.all_left.store(!bulk.is_empty(), Ordering::SeqCst);
                            (Next::Stop, snapshot(&queue, !bulk.is_empty(), None))
                        }
                    };
                }
                let ready = queue
                    .due
                    .iter()
                    .filter(|(_, due)| **due <= now)
                    .min_by_key(|(_, due)| **due)
                    .map(|(id, _)| *id);
                if let Some(id) = ready {
                    queue.due.remove(&id);
                    break (Next::One(id), snapshot(&queue, !bulk.is_empty(), Some(id)));
                }
                if queue.all_at.is_some_and(|at| at <= now) {
                    // Counted as still to do until the meetings are listed.
                    let state = snapshot(&queue, true, None);
                    queue.all_at = None;
                    break (Next::Refill, state);
                }
                if !bulk.is_empty() {
                    break (Next::Bulk, snapshot(&queue, true, None));
                }
                let wake_at = queue.due.values().copied().chain(queue.all_at).min();
                let wait = wake_at.map_or(Duration::from_secs(3600), |at| {
                    at.saturating_duration_since(now)
                });
                queue = shared
                    .wake
                    .wait_timeout(queue, wait)
                    .unwrap_or_else(|p| p.into_inner())
                    .0;
            }
        };
        remember(&mut stored, before);
        let mut outcome = Outcome::Skipped;
        match next {
            Next::Stop => return,
            Next::Refill => {
                let mut seen = HashSet::new();
                bulk = source
                    .all()
                    .into_iter()
                    .filter(|id| seen.insert(*id))
                    .collect();
            }
            Next::Bulk => {
                if let Some(id) = bulk.pop_front() {
                    outcome = copy_one(source, &mut index, id);
                }
            }
            Next::One(id) => outcome = copy_one(source, &mut index, id),
        }
        if let Some((folder, library, paths)) = index.take_changed() {
            source.store_paths(folder, library, paths);
        }
        let mut queue = lock(&shared.queue);
        let now = Instant::now();
        match outcome {
            Outcome::Failed(id, error) if error.is_temporary() => {
                // Later, and not at once for each of a hundred meetings when
                // the whole folder is the trouble.
                queue.due.entry(id).or_insert(now + backoff);
                queue.retrying.insert(id);
                if error.is_folder_wide() {
                    queue.wide_failure = true;
                    if !bulk.is_empty() {
                        bulk.clear();
                        queue.all_at = Some(now + backoff);
                    }
                }
            }
            Outcome::Failed(..) | Outcome::Skipped => {}
            Outcome::Saved => {
                // A save went through. If the folder was the trouble, what
                // waited on it goes now; if one file was, only once a backoff.
                let due_again = queue.wide_failure
                    || queue
                        .last_pull
                        .is_none_or(|at| now.duration_since(at) >= backoff);
                if due_again && !queue.retrying.is_empty() {
                    let waiting: Vec<i64> = queue.retrying.drain().collect();
                    for id in waiting {
                        queue.due.insert(id, now);
                    }
                    queue.wide_failure = false;
                    queue.last_pull = Some(now);
                }
            }
        }
        let after = snapshot(&queue, !bulk.is_empty(), None);
        drop(queue);
        remember(&mut stored, after);
    }
}

/// What came of a try at one meeting.
enum Outcome {
    /// Nothing to write: the copy is off, or the meeting is gone or not over.
    Skipped,
    Saved,
    Failed(i64, CopyError),
}

/// Write meeting `id`.
fn copy_one(source: &dyn Source, index: &mut Index, id: i64) -> Outcome {
    let Some(folder) = source.folder() else {
        return Outcome::Skipped;
    };
    let Some(job) = source.render(id) else {
        return Outcome::Skipped;
    };
    let result = save(&folder, index, id, &job);
    let failed = result.clone().err();
    source.outcome(id, result);
    match failed {
        Some(error) => Outcome::Failed(id, error),
        None => Outcome::Saved,
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use macalla_core::markdown::{DocTurn, Document, Words};
    use macalla_core::meeting_file::{self, MeetingFile};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Mutex;

    const WORDS: Words<'static> = Words {
        key_points: "Key points",
        decisions: "Decisions",
        action_items: "Action items",
        notes: "My notes",
        transcript: "Transcript",
        summary_out_of_date: "Out of date.",
    };

    const LIBRARY: &str = "lib-a";

    fn scratch(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "macalla-copy-{label}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn job(id: i64, title: &str, text: &str) -> Job {
        let doc = Document {
            title: title.to_string(),
            turns: vec![DocTurn {
                speaker: None,
                start_ms: 0,
                text: text.to_string(),
            }],
            ..Default::default()
        };
        let started = 1_797_517_800_000;
        let rendered = meeting_file::render(
            &MeetingFile {
                id,
                library: LIBRARY,
                title,
                started_ms: started,
                ended_ms: Some(started + 60_000),
                utc_offset_minutes: 0,
                people: &[],
                folder: None,
                body: &doc,
                include_transcript: true,
            },
            &WORDS,
        );
        Job {
            library: LIBRARY.to_string(),
            date: meeting_file::day(started, 0),
            title: title.to_string(),
            rendered,
        }
    }

    fn names(dir: &Path) -> Vec<String> {
        let mut found = Vec::new();
        let mut stack = vec![dir.to_path_buf()];
        while let Some(d) = stack.pop() {
            for e in std::fs::read_dir(d).unwrap() {
                let e = e.unwrap();
                if e.file_type().unwrap().is_dir() {
                    stack.push(e.path());
                } else {
                    found.push(
                        e.path()
                            .strip_prefix(dir)
                            .unwrap()
                            .to_string_lossy()
                            // One spelling of a path on every system.
                            .replace('\\', "/"),
                    );
                }
            }
        }
        found.sort();
        found
    }

    #[test]
    fn a_name_is_the_date_and_the_title_made_safe_for_every_system() {
        assert_eq!(
            file_stem("2026-12-17", "Weekly sync"),
            "2026-12-17 Weekly sync"
        );
        assert_eq!(
            file_stem("2026-12-17", "a/b\\c:d*e?f\"g<h>i|j"),
            "2026-12-17 a b c d e f g h i j"
        );
        assert_eq!(
            file_stem("2026-12-17", "tab\there\nnew\u{7}"),
            "2026-12-17 tab here new"
        );
        assert_eq!(
            file_stem("2026-12-17", "ends with dots..."),
            "2026-12-17 ends with dots"
        );
        assert_eq!(
            file_stem("2026-12-17", "  spaced   out  "),
            "2026-12-17 spaced out"
        );
        assert_eq!(file_stem("2026-12-17", ""), "2026-12-17");
        assert_eq!(file_stem("2026-12-17", " . "), "2026-12-17");
        let long = file_stem("2026-12-17", &"\u{e9}".repeat(500));
        assert!(long.len() <= 140, "{}", long.len());
        assert!(!long.ends_with(['.', ' ']));
        let cut = file_stem("2026-12-17", &format!("{}. x", "a".repeat(119)));
        assert!(!cut.ends_with(['.', ' ']), "{cut:?}");
    }

    #[test]
    fn a_new_meeting_makes_a_file_and_a_name_clash_takes_a_number() {
        let dir = scratch("create");
        let mut index = Index::default();
        let first = save(&dir, &mut index, 1, &job(1, "Standup", "one")).unwrap();
        let second = save(&dir, &mut index, 2, &job(2, "Standup", "two")).unwrap();
        let third = save(&dir, &mut index, 3, &job(3, "Standup", "three")).unwrap();
        assert!(matches!(first, Saved::Created(_)));
        assert!(matches!(second, Saved::Created(_)));
        assert!(matches!(third, Saved::Created(_)));
        assert_eq!(
            names(&dir),
            [
                "2026-12-17 Standup (2).md",
                "2026-12-17 Standup (3).md",
                "2026-12-17 Standup.md"
            ]
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_later_save_updates_the_same_file_and_never_renames_it() {
        let dir = scratch("update");
        let mut index = Index::default();
        save(&dir, &mut index, 5, &job(5, "Old title", "first words")).unwrap();
        let saved = save(&dir, &mut index, 5, &job(5, "New title", "second words")).unwrap();
        assert!(matches!(saved, Saved::Updated(_)));
        assert_eq!(names(&dir), ["2026-12-17 Old title.md"]);
        let text = std::fs::read_to_string(dir.join("2026-12-17 Old title.md")).unwrap();
        assert!(text.contains("title: \"New title\""));
        assert!(text.contains("second words") && !text.contains("first words"));
        // Nothing changed: nothing is written.
        let again = save(&dir, &mut index, 5, &job(5, "New title", "second words")).unwrap();
        assert!(matches!(again, Saved::Unchanged(_)));
        // No temporary file is left behind.
        assert!(names(&dir).iter().all(|n| !n.contains("tmp")));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn added_properties_survive_a_save_and_a_file_moved_and_renamed_is_still_found() {
        let dir = scratch("moved");
        let mut index = Index::default();
        let Saved::Created(path) = save(&dir, &mut index, 8, &job(8, "Plan", "a")).unwrap() else {
            panic!("not created");
        };
        let text = std::fs::read_to_string(&path).unwrap();
        let edited = text.replacen("---\n\n", "tags:\n- mine\nmood: ok\n---\n\n", 1);
        // The person adds properties, renames the file and files it away.
        std::fs::remove_file(&path).unwrap();
        std::fs::create_dir_all(dir.join("Projects/2026")).unwrap();
        let moved = dir.join("Projects/2026/Kept under another name.md");
        std::fs::write(&moved, &edited).unwrap();

        // A fresh index (a new run of the app) finds it by its id.
        let mut fresh = Index::default();
        let saved = save(&dir, &mut fresh, 8, &job(8, "Plan v2", "b")).unwrap();
        assert_eq!(saved, Saved::Updated(moved.clone()));
        let after = std::fs::read_to_string(&moved).unwrap();
        assert!(after.contains("tags:\n- mine\nmood: ok\n"));
        assert!(after.contains("title: \"Plan v2\""));
        assert_eq!(names(&dir), ["Projects/2026/Kept under another name.md"]);

        // The index that knew the old path finds the moved file too.
        std::fs::rename(&moved, dir.join("Top.md")).unwrap();
        let saved = save(&dir, &mut fresh, 8, &job(8, "Plan v3", "c")).unwrap();
        assert_eq!(saved, Saved::Updated(dir.join("Top.md")));
        assert_eq!(names(&dir), ["Top.md"]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_file_that_is_not_macalla_s_is_never_touched() {
        let dir = scratch("foreign");
        let notes = "# My own note\n\nnothing to do with meetings\n";
        let other_front = "---\ntitle: Mine\n---\n\nbody\n";
        // Carries the id but its frontmatter cannot be read.
        let broken =
            "---\nmacalla-id: 11\nmacalla-library: \"lib-a\"\nthis is not yaml\n---\n\nbody\n";
        // The same id from another library, and with no library at all.
        let other_library = "---\nmacalla-id: 14\nmacalla-library: \"lib-b\"\n---\n\nbody\n";
        let no_library = "---\nmacalla-id: 15\n---\n\nbody\n";
        // Its head reads as Macalla's, but what follows the head does not.
        let late_break = format!(
            "---\nmacalla-id: 13\nmacalla-library: lib-a\n{}this is not yaml\n---\n\nbody\n",
            "# padding\n".repeat(1000)
        );
        let not_md = "---\nmacalla-id: 12\nmacalla-library: lib-a\n---\n\nbody\n";
        std::fs::write(dir.join("a.md"), notes).unwrap();
        std::fs::write(dir.join("b.md"), other_front).unwrap();
        std::fs::write(dir.join("broken.md"), broken).unwrap();
        std::fs::write(dir.join("late.md"), &late_break).unwrap();
        std::fs::write(dir.join("other.md"), other_library).unwrap();
        std::fs::write(dir.join("nolib.md"), no_library).unwrap();
        std::fs::write(dir.join("c.txt"), not_md).unwrap();
        std::fs::create_dir_all(dir.join(".hidden")).unwrap();
        std::fs::write(dir.join(".hidden/d.md"), not_md).unwrap();
        let before = names(&dir);

        let mut index = Index::default();
        // A file that carries the id but cannot be merged is left as it is.
        let err = save(&dir, &mut index, 13, &job(13, "Thirteen", "x")).unwrap_err();
        assert_eq!(err, CopyError::Unmergeable(dir.join("late.md")));
        // A file with this id and library whose properties cannot be read
        // is never replaced and never copied again beside it.
        let err = save(&dir, &mut index, 11, &job(11, "Eleven", "x")).unwrap_err();
        assert_eq!(err, CopyError::Unmergeable(dir.join("broken.md")));
        // The same id from another library, or from none, is another
        // meeting's: each gets a file of its own.
        for id in [14, 15] {
            let saved = save(&dir, &mut index, id, &job(id, "Foreign", "x")).unwrap();
            assert!(matches!(saved, Saved::Created(_)));
        }
        // Id 12 lives only in a .txt and a hidden folder: a new file too.
        let saved = save(&dir, &mut index, 12, &job(12, "Twelve", "x")).unwrap();
        assert!(matches!(saved, Saved::Created(_)));
        let mut after = names(&dir);
        after.retain(|n| !n.starts_with("2026-12-17 "));
        assert_eq!(after, before);
        assert_eq!(std::fs::read_to_string(dir.join("a.md")).unwrap(), notes);
        assert_eq!(
            std::fs::read_to_string(dir.join("b.md")).unwrap(),
            other_front
        );
        assert_eq!(
            std::fs::read_to_string(dir.join("broken.md")).unwrap(),
            broken
        );
        assert_eq!(
            std::fs::read_to_string(dir.join("late.md")).unwrap(),
            late_break
        );
        assert_eq!(
            std::fs::read_to_string(dir.join("other.md")).unwrap(),
            other_library
        );
        assert_eq!(
            std::fs::read_to_string(dir.join("nolib.md")).unwrap(),
            no_library
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_missing_folder_is_a_typed_error_and_nothing_is_made() {
        let dir = scratch("gone");
        let gone = dir.join("not there");
        let mut index = Index::default();
        let err = save(&gone, &mut index, 1, &job(1, "T", "x")).unwrap_err();
        assert_eq!(err, CopyError::FolderMissing);
        assert!(!gone.exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_folder_is_scanned_once_and_a_cached_path_serves_later_saves() {
        let dir = scratch("cache");
        let mut index = Index::default();
        for id in 1..=4 {
            save(&dir, &mut index, id, &job(id, &format!("M{id}"), "x")).unwrap();
        }
        // One scan for the first save; new files go into the index as made.
        assert_eq!(index.scans(), 1);
        for round in 0..3 {
            for id in 1..=4 {
                save(
                    &dir,
                    &mut index,
                    id,
                    &job(id, &format!("M{id}"), &format!("r{round}")),
                )
                .unwrap();
            }
        }
        assert_eq!(index.scans(), 1);
        // A file removed or moved is a stale entry: one rescan finds it.
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        std::fs::rename(dir.join("2026-12-17 M2.md"), dir.join("sub/two.md")).unwrap();
        let saved = save(&dir, &mut index, 2, &job(2, "M2", "moved")).unwrap();
        assert_eq!(saved, Saved::Updated(dir.join("sub/two.md")));
        assert_eq!(index.scans(), 2);
        // A file that now carries another id is stale too, and is not written.
        std::fs::write(dir.join("sub/two.md"), "# replaced\n").unwrap();
        let saved = save(&dir, &mut index, 2, &job(2, "M2", "again")).unwrap();
        assert!(matches!(saved, Saved::Created(_)));
        assert_eq!(
            std::fs::read_to_string(dir.join("sub/two.md")).unwrap(),
            "# replaced\n"
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_different_folder_starts_a_new_index() {
        let (a, b) = (scratch("a"), scratch("b"));
        let mut index = Index::default();
        save(&a, &mut index, 1, &job(1, "T", "x")).unwrap();
        let saved = save(&b, &mut index, 1, &job(1, "T", "x")).unwrap();
        assert!(matches!(saved, Saved::Created(_)));
        assert_eq!(names(&b), ["2026-12-17 T.md"]);
        std::fs::remove_dir_all(&a).unwrap();
        std::fs::remove_dir_all(&b).unwrap();
    }

    /// A source over a temp folder that counts what the worker asks of it.
    struct Fake {
        folder: Mutex<Option<PathBuf>>,
        ids: Vec<i64>,
        renders: Mutex<Vec<i64>>,
        render_delay: Duration,
        outcomes: Mutex<Vec<(i64, Result<(), CopyError>)>>,
        round: AtomicUsize,
        /// What a run keeps for the next; shared by the copiers of a test.
        meta: Arc<Mutex<Persisted>>,
        stored_pending: AtomicUsize,
        /// How many renders have begun, before their delay.
        started: AtomicUsize,
        /// Meetings the fake cannot render (gone, or not finished).
        skip: Mutex<Vec<i64>>,
    }

    impl Fake {
        fn new(folder: &Path, ids: Vec<i64>, render_delay: Duration) -> Arc<Self> {
            Arc::new(Self {
                folder: Mutex::new(Some(folder.to_path_buf())),
                ids,
                renders: Mutex::new(Vec::new()),
                render_delay,
                outcomes: Mutex::new(Vec::new()),
                round: AtomicUsize::new(0),
                meta: Arc::new(Mutex::new(Persisted::default())),
                stored_pending: AtomicUsize::new(0),
                started: AtomicUsize::new(0),
                skip: Mutex::new(Vec::new()),
            })
        }

        /// Another run of the same app over the same kept state.
        fn next_run(&self, folder: &Path) -> Arc<Self> {
            let next = Fake::new(folder, self.ids.clone(), Duration::ZERO);
            Arc::new(Self {
                meta: Arc::clone(&self.meta),
                ..Arc::try_unwrap(next).ok().unwrap()
            })
        }
    }

    impl Source for Fake {
        fn folder(&self) -> Option<PathBuf> {
            self.folder.lock().unwrap().clone()
        }
        fn render(&self, id: i64) -> Option<Job> {
            self.started.fetch_add(1, Ordering::SeqCst);
            std::thread::sleep(self.render_delay);
            if self.skip.lock().unwrap().contains(&id) {
                return None;
            }
            self.renders.lock().unwrap().push(id);
            let round = self.round.fetch_add(1, Ordering::SeqCst);
            Some(job(id, &format!("M{id}"), &format!("round {round}")))
        }
        fn all(&self) -> Vec<i64> {
            self.ids.clone()
        }
        fn outcome(&self, id: i64, result: Result<Saved, CopyError>) {
            self.outcomes.lock().unwrap().push((id, result.map(|_| ())));
        }
        fn load(&self) -> Persisted {
            self.meta.lock().unwrap().clone()
        }
        fn store_pending(&self, ids: &[i64], all: bool) {
            self.stored_pending.fetch_add(1, Ordering::SeqCst);
            let mut meta = self.meta.lock().unwrap();
            meta.pending = ids.to_vec();
            meta.all = all;
        }
        fn store_paths(&self, folder: &Path, library: &str, paths: &HashMap<i64, PathBuf>) {
            self.meta.lock().unwrap().paths =
                Some((folder.to_path_buf(), library.to_string(), paths.clone()));
        }
    }

    fn wait_for(what: &str, mut done: impl FnMut() -> bool) {
        let until = Instant::now() + Duration::from_secs(10);
        while !done() {
            assert!(Instant::now() < until, "timed out waiting for {what}");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn repeated_triggers_inside_the_window_give_one_write_of_the_latest_snapshot() {
        let dir = scratch("coalesce");
        let source = Fake::new(&dir, vec![], Duration::ZERO);
        let copier = Copier::start(source.clone(), Duration::from_millis(150));
        for _ in 0..50 {
            copier.changed(7);
            copier.changed(8);
        }
        wait_for("both files", || names(&dir).len() == 2);
        std::thread::sleep(Duration::from_millis(400));
        let mut renders = source.renders.lock().unwrap().clone();
        renders.sort_unstable();
        assert_eq!(renders, [7, 8]);
        copier.changed(7);
        wait_for("a later write", || {
            source.renders.lock().unwrap().len() == 3
        });
        assert!(copier.shutdown(Duration::from_secs(2)));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_trigger_only_queues_and_returns_at_once_even_when_the_worker_is_stalled() {
        let dir = scratch("stall");
        let source = Fake::new(&dir, (1..=3).collect(), Duration::from_millis(400));
        let copier = Copier::start(source.clone(), Duration::ZERO);
        copier.copy_all();
        std::thread::sleep(Duration::from_millis(50)); // the worker is inside a render
        let started = Instant::now();
        for id in 100..200 {
            copier.changed(id);
        }
        assert!(
            started.elapsed() < Duration::from_millis(50),
            "{:?}",
            started.elapsed()
        );
        // Quitting does not wait for the stalled work.
        let quit = Instant::now();
        let finished = copier.shutdown(Duration::from_millis(100));
        assert!(!finished);
        assert!(
            quit.elapsed() < Duration::from_millis(300),
            "{:?}",
            quit.elapsed()
        );
        std::thread::sleep(Duration::from_millis(600));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn writing_every_meeting_does_not_starve_a_single_save() {
        let dir = scratch("priority");
        let all: Vec<i64> = (1..=40).collect();
        let source = Fake::new(&dir, all, Duration::from_millis(60));
        let copier = Copier::start(source.clone(), Duration::ZERO);
        copier.copy_all();
        wait_for("the bulk to start", || {
            source.renders.lock().unwrap().len() >= 3
        });
        let before = source.renders.lock().unwrap().len();
        copier.changed(999);
        wait_for("the single", || {
            source.renders.lock().unwrap().contains(&999)
        });
        let at = source
            .renders
            .lock()
            .unwrap()
            .iter()
            .position(|id| *id == 999)
            .unwrap();
        assert!(
            at - before < 3,
            "the single save waited behind {} bulk saves",
            at - before
        );
        wait_for("the bulk", || {
            names(&dir).iter().filter(|n| !n.contains("tmp")).count() == 41
        });
        assert_eq!(source.renders.lock().unwrap().len(), 41);
        assert!(copier.shutdown(Duration::from_secs(2)));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn with_no_folder_nothing_is_rendered_or_written() {
        let dir = scratch("off");
        let source = Fake::new(&dir, vec![1, 2], Duration::ZERO);
        *source.folder.lock().unwrap() = None;
        let copier = Copier::start(source.clone(), Duration::ZERO);
        copier.changed(1);
        copier.copy_all();
        assert!(copier.shutdown(Duration::from_secs(2)));
        assert!(source.renders.lock().unwrap().is_empty());
        assert!(names(&dir).is_empty());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Measures, in a temp folder, what a save costs among thousands of
    /// notes. Run it with
    /// `cargo test -p macalla-session --release meeting_copy -- --ignored --nocapture`.
    #[test]
    #[ignore = "a measurement, not a check"]
    fn measure_five_thousand_notes() {
        let dir = scratch("bench");
        for i in 0..5000 {
            let sub = dir.join(format!("folder {}", i % 50));
            std::fs::create_dir_all(&sub).unwrap();
            let body = if i % 4 == 0 {
                format!(
                    "---\ntitle: \"Note {i}\"\ntags:\n- a\n---\n\n# Note {i}\n{}\n",
                    "text ".repeat(400)
                )
            } else if i % 4 == 1 {
                format!("# Plain note {i}\n\n{}\n", "text ".repeat(400))
            } else if i % 4 == 2 {
                job(100_000 + i, "Other meeting", "x").rendered
            } else {
                format!("---\nmacalla-id: {}\n---\n\nbody\n", 200_000 + i)
            };
            std::fs::write(sub.join(format!("note {i}.md")), body).unwrap();
        }
        let mut index = Index::default();
        let t = Instant::now();
        save(&dir, &mut index, 1, &job(1, "First", "x")).unwrap();
        let first = t.elapsed();
        let t = Instant::now();
        for round in 0..20 {
            save(&dir, &mut index, 1, &job(1, "First", &format!("r{round}"))).unwrap();
        }
        let later = t.elapsed() / 20;
        assert_eq!(index.scans(), 1);

        let source = Fake::new(&dir, vec![], Duration::ZERO);
        let copier = Copier::start(source, Duration::from_secs(60));
        let t = Instant::now();
        for id in 0..1000 {
            copier.changed(id);
        }
        let trigger = t.elapsed() / 1000;
        println!("first save (scan of 5000 notes): {first:?}");
        println!("later save (cached path):        {later:?}");
        println!("one trigger call:                {trigger:?}");
        copier.shutdown(Duration::ZERO);
        std::thread::sleep(Duration::from_millis(200));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_flags_that_mark_a_placeholder_are_the_ones_the_systems_set() {
        assert!(dataless_flags(0x4000_0000));
        assert!(dataless_flags(0x4000_0020));
        assert!(!dataless_flags(0));
        assert!(!dataless_flags(0x0000_0020));
        assert!(offline_attributes(0x40_0000));
        assert!(offline_attributes(0x4_0000));
        assert!(offline_attributes(0x1000));
        assert!(!offline_attributes(0x20 | 0x2));
        assert!(!offline_attributes(0));
    }

    #[test]
    fn a_byte_order_mark_is_found_and_kept_and_a_long_frontmatter_is_read_far_enough() {
        let dir = scratch("bom");
        let mut index = Index::default();
        let Saved::Created(path) = save(&dir, &mut index, 1, &job(1, "Bom", "a")).unwrap() else {
            panic!("not created");
        };
        let text = std::fs::read_to_string(&path).unwrap();
        std::fs::write(&path, format!("\u{feff}{text}")).unwrap();
        // The id sits past the first 8 KB of a long run of the person's own lines.
        let far = text.replacen("macalla-id: 1\n", "", 1).replacen(
            "---\n",
            &format!("---\n{}macalla-id: 2\n", "# padding\n".repeat(1200)),
            1,
        );
        std::fs::write(dir.join("far.md"), &far).unwrap();
        let mut fresh = Index::default();
        let saved = save(&dir, &mut fresh, 1, &job(1, "Bom", "b")).unwrap();
        assert_eq!(saved, Saved::Updated(path.clone()));
        assert!(std::fs::read_to_string(&path)
            .unwrap()
            .starts_with("\u{feff}---\n"));
        let mut again = Index::default();
        let saved = save(&dir, &mut again, 2, &job(2, "Far", "b")).unwrap();
        assert_eq!(saved, Saved::Updated(dir.join("far.md")));
        assert_eq!(names(&dir).len(), 2);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn two_files_with_one_id_keep_the_cached_one_else_the_oldest() {
        let dir = scratch("twins");
        let mut index = Index::default();
        let Saved::Created(first) = save(&dir, &mut index, 3, &job(3, "One", "a")).unwrap() else {
            panic!("not created");
        };
        let twin = dir.join("twin.md");
        std::fs::copy(&first, &twin).unwrap();
        let set_age = |path: &Path, seconds_ago: u64| {
            let file = std::fs::OpenOptions::new().write(true).open(path).unwrap();
            file.set_modified(std::time::SystemTime::now() - Duration::from_secs(seconds_ago))
                .unwrap();
        };
        set_age(&first, 100);
        set_age(&twin, 5000);
        // A fresh index has no cache: the one modified longest ago.
        let mut fresh = Index::default();
        let saved = save(&dir, &mut fresh, 3, &job(3, "One", "b")).unwrap();
        assert_eq!(saved, Saved::Updated(twin.clone()));
        // An index that knew the other still finds that one carrying the id.
        let mut seeded = Index::seeded(
            dir.clone(),
            LIBRARY.to_string(),
            HashMap::from([(3, first.clone())]),
        );
        let saved = save(&dir, &mut seeded, 3, &job(3, "One", "c")).unwrap();
        assert_eq!(saved, Saved::Updated(first.clone()));
        assert_eq!(seeded.scans(), 0);
        // Once it no longer does, the scan has to choose again.
        std::fs::write(&first, "# replaced\n").unwrap();
        let saved = save(&dir, &mut seeded, 3, &job(3, "One", "d")).unwrap();
        assert_eq!(saved, Saved::Updated(twin));
        assert_eq!(seeded.scans(), 1);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_scan_removes_the_temporary_files_other_runs_left_and_no_others() {
        let dir = scratch("temps");
        let old = std::time::SystemTime::now() - Duration::from_secs(3600);
        let make = |name: &str, age: Option<std::time::SystemTime>| {
            let path = dir.join(name);
            std::fs::write(&path, "x").unwrap();
            if let Some(age) = age {
                std::fs::OpenOptions::new()
                    .write(true)
                    .open(&path)
                    .unwrap()
                    .set_modified(age)
                    .unwrap();
            }
        };
        let own = format!(".macalla-{}-0.tmp", std::process::id());
        make(".macalla-1-0.tmp", Some(old));
        make(".macalla-2-0.tmp", None);
        make(&own, Some(old));
        make(".macalla-x-0.tmp", Some(old));
        make(".keep.tmp", Some(old));
        let mut index = Index::default();
        save(&dir, &mut index, 1, &job(1, "T", "x")).unwrap();
        let mut left = names(&dir);
        left.retain(|n| !n.starts_with("2026"));
        let mut expected = vec![
            ".keep.tmp",
            ".macalla-2-0.tmp",
            ".macalla-x-0.tmp",
            own.as_str(),
        ];
        expected.sort_unstable();
        assert_eq!(left, expected);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_new_file_never_replaces_one_that_took_its_name_a_moment_before() {
        let dir = scratch("place");
        let temp = dir.join(".macalla-9-9.tmp");
        std::fs::write(&temp, "new").unwrap();
        let target = dir.join("taken.md");
        std::fs::write(&target, "someone else's").unwrap();
        assert!(!place_new(&temp, &target).unwrap());
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "someone else's");
        let free = dir.join("free.md");
        assert!(place_new(&temp, &free).unwrap());
        assert_eq!(std::fs::read_to_string(&free).unwrap(), "new");
        assert!(!temp.exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_save_keeps_the_files_permissions() {
        use std::os::unix::fs::PermissionsExt;
        let dir = scratch("perms");
        let mut index = Index::default();
        let Saved::Created(path) = save(&dir, &mut index, 1, &job(1, "P", "a")).unwrap() else {
            panic!("not created");
        };
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
        save(&dir, &mut index, 1, &job(1, "P", "b")).unwrap();
        let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_map_of_files_is_kept_for_the_next_run_which_then_scans_nothing() {
        let dir = scratch("seed");
        let mut index = Index::default();
        for id in 1..=3 {
            save(&dir, &mut index, id, &job(id, &format!("M{id}"), "x")).unwrap();
        }
        let kept = {
            let (folder, library, paths) = index.take_changed().unwrap();
            assert_eq!((folder, library, paths.len()), (dir.as_path(), LIBRARY, 3));
            (folder.to_path_buf(), library.to_string(), paths.clone())
        };
        assert!(index.take_changed().is_none());
        let mut next = Index::seeded(kept.0, kept.1, kept.2);
        for id in 1..=3 {
            let saved = save(&dir, &mut next, id, &job(id, &format!("M{id}"), "y")).unwrap();
            assert!(matches!(saved, Saved::Updated(_)));
        }
        assert_eq!(next.scans(), 0);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_change_that_lands_while_the_meeting_is_being_rendered_gives_a_second_write() {
        let dir = scratch("during");
        let source = Fake::new(&dir, vec![], Duration::from_millis(300));
        let copier = Copier::start(source.clone(), Duration::ZERO);
        copier.changed(5);
        wait_for("the render to start", || {
            source.started.load(Ordering::SeqCst) == 1
        });
        // The meeting is being rendered now: this change lands inside it.
        assert!(source.renders.lock().unwrap().is_empty());
        copier.changed(5);
        wait_for("a second write", || {
            source.renders.lock().unwrap().len() == 2
        });
        assert!(copier.shutdown(Duration::from_secs(5)));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn quitting_writes_a_single_still_inside_its_window() {
        let dir = scratch("flush");
        let source = Fake::new(&dir, vec![], Duration::ZERO);
        let copier = Copier::start(source.clone(), Duration::from_secs(60));
        copier.changed(7);
        std::thread::sleep(Duration::from_millis(50));
        assert!(names(&dir).is_empty());
        assert!(copier.shutdown(Duration::from_secs(5)));
        assert_eq!(names(&dir).len(), 1);
        assert!(source.meta.lock().unwrap().pending.is_empty());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_quit_in_the_middle_of_writing_everything_is_finished_by_the_next_run() {
        let dir = scratch("resume");
        let ids: Vec<i64> = (1..=30).collect();
        let source = Fake::new(&dir, ids.clone(), Duration::from_millis(30));
        let copier = Copier::start(source.clone(), Duration::ZERO);
        copier.copy_all();
        wait_for("some of them", || source.renders.lock().unwrap().len() >= 3);
        copier.shutdown(Duration::from_secs(5));
        let written = names(&dir).len();
        assert!(written < 30, "all {written} were written before the quit");
        assert!(source.meta.lock().unwrap().all);
        // A fresh worker over the same kept state finishes every one.
        let next = source.next_run(&dir);
        let again = Copier::start(next.clone(), Duration::ZERO);
        wait_for("every meeting", || names(&dir).len() == 30);
        wait_for("the work to be marked done", || {
            !next.meta.lock().unwrap().all
        });
        assert!(again.shutdown(Duration::from_secs(5)));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_save_that_fails_is_tried_again_and_a_quit_keeps_it_for_the_next_run() {
        let dir = scratch("retry");
        let folder = dir.join("later");
        let source = Fake::new(&folder, vec![], Duration::ZERO);
        let copier = Copier::start_with(source.clone(), Duration::ZERO, Duration::from_millis(150));
        copier.changed(9);
        wait_for("the failure", || {
            !source.outcomes.lock().unwrap().is_empty()
        });
        assert_eq!(
            source.outcomes.lock().unwrap()[0],
            (9, Err(CopyError::FolderMissing))
        );
        assert_eq!(source.meta.lock().unwrap().pending, [9]);
        // The folder comes back: the next try writes it.
        std::fs::create_dir_all(&folder).unwrap();
        wait_for("the retry", || names(&folder).len() == 1);
        wait_for("it to stop being pending", || {
            source.meta.lock().unwrap().pending.is_empty()
        });
        assert!(source.meta.lock().unwrap().paths.is_some());
        assert!(copier.shutdown(Duration::from_secs(5)));

        // Quit while it is failing: the next run still has it.
        let gone = dir.join("unplugged");
        let source = Fake::new(&gone, vec![], Duration::ZERO);
        let copier = Copier::start_with(source.clone(), Duration::ZERO, Duration::from_secs(60));
        copier.changed(4);
        wait_for("the failure", || {
            !source.outcomes.lock().unwrap().is_empty()
        });
        assert!(copier.shutdown(Duration::from_secs(5)));
        assert_eq!(source.meta.lock().unwrap().pending, [4]);
        std::fs::create_dir_all(&gone).unwrap();
        let next = source.next_run(&gone);
        let again = Copier::start(next.clone(), Duration::ZERO);
        wait_for("the next run to write it", || names(&gone).len() == 1);
        assert!(again.shutdown(Duration::from_secs(5)));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_success_brings_the_failed_ones_forward() {
        let dir = scratch("forward");
        let folder = dir.join("f");
        let source = Fake::new(&folder, vec![], Duration::ZERO);
        let copier = Copier::start_with(source.clone(), Duration::ZERO, Duration::from_secs(600));
        copier.changed(1);
        wait_for("the failure", || {
            !source.outcomes.lock().unwrap().is_empty()
        });
        std::fs::create_dir_all(&folder).unwrap();
        // Another meeting saves fine: the failed one does not wait ten minutes.
        copier.changed(2);
        wait_for("both", || names(&folder).len() == 2);
        assert!(copier.shutdown(Duration::from_secs(5)));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A placeholder is any file named `One.md`, as the real check would say
    /// of a file a sync service has not downloaded.
    fn one_is_a_placeholder(path: &Path) -> bool {
        path.file_name().is_some_and(|n| n == "One.md")
    }

    #[test]
    fn a_file_that_became_a_placeholder_stays_in_the_map_through_a_scan() {
        let dir = scratch("placeholder");
        let mut index = Index::default().with_placeholder_check(one_is_a_placeholder);
        let mut first = job(1, "One", "a");
        first.title = "One".to_string();
        let one = match save(&dir, &mut index, 1, &first).unwrap() {
            Saved::Created(path) => path,
            other => panic!("{other:?}"),
        };
        std::fs::rename(&one, dir.join("One.md")).unwrap();
        // Index knows the old name; make it know the new one.
        index.paths.insert(1, dir.join("One.md"));
        let two = match save(&dir, &mut index, 2, &job(2, "Two", "b")).unwrap() {
            Saved::Created(path) => path,
            other => panic!("{other:?}"),
        };
        // Two is moved: its next save scans, and meets One as a placeholder.
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        std::fs::rename(&two, dir.join("sub/Moved.md")).unwrap();
        let saved = save(&dir, &mut index, 2, &job(2, "Two", "c")).unwrap();
        assert_eq!(saved, Saved::Updated(dir.join("sub/Moved.md")));
        assert_eq!(index.scans(), 2);
        // One is still known: it is updated, not copied beside itself.
        let saved = save(&dir, &mut index, 1, &job(1, "One", "d")).unwrap();
        assert_eq!(saved, Saved::Updated(dir.join("One.md")));
        assert_eq!(names(&dir), ["One.md", "sub/Moved.md"]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn triggers_after_the_worker_has_ended_are_kept_for_the_next_run() {
        let dir = scratch("late");
        let source = Fake::new(&dir, vec![], Duration::ZERO);
        let copier = Copier::start(source.clone(), Duration::ZERO);
        copier.begin_shutdown(Duration::from_secs(2));
        assert!(copier.wait(Instant::now() + Duration::from_secs(5)));
        assert!(source.meta.lock().unwrap().pending.is_empty());
        // A summary finishing while the app quits.
        copier.changed(8);
        copier.changed(3);
        assert!(copier.wait(Instant::now() + Duration::from_secs(5)));
        assert_eq!(source.meta.lock().unwrap().pending, [3, 8]);
        assert!(names(&dir).is_empty());
        // The next run writes them.
        let next = source.next_run(&dir);
        let again = Copier::start(next, Duration::ZERO);
        wait_for("both", || names(&dir).len() == 2);
        assert!(again.shutdown(Duration::from_secs(5)));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_meeting_with_nothing_to_write_does_not_bring_failed_ones_forward() {
        let dir = scratch("skipped");
        let folder = dir.join("f");
        let source = Fake::new(&folder, vec![], Duration::ZERO);
        source.skip.lock().unwrap().push(2);
        let copier = Copier::start_with(source.clone(), Duration::ZERO, Duration::from_secs(600));
        copier.changed(1);
        wait_for("the failure", || {
            !source.outcomes.lock().unwrap().is_empty()
        });
        std::fs::create_dir_all(&folder).unwrap();
        // Meeting 2 has nothing to write: that is no success.
        copier.changed(2);
        wait_for("meeting 2 to be looked at", || {
            source.started.load(Ordering::SeqCst) >= 2
        });
        std::thread::sleep(Duration::from_millis(300));
        assert!(names(&folder).is_empty());
        // A real save is.
        copier.changed(3);
        wait_for("both", || names(&folder).len() == 2);
        assert!(copier.shutdown(Duration::from_secs(5)));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_failure_that_is_not_the_folders_waits_its_turn_when_another_meeting_saves() {
        // Only a folder-wide failure is cured by another save, so a file one
        // program holds open does not make the rest retry at once.
        assert!(CopyError::FolderMissing.is_folder_wide());
        assert!(!CopyError::Io {
            step: Step::Write,
            kind: std::io::ErrorKind::PermissionDenied
        }
        .is_folder_wide());
        assert!(!CopyError::Io {
            step: Step::Read,
            kind: std::io::ErrorKind::PermissionDenied
        }
        .is_folder_wide());
    }
}
