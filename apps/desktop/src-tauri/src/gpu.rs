// SPDX-License-Identifier: MIT
//! Whether speech models may run on the graphics card: the Models page's
//! card. Inference runs in the app's own process, so a faulty graphics driver
//! can crash or hang Macalla: the card is off until the person turns it on,
//! and turning it off again is the way out.
//!
//! The choice is kept in History and read once, at startup
//! (`startup.rs`), because the engines fix their compute backends before the
//! first model loads: a change takes effect the next time Macalla starts.
//!
//! A driver that crashes or hangs Macalla while a model loads or first runs
//! on the card would do it at every start, with this card out of reach. The
//! engines fence every model they load where the card may be used
//! (`macalla_engines::CardTrial`): begun before the load, ended when that
//! model's first run returns (for the speaker separator's streams, at their
//! flush, because its second chunk compiles the rest of its kernels), at
//! once when it landed on the processor, or when it is dropped unrun.
//! Which job loaded the model does not matter: dictation, the speaker
//! separator, the checklist's speed check, a meeting, a pass, an engine
//! switch. [`Fences`] keeps the open ones in History, where a crash leaves
//! them. A start that finds one open turns the card off, starts on the
//! processor, and the card says why, once.
//!
//! The backstop is for a crash after every first run returned: a later run
//! that compiles new kernels (a new input size), a meeting recovered at
//! launch that crashes again, a crash mid-meeting. Each start on the card is
//! counted before any model loads, and the count goes back to 0 at a clean
//! quit or after ten minutes running. A start that finds [`UNCLEAN_LIMIT`]
//! (two) starts in a row that never ended cleanly goes back to the processor and says
//! so in its own sentence. A clean quit also closes every fence
//! ([`close_at_quit`]), because the process did not crash.
//!
//! A Windows shutdown, restart or log-off is a clean quit: tao turns
//! `WM_ENDSESSION` into the event loop's end, so Tauri's `RunEvent::Exit`
//! runs the quit path before the process exits, unless Windows kills
//! Macalla before its quit waits finish. The unclean ends are the installer
//! stopping a running copy during an update, End task, power loss, and a
//! crash.
//!
//! What that costs, knowingly:
//! - An unclean end during a model's first run reads as a crash: the next
//!   start switches back. A live meeting holds the separator's fence until
//!   it ends, so an unclean end mid-meeting does too. Turning the card on
//!   again is one click, and a false switch-back is better than a crash loop
//!   the person cannot get out of.
//! - Two unclean ends in a row within ten minutes of starting (an update
//!   right after a start, say) switch back through the backstop.
//! - A launch job that reruns its work each start (keeping a meeting a crash
//!   left, or a pass) and crashes the card after its first runs returned is
//!   caught by the backstop, two starts later, not by a fence.
//! - A crash after ten minutes is not counted, so a card that crashes only
//!   in long meetings is not caught.
//! - A hang the person force-quits is taken as a crash, which it is to them.
//! - A fence that cannot be kept puts that load on the processor; but if it
//!   is the first load, registering the card's backend there still runs the
//!   card's driver, unfenced. A History that cannot keep the count or the
//!   fences at launch keeps the whole start on the processor.
//! - A second copy hands over and exits before setup (`single.rs`), so it
//!   never reads the running copy's fences.
//! - Turning the card on fences nothing until the next start, the first that
//!   uses it; turning it off clears a fence or count left quietly then.

use serde::Serialize;
use tauri::State;

use crate::command_error::CommandError;
use crate::engine_words as words;
use crate::history::HistoryHandle;

/// What the card draws: its words, the switch, and whether to draw it at all.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct GpuView {
    pub heading: &'static str,
    pub about: &'static str,
    pub label: &'static str,
    pub note: &'static str,
    pub on: bool,
    /// Only a build with a graphics backend to switch off shows the card.
    pub applies: bool,
    /// Why the switch is off when Macalla turned it off itself: given once,
    /// then `None`.
    pub switched_back: Option<&'static str>,
}

/// The card, its switch as stored. Reading it uses up the one-shot
/// sentence that Macalla turned the card off itself
/// ([`GpuView::switched_back`]), so only the Models page's card may call it.
#[tauri::command]
pub fn gpu_allowed(history: State<'_, HistoryHandle>) -> GpuView {
    view(&history)
}

/// Allow speech models on the graphics card, or keep them on the processor,
/// from the next start. The processor is the default.
#[tauri::command]
pub fn gpu_allowed_set(history: State<'_, HistoryHandle>, on: bool) -> Result<(), CommandError> {
    set(&history, on)
}

fn view(history: &HistoryHandle) -> GpuView {
    GpuView {
        heading: words::GPU_HEADING,
        about: words::GPU_ABOUT,
        label: words::GPU_LABEL,
        note: words::GPU_NOTE,
        on: history.gpu_allowed(),
        applies: macalla_engines::GPU_SWITCHABLE,
        switched_back: history.take_gpu_switched_back().map(|reason| {
            match SwitchedBack::parse(&reason) {
                SwitchedBack::Fence => words::GPU_SWITCHED_BACK,
                SwitchedBack::Unclean => words::GPU_SWITCHED_BACK_UNCLEAN,
            }
        }),
    }
}

fn set(history: &HistoryHandle, on: bool) -> Result<(), CommandError> {
    history.set_gpu_allowed(on)
}

/// Why Macalla turned the graphics card off itself, kept in History until
/// the card has said it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SwitchedBack {
    /// A model's first run on the card never returned.
    Fence,
    /// [`UNCLEAN_LIMIT`] starts on the card in a row never ended cleanly.
    Unclean,
}

impl SwitchedBack {
    fn as_str(self) -> &'static str {
        match self {
            Self::Fence => "fence",
            Self::Unclean => "unclean",
        }
    }

    /// An earlier build kept `"on"`, which meant a fence.
    fn parse(stored: &str) -> Self {
        match stored {
            "unclean" => Self::Unclean,
            _ => Self::Fence,
        }
    }
}

/// Starts on the card in a row that never ended cleanly (no clean quit, not
/// ten minutes running) before the next one goes back to the processor: the
/// backstop for a crash after every first run returned.
const UNCLEAN_LIMIT: u32 = 2;

/// How long a start on the card runs before it counts as a clean one.
const CLEAN_AFTER: std::time::Duration = std::time::Duration::from_secs(10 * 60);

/// What a start does with the count of unclean starts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Count {
    Leave,
    /// Count this start, before any model loads.
    Add,
    Reset,
}

/// What a start does about the graphics card.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Launch {
    /// Let the engines use the card in this run.
    allow: bool,
    /// Fence every model loaded on it ([`Fences`]).
    fence: bool,
    /// Turn the switch off and say why on the card.
    switch_back: Option<SwitchedBack>,
    /// Clear the fences the last start left open.
    clear: bool,
    count: Count,
}

/// [`Launch`] from the stored switch, whether this build has a card to
/// switch off, whether the last start left a fence open, and how many
/// starts on the card in a row never ended cleanly.
fn launch_plan(allowed: bool, switchable: bool, open: bool, unclean: u32) -> Launch {
    let none = Launch {
        allow: false,
        fence: false,
        switch_back: None,
        clear: false,
        count: Count::Leave,
    };
    let back = |reason| Launch {
        switch_back: Some(reason),
        clear: open,
        count: Count::Reset,
        ..none
    };
    match (switchable, allowed) {
        // macOS and Linux: the switch passes through and means nothing.
        (false, allowed) => Launch {
            allow: allowed,
            ..none
        },
        (true, false) => Launch {
            clear: open,
            count: if unclean > 0 {
                Count::Reset
            } else {
                Count::Leave
            },
            ..none
        },
        (true, true) if open => back(SwitchedBack::Fence),
        (true, true) if unclean >= UNCLEAN_LIMIT => back(SwitchedBack::Unclean),
        (true, true) => Launch {
            allow: true,
            fence: true,
            count: Count::Add,
            ..none
        },
    }
}

/// The open fences, kept in History ([`HistoryHandle::gpu_fences`]): the
/// desktop's keeper for the engines' [`macalla_engines::CardTrial`]. The
/// list in memory is the truth and History its copy, written whole under
/// this lock after every change, so begins and ends from several threads
/// never lose one another. This lock is taken before History's, and History
/// never calls the engines while holding its own, so the two cannot
/// deadlock.
pub(crate) struct Fences {
    history: HistoryHandle,
    open: std::sync::Mutex<Vec<String>>,
}

impl Fences {
    fn new(history: HistoryHandle) -> Self {
        Self {
            history,
            open: std::sync::Mutex::new(Vec::new()),
        }
    }

    fn open(&self) -> std::sync::MutexGuard<'_, Vec<String>> {
        self.open.lock().unwrap_or_else(|p| p.into_inner())
    }
}

impl macalla_engines::CardTrial for Fences {
    fn begin(&self, model: &str) -> bool {
        let mut open = self.open();
        open.push(model.to_string());
        open.sort();
        match self.history.set_gpu_fences(&open) {
            Ok(()) => {
                tracing::info!(model, "graphics card fence begun");
                true
            }
            Err(error) => {
                tracing::warn!(model, %error, "could not keep a graphics card fence");
                if let Some(at) = open.iter().position(|m| m == model) {
                    open.remove(at);
                }
                false
            }
        }
    }

    fn end(&self, model: &str) {
        let mut open = self.open();
        let Some(at) = open.iter().position(|m| m == model) else {
            return;
        };
        open.remove(at);
        match self.history.set_gpu_fences(&open) {
            Ok(()) => tracing::info!(model, still_open = open.len(), "graphics card fence ended"),
            Err(error) => tracing::warn!(model, %error, "could not end a graphics card fence"),
        }
    }
}

/// How a start goes on the graphics card.
pub(crate) struct Launched {
    /// Let the engines use the card in this run.
    pub allow: bool,
    /// The keeper to install, when every load on the card is to be fenced.
    pub fences: Option<std::sync::Arc<Fences>>,
    /// Start [`forget_unclean_soon`]: only a start fenced on the card is
    /// counted, so only it has a count to forget.
    pub start_clean_timer: bool,
}

/// Settle the graphics card for this start, before anything can load a
/// model.
pub(crate) fn at_launch(history: &HistoryHandle) -> Launched {
    at_launch_with(history, macalla_engines::GPU_SWITCHABLE)
}

fn at_launch_with(history: &HistoryHandle, switchable: bool) -> Launched {
    let unclean = history.gpu_unclean_starts();
    let plan = launch_plan(
        history.gpu_allowed(),
        switchable,
        !history.gpu_fences().is_empty(),
        unclean,
    );
    if let Some(reason) = plan.switch_back {
        tracing::info!(
            reason = reason.as_str(),
            fences = ?history.gpu_fences(),
            unclean,
            "the graphics card did not get through last time; switching back to the processor"
        );
        if let Err(error) = history.set_gpu_allowed(false) {
            tracing::warn!(%error, "could not turn the graphics card off");
        }
        if let Err(error) = history.set_gpu_switched_back(reason.as_str()) {
            tracing::warn!(%error, "could not keep why the graphics card was turned off");
        }
    }
    if plan.clear {
        if let Err(error) = history.set_gpu_fences(&[]) {
            tracing::warn!(%error, "could not clear the graphics card fences");
        }
    }
    if plan.count == Count::Reset {
        if let Err(error) = history.set_gpu_unclean_starts(0) {
            tracing::warn!(%error, "could not reset the unclean starts on the graphics card");
        }
    }
    if !plan.fence {
        return Launched {
            allow: plan.allow,
            fences: None,
            start_clean_timer: false,
        };
    }
    // Without the fences and the count a crash on the card could not be
    // caught, so a start whose History cannot keep them stays on the
    // processor.
    let kept = history
        .set_gpu_fences(&[])
        .and_then(|()| history.set_gpu_unclean_starts(unclean + 1));
    if let Err(error) = kept {
        tracing::warn!(%error, "could not keep graphics card fences; using the processor");
        return Launched {
            allow: false,
            fences: None,
            start_clean_timer: false,
        };
    }
    tracing::info!(
        unclean_starts = unclean + 1,
        "graphics card allowed: every model's first run on it is fenced, and this start is \
         counted until it ends cleanly"
    );
    Launched {
        allow: true,
        fences: Some(std::sync::Arc::new(Fences::new(history.clone()))),
        start_clean_timer: true,
    }
}

/// After [`CLEAN_AFTER`] on the card, on a thread of its own that sleeps
/// once: a start that ran that long counts as a clean one, so the unclean
/// starts are forgotten. A quit before then ends the thread with the
/// process.
pub(crate) fn forget_unclean_soon(history: HistoryHandle) {
    if let Err(error) = forget_unclean_after(history, CLEAN_AFTER) {
        tracing::warn!(%error, "could not start the graphics card's clean timer");
    }
}

fn forget_unclean_after(
    history: HistoryHandle,
    after: std::time::Duration,
) -> std::io::Result<std::thread::JoinHandle<()>> {
    std::thread::Builder::new()
        .name("macalla-gpu-clean".into())
        .spawn(move || {
            std::thread::sleep(after);
            match history.set_gpu_unclean_starts(0) {
                Ok(()) => tracing::info!(
                    minutes = after.as_secs() / 60,
                    "ran long enough on the graphics card: unclean starts forgotten"
                ),
                Err(error) => tracing::warn!(%error, "could not forget the unclean starts"),
            }
        })
}

/// At a clean quit, once quit's waits are over: the process did not crash,
/// so no fence it leaves open means a driver crash, and this start on the
/// card ended cleanly.
pub(crate) fn close_at_quit(fences: &Fences) {
    let mut open = fences.open();
    tracing::info!(
        fences = ?*open,
        "quit: closing the graphics card fences and forgetting the unclean starts"
    );
    // Cleared in memory too, so a late end from a thread still going opens
    // nothing again; written whatever memory held, so a fence History kept
    // from elsewhere goes as well.
    open.clear();
    if let Err(error) = fences.history.set_gpu_fences(&open) {
        tracing::warn!(%error, "could not close the graphics card fences");
    }
    if let Err(error) = fences.history.set_gpu_unclean_starts(0) {
        tracing::warn!(%error, "could not forget the unclean starts on the graphics card");
    }
}

/// Managed state for the quit path: the keeper, when this start fences.
pub(crate) struct QuitFences(pub Option<std::sync::Arc<Fences>>);

/// Inside each dictation open (at launch, after an engine switch, when a
/// download lands), on the dictation thread, while the open's loading state
/// still shows: when the card is fenced (`on_card`),
/// the model that opened is run once
/// ([`macalla_session::Session::warm_up`]). That ends the new model's fence
/// in its open, and pays the slow first run a first dictation would
/// otherwise pay. `warm_up` is called only then.
pub(crate) fn after_open(
    on_card: bool,
    warm_up: impl FnOnce() -> Result<std::time::Duration, String>,
) {
    if !on_card {
        return;
    }
    match warm_up() {
        Ok(took) => tracing::info!(
            warm_up_ms = took.as_millis() as u64,
            "ran the speech model once"
        ),
        // An error is the engine answering, or no session, not the driver
        // crashing.
        Err(error) => tracing::info!(%error, "no warm-up of the speech model"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use macalla_engines::CardTrial;
    use std::sync::Arc;

    #[test]
    fn the_switch_is_stored_and_the_card_says_what_is_stored() {
        let history = HistoryHandle::in_memory_for_test();
        assert!(!view(&history).on, "off until turned on");
        set(&history, true).unwrap();
        assert!(history.gpu_allowed() && view(&history).on);
        set(&history, false).unwrap();
        assert!(!history.gpu_allowed() && !view(&history).on);
        assert!(set(&HistoryHandle::unopened_for_test(), true).is_err());
    }

    #[test]
    fn the_card_says_its_words_and_applies_only_where_there_is_a_graphics_backend() {
        let card = view(&HistoryHandle::in_memory_for_test());
        assert_eq!(card.heading, "Graphics card");
        assert_eq!(
            card.about,
            "Runs speech models on your graphics card, which can be faster for some models. Off by \
             default, because some graphics drivers can make Macalla close."
        );
        assert_eq!(card.label, "Use the graphics card");
        assert_eq!(
            card.note,
            "Takes effect the next time Macalla starts. If Macalla then closes or stops \
             responding, turn this off again."
        );
        assert_eq!(card.applies, cfg!(all(windows, target_arch = "x86_64")));
        assert_eq!(card.switched_back, None, "nothing happened to say");
    }

    /// Every row of the switches: allowed, a backend to switch off, fences
    /// the last start left open, and how many starts on the card in a row
    /// never ended cleanly.
    #[test]
    fn a_start_fences_trusts_or_switches_back_by_what_the_last_ones_left() {
        let plan = launch_plan;
        let off = Launch {
            allow: false,
            fence: false,
            switch_back: None,
            clear: false,
            count: Count::Leave,
        };
        // No backend to switch off (macOS, Linux): exactly as before.
        for (allowed, open, unclean) in [(false, false, 0), (false, true, 5), (true, true, 5)] {
            assert_eq!(
                plan(allowed, false, open, unclean),
                Launch {
                    allow: allowed,
                    ..off
                },
                "{allowed} {open} {unclean}"
            );
        }
        // Windows x64.
        assert_eq!(plan(false, true, false, 0), off);
        assert_eq!(
            plan(false, true, true, 1),
            Launch {
                clear: true,
                count: Count::Reset,
                ..off
            },
            "turned off with a fence open: cleared quietly"
        );
        assert_eq!(
            plan(false, true, false, 1),
            Launch {
                count: Count::Reset,
                ..off
            }
        );
        for unclean in [0, 1] {
            assert_eq!(
                plan(true, true, false, unclean),
                Launch {
                    allow: true,
                    fence: true,
                    count: Count::Add,
                    ..off
                },
                "allowed: fenced and counted until it ends cleanly ({unclean})"
            );
        }
        for unclean in [0, 1, 2, 7] {
            assert_eq!(
                plan(true, true, true, unclean),
                Launch {
                    switch_back: Some(SwitchedBack::Fence),
                    clear: true,
                    count: Count::Reset,
                    ..off
                },
                "a first run that never returned comes first ({unclean})"
            );
        }
        for unclean in [2, 3] {
            assert_eq!(
                plan(true, true, false, unclean),
                Launch {
                    switch_back: Some(SwitchedBack::Unclean),
                    count: Count::Reset,
                    ..off
                },
                "two starts in a row that never ended cleanly ({unclean})"
            );
        }
    }

    const FENCE_SENTENCE: &str = "Macalla turned the graphics card off because it closed last \
         time before a model had finished its first run there. You can turn it on again.";
    const UNCLEAN_SENTENCE: &str = "Macalla turned the graphics card off because it closed \
         unexpectedly twice in a row while using it. You can turn it on again.";

    #[test]
    fn two_starts_on_the_card_that_never_ended_cleanly_turn_it_off_and_say_so_once() {
        let history = HistoryHandle::in_memory_for_test();
        set(&history, true).unwrap();
        assert!(at_launch_with(&history, true).allow);
        assert_eq!(
            history.gpu_unclean_starts(),
            1,
            "counted before any model loads"
        );
        // It crashed after every first run had returned; then again.
        assert!(at_launch_with(&history, true).allow);
        assert_eq!(history.gpu_unclean_starts(), 2);
        let launched = at_launch_with(&history, true);
        assert!(
            !launched.allow && launched.fences.is_none(),
            "on the processor now"
        );
        assert!(!history.gpu_allowed());
        assert_eq!(history.gpu_unclean_starts(), 0, "the count starts again");
        assert_eq!(view(&history).switched_back, Some(UNCLEAN_SENTENCE));
        assert_eq!(view(&history).switched_back, None, "said once");
    }

    #[test]
    fn a_clean_quit_or_ten_minutes_on_the_card_forgets_the_unclean_starts() {
        let history = HistoryHandle::in_memory_for_test();
        let fences = on_the_card(&history);
        assert_eq!(history.gpu_unclean_starts(), 1);
        close_at_quit(&fences);
        assert_eq!(history.gpu_unclean_starts(), 0, "a clean quit");
        let _fences = at_launch_with(&history, true).fences.unwrap();
        assert_eq!(history.gpu_unclean_starts(), 1);
        forget_unclean_after(history.clone(), std::time::Duration::ZERO)
            .unwrap()
            .join()
            .unwrap();
        assert_eq!(history.gpu_unclean_starts(), 0, "ran long enough");
    }

    #[test]
    fn a_clean_quit_writes_the_fences_empty_even_when_none_were_open_in_memory() {
        let history = HistoryHandle::in_memory_for_test();
        let fences = on_the_card(&history);
        // Something else left one in History: the quit still clears it.
        history.set_gpu_fences(&["parakeet".into()]).unwrap();
        close_at_quit(&fences);
        assert!(history.gpu_fences().is_empty());
    }

    #[test]
    fn a_count_that_cannot_be_kept_starts_on_the_processor() {
        let history = HistoryHandle::unopened_for_test();
        let launched = at_launch_with(&history, true);
        assert!(!launched.allow && launched.fences.is_none());
    }

    fn on_the_card(history: &HistoryHandle) -> Arc<Fences> {
        set(history, true).unwrap();
        let launched = at_launch_with(history, true);
        assert!(launched.allow);
        launched.fences.expect("fenced")
    }

    #[test]
    fn a_start_whose_model_never_finished_its_first_run_turns_the_card_off_and_says_so_once() {
        // An earlier build kept "on" for this reason: read as this one.
        let legacy = HistoryHandle::in_memory_for_test();
        legacy.set_setting("gpu_switched_back", "on").unwrap();
        assert_eq!(view(&legacy).switched_back, Some(FENCE_SENTENCE));

        let history = HistoryHandle::in_memory_for_test();
        let fences = on_the_card(&history);
        assert!(fences.begin("parakeet"));
        assert_eq!(history.gpu_fences(), ["parakeet"], "kept before the load");
        // It crashed: nothing ended the fence.
        drop(fences);
        let launched = at_launch_with(&history, true);
        assert!(
            !launched.allow && launched.fences.is_none(),
            "on the processor now"
        );
        assert!(!history.gpu_allowed(), "the switch is off");
        assert!(history.gpu_fences().is_empty(), "the fences are cleared");
        let card = view(&history);
        assert!(!card.on);
        assert_eq!(card.switched_back, Some(FENCE_SENTENCE));
        assert_eq!(view(&history).switched_back, None, "said once");
        assert!(!at_launch_with(&history, true).allow);
        assert_eq!(view(&history).switched_back, None);
    }

    #[test]
    fn a_start_whose_models_all_ran_keeps_the_card_on() {
        let history = HistoryHandle::in_memory_for_test();
        let fences = on_the_card(&history);
        assert!(fences.begin("parakeet"));
        fences.end("parakeet");
        assert!(history.gpu_fences().is_empty());
        assert!(at_launch_with(&history, true).allow, "still on the card");
        assert_eq!(view(&history).switched_back, None);
    }

    #[test]
    fn each_fence_is_its_own_so_one_ending_leaves_the_others_open() {
        let history = HistoryHandle::in_memory_for_test();
        let fences = on_the_card(&history);
        assert!(fences.begin("parakeet"));
        assert!(fences.begin("nemotron-3-diarization"));
        assert!(
            fences.begin("parakeet"),
            "a second instance of the same model"
        );
        fences.end("parakeet");
        assert_eq!(history.gpu_fences(), ["nemotron-3-diarization", "parakeet"]);
        fences.end("nemotron-3-diarization");
        assert_eq!(history.gpu_fences(), ["parakeet"]);
        fences.end("parakeet");
        assert!(history.gpu_fences().is_empty());
    }

    #[test]
    fn fences_from_many_threads_at_once_all_end() {
        let history = HistoryHandle::in_memory_for_test();
        let fences = on_the_card(&history);
        let models = ["parakeet", "cohere", "nemotron-3-diarization", "whisper"];
        std::thread::scope(|scope| {
            for round in 0..8 {
                let fences = &fences;
                scope.spawn(move || {
                    let model = models[round % models.len()];
                    assert!(fences.begin(model));
                    fences.end(model);
                });
            }
        });
        assert!(history.gpu_fences().is_empty());
    }

    #[test]
    fn a_clean_quit_closes_every_open_fence() {
        let history = HistoryHandle::in_memory_for_test();
        let fences = on_the_card(&history);
        assert!(fences.begin("parakeet"));
        assert!(fences.begin("nemotron-3-diarization"));
        close_at_quit(&fences);
        assert!(history.gpu_fences().is_empty());
        fences.end("parakeet");
        assert!(history.gpu_fences().is_empty(), "a late end opens nothing");
        assert!(
            at_launch_with(&history, true).allow,
            "no switch-back after a quit"
        );
    }

    #[test]
    fn a_fence_that_cannot_be_kept_is_refused() {
        let history = HistoryHandle::unopened_for_test();
        let launched = at_launch_with(&history, true);
        assert!(!launched.allow && launched.fences.is_none());
        let fences = Fences::new(history);
        assert!(
            !fences.begin("parakeet"),
            "the engines load it on the processor"
        );
    }

    #[test]
    fn nothing_is_fenced_where_there_is_no_card_to_switch_off() {
        let history = HistoryHandle::in_memory_for_test();
        set(&history, true).unwrap();
        let launched = at_launch_with(&history, false);
        assert!(launched.allow, "the switch passes through");
        assert!(launched.fences.is_none());
        set(&history, false).unwrap();
        assert!(
            at_launch_with(&history, true).fences.is_none(),
            "not allowed"
        );
    }

    #[test]
    fn the_warm_up_runs_only_when_the_card_is_fenced() {
        let mut warmed = 0;
        after_open(true, || {
            warmed += 1;
            Ok(std::time::Duration::from_millis(5))
        });
        after_open(true, || Err("no session opened".into()));
        after_open(false, || panic!("not on the card"));
        assert_eq!(warmed, 1);
    }

    #[test]
    fn a_clean_quit_and_only_a_clean_one_closes_the_fences() {
        let source = include_str!("lib.rs");
        let normal = source
            .find("if exit == quit::QuitExit::Normal {")
            .expect("on a normal exit");
        let closed = source.find("gpu::close_at_quit(fences)").expect("closed");
        assert!(source.find(".exit();").unwrap() < normal && normal < closed);
    }

    #[test]
    fn only_a_fenced_start_on_the_card_starts_the_clean_timer() {
        let history = HistoryHandle::in_memory_for_test();
        assert!(
            !at_launch_with(&history, true).start_clean_timer,
            "card off"
        );
        set(&history, true).unwrap();
        assert!(at_launch_with(&history, true).start_clean_timer, "fenced");
        assert!(
            !at_launch_with(&history, false).start_clean_timer,
            "no card to fence"
        );
        history.set_gpu_fences(&["parakeet".into()]).unwrap();
        let back = at_launch_with(&history, true);
        assert!(
            !back.allow && !back.start_clean_timer,
            "a switch-back start"
        );
    }

    /// The desktop depends on transcribe-cpp only for its build features:
    /// any model it loaded itself would bypass the engines' fence.
    #[test]
    fn the_desktop_never_reaches_the_runtime_but_through_the_engines() {
        fn walk(dir: &std::path::Path, found: &mut Vec<std::path::PathBuf>) {
            let needle = concat!("transcribe", "_cpp");
            for entry in std::fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    walk(&path, found);
                } else if path.extension().is_some_and(|e| e == "rs")
                    && std::fs::read_to_string(&path).unwrap().contains(needle)
                {
                    found.push(path);
                }
            }
        }
        let mut found = Vec::new();
        walk(
            &std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src"),
            &mut found,
        );
        assert!(found.is_empty(), "{found:?}");
    }
}
