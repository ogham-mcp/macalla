// SPDX-License-Identifier: MIT
//! System audio: what this computer is playing, as the call's side of a
//! live meeting. On macOS, heard through a Core Audio process tap
//! (`mac.rs`); on Windows, through WASAPI loopback on the default outputs
//! (`windows.rs`); elsewhere, not at all.
//!
//! The same shape as the microphone in [`crate::audio`]: a callback or a
//! capture thread that copies samples into a ring, and
//! [`macalla_core::audio::chain::CaptureChain`] on the other end turning
//! them into 16 kHz mono. The rules that decide anything are in `pure.rs`,
//! the rules for rebuilding a capture in place in `rebuild.rs`, and the
//! poll loops that follow them in `follow.rs` (macOS) and `follow_legs.rs`
//! (Windows), apart from every device, and tested on every OS. The
//! downmix, the resample and that contract stay in `macalla_core::audio`.
//! Not called `tap`: `tap.rs` is the keyboard's event tap.
//!
//! Humble (Clean Architecture): this opens the tap, copies samples, and
//! decides nothing about them.
//!
//! On macOS:
//!
//! - **Never this process's output.** The tap is every process's output
//!   mixed to stereo, except this process's, so a sound this process plays
//!   is not heard as the call. Only this process is left out: in the desktop
//!   app a sound played by the web view is played by one of WebKit's helper
//!   processes, not by this one, and is heard.
//! - **The call stays audible.** The tap is unmuted: capturing a process's
//!   output does not take it away from the person's speakers.
//! - **A refused tap is silent, not an error.** macOS asks for "system audio
//!   recording" the first time the tap starts. Refused, the tap opens and
//!   starts as if granted and delivers correctly-clocked zeros. Nothing here
//!   treats zeros as a fault; whoever reads the samples judges by signal.
//! - **No entitlement beyond the usage string.** Observed on 2026-09-23 on a
//!   Mac mini (Apple M1, macOS 27.0), in a Macalla Dev-signed build with the
//!   hardened runtime on: the prompt appeared, was granted, and the tap
//!   delivered what the speakers played. The app's `Info.plist` carries
//!   `NSAudioCaptureUsageDescription`; nothing in its entitlements is for
//!   the tap.
//!
//! Peaks above full scale arrive and pass through untouched: 1.28 was
//! measured from a tap on 2026-09-22. Nothing here clamps them. Whether each
//! engine tolerates them has not been tested.
//!
//! macOS 14.2 or later, where process taps exist; the app requires macOS 26.
//! The tap's symbols are linked directly, so a binary holding this module
//! does not load on an older macOS at all, rather than reporting anything.
//!
//! On Windows:
//!
//! - **The whole output, this process's own sounds included.** Loopback
//!   hears everything an output device plays; nothing is left out.
//! - **Both default outputs.** Call apps play on the default communications
//!   device and everything else on the default console device. When they
//!   are one device it is heard once; when they differ both are heard and
//!   summed.
//! - **Silence keeps time.** An output playing nothing delivers nothing, so
//!   zeros are written against the wall clock in its place.
//! - **A changed default output is followed in place.** When the default
//!   output for either role changes, or a leg's device goes away, only the
//!   legs that changed are closed or opened: a leg still playing is kept,
//!   relabelled if its roles moved, and a new leg joins the mix lined up
//!   with it, so nothing is lost or shifted. Only when every leg is down
//!   is the gap written as zeros on the capture's timeline, as on macOS.
//!   Given up, by the same rules as on macOS, the capture ends with
//!   [`CaptureError::DeviceChanged`], keeping what came before.
//!
//! On every other platform [`SystemAudio::open`] is
//! [`OpenError::Unsupported`].

mod follow;
mod follow_legs;
mod pure;
mod rebuild;

#[cfg(target_os = "macos")]
#[path = "mac.rs"]
mod platform;

#[cfg(windows)]
#[path = "windows.rs"]
mod platform;

pub(crate) use pure::MAX_GAP_SECONDS;
pub use pure::MIN_RING_SECONDS;
pub use rebuild::RebuildReason;

/// Why system audio could not be opened. A live meeting with no system
/// audio is heard from the microphone alone, so each of these is a reason to
/// report, not a failed meeting.
#[derive(Debug, thiserror::Error)]
pub enum OpenError {
    /// This platform has no system audio capture here.
    #[error("system audio capture is not available on this platform")]
    Unsupported,

    /// Core Audio found no audio object for this process, so its output could
    /// not be left out of the tap. Not opened rather than risk hearing this
    /// process's own sounds as the call.
    #[error(
        "Core Audio has no audio object for this process, so its own output cannot be excluded"
    )]
    OwnProcessUnknown,

    /// A Core Audio call failed.
    #[error("Core Audio failed at {step:?}: OSStatus {status}")]
    CoreAudio { step: Step, status: i32 },

    /// The tap delivers audio in a format this does not read.
    #[error("the tap's format is not one this reads: {0:?}")]
    Format(TapFormat),

    /// The resampler could not be built for the tap's rate.
    #[error(transparent)]
    Chain(#[from] macalla_core::Error),

    /// A WASAPI call failed (Windows).
    #[error("WASAPI failed at {step:?}: HRESULT {hresult:#010x}")]
    Wasapi { step: WasapiStep, hresult: i32 },

    /// Windows has no default output device for either role, so there is
    /// nothing to hear the call through (Windows).
    #[error("there is no default audio output device")]
    NoRenderDevice,
}

/// What ends a capture that is running.
#[derive(Debug, thiserror::Error)]
pub enum CaptureError {
    /// The format the aggregate device's input delivers moved, and the
    /// capture could not be rebuilt for it (macOS). An output device dropping
    /// to a Bluetooth headset's call rate moves it. Core Audio's notice only
    /// prompts a re-read; when the re-read disagrees with what the capture
    /// was built for, or fails, or the device's rate disagrees with the
    /// stream's, the capture is rebuilt in place and the gap written as
    /// silence. This is reported when rebuilding is given up: six tries in a
    /// row failed, a minute passed without one that worked, or more than
    /// five worked in a minute. The capture ends here, keeping what came
    /// before.
    ///
    /// What came before a rebuild is up to one poll too generous: the reader
    /// drains the ring before it looks at the notice, so up to one poll of
    /// audio at the new rate, heard at the old one, can be in what is kept.
    #[error("the system audio format changed during the capture")]
    FormatChanged,

    /// The output devices heard are no longer the right ones, and the
    /// capture could not be rebuilt for the new ones (Windows). The default
    /// output for calls or for everything else changing, a device heard
    /// going away, or a capture thread failing for any other reason (its
    /// HRESULT in the log) rebuilds the legs that changed in place; this is
    /// reported when that is given up: six tries in a row failed, a minute
    /// passed without one that worked, or more than five worked in a
    /// minute. The capture ends here, keeping what came before.
    #[error("the system audio output device changed during the capture")]
    DeviceChanged,

    /// The resampler failed.
    #[error(transparent)]
    Chain(#[from] macalla_core::Error),
}

/// The Core Audio call that failed, in the order they are made (macOS).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    /// Finding this process's audio object, to leave it out.
    FindOwnProcess,
    CreateTap,
    ReadTapUid,
    ReadTapFormat,
    CreateAggregateDevice,
    /// Listening for a change to the tap's format or the device's rate.
    Listen,
    /// Reading the format the aggregate device's input stream delivers.
    ReadStreamFormat,
    /// Reading the rate the aggregate device says it runs at, to check the
    /// stream's against it after a notice.
    ReadNominalRate,
    CreateIoProc,
    /// Starting the aggregate device: the call that asks for permission.
    Start,
}

/// The tap's stream format, as Core Audio reports it: the parts this reads.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TapFormat {
    pub sample_rate: f64,
    pub channels: u32,
    pub bits_per_channel: u32,
    /// Linear PCM, not a compressed format.
    pub linear_pcm: bool,
    pub float: bool,
    /// One buffer per channel rather than one buffer of interleaved frames.
    pub non_interleaved: bool,
}

/// The rates Core Audio reports for a running capture, read on request,
/// for checking by hand what a format change did (macOS). Each is `None`
/// when it could not be read.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct DeviceRates {
    /// The rate the aggregate device's input stream says it delivers.
    pub stream: Option<f64>,
    /// The rate the aggregate device says it runs at.
    pub aggregate_nominal: Option<f64>,
    /// The rate the default output device says it runs at.
    pub output_nominal: Option<f64>,
}

/// One output heard on Windows, as a rebuild left it: for checking by hand
/// which legs a change of default output rebuilt.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct LegReport {
    /// The output device's endpoint id.
    pub id: String,
    /// It was, or for a dropped leg had been, the default console output.
    pub console: bool,
    /// It was, or had been, the default communications output.
    pub communications: bool,
    /// The rate, in Hz, and the channels its loopback delivers; `None` for
    /// a leg that could not be opened.
    pub format: Option<(u32, u16)>,
    /// What the rebuild did with it.
    pub fate: LegFate,
}

/// What a rebuild did with one Windows output leg.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum LegFate {
    /// Left as it was, playing throughout.
    Kept,
    /// Left playing, under the roles it has now.
    Relabelled,
    /// Opened, for an output newly heard or one whose capture was lost.
    Reopened,
    /// Closed: no longer a default output, or lost.
    Dropped,
    /// To be opened, but opening it failed; it is tried again.
    Failed,
}

/// The WASAPI step that failed, in the order they are made (Windows).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WasapiStep {
    /// Starting a capture thread, or hearing back from it.
    Thread,
    /// Joining COM on a capture thread.
    InitializeCom,
    CreateDeviceEnumerator,
    /// Finding the default output for a role.
    DefaultDevice,
    ReadDeviceId,
    /// Finding an output again, by its id, on its capture thread.
    GetDevice,
    ActivateClient,
    ReadMixFormat,
    /// Opening the client in shared loopback mode.
    Initialize,
    CreateEvent,
    SetEventHandle,
    GetCaptureClient,
    /// Listening for a change of default output.
    Listen,
    Start,
}

/// What this computer is playing, as a live source: on macOS less this
/// process's own output, on Windows all of it.
///
/// The same contract as the microphone's [`crate::audio::Capture`]: open,
/// play, drain as 16 kHz mono, finish. Dropping it stops the capture and
/// tears down everything it built, in reverse order.
pub struct SystemAudio {
    capture: platform::Capture,
}

impl SystemAudio {
    /// Open the capture and start it, in one step.
    pub fn start(ring_seconds: f32) -> Result<Self, OpenError> {
        let mut audio = Self::open(ring_seconds)?;
        audio.play()?;
        Ok(audio)
    }

    /// Build the capture without starting it: on macOS the tap, its private
    /// aggregate device and the callback; on Windows a loopback client and
    /// a thread per default output. `ring_seconds` is how far the reader
    /// may fall behind before samples are lost, as for the microphone, and
    /// never less than [`MIN_RING_SECONDS`].
    pub fn open(ring_seconds: f32) -> Result<Self, OpenError> {
        Ok(Self {
            capture: platform::Capture::open(ring_seconds)?,
        })
    }

    /// Start the capture. On macOS the first start asks the person for
    /// permission to record system audio; refused, it still starts, and
    /// delivers zeros. Calling it twice is a no-op.
    pub fn play(&mut self) -> Result<(), OpenError> {
        self.capture.play()?;
        tracing::info!(rate = self.capture.input_rate(), "system audio started");
        Ok(())
    }

    /// Drain whatever the capture has produced, as 16 kHz mono. On macOS a
    /// format that moves is followed: the capture is rebuilt in place, and
    /// what it misses meanwhile is written as zeros, so the output stays on
    /// meeting time. On Windows a change of default output is followed the
    /// same way, rebuilding only the outputs that changed. Fails once, when
    /// rebuilding is given up: with [`CaptureError::FormatChanged`] on
    /// macOS, [`CaptureError::DeviceChanged`] on Windows; what was drained
    /// before it is in `out`.
    pub fn poll_into(&mut self, out: &mut Vec<f32>) -> Result<usize, CaptureError> {
        self.capture.poll_into(out)
    }

    /// Stop the capture and flush the tail.
    pub fn finish_into(self, out: &mut Vec<f32>) -> Result<usize, CaptureError> {
        self.capture.finish_into(out)
    }

    /// The rate the capture delivers at; on macOS, since its last rebuild;
    /// on Windows, the first output's.
    pub fn input_rate(&self) -> u32 {
        self.capture.input_rate()
    }

    /// The channels the capture delivers; on Windows, the first output's.
    pub fn channels(&self) -> u16 {
        self.capture.channels()
    }

    /// Samples lost because the reader fell behind the capture. Put back as
    /// zeros, so the clock holds, but each one was real audio.
    pub fn overruns(&self) -> u64 {
        self.capture.overruns()
    }

    /// Samples of silence owed for the capture's own gaps (skipped cycles,
    /// a reconfigured device, sleep) that were counted rather than written
    /// into the ring; zeros written in place are not counted. Kept apart
    /// from [`SystemAudio::overruns`], which is the reader's lag.
    pub fn gaps(&self) -> u64 {
        self.capture.gaps()
    }

    /// How many times the capture was rebuilt in place after its device or
    /// format changed, rather than ended. On Windows, a rebuild is one that
    /// closed or opened a leg: a notice that named the outputs already
    /// heard is not counted.
    pub fn rebuilds(&self) -> u64 {
        self.capture.rebuilds()
    }

    /// The rates Core Audio reports now, read here: for checking by hand.
    /// `None` off macOS.
    pub fn device_rates(&self) -> Option<DeviceRates> {
        #[cfg(target_os = "macos")]
        return Some(self.capture.device_rates());
        #[cfg(not(target_os = "macos"))]
        None
    }

    /// Why the capture was last rebuilt, if it ever was.
    pub fn last_rebuild(&self) -> Option<RebuildReason> {
        self.capture.last_rebuild()
    }

    /// What the last try at a rebuild did with each output heard: kept,
    /// relabelled, reopened, dropped, or failed to open (Windows). Empty
    /// before any try, and always empty off Windows: for checking by hand.
    pub fn last_legs(&self) -> Vec<LegReport> {
        #[cfg(windows)]
        return self.capture.last_legs().to_vec();
        #[cfg(not(windows))]
        Vec::new()
    }
}

#[cfg(not(any(target_os = "macos", windows)))]
mod platform {
    use super::{CaptureError, OpenError};

    /// Never made: [`Capture::open`] is the only way to one, and it refuses.
    pub(super) enum Capture {}

    impl Capture {
        pub(super) fn open(_ring_seconds: f32) -> Result<Self, OpenError> {
            Err(OpenError::Unsupported)
        }
        pub(super) fn play(&mut self) -> Result<(), OpenError> {
            match *self {}
        }
        pub(super) fn poll_into(&mut self, _out: &mut Vec<f32>) -> Result<usize, CaptureError> {
            match *self {}
        }
        pub(super) fn finish_into(self, _out: &mut Vec<f32>) -> Result<usize, CaptureError> {
            match self {}
        }
        pub(super) fn input_rate(&self) -> u32 {
            match *self {}
        }
        pub(super) fn channels(&self) -> u16 {
            match *self {}
        }
        pub(super) fn overruns(&self) -> u64 {
            match *self {}
        }
        pub(super) fn gaps(&self) -> u64 {
            match *self {}
        }
        pub(super) fn rebuilds(&self) -> u64 {
            match *self {}
        }
        pub(super) fn last_rebuild(&self) -> Option<super::RebuildReason> {
            match *self {}
        }
    }
}

#[cfg(test)]
mod tests {
    #[cfg(not(any(target_os = "macos", windows)))]
    #[test]
    fn elsewhere_system_audio_is_unsupported() {
        use super::*;
        assert!(matches!(
            SystemAudio::open(1.0),
            Err(OpenError::Unsupported)
        ));
        assert!(matches!(
            SystemAudio::start(1.0),
            Err(OpenError::Unsupported)
        ));
    }
}
