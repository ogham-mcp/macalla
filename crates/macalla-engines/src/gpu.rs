// SPDX-License-Identifier: MIT
//! Whether the engines may use the graphics card.
//!
//! An app says so before the first model loads: the runtime fixes its compute
//! backends then, once per process, so a later call changes nothing until the
//! next start. Compiled on every platform and feature set; only a build with
//! [`GPU_SWITCHABLE`] true acts on it.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};

/// Whether this build has a graphics backend that can be switched off:
/// Windows x64, where Vulkan is a module of its own. macOS is left on Metal:
/// the CPU-only mask would stop Metal too, and there is no switch for it.
pub const GPU_SWITCHABLE: bool = cfg!(all(windows, target_arch = "x86_64"));

static ALLOWED: AtomicBool = AtomicBool::new(false);

/// Let the engines use the graphics card, or keep them on the processor, the
/// default: some graphics drivers crash the process. A kept-out backend is never registered, so its driver code
/// never runs. Where [`GPU_SWITCHABLE`] is false this has no effect.
/// `TRANSCRIBE_BACKENDS` in the environment can narrow the choice further.
pub fn set_gpu_allowed(allowed: bool) {
    ALLOWED.store(allowed, Ordering::Relaxed);
}

#[cfg(feature = "engine-transcribe")]
pub(crate) fn gpu_allowed() -> bool {
    ALLOWED.load(Ordering::Relaxed)
}

/// Where an app keeps track of models whose first run on the graphics card
/// has not happened yet, so a start after a crash there can tell. A driver
/// that crashes the process in a model's load or first run would otherwise
/// do it at every start.
///
/// The engines call [`CardTrial::begin`] before a model loads where the card
/// may be used, and [`CardTrial::end`] once that model's first run has
/// returned, whatever it answered (an error is the engine answering, not the
/// driver crashing), or at once when the model landed on the processor. A
/// transcription stream's first run is its first feed that moved the model
/// on; the speaker separator's streams end theirs at their flush, because
/// the separator's second chunk compiles the rest of its kernels. A
/// model dropped before it ever ran is ended as it is dropped: its load did
/// not crash. Several models can be
/// between the two at once, from several threads, including two of the
/// same `model`: a keeper counts them, it does not merely set a flag.
/// Called from load and inference threads, never while the engines hold a
/// lock of their own.
pub trait CardTrial: Send + Sync {
    /// `model` is about to load where the graphics card may be used. Kept
    /// somewhere that survives a crash before this returns; false when it
    /// could not be kept, and that load then stays on the processor.
    fn begin(&self, model: &str) -> bool;
    /// `model`'s first run returned, or it loaded on the processor.
    fn end(&self, model: &str);
}

static TRIAL: OnceLock<Arc<dyn CardTrial>> = OnceLock::new();

/// Install the [`CardTrial`] keeper, once per process, before the first
/// model loads. False if one was installed already. Without one nothing is
/// fenced, and where [`GPU_SWITCHABLE`] is false nothing ever is.
pub fn set_card_trial(trial: Arc<dyn CardTrial>) -> bool {
    TRIAL.set(trial).is_ok()
}

/// Where a load may go, once its fence is decided.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(not(feature = "engine-transcribe"), allow(dead_code))]
pub(crate) enum Place {
    /// Wherever the registered backends put it, the card included.
    Default,
    /// The processor only: the fence could not be kept.
    Processor,
}

/// The kind of device a model reports it loaded on, as far as fencing goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(not(feature = "engine-transcribe"), allow(dead_code))]
pub(crate) enum Device {
    /// The processor, or a host-memory accelerator: no card driver runs.
    Processor,
    Card,
    /// No answer: treated as the card.
    Unknown,
}

/// One loaded model's fence: open from before its load until its first run
/// returns, or until it is dropped: a model freed without ever running did
/// not crash in its load. Shared by the threads that run the model, so
/// ended at most once. Every holder keeps it as its last field, or drops it
/// after the model, so the model is freed before the fence ends.
#[cfg_attr(not(feature = "engine-transcribe"), allow(dead_code))]
pub(crate) struct Fence {
    open: Option<(&'static str, Arc<dyn CardTrial>)>,
    ended: AtomicBool,
}

#[cfg_attr(not(feature = "engine-transcribe"), allow(dead_code))]
impl Fence {
    /// No fence: nothing to end.
    pub(crate) fn none() -> Self {
        Self {
            open: None,
            ended: AtomicBool::new(false),
        }
    }

    /// The model's run returned. Only the first such call ends the fence.
    pub(crate) fn ran(&self) {
        if let Some((model, trial)) = &self.open {
            if !self.ended.swap(true, Ordering::AcqRel) {
                trial.end(model);
            }
        }
    }

    /// Where the model loaded: on the processor nothing on a card is left
    /// to fence.
    pub(crate) fn loaded_on(&self, device: Device) {
        if device == Device::Processor {
            self.ran();
        }
    }
}

/// Begin `model`'s fence before it loads ([`CardTrial`]): only on a build
/// with a card to switch off, the card allowed, and a keeper installed.
#[cfg(feature = "engine-transcribe")]
pub(crate) fn begin(model: &'static str) -> (Fence, Place) {
    begin_with(model, GPU_SWITCHABLE && gpu_allowed(), TRIAL.get().cloned())
}

impl Drop for Fence {
    fn drop(&mut self) {
        self.ran();
    }
}

#[cfg_attr(not(feature = "engine-transcribe"), allow(dead_code))]
pub(crate) fn begin_with(
    model: &'static str,
    card_in_play: bool,
    trial: Option<Arc<dyn CardTrial>>,
) -> (Fence, Place) {
    let Some(trial) = trial.filter(|_| card_in_play) else {
        return (Fence::none(), Place::Default);
    };
    if !trial.begin(model) {
        tracing::warn!(
            model,
            "could not keep the graphics card fence; loading on the processor"
        );
        return (Fence::none(), Place::Processor);
    }
    let fence = Fence {
        open: Some((model, trial)),
        ended: AtomicBool::new(false),
    };
    (fence, Place::Default)
}

#[cfg(test)]
pub(crate) mod testing {
    use super::*;

    /// Records what the engines told it, in order.
    #[derive(Default)]
    pub(crate) struct Recorder {
        said: std::sync::Mutex<Vec<String>>,
        refuse: bool,
    }

    impl CardTrial for Recorder {
        fn begin(&self, model: &str) -> bool {
            self.said.lock().unwrap().push(format!("begin {model}"));
            !self.refuse
        }
        fn end(&self, model: &str) {
            self.said.lock().unwrap().push(format!("end {model}"));
        }
    }

    pub(crate) fn recorder(refuse: bool) -> (Arc<Recorder>, Arc<dyn CardTrial>) {
        let r = Arc::new(Recorder {
            refuse,
            ..Recorder::default()
        });
        let port: Arc<dyn CardTrial> = r.clone();
        (r, port)
    }

    pub(crate) fn said(r: &Recorder) -> Vec<String> {
        r.said.lock().unwrap().clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Nothing in this crate's tests allows it, so this is the value a
    /// process starts with.
    #[test]
    fn the_graphics_card_is_not_used_until_an_app_allows_it() {
        assert!(!ALLOWED.load(Ordering::Relaxed));
    }

    use testing::{recorder, said};

    #[test]
    fn a_fence_is_begun_before_the_load_and_ended_by_the_first_run_only() {
        let (r, port) = recorder(false);
        let (fence, place) = begin_with("parakeet", true, Some(port));
        assert_eq!(place, Place::Default, "the card may be used");
        assert_eq!(said(&r), ["begin parakeet"], "begun, nothing ended yet");
        fence.ran();
        fence.ran();
        assert_eq!(
            said(&r),
            ["begin parakeet", "end parakeet"],
            "once per instance"
        );
    }

    #[test]
    fn a_model_dropped_without_a_run_ends_its_fence_since_its_load_did_not_crash() {
        let (r, port) = recorder(false);
        drop(begin_with("parakeet", true, Some(port)));
        assert_eq!(said(&r), ["begin parakeet", "end parakeet"]);
    }

    #[test]
    fn a_fence_ended_by_a_run_is_not_ended_again_when_dropped() {
        let (r, port) = recorder(false);
        let (fence, _) = begin_with("parakeet", true, Some(port));
        fence.ran();
        drop(fence);
        assert_eq!(said(&r), ["begin parakeet", "end parakeet"]);
    }

    #[test]
    fn a_model_that_lands_on_the_processor_ends_its_fence_at_once() {
        for (device, ends) in [
            (Device::Processor, true),
            (Device::Card, false),
            (Device::Unknown, false),
        ] {
            let (r, port) = recorder(false);
            let (fence, _) = begin_with("cohere", true, Some(port));
            fence.loaded_on(device);
            assert_eq!(said(&r).len() == 2, ends, "{device:?}");
        }
    }

    #[test]
    fn a_fence_that_cannot_be_recorded_puts_that_load_on_the_processor() {
        let (r, port) = recorder(true);
        let (fence, place) = begin_with("parakeet", true, Some(port));
        assert_eq!(place, Place::Processor);
        fence.ran();
        assert_eq!(said(&r), ["begin parakeet"], "nothing to end");
    }

    #[test]
    fn nothing_is_fenced_without_a_card_in_play_or_a_port() {
        let (r, port) = recorder(false);
        let (fence, place) = begin_with("parakeet", false, Some(port));
        assert_eq!(place, Place::Default);
        fence.ran();
        assert!(said(&r).is_empty());
        let (fence, place) = begin_with("parakeet", true, None);
        assert_eq!(place, Place::Default);
        fence.ran();
    }

    #[test]
    fn parallel_loads_keep_their_own_fences() {
        let (r, port) = recorder(false);
        let (a, _) = begin_with("parakeet", true, Some(port.clone()));
        let (b, _) = begin_with("separator", true, Some(port));
        std::thread::scope(|scope| {
            scope.spawn(|| a.ran());
        });
        assert_eq!(
            said(&r),
            ["begin parakeet", "begin separator", "end parakeet"],
            "the separator's stays open"
        );
        std::thread::scope(|scope| {
            scope.spawn(|| b.ran());
        });
        assert_eq!(said(&r).last().map(String::as_str), Some("end separator"));
    }
}
