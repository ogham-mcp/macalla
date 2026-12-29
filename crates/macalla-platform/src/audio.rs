// SPDX-License-Identifier: MIT
//! The microphone: a cpal input stream filling a ring that `macalla-core`
//! drains.
//!
//! This is the device half of capture and it lives here, not in the core, for
//! this reason: `cpal` is a vendor library over a device, and
//! on Linux it pulls `alsa-sys`, which made the domain crate impossible to
//! cross-compile. Everything downstream of the ring -- downmix, resample, the
//! 16 kHz mono contract -- stays in `macalla_core::audio` and is tested from
//! fixtures with no microphone.
//!
//! Adapters here are humble (Clean Architecture): this module opens a device,
//! copies samples, and makes no decision about them.

use crate::{Error, Result};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use macalla_core::audio::chain::CaptureChain;
use macalla_core::audio::ring::{capture_ring, CaptureSink};
use std::sync::atomic::{AtomicU64, AtomicU8, Ordering};
use std::sync::Arc;

/// What the stream's error callback saw.
///
/// Atomics only, deliberately: cpal calls the error callback from a helper
/// thread for device faults but **from the realtime audio thread** for overload
/// notifications (`cpal-0.18.2/src/host/coreaudio/macos/mod.rs:183`). A mutex
/// or an allocation in here would be a priority-inversion bug that only shows
/// up as a glitch under load.
#[derive(Debug, Default)]
struct Faults {
    /// A [`Fatal`] discriminant, or `NONE`. Set once, read once.
    fatal: AtomicU8,
    /// Non-fatal stream errors: overloads, and reroutes that cpal handled.
    /// Counted so a dropout can be attributed rather than guessed at.
    warnings: AtomicU64,
}

/// The two ways a stream can stop being worth reading from. Both need the user
/// to do something, and they need to do different things, which is the whole
/// reason this is not one flag.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Fatal {
    /// The stream is dead and must be rebuilt.
    Lost = 1,
    /// The OS refused the microphone.
    Denied = 2,
}

const NONE: u8 = 0;

impl Faults {
    fn record(&self, e: &cpal::Error) {
        let fatal = match e.kind() {
            // cpal's macOS backend PAUSES the audio unit and then calls us, so
            // there is nothing left to read. StreamInvalidated is what a
            // Bluetooth headset produces when it switches A2DP -> HFP and the
            // device's nominal sample rate changes underneath the stream.
            cpal::ErrorKind::StreamInvalidated
            | cpal::ErrorKind::DeviceNotAvailable
            | cpal::ErrorKind::HostUnavailable => Fatal::Lost,

            cpal::ErrorKind::PermissionDenied => Fatal::Denied,

            // DeviceChanged is explicitly NOT fatal: cpal documents that the
            // route moved, capture continues on the new device, and no rebuild
            // is required. Counting it is right; aborting on it would end a
            // dictation because someone unplugged their headphones.
            _ => {
                self.warnings.fetch_add(1, Ordering::Relaxed);
                return;
            }
        };
        // First fault wins. A dead stream often emits several, and the first is
        // the one that explains the rest.
        let _ = self
            .fatal
            .compare_exchange(NONE, fatal as u8, Ordering::AcqRel, Ordering::Relaxed);
    }

    /// Report a fatal fault at most once, so a polling loop cannot spin on it.
    fn take_fatal(&self) -> Option<Fatal> {
        match self.fatal.swap(NONE, Ordering::AcqRel) {
            x if x == Fatal::Lost as u8 => Some(Fatal::Lost),
            x if x == Fatal::Denied as u8 => Some(Fatal::Denied),
            _ => None,
        }
    }

    fn warnings(&self) -> u64 {
        self.warnings.load(Ordering::Relaxed)
    }

    /// Whether the device went away, without clearing the fault: the stream
    /// may still be polled, and the poll must still report it.
    fn is_lost(&self) -> bool {
        self.fatal.load(Ordering::Acquire) == Fatal::Lost as u8
    }
}

/// A live microphone: a cpal input stream writing into a ring, with
/// [`CaptureChain`](macalla_core::audio::chain::CaptureChain) on the other end.
///
/// The stream stops when this is dropped. Note that cpal's `Stream` is not
/// `Send` on every platform, so build a `Capture` on the thread that will poll
/// it -- which is the pipeline thread, never the UI thread and never the audio
/// callback.
pub struct Capture {
    /// Held only so that dropping `Capture` stops the device.
    _stream: cpal::Stream,
    chain: CaptureChain,
    faults: Arc<Faults>,
    playing: bool,
    device_name: String,
    input_rate: u32,
    channels: u16,
    /// Kept so the stream can be rebuilt on the same device when its sample
    /// rate moves underneath us. See [`recovery_for`].
    dev: cpal::Device,
    ring_seconds: f32,
    /// How many times the stream was rebuilt mid-capture. Non-zero means a
    /// short gap in the audio around the rebuild.
    reopens: u64,
    /// Shared with every stream this capture builds, so a rebuild neither
    /// resets the skipped count nor loses track of the time.
    shared: Arc<Shared>,
}

/// What every stream one capture builds shares with the next. Written by the
/// audio callback with relaxed atomic stores: no lock, nothing to wait for.
#[derive(Debug)]
struct Shared {
    /// Frames owed as zeros, for [`Capture::skipped`].
    skipped: AtomicU64,
    /// Where the last stream whose [`CycleClock`] was set expected its next
    /// cycle to start, in nanoseconds on the device's timeline, or
    /// [`NO_CYCLE`] if no stream's clock has been set. A clock is set by a
    /// second believed stamp, or, after a rebuild, by the first believable
    /// stamp, which owed the gap ([`CycleClock::settled_next`]). The stream
    /// a rebuild puts in its place owes the time from here to its own first
    /// believable stamp as zeros. A stream rebuilt before its clock is set,
    /// including one with no believable stamp yet, leaves the value as
    /// it found it, so the one after owes from the last end that was set,
    /// and owes again whatever that stream delivered: usually a cycle or
    /// two, but all of its audio if none of its stamps was believable,
    /// which can be many cycles. Each gap is still at most
    /// [`MAX_GAP_SECONDS`], so the microphone runs ahead by at most that.
    next_cycle: AtomicU64,
}

/// [`Shared::next_cycle`] before any stream has delivered a cycle.
const NO_CYCLE: u64 = u64::MAX;

impl Default for Shared {
    fn default() -> Self {
        Self {
            skipped: AtomicU64::new(0),
            next_cycle: AtomicU64::new(NO_CYCLE),
        }
    }
}

/// What to do about a fatal stream fault.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Recovery {
    /// The device is still there and now runs at this rate: it changed its
    /// sample rate, which is what a Bluetooth headset does when the
    /// microphone activates (A2DP at 48 kHz to HFP at 16 kHz). cpal
    /// invalidates the stream; rebuild it at the new rate and carry on.
    Reopen { rate: u32 },
    /// Tell the caller. The device is gone, or the OS refused it.
    Report,
}

/// Decide from the fault and the device's rate now against the rate the
/// stream was built for. Pure, so the rule is tested without a device: the
/// first version of this file sized the resampler once, at open, and the
/// task that found it noted that a slower headset would have produced audio
/// at the wrong speed and a transcript of nonsense.
fn recovery_for(fault: Fatal, built_rate: u32, rate_now: Option<u32>) -> Recovery {
    match (fault, rate_now) {
        (Fatal::Lost, Some(rate)) if rate != built_rate => Recovery::Reopen { rate },
        _ => Recovery::Report,
    }
}

/// The parts of a capture that a rebuild replaces.
struct Built {
    stream: cpal::Stream,
    chain: CaptureChain,
    faults: Arc<Faults>,
    input_rate: u32,
    channels: u16,
}

/// A ring holding `ring_seconds` of the device's audio, at least
/// [`MIN_RING_SECONDS`], and the chain that drains it to 16 kHz mono. Apart from [`build_for`] so the
/// reader's side is tested without a device.
///
/// What the ring drops when the reader falls behind comes back out of the
/// chain as zeros of the same length, and so does any part of a skipped
/// stretch that did not fit in the ring ([`CycleClock`]). A live meeting needs that: its
/// turns are placed by sample count against the other voice's. Dictation
/// does not mind: the zeros are silence where audio was lost either way,
/// and its voice gate hears them as the room's quiet.
fn chain_for(
    input_rate: u32,
    channels: u16,
    ring_seconds: f32,
) -> macalla_core::Result<(CaptureSink, CaptureChain)> {
    let frames = (ring_seconds.max(MIN_RING_SECONDS) * input_rate as f32) as usize;
    let (sink, source) = capture_ring(frames * channels as usize, channels);
    let chain = CaptureChain::new(source, channels, input_rate)?.filling_overruns();
    Ok((sink, chain))
}

/// Build a stream and its chain for the device's current default config.
fn build_for(
    dev: &cpal::Device,
    device_name: &str,
    ring_seconds: f32,
    shared: &Arc<Shared>,
) -> Result<Built> {
    let supported = dev
        .default_input_config()
        .map_err(|e| Error::Audio(format!("{device_name}: default input config: {e}")))?;
    let sample_format = supported.sample_format();
    let config: cpal::StreamConfig = supported.into();
    let input_rate = config.sample_rate;
    let channels = config.channels;

    let (sink, chain) = chain_for(input_rate, channels, ring_seconds)
        .map_err(|e| Error::Audio(format!("{device_name}: {e}")))?;

    // NOT just a log line. On macOS cpal watches the device's nominal
    // sample rate and, when it changes, PAUSES the audio unit and reports
    // StreamInvalidated ("Device sample rate changed"). A Bluetooth headset
    // switching A2DP -> HFP does exactly that, mid-dictation. Logging it at
    // warn and carrying on means the user sees "no speech was detected" and
    // is never told the microphone stopped.
    let faults = Arc::new(Faults::default());
    let on_error = {
        let faults = Arc::clone(&faults);
        move |e: cpal::Error| {
            tracing::warn!(error = %e, kind = ?e.kind(), "audio input stream error");
            faults.record(&e);
        }
    };
    let stream = match sample_format {
        cpal::SampleFormat::F32 => build_stream::<f32>(dev, config, sink, on_error, shared),
        cpal::SampleFormat::I16 => build_stream::<i16>(dev, config, sink, on_error, shared),
        cpal::SampleFormat::I32 => build_stream::<i32>(dev, config, sink, on_error, shared),
        cpal::SampleFormat::I8 => build_stream::<i8>(dev, config, sink, on_error, shared),
        cpal::SampleFormat::U8 => build_stream::<u8>(dev, config, sink, on_error, shared),
        other => Err(Error::Audio(format!(
            "{device_name}: unsupported sample format {other}"
        ))),
    }?;
    tracing::debug!(
        device = %device_name,
        rate = input_rate,
        channels,
        format = %sample_format,
        "capture stream built"
    );
    Ok(Built {
        stream,
        chain,
        faults,
        input_rate,
        channels,
    })
}

impl Capture {
    /// Open an input device and start capturing.
    ///
    /// `device` is a name from [`input_device_names`], or `None` for the system
    /// default. `ring_seconds` is how far the pipeline thread may fall behind
    /// before samples are lost; 30 is about 11 MB at 48 kHz stereo and is a
    /// sane default against the 400 MB idle budget.
    /// Open an input device and start capturing, in one step.
    ///
    /// Equivalent to [`Capture::open`] followed by [`Capture::play`]. Use it
    /// where there is nothing to overlap the cost with; a trigger that knows in
    /// advance that a dictation is coming should open early and play late.
    pub fn start(device: Option<&str>, ring_seconds: f32) -> Result<Self> {
        let mut capture = Self::open(device, ring_seconds)?;
        capture.play()?;
        Ok(capture)
    }

    /// Build the input stream **without starting it**.
    ///
    /// This is the expensive half and the whole reason the two are separable.
    /// Measured 2026-09-08 on a cold Sony WH-1000XM2 over Bluetooth: building
    /// the stream took 2788.5 ms and playing it took 139.8 ms, so 95% of the
    /// cost of opening a microphone can be paid before the user presses
    /// anything. On a built-in microphone the whole thing is ~115 ms and this
    /// distinction does not matter.
    ///
    /// **Observed 2026-09-08, and the prewarm depends on it: an armed stream
    /// does NOT light the macOS recording indicator.** The dot stayed dark
    /// while the stream was built and not playing, and lit as soon as it
    /// played -- that second half is the control, and without it "I saw no
    /// dot" would not be distinguishable from "I was looking at the wrong
    /// thing".
    ///
    /// This is load bearing. The reason capture is opened per-dictation rather
    /// than at startup is so the orange dot means "recording" and not
    /// "installed". If a future macOS lights it on an armed stream, the prewarm
    /// goes, not the indicator.
    ///
    /// The ignored test at the bottom of this file re-makes the observation,
    /// and it waits for a keypress rather than a timer because the whole point
    /// is that a person has to look.
    ///
    /// An armed stream that is never played still stops when it is dropped.
    pub fn open(device: Option<&str>, ring_seconds: f32) -> Result<Self> {
        let host = cpal::default_host();
        let dev = match device {
            Some(want) => host
                .input_devices()
                .map_err(|e| Error::Audio(format!("listing input devices: {e}")))?
                .find(|d| {
                    d.description()
                        .map(|desc| desc.name() == want)
                        .unwrap_or(false)
                })
                .ok_or_else(|| Error::Audio(format!("no input device named {want:?}")))?,
            None => host
                .default_input_device()
                .ok_or_else(|| Error::Audio("no default input device".into()))?,
        };
        let device_name = dev
            .description()
            .map(|d| d.name().to_string())
            .unwrap_or_else(|_| "unknown".into());
        let shared = Arc::new(Shared::default());
        let built = build_for(&dev, &device_name, ring_seconds, &shared)?;
        tracing::debug!(device = %device_name, "capture armed (stream built, not playing)");
        Ok(Self {
            _stream: built.stream,
            chain: built.chain,
            faults: built.faults,
            playing: false,
            device_name,
            input_rate: built.input_rate,
            channels: built.channels,
            dev,
            ring_seconds,
            reopens: 0,
            shared,
        })
    }

    /// The device's default input rate now, if it can be asked.
    fn rate_now(&self) -> Option<u32> {
        self.dev
            .default_input_config()
            .ok()
            .map(|c| c.sample_rate())
    }

    /// Rebuild the stream at the device's new rate and resume. What the old
    /// chain still held goes into `out` first, so nothing captured before
    /// the switch is lost. The time the switch itself took (about 2.8 s for
    /// a Bluetooth headset moving to its call profile) is owed as zeros at
    /// the new rate, before the new stream's first audio: the old stream's
    /// clock leaves where it expected its next cycle in [`Shared`], and the
    /// new stream's first believable stamp owes the time from there, at
    /// most [`MAX_GAP_SECONDS`] ([`CycleClock::resumed`]). Counted in
    /// [`Capture::skipped`]. A stamp that cannot be true is passed over and
    /// the gap measured from the next that can, so the cycles before it are
    /// owed again, about 10 ms too much each. Only when the stream before
    /// had its clock set: a second stamp believed, or, if it was itself a
    /// rebuild, the first believable stamp, which owed its own gap. A first
    /// stream rebuilt before that
    /// (opening the microphone can itself switch a headset's profile) owes
    /// nothing for the switch. **Only where the stamps are
    /// used** ([`FILLS_SKIPPED_CYCLES`]): on Linux the gap is not filled, and the
    /// sample count runs behind by the switch, as it does by a skipped
    /// cycle there. Overruns within a stream are filled everywhere; see
    /// [`chain_for`].
    fn reopen(&mut self, out: &mut Vec<f32>, rate: u32) -> Result<()> {
        let _ = self.chain.finish_into(out);
        let built = build_for(
            &self.dev,
            &self.device_name,
            self.ring_seconds,
            &self.shared,
        )?;
        tracing::warn!(
            device = %self.device_name,
            from = self.input_rate,
            to = rate,
            "the microphone changed its sample rate; stream rebuilt"
        );
        self._stream = built.stream;
        self.chain = built.chain;
        self.faults = built.faults;
        self.input_rate = built.input_rate;
        self.channels = built.channels;
        self.reopens += 1;
        if self.playing {
            self._stream.play().map_err(|e| {
                Error::Audio(format!("{}: restarting the stream: {e}", self.device_name))
            })?;
        }
        Ok(())
    }

    /// Start the device. Cheap if [`Capture::open`] already ran, which is the
    /// point: this is what a keypress pays for.
    ///
    /// Calling it twice is a no-op rather than an error, so a caller does not
    /// have to track whether a capture was armed or started.
    pub fn play(&mut self) -> Result<()> {
        if self.playing {
            return Ok(());
        }
        self._stream
            .play()
            .map_err(|e| Error::Audio(format!("{}: starting the stream: {e}", self.device_name)))?;
        self.playing = true;
        tracing::info!(device = %self.device_name, rate = self.input_rate, "capture started");
        Ok(())
    }

    /// Drain whatever the callback has produced, as 16 kHz mono.
    ///
    /// Note the order: whatever the ring held is appended to `out` FIRST, and
    /// only then is a fatal device fault reported. So an `Err` here still
    /// leaves the audio captured up to that point in `out`, and the caller can
    /// transcribe it rather than throwing away a part-finished dictation. The
    /// fault is reported once and then cleared, so a polling loop does not spin
    /// on it.
    pub fn poll_into(&mut self, out: &mut Vec<f32>) -> Result<usize> {
        let n = self.chain.poll_into(out).map_err(resample_failed)?;
        if let Some(f) = self.faults.take_fatal() {
            match recovery_for(f, self.input_rate, self.rate_now()) {
                Recovery::Reopen { rate } => self.reopen(out, rate)?,
                Recovery::Report => return Err(self.fatal_error(f)),
            }
        }
        Ok(n)
    }

    /// Stop capturing and flush the tail.
    pub fn finish_into(mut self, out: &mut Vec<f32>) -> Result<usize> {
        let n = self.chain.finish_into(out).map_err(resample_failed)?;
        if let Some(f) = self.faults.take_fatal() {
            return Err(self.fatal_error(f));
        }
        Ok(n)
    }

    /// A denied microphone gets the permission error, so onboarding can send
    /// the user to System Settings instead of reporting a generic audio fault.
    fn fatal_error(&self, f: Fatal) -> Error {
        match f {
            Fatal::Lost => Error::DeviceLost(self.device_name.clone()),
            Fatal::Denied => Error::Permission {
                permission: crate::Permission::Microphone,
            },
        }
    }

    /// Non-fatal stream errors since the device opened: overloads, and route
    /// changes cpal absorbed. Non-zero means a gap in the audio the user may
    /// hear as a missing word -- distinct from [`Capture::overruns`], which is
    /// this process falling behind rather than the device.
    pub fn stream_warnings(&self) -> u64 {
        // A rebuild is a gap too, and the faults it counted went with the
        // old stream.
        self.faults.warnings() + self.reopens
    }

    /// How many times the stream was rebuilt because the device changed its
    /// sample rate mid-capture.
    pub fn reopens(&self) -> u64 {
        self.reopens
    }

    pub fn device_name(&self) -> &str {
        &self.device_name
    }

    /// Whether the device went away under this stream. An armed stream is
    /// not polled, so this is how its owner finds out: a USB microphone
    /// unplugged and plugged back returns under the same name, while the
    /// stream built on it before stays dead, and on Windows playing it then
    /// fails with "Stream command channel closed". Drop it and open again.
    pub fn is_lost(&self) -> bool {
        self.faults.is_lost()
    }

    pub fn input_rate(&self) -> u32 {
        self.input_rate
    }

    pub fn channels(&self) -> u16 {
        self.channels
    }

    /// Samples lost because the pipeline thread fell behind. Non-zero means a
    /// dropout the user probably heard as a missing word. They came out of
    /// [`Capture::poll_into`] as zeros of the same length, so the count of
    /// samples kept pace; this says how many of those zeros there were.
    pub fn overruns(&self) -> u64 {
        self.chain.overruns()
    }

    /// Frames the device skipped, by its own timestamps, since the capture
    /// opened, rebuilds included, and the time each rebuild took
    /// ([`Capture::reopen`]). They came out of [`Capture::poll_into`] as
    /// zeros of the same length. Frames at the rate of the stream that owed
    /// them, where [`Capture::overruns`] counts samples. Always 0 where the
    /// timestamps are not used (Linux).
    pub fn skipped(&self) -> u64 {
        self.shared.skipped.load(Ordering::Relaxed)
    }
}

/// The chain reports core errors (a resampler that could not run). Out here
/// they are just audio failures, so they carry across as one variant rather
/// than adding a `From` that would make every core error look like an audio
/// one.
fn resample_failed(e: macalla_core::Error) -> Error {
    Error::Audio(e.to_string())
}

/// Samples in the callback's conversion buffer.
const CONVERT: usize = 1_024;

/// How many samples the callback converts and writes at a time: the most
/// whole frames of `channels` that fit in [`CONVERT`]. The ring takes whole
/// frames, and 1,024 is not a multiple of three or six channels.
fn chunk_step(channels: u16) -> usize {
    let frame = (channels as usize).clamp(1, CONVERT);
    CONVERT / frame * frame
}

/// The longest skipped stretch owed as silence, in seconds: one number with
/// the system-audio tap, so a long jump in either voice's stamps is owed
/// the same, and no more. It bounds the stamp arithmetic only: whether a
/// sleep moves the microphone's stamp at all is not established (on macOS
/// it is host time, which may stand still while the Mac sleeps).
use crate::system_audio::MAX_GAP_SECONDS;

/// The most of a skipped stretch the callback writes as zeros itself, in
/// seconds: all of it, up to the cap. Zeros written in place come out before
/// the audio after the skip; zeros left for the reader
/// ([`CaptureSink::skip_frames`]) would come out after it, a second or more
/// out of place. The copy is bounded by the cap: ten seconds at 48 kHz
/// stereo is under 4 MB of zeros, about a millisecond's memset, and only on
/// a skip of that length. The ring is never smaller than
/// [`MIN_RING_SECONDS`], so an empty ring always has room. Into a ring
/// already nearly full the zeros are cut short to what fits and the rest is
/// counted, so the reader's total is still exact, though those zeros then
/// land up to one poll late.
const IN_BAND_GAP_SECONDS: u32 = MAX_GAP_SECONDS;

/// The smallest microphone ring, in seconds: the most of a skip written in
/// place ([`IN_BAND_GAP_SECONDS`]) and two seconds of margin for the speech
/// after it while the reader catches up. A caller asking for less gets
/// this: the permission probe's one second becomes twelve, about 4.6 MB at
/// 48 kHz stereo, for the moment it is open. Dictation and meetings ask for
/// thirty.
const MIN_RING_SECONDS: f32 = (IN_BAND_GAP_SECONDS + 2) as f32;

/// Whether the callback reads cpal's capture timestamps to find cycles the
/// device skipped, on this platform. What cpal 0.18 puts in
/// `InputCallbackInfo::timestamp().capture`:
///
/// - **macOS (Core Audio):** the input cycle's `mHostTime` less a fixed
///   latency. The HAL stamps every cycle on its own timeline, so a skipped
///   cycle shows as a jump. Used.
/// - **Windows (WASAPI):** the QPC time `GetBuffer` reports for the first
///   frame of the packet, which is the engine's record of when it was
///   captured, so a packet the engine dropped shows as a jump. Used. cpal
///   does not pass on WASAPI's timestamp-error flag, which is why
///   [`CycleClock`] refuses stamps that cannot be true.
///   **Known limit:** a driver that stamps packets when they are read
///   rather than when they were captured makes a late read look like a
///   skip, and zeros are owed for audio that was in fact delivered. cpal
///   does report WASAPI's data-discontinuity flag, as a stream error; that
///   flag, not the stamps, is the sound basis for this on Windows, and the
///   stamps are used until it is.
/// - **Linux (ALSA):** depends on the device, chosen inside cpal where this
///   code cannot see it: a DMA interrupt time, a link timestamp, or, through
///   the PulseAudio and PipeWire plugins most desktops use, the time the
///   callback woke less the reported delay, which carries the scheduler's
///   jitter. Not used: a skipped cycle there costs its audio, as before,
///   and the sample count runs behind the wall clock by it, and so does the
///   time a rate-change rebuild takes ([`Capture::reopen`]). Linux has no
///   system-audio source for a meeting, so no second voice is misplaced.
const FILLS_SKIPPED_CYCLES: bool = cfg!(any(target_os = "macos", windows));

/// Where the device's capture timestamps say the next cycle should start,
/// so that a cycle the device skipped is owed as zeros.
///
/// Each cycle is checked against the one before it, not against the start,
/// so the device's clock drifting from the host's never adds up to a gap.
/// A stamp is believed only when it could be true; anything else costs
/// nothing and leaves the clock running on the frames delivered:
///
/// - A cycle with no frames is ignored: it owes nothing, moves nothing and
///   is not the cycle before for the one after it.
/// - The first two stamps only set the clock. A stream's first stamp is the
///   one a driver is likeliest to get wrong.
/// - Except, after a rebuild ([`CycleClock::resumed`]), the first
///   believable stamp owes the time since the last set stream's next cycle
///   was due ([`Shared::next_cycle`]), once, to the nearest frame rather
///   than in cycles, at most [`MAX_GAP_SECONDS`]. Believable here means no
///   later than its own callback and no earlier than the old stream's
///   audio ended. Between those two, a wrong stamp can owe at most the time
///   from capture to callback too much, a few milliseconds; waiting for a
///   second stamp to vouch for it would put the zeros after the new
///   stream's first cycle instead of before it. A stamp outside them is
///   passed over and the gap waits for the next, so the cycles passed over
///   are owed again, about 10 ms too much each. The clock then starts
///   afresh at the believable stamp: the stamp after it only sets the
///   clock.
/// - The jitter allowance is a quarter of a cycle, and at least 1 ms, the
///   cycle being the shorter of this one and the one before.
/// - Within the allowance of where it was expected, early or late, a stamp
///   is trusted: the clock moves to it.
/// - Later by more, but by less than one cycle less the allowance, is a
///   stamp that wandered: owed nothing, and not trusted, so the clock runs
///   on by the frames delivered. A skip that follows it is still measured
///   from where the clock says the cycle was due.
/// - Later by more still is a skip: owed in whole cycles of the cycle
///   before, the lateness rounded to the nearest, at most
///   [`MAX_GAP_SECONDS`], and the clock moves to the new stamp. A device
///   skips whole cycles; owing the stamp's exact lateness would move the
///   microphone's samples by its wander, for good.
/// - A capture time after its own callback's time cannot be true.
/// - Earlier than expected by more than the allowance cannot be true on a
///   monotonic clock, once. Two such stamps in a row that agree with each
///   other are a timeline that really moved, and the clock follows them.
#[derive(Debug, Clone)]
struct CycleClock {
    rate: u64,
    max_gap: u64,
    /// The nanosecond the next cycle should start at, once a stamp was seen.
    next: Option<u128>,
    /// Where the next cycle would start if the last early stamp was true.
    early: Option<u128>,
    /// Whether the second stamp has been seen, after which gaps are owed.
    settled: bool,
    /// Frames in the last cycle seen: the unit a skip is owed in.
    cycle: u64,
    /// Where the stream before a rebuild expected its next cycle, until
    /// this clock's first believable stamp owes the gap from there.
    resumed: Option<u128>,
    /// Whether a rebuilt stream's first believable stamp passed the checks
    /// in [`CycleClock::rebuild_gap`], which sets the clock for handing on
    /// as a second stamp would.
    anchored: bool,
}

impl CycleClock {
    fn new(rate: u32) -> Self {
        let rate = u64::from(rate.max(1));
        Self {
            rate,
            max_gap: rate * u64::from(MAX_GAP_SECONDS),
            next: None,
            early: None,
            settled: false,
            cycle: 0,
            resumed: None,
            anchored: false,
        }
    }

    /// A clock for a stream rebuilt in place of one that expected its next
    /// cycle at `next` nanoseconds on the same device's timeline. Nanoseconds
    /// carry across a rate change as they are; the gap is turned into frames
    /// at this clock's rate.
    fn resumed(rate: u32, next: u64) -> Self {
        Self {
            resumed: Some(u128::from(next)),
            ..Self::new(rate)
        }
    }

    fn nanos(&self, frames: u64) -> u128 {
        u128::from(frames) * 1_000_000_000 / u128::from(self.rate)
    }

    /// The zero frames owed before a cycle of `frames` frames whose first
    /// frame was captured at `capture`, delivered at `callback`.
    fn advance(
        &mut self,
        capture: cpal::StreamInstant,
        callback: cpal::StreamInstant,
        frames: usize,
    ) -> usize {
        if frames == 0 {
            return 0;
        }
        let at = capture.as_nanos();
        let frames = frames as u64;
        let length = self.nanos(frames);
        if let Some(owed) = self.rebuild_gap(at, callback.as_nanos()) {
            // The first good stamp after a rebuild starts the clock afresh,
            // as a stream's first stamp does: the one after it only sets it.
            self.cycle = frames;
            self.next = Some(at + length);
            self.early = None;
            self.settled = false;
            return owed;
        }
        let previous = std::mem::replace(&mut self.cycle, frames);
        let Some(next) = self.next else {
            self.next = Some(at + length);
            return 0;
        };
        // A quarter of a cycle, and at least 1 ms, in either direction.
        let unit = self.nanos(previous.min(frames));
        let jitter = self.nanos((previous.min(frames) / 4).max(self.rate / 1_000));
        let believable = at <= callback.as_nanos();
        if !believable || at + jitter < next {
            // Followed only if the last early stamp foresaw this one.
            let agrees = believable
                && self
                    .early
                    .is_some_and(|foreseen| foreseen.abs_diff(at) <= jitter);
            self.early = believable.then_some(at + length);
            self.next = Some(if agrees { at + length } else { next + length });
            return 0;
        }
        self.early = None;
        let late = at.saturating_sub(next);
        if !self.settled || late <= jitter {
            self.settled = true;
            self.next = Some(at + length);
            return 0;
        }
        if late + jitter < unit {
            // Wandered, not skipped: owe nothing, trust nothing.
            self.next = Some(next + length);
            return 0;
        }
        self.next = Some(at + length);
        // Counted in the length it is paid in, so a shorter cycle after the
        // skip does not count the same time twice.
        let skipped = self.nanos(previous);
        if skipped == 0 {
            return 0;
        }
        let cycles = (late + skipped / 2) / skipped;
        let owed = u128::from(previous) * cycles;
        owed.min(u128::from(self.max_gap)) as usize
    }

    /// The zero frames owed before a rebuilt stream's first good cycle,
    /// captured at `at` and delivered at `callback`: the time since the
    /// stream before expected its next cycle, at this stream's rate, to the
    /// nearest frame and at most [`MAX_GAP_SECONDS`]. Owed once, by the first
    /// stamp that could be true. A stamp after its own callback, or before
    /// the old stream's audio ended, cannot be: `None`, and the gap waits
    /// for the next stamp. The rejected cycles' audio is then owed again,
    /// about 10 ms too much for each, which puts the microphone that much
    /// ahead. `None` too when there is no gap to owe.
    fn rebuild_gap(&mut self, at: u128, callback: u128) -> Option<usize> {
        let ended = self.resumed?;
        if at > callback || at < ended {
            return None;
        }
        self.resumed = None;
        self.anchored = true;
        let frames = ((at - ended) * u128::from(self.rate) + 500_000_000) / 1_000_000_000;
        Some(frames.min(u128::from(self.max_gap)) as usize)
    }

    /// [`CycleClock::next`] as [`Shared::next_cycle`] holds it, once the
    /// clock is set: a stamp after the first was believed (no later than
    /// its callback and not earlier than expected; how late it was does
    /// not matter), or a rebuilt stream's first believable stamp owed the
    /// gap. Before that, and always while a rebuilt stream has had no
    /// believable stamp, `None`: a stream's first stamp may be wrong (cpal
    /// passes a zero host time on macOS, and a stamp WASAPI flagged as
    /// wrong on Windows, straight through), and owing from it could owe the
    /// whole cap. A rebuilt stream's believable stamp is different: it was
    /// bounded below by where the stream before ended, so it cannot run the
    /// gap back, and if it is not trusted to hand on, the stream after owes
    /// its gap a second time. The cost of `None` while no stamp was
    /// believable: the stream after owes again all the audio this one
    /// delivered, however many cycles, at most [`MAX_GAP_SECONDS`].
    fn settled_next(&self) -> Option<u64> {
        let set = self.settled || self.anchored;
        let next = self.next.filter(|_| set && self.resumed.is_none())?;
        Some(u64::try_from(next).unwrap_or(NO_CYCLE - 1))
    }
}

/// The whole of the audio callback, apart from cpal so it is tested without
/// a device: zeros for any cycles the device skipped, then the cycle,
/// converted to f32 through a fixed stack buffer and copied into the ring.
/// No allocation, no locking, no logging, no downmixing, no inference.
struct Callback {
    sink: CaptureSink,
    channels: usize,
    step: usize,
    /// `None` where the platform's timestamps are not used; see
    /// [`FILLS_SKIPPED_CYCLES`].
    clock: Option<CycleClock>,
    /// The most zero frames written in place for one skip. The clock never
    /// owes more than this (both are [`MAX_GAP_SECONDS`]), so it bounds the
    /// copy twice; the tests pin the clock's cap.
    in_band: usize,
    /// The count of frames owed, one relaxed atomic add per skip, and where
    /// the clock expects the next cycle, one relaxed store per cycle.
    shared: Arc<Shared>,
}

impl Callback {
    fn new(
        sink: CaptureSink,
        channels: u16,
        rate: u32,
        fills_skipped_cycles: bool,
        shared: Arc<Shared>,
    ) -> Self {
        Self {
            sink,
            channels: usize::from(channels.max(1)),
            step: chunk_step(channels),
            clock: fills_skipped_cycles.then(|| {
                // Read once, here, on the thread building the stream, after
                // the old chain was finished. The old stream is still alive
                // until the new one replaces it, but anything it delivers
                // from now on is lost with its chain, so the gap is owed
                // from about this point. What it delivered between the
                // finish and this read is lost too and not owed: the few
                // cycles, if any, of that short window.
                match shared.next_cycle.load(Ordering::Relaxed) {
                    NO_CYCLE => CycleClock::new(rate),
                    next => CycleClock::resumed(rate, next),
                }
            }),
            in_band: rate as usize * IN_BAND_GAP_SECONDS as usize,
            shared,
        }
    }

    fn cycle<T>(&mut self, data: &[T], info: &cpal::InputCallbackInfo)
    where
        T: cpal::SizedSample,
        f32: cpal::FromSample<T>,
    {
        if let Some(clock) = self.clock.as_mut() {
            let stamp = info.timestamp();
            let owed = clock.advance(stamp.capture, stamp.callback, data.len() / self.channels);
            if owed > 0 {
                self.shared
                    .skipped
                    .fetch_add(owed as u64, Ordering::Relaxed);
                self.sink.skip_frames(owed, self.in_band);
            }
            // A clock not yet set leaves the last set stream's value in
            // place, so a stream rebuilt again before its clock is set hands
            // on where the stream before it ended.
            if let Some(next) = clock.settled_next() {
                self.shared.next_cycle.store(next, Ordering::Relaxed);
            }
        }
        let mut buf = [0.0f32; CONVERT];
        for chunk in data.chunks(self.step) {
            for (dst, src) in buf.iter_mut().zip(chunk) {
                *dst = src.to_sample::<f32>();
            }
            self.sink.write(&buf[..chunk.len()]);
        }
    }
}

fn build_stream<T>(
    device: &cpal::Device,
    config: cpal::StreamConfig,
    sink: CaptureSink,
    on_error: impl FnMut(cpal::Error) + Send + 'static,
    shared: &Arc<Shared>,
) -> Result<cpal::Stream>
where
    T: cpal::SizedSample,
    f32: cpal::FromSample<T>,
{
    let mut callback = Callback::new(
        sink,
        config.channels,
        config.sample_rate,
        FILLS_SKIPPED_CYCLES,
        Arc::clone(shared),
    );
    device
        .build_input_stream(
            config,
            move |data: &[T], info: &cpal::InputCallbackInfo| callback.cycle(data, info),
            on_error,
            None,
        )
        .map_err(|e| Error::Audio(format!("building the input stream: {e}")))
}

/// The name of the device the system would hand over for input right now.
/// Cheap enough to ask every couple of seconds: a headset coming or going
/// moves the default, and whoever armed a microphone earlier is still
/// holding the old one.
pub fn default_input_device_name() -> Result<String> {
    let host = cpal::default_host();
    let dev = host
        .default_input_device()
        .ok_or_else(|| Error::Audio("no default input device".into()))?;
    dev.description()
        .map(|d| d.name().to_string())
        .map_err(|e| Error::Audio(format!("naming the default input device: {e}")))
}

/// Every input device the default host can see, by name.
pub fn input_device_names() -> Result<Vec<String>> {
    let host = cpal::default_host();
    Ok(host
        .input_devices()
        .map_err(|e| Error::Audio(format!("listing input devices: {e}")))?
        .filter_map(|d| d.description().ok().map(|desc| desc.name().to_string()))
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use macalla_core::audio::SAMPLE_RATE;

    #[test]
    fn samples_the_ring_dropped_come_out_as_zeros_of_the_same_length() {
        // The smallest ring at 16 kHz mono, fed half a second more than it
        // holds while the reader is away: the half second it could not hold
        // comes out as half a second of zeros, so the microphone keeps its
        // clock.
        let (mut sink, mut chain) = chain_for(SAMPLE_RATE, 1, 1.0).expect("chain");
        let held = (MIN_RING_SECONDS * SAMPLE_RATE as f32) as usize;
        assert_eq!(sink.write(&vec![0.5; held + 8_000]), 8_000);
        let mut out = Vec::new();
        chain.poll_into(&mut out).expect("poll");
        assert_eq!(out.len(), held + 8_000, "the clock held");
        assert!(out[..held].iter().all(|&s| s == 0.5));
        assert!(out[held..].iter().all(|&s| s == 0.0));
        assert_eq!(chain.overruns(), 8_000, "and the loss is still reported");
    }

    /// A stamp `ms` milliseconds in, as cpal hands the callback.
    fn at(ms: f64) -> cpal::StreamInstant {
        cpal::StreamInstant::from_nanos((ms * 1e6).round() as u64)
    }

    /// The clock's verdict on a cycle of 480 frames at 48 kHz (10 ms)
    /// captured at `capture_ms` and delivered 2 ms later.
    fn owed(clock: &mut CycleClock, capture_ms: f64) -> usize {
        clock.advance(at(capture_ms), at(capture_ms + 2.0), 480)
    }

    #[test]
    fn steady_cycles_owe_nothing_and_jitter_is_not_a_skip() {
        let mut clock = CycleClock::new(48_000);
        for ms in [0.0, 10.0, 20.0, 30.4, 39.7, 50.0, 60.0] {
            assert_eq!(owed(&mut clock, ms), 0, "at {ms} ms");
        }
    }

    #[test]
    fn a_skipped_cycle_is_owed_its_frames() {
        let mut clock = CycleClock::new(48_000);
        for ms in [0.0, 10.0, 20.0] {
            assert_eq!(owed(&mut clock, ms), 0);
        }
        assert_eq!(owed(&mut clock, 40.0), 480, "one cycle skipped");
        assert_eq!(owed(&mut clock, 50.0), 0, "and the clock moved with it");
        assert_eq!(owed(&mut clock, 90.0), 1_440, "three skipped");
    }

    #[test]
    fn a_stamp_a_minute_late_is_owed_no_more_than_the_cap() {
        // The arithmetic only. Whether a real sleep moves the stamp at all
        // depends on the clock under it (on macOS, host time, which may
        // stand still while the Mac sleeps), and that is not tested here.
        let mut clock = CycleClock::new(48_000);
        owed(&mut clock, 0.0);
        owed(&mut clock, 10.0);
        assert_eq!(
            owed(&mut clock, 60_000.0),
            MAX_GAP_SECONDS as usize * 48_000,
            "a stamp a minute late owes ten seconds"
        );
    }

    #[test]
    fn one_late_stamp_short_of_a_whole_cycle_is_jitter_and_owes_nothing() {
        // 10 ms cycles stamped 0, 10, 20, 35, 40: the stamp at 35 is half a
        // cycle late and the next is back on time, so no cycle was skipped
        // and nothing is owed, then or after.
        let mut clock = CycleClock::new(48_000);
        for ms in [0.0, 10.0, 20.0, 35.0, 40.0, 50.0, 60.0] {
            assert_eq!(owed(&mut clock, ms), 0, "at {ms} ms");
        }
        // And a whole cycle skipped after it is still owed.
        assert_eq!(owed(&mut clock, 80.0), 480);
    }

    #[test]
    fn a_late_stamp_does_not_move_the_clock_so_the_skip_after_it_is_owed() {
        // The stamp at 35 is half a cycle late: not a skip, and not close
        // enough to trust either, so the clock runs on by the frames to 40.
        // The cycle due at 40 never comes; the one at 50 is a skip.
        let mut clock = CycleClock::new(48_000);
        for ms in [0.0, 10.0, 20.0, 35.0] {
            assert_eq!(owed(&mut clock, ms), 0, "at {ms} ms");
        }
        assert_eq!(owed(&mut clock, 50.0), 480);
    }

    #[test]
    fn a_skip_stamped_a_little_early_is_still_owed() {
        let mut clock = CycleClock::new(48_000);
        for ms in [0.0, 10.0, 20.0] {
            owed(&mut clock, ms);
        }
        assert_eq!(owed(&mut clock, 39.0), 480, "a cycle skipped, 1 ms early");
    }

    #[test]
    fn a_stamp_eight_tenths_of_a_cycle_late_is_a_skip() {
        // Past one cycle less the quarter-cycle allowance, so owed, and owed
        // as the whole cycle it most likely was.
        let mut clock = CycleClock::new(48_000);
        for ms in [0.0, 10.0, 20.0] {
            owed(&mut clock, ms);
        }
        assert_eq!(owed(&mut clock, 38.0), 480);
    }

    #[test]
    fn a_slightly_early_stamp_is_trusted_and_the_next_is_measured_from_it() {
        // 28 is 2 ms early, inside the 2.5 ms allowance, so the clock moves
        // to it and expects 38. A stamp at 45.6 is then 7.6 ms late, past
        // the 7.5 ms threshold. Measured from the old 40 it would be 5.6 ms
        // and owe nothing.
        let mut clock = CycleClock::new(48_000);
        for ms in [0.0, 10.0, 20.0, 28.0] {
            assert_eq!(owed(&mut clock, ms), 0, "at {ms} ms");
        }
        assert_eq!(owed(&mut clock, 45.6), 480);
    }

    #[test]
    fn a_skip_is_owed_in_whole_cycles() {
        // 11.3 ms late is one cycle and a stamp's wander, not 542 frames.
        let mut clock = CycleClock::new(48_000);
        for ms in [0.0, 10.0, 20.0] {
            owed(&mut clock, ms);
        }
        assert_eq!(owed(&mut clock, 41.3), 480);
        assert_eq!(owed(&mut clock, 51.3), 0, "and the clock followed it");
        assert_eq!(owed(&mut clock, 86.0), 960, "24.7 ms late is two cycles");
    }

    #[test]
    fn cycles_of_512_at_44_1_khz_owe_exactly_the_skipped_cycle() {
        // 512 frames at 44.1 kHz is 11.609... ms, which no stamp holds
        // exactly. Rounding must neither add up to a phantom skip over
        // many cycles nor cost the real one a frame.
        let mut clock = CycleClock::new(44_100);
        let stamp = |n: u64| cpal::StreamInstant::from_nanos(n * 512 * 1_000_000_000 / 44_100);
        let mut owed_total = 0;
        for n in (0..2_000u64).filter(|&n| n != 1_000) {
            let owed = clock.advance(stamp(n), stamp(n + 1), 512);
            if n == 1_001 {
                assert_eq!(owed, 512, "the skipped cycle");
            }
            owed_total += owed;
        }
        assert_eq!(owed_total, 512, "and nothing else");
    }

    #[test]
    fn an_empty_cycle_owes_nothing_and_leaves_the_clock_alone() {
        let mut clock = CycleClock::new(48_000);
        for ms in [0.0, 10.0, 20.0] {
            assert_eq!(owed(&mut clock, ms), 0);
        }
        assert_eq!(clock.advance(at(30.0), at(32.0), 0), 0);
        // The clock still expects a cycle at 30 ms. The empty one brought no
        // frames, so both 30-40 ms and 40-50 ms are missing: two cycles.
        assert_eq!(owed(&mut clock, 50.0), 960);
    }

    #[test]
    fn a_skip_before_a_shorter_cycle_is_counted_in_the_previous_cycles_length() {
        // The 10 ms cycle due at 30 never comes, and the one at 40 holds only
        // 240 frames: one cycle of 480 is missing, not two.
        let mut clock = CycleClock::new(48_000);
        for ms in [0.0, 10.0, 20.0] {
            assert_eq!(owed(&mut clock, ms), 0);
        }
        assert_eq!(clock.advance(at(40.0), at(42.0), 240), 480);
    }

    #[test]
    fn what_was_owed_is_counted_for_the_log() {
        let (_, skipped) = through_callback_counting(&[0.0, 10.0, 20.0, 40.0, 70.0], true, 1.0);
        assert_eq!(skipped, 480 + 960, "frames owed, one cycle then two");
        let (_, none) = through_callback_counting(&[0.0, 10.0, 20.0, 40.0], false, 1.0);
        assert_eq!(none, 0, "nothing is counted where stamps are not used");
    }

    #[test]
    fn a_skip_into_a_nearly_full_ring_is_cut_short_and_the_rest_put_back() {
        // A one-second ring at 48 kHz stereo holds 0.9 s the reader has not
        // drained when 0.5 s is skipped: only 0.1 s of zeros fits in place,
        // the other 0.4 s is counted, and the reader's total is exact.
        let (sink, source) = capture_ring(48_000 * 2, 2);
        let mut chain = CaptureChain::new(source, 2, SAMPLE_RATE)
            .expect("chain")
            .filling_overruns();
        let shared = Arc::new(Shared::default());
        let mut callback = Callback::new(sink, 2, 48_000, true, Arc::clone(&shared));
        // 90 cycles of 10 ms, unread.
        for n in 0..90 {
            callback.cycle(&vec![1.0f32; 480 * 2], &info(n as f64 * 10.0));
        }
        // The next cycle is stamped 500 ms late: 24,000 frames owed.
        callback.cycle(&vec![2.0f32; 480 * 2], &info(1_400.0));
        assert_eq!(chain.gaps(), 19_200 * 2, "0.4 s counted, in samples");
        let mut out = Vec::new();
        chain.poll_into(&mut out).expect("poll");
        assert_eq!(chain.overruns(), 480 * 2, "the late cycle found no room");
        assert_eq!(shared.skipped.load(Ordering::Relaxed), 24_000);
        assert_eq!(
            out.len(),
            90 * 480 + 24_000 + 480,
            "every frame accounted for: audio, zeros, and the dropped cycle"
        );
        assert!(out[..90 * 480].iter().all(|&s| s == 1.0));
        assert!(out[90 * 480..].iter().all(|&s| s == 0.0));
    }

    #[test]
    fn a_ring_asked_for_less_still_holds_the_in_band_fill_and_a_margin() {
        let (mut sink, _chain) = chain_for(SAMPLE_RATE, 1, 1.0).expect("chain");
        let held = (MIN_RING_SECONDS * SAMPLE_RATE as f32) as usize;
        assert_eq!(sink.write(&vec![0.5; held]), 0, "room for all of it");
        assert!(MIN_RING_SECONDS > IN_BAND_GAP_SECONDS as f32);
    }

    #[test]
    fn the_first_two_stamps_only_set_the_clock() {
        let mut clock = CycleClock::new(48_000);
        assert_eq!(owed(&mut clock, 0.0), 0);
        assert_eq!(
            owed(&mut clock, 5_000.0),
            0,
            "a bad first stamp owes nothing"
        );
        assert_eq!(owed(&mut clock, 5_010.0), 0);
        assert_eq!(owed(&mut clock, 5_030.0), 480, "settled from here");
    }

    #[test]
    fn a_capture_after_its_own_callback_cannot_be_true() {
        let mut clock = CycleClock::new(48_000);
        owed(&mut clock, 0.0);
        owed(&mut clock, 10.0);
        assert_eq!(clock.advance(at(5_000.0), at(22.0), 480), 0);
        assert_eq!(owed(&mut clock, 30.0), 0, "the clock ran on the frames");
    }

    #[test]
    fn one_early_stamp_is_ignored_and_two_that_agree_move_the_clock() {
        let mut clock = CycleClock::new(48_000);
        owed(&mut clock, 1_000.0);
        owed(&mut clock, 1_010.0);
        // One stamp from nowhere, in the past: ignored.
        assert_eq!(owed(&mut clock, 3.0), 0);
        assert_eq!(owed(&mut clock, 1_030.0), 0, "the old timeline held");
        // Two in a row that agree: the timeline moved, and is followed.
        assert_eq!(owed(&mut clock, 100.0), 0);
        assert_eq!(owed(&mut clock, 110.0), 0);
        assert_eq!(owed(&mut clock, 120.0), 0);
        assert_eq!(owed(&mut clock, 140.0), 480, "gaps are found on it");
    }

    fn info(capture_ms: f64) -> cpal::InputCallbackInfo {
        cpal::InputCallbackInfo::new(cpal::InputStreamTimestamp {
            callback: at(capture_ms + 2.0),
            capture: at(capture_ms),
        })
    }

    /// Stereo cycles of 480 frames at 48 kHz, each frame carrying its
    /// cycle's number, through the callback and the chain's reader. The
    /// chain is told 16 kHz, so it downmixes and passes the rest through.
    fn through_callback(stamps_ms: &[f64], fills: bool, ring_seconds: f32) -> Vec<f32> {
        through_callback_counting(stamps_ms, fills, ring_seconds).0
    }

    /// [`through_callback`], with what the callback counted as skipped.
    fn through_callback_counting(
        stamps_ms: &[f64],
        fills: bool,
        ring_seconds: f32,
    ) -> (Vec<f32>, u64) {
        let (sink, source) = capture_ring((ring_seconds * 48_000.0) as usize * 2, 2);
        let mut chain = CaptureChain::new(source, 2, SAMPLE_RATE)
            .expect("chain")
            .filling_overruns();
        let shared = Arc::new(Shared::default());
        let mut callback = Callback::new(sink, 2, 48_000, fills, Arc::clone(&shared));
        let mut out = Vec::new();
        for (n, &ms) in stamps_ms.iter().enumerate() {
            let cycle = vec![(n + 1) as f32; 480 * 2];
            callback.cycle(&cycle, &info(ms));
            chain.poll_into(&mut out).expect("poll");
        }
        let skipped = shared.skipped.load(Ordering::Relaxed);
        (out, skipped)
    }

    #[test]
    fn a_skipped_cycle_reaches_the_reader_as_zeros_of_its_length() {
        let out = through_callback(&[0.0, 10.0, 20.0, 40.0], true, 1.0);
        // 480 mono samples a cycle, the chain passing them straight
        // through, and one cycle of zeros between the third and fourth.
        assert_eq!(out.len(), 5 * 480);
        assert!(out[960..1_440].iter().all(|&s| s == 3.0));
        assert!(out[1_440..1_920].iter().all(|&s| s == 0.0), "the skip");
        assert!(out[1_920..].iter().all(|&s| s == 4.0));
    }

    #[test]
    fn a_skip_of_seconds_comes_out_before_the_audio_after_it() {
        // Three seconds skipped, in a ring of five: all of it is written in
        // place, so every zero comes out before the first sample of the
        // cycle after the skip. Zeros counted for the reader instead would
        // land after that audio.
        let out = through_callback(&[0.0, 10.0, 20.0, 3_030.0], true, 5.0);
        assert_eq!(out.len(), 4 * 480 + 3 * 48_000);
        assert_eq!(out.iter().filter(|&&s| s == 0.0).count(), 3 * 48_000);
        let first_after = out.iter().position(|&s| s == 4.0).expect("the last cycle");
        assert_eq!(first_after, 3 * 480 + 3 * 48_000, "every zero first");
        assert!(out[..1_440].iter().all(|&s| s != 0.0));
    }

    #[test]
    fn the_callback_writes_a_capped_skip_in_place_and_counts_none_of_it() {
        // A stamp a minute late into an empty ring of the smallest size:
        // the cap, ten seconds, is written by the callback itself, and the
        // reader is owed nothing.
        let (sink, source) = capture_ring((MIN_RING_SECONDS * 48_000.0) as usize * 2, 2);
        let mut chain = CaptureChain::new(source, 2, SAMPLE_RATE)
            .expect("chain")
            .filling_overruns();
        let shared = Arc::new(Shared::default());
        let mut callback = Callback::new(sink, 2, 48_000, true, Arc::clone(&shared));
        for ms in [0.0, 10.0, 20.0, 60_000.0] {
            callback.cycle(&[1.0f32; 480 * 2], &info(ms));
        }
        let cap = MAX_GAP_SECONDS as usize * 48_000;
        assert_eq!(shared.skipped.load(Ordering::Relaxed), cap as u64);
        assert_eq!(chain.gaps(), 0, "nothing left for the reader");
        let mut out = Vec::new();
        chain.poll_into(&mut out).expect("poll");
        assert_eq!(out.len(), 4 * 480 + cap);
        assert!(out[3 * 480..3 * 480 + cap].iter().all(|&s| s == 0.0));
    }

    #[test]
    fn skipped_cycles_are_filled_exactly_where_the_stamps_are_trusted() {
        // Written out per platform rather than as the `cfg!` it is defined
        // by, so a change to either side shows here.
        #[cfg(any(target_os = "macos", windows))]
        let expected = true;
        #[cfg(not(any(target_os = "macos", windows)))]
        let expected = false;
        assert_eq!(FILLS_SKIPPED_CYCLES, expected);
    }

    #[test]
    fn where_the_timestamps_are_not_used_a_skip_costs_only_its_audio() {
        let out = through_callback(&[0.0, 10.0, 20.0, 40.0], false, 1.0);
        assert_eq!(out.len(), 4 * 480);
        assert!(out.iter().all(|&s| s != 0.0));
    }

    /// Nanoseconds `ms` milliseconds in, as [`Shared::next_cycle`] holds them.
    fn ns(ms: f64) -> u64 {
        at(ms).as_nanos() as u64
    }

    /// The verdict on a cycle of 160 frames at 16 kHz (10 ms), the rate a
    /// Bluetooth headset drops to, captured at `capture_ms` and delivered
    /// 2 ms later.
    fn owed_at_16k(clock: &mut CycleClock, capture_ms: f64) -> usize {
        clock.advance(at(capture_ms), at(capture_ms + 2.0), 160)
    }

    #[test]
    fn a_rebuilt_clock_owes_the_gap_since_the_last_stream_at_its_own_rate() {
        // The old stream expected its next cycle at 30 ms; the new one's
        // first is stamped 2.8 s after that, the time a headset took to
        // rebuild. 2.8 s at the new 16 kHz is 44,800 frames.
        let mut clock = CycleClock::resumed(16_000, ns(30.0));
        assert_eq!(owed_at_16k(&mut clock, 2_830.0), 44_800);
        assert_eq!(owed_at_16k(&mut clock, 2_840.0), 0, "owed once");
        assert_eq!(owed_at_16k(&mut clock, 2_850.0), 0);
    }

    #[test]
    fn a_rebuild_gap_is_owed_to_the_frame_not_in_whole_cycles() {
        // 2.8034 s is not a whole number of anything's cycles.
        let mut clock = CycleClock::resumed(16_000, ns(30.0));
        assert_eq!(owed_at_16k(&mut clock, 2_833.4), 44_854);
    }

    #[test]
    fn a_rebuild_gap_is_rounded_to_the_nearest_frame() {
        // 2.807 s at 44.1 kHz is 123,788.7 frames: nearest is 123,789.
        let mut clock = CycleClock::resumed(44_100, ns(30.0));
        assert_eq!(clock.advance(at(2_837.0), at(2_839.0), 512), 123_789);
    }

    #[test]
    fn a_rebuild_gap_over_the_cap_is_owed_only_the_cap() {
        let mut clock = CycleClock::resumed(16_000, ns(30.0));
        assert_eq!(
            owed_at_16k(&mut clock, 60_030.0),
            MAX_GAP_SECONDS as usize * 16_000
        );
    }

    #[test]
    fn an_unbelievable_first_stamp_after_a_rebuild_owes_nothing() {
        // Captured after its own callback: cannot be true.
        let mut clock = CycleClock::resumed(16_000, ns(30.0));
        assert_eq!(clock.advance(at(2_830.0), at(2_000.0), 160), 0);
        // Captured before the old stream's audio ended: cannot be true on
        // one timeline either.
        let mut clock = CycleClock::resumed(16_000, ns(30.0));
        assert_eq!(owed_at_16k(&mut clock, 3.0), 0);
    }

    #[test]
    fn a_rejected_stamp_after_a_rebuild_leaves_the_gap_to_the_first_good_one() {
        // 3 ms is before the old stream ended: rejected, owes nothing. The
        // gap is measured from the first good stamp, 2,840 ms: 2.81 s at
        // 16 kHz. The rejected cycle's 10 ms of audio is owed again.
        let mut clock = CycleClock::resumed(16_000, ns(30.0));
        assert_eq!(owed_at_16k(&mut clock, 3.0), 0);
        assert_eq!(owed_at_16k(&mut clock, 2_840.0), 44_960);
        // The good stamp starts the clock afresh: the one after it only
        // sets the clock, and skips are owed from the one after that.
        assert_eq!(owed_at_16k(&mut clock, 4_000.0), 0, "only sets the clock");
        assert_eq!(owed_at_16k(&mut clock, 4_010.0), 0);
        assert_eq!(owed_at_16k(&mut clock, 4_030.0), 160, "settled from here");
        // Two rejected stamps settle the clock on their own timeline; the
        // good one still starts it afresh, so the one after only sets it.
        let mut clock = CycleClock::resumed(16_000, ns(30.0));
        assert_eq!(owed_at_16k(&mut clock, 3.0), 0);
        assert_eq!(owed_at_16k(&mut clock, 13.0), 0);
        assert_eq!(owed_at_16k(&mut clock, 2_840.0), 44_960);
        assert_eq!(owed_at_16k(&mut clock, 4_000.0), 0, "only sets the clock");
    }

    #[test]
    fn after_a_rebuild_the_second_stamp_still_only_sets_the_clock() {
        // The first stamp settles the gap; the skip rules start afresh.
        let mut clock = CycleClock::resumed(16_000, ns(30.0));
        assert_eq!(owed_at_16k(&mut clock, 2_830.0), 44_800);
        assert_eq!(owed_at_16k(&mut clock, 4_000.0), 0, "only sets the clock");
        assert_eq!(owed_at_16k(&mut clock, 4_010.0), 0);
        assert_eq!(owed_at_16k(&mut clock, 4_030.0), 160, "settled from here");
    }

    #[test]
    fn an_empty_first_cycle_after_a_rebuild_leaves_the_gap_for_the_next() {
        let mut clock = CycleClock::resumed(16_000, ns(30.0));
        assert_eq!(clock.advance(at(2_820.0), at(2_822.0), 0), 0);
        assert_eq!(owed_at_16k(&mut clock, 2_830.0), 44_800);
    }

    /// A stream at 48 kHz stereo stamped at `before_ms`, then one rebuilt in
    /// its place at 16 kHz mono stamped at `after_ms`, sharing what a
    /// capture shares, with each cycle of the second carrying 9.0. What the
    /// second stream's reader sees, and the frames counted as skipped.
    fn across_a_rebuild(before_ms: &[f64], after_ms: &[f64], fills: bool) -> (Vec<f32>, u64) {
        let shared = Arc::new(Shared::default());
        let (sink, _old) = capture_ring(48_000 * 2, 2);
        let mut old = Callback::new(sink, 2, 48_000, fills, Arc::clone(&shared));
        for &ms in before_ms {
            old.cycle(&[1.0f32; 480 * 2], &info(ms));
        }
        drop(old);
        let (sink, mut chain) = chain_for(SAMPLE_RATE, 1, 1.0).expect("chain");
        let mut new = Callback::new(sink, 1, SAMPLE_RATE, fills, Arc::clone(&shared));
        let mut out = Vec::new();
        for &ms in after_ms {
            new.cycle(&[9.0f32; 160], &info(ms));
            chain.poll_into(&mut out).expect("poll");
        }
        let skipped = shared.skipped.load(Ordering::Relaxed);
        (out, skipped)
    }

    #[test]
    fn a_rebuild_reaches_the_reader_as_zeros_of_the_gap_before_the_new_audio() {
        let (out, skipped) = across_a_rebuild(&[0.0, 10.0, 20.0], &[2_830.0, 2_840.0], true);
        assert_eq!(out.len(), 44_800 + 2 * 160);
        assert!(out[..44_800].iter().all(|&s| s == 0.0), "the gap first");
        assert!(
            out[44_800..].iter().all(|&s| s == 9.0),
            "then the new audio"
        );
        assert_eq!(skipped, 44_800, "and the gap is counted as skipped");
    }

    #[test]
    fn a_first_stream_owes_nothing_for_the_time_before_it() {
        let (out, skipped) = across_a_rebuild(&[], &[2_830.0, 2_840.0], true);
        assert_eq!(out.len(), 2 * 160);
        assert_eq!(skipped, 0);
    }

    #[test]
    fn a_stream_with_one_cycle_before_a_rebuild_owes_nothing() {
        // Its only stamp is unconfirmed, and cpal passes a bad one straight
        // through: a zero host time on macOS, a stamp WASAPI flagged as
        // wrong on Windows. Owing from it could owe the whole cap.
        let (out, skipped) = across_a_rebuild(&[0.0], &[2_830.0, 2_840.0], true);
        assert_eq!(out.len(), 2 * 160);
        assert_eq!(skipped, 0);
    }

    /// One stream of `frames`-frame cycles at `rate`, stamped at
    /// `stamps_ms`, sharing `shared`: the frames it owed.
    fn stream(
        shared: &Arc<Shared>,
        rate: u32,
        channels: u16,
        stamps_ms: &[f64],
        frames: usize,
    ) -> u64 {
        let before = shared.skipped.load(Ordering::Relaxed);
        let samples = (MIN_RING_SECONDS * rate as f32) as usize * usize::from(channels);
        let (sink, _source) = capture_ring(samples, channels);
        let mut callback = Callback::new(sink, channels, rate, true, Arc::clone(shared));
        let cycle = vec![1.0f32; frames * usize::from(channels)];
        for &ms in stamps_ms {
            callback.cycle(&cycle, &info(ms));
        }
        shared.skipped.load(Ordering::Relaxed) - before
    }

    #[test]
    fn a_stream_with_only_empty_cycles_leaves_the_gap_to_the_next() {
        // 48 kHz, settled, expects its next cycle at 30 ms. Rebuilt at
        // 16 kHz, which brings only empty cycles before it is rebuilt
        // again at 48 kHz: the last stream owes all 5.8 s since 30 ms.
        let shared = Arc::new(Shared::default());
        assert_eq!(stream(&shared, 48_000, 2, &[0.0, 10.0, 20.0], 480), 0);
        assert_eq!(stream(&shared, 16_000, 1, &[2_830.0, 2_840.0], 0), 0);
        assert_eq!(stream(&shared, 48_000, 2, &[5_830.0], 480), 278_400);
    }

    #[test]
    fn a_rebuilt_stream_whose_first_stamp_owed_the_gap_hands_on_its_own_end() {
        // The stream between delivers one cycle, whose stamp owed the
        // first switch, and is rebuilt before a second stamp sets its
        // clock. That stamp was bounded below by where the first stream
        // ended, so it is trusted to hand on: the third owes from 2,840 ms,
        // where the middle stream's one cycle ended, not from 30 ms again,
        // which would owe the first switch twice. (5,830 - 2,840) ms at
        // 48 kHz is 143,520.
        let shared = Arc::new(Shared::default());
        assert_eq!(stream(&shared, 48_000, 2, &[0.0, 10.0, 20.0], 480), 0);
        assert_eq!(stream(&shared, 16_000, 1, &[2_830.0], 160), 44_800);
        assert_eq!(stream(&shared, 48_000, 2, &[5_830.0], 480), 143_520);
    }

    #[test]
    fn an_unbelievable_first_stamp_after_a_rebuild_hands_on_nothing() {
        // The middle stream's only stamp is earlier than the first stream's
        // end, so it owes nothing and is not trusted to hand on: the third
        // still owes from the last settled end, 30 ms.
        let shared = Arc::new(Shared::default());
        assert_eq!(stream(&shared, 48_000, 2, &[0.0, 10.0, 20.0], 480), 0);
        assert_eq!(stream(&shared, 16_000, 1, &[3.0], 160), 0);
        assert_eq!(stream(&shared, 48_000, 2, &[5_830.0], 480), 278_400);
    }

    #[test]
    fn a_middle_stream_owes_its_switch_from_its_first_good_stamp() {
        // The middle stream's first stamp is rejected, its second is good:
        // it owes (2,840 - 30) ms at 16 kHz and hands on 2,850 ms, where
        // its good cycle ended. The third owes its own switch from there:
        // (5,850 - 2,850) ms at 48 kHz.
        let shared = Arc::new(Shared::default());
        assert_eq!(stream(&shared, 48_000, 2, &[0.0, 10.0, 20.0], 480), 0);
        assert_eq!(stream(&shared, 16_000, 1, &[3.0, 2_840.0], 160), 44_960);
        assert_eq!(stream(&shared, 48_000, 2, &[5_850.0], 480), 144_000);
    }

    #[test]
    fn a_middle_stream_with_no_good_stamp_hands_on_nothing_however_many_it_has() {
        // Two stamps, both before the first stream ended: none good, so
        // the third still owes from the last end that was set, 30 ms.
        let shared = Arc::new(Shared::default());
        assert_eq!(stream(&shared, 48_000, 2, &[0.0, 10.0, 20.0], 480), 0);
        assert_eq!(stream(&shared, 16_000, 1, &[3.0, 13.0], 160), 0);
        assert_eq!(stream(&shared, 48_000, 2, &[5_830.0], 480), 278_400);
    }

    #[test]
    fn after_two_rebuilds_the_gap_is_owed_from_the_settled_stream_between() {
        let shared = Arc::new(Shared::default());
        assert_eq!(stream(&shared, 48_000, 2, &[0.0, 10.0, 20.0], 480), 0);
        assert_eq!(stream(&shared, 16_000, 1, &[2_830.0, 2_840.0], 160), 44_800);
        // It expects 2,850 ms; the third stream starts 3 s after.
        assert_eq!(stream(&shared, 48_000, 2, &[5_850.0], 480), 144_000);
    }

    #[test]
    fn where_the_timestamps_are_not_used_a_rebuild_costs_its_gap() {
        let (out, skipped) = across_a_rebuild(&[0.0, 10.0, 20.0], &[2_830.0, 2_840.0], false);
        assert_eq!(out.len(), 2 * 160);
        assert!(out.iter().all(|&s| s == 9.0));
        assert_eq!(skipped, 0);
    }

    #[test]
    fn the_callback_writes_whole_frames_at_a_time() {
        assert_eq!(chunk_step(1), 1_024);
        assert_eq!(chunk_step(2), 1_024);
        assert_eq!(chunk_step(3), 1_023);
        assert_eq!(chunk_step(6), 1_020);
    }

    #[test]
    fn a_three_channel_buffer_reaches_the_ring_whole() {
        // What the callback does with a device buffer, minus the sample
        // conversion: cut at the step, write each piece.
        let (mut sink, mut source) = capture_ring(1 << 16, 3);
        let buffer: Vec<f32> = (0..3 * 1_000).map(|i| i as f32).collect();
        for piece in buffer.chunks(chunk_step(3)) {
            sink.write(piece);
        }
        let mut out = Vec::new();
        source.read_into(&mut out);
        assert_eq!(source.overruns(), 0, "no part-frame dropped");
        assert_eq!(out, buffer);
    }

    /// cpal's `Error` is opaque enough that these have to be built through its
    /// own constructor, which is also what proves the `kind()` match arms in
    /// `Faults::record` name real variants.
    fn err(kind: cpal::ErrorKind) -> cpal::Error {
        cpal::Error::with_message(kind, "test")
    }

    #[test]
    fn a_sample_rate_change_is_fatal_and_is_reported_exactly_once() {
        // The Bluetooth A2DP -> HFP case. cpal has already paused the audio
        // unit by the time the callback runs, so anything short of telling the
        // caller leaves them with silence and no explanation.
        let f = Faults::default();
        f.record(&err(cpal::ErrorKind::StreamInvalidated));

        assert_eq!(f.take_fatal(), Some(Fatal::Lost));
        assert_eq!(f.take_fatal(), None, "or a polling loop spins on it");
    }

    #[test]
    fn a_rate_change_reopens_and_anything_else_is_reported() {
        // The Bluetooth case: built at 48 kHz in A2DP, the microphone
        // activates, the headset drops to 16 kHz in HFP, cpal invalidates the
        // stream. The device is still there; rebuild for the new rate.
        assert_eq!(
            recovery_for(Fatal::Lost, 48_000, Some(16_000)),
            Recovery::Reopen { rate: 16_000 }
        );
        // Same rate: the stream died for another reason, and a rebuild
        // would only hide it.
        assert_eq!(
            recovery_for(Fatal::Lost, 48_000, Some(48_000)),
            Recovery::Report
        );
        // The device cannot even be asked: it is gone.
        assert_eq!(recovery_for(Fatal::Lost, 48_000, None), Recovery::Report);
        // A refusal is never a rate problem.
        assert_eq!(
            recovery_for(Fatal::Denied, 48_000, Some(16_000)),
            Recovery::Report
        );
    }

    #[test]
    fn an_unplugged_device_and_a_dead_host_are_fatal_too() {
        for kind in [
            cpal::ErrorKind::DeviceNotAvailable,
            cpal::ErrorKind::HostUnavailable,
        ] {
            let f = Faults::default();
            f.record(&err(kind));
            assert_eq!(f.take_fatal(), Some(Fatal::Lost), "{kind:?}");
        }
    }

    #[test]
    fn a_lost_device_can_be_seen_without_clearing_the_fault() {
        // An armed stream is not polled, so nothing takes its fault. The
        // session asks whether it is dead while idle and at the keypress, and
        // asking must leave the fault for whoever polls the stream next.
        let f = Faults::default();
        assert!(!f.is_lost());
        f.record(&err(cpal::ErrorKind::DeviceNotAvailable));
        assert!(f.is_lost());
        assert!(f.is_lost(), "asking twice gives the same answer");
        assert_eq!(f.take_fatal(), Some(Fatal::Lost));
    }

    #[test]
    fn a_denied_microphone_is_not_a_lost_one() {
        // Opening it again would be refused again, and the refusal has to
        // reach the user as a permission problem, not be hidden by a re-arm.
        let f = Faults::default();
        f.record(&err(cpal::ErrorKind::PermissionDenied));
        assert!(!f.is_lost());
    }

    #[test]
    fn a_denied_microphone_is_a_permission_problem_not_an_audio_one() {
        // It has somewhere to send the user, which no other fault does.
        let f = Faults::default();
        f.record(&err(cpal::ErrorKind::PermissionDenied));
        assert_eq!(f.take_fatal(), Some(Fatal::Denied));
    }

    #[test]
    fn a_reroute_is_counted_but_does_not_stop_the_dictation() {
        // cpal documents DeviceChanged as "capture continues, no rebuild
        // required". Ending a dictation because someone unplugged their
        // headphones mid-sentence would be worse than the dropout.
        let f = Faults::default();
        f.record(&err(cpal::ErrorKind::DeviceChanged));
        f.record(&err(cpal::ErrorKind::DeviceBusy));

        assert_eq!(f.warnings(), 2);
        assert_eq!(f.take_fatal(), None);
    }

    #[test]
    fn the_first_fatal_fault_wins() {
        // A dying stream emits several; the first is the one that explains the
        // rest, so a later generic failure must not overwrite the diagnosis.
        let f = Faults::default();
        f.record(&err(cpal::ErrorKind::PermissionDenied));
        f.record(&err(cpal::ErrorKind::DeviceNotAvailable));
        assert_eq!(f.take_fatal(), Some(Fatal::Denied));
    }

    #[test]
    fn a_healthy_stream_reports_nothing() {
        let f = Faults::default();
        assert_eq!(f.take_fatal(), None);
        assert_eq!(f.warnings(), 0);
    }

    /// Wait for the person running this to look and press Enter.
    ///
    /// Falls back to a sleep when stdin is not a terminal, so the test still
    /// completes if it is run from a script or a harness that closes stdin --
    /// but the observation it exists for needs a human, so run it yourself.
    fn wait_for_a_human(prompt: &str) {
        use std::io::Write;
        print!("\n   >>> {prompt}\n   >>> press Enter when you have looked: ");
        let _ = std::io::stdout().flush();
        let mut line = String::new();
        match std::io::stdin().read_line(&mut line) {
            Ok(0) | Err(_) => {
                println!("(no terminal on stdin -- falling back to an 8 second pause)");
                std::thread::sleep(std::time::Duration::from_secs(8));
            }
            Ok(_) => {}
        }
    }

    /// The measurement that decides how the Bluetooth cold open gets fixed.
    ///
    /// ```text
    /// cargo test -p macalla-platform --lib -- --ignored --nocapture where_the_bluetooth
    /// ```
    ///
    /// **Pair a Bluetooth headset and make it the default input first**, and
    /// leave it idle for a minute so the link is cold. On the built-in
    /// microphone this costs ~115 ms and proves nothing.
    ///
    /// It separates two things that `Capture::start` does together -- BUILDING
    /// the input stream and PLAYING it -- and times each, because the whole
    /// prewarm question is whether the three seconds sits in the half that can
    /// be moved off the keypress.
    ///
    /// It also needs a human, which is why it can never run in CI: the second
    /// question is whether an open-but-not-playing stream lights the macOS
    /// recording indicator. If it does, prewarming costs the honesty of the
    /// indicator, which is the reason the device is opened per-press at all.
    /// Nothing in Rust can read that dot; you have to look at it.
    #[test]
    #[ignore = "needs a Bluetooth microphone and a human watching the menu bar"]
    fn where_the_bluetooth_cold_open_cost_actually_lands() {
        use std::time::Instant;

        let host = cpal::default_host();
        let dev = host.default_input_device().expect("a default input device");
        let name = dev
            .description()
            .map(|d| d.name().to_string())
            .unwrap_or_else(|_| "unknown".into());

        println!("\n=== device: {name} ===");
        println!(
            "The recording indicator is an orange dot at the RIGHT-HAND END of the\n\
             menu bar, beside the Control Center icon. Opening Control Center also\n\
             names the app using the microphone, which is the surer check."
        );
        wait_for_a_human("Baseline: nothing is open yet. The dot should be OFF.");

        // 1. Reading the format. another dictation app polls this for up to three seconds
        //    waiting for a Bluetooth device to settle out of A2DP, so the rate
        //    printed here is the one worth watching.
        let t = Instant::now();
        let supported = dev.default_input_config().expect("default input config");
        let read_ms = t.elapsed().as_secs_f64() * 1000.0;
        let sample_format = supported.sample_format();
        let config: cpal::StreamConfig = supported.into();
        println!(
            "1. read format:  {read_ms:8.1} ms  -> {} Hz, {} ch, {sample_format}",
            config.sample_rate, config.channels
        );

        // 2. Building the stream. If the cost is here, prewarming can move it.
        let (sink, _source) = capture_ring(48_000 * 4, config.channels);
        let shared = Arc::new(Shared::default());
        let t = Instant::now();
        let stream = match sample_format {
            cpal::SampleFormat::F32 => build_stream::<f32>(&dev, config, sink, |_| {}, &shared),
            cpal::SampleFormat::I16 => build_stream::<i16>(&dev, config, sink, |_| {}, &shared),
            cpal::SampleFormat::I32 => build_stream::<i32>(&dev, config, sink, |_| {}, &shared),
            other => panic!("unhandled sample format {other} -- extend this probe"),
        }
        .expect("build the stream");
        let build_ms = t.elapsed().as_secs_f64() * 1000.0;
        println!("2. build stream: {build_ms:8.1} ms   (NOT playing yet)");

        wait_for_a_human(
            "THIS IS THE ONE THAT MATTERS. The stream is BUILT but NOT PLAYING.\n\
   >>> Is the orange dot lit? Dark here means a prewarm is free.\n\
   >>> Lit here means a prewarm spends the indicator's honesty.",
        );

        // 3. Playing it. If the cost is here, prewarming does NOT help and the
        //    three seconds has to be waited for or surfaced instead.
        let t = Instant::now();
        stream.play().expect("play");
        let play_ms = t.elapsed().as_secs_f64() * 1000.0;
        println!("3. play stream:  {play_ms:8.1} ms");

        wait_for_a_human(
            "Control: the stream is PLAYING now, so the dot must be lit.\n\
   >>> If it is dark here too, the indicator is not telling you anything\n\
   >>> and the observation above proves nothing.",
        );

        // 4. Whether the rate moved under us, which is the latent half of the
        //    same bug. A different number here than line 1 is the A2DP -> HFP
        //    switch happening after we committed to a resampler.
        let after = dev
            .default_input_config()
            .expect("re-read config")
            .sample_rate();
        println!(
            "\n4. rate now:     {after} Hz (was {} Hz)",
            config.sample_rate
        );

        println!(
            "\n=== verdict ===\n\
             build {build_ms:.0} ms vs play {play_ms:.0} ms.\n\
             If BUILD dominates, prewarm at arm time and the keypress gets cheap.\n\
             If PLAY dominates, prewarming buys nothing and the wait has to be\n\
             surfaced to the user instead.\n\
             Record both numbers, and the dot, in docs/benchmarks.md."
        );
    }

    /// The one test that needs a microphone, so it never runs in CI.
    ///
    /// ```text
    /// cargo test -p macalla-platform --lib -- --ignored --nocapture opens_the_default
    /// ```
    ///
    /// On macOS the terminal running it needs the Microphone permission, and
    /// the first run will prompt for it.
    #[test]
    #[ignore = "needs a real microphone"]
    fn opens_the_default_device_and_captures_a_second_of_audio() {
        let names = input_device_names().expect("list devices");
        println!("input devices: {names:?}");

        let mut cap = Capture::start(None, 30.0).expect("start capture");
        println!(
            "capturing from {:?} at {} Hz, {} channel(s)",
            cap.device_name(),
            cap.input_rate(),
            cap.channels()
        );

        let mut out = Vec::new();
        let until = std::time::Instant::now() + std::time::Duration::from_secs(1);
        while std::time::Instant::now() < until {
            cap.poll_into(&mut out).expect("poll");
        }
        let overruns = cap.overruns();
        cap.finish_into(&mut out).expect("finish");

        let peak = out.iter().fold(0.0f32, |m, s| m.max(s.abs()));
        let rms = (out.iter().map(|s| s * s).sum::<f32>() / out.len().max(1) as f32).sqrt();
        println!(
            "{} samples at 16 kHz ({:.2} s), peak {peak:.4}, rms {rms:.4} ({:.1} dB), overruns {overruns}",
            out.len(),
            out.len() as f32 / SAMPLE_RATE as f32,
            20.0 * rms.max(1e-9).log10(),
        );

        let drift = (out.len() as i64 - SAMPLE_RATE as i64).abs();
        assert!(
            drift < 2_000,
            "expected ~1 s of audio, got {} samples",
            out.len()
        );
        assert_eq!(
            overruns, 0,
            "the pipeline thread must keep up with the callback"
        );
    }
}
