// SPDX-License-Identifier: MIT
//! The speaker separator a session lends its meetings, and whether this
//! computer runs it fast enough for a live meeting.
//!
//! - **Loaded once per process**, per model file, the first time a meeting
//!   asks for it, and shared from then on: every
//!   [`crate::meeting::MeetingTools`] a session lends holds its
//!   [`Separators`], and every session's resolves through one process-wide
//!   store keyed on the model's path, so a second meeting, or a session
//!   reopened on an engine switch, reuses the loaded model and its verdict.
//!   Nothing loads while only dictation runs.
//! - **Checked once at load**, so once per model file per process. A few
//!   seconds of synthetic audio go through the separator's stream, as a live
//!   meeting feeds it, and the time taken over the audio's length is the
//!   real-time factor. Above
//!   [`LIVE_SEPARATION_MAX_RTF`] the separator is kept from live meetings on
//!   this computer, so Others stays Others; a recorded file still gets its
//!   one offline pass, because nothing waits on it in real time.
//! - **Policy here, model elsewhere.** The cutoff and the verdict live in this
//!   crate and measure through the core's [`SpeakerSeparator`] port; loading
//!   the real model is `macalla-engines`' job
//!   ([`macalla_engines::models::open_separator`]).

use macalla_core::audio::SAMPLE_RATE;
use macalla_core::speakers::{Separation, SeparatorStream, SpeakerSeparator};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

/// The slowest a separator may run on the check's clip, as compute time over
/// audio time, and still be given to live meetings. Calibrated on that clip:
/// an Apple M1 measured 0.026–0.028, and a 2017 six-core desktop CPU (Ryzen 5
/// 1600) measured 0.125. The clip reads low, because a stream's cost per feed
/// rises over its first 30 seconds or so and then stays flat: over five
/// minutes, an Apple M1 Pro settled near 70 ms per one-second feed and the
/// Ryzen near 1550 ms, which cannot keep up with a call. So this cutoff sorts
/// computers by what the clip shows, and past the first half-minute of a
/// meeting the live path's backlog drop is the backstop for one that passes
/// and then falls behind. The M1 and Ryzen figures were measured before the
/// check fed an untimed first second ([`check_on`]), so they include the
/// stream's first feed.
pub const LIVE_SEPARATION_MAX_RTF: f32 = 0.06;

/// How long the check's timed clip is, in seconds: long enough that a
/// stream's first feeds do not dominate, short enough that a slow computer
/// finishes it in a few seconds. A model's one-time first-use cost is kept
/// out of it by an untimed feed before it ([`check_on`]).
const CHECK_SECONDS: usize = 3;

/// Whether live meetings on this computer get the separator, from the check
/// at load ([`Session::live_separation`](crate::Session::live_separation)).
/// Typed, never words: an app turns it into its own wording.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum LiveSeparation {
    /// Fast enough: a live meeting's Others get voice numbers.
    Fits { rtf: f32 },
    /// Too slow to keep up with a call: live meetings keep Others as one
    /// side. A recorded file is still separated.
    TooSlow { rtf: f32 },
    /// The check could not run, because the separator failed; nothing was
    /// measured. Kept from live meetings, as a slow one is. A recorded file
    /// is still separated.
    CheckFailed,
}

impl LiveSeparation {
    /// Whether a live meeting is given the separator.
    pub fn is_live(&self) -> bool {
        matches!(self, Self::Fits { .. })
    }

    /// Why a live meeting gets no speaker labels by this verdict; `None`
    /// when it fits.
    pub fn labels_off(&self) -> Option<LiveLabelsOff> {
        match *self {
            Self::Fits { .. } => None,
            Self::TooSlow { rtf } => Some(LiveLabelsOff::TooSlow { rtf }),
            Self::CheckFailed => Some(LiveLabelsOff::CheckFailed),
        }
    }
}

/// Why a live meeting's Others get no speaker labels although a separator
/// is installed: the speed check turned it down. Typed, never words: an app
/// turns it into its own wording. A meeting with no separator installed has
/// no reason to give, and gets none.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum LiveLabelsOff {
    /// The check measured this real-time factor, above
    /// [`LIVE_SEPARATION_MAX_RTF`]: too slow to keep up with a call.
    TooSlow { rtf: f32 },
    /// The check could not run, because the separator failed.
    CheckFailed,
}

/// The verdict for a measured real-time factor. At the cutoff it still fits.
pub fn verdict(rtf: f32) -> LiveSeparation {
    if rtf <= LIVE_SEPARATION_MAX_RTF {
        LiveSeparation::Fits { rtf }
    } else {
        LiveSeparation::TooSlow { rtf }
    }
}

/// Time `separator` on the check's clip, fed a second at a time through a
/// stream as a live meeting feeds it, and give the verdict.
pub fn check(separator: &dyn SpeakerSeparator) -> LiveSeparation {
    check_on(separator, wall_clock)
}

/// [`check`], timed by `clock`. Before the clock starts, the stream is fed
/// the clip a second at a time until it reports audio processed: a model's
/// first use after an update can compile its GPU shaders for seconds, a
/// cost paid once and never again by a meeting, which would otherwise read
/// as a computer too slow for live meetings. A stream runs its model only
/// once it has buffered a whole chunk, and how much that is comes from the
/// stream's preset, not from anything here, so the check waits for the
/// stream to say so rather than counting. It then feeds one more second
/// untimed: a model's first chunk can run a smaller set of GPU kernels than
/// every later one (no concatenation with earlier context, a different
/// attention kernel, few-row matrix products), so the second chunk compiles
/// the rest. That the first reporting feed covers two chunks today is a
/// coincidence of the one-second feed and the stream's preset. If the
/// stream never reports within the clip, the check carries on, and logs it. The whole clip is then fed,
/// timed, on the same stream, so the check still opens one stream and
/// finishes it once.
fn check_on(separator: &dyn SpeakerSeparator, clock: Clock) -> LiveSeparation {
    let clip = clip();
    let warmed = separator.stream().and_then(|mut stream| {
        let mut reports = 0;
        for (index, second) in clip.chunks(SAMPLE_RATE as usize).enumerate() {
            let fed = Instant::now();
            let separation = stream.feed(second)?;
            tracing::debug!(
                second = index,
                ms = fed.elapsed().as_millis() as u64,
                processed_ms = separation.processed_ms,
                "speaker separation check: untimed feed"
            );
            if separation.processed_ms > 0 {
                reports += 1;
                // The feed after the first that reports runs the model's
                // later kernels.
                if reports == 2 {
                    break;
                }
            }
        }
        if reports == 0 {
            tracing::info!(
                "speaker separation check: the stream reported nothing processed before the timed run"
            );
        }
        Ok(stream)
    });
    let mut stream = match warmed {
        Ok(stream) => Some(stream),
        Err(error) => {
            tracing::warn!(%error, "the speaker separation speed check failed");
            return LiveSeparation::CheckFailed;
        }
    };
    let mut ran = None;
    let took = clock(&mut || {
        let Some(mut stream) = stream.take() else {
            return;
        };
        ran = Some((|| {
            for (index, second) in clip.chunks(SAMPLE_RATE as usize).enumerate() {
                let fed = Instant::now();
                stream.feed(second)?;
                tracing::debug!(
                    second = index,
                    ms = fed.elapsed().as_millis() as u64,
                    "speaker separation check: timed feed"
                );
            }
            stream.finish()
        })());
    })
    .as_secs_f32();
    match ran {
        Some(Ok(_)) => {
            let rtf = took / CHECK_SECONDS as f32;
            let verdict = verdict(rtf);
            tracing::info!(
                separator = separator.id(),
                rtf,
                live = verdict.is_live(),
                "speaker separation speed checked"
            );
            verdict
        }
        Some(Err(error)) => {
            tracing::warn!(%error, "the speaker separation speed check failed");
            LiveSeparation::CheckFailed
        }
        None => {
            tracing::warn!("the speaker separation speed check never ran");
            LiveSeparation::CheckFailed
        }
    }
}

/// The check's clip: [`CHECK_SECONDS`] of two synthetic voices taking turns
/// a second at a time, each a low fundamental with two harmonics and a
/// syllable-rate swell. Made here, the same every time, so no file is read.
fn clip() -> Vec<f32> {
    let rate = SAMPLE_RATE as f32;
    (0..CHECK_SECONDS * SAMPLE_RATE as usize)
        .map(|i| {
            let t = i as f32 / rate;
            let pitch = if (i / SAMPLE_RATE as usize).is_multiple_of(2) {
                120.0
            } else {
                210.0
            };
            let tone = (0..3)
                .map(|h| {
                    let n = (h + 1) as f32;
                    (std::f32::consts::TAU * pitch * n * t).sin() / n
                })
                .sum::<f32>();
            let swell = 0.5 + 0.5 * (std::f32::consts::TAU * 4.0 * t).sin();
            0.2 * tone * swell
        })
        .collect()
}

/// Finds the model file a separator loads from, or says there is none.
pub(crate) type FindModel = Arc<dyn Fn() -> Option<PathBuf> + Send + Sync>;

/// Loads the separator on a model file. `None` when it would not load, which
/// the loader logs.
pub(crate) type LoadSeparator =
    Arc<dyn Fn(&Path) -> Option<Arc<dyn SpeakerSeparator>> + Send + Sync>;

/// Times the check: runs it and says how long it took. [`wall_clock`] in the
/// app; a test fixes the reading so a busy machine cannot change a verdict.
pub(crate) type Clock = fn(&mut dyn FnMut()) -> Duration;

/// The real clock for [`Clock`].
pub(crate) fn wall_clock(run: &mut dyn FnMut()) -> Duration {
    let started = Instant::now();
    run();
    started.elapsed()
}

/// Every separator this process has loaded, one per model file, with its
/// check's verdict. A session reopened on an engine switch or a key save
/// finds the model it had and loads nothing. Only a load whose check ran is
/// kept: one that failed to load, or whose check could not run, is tried
/// again by whoever asks next. Each file has its own slot, so loading one
/// never waits on another. A slot is let go of by [`forget`], when its file
/// is removed or replaced, and every slot by [`release_all_for_quit`]. A [`warm`] up keeps only a fitting verdict, so
/// the next ask loads the model again without checking it again.
fn loaded_models() -> &'static Mutex<HashMap<PathBuf, Slot>> {
    static MODELS: OnceLock<Mutex<HashMap<PathBuf, Slot>>> = OnceLock::new();
    MODELS.get_or_init(Mutex::default)
}

fn models_lock() -> std::sync::MutexGuard<'static, HashMap<PathBuf, Slot>> {
    loaded_models()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// One model file's place in [`loaded_models`].
type Slot = Arc<SlotState>;

#[derive(Default)]
struct SlotState {
    /// Empty until a load and its check work.
    loaded: Mutex<Option<Arc<Loaded>>>,
    /// Live meetings' separator streams open on this model now
    /// ([`live_streams_open`]). Outside the lock, so reading it never waits
    /// on a load.
    live_streams: Arc<AtomicUsize>,
    /// Loads and checks of this model under way now: the model is in use
    /// while it is read and timed, as it is while a meeting streams on it.
    /// Taken under the map's lock, so [`forget_unless_in_use`] sees it.
    loading: Arc<AtomicUsize>,
    /// Recordings being separated on this model now, offline.
    passes: Arc<AtomicUsize>,
}

impl SlotState {
    fn in_use(&self) -> bool {
        [&self.live_streams, &self.loading, &self.passes]
            .iter()
            .any(|count| count.load(Ordering::SeqCst) > 0)
    }
}

/// How many times each model file has been let go of by [`forget`], so a
/// session's remembered failed check on a file is not trusted past that
/// file's removal or a new download of it. Counted per file: forgetting one
/// model says nothing about another.
fn forgets() -> std::sync::MutexGuard<'static, HashMap<PathBuf, u64>> {
    static FORGETS: OnceLock<Mutex<HashMap<PathBuf, u64>>> = OnceLock::new();
    FORGETS
        .get_or_init(Mutex::default)
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// The [`forgets`] count of the model file at `model`.
fn forgets_of(model: &Path) -> u64 {
    forgets().get(model).copied().unwrap_or(0)
}

/// Count one [`forget`] of the model file at `model`.
fn count_forget(model: &Path) {
    *forgets().entry(model.to_path_buf()).or_default() += 1;
}

/// How many live meetings hold an open separator stream on the model file at
/// `model` right now. A model that is loaded and cached but streams nothing
/// counts none, and so does a separator put in by hand
/// ([`crate::meeting::MeetingTools::with_separator`]).
pub fn live_streams_open(model: &Path) -> usize {
    models_lock()
        .get(model)
        .map_or(0, |slot| slot.live_streams.load(Ordering::SeqCst))
}

/// Whether the model file at `model` is in use, so must not be removed: a
/// live meeting streams on it, a recording is being separated on it, or it
/// is being loaded and checked. False after [`release_all_for_quit`], which
/// lets go of the cache's slots while their models may still be held.
pub fn in_use(model: &Path) -> bool {
    models_lock().get(model).is_some_and(|slot| slot.in_use())
}

/// Let go of the separator loaded from `model`, if any, so the next ask loads
/// the file afresh and checks it again: for when the file is removed or a new
/// one lands. A meeting already holding the old separator keeps it until it
/// ends. Dropping the last hold frees the model, and with it the file, which
/// the model maps into memory: on Windows a mapped file cannot be removed.
pub fn forget(model: &Path) {
    let mut models = models_lock();
    models.remove(model);
    count_forget(model);
}

/// [`forget`], unless the model is [`in_use`]: both under one lock, so no
/// meeting can start loading it in between. False, and nothing forgotten,
/// while it is in use. For removing the model's file. After
/// [`release_all_for_quit`] it reads the model as not in use, as
/// [`in_use`] does.
pub fn forget_unless_in_use(model: &Path) -> bool {
    let mut models = models_lock();
    if models.get(model).is_some_and(|slot| slot.in_use()) {
        return false;
    }
    models.remove(model);
    count_forget(model);
    true
}

/// Let go of every separator this process has loaded, for quit, and close
/// the cache, then wait up to `deadline` until every separator it ever
/// loaded has been freed: by a meeting lent it, a recording's pass, a live
/// stream, a load under way, or a model [`forget`] let go of while in use,
/// whoever held it last. True when all were freed; false when one was still
/// held at the deadline, which is then left to its holder.
///
/// The models hold the GPU's resources (ggml's Metal device on a Mac), and a
/// model still cached when the process exits is freed by C++'s static
/// destructors after the device it belongs to, which aborts. Quit lets the
/// speech engine go before exit for the same reason.
///
/// From the first call on, nothing loads and nothing is cached again: every
/// later ask, live or for a file, gets no separator, and [`preload`] and
/// [`warm`] load nothing. Failing the ask is simpler than loading without
/// caching, and a load at quit would take the GPU's resources again.
pub fn release_all_for_quit(deadline: Instant) -> bool {
    release_on(deadline, &Scope::All)
}

/// How often [`release_on`] looks again at a model still held: a model is
/// freed by whichever thread lets go of it last, which signals nothing.
const RELEASE_POLL: Duration = Duration::from_millis(10);

/// Which models a release closes the cache to: all of them at quit, or only
/// a test's own, because every test shares the process's cache.
enum Scope {
    All,
    #[cfg(test)]
    Only(Vec<PathBuf>),
}

impl Scope {
    // Only a test's scope reads the model.
    #[cfg_attr(not(test), allow(unused_variables))]
    fn covers(&self, model: &Path) -> bool {
        match self {
            Scope::All => true,
            #[cfg(test)]
            Scope::Only(models) => models.iter().any(|m| m == model),
        }
    }
}

/// The models closed to loading by a release ([`released`]).
#[derive(Default)]
struct Released {
    all: bool,
    #[cfg(test)]
    models: Vec<PathBuf>,
}

/// What [`release_on`] has closed. Read and written under the map's lock
/// ([`models_lock`], always taken first), so no load can start between a
/// release closing a model and letting go of its slot.
fn released() -> std::sync::MutexGuard<'static, Released> {
    static RELEASED: OnceLock<Mutex<Released>> = OnceLock::new();
    RELEASED
        .get_or_init(Mutex::default)
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Whether a release has closed the model file at `model` to loading.
/// Called with the map's lock held.
#[cfg_attr(not(test), allow(unused_variables))]
fn is_released(model: &Path) -> bool {
    let released = released();
    #[cfg(test)]
    if released.models.iter().any(|m| m == model) {
        return true;
    }
    released.all
}

/// [`is_released`], taking the map's lock for it.
fn is_released_now(model: &Path) -> bool {
    let _models = models_lock();
    is_released(model)
}

/// A loaded separator, so a release can tell when it has been freed: set
/// once its [`Watching`] has dropped the separator, after its own `Drop`, so
/// after the model's worker is joined. Every stream keeps the separator
/// ([`Keeps`]), so that is after the last stream too. With the model's count
/// of live streams as well, which costs nothing and covers a stream opened
/// outside [`Tracked`].
struct Watched {
    model: PathBuf,
    freed: Arc<std::sync::atomic::AtomicBool>,
    live_streams: Arc<AtomicUsize>,
}

impl Watched {
    fn gone(&self) -> bool {
        self.freed.load(Ordering::SeqCst) && self.live_streams.load(Ordering::SeqCst) == 0
    }
}

/// Every separator this process loaded and has not yet freed, wherever it
/// is held: not only the cache, which [`forget`] and [`warm`] let go of
/// while a meeting or a pass still holds the model.
fn watched() -> std::sync::MutexGuard<'static, Vec<Watched>> {
    static WATCHED: OnceLock<Mutex<Vec<Watched>>> = OnceLock::new();
    WATCHED
        .get_or_init(Mutex::default)
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// `separator`, just loaded from `model`, wrapped so [`watched`] learns when
/// it is freed. Called while the load is counted on `slot`, so a release
/// that waits out loads sees it.
fn track(
    separator: Arc<dyn SpeakerSeparator>,
    model: &Path,
    slot: &SlotState,
) -> Arc<dyn SpeakerSeparator> {
    let freed = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let mut watched = watched();
    watched.retain(|w| !w.gone());
    watched.push(Watched {
        model: model.to_path_buf(),
        freed: Arc::clone(&freed),
        live_streams: Arc::clone(&slot.live_streams),
    });
    Arc::new(Tracked(Arc::new(Watching {
        separator,
        _freed: Freed(freed),
    })))
}

/// A loaded separator, lent to meetings and passes. Every stream it opens
/// keeps the separator too ([`Keeps`]), so the separator is dropped only
/// after its last stream: a model whose worker frees it only once no stream
/// is open is then freed inside the separator's own drop, before the flag
/// is set.
struct Tracked(Arc<Watching>);

/// A loaded separator and its [`Watched`] flag. Fields drop in order, so the
/// separator is freed before the flag is set: keep `separator` first.
struct Watching {
    separator: Arc<dyn SpeakerSeparator>,
    _freed: Freed,
}

/// A stream opened on a [`Tracked`] separator, keeping it. Fields drop in
/// order, so the stream ends before the separator is let go of: keep
/// `stream` first.
struct Keeps {
    stream: Box<dyn SeparatorStream>,
    _separator: Arc<Watching>,
}

impl SeparatorStream for Keeps {
    fn feed(&mut self, samples: &[f32]) -> macalla_core::Result<Separation> {
        self.stream.feed(samples)
    }

    fn finish(self: Box<Self>) -> macalla_core::Result<Separation> {
        let Keeps { stream, _separator } = *self;
        stream.finish()
    }
}

struct Freed(Arc<std::sync::atomic::AtomicBool>);

impl Drop for Freed {
    fn drop(&mut self) {
        self.0.store(true, Ordering::SeqCst);
    }
}

impl SpeakerSeparator for Tracked {
    fn id(&self) -> &'static str {
        self.0.separator.id()
    }

    fn max_speakers(&self) -> u8 {
        self.0.separator.max_speakers()
    }

    fn stream(&self) -> macalla_core::Result<Box<dyn SeparatorStream>> {
        let stream = self.0.separator.stream()?;
        Ok(Box::new(Keeps {
            stream,
            _separator: Arc::clone(&self.0),
        }))
    }

    fn separate(&self, samples: &[f32]) -> macalla_core::Result<Separation> {
        self.0.separator.separate(samples)
    }
}

/// [`release_all_for_quit`], on the models `scope` covers.
fn release_on(deadline: Instant, scope: &Scope) -> bool {
    {
        let _models = models_lock();
        let mut released = released();
        match scope {
            Scope::All => released.all = true,
            #[cfg(test)]
            Scope::Only(models) => released.models.extend(models.iter().cloned()),
        }
    }
    loop {
        // Dropped after the map's lock: freeing a model can take a while
        // (the separator joins its worker thread), and no ask should wait.
        let mut let_go = Vec::new();
        let loading = {
            let mut models = models_lock();
            // A slot with a load under way stays until the load ends, so
            // its separator is in [`watched`] before the wait below can
            // miss it. Every other slot goes: whoever still holds its model
            // holds it outside the cache, and is waited on below.
            models.retain(|model, slot| {
                if !scope.covers(model) || slot.loading.load(Ordering::SeqCst) > 0 {
                    return true;
                }
                let_go.extend(
                    slot.loaded
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .take(),
                );
                false
            });
            models.keys().any(|model| scope.covers(model))
        };
        drop(let_go);
        let held = {
            let mut watched = watched();
            watched.retain(|w| !w.gone());
            watched.iter().any(|w| scope.covers(&w.model))
        };
        if !loading && !held {
            return true;
        }
        let now = Instant::now();
        if now >= deadline {
            return false;
        }
        std::thread::sleep(RELEASE_POLL.min(deadline - now));
    }
}

/// Load and check the separator on the installed model at `model` now, into
/// the cache every session asks, so the first meeting does not wait for it:
/// for when a download lands. `None` when it would not load.
pub fn preload(model: &Path) -> Option<LiveSeparation> {
    shared(model, &installed_loader(), wall_clock, false).0.live
}

/// Pay the separator's first use on the installed model at `model` now, as
/// after an app update, and keep only the verdict.
pub fn warm(model: &Path) -> WarmUp {
    warm_on(model, &installed_loader(), wall_clock)
}

/// [`warm`], loading with `load` and timed by `clock`.
fn warm_on(model: &Path, load: &LoadSeparator, clock: Clock) -> WarmUp {
    let verdict = shared(model, load, clock, false).0.live;
    let let_go = unload_unless_in_use(model);
    WarmUp { verdict, let_go }
}

/// What a [`warm`] up measured, and whether it let go of the model after.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WarmUp {
    /// `None` when the separator would not load.
    pub verdict: Option<LiveSeparation>,
    /// False when the model was in use, so stayed loaded.
    pub let_go: bool,
}

/// Let go of the separator loaded from `model`, keeping its verdict only if
/// it fits, so the next ask loads the file again and does not time it
/// again. A slow verdict is not kept: launch work may have slowed the
/// check, so the next ask measures again. Nothing is let go of while the
/// model is [`in_use`], and then this returns false; a meeting lent the
/// separator keeps its own hold either way. A slow verdict on a model in
/// use then stays cached, with the weights, for the rest of the process. Unlike [`forget`], this says nothing
/// about the file, which is still the one checked: a file replaced from
/// outside this process, which calls no [`forget`], inherits the verdict.
fn unload_unless_in_use(model: &Path) -> bool {
    let mut models = models_lock();
    let Some(slot) = models.get(model) else {
        return true;
    };
    if slot.in_use() {
        return false;
    }
    // No load holds this lock now: a load is counted in use under the map's
    // lock, held here.
    let mut cached = slot
        .loaded
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    match cached.as_ref().and_then(|loaded| loaded.live) {
        Some(live) if live.is_live() => {
            *cached = Some(Arc::new(Loaded {
                live: Some(live),
                ..Loaded::nothing()
            }));
        }
        _ => {
            drop(cached);
            models.remove(model);
        }
    }
    true
}

/// The separator on `path`, loaded and checked by the first caller in this
/// process, and shared with every later one. A loader that panics leaves the
/// slot empty and its lock usable, so the next ask tries again. After
/// [`release_all_for_quit`], nothing: no load, no slot.
///
/// With `for_pass`, also the hold of a recording's pass on the model, taken
/// before the load's own is let go of, so the model is never seen idle in
/// between and let go of under the pass ([`release_all_for_quit`]).
fn shared(
    path: &Path,
    load: &LoadSeparator,
    clock: Clock,
    for_pass: bool,
) -> (Arc<Loaded>, Option<Hold>) {
    let Some((slot, loading)) = start_loading(path) else {
        return (Arc::new(Loaded::nothing()), None);
    };
    let loaded = shared_in(&slot, path, load, clock);
    let pass = for_pass.then(|| pass_hold(&loaded)).flatten();
    #[cfg(test)]
    tests::handing_over(&slot);
    drop(loading);
    (loaded, pass)
}

/// The slot of the model at `path`, counted as loading, or `None` once a
/// release has closed it. The hold is taken under the map's lock, so a
/// removal that checks the model is not in use cannot slip in before it.
fn start_loading(path: &Path) -> Option<(Slot, Hold)> {
    let mut models = models_lock();
    if is_released(path) {
        return None;
    }
    let slot = Arc::clone(models.entry(path.to_path_buf()).or_default());
    let loading = Hold::take(&slot.loading);
    Some((slot, loading))
}

/// A recording's pass's hold on `loaded`'s model; `None` with no separator.
fn pass_hold(loaded: &Loaded) -> Option<Hold> {
    loaded.separator.as_ref()?;
    loaded.passes.as_ref().map(Hold::take)
}

/// [`shared`]'s load and check, on `slot`, counted as loading.
fn shared_in(slot: &SlotState, path: &Path, load: &LoadSeparator, clock: Clock) -> Arc<Loaded> {
    let mut cached = slot
        .loaded
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    // A verdict kept without its separator ([`unload_unless_in_use`]) is
    // trusted: the weights load again, the check does not run again.
    let kept = match cached.as_ref() {
        Some(loaded) if loaded.separator.is_some() => return Arc::clone(loaded),
        Some(loaded) => loaded.live,
        None => None,
    };
    let Some(separator) = load(path) else {
        // A verdict kept for a model that no longer loads says nothing now.
        *cached = None;
        return Arc::new(Loaded::nothing());
    };
    let separator = track(separator, path, slot);
    let live = kept.unwrap_or_else(|| check_on(separator.as_ref(), clock));
    let loaded = Arc::new(Loaded {
        separator: Some(separator),
        live: Some(live),
        model: Some(path.to_path_buf()),
        live_streams: Some(Arc::clone(&slot.live_streams)),
        passes: Some(Arc::clone(&slot.passes)),
    });
    if live != LiveSeparation::CheckFailed {
        *cached = Some(Arc::clone(&loaded));
    }
    loaded
}

/// The separator on `path` for a recorded file, after its check failed:
/// the process's cached one if there is one, else loaded now, without the
/// check and without caching it, so nothing stays resident once the file's
/// pass ends and the next session still checks it again. Counted in use
/// while it loads, and its passes counted on the model's slot, as with
/// [`shared`], the pass's hold included. After [`release_all_for_quit`],
/// nothing.
fn unchecked(path: &Path, load: &LoadSeparator) -> (Arc<Loaded>, Option<Hold>) {
    let Some((slot, loading)) = start_loading(path) else {
        return (Arc::new(Loaded::nothing()), None);
    };
    let loaded = unchecked_in(&slot, path, load);
    let pass = pass_hold(&loaded);
    #[cfg(test)]
    tests::handing_over(&slot);
    drop(loading);
    (loaded, pass)
}

/// [`unchecked`]'s load, on `slot`, counted as loading.
fn unchecked_in(slot: &SlotState, path: &Path, load: &LoadSeparator) -> Arc<Loaded> {
    let cached = slot
        .loaded
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(loaded) = cached.as_ref().filter(|loaded| loaded.separator.is_some()) {
        return Arc::clone(loaded);
    }
    // Nothing is cached from this load, so no other ask waits on it; the
    // loading hold still marks the model in use until it is done.
    drop(cached);
    let Some(separator) = load(path) else {
        return Arc::new(Loaded::check_failed());
    };
    let separator = track(separator, path, slot);
    Arc::new(Loaded {
        separator: Some(separator),
        model: Some(path.to_path_buf()),
        live_streams: Some(Arc::clone(&slot.live_streams)),
        passes: Some(Arc::clone(&slot.passes)),
        ..Loaded::check_failed()
    })
}

/// The installed model's loader, for [`Separators::installed`] and
/// [`preload`].
fn installed_loader() -> LoadSeparator {
    Arc::new(|path| match macalla_engines::models::open_separator(path) {
        Ok(separator) => Some(Arc::from(separator)),
        Err(error) => {
            tracing::warn!(%error, "the speaker separator could not load; meetings go without voices");
            None
        }
    })
}

/// A session's separator, resolved through the process's [`loaded_models`]
/// on every ask, so a model installed, removed or replaced while the session
/// is open is seen at the next meeting. Asking again is a file lookup and a
/// map read once the model is cached.
pub(crate) struct Separators {
    find: FindModel,
    load: LoadSeparator,
    clock: Clock,
    /// The model a check could not run on, and its [`forgets`] count then,
    /// kept for this session only, so its live meetings do not load it again
    /// each time and its files never rerun the check; the next session, or
    /// the next ask after a [`forget`], retries. No separator is kept: it
    /// would hold the file. So each file asked for after the failure loads
    /// the weights once more ([`unchecked`]), unless the process has them
    /// cached.
    failed: Mutex<Option<(PathBuf, u64)>>,
}

struct Loaded {
    separator: Option<Arc<dyn SpeakerSeparator>>,
    /// `None` when there is no separator.
    live: Option<LiveSeparation>,
    /// Its model file; `None` with no separator.
    model: Option<PathBuf>,
    /// Its model file's count of open live streams; `None` with no separator.
    live_streams: Option<Arc<AtomicUsize>>,
    /// Its model file's count of recordings being separated.
    passes: Option<Arc<AtomicUsize>>,
}

impl Loaded {
    fn nothing() -> Self {
        Self {
            separator: None,
            live: None,
            model: None,
            live_streams: None,
            passes: None,
        }
    }

    /// What a session remembers of a check that could not run: the verdict,
    /// and no separator.
    fn check_failed() -> Self {
        Self {
            live: Some(LiveSeparation::CheckFailed),
            ..Self::nothing()
        }
    }
}

/// A separator lent to a recording's offline pass, holding its model file
/// ([`in_use`]) until it is dropped, as the pass's thread does when the pass
/// ends, however it ends.
pub struct FileSeparator {
    separator: Arc<dyn SpeakerSeparator>,
    _hold: Option<Hold>,
}

impl FileSeparator {
    pub(crate) fn unheld(separator: Arc<dyn SpeakerSeparator>) -> Self {
        Self {
            separator,
            _hold: None,
        }
    }

    /// The separator itself.
    pub fn separator(&self) -> &Arc<dyn SpeakerSeparator> {
        &self.separator
    }
}

/// A separator lent to a live meeting. Every stream it opens holds its model
/// file ([`live_streams_open`]) until the stream is finished or dropped.
#[derive(Clone)]
pub struct LiveSeparator {
    separator: Arc<dyn SpeakerSeparator>,
    /// The model file and its count of open streams; `None` for a
    /// separator put in by hand, which no model file counts.
    holds: Option<(PathBuf, Arc<AtomicUsize>)>,
}

impl LiveSeparator {
    pub(crate) fn unheld(separator: Arc<dyn SpeakerSeparator>) -> Self {
        Self {
            separator,
            holds: None,
        }
    }

    /// The separator itself.
    pub fn separator(&self) -> &Arc<dyn SpeakerSeparator> {
        &self.separator
    }

    /// A stream for the call, holding the model file while it is open. None
    /// once [`release_all_for_quit`] has closed the model: the release may
    /// already have let go of it.
    pub fn stream(&self) -> macalla_core::Result<Box<dyn SeparatorStream>> {
        let Some((model, count)) = &self.holds else {
            return self.separator.stream();
        };
        // Held before the check, which reads under the map's lock as a
        // release does: a release that has not yet let go of the model
        // waits for this hold, and one that has is seen here.
        let hold = Hold::take(count);
        if is_released_now(model) {
            return Err(macalla_core::Error::Model(
                "the speaker separator was let go of for quit".into(),
            ));
        }
        let stream = self.separator.stream()?;
        Ok(Box::new(Held {
            stream,
            _hold: hold,
        }))
    }
}

/// One open live stream counted against its model file; released on drop,
/// so a panic or an early return releases it too.
struct Hold(Arc<AtomicUsize>);

impl Hold {
    fn take(count: &Arc<AtomicUsize>) -> Self {
        count.fetch_add(1, Ordering::SeqCst);
        Self(Arc::clone(count))
    }
}

impl Drop for Hold {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

/// A live stream with its [`Hold`].
struct Held {
    stream: Box<dyn SeparatorStream>,
    _hold: Hold,
}

impl SeparatorStream for Held {
    fn feed(&mut self, samples: &[f32]) -> macalla_core::Result<Separation> {
        self.stream.feed(samples)
    }

    fn finish(self: Box<Self>) -> macalla_core::Result<Separation> {
        let Held { stream, _hold } = *self;
        stream.finish()
    }
}

impl Separators {
    pub(crate) fn new(find: FindModel, load: LoadSeparator, clock: Clock) -> Self {
        Self {
            find,
            load,
            clock,
            failed: Mutex::new(None),
        }
    }

    /// No separator: every meeting is heard as before separation existed. A
    /// session over an engine the caller chose starts with this, so a test
    /// never loads a model it happens to find installed.
    pub(crate) fn none() -> Self {
        Self::new(Arc::new(|| None), Arc::new(|_| None), wall_clock)
    }

    /// The installed separation model, when there is one and it loads.
    pub(crate) fn installed() -> Self {
        Self::new(
            Arc::new(macalla_engines::models::separator_model),
            installed_loader(),
            wall_clock,
        )
    }

    /// A test's separator from `load`, under a model path named for `key`,
    /// checked on a clock that reads no time at all, so it always fits unless
    /// its stream fails. The process's cache is shared by every test, so each
    /// test gives its own key.
    #[cfg(test)]
    pub(crate) fn keyed(
        key: &str,
        load: impl Fn() -> Option<Arc<dyn SpeakerSeparator>> + Send + Sync + 'static,
    ) -> Self {
        Self::keyed_on(key, load, |run| {
            run();
            Duration::ZERO
        })
    }

    /// [`Separators::keyed`], timed by the wall clock: for a slow fake, which
    /// a busy machine only makes slower.
    #[cfg(test)]
    pub(crate) fn keyed_timed(
        key: &str,
        load: impl Fn() -> Option<Arc<dyn SpeakerSeparator>> + Send + Sync + 'static,
    ) -> Self {
        Self::keyed_on(key, load, wall_clock)
    }

    #[cfg(test)]
    fn keyed_on(
        key: &str,
        load: impl Fn() -> Option<Arc<dyn SpeakerSeparator>> + Send + Sync + 'static,
        clock: Clock,
    ) -> Self {
        let path = Self::test_model(key);
        Self::new(
            Arc::new(move || Some(path.clone())),
            Arc::new(move |_| load()),
            clock,
        )
    }

    /// The model path [`Separators::keyed`] uses for `key`.
    #[cfg(test)]
    pub(crate) fn test_model(key: &str) -> PathBuf {
        PathBuf::from(format!("test-separator/{key}.gguf"))
    }

    /// The separator for a live meeting, or for a recorded file when
    /// `for_file`. After this session's check failed on the model, a live
    /// meeting gets the remembered verdict and nothing loads; a file gets
    /// the separator, loaded without the check.
    /// A file's is handed back with its pass's hold already taken.
    fn get(&self, for_file: bool) -> (Arc<Loaded>, Option<Hold>) {
        let Some(path) = (self.find)() else {
            return (Arc::new(Loaded::nothing()), None);
        };
        let mut failed = self
            .failed
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let forgets = forgets_of(&path);
        if failed.as_ref() == Some(&(path.clone(), forgets)) {
            if for_file {
                // Not held across the file's load, so a live meeting asking
                // now does not wait behind it.
                drop(failed);
                return unchecked(&path, &self.load);
            }
            return (Arc::new(Loaded::check_failed()), None);
        }
        let (loaded, pass) = shared(&path, &self.load, self.clock, for_file);
        if loaded.live == Some(LiveSeparation::CheckFailed) {
            *failed = Some((path, forgets));
        }
        #[cfg(test)]
        tests::after_ask();
        (loaded, pass)
    }

    /// For a recorded file, heard offline: whatever loaded, fast or not,
    /// holding its model file until the pass lets it go.
    /// That includes one whose check failed: a file has no deadline, and a
    /// separator that fails on it costs only the voices.
    pub(crate) fn for_file(&self) -> Option<FileSeparator> {
        let (loaded, pass) = self.get(true);
        let separator = loaded.separator.clone()?;
        Some(FileSeparator {
            separator,
            _hold: pass,
        })
    }

    /// For a live meeting: only one the check said keeps up. Otherwise why
    /// not ([`LiveLabelsOff`]), or `None` when there is no separator to
    /// turn down: none installed, or one that would not load.
    pub(crate) fn for_live(&self) -> Result<LiveSeparator, Option<LiveLabelsOff>> {
        let (loaded, _) = self.get(false);
        if let Some(why) = loaded.live.as_ref().and_then(LiveSeparation::labels_off) {
            return Err(Some(why));
        }
        let separator = loaded
            .live
            .filter(LiveSeparation::is_live)
            .and(loaded.separator.clone())
            .ok_or(None)?;
        Ok(LiveSeparator {
            separator,
            holds: loaded.model.clone().zip(loaded.live_streams.clone()),
        })
    }

    /// The check's verdict, without loading anything: `None` until a meeting
    /// or a [`warm`] up has asked, while the model is being loaded and
    /// checked, and when there is no separator.
    pub(crate) fn verdict(&self) -> Option<LiveSeparation> {
        let path = (self.find)()?;
        let slot = models_lock().get(&path).cloned();
        let cached = slot.and_then(|slot| {
            slot.loaded
                .try_lock()
                .ok()
                .and_then(|loaded| loaded.as_ref().and_then(|loaded| loaded.live))
        });
        cached.or_else(|| {
            let failed = self
                .failed
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let forgets = forgets_of(&path);
            (failed.as_ref() == Some(&(path, forgets))).then_some(LiveSeparation::CheckFailed)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::separation_fake::FakeSeparator;
    use crate::Session;
    use macalla_core::dictionary::Dictionary;
    use macalla_core::speakers::{Separation, SeparatorStream};
    use macalla_core::stt::{EngineCaps, SttContext, SttEngine, SttStream, Transcript};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    fn quick() -> FakeSeparator {
        FakeSeparator::new(|fed_ms, _| Separation {
            turns: Vec::new(),
            processed_ms: fed_ms,
        })
    }

    /// Each one-second feed takes 0.7 s: an RTF of about 0.7.
    fn slow() -> FakeSeparator {
        quick().slow(Duration::from_millis(700))
    }

    struct Failing;

    impl SpeakerSeparator for Failing {
        fn id(&self) -> &'static str {
            "failing"
        }
        fn max_speakers(&self) -> u8 {
            2
        }
        fn stream(&self) -> macalla_core::Result<Box<dyn SeparatorStream>> {
            Err(macalla_core::Error::Unsupported {
                engine: "failing",
                what: "a stream",
            })
        }
    }

    #[test]
    fn at_or_below_the_cutoff_fits_and_above_it_is_too_slow() {
        // As calibrated on the check's clip: an Apple M1, then the Ryzen.
        assert_eq!(verdict(0.028), LiveSeparation::Fits { rtf: 0.028 });
        assert_eq!(
            verdict(LIVE_SEPARATION_MAX_RTF),
            LiveSeparation::Fits {
                rtf: LIVE_SEPARATION_MAX_RTF
            }
        );
        assert_eq!(verdict(0.061), LiveSeparation::TooSlow { rtf: 0.061 });
        assert_eq!(verdict(0.125), LiveSeparation::TooSlow { rtf: 0.125 });
        assert!(verdict(0.026).is_live());
        assert!(!verdict(0.5).is_live(), "the old cutoff is far too loose");
        assert!(!LiveSeparation::CheckFailed.is_live());
    }

    #[test]
    fn the_clip_is_a_few_seconds_of_sound_and_the_same_every_time() {
        let clip = clip();
        assert_eq!(clip.len(), CHECK_SECONDS * SAMPLE_RATE as usize);
        assert_eq!(clip, super::clip());
        let peak = clip.iter().fold(0.0f32, |m, s| m.max(s.abs()));
        assert!(peak > 0.1 && peak <= 1.0, "peak {peak}");
    }

    #[test]
    fn a_fast_separator_fits_and_is_fed_the_clip_a_second_at_a_time() {
        let fake = quick();
        let (feeds, finishes) = (Arc::clone(&fake.feeds), Arc::clone(&fake.finishes));
        // Read on a clock that says no time passed, so a busy machine cannot
        // turn this into a timing test.
        let verdict = check_on(&fake, |run| {
            run();
            Duration::ZERO
        });
        assert_eq!(verdict, LiveSeparation::Fits { rtf: 0.0 });
        assert_eq!(
            feeds.load(Ordering::SeqCst),
            CHECK_SECONDS + 2,
            "two untimed seconds that report, then the clip"
        );
        assert_eq!(fake.streams.load(Ordering::SeqCst), 1, "on one stream");
        assert_eq!(finishes.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn a_slow_separator_is_too_slow_and_carries_what_it_measured() {
        let verdict = check(&slow());
        let LiveSeparation::TooSlow { rtf } = verdict else {
            panic!("{verdict:?}");
        };
        assert!((0.6..1.5).contains(&rtf), "{rtf}");
    }

    #[test]
    fn the_rtf_is_the_check_s_time_over_its_three_seconds() {
        let at = |took: f32| -> LiveSeparation {
            // A fn pointer cannot capture, so the reading goes through a
            // thread-local.
            thread_local!(static TOOK: std::cell::Cell<f32> = const { std::cell::Cell::new(0.0) });
            TOOK.with(|t| t.set(took));
            check_on(&quick(), |run| {
                run();
                Duration::from_secs_f32(TOOK.with(std::cell::Cell::get))
            })
        };
        assert!(at(0.17).is_live(), "under 0.06 fits");
        let LiveSeparation::TooSlow { rtf } = at(0.375) else {
            panic!("0.125 is too slow");
        };
        assert!((rtf - 0.125).abs() < 1e-6, "{rtf}");
    }

    thread_local!(static PACED_CLOCK: std::cell::Cell<Duration> = const {
        std::cell::Cell::new(Duration::ZERO)
    });

    /// A clock that reads only the time a [`Paced`] separator says it took
    /// on this thread, so no sleeping and no busy machine is involved.
    fn paced_clock(run: &mut dyn FnMut()) -> Duration {
        let before = PACED_CLOCK.with(std::cell::Cell::get);
        run();
        PACED_CLOCK.with(std::cell::Cell::get) - before
    }

    /// How much audio a [`Paced`] stream buffers before its model first
    /// runs: like the real stream, whose preset needs nine 80 ms frames and
    /// four of right context, 1.04 s, before any GPU work. The real figure
    /// comes from the stream's preset, not from a constant in this crate.
    const PACED_CHUNK_MS: u64 = 1_040;

    /// A separator that reports nothing processed, and costs nothing, until
    /// [`PACED_CHUNK_MS`] is buffered on a stream. The feed that gets it
    /// there first, on any of its streams, takes `first`; every later
    /// processing feed takes `later`, on [`paced_clock`]. That is a model
    /// paying a one-time shader compile the first time it runs.
    struct Paced {
        first: Duration,
        second: Duration,
        later: Duration,
        feeds: Arc<AtomicUsize>,
        processing: Arc<AtomicUsize>,
    }

    impl Paced {
        fn new(first: Duration, later: Duration) -> Self {
            Self::compiling(first, later, later)
        }

        /// [`Paced::new`], whose second processing feed, on any of its
        /// streams, takes `second`: like the real model, whose first chunk
        /// runs a smaller set of kernels than every later one, so the
        /// second chunk compiles the rest.
        fn compiling(first: Duration, second: Duration, later: Duration) -> Self {
            Self {
                first,
                second,
                later,
                feeds: Arc::new(AtomicUsize::new(0)),
                processing: Arc::new(AtomicUsize::new(0)),
            }
        }
    }

    struct PacedStream {
        first: Duration,
        second: Duration,
        later: Duration,
        feeds: Arc<AtomicUsize>,
        processing: Arc<AtomicUsize>,
        buffered_ms: u64,
    }

    impl SpeakerSeparator for Paced {
        fn id(&self) -> &'static str {
            "paced"
        }
        fn max_speakers(&self) -> u8 {
            2
        }
        fn stream(&self) -> macalla_core::Result<Box<dyn SeparatorStream>> {
            Ok(Box::new(PacedStream {
                first: self.first,
                second: self.second,
                later: self.later,
                feeds: Arc::clone(&self.feeds),
                processing: Arc::clone(&self.processing),
                buffered_ms: 0,
            }))
        }
    }

    impl SeparatorStream for PacedStream {
        fn feed(&mut self, samples: &[f32]) -> macalla_core::Result<Separation> {
            self.feeds.fetch_add(1, Ordering::SeqCst);
            self.buffered_ms += samples.len() as u64 * 1_000 / u64::from(SAMPLE_RATE);
            if self.buffered_ms < PACED_CHUNK_MS {
                return Ok(Separation::default());
            }
            let took = match self.processing.fetch_add(1, Ordering::SeqCst) {
                0 => self.first,
                1 => self.second,
                _ => self.later,
            };
            PACED_CLOCK.with(|clock| clock.set(clock.get() + took));
            Ok(Separation {
                turns: Vec::new(),
                processed_ms: self.buffered_ms,
            })
        }
        fn finish(self: Box<Self>) -> macalla_core::Result<Separation> {
            Ok(Separation::default())
        }
    }

    #[test]
    fn the_speed_check_does_not_time_the_first_feed() {
        // An eight-second first feed, as a shader compile after an update
        // costs, then 10 ms a second: fast enough once warm.
        // An eight-second compile on the first chunk, two more seconds on the
        // second, which runs kernels the first does not.
        let compiling = Paced::compiling(
            Duration::from_secs(8),
            Duration::from_secs(2),
            Duration::from_millis(10),
        );
        let verdict = check_on(&compiling, paced_clock);
        let LiveSeparation::Fits { rtf } = verdict else {
            panic!("the first feed was timed: {verdict:?}");
        };
        assert!((rtf - 0.01).abs() < 1e-4, "{rtf}");
        assert_eq!(
            compiling.feeds.load(Ordering::SeqCst),
            3 + CHECK_SECONDS,
            "untimed until the model ran twice, then the clip"
        );

        // Slow on every feed is still too slow.
        let slow = Paced::new(Duration::from_millis(700), Duration::from_millis(700));
        let verdict = check_on(&slow, paced_clock);
        let LiveSeparation::TooSlow { rtf } = verdict else {
            panic!("{verdict:?}");
        };
        assert!((rtf - 0.7).abs() < 1e-4, "{rtf}");
    }

    #[test]
    fn a_separator_that_cannot_stream_fails_the_check() {
        assert_eq!(check(&Failing), LiveSeparation::CheckFailed);
    }

    struct Silent;

    impl SttEngine for Silent {
        fn id(&self) -> &'static str {
            "silent"
        }
        fn caps(&self) -> EngineCaps {
            EngineCaps::batch()
        }
        fn stream(&self, _ctx: &SttContext) -> macalla_core::Result<Box<dyn SttStream>> {
            Err(macalla_core::Error::Unsupported {
                engine: "silent",
                what: "a stream",
            })
        }
        fn transcribe(
            &self,
            _audio: &macalla_core::audio::AudioSegment,
            _ctx: &SttContext,
        ) -> macalla_core::Result<Transcript> {
            Err(macalla_core::Error::Unsupported {
                engine: "silent",
                what: "transcription",
            })
        }
    }

    /// A session whose separator comes from `make` under the model path
    /// `key`, counting the loads.
    fn session_loading(
        key: &str,
        make: impl Fn() -> Option<Arc<dyn SpeakerSeparator>> + Send + Sync + 'static,
    ) -> (Session, Arc<AtomicUsize>) {
        session_loading_on(key, make, false)
    }

    /// [`session_loading`], its check timed by the wall clock when `timed`.
    fn session_loading_on(
        key: &str,
        make: impl Fn() -> Option<Arc<dyn SpeakerSeparator>> + Send + Sync + 'static,
        timed: bool,
    ) -> (Session, Arc<AtomicUsize>) {
        let loads = Arc::new(AtomicUsize::new(0));
        let counted = Arc::clone(&loads);
        let mut session = Session::with_engine(
            Box::new(Silent),
            Dictionary::from_json("{}").unwrap(),
            "none",
            crate::Config::default(),
        );
        let counting = move || {
            counted.fetch_add(1, Ordering::SeqCst);
            make()
        };
        session.separators = Arc::new(if timed {
            Separators::keyed_timed(key, counting)
        } else {
            Separators::keyed(key, counting)
        });
        (session, loads)
    }

    #[test]
    fn the_separator_loads_once_when_a_meeting_first_asks_and_is_shared() {
        let (session, loads) = session_loading("shared-by-a-session", || Some(Arc::new(quick())));
        let first = session.meeting_tools().unwrap();
        let second = session.meeting_tools().unwrap();
        assert_eq!(loads.load(Ordering::SeqCst), 0, "lending loads nothing");
        assert_eq!(session.live_separation(), None, "not checked yet");

        let live = first.live_separator().expect("a fast one is live");
        let file = second.file_separator().expect("and for files");
        assert!(
            Arc::ptr_eq(live.separator(), file.separator()),
            "one instance, shared"
        );
        assert!(second.live_separator().is_ok());
        assert!(session.meeting_tools().unwrap().file_separator().is_some());
        assert_eq!(loads.load(Ordering::SeqCst), 1);
        assert!(matches!(
            session.live_separation(),
            Some(LiveSeparation::Fits { .. })
        ));
    }

    #[test]
    fn a_slow_separator_is_kept_from_live_meetings_but_not_from_files() {
        let (session, loads) = session_loading_on("slow-for-live", || Some(Arc::new(slow())), true);
        let tools = session.meeting_tools().unwrap();
        assert!(matches!(
            tools.live_separator(),
            Err(Some(LiveLabelsOff::TooSlow { .. }))
        ));
        assert!(tools.file_separator().is_some());
        assert!(matches!(
            tools.live_separator(),
            Err(Some(LiveLabelsOff::TooSlow { .. }))
        ));
        assert_eq!(loads.load(Ordering::SeqCst), 1, "checked once");
        assert!(matches!(
            session.live_separation(),
            Some(LiveSeparation::TooSlow { .. })
        ));
    }

    #[test]
    fn a_separator_kept_from_live_meetings_says_why() {
        let (slow, _) = session_loading_on("why-too-slow", || Some(Arc::new(slow())), true);
        let Err(Some(LiveLabelsOff::TooSlow { rtf })) =
            slow.meeting_tools().unwrap().live_separator()
        else {
            panic!("turned down as too slow");
        };
        assert_eq!(
            slow.live_separation(),
            Some(LiveSeparation::TooSlow { rtf }),
            "what the check measured"
        );
        let (failed, _) = session_loading("why-check-failed", || Some(Arc::new(Failing)));
        assert!(matches!(
            failed.meeting_tools().unwrap().live_separator(),
            Err(Some(LiveLabelsOff::CheckFailed))
        ));
        let (none, _) = session_loading("why-no-model", || None);
        assert!(matches!(
            none.meeting_tools().unwrap().live_separator(),
            Err(None)
        ));
        assert_eq!(verdict(0.03).labels_off(), None);
        assert_eq!(
            verdict(0.2).labels_off(),
            Some(LiveLabelsOff::TooSlow { rtf: 0.2 })
        );
    }

    #[test]
    fn a_failed_check_keeps_it_from_live_meetings() {
        let (session, _) = session_loading("failed-check", || Some(Arc::new(Failing)));
        let tools = session.meeting_tools().unwrap();
        assert!(matches!(
            tools.live_separator(),
            Err(Some(LiveLabelsOff::CheckFailed))
        ));
        // A file still gets it: nothing waits on an offline pass.
        assert!(tools.file_separator().is_some());
        assert_eq!(session.live_separation(), Some(LiveSeparation::CheckFailed));
    }

    #[test]
    fn a_model_that_will_not_load_is_tried_again_at_each_ask() {
        let (session, loads) = session_loading("no-model", || None);
        let tools = session.meeting_tools().unwrap();
        assert!(matches!(tools.live_separator(), Err(None)));
        assert!(tools.file_separator().is_none());
        assert_eq!(loads.load(Ordering::SeqCst), 2, "nothing remembered");
        assert_eq!(session.live_separation(), None);
    }

    #[test]
    fn a_session_over_a_chosen_engine_loads_no_separator() {
        let session = Session::with_engine(
            Box::new(Silent),
            Dictionary::from_json("{}").unwrap(),
            "none",
            crate::Config::default(),
        );
        let tools = session.meeting_tools().unwrap();
        assert!(matches!(tools.live_separator(), Err(None)));
        assert!(tools.file_separator().is_none());
    }

    #[test]
    fn a_separator_put_in_by_hand_is_given_to_both_paths_unchecked() {
        let (session, loads) = session_loading("put-in-by-hand", || Some(Arc::new(quick())));
        let tools = session
            .meeting_tools()
            .unwrap()
            .with_separator(Arc::new(slow()));
        assert!(tools.live_separator().is_ok());
        assert!(tools.file_separator().is_some());
        assert_eq!(loads.load(Ordering::SeqCst), 0);
    }

    /// A loader under `key` that counts its loads and hands out `fake`.
    fn counting(
        key: &str,
        fake: &Arc<dyn SpeakerSeparator>,
        loads: &Arc<AtomicUsize>,
    ) -> Separators {
        let (fake, loads) = (Arc::clone(fake), Arc::clone(loads));
        Separators::keyed(key, move || {
            loads.fetch_add(1, Ordering::SeqCst);
            Some(Arc::clone(&fake))
        })
    }

    #[test]
    fn two_sessions_on_the_same_model_load_it_once_and_check_it_once() {
        let fake = quick();
        let streams = Arc::clone(&fake.streams);
        let fake: Arc<dyn SpeakerSeparator> = Arc::new(fake);
        let loads = Arc::new(AtomicUsize::new(0));
        let first = counting("same-model", &fake, &loads);
        let reopened = counting("same-model", &fake, &loads);

        let lent_first = first.for_live().unwrap();
        assert_eq!(
            reopened.verdict(),
            first.verdict(),
            "the process's verdict, read without loading"
        );
        let lent_again = reopened.for_live().unwrap();

        assert!(Arc::ptr_eq(lent_first.separator(), lent_again.separator()));
        assert_eq!(loads.load(Ordering::SeqCst), 1);
        assert_eq!(streams.load(Ordering::SeqCst), 1, "checked once");
        assert_eq!(first.verdict(), reopened.verdict());
    }

    #[test]
    fn another_model_file_loads_and_is_checked_on_its_own() {
        let fake = quick();
        let streams = Arc::clone(&fake.streams);
        let fake: Arc<dyn SpeakerSeparator> = Arc::new(fake);
        let loads = Arc::new(AtomicUsize::new(0));

        counting("one-model", &fake, &loads).for_file().unwrap();
        counting("another-model", &fake, &loads).for_file().unwrap();

        assert_eq!(loads.load(Ordering::SeqCst), 2);
        assert_eq!(streams.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn a_load_that_failed_is_tried_again_by_the_next_session() {
        let loads = Arc::new(AtomicUsize::new(0));
        let counted = Arc::clone(&loads);
        let loader = move || -> Option<Arc<dyn SpeakerSeparator>> {
            // The first load fails; the second works.
            (counted.fetch_add(1, Ordering::SeqCst) > 0).then(|| Arc::new(quick()) as _)
        };
        let loader = Arc::new(loader);
        let again = Arc::clone(&loader);

        let session = Separators::keyed("failed-then-loaded", move || loader());
        assert!(session.for_file().is_none());
        assert!(session.for_file().is_some(), "the same session tries again");
        let reopened = Separators::keyed("failed-then-loaded", move || again());
        assert!(reopened.for_file().is_some());
        assert_eq!(loads.load(Ordering::SeqCst), 2, "and then it is cached");
    }

    #[test]
    fn no_model_file_asks_no_loader() {
        let loads = Arc::new(AtomicUsize::new(0));
        let counted = Arc::clone(&loads);
        let none = Separators::new(
            Arc::new(|| None),
            Arc::new(move |_| {
                counted.fetch_add(1, Ordering::SeqCst);
                None
            }),
            wall_clock,
        );
        assert!(matches!(none.for_live(), Err(None)));
        assert!(none.for_file().is_none());
        assert_eq!(loads.load(Ordering::SeqCst), 0);
        assert_eq!(none.verdict(), None);
    }

    /// A fast separator cached under `key`, already loaded and checked.
    fn cached(key: &str) -> Separators {
        let separators = Separators::keyed(key, || Some(Arc::new(quick())));
        assert!(separators.for_file().is_some());
        separators
    }

    #[test]
    fn a_cached_separator_with_no_stream_open_holds_nothing() {
        let separators = cached("hold-idle");
        let model = Separators::test_model("hold-idle");
        let _lent = separators.for_live().unwrap();
        assert_eq!(live_streams_open(&model), 0);
        // A recording's offline pass is not a live stream either.
        separators
            .for_file()
            .unwrap()
            .separator()
            .separate(&[0.0; 1_600])
            .unwrap();
        assert_eq!(live_streams_open(&model), 0);
        assert_eq!(live_streams_open(Path::new("never-loaded.gguf")), 0);
    }

    #[test]
    fn a_live_stream_holds_its_model_until_it_is_dropped() {
        let separators = cached("hold-drop");
        let model = Separators::test_model("hold-drop");
        let live = separators.for_live().unwrap();
        let first = live.stream().unwrap();
        let second = live.stream().unwrap();
        assert_eq!(live_streams_open(&model), 2);
        drop(first);
        assert_eq!(live_streams_open(&model), 1);
        drop(second);
        assert_eq!(live_streams_open(&model), 0);
    }

    #[test]
    fn a_finished_live_stream_lets_its_model_go() {
        let separators = cached("hold-finish");
        let model = Separators::test_model("hold-finish");
        let mut stream = separators.for_live().unwrap().stream().unwrap();
        stream.feed(&[0.0; 1_600]).unwrap();
        assert_eq!(live_streams_open(&model), 1);
        stream.finish().unwrap();
        assert_eq!(live_streams_open(&model), 0);
    }

    #[test]
    fn a_thread_that_panics_holding_a_live_stream_lets_its_model_go() {
        let separators = cached("hold-panic");
        let model = Separators::test_model("hold-panic");
        let stream = separators.for_live().unwrap().stream().unwrap();
        assert_eq!(live_streams_open(&model), 1);
        let died = std::thread::spawn(move || {
            let _stream = stream;
            panic!("a meeting thread dies");
        })
        .join();
        assert!(died.is_err());
        assert_eq!(live_streams_open(&model), 0);
    }

    #[test]
    fn a_stream_that_would_not_open_holds_nothing() {
        let separators = Separators::keyed("hold-failing", || Some(Arc::new(Failing)));
        let model = Separators::test_model("hold-failing");
        // Failing fails its check, so it is never lent live; build the lend
        // by hand to try a stream on it, from the one ask that loads it.
        let (loaded, _) = separators.get(false);
        let lent = LiveSeparator {
            separator: Arc::clone(loaded.separator.as_ref().unwrap()),
            holds: loaded.model.clone().zip(loaded.live_streams.clone()),
        };
        assert!(lent.holds.is_some());
        assert!(lent.stream().is_err());
        assert_eq!(live_streams_open(&model), 0);
    }

    #[test]
    fn a_separator_put_in_by_hand_counts_against_no_model() {
        let lent = LiveSeparator::unheld(Arc::new(quick()));
        let _stream = lent.stream().unwrap();
        assert_eq!(live_streams_open(&Separators::test_model("by-hand")), 0);
    }

    #[test]
    fn a_model_installed_while_the_session_is_open_is_loaded_at_the_next_ask() {
        let installed = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let found = Arc::clone(&installed);
        let path = Separators::test_model("installed-later");
        let separators = Separators::new(
            Arc::new(move || found.load(Ordering::SeqCst).then(|| path.clone())),
            Arc::new(|_| Some(Arc::new(quick()) as Arc<dyn SpeakerSeparator>)),
            |run| {
                run();
                Duration::ZERO
            },
        );
        assert!(
            matches!(separators.for_live(), Err(None)),
            "nothing installed yet"
        );
        installed.store(true, Ordering::SeqCst);
        assert!(separators.for_live().is_ok(), "the download is seen");
    }

    #[test]
    fn a_forgotten_model_is_loaded_and_checked_afresh() {
        let made = Arc::new(Mutex::new(Vec::<Arc<FakeSeparator>>::new()));
        let kept = Arc::clone(&made);
        let separators = Separators::keyed("forget-reinstall", move || {
            let fake = Arc::new(quick());
            kept.lock().unwrap().push(Arc::clone(&fake));
            Some(fake as Arc<dyn SpeakerSeparator>)
        });
        let model = Separators::test_model("forget-reinstall");
        let before = separators.for_live().unwrap();
        assert!(Arc::ptr_eq(
            before.separator(),
            separators.for_live().unwrap().separator()
        ));

        forget(&model);
        let after = separators.for_live().unwrap();

        assert!(!Arc::ptr_eq(before.separator(), after.separator()));
        let made = made.lock().unwrap();
        assert_eq!(made.len(), 2, "loaded again");
        assert_eq!(made[1].streams.load(Ordering::SeqCst), 1, "and checked");
        assert!(separators.verdict().is_some());
        forget(Path::new("never-loaded.gguf"));
    }

    #[test]
    fn a_model_being_loaded_and_checked_is_in_use() {
        let (go, wait) = std::sync::mpsc::channel::<()>();
        let wait = Mutex::new(wait);
        let separators = Arc::new(Separators::keyed("in-use-loading", move || {
            let _ = wait.lock().unwrap().recv();
            Some(Arc::new(quick()))
        }));
        let model = Separators::test_model("in-use-loading");
        let asking = Arc::clone(&separators);
        let asked = std::thread::spawn(move || asking.for_file().is_some());
        let deadline = Instant::now() + Duration::from_secs(5);
        while !in_use(&model) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(in_use(&model), "in use while it loads");
        assert_eq!(live_streams_open(&model), 0);
        go.send(()).unwrap();
        assert!(asked.join().unwrap());
        assert!(!in_use(&model), "cached and idle is not in use");
        let stream = separators.for_live().unwrap().stream().unwrap();
        assert!(in_use(&model), "a live stream is");
        drop(stream);
        assert!(!in_use(&model));
    }

    #[test]
    fn many_threads_asking_at_once_load_the_model_once() {
        let loads = Arc::new(AtomicUsize::new(0));
        let counted = Arc::clone(&loads);
        let load = move || -> Option<Arc<dyn SpeakerSeparator>> {
            counted.fetch_add(1, Ordering::SeqCst);
            std::thread::sleep(Duration::from_millis(50));
            Some(Arc::new(quick()))
        };
        let load = Arc::new(load);
        let start = Arc::new(std::sync::Barrier::new(8));
        let threads: Vec<_> = (0..8)
            .map(|_| {
                let (load, start) = (Arc::clone(&load), Arc::clone(&start));
                std::thread::spawn(move || {
                    let separators = Separators::keyed("many-at-once", move || load());
                    start.wait();
                    separators.for_live().is_ok()
                })
            })
            .collect();
        for thread in threads {
            assert!(thread.join().unwrap());
        }
        assert_eq!(loads.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn a_loader_that_panics_leaves_the_model_to_be_tried_again() {
        let calls = Arc::new(AtomicUsize::new(0));
        let counted = Arc::clone(&calls);
        let load = Arc::new(move || -> Option<Arc<dyn SpeakerSeparator>> {
            if counted.fetch_add(1, Ordering::SeqCst) == 0 {
                panic!("the first load dies");
            }
            Some(Arc::new(quick()))
        });
        let first = Arc::clone(&load);
        let died = std::thread::spawn(move || {
            Separators::keyed("panicking-loader", move || first()).for_file()
        })
        .join();
        assert!(died.is_err());
        let model = Separators::test_model("panicking-loader");
        assert!(!in_use(&model), "the load's hold was let go");

        let again = Separators::keyed("panicking-loader", move || load());
        assert!(
            again.for_file().is_some(),
            "not wedged by the poisoned lock"
        );
        assert_eq!(calls.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn a_failed_check_is_remembered_by_its_session_and_retried_by_the_next() {
        let loads = Arc::new(AtomicUsize::new(0));
        let make = |loads: &Arc<AtomicUsize>| {
            let counted = Arc::clone(loads);
            Separators::keyed("check-failed-retry", move || {
                counted.fetch_add(1, Ordering::SeqCst);
                Some(Arc::new(Failing))
            })
        };
        let session = make(&loads);
        assert!(matches!(
            session.for_live(),
            Err(Some(LiveLabelsOff::CheckFailed))
        ));
        assert_eq!(session.verdict(), Some(LiveSeparation::CheckFailed));
        assert_eq!(loads.load(Ordering::SeqCst), 1, "once for this session");
        assert!(session.for_file().is_some(), "a file loads it, unchecked");
        assert_eq!(session.verdict(), Some(LiveSeparation::CheckFailed));
        assert_eq!(loads.load(Ordering::SeqCst), 2);

        let next = make(&loads);
        assert_eq!(next.verdict(), None, "not cached for the process");
        assert!(matches!(
            next.for_live(),
            Err(Some(LiveLabelsOff::CheckFailed))
        ));
        assert_eq!(loads.load(Ordering::SeqCst), 3, "the next session retries");
    }

    #[test]
    fn a_failed_check_keeps_no_separator_and_is_retried_after_a_forget() {
        let failing: Arc<dyn SpeakerSeparator> = Arc::new(Failing);
        let loads = Arc::new(AtomicUsize::new(0));
        let (made, counted) = (Arc::clone(&failing), Arc::clone(&loads));
        let session = Separators::keyed("check-failed-forget", move || {
            counted.fetch_add(1, Ordering::SeqCst);
            Some(Arc::clone(&made))
        });
        assert!(matches!(
            session.for_live(),
            Err(Some(LiveLabelsOff::CheckFailed))
        ));
        assert_eq!(loads.load(Ordering::SeqCst), 1);
        // Only the test and the loader hold it: the memo does not.
        assert_eq!(Arc::strong_count(&failing), 2);
        let pass = session.for_file().expect("a file still gets it");
        assert_eq!(Arc::strong_count(&failing), 3, "held by the pass");
        drop(pass);
        assert_eq!(Arc::strong_count(&failing), 2, "and let go when it ends");
        assert_eq!(loads.load(Ordering::SeqCst), 2);

        forget(&Separators::test_model("check-failed-forget"));
        assert_eq!(session.verdict(), None, "forgotten");
        assert!(matches!(
            session.for_live(),
            Err(Some(LiveLabelsOff::CheckFailed))
        ));
        assert_eq!(loads.load(Ordering::SeqCst), 3, "loaded again");
        assert_eq!(Arc::strong_count(&failing), 2);
    }

    #[test]
    fn forgetting_another_model_keeps_a_failed_check_remembered() {
        let loads = Arc::new(AtomicUsize::new(0));
        let counted = Arc::clone(&loads);
        let session = Separators::keyed("check-failed-other-forget", move || {
            counted.fetch_add(1, Ordering::SeqCst);
            Some(Arc::new(Failing))
        });
        assert!(matches!(
            session.for_live(),
            Err(Some(LiveLabelsOff::CheckFailed))
        ));
        assert_eq!(loads.load(Ordering::SeqCst), 1);

        forget(&Separators::test_model("check-failed-other-model"));
        assert!(forget_unless_in_use(&Separators::test_model(
            "check-failed-other-model"
        )));
        assert_eq!(session.verdict(), Some(LiveSeparation::CheckFailed));
        assert!(
            matches!(session.for_live(), Err(Some(LiveLabelsOff::CheckFailed))),
            "still remembered"
        );
        assert_eq!(loads.load(Ordering::SeqCst), 1, "and not loaded again");

        assert!(forget_unless_in_use(&Separators::test_model(
            "check-failed-other-forget"
        )));
        assert_eq!(session.verdict(), None, "its own model's forget counts");
        assert!(matches!(
            session.for_live(),
            Err(Some(LiveLabelsOff::CheckFailed))
        ));
        assert_eq!(loads.load(Ordering::SeqCst), 2);
    }

    /// A session on a separator whose check fails, counting the loads.
    fn failing_counted(key: &str) -> (Separators, Arc<AtomicUsize>) {
        let loads = Arc::new(AtomicUsize::new(0));
        let counted = Arc::clone(&loads);
        let session = Separators::keyed(key, move || {
            counted.fetch_add(1, Ordering::SeqCst);
            Some(Arc::new(Failing))
        });
        (session, loads)
    }

    #[test]
    fn a_file_asking_first_gets_the_separator_whose_check_failed() {
        let (session, loads) = failing_counted("check-failed-file-first");
        let pass = session.for_file().expect("a file still gets it");
        assert_eq!(pass.separator().id(), "failing");
        assert_eq!(loads.load(Ordering::SeqCst), 1);
        assert_eq!(session.verdict(), Some(LiveSeparation::CheckFailed));
    }

    #[test]
    fn every_later_file_gets_the_separator_whose_check_failed() {
        let (session, loads) = failing_counted("check-failed-file-later");
        assert!(session.for_file().is_some(), "the first file");
        assert!(session.for_file().is_some(), "the second file");
        assert!(session.for_file().is_some(), "the third file");
        assert!(matches!(
            session.for_live(),
            Err(Some(LiveLabelsOff::CheckFailed))
        ));
        assert_eq!(session.verdict(), Some(LiveSeparation::CheckFailed));
        // The check ran once; each later file loads the weights once more,
        // because a failed check keeps no separator resident.
        assert_eq!(loads.load(Ordering::SeqCst), 3);
    }

    #[test]
    fn a_file_after_a_live_meeting_s_failed_check_gets_the_separator() {
        let (session, loads) = failing_counted("check-failed-live-then-file");
        assert!(matches!(
            session.for_live(),
            Err(Some(LiveLabelsOff::CheckFailed))
        ));
        assert!(session.for_file().is_some(), "a file after the failure");
        assert!(session.for_file().is_some(), "and the next one");
        for _ in 0..2 {
            assert!(matches!(
                session.for_live(),
                Err(Some(LiveLabelsOff::CheckFailed))
            ));
        }
        assert_eq!(session.verdict(), Some(LiveSeparation::CheckFailed));
        assert_eq!(
            loads.load(Ordering::SeqCst),
            3,
            "the check once, then a load per file and none per live ask"
        );
    }

    #[test]
    fn a_file_after_a_failed_check_reuses_the_separator_another_session_cached() {
        let (failed, loads) = failing_counted("check-failed-reuse-cached");
        let model = Separators::test_model("check-failed-reuse-cached");
        assert!(matches!(
            failed.for_live(),
            Err(Some(LiveLabelsOff::CheckFailed))
        ));
        let checked = Separators::keyed("check-failed-reuse-cached", || Some(Arc::new(quick())));
        assert!(checked.for_live().is_ok(), "the other session's check fits");

        let pass = failed.for_file().expect("a file gets the cached one");
        assert!(
            Arc::ptr_eq(pass.separator(), checked.for_live().unwrap().separator()),
            "the one the other session checked"
        );
        assert_eq!(loads.load(Ordering::SeqCst), 1, "nothing loaded again");
        assert!(in_use(&model), "in use during the pass");
        assert!(matches!(
            failed.for_live(),
            Err(Some(LiveLabelsOff::CheckFailed))
        ));
        drop(pass);
        assert!(!in_use(&model));
    }

    #[test]
    fn a_file_pass_after_a_failed_check_holds_its_model_until_it_ends() {
        let (session, _) = failing_counted("check-failed-file-hold");
        let model = Separators::test_model("check-failed-file-hold");
        assert!(session.for_live().is_err());
        let pass = session.for_file().unwrap();
        assert!(in_use(&model), "in use during the pass");
        assert!(!forget_unless_in_use(&model), "held by the pass");
        drop(pass);
        assert!(!in_use(&model), "let go when the pass ends");
        assert!(forget_unless_in_use(&model));
    }

    fn no_time(run: &mut dyn FnMut()) -> Duration {
        run();
        Duration::ZERO
    }

    #[test]
    fn a_meeting_after_warm_up_reuses_the_cached_verdict() {
        let fake = quick();
        let streams = Arc::clone(&fake.streams);
        let fake: Arc<dyn SpeakerSeparator> = Arc::new(fake);
        let loads = Arc::new(AtomicUsize::new(0));
        let separators = counting("warm-then-meet", &fake, &loads);
        let model = Separators::test_model("warm-then-meet");

        let warmed = warm_on(&model, &separators.load, no_time).verdict;
        assert_eq!(warmed, Some(LiveSeparation::Fits { rtf: 0.0 }));
        assert_eq!(streams.load(Ordering::SeqCst), 1, "checked");
        assert_eq!(separators.verdict(), warmed, "the verdict is kept");

        assert!(separators.for_live().is_ok(), "a meeting gets it live");
        assert_eq!(loads.load(Ordering::SeqCst), 2, "the weights load again");
        assert_eq!(streams.load(Ordering::SeqCst), 1, "and are not timed again");
        assert_eq!(separators.verdict(), warmed);
    }

    #[test]
    fn a_warm_up_leaves_no_separator_resident() {
        let fake: Arc<dyn SpeakerSeparator> = Arc::new(quick());
        let loads = Arc::new(AtomicUsize::new(0));
        let separators = counting("warm-not-resident", &fake, &loads);
        let model = Separators::test_model("warm-not-resident");

        assert!(warm_on(&model, &separators.load, no_time).verdict.is_some());

        // Only the test and the loader hold it: the cache does not.
        assert_eq!(Arc::strong_count(&fake), 2);
        assert!(!in_use(&model));
    }

    #[test]
    fn a_warm_up_keeps_the_separator_a_meeting_streams_on() {
        // A fresh separator for every load, so the same one lent again
        // means nothing was loaded again.
        let loads = Arc::new(AtomicUsize::new(0));
        let counted = Arc::clone(&loads);
        let separators = Separators::keyed("warm-while-meeting", move || {
            counted.fetch_add(1, Ordering::SeqCst);
            Some(Arc::new(quick()))
        });
        let model = Separators::test_model("warm-while-meeting");
        let lent = separators.for_live().unwrap();
        let stream = lent.stream().unwrap();

        let warmed = warm_on(&model, &separators.load, no_time);
        assert!(warmed.verdict.is_some());
        assert!(!warmed.let_go, "a meeting holds it");

        assert!(Arc::ptr_eq(
            separators.for_live().unwrap().separator(),
            lent.separator()
        ));
        assert_eq!(loads.load(Ordering::SeqCst), 1, "nothing loaded again");
        drop(stream);
    }

    /// A clock that says every check took a second: an RTF of a third.
    fn a_second(run: &mut dyn FnMut()) -> Duration {
        run();
        Duration::from_secs(1)
    }

    #[test]
    fn a_kept_verdict_is_dropped_when_the_model_will_not_load_again() {
        let loads = Arc::new(AtomicUsize::new(0));
        let counted = Arc::clone(&loads);
        // The first load works; every later one fails.
        let separators = Separators::keyed("warm-then-unloadable", move || {
            (counted.fetch_add(1, Ordering::SeqCst) == 0)
                .then(|| Arc::new(quick()) as Arc<dyn SpeakerSeparator>)
        });
        let model = Separators::test_model("warm-then-unloadable");
        assert!(warm_on(&model, &separators.load, no_time).verdict.is_some());

        assert!(
            matches!(separators.for_live(), Err(None)),
            "it will not load"
        );
        assert_eq!(separators.verdict(), None, "and is not reported as fitting");
        assert_eq!(loads.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn a_slow_warm_up_keeps_nothing_so_a_meeting_measures_again() {
        let fake = quick();
        let streams = Arc::clone(&fake.streams);
        let fake: Arc<dyn SpeakerSeparator> = Arc::new(fake);
        let loads = Arc::new(AtomicUsize::new(0));
        let separators = counting("warm-slow-nothing", &fake, &loads);
        let model = Separators::test_model("warm-slow-nothing");
        let warmed = warm_on(&model, &separators.load, a_second);
        assert!(matches!(
            warmed.verdict,
            Some(LiveSeparation::TooSlow { .. })
        ));
        assert!(warmed.let_go);
        assert_eq!(separators.verdict(), None, "nothing kept");

        assert!(separators.for_file().is_some());
        assert_eq!(
            streams.load(Ordering::SeqCst),
            2,
            "the meeting measured again"
        );
    }

    #[test]
    fn a_check_on_a_stream_that_never_reports_still_measures() {
        let silent = FakeSeparator::new(|_, _| Separation::default());
        let feeds = Arc::clone(&silent.feeds);
        assert_eq!(
            check_on(&silent, no_time),
            LiveSeparation::Fits { rtf: 0.0 }
        );
        assert_eq!(
            feeds.load(Ordering::SeqCst),
            2 * CHECK_SECONDS,
            "the whole clip untimed, then the whole clip timed"
        );
    }

    #[test]
    fn a_first_feed_that_fails_fails_the_check() {
        struct FirstFeedFails(Arc<AtomicUsize>);
        struct Stream(Arc<AtomicUsize>);
        impl SpeakerSeparator for FirstFeedFails {
            fn id(&self) -> &'static str {
                "first-feed-fails"
            }
            fn max_speakers(&self) -> u8 {
                2
            }
            fn stream(&self) -> macalla_core::Result<Box<dyn SeparatorStream>> {
                Ok(Box::new(Stream(Arc::clone(&self.0))))
            }
        }
        impl SeparatorStream for Stream {
            fn feed(&mut self, _samples: &[f32]) -> macalla_core::Result<Separation> {
                if self.0.fetch_add(1, Ordering::SeqCst) == 0 {
                    return Err(macalla_core::Error::Unsupported {
                        engine: "first-feed-fails",
                        what: "a first feed",
                    });
                }
                Ok(Separation::default())
            }
            fn finish(self: Box<Self>) -> macalla_core::Result<Separation> {
                Ok(Separation::default())
            }
        }
        let feeds = Arc::new(AtomicUsize::new(0));
        let separator = FirstFeedFails(Arc::clone(&feeds));
        assert_eq!(check_on(&separator, no_time), LiveSeparation::CheckFailed);
        assert_eq!(feeds.load(Ordering::SeqCst), 1, "nothing timed after it");
    }

    #[test]
    fn a_warm_verdict_let_go_of_by_a_discard_is_measured_again() {
        let fake = quick();
        let streams = Arc::clone(&fake.streams);
        let fake: Arc<dyn SpeakerSeparator> = Arc::new(fake);
        let loads = Arc::new(AtomicUsize::new(0));
        let separators = counting("warm-discarded", &fake, &loads);
        let model = Separators::test_model("warm-discarded");
        assert!(warm_on(&model, &separators.load, no_time).verdict.is_some());
        // A dictation started while the warm-up was timed: the app throws
        // the measurement away, as it does every overlapped check.
        assert!(forget_unless_in_use(&model));
        assert_eq!(separators.verdict(), None);

        assert!(separators.for_live().is_ok());
        assert_eq!(
            streams.load(Ordering::SeqCst),
            2,
            "the meeting measured again"
        );
    }

    #[test]
    fn a_warm_up_that_cannot_load_or_check_says_so() {
        let none = Separators::keyed("warm-no-load", || None);
        let model = Separators::test_model("warm-no-load");
        assert_eq!(warm_on(&model, &none.load, no_time).verdict, None);

        let failing = Separators::keyed("warm-check-failed", || Some(Arc::new(Failing)));
        let model = Separators::test_model("warm-check-failed");
        assert_eq!(
            warm_on(&model, &failing.load, no_time).verdict,
            Some(LiveSeparation::CheckFailed)
        );
        assert_eq!(failing.verdict(), None, "a failed check is not cached");
    }

    #[test]
    fn a_recording_being_separated_holds_its_model() {
        let separators = cached("file-pass-hold");
        let model = Separators::test_model("file-pass-hold");
        let pass = separators.for_file().unwrap();
        assert!(in_use(&model), "in use during the pass");
        assert_eq!(live_streams_open(&model), 0, "not a live stream");
        let gone = std::thread::spawn(move || {
            let _pass = pass;
            panic!("the pass dies");
        })
        .join();
        assert!(gone.is_err());
        assert!(!in_use(&model), "let go, even by a panic");
        let by_hand = FileSeparator::unheld(Arc::new(quick()));
        assert!(!in_use(&model));
        drop(by_hand);
    }

    #[test]
    fn forgetting_unless_in_use_refuses_while_the_model_is_held() {
        let loads = Arc::new(AtomicUsize::new(0));
        let counted = Arc::clone(&loads);
        let separators = Separators::keyed("forget-unless", move || {
            counted.fetch_add(1, Ordering::SeqCst);
            Some(Arc::new(quick()))
        });
        let model = Separators::test_model("forget-unless");
        let lent = separators.for_live().unwrap();
        let stream = lent.stream().unwrap();

        assert!(!forget_unless_in_use(&model), "held by a live stream");
        assert!(
            Arc::ptr_eq(separators.for_live().unwrap().separator(), lent.separator()),
            "the slot is still there"
        );
        assert_eq!(loads.load(Ordering::SeqCst), 1);
        let pass = separators.for_file().unwrap();
        drop(stream);
        assert!(!forget_unless_in_use(&model), "held by a recording's pass");
        drop(pass);

        assert!(forget_unless_in_use(&model), "idle");
        assert!(separators.for_live().is_ok());
        assert_eq!(loads.load(Ordering::SeqCst), 2, "loaded afresh");
        assert!(forget_unless_in_use(Path::new("never-loaded.gguf")));
    }

    /// [`release_all_for_quit`] on `model` only: the cache is shared by
    /// every test in this process, and closing all of it would fail the
    /// rest.
    fn release_for_quit(model: &Path, deadline: Instant) -> bool {
        release_on(deadline, &Scope::Only(vec![model.to_path_buf()]))
    }

    #[test]
    fn quit_empties_the_cache_and_frees_the_model() {
        let fake: Arc<dyn SpeakerSeparator> = Arc::new(quick());
        let weak = Arc::downgrade(&fake);
        let loads = Arc::new(AtomicUsize::new(0));
        let separators = counting("quit-idle", &fake, &loads);
        let model = Separators::test_model("quit-idle");
        assert!(separators.for_file().is_some());
        drop(fake);
        assert!(models_lock().contains_key(&model), "cached before quit");

        assert!(release_for_quit(
            &model,
            Instant::now() + Duration::from_secs(2)
        ));
        assert!(!models_lock().contains_key(&model), "let go of");
        // The session's loader holds the fake too, as a real one holds none.
        drop(separators);
        assert!(weak.upgrade().is_none(), "nothing holds the model any more");
    }

    #[test]
    fn quit_waits_for_a_recording_s_pass_and_then_lets_its_model_go() {
        let fake: Arc<dyn SpeakerSeparator> = Arc::new(quick());
        let weak = Arc::downgrade(&fake);
        let loads = Arc::new(AtomicUsize::new(0));
        let separators = counting("quit-pass", &fake, &loads);
        let model = Separators::test_model("quit-pass");
        drop(fake);
        let pass = separators.for_file().unwrap();
        let ending = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(100));
            drop(pass);
        });

        let started = Instant::now();
        assert!(release_for_quit(&model, started + Duration::from_secs(5)));
        assert!(
            started.elapsed() >= Duration::from_millis(90),
            "waited for the pass"
        );
        ending.join().unwrap();
        assert!(!models_lock().contains_key(&model));
        drop(separators);
        assert!(weak.upgrade().is_none());
    }

    #[test]
    fn quit_gives_up_on_a_model_still_in_use_at_the_deadline() {
        let separators = cached("quit-held");
        let model = Separators::test_model("quit-held");
        let stream = separators.for_live().unwrap().stream().unwrap();

        let started = Instant::now();
        assert!(!release_for_quit(
            &model,
            started + Duration::from_millis(50)
        ));
        assert!(
            started.elapsed() < Duration::from_secs(1),
            "returned at the deadline, not hung"
        );
        // The cache has let go of it; the stream still holds the model.
        assert!(!release_for_quit(&model, Instant::now()));
        drop(stream);
        assert!(release_for_quit(
            &model,
            Instant::now() + Duration::from_secs(1)
        ));
    }

    #[test]
    fn nothing_loads_or_is_cached_after_quit() {
        let loads = Arc::new(AtomicUsize::new(0));
        let fake: Arc<dyn SpeakerSeparator> = Arc::new(quick());
        let separators = counting("quit-after", &fake, &loads);
        let model = Separators::test_model("quit-after");
        assert!(release_for_quit(
            &model,
            Instant::now() + Duration::from_secs(1)
        ));

        assert!(
            separators.for_file().is_none(),
            "a file after quit gets none"
        );
        assert!(matches!(separators.for_live(), Err(None)), "nor a meeting");
        assert_eq!(separators.verdict(), None);
        assert_eq!(loads.load(Ordering::SeqCst), 0, "nothing loaded");
        assert!(!models_lock().contains_key(&model), "nothing cached");
        assert!(!in_use(&model));
    }

    thread_local!(static AFTER_ASK: std::cell::RefCell<Option<Box<dyn FnOnce()>>> =
        const { std::cell::RefCell::new(None) });

    /// Run this thread's [`AFTER_ASK`], once, as an ask hands back what it
    /// found: the moment a release could slip in before the asker's hold.
    pub(super) fn after_ask() {
        if let Some(run) = AFTER_ASK.with(|hook| hook.borrow_mut().take()) {
            run();
        }
    }

    #[test]
    fn a_file_s_pass_holds_its_model_from_the_moment_it_is_handed_out() {
        let separators = cached("quit-gap-file");
        let model = Separators::test_model("quit-gap-file");
        let saw = Arc::new(Mutex::new(None));
        let (seen, released) = (Arc::clone(&saw), model.clone());
        AFTER_ASK.with(|hook| {
            *hook.borrow_mut() = Some(Box::new(move || {
                let let_go =
                    release_for_quit(&released, Instant::now() + Duration::from_millis(50));
                *seen.lock().unwrap() = Some(let_go);
            }))
        });

        let pass = separators.for_file();
        assert!(pass.is_some());
        assert_eq!(
            *saw.lock().unwrap(),
            Some(false),
            "a release cannot let go of a model being handed to a pass"
        );
        assert!(
            !release_for_quit(&model, Instant::now()),
            "the pass holds it"
        );
        drop(pass);
        assert!(release_for_quit(
            &model,
            Instant::now() + Duration::from_secs(1)
        ));
    }

    #[test]
    fn a_live_lend_opens_no_stream_after_quit() {
        let separators = cached("quit-gap-live");
        let model = Separators::test_model("quit-gap-live");
        let lent = separators.for_live().unwrap();
        let counted = Arc::clone(&lent.holds.as_ref().unwrap().1);
        assert!(!release_for_quit(
            &model,
            Instant::now() + Duration::from_millis(30)
        ));

        assert!(lent.stream().is_err(), "the model is closed");
        assert_eq!(
            counted.load(Ordering::SeqCst),
            0,
            "the refused stream holds nothing"
        );
        drop(lent);
        assert!(release_for_quit(
            &model,
            Instant::now() + Duration::from_secs(1)
        ));
    }

    #[test]
    fn quit_waits_for_a_load_under_way_and_then_lets_its_model_go() {
        let fake: Arc<dyn SpeakerSeparator> = Arc::new(quick());
        let weak = Arc::downgrade(&fake);
        let (started_tx, started_rx) = std::sync::mpsc::channel::<()>();
        let (go_tx, go_rx) = std::sync::mpsc::channel::<()>();
        let (started_tx, go_rx) = (Mutex::new(started_tx), Mutex::new(go_rx));
        let separators = Arc::new(Separators::keyed("quit-loading", move || {
            started_tx.lock().unwrap().send(()).unwrap();
            go_rx.lock().unwrap().recv().unwrap();
            Some(Arc::clone(&fake))
        }));
        let model = Separators::test_model("quit-loading");
        let asking = Arc::clone(&separators);
        let ask = std::thread::spawn(move || asking.for_file().is_some());
        started_rx.recv().unwrap();
        let unblock = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(100));
            go_tx.send(()).unwrap();
        });

        let started = Instant::now();
        assert!(release_for_quit(&model, started + Duration::from_secs(2)));
        assert!(
            started.elapsed() >= Duration::from_millis(90),
            "waited for the load"
        );
        assert!(ask.join().unwrap(), "the load under way still lent it");
        unblock.join().unwrap();
        assert!(!models_lock().contains_key(&model));
        drop(separators);
        assert!(weak.upgrade().is_none());
    }

    type SlotHook = Box<dyn FnOnce(&SlotState)>;

    thread_local!(static HANDING_OVER: std::cell::RefCell<Option<SlotHook>> =
        const { std::cell::RefCell::new(None) });

    /// Run this thread's [`HANDING_OVER`], once, between an ask's pass hold
    /// and the end of its load's.
    pub(super) fn handing_over(slot: &SlotState) {
        if let Some(run) = HANDING_OVER.with(|hook| hook.borrow_mut().take()) {
            run(slot);
        }
    }

    /// The (loading, passes) counts [`handing_over`] sees on this thread's
    /// next ask.
    fn counts_at_hand_over() -> Arc<Mutex<Option<(usize, usize)>>> {
        let seen = Arc::new(Mutex::new(None));
        let saw = Arc::clone(&seen);
        HANDING_OVER.with(|hook| {
            *hook.borrow_mut() = Some(Box::new(move |slot: &SlotState| {
                *saw.lock().unwrap() = Some((
                    slot.loading.load(Ordering::SeqCst),
                    slot.passes.load(Ordering::SeqCst),
                ));
            }))
        });
        seen
    }

    #[test]
    fn a_pass_s_hold_is_taken_before_its_load_s_is_let_go_of() {
        let separators = cached("hand-over-shared");
        let seen = counts_at_hand_over();
        let pass = separators.for_file().unwrap();
        assert_eq!(*seen.lock().unwrap(), Some((1, 1)), "both held at once");
        drop(pass);

        let (session, _) = failing_counted("hand-over-unchecked");
        session.for_file().unwrap();
        let seen = counts_at_hand_over();
        let pass = session.for_file().unwrap();
        assert_eq!(
            *seen.lock().unwrap(),
            Some((1, 1)),
            "and on the unchecked path"
        );
        drop(pass);
    }

    #[test]
    fn a_live_lend_held_past_quit_is_waited_for() {
        let separators = cached("quit-lend");
        let model = Separators::test_model("quit-lend");
        let lent = separators.for_live().unwrap();
        assert!(
            !release_for_quit(&model, Instant::now() + Duration::from_millis(50)),
            "a lend with no stream open still holds the model"
        );
        let ending = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(100));
            drop(lent);
        });
        assert!(release_for_quit(
            &model,
            Instant::now() + Duration::from_secs(5)
        ));
        ending.join().unwrap();
    }

    #[test]
    fn a_model_forgotten_while_in_use_is_waited_for_at_quit() {
        let separators = cached("quit-orphan");
        let model = Separators::test_model("quit-orphan");
        let pass = separators.for_file().unwrap();
        forget(&model);
        assert!(!in_use(&model), "its slot is gone");
        assert!(
            !release_for_quit(&model, Instant::now() + Duration::from_millis(50)),
            "the pass still holds the forgotten model"
        );
        drop(pass);
        assert!(release_for_quit(
            &model,
            Instant::now() + Duration::from_secs(1)
        ));
    }

    /// A separator whose drop asks the cache something from another thread,
    /// and notes whether the answer came within a second.
    struct AsksOnDrop {
        inner: FakeSeparator,
        answered: Arc<std::sync::atomic::AtomicBool>,
    }

    impl SpeakerSeparator for AsksOnDrop {
        fn id(&self) -> &'static str {
            self.inner.id()
        }
        fn max_speakers(&self) -> u8 {
            self.inner.max_speakers()
        }
        fn stream(&self) -> macalla_core::Result<Box<dyn SeparatorStream>> {
            self.inner.stream()
        }
    }

    impl Drop for AsksOnDrop {
        fn drop(&mut self) {
            let (tx, rx) = std::sync::mpsc::channel();
            std::thread::spawn(move || {
                let _ = tx.send(live_streams_open(Path::new("asked-on-drop.gguf")));
            });
            let answered = rx.recv_timeout(Duration::from_secs(1)).is_ok();
            self.answered.store(answered, Ordering::SeqCst);
        }
    }

    #[test]
    fn quit_frees_its_models_outside_the_cache_s_lock() {
        let answered = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let noted = Arc::clone(&answered);
        let separators = Separators::keyed("quit-drop-unlocked", move || {
            Some(Arc::new(AsksOnDrop {
                inner: quick(),
                answered: Arc::clone(&noted),
            }))
        });
        let model = Separators::test_model("quit-drop-unlocked");
        assert!(separators.for_file().is_some());
        assert!(release_for_quit(
            &model,
            Instant::now() + Duration::from_secs(5)
        ));
        assert!(
            answered.load(Ordering::SeqCst),
            "the cache answered while the model was freed"
        );
    }

    #[test]
    fn quit_waits_for_an_unchecked_load_under_way() {
        let blocking = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let (started_tx, started_rx) = std::sync::mpsc::channel::<()>();
        let (go_tx, go_rx) = std::sync::mpsc::channel::<()>();
        let (started_tx, go_rx) = (Mutex::new(started_tx), Mutex::new(go_rx));
        let freed = Arc::new(AtomicUsize::new(0));
        let block = Arc::clone(&blocking);
        let counted = Arc::clone(&freed);
        let separators = Arc::new(Separators::keyed("quit-loading-unchecked", move || {
            if block.load(Ordering::SeqCst) {
                started_tx.lock().unwrap().send(()).unwrap();
                go_rx.lock().unwrap().recv().unwrap();
            }
            Some(Arc::new(CountsDrop(Arc::clone(&counted))))
        }));
        let model = Separators::test_model("quit-loading-unchecked");
        // The check fails, so the next file goes the unchecked way.
        drop(separators.for_file().unwrap());
        blocking.store(true, Ordering::SeqCst);
        let asking = Arc::clone(&separators);
        let ask = std::thread::spawn(move || asking.for_file().is_some());
        started_rx.recv().unwrap();
        let unblock = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(100));
            go_tx.send(()).unwrap();
        });

        let started = Instant::now();
        assert!(release_for_quit(&model, started + Duration::from_secs(2)));
        assert!(
            started.elapsed() >= Duration::from_millis(90),
            "waited for the load"
        );
        assert!(ask.join().unwrap(), "the load under way still lent it");
        unblock.join().unwrap();
        assert!(!models_lock().contains_key(&model));
        assert_eq!(freed.load(Ordering::SeqCst), 2, "both loads freed");
    }

    /// A separator whose check fails, counting its drops.
    struct CountsDrop(Arc<AtomicUsize>);

    impl SpeakerSeparator for CountsDrop {
        fn id(&self) -> &'static str {
            "counts-drop"
        }
        fn max_speakers(&self) -> u8 {
            2
        }
        fn stream(&self) -> macalla_core::Result<Box<dyn SeparatorStream>> {
            Failing.stream()
        }
    }

    impl Drop for CountsDrop {
        fn drop(&mut self) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }

    /// A separator that frees its model as `NemotronSeparator` does: at
    /// once when dropped with no stream open, else on its worker after the
    /// stream drops. Adapted from the review's probe.
    struct FreesLikeNemotron {
        open: Arc<std::sync::atomic::AtomicBool>,
        dropped: Arc<std::sync::atomic::AtomicBool>,
        alive: Arc<std::sync::atomic::AtomicBool>,
    }

    struct FreesLikeNemotronStream {
        open: Arc<std::sync::atomic::AtomicBool>,
        dropped: Arc<std::sync::atomic::AtomicBool>,
        alive: Arc<std::sync::atomic::AtomicBool>,
    }

    impl SeparatorStream for FreesLikeNemotronStream {
        fn feed(&mut self, samples: &[f32]) -> macalla_core::Result<Separation> {
            Ok(Separation {
                turns: vec![],
                processed_ms: samples.len() as u64,
            })
        }

        fn finish(self: Box<Self>) -> macalla_core::Result<Separation> {
            Ok(Separation::default())
        }
    }

    impl Drop for FreesLikeNemotronStream {
        fn drop(&mut self) {
            self.open.store(false, Ordering::SeqCst);
            let (dropped, alive) = (Arc::clone(&self.dropped), Arc::clone(&self.alive));
            // The worker ends after the stream, freeing the model late.
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(150));
                if dropped.load(Ordering::SeqCst) {
                    alive.store(false, Ordering::SeqCst);
                }
            });
        }
    }

    impl SpeakerSeparator for FreesLikeNemotron {
        fn id(&self) -> &'static str {
            "frees-like-nemotron"
        }

        fn max_speakers(&self) -> u8 {
            2
        }

        fn stream(&self) -> macalla_core::Result<Box<dyn SeparatorStream>> {
            self.open.store(true, Ordering::SeqCst);
            Ok(Box::new(FreesLikeNemotronStream {
                open: Arc::clone(&self.open),
                dropped: Arc::clone(&self.dropped),
                alive: Arc::clone(&self.alive),
            }))
        }
    }

    impl Drop for FreesLikeNemotron {
        fn drop(&mut self) {
            self.dropped.store(true, Ordering::SeqCst);
            if !self.open.load(Ordering::SeqCst) {
                self.alive.store(false, Ordering::SeqCst);
            }
        }
    }

    #[test]
    fn a_pass_s_stream_dropped_after_its_separator_is_waited_for_at_quit() {
        let alive = Arc::new(std::sync::atomic::AtomicBool::new(true));
        let marks = Arc::clone(&alive);
        let separators = Separators::keyed("quit-stream-outlives", move || {
            marks.store(true, Ordering::SeqCst);
            Some(Arc::new(FreesLikeNemotron {
                open: Arc::default(),
                dropped: Arc::default(),
                alive: Arc::clone(&marks),
            }))
        });
        let model = Separators::test_model("quit-stream-outlives");
        // Held as a recording's transcription holds it: the pass, then its
        // stream, so the pass drops first.
        let pass = separators.for_file().unwrap();
        let stream = pass.separator().stream().unwrap();
        let separating = Some((pass, stream));
        assert!(!release_for_quit(
            &model,
            Instant::now() + Duration::from_millis(30)
        ));
        drop(separating);
        assert!(release_for_quit(
            &model,
            Instant::now() + Duration::from_secs(2)
        ));
        assert!(
            !alive.load(Ordering::SeqCst),
            "the release waited until the model was freed"
        );
    }

    /// A separator built per load whose drop takes a while, noting when it
    /// has finished.
    struct SlowToFree(Arc<std::sync::atomic::AtomicBool>);

    impl SpeakerSeparator for SlowToFree {
        fn id(&self) -> &'static str {
            "slow-to-free"
        }

        fn max_speakers(&self) -> u8 {
            2
        }

        fn stream(&self) -> macalla_core::Result<Box<dyn SeparatorStream>> {
            quick().stream()
        }
    }

    impl Drop for SlowToFree {
        fn drop(&mut self) {
            std::thread::sleep(Duration::from_millis(150));
            self.0.store(true, Ordering::SeqCst);
        }
    }

    #[test]
    fn quit_returns_only_once_the_separator_s_drop_has_finished() {
        let finished = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let noted = Arc::clone(&finished);
        let separators = Separators::keyed("quit-slow-free", move || {
            Some(Arc::new(SlowToFree(Arc::clone(&noted))))
        });
        let model = Separators::test_model("quit-slow-free");
        let pass = separators.for_file().unwrap();
        let holder = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(50));
            drop(pass);
        });

        assert!(release_for_quit(
            &model,
            Instant::now() + Duration::from_secs(2)
        ));
        assert!(
            finished.load(Ordering::SeqCst),
            "the release waited out the separator's own drop"
        );
        holder.join().unwrap();
    }

    #[test]
    fn a_pass_on_a_model_whose_check_failed_is_waited_for_at_quit() {
        let freed = Arc::new(AtomicUsize::new(0));
        let counted = Arc::clone(&freed);
        let separators = Separators::keyed("quit-unchecked-pass", move || {
            Some(Arc::new(CountsDrop(Arc::clone(&counted))))
        });
        let model = Separators::test_model("quit-unchecked-pass");
        // The check fails, so this file and the next go the unchecked way.
        drop(separators.for_file().unwrap());
        let pass = separators.for_file().unwrap();
        assert!(
            !release_for_quit(&model, Instant::now() + Duration::from_millis(50)),
            "the pass holds a model loaded without the check"
        );
        drop(pass);
        assert!(release_for_quit(
            &model,
            Instant::now() + Duration::from_secs(1)
        ));
        assert_eq!(freed.load(Ordering::SeqCst), 2);
    }
}
