// SPDX-License-Identifier: MIT
//! The parts of system audio capture that decide something, apart from any
//! device, so each rule is tested on every OS: which formats are read, the
//! ring and the chain they get, the clock that owes zeros for skipped
//! cycles, and the copy into the ring on macOS; the pacing, the mixing of
//! two outputs and the device-change notice on Windows.
//!
//! Each OS uses its own part of this, and the tests use all of it, so the
//! other OS's part is allowed to be unused item by item.

use super::{CaptureError, OpenError, TapFormat};
use macalla_core::audio::chain::CaptureChain;
use macalla_core::audio::ring::{capture_ring, CaptureSink};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::Arc;
use std::time::Duration;

/// The most channels a tap may have. The tap is built as a stereo mixdown, so
/// two is what arrives; this bounds the callback's stack buffer.
pub(super) const MAX_CHANNELS: u32 = 8;

/// What the ring and the chain are built for, and what the callback
/// expects each cycle to hold.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Layout {
    pub(super) rate: u32,
    pub(super) channels: u16,
    /// One buffer of interleaved frames, rather than one buffer per channel.
    pub(super) interleaved: bool,
}

/// The chain's configuration for a tap format, or why it cannot be read:
/// 32-bit float linear PCM, one to [`MAX_CHANNELS`] channels, at a whole
/// positive rate. Pure, so the rule is tested without a tap.
#[cfg_attr(not(any(target_os = "macos", windows)), allow(dead_code))]
pub(super) fn layout(format: &TapFormat) -> Result<Layout, OpenError> {
    let rate = format.sample_rate;
    let readable = format.linear_pcm
        && format.float
        && format.bits_per_channel == 32
        && (1..=MAX_CHANNELS).contains(&format.channels)
        && rate.is_finite()
        && rate >= 1.0
        && rate <= u32::MAX as f64
        && rate.fract() == 0.0;
    if !readable {
        return Err(OpenError::Format(*format));
    }
    Ok(Layout {
        rate: rate as u32,
        channels: format.channels as u16,
        interleaved: !format.non_interleaved,
    })
}

/// A ring holding `ring_seconds` of the tap's audio, and the chain that
/// drains it to 16 kHz mono. Sized as the microphone's is. What the ring
/// drops when it is full comes back out of the chain as zeros, so the
/// source keeps its clock.
#[cfg_attr(not(any(target_os = "macos", windows)), allow(dead_code))]
pub(super) fn chain_for(
    layout: Layout,
    ring_seconds: f32,
) -> Result<(CaptureSink, CaptureChain), OpenError> {
    let frames = (ring_seconds.max(1.0) * layout.rate as f32) as usize;
    let (sink, source) = capture_ring(frames * layout.channels as usize, layout.channels);
    let chain = CaptureChain::new(source, layout.channels, layout.rate)?.filling_overruns();
    Ok((sink, chain))
}

/// The longest gap owed as silence, in seconds. A longer one, a sleep and
/// wake mid-meeting, is owed this much and no more, and the Others voice
/// then runs behind the wall clock by the rest of the gap. It bounds what
/// the reader puts back in one go. The microphone (`crate::audio`) caps a
/// skip with this same constant, so a long jump in either voice's stamps is
/// owed the same; whether a sleep moves the microphone's stamp at all is
/// not established.
pub(crate) const MAX_GAP_SECONDS: u32 = 10;

/// How much more than [`MAX_GAP_SECONDS`] the ring holds at the least, in
/// seconds: the reader puts a counted gap back up to one poll late, and can
/// be a push behind besides (a piece is transcribed inside the push that
/// closes it), so the speech that follows a long gap needs room of its own.
pub(super) const RING_MARGIN_SECONDS: u32 = 5;

/// The smallest ring [`super::SystemAudio::open`] builds, in seconds: the longest
/// gap owed as silence and a margin. A smaller ring could be filled by a
/// gap's zeros, and the real speech after them would be dropped as
/// overruns. A caller asking for less gets this.
pub const MIN_RING_SECONDS: f32 = (MAX_GAP_SECONDS + RING_MARGIN_SECONDS) as f32;

/// The ring's size for a caller that asked for `asked` seconds: never below
/// [`MIN_RING_SECONDS`].
#[cfg_attr(not(any(target_os = "macos", windows)), allow(dead_code))]
pub(super) fn ring_seconds_for(asked: f32) -> f32 {
    asked.max(MIN_RING_SECONDS)
}

/// The most of a gap the callback writes into the ring itself, in seconds:
/// at 48 kHz stereo, 384 KB of zeros, filled in place with no copy. The
/// rest of the gap is counted in one step and the reader puts it back
/// ([`CaptureSink::skip_frames`]), so the audio thread never spends ten
/// seconds' worth of zeros in one cycle, and a gap never fills the ring
/// and turns the speech after it into overruns. The part put back by the
/// reader can land up to one poll late.
#[cfg_attr(not(any(target_os = "macos", windows)), allow(dead_code))]
pub(super) const IN_BAND_GAP_SECONDS: u32 = 1;

/// Where the tap's sample clock should be at the start of the next cycle.
///
/// Core Audio stamps each cycle's input with its sample time. A cycle that
/// starts later than the last one ended means cycles were skipped: the
/// output device was reconfigured (AirPods connecting, the default output
/// changing), the IO thread overloaded, or the Mac slept. Those frames are
/// owed as zeros, so every later sample keeps its place in the meeting.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub(super) struct Clock {
    next: Option<f64>,
}

impl Clock {
    /// The zero frames owed before a cycle stamped `sample_time` (when its
    /// stamp says the sample time is valid) holding `frames` frames, at most
    /// `max_gap`.
    ///
    /// - A jump forward of at least one frame is owed, up to `max_gap`.
    /// - A jump backward (a device that restarted its count) owes nothing:
    ///   how long it was silent cannot be told from the sample time. The
    ///   clock starts again from the new stamp.
    /// - A cycle with no valid stamp owes nothing and moves the clock on by
    ///   its frames.
    fn advance(&mut self, sample_time: Option<f64>, frames: usize, max_gap: usize) -> usize {
        let owed = match (self.next, sample_time) {
            (Some(next), Some(at)) => {
                let gap = (at - next).round();
                if gap >= 1.0 {
                    gap.min(max_gap as f64) as usize
                } else {
                    0
                }
            }
            _ => 0,
        };
        self.next = match sample_time {
            Some(at) => Some(at + frames as f64),
            None => self.next.map(|next| next + frames as f64),
        };
        owed
    }
}

/// One buffer of a cycle, as Core Audio describes it. `bytes` is set even
/// when `data` is absent, which is how a disabled stream is marked.
#[derive(Debug, Clone, Copy)]
pub(super) struct Buffer<'a> {
    pub(super) channels: u32,
    pub(super) bytes: u32,
    pub(super) data: Option<&'a [f32]>,
}

/// Frames in a cycle, from the first buffer's size and the layout: one
/// buffer of all the channels, or one channel per buffer.
pub(super) fn cycle_frames(buffers: &[Buffer<'_>], layout: Layout) -> usize {
    let per_frame = if layout.interleaved {
        layout.channels as usize
    } else {
        1
    };
    buffers.first().map_or(0, |b| {
        b.bytes as usize / std::mem::size_of::<f32>() / per_frame
    })
}

/// The whole of the audio callback: zeros for any cycles skipped since the
/// last one, then this cycle's frames, interleaved, into the ring. No
/// allocation, no locking, no downmixing, no clamping.
///
/// The buffers must be exactly what `layout` says: one buffer of all the
/// channels, or one per channel, each with its data. Anything else, a
/// missing buffer or a wrong channel count, is not guessed at: the cycle is
/// written as that many frames of zeros, so the clock holds.
///
/// Only the macOS callback calls it; elsewhere only its tests do.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub(super) fn write_cycle(
    clock: &mut Clock,
    sample_time: Option<f64>,
    buffers: &[Buffer<'_>],
    layout: Layout,
    sink: &mut CaptureSink,
) {
    let channels = layout.channels as usize;
    let frames = cycle_frames(buffers, layout);
    let max_gap = layout.rate as usize * MAX_GAP_SECONDS as usize;
    let in_band = layout.rate as usize * IN_BAND_GAP_SECONDS as usize;
    sink.skip_frames(clock.advance(sample_time, frames, max_gap), in_band);

    let whole = |b: &Buffer<'_>, per_frame: usize| {
        b.channels as usize == per_frame && b.data.is_some_and(|d| d.len() == frames * per_frame)
    };
    let as_expected = if layout.interleaved {
        buffers.len() == 1 && whole(&buffers[0], channels)
    } else {
        buffers.len() == channels && buffers.iter().all(|b| whole(b, 1))
    };
    if !as_expected {
        sink.skip_frames(frames, frames);
        return;
    }
    if layout.interleaved || channels == 1 {
        if let Some(data) = buffers[0].data {
            sink.write(data);
        }
        return;
    }
    const FRAMES: usize = 256;
    let mut buf = [0.0f32; FRAMES * MAX_CHANNELS as usize];
    let mut at = 0;
    while at < frames {
        let count = FRAMES.min(frames - at);
        for (c, buffer) in buffers.iter().enumerate() {
            if let Some(data) = buffer.data {
                for frame in 0..count {
                    buf[frame * channels + c] = data[at + frame];
                }
            }
        }
        sink.write(&buf[..count * channels]);
        at += count;
    }
}

/// What a re-read finds: the format the aggregate device's input stream
/// delivers, and the rate the device itself says it runs at.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Reread {
    pub(super) stream: TapFormat,
    pub(super) nominal_rate: f64,
}

/// Reads the format the aggregate device's input delivers now, and its
/// nominal rate. The tap's, on macOS; a fake, in a test.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub(super) type ReadFormat = Box<dyn FnMut() -> Result<Reread, OpenError> + Send>;

/// What a notice turned out to mean, once the format was read again.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum Change {
    /// Nothing the chain was built for moved: a notice about a format
    /// already read, or from starting the device.
    Same,
    /// The same tap delivers another format it can be read in: rebuild the
    /// ring, the chain and the IO proc for it, on the same tap, so no new
    /// permission is asked for. `format` is what the re-read found; the
    /// rebuild reads it again.
    Rearm { layout: Layout, format: TapFormat },
    /// The tap cannot be shown to deliver something readable: the re-read
    /// failed (`format` is `None`), the format is not one this reads, or
    /// the stream and the device disagree on the rate. Build the tap again.
    Recreate { format: Option<TapFormat> },
}

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
impl Change {
    /// The one to act on, of two seen before one rebuild: a recreate wins,
    /// as rearming a tap that cannot be read would not mend it; otherwise
    /// the later says it.
    pub(super) fn merged(self, later: Change) -> Change {
        match (self, later) {
            (earlier, Change::Same) => earlier,
            (Change::Recreate { .. }, Change::Rearm { format, .. }) => Change::Recreate {
                format: Some(format),
            },
            (_, later) => later,
        }
    }
}

/// The reading end: the chain, the layout it was built for, and whether
/// Core Audio has said something about the format since. Apart from the
/// tap, so the rule is tested without one.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub(super) struct Reader {
    pub(super) chain: CaptureChain,
    pub(super) built: Layout,
    /// The format `built` was laid out from, for naming a rebuild's reason.
    pub(super) format: TapFormat,
    /// The rate the device said it ran at when the chain was built. A
    /// re-read whose nominal rate disagrees with its stream is a change only
    /// when that rate moved from this: a device that disagrees for good is
    /// not rebuilt on every notice, its own new tap's included.
    pub(super) nominal_rate: f64,
    /// Set by Core Audio's listeners. It means "look again", not "changed":
    /// a notice can be about a format already read, or come from starting
    /// the device, and only a re-read can tell.
    pub(super) recheck: Arc<AtomicBool>,
    pub(super) read_format: ReadFormat,
}

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
impl Reader {
    /// Drain the chain into `out`, as 16 kHz mono. Says nothing about the
    /// format: ask [`Reader::changed`] after.
    pub(super) fn poll_into(&mut self, out: &mut Vec<f32>) -> Result<usize, CaptureError> {
        Ok(self.chain.poll_into(out)?)
    }

    /// Drain the chain one last time and flush its tail.
    pub(super) fn finish_into(&mut self, out: &mut Vec<f32>) -> Result<usize, CaptureError> {
        Ok(self.chain.finish_into(out)?)
    }

    /// On a notice, read the format again, here on the polling thread, and
    /// say what it means for the chain. Each notice is taken once.
    ///
    /// The re-read is compared with the layout the chain was built for, so
    /// the notice a newly built tap raises about its own format is
    /// [`Change::Same`] and does not rebuild again. The device's nominal
    /// rate is compared with the stream's as well: the stream can report
    /// 48 kHz while the device runs at 16 kHz, and audio read at the wrong
    /// rate comes out the wrong speed, so a disagreement is a change, when
    /// the nominal rate moved from the one the chain was built with. A
    /// disagreement already there at the build is not, or a device that
    /// disagrees for good would be rebuilt on every notice. A
    /// re-read that fails is a change too: the capture cannot show the
    /// audio is still what the chain expects.
    pub(super) fn changed(&mut self) -> Change {
        if !self.recheck.swap(false, Ordering::AcqRel) {
            return Change::Same;
        }
        let Reread {
            stream,
            nominal_rate,
        } = match (self.read_format)() {
            Ok(read) => read,
            Err(error) => {
                tracing::warn!(%error, "re-reading the system audio format failed; rebuilding the tap");
                return Change::Recreate { format: None };
            }
        };
        let disagrees = (nominal_rate - stream.sample_rate).abs() >= 0.5;
        let moved = (nominal_rate - self.nominal_rate).abs() >= 0.5;
        if disagrees && moved {
            tracing::warn!(
                ?stream,
                nominal_rate,
                "the system audio stream and its device disagree on the rate; rebuilding the tap"
            );
            return Change::Recreate {
                format: Some(stream),
            };
        }
        match layout(&stream) {
            Ok(now) if now == self.built => Change::Same,
            Ok(now) => {
                tracing::info!(built = ?self.built, ?now, "the system audio format changed");
                Change::Rearm {
                    layout: now,
                    format: stream,
                }
            }
            Err(_) => {
                tracing::warn!(
                    ?stream,
                    "the system audio format is not one this reads; rebuilding the tap"
                );
                Change::Recreate {
                    format: Some(stream),
                }
            }
        }
    }
}

/// Where Windows plays a call, and where it plays everything else: the
/// default output for the communications role, which call apps use, and
/// for the console role, which the rest use. Most often one device.
#[cfg_attr(not(windows), allow(dead_code))]
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct LegPlan {
    /// The output device's endpoint id.
    pub(super) id: String,
    /// It is the default communications device.
    pub(super) communications: bool,
    /// It is the default console device.
    pub(super) console: bool,
}

/// The outputs to listen to, from the two defaults' ids: one leg when they
/// are the same device, two when they differ, both heard and mixed, the
/// communications device first. One that is missing is left out; both
/// missing is [`OpenError::NoRenderDevice`].
#[cfg_attr(not(windows), allow(dead_code))]
pub(super) fn legs_for(
    console: Option<String>,
    communications: Option<String>,
) -> Result<Vec<LegPlan>, OpenError> {
    match (console, communications) {
        (None, None) => Err(OpenError::NoRenderDevice),
        (Some(console), Some(communications)) if console == communications => Ok(vec![LegPlan {
            id: console,
            communications: true,
            console: true,
        }]),
        (console, communications) => Ok(communications
            .map(|id| LegPlan {
                id,
                communications: true,
                console: false,
            })
            .into_iter()
            .chain(console.map(|id| LegPlan {
                id,
                communications: false,
                console: true,
            }))
            .collect()),
    }
}

/// `WAVE_FORMAT_PCM`, `WAVE_FORMAT_IEEE_FLOAT` and `WAVE_FORMAT_EXTENSIBLE`:
/// a `WAVEFORMATEX`'s format tags, from `mmreg.h`.
#[cfg_attr(not(windows), allow(dead_code))]
pub(super) const WAVE_FORMAT_PCM: u16 = 0x0001;
#[cfg_attr(not(windows), allow(dead_code))]
pub(super) const WAVE_FORMAT_IEEE_FLOAT: u16 = 0x0003;
#[cfg_attr(not(windows), allow(dead_code))]
pub(super) const WAVE_FORMAT_EXTENSIBLE: u16 = 0xFFFE;

/// A `WAVEFORMATEXTENSIBLE`'s sub-format, where it has one.
#[cfg_attr(not(windows), allow(dead_code))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum SubFormat {
    Float,
    Pcm,
    Other,
}

/// The parts of a WASAPI mix format this reads, copied out of the
/// `WAVEFORMATEX` (and its extension) so the rule is tested without one.
#[cfg_attr(not(windows), allow(dead_code))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct WaveFormat {
    pub(super) tag: u16,
    pub(super) channels: u16,
    pub(super) rate: u32,
    pub(super) bits: u16,
    /// Set for `WAVE_FORMAT_EXTENSIBLE` only.
    pub(super) sub_format: Option<SubFormat>,
}

/// A mix format as the [`TapFormat`] the shared [`layout`] check reads.
/// WASAPI's shared-mode frames are always interleaved.
#[cfg_attr(not(windows), allow(dead_code))]
pub(super) fn tap_format(format: &WaveFormat) -> TapFormat {
    let (linear_pcm, float) = match (format.tag, format.sub_format) {
        (WAVE_FORMAT_EXTENSIBLE, Some(SubFormat::Float)) => (true, true),
        (WAVE_FORMAT_EXTENSIBLE, Some(SubFormat::Pcm)) => (true, false),
        (WAVE_FORMAT_EXTENSIBLE, _) => (false, false),
        (WAVE_FORMAT_IEEE_FLOAT, _) => (true, true),
        (WAVE_FORMAT_PCM, _) => (true, false),
        _ => (false, false),
    };
    TapFormat {
        sample_rate: f64::from(format.rate),
        channels: u32::from(format.channels),
        bits_per_channel: u32::from(format.bits),
        linear_pcm,
        float,
        non_interleaved: false,
    }
}

/// How far the frames written may fall behind the wall clock, in
/// milliseconds, before [`Pacer`] owes zeros. More than a device period
/// (10 ms in shared mode), so audio still on its way is never paced over,
/// and small enough that the Others voice stays in step with You.
#[cfg_attr(not(windows), allow(dead_code))]
pub(super) const PACER_ALLOWANCE_MS: u64 = 50;

/// Keeps a loopback leg on meeting time. WASAPI delivers nothing at all
/// from an output that plays nothing, so a call's quiet minute would vanish
/// from the Others track and every later turn would land a minute early.
/// The pacer counts the frames written and owes zeros whenever the wall
/// clock runs more than [`PACER_ALLOWANCE_MS`] ahead of them.
///
/// It pads to the allowance, not to the wall clock, so audio captured just
/// before a wake and read just after it never lands past its own time. A
/// gap longer than [`MAX_GAP_SECONDS`] (a sleep) is owed that much and no
/// more; the rest is forgiven, and the track then runs behind the wall
/// clock by it, as on macOS.
///
/// **Known and not corrected:** the output's clock and the wall clock
/// drift apart by tens of parts per million. A leg whose device runs slow
/// is padded by a few zeros at a time once the drift passes the allowance;
/// one that runs fast is never trimmed.
#[cfg_attr(not(windows), allow(dead_code))]
#[derive(Debug, Clone)]
pub(super) struct Pacer {
    rate: u64,
    allowance: u64,
    max_gap: u64,
    written: u64,
    forgiven: u64,
}

#[cfg_attr(not(windows), allow(dead_code))]
impl Pacer {
    pub(super) fn new(rate: u32) -> Self {
        let rate = u64::from(rate);
        Self {
            rate,
            allowance: rate * PACER_ALLOWANCE_MS / 1_000,
            max_gap: rate * u64::from(MAX_GAP_SECONDS),
            written: 0,
            forgiven: 0,
        }
    }

    /// `frames` came from the device, sound or silence.
    pub(super) fn wrote(&mut self, frames: u64) {
        self.written += frames;
    }

    /// The zero frames owed now, `elapsed` after the leg started, counted
    /// as written.
    pub(super) fn owed(&mut self, elapsed: Duration) -> u64 {
        self.pay_beyond(elapsed, self.allowance)
    }

    /// The zero frames that bring what was written up to the wall clock
    /// itself, with no allowance: for a stretch that is over, such as a
    /// rebuild, where nothing still on its way could be paced over.
    #[cfg_attr(not(test), allow(dead_code))]
    pub(super) fn rest(&mut self, elapsed: Duration) -> u64 {
        self.pay_beyond(elapsed, 0)
    }

    fn pay_beyond(&mut self, elapsed: Duration, allowance: u64) -> u64 {
        let due = (elapsed.as_nanos() * u128::from(self.rate) / 1_000_000_000) as u64;
        let lag = due
            .saturating_sub(self.forgiven)
            .saturating_sub(self.written);
        if lag <= allowance {
            return 0;
        }
        let short = lag - allowance;
        let pay = short.min(self.max_gap);
        self.forgiven += short - pay;
        self.written += pay;
        pay
    }
}

/// Sums two or more legs, each already 16 kHz mono, sample by sample. No
/// gain and no clamping, as nowhere else between the device and the engine
/// clamps: a call and a video playing at once can sum past full scale.
///
/// Legs deliver in their own rhythm, so only what every leg has reached is
/// mixed on a poll; the rest waits. At the finish everything is mixed, a
/// shorter leg counting as silence past its end.
///
/// A leg can join and leave while the mix runs, when Windows' outputs
/// change: [`Mixer::add_leg`] and [`Mixer::remove_leg`]. Each leg keeps
/// its slot for as long as it lives, so a slot here is the same number as
/// the leg's [`DeviceWatch`] slot and its [`super::rebuild::LegDiff`]
/// index; a freed slot is used again by the next leg added.
#[cfg_attr(not(windows), allow(dead_code))]
#[derive(Debug, Default)]
pub(super) struct Mixer {
    /// Each slot's pending samples; `None` for a free slot.
    pending: Vec<Option<Vec<f32>>>,
    /// What removed legs had reached and the others had not: mixed in as
    /// the others reach it, without holding them up.
    carry: Vec<f32>,
}

#[cfg_attr(not(windows), allow(dead_code))]
impl Mixer {
    /// A mixer with legs in slots `0..legs`.
    pub(super) fn new(legs: usize) -> Self {
        Self {
            pending: vec![Some(Vec::new()); legs],
            carry: Vec::new(),
        }
    }

    fn legs(&self) -> impl Iterator<Item = &Vec<f32>> {
        self.pending.iter().flatten()
    }

    /// The slot the next [`Mixer::add_leg`] takes: the first free one, or
    /// a new one past the end.
    pub(super) fn free_slot(&self) -> usize {
        self.pending
            .iter()
            .position(Option::is_none)
            .unwrap_or(self.pending.len())
    }

    /// The samples the leg in `slot` has waiting; 0 for a free slot.
    pub(super) fn pending_in(&self, slot: usize) -> usize {
        self.pending
            .get(slot)
            .and_then(Option::as_ref)
            .map_or(0, Vec::len)
    }

    /// Add a leg, in the first free slot, and say the slot. It starts with
    /// as many zeros as the furthest of the others has pending (a removed
    /// leg's carry included): it was not there for that time, and the
    /// others' audio already waiting is mixed against silence rather than
    /// held for a leg that will never cover it.
    pub(super) fn add_leg(&mut self) -> usize {
        let zeros = self
            .legs()
            .map(Vec::len)
            .chain(Some(self.carry.len()))
            .max()
            .unwrap_or(0);
        let leg = Some(vec![0.0; zeros]);
        let slot = self.free_slot();
        if slot == self.pending.len() {
            self.pending.push(leg);
        } else {
            self.pending[slot] = leg;
        }
        slot
    }

    /// Remove the leg in `slot`, freeing the slot; every other leg keeps
    /// its own. What it had reached is kept and mixed in as the legs that
    /// stay reach it. A free slot is left as it is.
    pub(super) fn remove_leg(&mut self, slot: usize) {
        let Some(gone) = self.pending.get_mut(slot).and_then(Option::take) else {
            return;
        };
        if self.carry.len() < gone.len() {
            self.carry.resize(gone.len(), 0.0);
        }
        for (c, s) in self.carry.iter_mut().zip(gone) {
            *c += s;
        }
    }

    /// Where the next samples of the leg in `slot` go.
    ///
    /// # Panics
    ///
    /// If `slot` holds no leg.
    pub(super) fn leg(&mut self, slot: usize) -> &mut Vec<f32> {
        self.pending[slot]
            .as_mut()
            .unwrap_or_else(|| panic!("no mixer leg in slot {slot}"))
    }

    /// Mix what every leg has reached into `out`, and say how many samples.
    /// A removed leg's carry does not hold the others up; with no legs left,
    /// it is mixed whole.
    pub(super) fn mix_into(&mut self, out: &mut Vec<f32>) -> usize {
        let n = self.legs().map(Vec::len).min().unwrap_or(self.carry.len());
        self.mix(n, out)
    }

    /// Mix everything left into `out`, the longer legs' tails included.
    pub(super) fn finish_into(&mut self, out: &mut Vec<f32>) -> usize {
        let n = self
            .legs()
            .map(Vec::len)
            .chain(Some(self.carry.len()))
            .max()
            .unwrap_or(0);
        self.mix(n, out)
    }

    fn mix(&mut self, n: usize, out: &mut Vec<f32>) -> usize {
        let start = out.len();
        out.resize(start + n, 0.0);
        let carry = std::iter::once(&mut self.carry);
        for leg in self.pending.iter_mut().flatten().chain(carry) {
            let take = n.min(leg.len());
            for (o, s) in out[start..start + take].iter_mut().zip(leg.drain(..take)) {
                *o += s;
            }
        }
        n
    }
}

/// The endpoint flow and role a default-device notice names.
#[cfg_attr(not(windows), allow(dead_code))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Flow {
    Render,
    Capture,
    Other,
}

#[cfg_attr(not(windows), allow(dead_code))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Role {
    Console,
    Multimedia,
    Communications,
    Other,
}

/// The most legs a [`DeviceWatch`] tells apart. Windows is heard through
/// at most two, the communications and the console outputs.
pub(super) const MAX_LEGS: usize = 8;

const CONSOLE: u32 = 1;
const COMMUNICATIONS: u32 = 1 << 1;
/// A leg was lost without saying which: every leg counts as lost.
const ANY_LOST: u32 = 1 << 2;
/// In a slot's word, the lost flag; the generation is the bits above it.
const LOST: u32 = 1;

/// What a [`DeviceWatch`] has seen since it was last taken.
#[cfg_attr(not(windows), allow(dead_code))]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct Changes {
    /// The default output for everything else changed.
    pub(super) console: bool,
    /// The default output for calls changed.
    pub(super) communications: bool,
    /// The legs lost, one bit per leg slot.
    pub(super) lost: u32,
}

#[cfg_attr(not(windows), allow(dead_code))]
impl Changes {
    #[cfg_attr(not(test), allow(dead_code))]
    pub(super) fn is_empty(&self) -> bool {
        !self.console && !self.communications && self.lost == 0
    }
}

/// Which leg a lost notice is from: its slot, and the generation it was
/// armed with. A leg rebuilt in the same slot has a newer generation, so a
/// late notice from the leg it replaced is ignored.
#[cfg_attr(not(windows), allow(dead_code))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct LegToken {
    slot: usize,
    generation: u32,
}

#[derive(Debug, Default)]
struct WatchState {
    /// [`CONSOLE`], [`COMMUNICATIONS`] and [`ANY_LOST`].
    roles: AtomicU32,
    /// Each slot's generation, shifted up by one, and its [`LOST`] flag:
    /// one word, so a lost notice compares the generation and sets the flag
    /// in one step, and a slot armed again cannot take a late notice from
    /// the leg it replaced.
    slots: [AtomicU32; MAX_LEGS],
    /// A bit for each slot that holds a leg: armed and not disarmed since.
    occupied: AtomicU32,
}

/// Set from a notification callback or a capture thread when the outputs
/// heard are no longer the right ones: a default output for either role
/// changed, or a leg's device went away. Read by [`Mixdown`] on the
/// polling thread. Only atomic operations, so it is safe from whatever
/// thread Windows calls back on.
#[cfg_attr(not(windows), allow(dead_code))]
#[derive(Debug, Clone, Default)]
pub(super) struct DeviceWatch(Arc<WatchState>);

#[cfg_attr(not(windows), allow(dead_code))]
impl DeviceWatch {
    /// A default device changed. Only an output's console or communications
    /// default counts: those are the two listened to.
    pub(super) fn default_changed(&self, flow: Flow, role: Role) {
        let bit = match (flow, role) {
            (Flow::Render, Role::Console) => CONSOLE,
            (Flow::Render, Role::Communications) => COMMUNICATIONS,
            _ => return,
        };
        self.0.roles.fetch_or(bit, Ordering::AcqRel);
    }

    /// A leg's device was invalidated, or its capture failed, without
    /// saying which leg: counted as every leg lost. The capture threads no
    /// longer call it, each reporting through its [`LegToken`]; kept for a
    /// loss that cannot name its leg.
    #[cfg_attr(not(test), allow(dead_code))]
    pub(super) fn lost(&self) {
        self.0.roles.fetch_or(ANY_LOST, Ordering::AcqRel);
    }

    /// A leg is opened in `slot`: a new generation for the slot, and any
    /// loss still waiting from the slot's last leg forgotten. Called on the
    /// polling thread only, which is the only writer of generations.
    ///
    /// # Panics
    ///
    /// If `slot` is not below [`MAX_LEGS`].
    pub(super) fn arm(&self, slot: usize) -> LegToken {
        assert!(slot < MAX_LEGS, "leg slot {slot} past {MAX_LEGS}");
        let word = &self.0.slots[slot];
        let generation = (word.load(Ordering::Acquire) >> 1).wrapping_add(1) & (u32::MAX >> 1);
        word.store(generation << 1, Ordering::Release);
        self.0.occupied.fetch_or(1 << slot, Ordering::AcqRel);
        LegToken { slot, generation }
    }

    /// The leg in `slot` was dropped and its thread joined, and nothing
    /// takes the slot yet: a late loss from that leg is ignored.
    ///
    /// # Panics
    ///
    /// If `slot` is not below [`MAX_LEGS`].
    pub(super) fn disarm(&self, slot: usize) {
        assert!(slot < MAX_LEGS, "leg slot {slot} past {MAX_LEGS}");
        self.0.occupied.fetch_and(!(1 << slot), Ordering::AcqRel);
        let word = &self.0.slots[slot];
        let generation = (word.load(Ordering::Acquire) >> 1).wrapping_add(1) & (u32::MAX >> 1);
        word.store(generation << 1, Ordering::Release);
    }

    /// The leg `token` names was lost; ignored when the slot has been
    /// armed again since, as a leg that was already replaced is.
    pub(super) fn lost_leg(&self, token: LegToken) {
        let armed = token.generation << 1;
        // Fails, and so does nothing, when the slot has moved on to a newer
        // generation, or is already marked lost.
        let _ = self.0.slots[token.slot].compare_exchange(
            armed,
            armed | LOST,
            Ordering::AcqRel,
            Ordering::Acquire,
        );
    }

    /// Everything seen since the last take, and clear it. A leg's loss
    /// counts only while its slot holds a leg.
    pub(super) fn take(&self) -> Changes {
        let roles = self.0.roles.swap(0, Ordering::AcqRel);
        let occupied = self.0.occupied.load(Ordering::Acquire);
        let mut lost = 0;
        for (slot, word) in self.0.slots.iter().enumerate() {
            if word.fetch_and(!LOST, Ordering::AcqRel) & LOST != 0 {
                lost |= 1 << slot;
            }
        }
        lost &= occupied;
        if roles & ANY_LOST != 0 {
            lost = u32::MAX;
        }
        Changes {
            console: roles & CONSOLE != 0,
            communications: roles & COMMUNICATIONS != 0,
            lost,
        }
    }
}

/// The Windows reading end: a chain per leg, each in the leg's slot, the
/// mixer over them, and the device watch. Apart from the threads that feed
/// the rings, so it is tested with rings fed by hand.
///
/// It reports what the watch saw ([`Mixdown::changes`]) and never ends the
/// capture itself: the poll loop in `follow_legs.rs` decides what a change
/// means, and rebuilds the legs that changed through [`Mixdown::add`] and
/// [`Mixdown::remove`].
#[cfg_attr(not(windows), allow(dead_code))]
pub(super) struct Mixdown {
    /// Each slot's chain; `None` for a free slot. The same slots as the
    /// mixer's and the watch's.
    chains: Vec<Option<CaptureChain>>,
    mixer: Mixer,
    watch: DeviceWatch,
    /// Set, the next [`Mixdown::drain`] fails as a chain would: for the
    /// tests of what a failing chain does to a rebuild.
    #[cfg(test)]
    pub(super) fault: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

#[cfg_attr(not(windows), allow(dead_code))]
impl Mixdown {
    /// A mixdown over `chains`, in slots `0..chains.len()`.
    pub(super) fn new(chains: Vec<CaptureChain>, watch: DeviceWatch) -> Self {
        Self {
            mixer: Mixer::new(chains.len()),
            chains: chains.into_iter().map(Some).collect(),
            watch,
            #[cfg(test)]
            fault: Default::default(),
        }
    }

    pub(super) fn watch(&self) -> &DeviceWatch {
        &self.watch
    }

    /// The slot the next [`Mixdown::add`] puts its chain in.
    pub(super) fn free_slot(&self) -> usize {
        self.mixer.free_slot()
    }

    /// How many legs are being read.
    pub(super) fn legs(&self) -> usize {
        self.chains.iter().flatten().count()
    }

    /// Read a new leg's chain, in the first free slot, and say the slot. It
    /// joins the mix after what the other legs have waiting
    /// ([`Mixer::add_leg`]): call [`Mixdown::drain`] first, so that is all
    /// they have.
    pub(super) fn add(&mut self, chain: CaptureChain) -> usize {
        let slot = self.mixer.add_leg();
        if slot == self.chains.len() {
            self.chains.push(Some(chain));
        } else {
            self.chains[slot] = Some(chain);
        }
        slot
    }

    /// Stop reading the leg in `slot`, whose thread is stopped and joined:
    /// flush its chain's tail into the mix, which takes in what it reached
    /// as the other legs reach it, and free the slot. Says what the chain
    /// lost, overruns then gaps, to be counted after it. A free slot gives
    /// zeros.
    pub(super) fn remove(&mut self, slot: usize) -> Result<(u64, u64), CaptureError> {
        let Some(mut chain) = self.chains.get_mut(slot).and_then(Option::take) else {
            return Ok((0, 0));
        };
        let flushed = chain.finish_into(self.mixer.leg(slot));
        self.mixer.remove_leg(slot);
        flushed?;
        Ok((chain.overruns(), chain.gaps()))
    }

    /// Drain every leg into the mixer, mixing nothing.
    pub(super) fn drain(&mut self) -> Result<(), macalla_core::Error> {
        #[cfg(test)]
        if self.fault.swap(false, std::sync::atomic::Ordering::AcqRel) {
            return Err(macalla_core::Error::Audio("a chain failed".into()));
        }
        for (slot, chain) in self.chains.iter_mut().enumerate() {
            if let Some(chain) = chain {
                chain.poll_into(self.mixer.leg(slot))?;
            }
        }
        Ok(())
    }

    /// Drain every leg and mix what they all reached. Says nothing about
    /// the outputs: ask [`Mixdown::changes`] after.
    pub(super) fn poll_into(&mut self, out: &mut Vec<f32>) -> Result<usize, CaptureError> {
        self.drain()?;
        Ok(self.mixer.mix_into(out))
    }

    /// Flush every leg's tail and mix it all, a removed leg's carry too.
    pub(super) fn finish_into(&mut self, out: &mut Vec<f32>) -> Result<usize, CaptureError> {
        for (slot, chain) in self.chains.iter_mut().enumerate() {
            if let Some(chain) = chain {
                chain.finish_into(self.mixer.leg(slot))?;
            }
        }
        Ok(self.mixer.finish_into(out))
    }

    /// What the watch saw since the last take: the roles whose default
    /// changed, and the legs lost. Taken once.
    pub(super) fn changes(&self) -> Changes {
        self.watch.take()
    }

    /// How much audio the legs have delivered past what the mix has given
    /// out, in 16 kHz samples, for [`super::rebuild::Timeline::push`]: for
    /// each leg, what waits in the mixer for the others and what its chain
    /// holds back, and of those the most.
    ///
    /// The mix gives out only what every leg has reached, and every leg is
    /// lined up with the others when it joins, so a leg's audio past the
    /// mix is how far past the mix's end its device has played. The leg
    /// furthest along is the nearest to the wall clock, so it is the one
    /// counted: a slower leg only ever counts short.
    pub(super) fn held(&self) -> u64 {
        self.chains
            .iter()
            .enumerate()
            .filter_map(|(slot, chain)| {
                let chain = chain.as_ref()?;
                Some(self.mixer.pending_in(slot) as u64 + chain.held())
            })
            .max()
            .unwrap_or(0)
    }

    /// The overruns of the legs being read; a removed leg's are counted by
    /// the caller from [`Mixdown::remove`].
    pub(super) fn overruns(&self) -> u64 {
        self.chains
            .iter()
            .flatten()
            .map(CaptureChain::overruns)
            .sum()
    }

    pub(super) fn gaps(&self) -> u64 {
        self.chains.iter().flatten().map(CaptureChain::gaps).sum()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::system_audio::Step;
    use macalla_core::audio::ring::capture_ring;
    use macalla_core::audio::SAMPLE_RATE;

    /// What the bundled probe measured the tap delivering.
    fn probed() -> TapFormat {
        TapFormat {
            sample_rate: 48_000.0,
            channels: 2,
            bits_per_channel: 32,
            linear_pcm: true,
            float: true,
            non_interleaved: false,
        }
    }

    fn stereo() -> Layout {
        layout(&probed()).unwrap()
    }

    /// One interleaved buffer over `data`, as Core Audio would describe it.
    fn interleaved(data: &[f32], channels: u32) -> Buffer<'_> {
        Buffer {
            channels,
            bytes: std::mem::size_of_val(data) as u32,
            data: Some(data),
        }
    }

    /// Write `cycles`, each stamped with its sample time, as the callback
    /// does, and read back what the ring holds.
    fn written(layout: Layout, cycles: &[(Option<f64>, &[Buffer<'_>])]) -> Vec<f32> {
        let (mut sink, mut source) = capture_ring(1 << 16, layout.channels);
        let mut clock = Clock::default();
        for (at, buffers) in cycles {
            write_cycle(&mut clock, *at, buffers, layout, &mut sink);
        }
        let mut out = Vec::new();
        source.read_into(&mut out);
        out
    }

    #[test]
    fn the_probed_format_configures_the_chain_for_its_rate_and_channels() {
        assert_eq!(
            stereo(),
            Layout {
                rate: 48_000,
                channels: 2,
                interleaved: true,
            }
        );
        let one_buffer_per_channel = TapFormat {
            non_interleaved: true,
            ..probed()
        };
        assert!(!layout(&one_buffer_per_channel).unwrap().interleaved);
    }

    #[test]
    fn a_format_this_cannot_read_is_refused_with_the_format() {
        let refused = [
            TapFormat {
                float: false,
                bits_per_channel: 16,
                ..probed()
            },
            TapFormat {
                linear_pcm: false,
                ..probed()
            },
            TapFormat {
                channels: 0,
                ..probed()
            },
            TapFormat {
                channels: MAX_CHANNELS + 1,
                ..probed()
            },
            TapFormat {
                sample_rate: 0.0,
                ..probed()
            },
            TapFormat {
                sample_rate: f64::NAN,
                ..probed()
            },
            TapFormat {
                sample_rate: 44_100.5,
                ..probed()
            },
        ];
        for format in refused {
            // Compared as text: NaN is not equal to itself.
            match layout(&format) {
                Err(OpenError::Format(f)) => assert_eq!(format!("{f:?}"), format!("{format:?}")),
                other => panic!("{format:?} gave {other:?}"),
            }
        }
    }

    #[test]
    fn a_second_of_the_probed_format_comes_out_as_a_second_of_sixteen_k_mono() {
        let (mut sink, mut chain) = chain_for(stereo(), 2.0).unwrap();
        let second: Vec<f32> = (0..48_000)
            .flat_map(|i| {
                let s = (i as f32 * 440.0 * std::f32::consts::TAU / 48_000.0).sin();
                [s, s]
            })
            .collect();
        let mut clock = Clock::default();
        for (i, cycle) in second.chunks(512 * 2).enumerate() {
            let at = Some((i * 512) as f64);
            write_cycle(
                &mut clock,
                at,
                &[interleaved(cycle, 2)],
                stereo(),
                &mut sink,
            );
        }

        let mut out = Vec::new();
        chain.poll_into(&mut out).unwrap();
        chain.finish_into(&mut out).unwrap();

        let drift = (out.len() as i64 - SAMPLE_RATE as i64).abs();
        assert!(drift <= 64, "got {} samples", out.len());
        assert_eq!(chain.overruns(), 0);
    }

    #[test]
    fn one_buffer_per_channel_is_interleaved_into_the_ring() {
        let apart = Layout {
            interleaved: false,
            ..stereo()
        };
        let left: Vec<f32> = (0..600).map(|i| i as f32).collect();
        let right: Vec<f32> = (0..600).map(|i| -(i as f32)).collect();

        let out = written(
            apart,
            &[(Some(0.0), &[interleaved(&left, 1), interleaved(&right, 1)])],
        );

        let expected: Vec<f32> = (0..600).flat_map(|i| [i as f32, -(i as f32)]).collect();
        assert_eq!(out, expected, "past the stack buffer's 256 frames too");
    }

    #[test]
    fn a_skipped_cycle_is_written_as_zero_frames_in_its_place() {
        // Four-frame cycles stamped 0, 4 and 8, then 20: the cycles at 12
        // and 16 never came, and are owed as eight frames of zeros.
        let cycle: Vec<f32> = vec![1.0; 4 * 2];
        let buffer = [interleaved(&cycle, 2)];
        let out = written(
            stereo(),
            &[
                (Some(0.0), &buffer),
                (Some(4.0), &buffer),
                (Some(8.0), &buffer),
                (Some(20.0), &buffer),
            ],
        );

        assert_eq!(out.len(), (4 * 4 + 8) * 2, "the clock held");
        assert!(out[..12 * 2].iter().all(|&s| s == 1.0));
        assert!(out[12 * 2..20 * 2].iter().all(|&s| s == 0.0), "{out:?}");
        assert!(out[20 * 2..].iter().all(|&s| s == 1.0));
    }

    #[test]
    fn a_long_gap_is_written_whole_between_the_cycles() {
        // Past the size of any one piece of zeros: the stamp jumps 10,000
        // frames, a little over 200 ms at the probed rate.
        let cycle: Vec<f32> = vec![1.0; 4 * 2];
        let buffer = [interleaved(&cycle, 2)];
        let out = written(stereo(), &[(Some(0.0), &buffer), (Some(10_004.0), &buffer)]);

        assert_eq!(out.len(), 8 + 10_000 * 2 + 8);
        assert!(out[..8].iter().all(|&s| s == 1.0));
        assert_eq!(
            out[8..8 + 20_000].iter().filter(|&&s| s == 0.0).count(),
            20_000,
            "exactly 10,000 stereo frames of zeros between the cycles"
        );
        assert!(out[8 + 20_000..].iter().all(|&s| s == 1.0));
    }

    #[test]
    fn a_gap_past_the_in_band_limit_is_counted_and_put_back_by_the_reader() {
        // Three seconds owed: one written in place, two counted apart from
        // the overruns and put back by the chain.
        let mono = Layout {
            rate: SAMPLE_RATE,
            channels: 1,
            interleaved: true,
        };
        let (mut sink, mut chain) = chain_for(mono, 30.0).unwrap();
        let cycle = [0.5f32; 160];
        let buffer = [interleaved(&cycle, 1)];
        let mut clock = Clock::default();
        write_cycle(&mut clock, Some(0.0), &buffer, mono, &mut sink);
        let late = 160.0 + 3.0 * SAMPLE_RATE as f64;
        write_cycle(&mut clock, Some(late), &buffer, mono, &mut sink);

        let mut out = Vec::new();
        chain.poll_into(&mut out).unwrap();
        assert_eq!(
            out.len(),
            160 + 3 * SAMPLE_RATE as usize + 160,
            "the clock held"
        );
        assert_eq!(chain.gaps(), 2 * SAMPLE_RATE as u64);
        assert_eq!(chain.overruns(), 0, "a gap is not the reader's lag");
    }

    #[test]
    fn a_jump_backward_owes_nothing_and_the_clock_starts_again_from_it() {
        let mut clock = Clock::default();
        assert_eq!(clock.advance(Some(1_000.0), 4, 100), 0);
        assert_eq!(clock.advance(Some(1_004.0), 4, 100), 0);
        // A device that restarted its count.
        assert_eq!(clock.advance(Some(0.0), 4, 100), 0);
        assert_eq!(
            clock.advance(Some(4.0), 4, 100),
            0,
            "counted from the new stamp"
        );
        assert_eq!(clock.advance(Some(10.0), 4, 100), 2);
    }

    #[test]
    fn a_huge_jump_is_filled_only_up_to_the_cap() {
        let mut clock = Clock::default();
        clock.advance(Some(0.0), 512, 480_000);
        assert_eq!(clock.advance(Some(3.6e9), 512, 480_000), 480_000);
        assert_eq!(
            MAX_GAP_SECONDS as usize * stereo().rate as usize,
            480_000,
            "ten seconds at the probed rate"
        );
    }

    #[test]
    fn the_ring_always_holds_the_longest_gap_and_room_after_it() {
        assert!(MIN_RING_SECONDS > MAX_GAP_SECONDS as f32);
        assert_eq!(
            ring_seconds_for(1.0),
            MIN_RING_SECONDS,
            "raised to the floor"
        );
        assert_eq!(ring_seconds_for(30.0), 30.0, "more is kept as asked");
    }

    #[test]
    fn a_cycle_with_no_valid_stamp_moves_the_clock_on_by_its_frames() {
        let mut clock = Clock::default();
        assert_eq!(clock.advance(Some(0.0), 4, 100), 0);
        assert_eq!(clock.advance(None, 4, 100), 0);
        assert_eq!(clock.advance(Some(8.0), 4, 100), 0, "no gap: 0, 4, 8");
        assert_eq!(
            clock.advance(Some(12.4), 4, 100),
            0,
            "under half a frame is jitter"
        );
    }

    #[test]
    fn a_missing_buffer_in_a_stereo_pair_is_a_whole_cycle_of_zeros() {
        // One buffer per channel, and the right one has no data. Counting
        // only the buffers with data would read a mono cycle and write half
        // the frames; the cycle is written as all of its frames, silent.
        let apart = Layout {
            interleaved: false,
            ..stereo()
        };
        let left = [0.5f32; 6];
        let right = Buffer {
            channels: 1,
            bytes: std::mem::size_of_val(&left) as u32,
            data: None,
        };
        let out = written(
            apart,
            &[
                (Some(0.0), &[interleaved(&left, 1), right]),
                (Some(6.0), &[interleaved(&left, 1), interleaved(&left, 1)]),
            ],
        );

        assert_eq!(out.len(), 6 * 2 * 2, "two cycles of six stereo frames");
        assert!(out[..12].iter().all(|&s| s == 0.0), "{out:?}");
        assert!(out[12..].iter().all(|&s| s == 0.5), "{out:?}");
    }

    #[test]
    fn a_buffer_that_is_not_the_expected_layout_is_zeros() {
        // Interleaved stereo expected; a buffer that says it holds one
        // channel is not guessed at.
        let samples = [0.5f32; 8];
        let out = written(stereo(), &[(Some(0.0), &[interleaved(&samples, 1)])]);
        assert_eq!(out, [0.0; 8], "four stereo frames of zeros");

        // Two buffers where one interleaved buffer was expected.
        let out = written(
            stereo(),
            &[(
                Some(0.0),
                &[interleaved(&samples, 2), interleaved(&samples, 2)],
            )],
        );
        assert_eq!(out, [0.0; 8]);
    }

    #[test]
    fn frames_the_ring_drops_come_out_of_the_chain_as_zeros() {
        // A one-second ring at 16 kHz mono, handed a second and a quarter
        // at once while the reader is away: the last quarter is dropped,
        // and comes out as a quarter second of zeros.
        let mono = Layout {
            rate: SAMPLE_RATE,
            channels: 1,
            interleaved: true,
        };
        let (mut sink, mut chain) = chain_for(mono, 1.0).unwrap();
        let cycle = vec![0.25f32; 20_000];
        write_cycle(
            &mut Clock::default(),
            Some(0.0),
            &[interleaved(&cycle, 1)],
            mono,
            &mut sink,
        );

        let mut out = Vec::new();
        chain.poll_into(&mut out).unwrap();
        assert_eq!(out.len(), 20_000, "the clock held");
        assert!(out[..16_000].iter().all(|&s| s == 0.25));
        assert!(out[16_000..].iter().all(|&s| s == 0.0));
        assert_eq!(chain.overruns(), 4_000);
    }

    #[test]
    fn samples_beyond_full_scale_pass_the_ring_and_the_chain_unclamped() {
        // Measured from a tap: a peak of 1.28. Nothing between the callback
        // and the engine may clamp or refuse it. Whether each engine
        // tolerates it is untested per engine. Tap audio has been heard as
        // Others turns in a signed build (2026-09-23, on the session's engine,
        // which was not recorded); each engine on its own is not yet checked.
        let mono = Layout {
            rate: SAMPLE_RATE,
            channels: 1,
            interleaved: true,
        };
        let (mut sink, mut chain) = chain_for(mono, 1.0).unwrap();
        let loud = [1.28f32, -1.28, 2.5, -0.3];
        write_cycle(
            &mut Clock::default(),
            Some(0.0),
            &[interleaved(&loud, 1)],
            mono,
            &mut sink,
        );
        let mut out = Vec::new();
        chain.poll_into(&mut out).unwrap();
        assert_eq!(out, loud, "straight through at 16 kHz");

        // And through a real downmix and resample: the probed format, loud.
        let (mut sink, mut chain) = chain_for(stereo(), 1.0).unwrap();
        let loud: Vec<f32> = (0..9_600)
            .flat_map(|i| {
                let s = 1.28 * (i as f32 * 440.0 * std::f32::consts::TAU / 48_000.0).sin();
                [s, s]
            })
            .collect();
        write_cycle(
            &mut Clock::default(),
            Some(0.0),
            &[interleaved(&loud, 2)],
            stereo(),
            &mut sink,
        );
        let mut out = Vec::new();
        chain.poll_into(&mut out).unwrap();
        chain.finish_into(&mut out).unwrap();
        let peak = out.iter().fold(0.0f32, |p, s| p.max(s.abs()));
        assert!(peak > 1.0, "peak {peak}: clamped somewhere");
    }

    /// A reader of the probed format, built at 16 kHz mono so what goes in
    /// comes out unchanged, whose re-read answers from `now`.
    fn reader(
        now: impl FnMut() -> Result<Reread, OpenError> + Send + 'static,
    ) -> (CaptureSink, Reader, Arc<AtomicBool>) {
        let built = Layout {
            rate: SAMPLE_RATE,
            channels: 1,
            interleaved: true,
        };
        let (sink, chain) = chain_for(built, 1.0).unwrap();
        let recheck = Arc::new(AtomicBool::new(false));
        let reader = Reader {
            chain,
            built,
            format: as_built(),
            nominal_rate: SAMPLE_RATE as f64,
            recheck: Arc::clone(&recheck),
            read_format: Box::new(now),
        };
        (sink, reader, recheck)
    }

    /// The format a [`reader`] was built for.
    fn as_built() -> TapFormat {
        TapFormat {
            sample_rate: SAMPLE_RATE as f64,
            channels: 1,
            ..probed()
        }
    }

    /// A re-read finding `stream`, on a device running at its rate.
    fn agreeing(stream: TapFormat) -> Reread {
        Reread {
            stream,
            nominal_rate: stream.sample_rate,
        }
    }

    #[test]
    fn a_notice_with_the_format_unchanged_is_no_change() {
        // As a notice about a format already read, or from starting the
        // device, would be.
        let (mut sink, mut reader, recheck) = reader(|| Ok(agreeing(as_built())));
        sink.write(&[0.5; 160]);
        recheck.store(true, Ordering::Release);
        let mut out = Vec::new();

        assert_eq!(reader.poll_into(&mut out).unwrap(), 160);
        assert_eq!(reader.changed(), Change::Same);
        assert!(!recheck.load(Ordering::Acquire), "the notice was taken");
        assert!(reader.finish_into(&mut out).is_ok());
    }

    #[test]
    fn a_notice_with_the_format_changed_asks_for_a_rearm_after_what_came_before_it() {
        // The output dropped to a headset's call rate.
        let dropped = TapFormat {
            sample_rate: 24_000.0,
            ..as_built()
        };
        let (mut sink, mut reader, recheck) = reader(move || Ok(agreeing(dropped)));
        sink.write(&[0.5; 160]);
        let mut out = Vec::new();
        assert_eq!(reader.poll_into(&mut out).unwrap(), 160);
        assert_eq!(reader.changed(), Change::Same, "no notice yet");

        sink.write(&[0.25; 160]);
        recheck.store(true, Ordering::Release);
        assert_eq!(reader.poll_into(&mut out).unwrap(), 160);
        assert_eq!(
            reader.changed(),
            Change::Rearm {
                layout: layout(&dropped).unwrap(),
                format: dropped,
            },
            "a rebuild, not an end"
        );
        assert_eq!(out.len(), 320, "drained before the change was seen");
        assert_eq!(reader.changed(), Change::Same, "taken once");
        assert!(reader.finish_into(&mut out).is_ok());
    }

    #[test]
    fn a_notice_whose_re_read_fails_asks_for_a_new_tap() {
        let (_sink, mut reader, recheck) = reader(|| {
            Err(OpenError::CoreAudio {
                step: Step::ReadStreamFormat,
                status: -1,
            })
        });
        recheck.store(true, Ordering::Release);
        assert_eq!(reader.changed(), Change::Recreate { format: None });
    }

    #[test]
    fn a_nominal_rate_that_disagrees_with_the_stream_is_a_change() {
        // The stream still says what the chain was built for, but the
        // device runs at 24 kHz.
        let (_sink, mut reader, recheck) = reader(|| {
            Ok(Reread {
                stream: as_built(),
                nominal_rate: 24_000.0,
            })
        });
        recheck.store(true, Ordering::Release);
        assert_eq!(
            reader.changed(),
            Change::Recreate {
                format: Some(as_built())
            }
        );
    }

    #[test]
    fn a_disagreement_the_chain_was_built_with_is_no_change() {
        // The device already ran at 24 kHz under a 16 kHz stream when the
        // chain was built; a notice that finds the same is not a change.
        let (_sink, mut reader, recheck) = reader(|| {
            Ok(Reread {
                stream: as_built(),
                nominal_rate: 24_000.0,
            })
        });
        reader.nominal_rate = 24_000.0;
        recheck.store(true, Ordering::Release);
        assert_eq!(reader.changed(), Change::Same);
    }

    #[test]
    fn a_format_this_cannot_read_asks_for_a_new_tap() {
        let unreadable = TapFormat {
            float: false,
            ..as_built()
        };
        let (_sink, mut reader, recheck) = reader(move || Ok(agreeing(unreadable)));
        recheck.store(true, Ordering::Release);
        assert_eq!(
            reader.changed(),
            Change::Recreate {
                format: Some(unreadable)
            }
        );
    }

    #[test]
    fn a_recreate_outranks_a_rearm_seen_before_the_same_rebuild() {
        let to = TapFormat {
            sample_rate: 24_000.0,
            ..as_built()
        };
        let rearm = Change::Rearm {
            layout: layout(&to).unwrap(),
            format: to,
        };
        let recreate = Change::Recreate { format: None };
        assert_eq!(rearm.merged(recreate), recreate);
        assert_eq!(
            recreate.merged(rearm),
            Change::Recreate { format: Some(to) }
        );
        assert_eq!(rearm.merged(Change::Same), rearm);
    }

    #[test]
    fn no_notice_is_no_re_read_and_no_change() {
        let (mut sink, mut reader, _recheck) = reader(|| panic!("read with no notice"));
        sink.write(&[0.5; 160]);
        let mut out = Vec::new();
        assert_eq!(reader.poll_into(&mut out).unwrap(), 160);
        assert_eq!(reader.changed(), Change::Same);
        assert!(reader.finish_into(&mut out).is_ok());
    }

    // Windows: leg selection, the mix format, the pacer, the mixer and the
    // device watch. Pure, so they run on every OS.

    fn id(s: &str) -> Option<String> {
        Some(s.to_string())
    }

    #[test]
    fn the_same_default_for_both_roles_is_one_leg() {
        let legs = legs_for(id("speakers"), id("speakers")).unwrap();
        assert_eq!(
            legs,
            [LegPlan {
                id: "speakers".into(),
                communications: true,
                console: true,
            }]
        );
    }

    #[test]
    fn different_defaults_are_two_legs_the_call_device_first() {
        let legs = legs_for(id("speakers"), id("headset")).unwrap();
        assert_eq!(
            legs,
            [
                LegPlan {
                    id: "headset".into(),
                    communications: true,
                    console: false,
                },
                LegPlan {
                    id: "speakers".into(),
                    communications: false,
                    console: true,
                },
            ]
        );
    }

    #[test]
    fn a_missing_default_is_left_out_and_none_at_all_is_no_render_device() {
        let legs = legs_for(id("speakers"), None).unwrap();
        assert_eq!(legs.len(), 1);
        assert!(legs[0].console && !legs[0].communications);
        assert!(matches!(
            legs_for(None, None),
            Err(OpenError::NoRenderDevice)
        ));
    }

    /// What shared mode almost always reports: 48 kHz stereo float, as
    /// `WAVE_FORMAT_EXTENSIBLE`.
    fn shared_mix() -> WaveFormat {
        WaveFormat {
            tag: WAVE_FORMAT_EXTENSIBLE,
            channels: 2,
            rate: 48_000,
            bits: 32,
            sub_format: Some(SubFormat::Float),
        }
    }

    #[test]
    fn a_float_mix_format_lays_out_as_interleaved_frames_at_its_rate() {
        assert_eq!(
            layout(&tap_format(&shared_mix())).unwrap(),
            Layout {
                rate: 48_000,
                channels: 2,
                interleaved: true,
            }
        );
        let plain = WaveFormat {
            tag: WAVE_FORMAT_IEEE_FLOAT,
            sub_format: None,
            channels: 8,
            rate: 44_100,
            ..shared_mix()
        };
        assert_eq!(
            layout(&tap_format(&plain)).unwrap(),
            Layout {
                rate: 44_100,
                channels: 8,
                interleaved: true,
            }
        );
    }

    #[test]
    fn a_mix_format_that_is_not_float_is_refused() {
        let refused = [
            WaveFormat {
                sub_format: Some(SubFormat::Pcm),
                bits: 16,
                ..shared_mix()
            },
            WaveFormat {
                sub_format: Some(SubFormat::Other),
                ..shared_mix()
            },
            WaveFormat {
                sub_format: None,
                ..shared_mix()
            },
            WaveFormat {
                tag: WAVE_FORMAT_PCM,
                sub_format: None,
                bits: 16,
                ..shared_mix()
            },
            WaveFormat {
                tag: 0x0055,
                sub_format: None,
                ..shared_mix()
            },
            WaveFormat {
                channels: 9,
                ..shared_mix()
            },
        ];
        for format in refused {
            assert!(
                matches!(layout(&tap_format(&format)), Err(OpenError::Format(_))),
                "{format:?}"
            );
        }
    }

    const MS: u64 = 48;

    #[test]
    fn silence_is_owed_as_zeros_up_to_the_allowance() {
        let mut pacer = Pacer::new(48_000);
        assert_eq!(
            pacer.owed(Duration::from_millis(40)),
            0,
            "within the allowance"
        );
        assert_eq!(
            pacer.owed(Duration::from_secs(2)),
            2 * 48_000 - PACER_ALLOWANCE_MS * MS,
            "two seconds of nothing, padded to the allowance"
        );
        assert_eq!(
            pacer.owed(Duration::from_millis(2_100)),
            100 * MS,
            "and kept there"
        );
    }

    #[test]
    fn audio_resuming_after_silence_never_lands_past_the_wall_clock() {
        let mut pacer = Pacer::new(48_000);
        let mut written = pacer.owed(Duration::from_secs(3));
        // Sound again: 10 ms packets, each read as it ends, the first one
        // read at the very wake that padded, so all of it was captured
        // before that wake. Padding to the wall clock would put it past
        // its own time.
        for i in 0..300u64 {
            pacer.wrote(10 * MS);
            written += 10 * MS;
            let now = Duration::from_millis(3_000 + 10 * i);
            written += pacer.owed(now);
            let due = now.as_millis() as u64 * MS;
            assert!(written <= due, "overshot at {now:?}: {written} > {due}");
        }
        assert_eq!(
            pacer.owed(Duration::from_millis(6_000)),
            0,
            "steady sound owes nothing"
        );
    }

    #[test]
    fn a_gap_past_the_bound_is_owed_only_up_to_it() {
        let mut pacer = Pacer::new(48_000);
        assert_eq!(
            pacer.owed(Duration::from_secs(3_600)),
            u64::from(MAX_GAP_SECONDS) * 48_000,
            "an hour asleep owes ten seconds"
        );
        assert_eq!(
            pacer.owed(Duration::from_millis(3_600_100)),
            100 * MS,
            "and the rest is forgiven, not owed again"
        );
    }

    #[test]
    fn one_leg_passes_through_the_mixer_unchanged() {
        let mut mixer = Mixer::new(1);
        mixer.leg(0).extend([0.5, -1.5, 2.0]);
        let mut out = Vec::new();
        assert_eq!(mixer.mix_into(&mut out), 3);
        assert_eq!(out, [0.5, -1.5, 2.0]);
    }

    #[test]
    fn legs_of_unequal_length_mix_only_what_both_reached() {
        let mut mixer = Mixer::new(2);
        mixer.leg(0).extend([0.25; 5]);
        mixer.leg(1).extend([0.5; 3]);
        let mut out = vec![9.0];
        assert_eq!(mixer.mix_into(&mut out), 3);
        assert_eq!(out, [9.0, 0.75, 0.75, 0.75], "appended, summed, no gain");

        mixer.leg(1).extend([1.0; 4]);
        assert_eq!(mixer.mix_into(&mut out), 2);
        assert_eq!(out[4..], [1.25, 1.25]);
    }

    #[test]
    fn finishing_mixes_the_longer_legs_tail_as_it_is() {
        let mut mixer = Mixer::new(2);
        mixer.leg(0).extend([0.75, 0.75]);
        mixer.leg(1).extend([0.5, 0.5, 0.5, -0.5]);
        let mut out = Vec::new();
        assert_eq!(mixer.finish_into(&mut out), 4);
        assert_eq!(out, [1.25, 1.25, 0.5, -0.5], "unclamped, and the tail kept");
        assert_eq!(mixer.finish_into(&mut out), 0, "nothing left");
    }

    /// Two 16 kHz mono legs, fed by hand, mixed as Windows mixes them.
    fn mixdown() -> (CaptureSink, CaptureSink, Mixdown, DeviceWatch) {
        let mono = Layout {
            rate: SAMPLE_RATE,
            channels: 1,
            interleaved: true,
        };
        let (a, first) = chain_for(mono, 1.0).unwrap();
        let (b, second) = chain_for(mono, 1.0).unwrap();
        let watch = DeviceWatch::default();
        (
            a,
            b,
            Mixdown::new(vec![first, second], watch.clone()),
            watch,
        )
    }

    #[test]
    fn a_default_output_changing_asks_for_a_rebuild_after_what_came_before_it() {
        use crate::system_audio::rebuild::{reason_for, RebuildReason};
        let (mut a, mut b, mut mixdown, watch) = mixdown();
        a.write(&[0.25; 160]);
        b.write(&[0.5; 160]);
        let mut out = Vec::new();
        assert_eq!(mixdown.poll_into(&mut out).unwrap(), 160);
        assert_eq!(reason_for(mixdown.changes()), None);

        a.write(&[0.25; 160]);
        b.write(&[0.25; 160]);
        // As the notification client reports a headset becoming the
        // communications device.
        watch.default_changed(Flow::Render, Role::Communications);
        let result = mixdown.poll_into(&mut out);

        assert!(matches!(result, Ok(160)), "not the end: {result:?}");
        assert_eq!(
            reason_for(mixdown.changes()),
            Some(RebuildReason::OutputChanged {
                console: false,
                communications: true,
            }),
            "a rebuild, for the role that changed"
        );
        assert!(mixdown.changes().is_empty(), "taken once");
        assert_eq!(out.len(), 320, "everything drained still mixed");
        assert!(out[..160].iter().all(|&s| s == 0.75));
        assert!(out[160..].iter().all(|&s| s == 0.5));
        assert!(mixdown.finish_into(&mut out).is_ok());
    }

    #[test]
    fn a_lost_leg_asks_for_a_rebuild_too() {
        use crate::system_audio::rebuild::{reason_for, RebuildReason};
        let (_a, _b, mut mixdown, watch) = mixdown();
        let _first = watch.arm(0);
        let second = watch.arm(1);
        watch.lost_leg(second);
        assert!(mixdown.poll_into(&mut Vec::new()).is_ok());
        let changes = mixdown.changes();
        assert_eq!(changes.lost, 0b10, "the leg that went");
        assert_eq!(reason_for(changes), Some(RebuildReason::OutputLost));
    }

    #[test]
    fn notices_about_other_flows_and_roles_ask_for_nothing() {
        let (_a, _b, mut mixdown, watch) = mixdown();
        watch.default_changed(Flow::Capture, Role::Communications);
        watch.default_changed(Flow::Render, Role::Multimedia);
        watch.default_changed(Flow::Other, Role::Console);
        watch.default_changed(Flow::Render, Role::Other);
        assert!(mixdown.poll_into(&mut Vec::new()).is_ok());
        assert!(mixdown.changes().is_empty());
        assert!(mixdown.finish_into(&mut Vec::new()).is_ok());
    }

    #[test]
    fn a_removed_legs_tail_is_mixed_in_and_its_counts_handed_back() {
        let (mut a, mut b, mut mixdown, _watch) = mixdown();
        a.write(&[0.25; 100]);
        b.write(&[0.5; 160]);
        b.skip_frames(3, 0);
        let mut out = Vec::new();
        assert_eq!(mixdown.poll_into(&mut out).unwrap(), 100);
        assert_eq!(mixdown.gaps(), 3);
        // The second leg goes; what it reached past the first is kept.
        assert_eq!(mixdown.remove(1).unwrap(), (0, 3));
        assert_eq!(mixdown.gaps(), 0, "counted by the caller from here");
        assert_eq!(mixdown.legs(), 1);
        assert_eq!(mixdown.free_slot(), 1);
        a.write(&[0.25; 100]);
        assert_eq!(mixdown.poll_into(&mut out).unwrap(), 100);
        assert_eq!(out.len(), 200);
        assert!(out[..100].iter().all(|&s| s == 0.75));
        assert!(out[100..160].iter().all(|&s| s == 0.75), "the carry");
        assert!(
            out[160..163].iter().all(|&s| s == 0.25),
            "its gap, as zeros"
        );
        assert!(out[163..].iter().all(|&s| s == 0.25));
        assert_eq!(mixdown.remove(1).unwrap(), (0, 0), "a free slot");
    }

    #[test]
    fn an_added_leg_joins_after_what_the_others_have_drained() {
        let (mut a, _b, mut mixdown, _watch) = mixdown();
        mixdown.remove(1).unwrap();
        let mut out = Vec::new();
        a.write(&[0.25; 50]);
        mixdown.drain().unwrap();
        let (mut c, chain) = chain_for(
            Layout {
                rate: SAMPLE_RATE,
                channels: 1,
                interleaved: true,
            },
            1.0,
        )
        .unwrap();
        assert_eq!(mixdown.add(chain), 1, "the freed slot");
        assert_eq!(mixdown.held(), 50, "the first leg's 50 waiting");
        c.write(&[0.5; 10]);
        a.write(&[0.25; 10]);
        assert_eq!(mixdown.poll_into(&mut out).unwrap(), 60);
        assert!(out[..50].iter().all(|&s| s == 0.25));
        assert!(out[50..].iter().all(|&s| s == 0.75), "in step after it");
        assert_eq!(mixdown.held(), 0);
    }

    #[test]
    fn held_is_the_furthest_leg_past_the_mix() {
        // A 48 kHz leg holds some of its audio back in the resampler; a
        // 16 kHz leg holds none, and waits in the mixer for the other.
        let (mut sink, slow) = chain_for(stereo(), 1.0).unwrap();
        let (mut fast, chain) = chain_for(
            Layout {
                rate: SAMPLE_RATE,
                channels: 1,
                interleaved: true,
            },
            1.0,
        )
        .unwrap();
        let mut mixdown = Mixdown::new(vec![slow, chain], DeviceWatch::default());
        // 60 ms of the 48 kHz leg, 100 ms of the 16 kHz one: unequal, so
        // the furthest is told from the nearest.
        sink.write(&vec![0.25; 2_880 * 2]);
        fast.write(&[0.5; 1_600]);
        let mut out = Vec::new();
        let mixed = mixdown.poll_into(&mut out).unwrap() as u64;
        assert!(mixed < 960, "the resampler kept some back: {mixed}");
        assert_eq!(mixdown.held(), 1_600 - mixed, "the 16 kHz leg's wait");

        // Alone, the 48 kHz leg is the furthest, by what its chain holds.
        let (mut sink, alone) = chain_for(stereo(), 1.0).unwrap();
        let mut mixdown = Mixdown::new(vec![alone], DeviceWatch::default());
        sink.write(&vec![0.25; 2_880 * 2]);
        let mixed = mixdown.poll_into(&mut Vec::new()).unwrap() as u64;
        assert!(mixed < 960, "the resampler kept some back: {mixed}");
        assert_eq!(mixdown.held(), 960 - mixed, "what the chain holds back");
    }

    #[test]
    fn the_watch_says_which_role_changed_and_which_leg_was_lost() {
        let watch = DeviceWatch::default();
        watch.default_changed(Flow::Render, Role::Communications);
        let leg = watch.arm(1);
        watch.lost_leg(leg);
        assert_eq!(
            watch.take(),
            Changes {
                console: false,
                communications: true,
                lost: 0b10,
            }
        );
        assert!(watch.take().is_empty(), "taken once");
        watch.default_changed(Flow::Render, Role::Console);
        assert_eq!(
            watch.take(),
            Changes {
                console: true,
                ..Changes::default()
            }
        );
    }

    #[test]
    fn a_late_lost_from_an_old_generation_is_ignored() {
        let watch = DeviceWatch::default();
        let old = watch.arm(0);
        // The leg is rebuilt in the same slot; then the old leg's thread,
        // on its way out, reports its device gone.
        let new = watch.arm(0);
        watch.lost_leg(old);
        assert!(watch.take().is_empty(), "the old leg's word is ignored");
        watch.lost_leg(new);
        assert_eq!(watch.take().lost, 0b01, "the new leg's is not");
    }

    #[test]
    fn a_lost_notice_before_its_slot_is_rearmed_is_forgotten() {
        let watch = DeviceWatch::default();
        let old = watch.arm(0);
        watch.lost_leg(old);
        let _new = watch.arm(0);
        assert!(watch.take().is_empty(), "about the leg just replaced");
    }

    #[test]
    fn a_late_lost_from_a_dropped_leg_in_a_free_slot_reports_nothing() {
        let watch = DeviceWatch::default();
        let kept = watch.arm(0);
        let dropped = watch.arm(1);
        // The leg in slot 1 is dropped and joined; its last word, sent on
        // the way out, arrives after.
        watch.disarm(1);
        watch.lost_leg(dropped);
        assert!(watch.take().is_empty(), "nothing to rebuild");
        // One sent before the disarm is forgotten too.
        let again = watch.arm(1);
        watch.lost_leg(again);
        watch.disarm(1);
        assert!(watch.take().is_empty(), "forgotten with its leg");
        watch.lost_leg(kept);
        assert_eq!(watch.take().lost, 0b01, "a live leg's loss still counts");
    }

    #[test]
    fn a_lost_notice_naming_no_leg_counts_as_every_leg() {
        let watch = DeviceWatch::default();
        watch.lost();
        assert_eq!(watch.take().lost, u32::MAX);
    }

    #[test]
    fn an_added_leg_is_prefilled_to_what_the_others_have_waiting() {
        let mut mixer = Mixer::new(1);
        mixer.leg(0).extend([0.5; 4]);
        let added = mixer.add_leg();
        assert_eq!(added, 1);
        let mut out = Vec::new();
        assert_eq!(
            mixer.mix_into(&mut out),
            4,
            "the first leg is not held for the new one"
        );
        assert_eq!(out, [0.5; 4]);
        mixer.leg(0).extend([0.25; 2]);
        mixer.leg(1).extend([0.5; 2]);
        assert_eq!(mixer.mix_into(&mut out), 2);
        assert_eq!(out[4..], [0.75, 0.75], "and in step after it");
    }

    #[test]
    fn the_prefill_is_the_furthest_of_the_other_legs() {
        let mut mixer = Mixer::new(2);
        mixer.leg(0).extend([0.25; 4]);
        mixer.leg(1).extend([0.5; 10]);
        let added = mixer.add_leg();
        assert_eq!(mixer.leg(added).len(), 10, "the longer leg's 10, not 4");
    }

    #[test]
    fn the_prefill_counts_a_leg_removed_just_before() {
        // Removed and replaced with no mix between: the removed leg's 6
        // samples are carried, and the new leg starts after them.
        let mut mixer = Mixer::new(2);
        mixer.leg(0).extend([0.25; 2]);
        mixer.leg(1).extend([0.5; 6]);
        mixer.remove_leg(1);
        let added = mixer.add_leg();
        assert_eq!(mixer.leg(added).len(), 6);
    }

    #[test]
    fn mixer_legs_keep_their_slots_when_one_is_removed() {
        let mut mixer = Mixer::new(2);
        mixer.leg(0).extend([0.25; 2]);
        mixer.leg(1).extend([0.5; 2]);
        mixer.remove_leg(0);
        mixer.leg(1).extend([0.5; 1]);
        let mut out = Vec::new();
        assert_eq!(mixer.mix_into(&mut out), 3, "slot 1 is still the survivor");
        assert_eq!(out, [0.75, 0.75, 0.5]);
        assert_eq!(mixer.add_leg(), 0, "the freed slot is used again");
        assert_eq!(mixer.add_leg(), 2, "then a new one");
    }

    #[test]
    fn a_removed_legs_audio_is_mixed_in_as_the_others_reach_it() {
        let mut mixer = Mixer::new(2);
        mixer.leg(0).extend([0.25; 2]);
        mixer.leg(1).extend([0.5; 5]);
        mixer.remove_leg(1);
        let mut out = Vec::new();
        assert_eq!(
            mixer.mix_into(&mut out),
            2,
            "only what the leg left reached"
        );
        assert_eq!(out, [0.75, 0.75]);
        mixer.leg(0).extend([0.25; 4]);
        assert_eq!(mixer.mix_into(&mut out), 4);
        assert_eq!(
            out[2..],
            [0.75, 0.75, 0.75, 0.25],
            "then the carry runs out"
        );
    }

    #[test]
    fn a_leg_lost_and_reopened_alone_loses_no_audio_and_keeps_its_place() {
        // The only leg goes; its replacement joins after what it had.
        let mut mixer = Mixer::new(1);
        mixer.leg(0).extend([0.5; 3]);
        let new = mixer.add_leg();
        mixer.remove_leg(0);
        mixer.leg(new).extend([0.25; 2]);
        let mut out = Vec::new();
        assert_eq!(mixer.mix_into(&mut out), 5);
        assert_eq!(
            out,
            [0.5, 0.5, 0.5, 0.25, 0.25],
            "the old leg's audio over the new one's prefill, then the new one's"
        );
        mixer.leg(new).extend([0.25; 1]);
        assert_eq!(mixer.finish_into(&mut out), 1);
    }
}
