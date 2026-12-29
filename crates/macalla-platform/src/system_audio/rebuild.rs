// SPDX-License-Identifier: MIT
//! The rules for rebuilding a system audio capture in place, rather than
//! ending it, when its device or format changes under it. Apart from every
//! device, so each rule is tested on every OS:
//!
//! - [`Settle`]: when to rebuild after a burst of notices, how to back off
//!   when a rebuild fails, and when to give up and end the capture with the
//!   error it ends with today.
//! - [`Timeline`]: every sample of the output counted against the wall
//!   clock from the capture's start, and the time a rebuild takes, however
//!   it is spent, written as zeros.
//! - [`legs_to_change`]: on Windows, which outputs to keep, relabel, reopen
//!   or drop, so only a leg that changed is rebuilt.
//!
//! The macOS capture follows these through `follow.rs`, the Windows one
//! through `follow_legs.rs`; each uses only its own part, so outside the
//! tests a part is allowed to be unused.
#![cfg_attr(not(test), allow(dead_code))]

use super::pure::{Changes, LegPlan, Pacer};
use super::{CaptureError, TapFormat};
use macalla_core::audio::SAMPLE_RATE;
use std::collections::VecDeque;
use std::time::{Duration, Instant};

/// Why a capture was rebuilt, or would have been when it gave up.
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub enum RebuildReason {
    /// The format the capture reads changed (macOS): an output dropping to
    /// a headset's call rate would do it. `to` is `None` when the format
    /// could not be read again, which counts as a change.
    FormatChanged {
        from: TapFormat,
        to: Option<TapFormat>,
    },
    /// The default output for everything else (`console`), for calls
    /// (`communications`), or both, changed (Windows).
    OutputChanged { console: bool, communications: bool },
    /// An output heard went away, or its capture failed (Windows).
    OutputLost,
}

impl RebuildReason {
    /// The error the capture ends with when it gives up: the one it ends
    /// with today, before anything rebuilds.
    pub(super) fn ending(&self) -> CaptureError {
        match self {
            RebuildReason::FormatChanged { .. } => CaptureError::FormatChanged,
            RebuildReason::OutputChanged { .. } | RebuildReason::OutputLost => {
                CaptureError::DeviceChanged
            }
        }
    }

    /// Two reasons seen before one rebuild, as one: two role changes are
    /// both roles; a lost output beside changed roles keeps the roles, as
    /// [`reason_for`] does; two format changes run from the first's format
    /// to the last's; otherwise the later one says it.
    fn merged(self, later: RebuildReason) -> RebuildReason {
        use RebuildReason::{FormatChanged, OutputChanged, OutputLost};
        match (self, later) {
            (roles @ OutputChanged { .. }, OutputLost) => roles,
            (
                OutputChanged {
                    console: a,
                    communications: b,
                },
                OutputChanged {
                    console: c,
                    communications: d,
                },
            ) => OutputChanged {
                console: a || c,
                communications: b || d,
            },
            (FormatChanged { from, .. }, FormatChanged { to, .. }) => FormatChanged { from, to },
            (_, later) => later,
        }
    }
}

/// The reason a watch's changes give a Windows rebuild, if they are any. A
/// changed default is named over a lost leg: both are rebuilt by the same
/// diff, and the default says more.
pub(super) fn reason_for(changes: Changes) -> Option<RebuildReason> {
    if changes.console || changes.communications {
        Some(RebuildReason::OutputChanged {
            console: changes.console,
            communications: changes.communications,
        })
    } else if changes.lost != 0 {
        Some(RebuildReason::OutputLost)
    } else {
        None
    }
}

/// How long after the last notice a rebuild is due: a burst of notices
/// (a headset connecting sends several) gives one rebuild.
pub(super) const SETTLE: Duration = Duration::from_millis(300);

/// The longest a burst of notices may hold back the first try, counted
/// from the burst's first notice: a device sending notices without a break
/// is still rebuilt.
pub(super) const MAX_SETTLE: Duration = Duration::from_secs(2);

/// How long to wait after each failed rebuild before the next, the last
/// repeated.
pub(super) const BACKOFF: [Duration; 5] = [
    Duration::from_millis(300),
    Duration::from_millis(600),
    Duration::from_millis(1_200),
    Duration::from_millis(2_400),
    Duration::from_secs(5),
];

/// The most rebuilds tried in a row before giving up.
pub(super) const MAX_ATTEMPTS: u32 = 6;

/// How long a capture may go without a rebuild that works before giving up.
pub(super) const GIVE_UP_AFTER: Duration = Duration::from_secs(60);

/// The most rebuilds that may succeed in [`CAP_WINDOW`]: a device that
/// flaps faster than this is not followed.
pub(super) const MAX_PER_WINDOW: usize = 5;
pub(super) const CAP_WINDOW: Duration = Duration::from_secs(60);

/// When to rebuild, and when to stop trying. Time is passed in, so the
/// rules are tested without waiting.
///
/// The caller's loop, on each poll, all on the polling thread:
///
/// 1. Pass every notice taken since the last poll to [`Settle::notice`]
///    (or, on Windows, the watch's [`Changes`] to
///    [`Settle::notice_changes`]).
/// 2. Ask [`Settle::due`]. When it names a reason, rebuild, and say how it
///    went with [`Settle::rebuilt`] or [`Settle::failed`].
///    The rebuild runs to its end synchronously, on the polling thread,
///    before [`Settle::rebuilt`] or [`Settle::failed`] is called.
/// 3. Take notices again only after that: [`Settle::rebuilt`] clears every
///    notice merged so far, so a notice taken between [`Settle::due`] and
///    [`Settle::rebuilt`] would be wiped without a rebuild of its own.
///
/// An error from [`Settle::due`] or [`Settle::failed`] is the capture's
/// end, reported once.
///
/// On macOS, re-read the format and compare it with the chain's layout
/// before calling [`Settle::notice`]: starting a new tap raises a notice of
/// its own, about the format just built for.
#[derive(Debug, Default)]
pub(super) struct Settle {
    /// When the next rebuild is due, if one is waiting.
    due: Option<Instant>,
    /// What the waiting rebuild is for.
    reason: Option<RebuildReason>,
    /// Rebuilds failed in a row.
    failures: u32,
    /// When the trouble the waiting rebuild is for began: the first notice
    /// since the last rebuild that worked.
    since: Option<Instant>,
    /// When each rebuild that worked in the last [`CAP_WINDOW`] did.
    recent: VecDeque<Instant>,
    /// The Windows legs lost since the last rebuild that worked, by slot.
    lost: u32,
    rebuilds: u64,
    last: Option<RebuildReason>,
    gave_up: bool,
}

impl Settle {
    pub(super) fn new() -> Self {
        Self::default()
    }

    /// Something changed at `now`. The first try is due [`SETTLE`] after
    /// the last notice of a burst, but never later than [`MAX_SETTLE`]
    /// after its first. Once a rebuild has failed, the backoff decides: a
    /// notice neither cuts it short nor holds it back.
    pub(super) fn notice(&mut self, now: Instant, reason: RebuildReason) {
        if self.gave_up {
            return;
        }
        let since = *self.since.get_or_insert(now);
        let settled = (now + SETTLE).min(since + MAX_SETTLE);
        self.due = Some(match self.due {
            Some(backoff) if self.failures > 0 => backoff,
            _ => settled,
        });
        self.reason = Some(match self.reason {
            Some(earlier) => earlier.merged(reason),
            None => reason,
        });
    }

    /// A Windows watch's changes, taken at `now`: a notice when they are
    /// any, and the lost legs kept, ORed across takes, for
    /// [`legs_to_change`] until a rebuild works.
    pub(super) fn notice_changes(&mut self, now: Instant, changes: Changes) {
        if let Some(reason) = reason_for(changes) {
            if !self.gave_up {
                self.lost |= changes.lost;
            }
            self.notice(now, reason);
        }
    }

    /// A leg was opened in `slot` during a rebuild (and armed on the
    /// watch): its loss is no longer waiting, so a retry after another
    /// leg's failure does not reopen it.
    pub(super) fn armed(&mut self, slot: usize) {
        if slot < 32 {
            self.lost &= !(1 << slot);
        }
    }

    /// The Windows legs lost since the last rebuild that worked, one bit
    /// per slot, for [`legs_to_change`].
    pub(super) fn lost_legs(&self) -> u32 {
        self.lost
    }

    /// The reason to rebuild now, if one is due; the capture's ending
    /// error, once, when it is time to give up.
    ///
    /// Gives up once [`GIVE_UP_AFTER`] has passed since the trouble's
    /// first notice with no rebuild that worked, whether or not a try is
    /// due; and when [`MAX_PER_WINDOW`] rebuilds have already worked in the
    /// last [`CAP_WINDOW`]: a device that changes that often is not
    /// followed.
    pub(super) fn due(&mut self, now: Instant) -> Result<Option<RebuildReason>, CaptureError> {
        let (Some(due), Some(reason)) = (self.due, self.reason) else {
            return Ok(None);
        };
        if self.gave_up {
            return Ok(None);
        }
        if self
            .since
            .is_some_and(|since| now.duration_since(since) >= GIVE_UP_AFTER)
        {
            tracing::warn!(
                ?reason,
                "system audio could not be rebuilt in a minute; ending"
            );
            return Err(self.give_up(reason));
        }
        if now < due {
            return Ok(None);
        }
        while self
            .recent
            .front()
            .is_some_and(|&at| now.duration_since(at) >= CAP_WINDOW)
        {
            self.recent.pop_front();
        }
        if self.recent.len() >= MAX_PER_WINDOW {
            tracing::warn!(?reason, "system audio changed too often to follow; ending");
            return Err(self.give_up(reason));
        }
        Ok(Some(reason))
    }

    /// The rebuild started by [`Settle::due`] worked. Clears every notice
    /// merged so far, and the lost legs.
    pub(super) fn rebuilt(&mut self, now: Instant) {
        self.lost = 0;
        if let Some(reason) = self.reason.take() {
            self.last = Some(reason);
        }
        self.due = None;
        self.failures = 0;
        self.since = None;
        self.rebuilds += 1;
        self.recent.push_back(now);
    }

    /// The rebuild started by [`Settle::due`] found nothing to change: the
    /// outputs it would hear are the ones already heard, as after a notice
    /// that named a default already in use. Clears every notice merged so
    /// far, and the lost legs, as [`Settle::rebuilt`] does, without
    /// counting a rebuild.
    pub(super) fn unchanged(&mut self) {
        self.lost = 0;
        self.reason = None;
        self.due = None;
        self.failures = 0;
        self.since = None;
    }

    /// The rebuild started by [`Settle::due`] failed. Tried again after the
    /// next [`BACKOFF`] step; given up, with the capture's ending error,
    /// after [`MAX_ATTEMPTS`] in a row or once [`GIVE_UP_AFTER`] has passed
    /// since the trouble began.
    pub(super) fn failed(&mut self, now: Instant) -> Result<(), CaptureError> {
        let Some(reason) = self.reason else {
            return Ok(());
        };
        self.failures += 1;
        let since = *self.since.get_or_insert(now);
        if self.failures >= MAX_ATTEMPTS || now.duration_since(since) >= GIVE_UP_AFTER {
            tracing::warn!(
                ?reason,
                attempts = self.failures,
                "rebuilding system audio kept failing; ending"
            );
            return Err(self.give_up(reason));
        }
        let step = (self.failures as usize - 1).min(BACKOFF.len() - 1);
        self.due = Some(now + BACKOFF[step]);
        Ok(())
    }

    fn give_up(&mut self, reason: RebuildReason) -> CaptureError {
        self.gave_up = true;
        self.due = None;
        self.reason = None;
        self.lost = 0;
        reason.ending()
    }

    /// Whether a rebuild is waiting to be made or retried.
    pub(super) fn pending(&self) -> bool {
        self.due.is_some()
    }

    pub(super) fn rebuilds(&self) -> u64 {
        self.rebuilds
    }

    pub(super) fn last_rebuild(&self) -> Option<RebuildReason> {
        self.last
    }
}

/// Keeps a capture's whole output on meeting time across its rebuilds.
///
/// One count for the whole capture, at 16 kHz: every sample the output
/// gets, from the old chain, the gap or the new chain, goes through here.
/// While a rebuild runs, and when the new chain starts, the output is
/// topped up with zeros to the wall clock since the capture started. Time
/// lost anywhere (the settle and the backoff before the rebuild, a leg
/// that went quiet before its loss was noticed, an old chain that read a
/// changed device too slowly, a new device slow to deliver its first
/// frame) is therefore paid back at the next top-up, and an error in one
/// rebuild corrects itself at the next.
///
/// Between rebuilds nothing is paced here: a chain's own latency is not
/// paid over. Output that runs ahead of the wall clock (a device whose
/// clock runs fast) is never trimmed. When it is ahead at a pause, as after
/// a move up in rate (an old chain at 24 kHz reading 48 kHz until the
/// notice comes runs ahead by the notice's delay; from 16 kHz to 48 kHz,
/// by twice it), the rebuild's gap owes no zeros until the wall clock
/// catches up, so the output is ahead after the rebuild only by what ran
/// ahead past the gap, which is at least [`SETTLE`]: nothing unless the
/// notice was that late. A top-up pays at most
/// [`super::pure::MAX_GAP_SECONDS`] in one go; polled during a rebuild it
/// never comes near that.
///
/// The order, for the macOS and Windows wiring:
///
/// 1. [`Timeline::new`] with the instant the capture started playing.
/// 2. Each poll, the chain's output (on Windows, the mix) goes to
///    [`Timeline::push`], with the poll's instant.
/// 3. As soon as the old ring's audio can no longer be trusted (on macOS,
///    when a re-read shows the format moved; on Windows, when every leg is
///    down), stop reading it: flush the old chain, and hand the tail to
///    [`Timeline::pause`] with that instant. Nothing more is read from the
///    old ring.
/// 4. Each poll while paused (settling, backing off, between failed
///    tries), call [`Timeline::push`] with nothing: it tops up.
/// 5. When the new device has been started, call [`Timeline::resume`] with
///    the instant its start returned, before anything is read from it,
///    then push its chain's output each poll as in 2. The timeline stays
///    paused until the first push that brings audio: that audio is taken
///    to end at the push's instant, and the zeros before it run up to
///    where it begins, so a device slow to deliver its first frame leaves
///    no offset. Then back to 2.
///
/// A chain that resamples holds some audio back, so the first audio after
/// a resume is shorter than what the device has delivered. The chain says
/// how much it holds, and the first top-up counts it, so the zeros before
/// that audio do not run long by it; without that each rebuild ran about
/// 2 ms ahead, never trimmed.
///
/// A partial Windows rebuild, one leg reopened while another plays, never
/// touches the timeline: the mix keeps flowing, and the reopened leg joins
/// it through [`super::pure::Mixer::add_leg`]'s prefill. Only when every
/// leg is down does the timeline pause.
#[derive(Debug)]
pub(super) struct Timeline {
    start: Instant,
    pacer: Pacer,
    paused: bool,
    /// Resumed, and waiting for the new device's first audio.
    resumed: bool,
}

impl Timeline {
    pub(super) fn new(start: Instant) -> Self {
        Self {
            start,
            pacer: Pacer::new(SAMPLE_RATE),
            paused: false,
            resumed: false,
        }
    }

    /// Append `fresh`, a poll's 16 kHz output, to `out`, and count it.
    /// `held` is what the chain that gave it still holds back
    /// ([`macalla_core::audio::chain::CaptureChain::held`]), 0 with no
    /// chain. While paused, top up first: to `now`, or after a resume, once
    /// audio comes, to where that audio begins, which is `fresh` and `held`
    /// together before `now`. Says how many samples `out` got.
    pub(super) fn push(
        &mut self,
        now: Instant,
        fresh: &[f32],
        held: u64,
        out: &mut Vec<f32>,
    ) -> usize {
        let zeros = match (self.paused, self.resumed, fresh.is_empty()) {
            (false, _, _) => 0,
            (true, false, _) => self.top_up(now, out),
            (true, true, true) => 0,
            (true, true, false) => {
                let lasts = Duration::from_nanos(
                    (fresh.len() as u64 + held) * 1_000_000_000 / u64::from(SAMPLE_RATE),
                );
                let begins = now.checked_sub(lasts).unwrap_or(self.start);
                self.paused = false;
                self.resumed = false;
                self.top_up(begins, out)
            }
        };
        out.extend_from_slice(fresh);
        self.pacer.wrote(fresh.len() as u64);
        zeros + fresh.len()
    }

    /// The old chain is done with at `now`: append and count its flushed
    /// `tail`, then pause, topped up to `now`.
    pub(super) fn pause(&mut self, now: Instant, tail: &[f32], out: &mut Vec<f32>) -> usize {
        let n = self.push(now, tail, 0, out);
        self.paused = true;
        // A pause before the last resume's first frame: top up again.
        self.resumed = false;
        n + self.top_up(now, out)
    }

    /// The new device started at `now`: top up to it, and wait for its
    /// first audio (see [`Timeline::push`]). Does nothing when not paused.
    pub(super) fn resume(&mut self, now: Instant, out: &mut Vec<f32>) -> usize {
        if !self.paused {
            return 0;
        }
        self.resumed = true;
        self.top_up(now, out)
    }

    fn top_up(&mut self, now: Instant, out: &mut Vec<f32>) -> usize {
        let owed = self.pacer.rest(now.saturating_duration_since(self.start)) as usize;
        out.resize(out.len() + owed, 0.0);
        owed
    }
}

/// What to do with each Windows leg when the outputs change. Every index
/// is a leg slot: the mixer's, the watch's and the one `old` is indexed by.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct LegDiff {
    /// A leg to keep in its slot, under its plan from `now`.
    pub(super) keep: Vec<(usize, LegPlan)>,
    /// Outputs to open, each into a free slot.
    pub(super) reopen: Vec<LegPlan>,
    /// Slots whose leg is to be closed.
    pub(super) drop: Vec<usize>,
}

/// The legs to keep, reopen and drop, going from `old`, the leg in each
/// slot (`None` for a free slot), to `now`, matched by endpoint id. `lost`
/// has a bit set for each slot whose device went away or whose capture
/// failed.
///
/// - An output in both, not lost, is kept, with its roles from `now`: a leg
///   whose roles changed is relabelled, not reopened.
/// - An output in both but lost is dropped and reopened, its id unchanged.
/// - An output only in `now` is opened; one only in `old` is dropped.
pub(super) fn legs_to_change(old: &[Option<LegPlan>], now: &[LegPlan], lost: u32) -> LegDiff {
    let was_lost = |slot: usize| slot < 32 && lost & (1 << slot) != 0;
    let mut diff = LegDiff::default();
    for plan in now {
        let held = old
            .iter()
            .position(|o| o.as_ref().is_some_and(|o| o.id == plan.id));
        match held {
            Some(slot) if !was_lost(slot) => diff.keep.push((slot, plan.clone())),
            _ => diff.reopen.push(plan.clone()),
        }
    }
    for (slot, o) in old.iter().enumerate() {
        let Some(o) = o else { continue };
        if was_lost(slot) || !now.iter().any(|plan| plan.id == o.id) {
            diff.drop.push(slot);
        }
    }
    diff.keep.sort_by_key(|(slot, _)| *slot);
    diff
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::system_audio::pure::{
        chain_for, layout, tap_format, DeviceWatch, Layout, Mixer, SubFormat, WaveFormat,
    };

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    /// A 48 kHz stereo float format, as a tap or a mix format reports it.
    fn format(rate: f64, channels: u32) -> TapFormat {
        TapFormat {
            sample_rate: rate,
            channels,
            bits_per_channel: 32,
            linear_pcm: true,
            float: true,
            non_interleaved: false,
        }
    }

    fn dropped_to_24k() -> RebuildReason {
        RebuildReason::FormatChanged {
            from: format(48_000.0, 2),
            to: Some(format(24_000.0, 1)),
        }
    }

    #[test]
    fn a_burst_of_notices_rebuilds_once_300ms_after_the_last() {
        let t0 = Instant::now();
        let mut settle = Settle::new();
        settle.notice(t0, dropped_to_24k());
        settle.notice(t0 + ms(100), dropped_to_24k());
        settle.notice(t0 + ms(200), dropped_to_24k());

        assert_eq!(
            settle.due(t0 + ms(300)).unwrap(),
            None,
            "not after the first"
        );
        assert_eq!(settle.due(t0 + ms(499)).unwrap(), None);
        assert_eq!(
            settle.due(t0 + ms(500)).unwrap(),
            Some(dropped_to_24k()),
            "300 ms after the last"
        );
        settle.rebuilt(t0 + ms(520));
        assert_eq!(settle.due(t0 + ms(2_000)).unwrap(), None, "once");
        assert_eq!(settle.rebuilds(), 1);
        assert_eq!(settle.last_rebuild(), Some(dropped_to_24k()));
        assert!(!settle.pending());
    }

    #[test]
    fn a_rebuild_that_found_nothing_to_change_is_not_counted() {
        let t0 = Instant::now();
        let mut settle = Settle::new();
        settle.notice_changes(
            t0,
            Changes {
                console: true,
                lost: 0b01,
                ..Changes::default()
            },
        );
        assert!(settle.due(t0 + SETTLE).unwrap().is_some());
        settle.unchanged();
        assert_eq!(settle.rebuilds(), 0);
        assert_eq!(settle.last_rebuild(), None);
        assert_eq!(settle.lost_legs(), 0);
        assert!(!settle.pending());
        assert_eq!(settle.due(t0 + SETTLE * 10).unwrap(), None, "cleared");
    }

    #[test]
    fn a_flapping_device_backs_off_and_gives_up_with_the_typed_error() {
        let t0 = Instant::now();
        let mut settle = Settle::new();
        settle.notice(t0, RebuildReason::OutputLost);
        // Each failure waits the next step longer before trying again.
        let mut at = t0 + SETTLE;
        for (attempt, wait) in BACKOFF.iter().enumerate() {
            assert_eq!(
                settle.due(at - ms(1)).unwrap(),
                None,
                "attempt {attempt} early"
            );
            assert_eq!(settle.due(at).unwrap(), Some(RebuildReason::OutputLost));
            settle.failed(at).expect("still trying");
            at += *wait;
        }
        // The sixth attempt fails too: given up, with today's error.
        assert_eq!(settle.due(at).unwrap(), Some(RebuildReason::OutputLost));
        let ended = settle.failed(at);
        assert!(
            matches!(ended, Err(CaptureError::DeviceChanged)),
            "{ended:?}"
        );
        assert_eq!(settle.rebuilds(), 0);
        // Given up once; nothing more is due.
        settle.notice(at, RebuildReason::OutputLost);
        assert!(matches!(settle.due(at + ms(1_000)), Ok(None)));
    }

    #[test]
    fn a_format_that_will_not_settle_ends_as_a_changed_format() {
        let t0 = Instant::now();
        let mut settle = Settle::new();
        settle.notice(t0, dropped_to_24k());
        let mut ended = None;
        let mut at = t0;
        while ended.is_none() {
            at += ms(100);
            if let Some(_reason) = settle.due(at).unwrap() {
                ended = settle.failed(at).err();
            }
            assert!(at < t0 + GIVE_UP_AFTER * 2, "never gave up");
        }
        assert!(matches!(ended, Some(CaptureError::FormatChanged)));
    }

    #[test]
    fn the_minute_is_counted_from_the_first_notice_not_the_first_failure() {
        // Rebuilds that take about twenty seconds each to fail. The first
        // fails 20 s after the notice; counted from that failure, the
        // minute would not be up until 80 s.
        let t0 = Instant::now();
        let s = Duration::from_secs;
        let mut settle = Settle::new();
        settle.notice(t0, RebuildReason::OutputLost);
        assert!(settle.due(t0 + SETTLE).unwrap().is_some());
        settle.failed(t0 + s(20)).expect("20 s in");
        assert!(settle.due(t0 + s(20) + BACKOFF[0]).unwrap().is_some());
        settle.failed(t0 + s(40)).expect("40 s in");
        assert!(settle.due(t0 + s(40) + BACKOFF[1]).unwrap().is_some());
        settle.failed(t0 + s(59)).expect("59 s in");
        // Due again at 60.2 s: the minute since the notice is up, so it
        // gives up there rather than trying a fourth time.
        let ended = settle.due(t0 + s(59) + BACKOFF[2]);
        assert!(
            matches!(ended, Err(CaptureError::DeviceChanged)),
            "{ended:?}"
        );
        assert!(matches!(settle.due(t0 + s(70)), Ok(None)), "reported once");
    }

    #[test]
    fn a_steady_stream_of_notices_still_rebuilds_within_2s_and_never_sticks() {
        // A notice every 200 ms for 70 s, polled as it comes: each push of
        // the settle is bounded, so the rebuilds happen, and the cap ends
        // a device that never stops.
        let t0 = Instant::now();
        let mut settle = Settle::new();
        let mut first = None;
        let mut ended = None;
        for tick in 0..350u32 {
            let now = t0 + ms(200) * tick;
            settle.notice(now, RebuildReason::OutputLost);
            match settle.due(now) {
                Ok(Some(_)) => {
                    first.get_or_insert(now - t0);
                    settle.rebuilt(now);
                }
                Ok(None) => {}
                Err(error) => {
                    ended = Some((now - t0, error));
                    break;
                }
            }
        }
        let first = first.expect("never rebuilt");
        assert!(first <= MAX_SETTLE, "first rebuild after {first:?}");
        let (at, error) = ended.expect("never gave up");
        assert!(matches!(error, CaptureError::DeviceChanged), "{error:?}");
        assert!(at < Duration::from_secs(70), "{at:?}");
    }

    #[test]
    fn a_steady_stream_of_notices_with_failing_rebuilds_still_gives_up() {
        let t0 = Instant::now();
        let mut settle = Settle::new();
        let mut attempts = 0;
        let mut ended = None;
        for tick in 0..350u32 {
            let now = t0 + ms(200) * tick;
            settle.notice(now, RebuildReason::OutputLost);
            match settle.due(now) {
                Ok(Some(_)) => {
                    attempts += 1;
                    if let Err(error) = settle.failed(now) {
                        ended = Some(error);
                        break;
                    }
                }
                Ok(None) => {}
                Err(error) => {
                    ended = Some(error);
                    break;
                }
            }
        }
        assert!(matches!(ended, Some(CaptureError::DeviceChanged)));
        assert_eq!(attempts, MAX_ATTEMPTS, "a notice never holds a retry back");
    }

    #[test]
    fn more_than_five_rebuilds_a_minute_gives_up() {
        let t0 = Instant::now();
        let mut settle = Settle::new();
        let mut at = t0;
        for _ in 0..MAX_PER_WINDOW {
            settle.notice(at, RebuildReason::OutputLost);
            at += SETTLE;
            assert!(settle.due(at).unwrap().is_some());
            settle.rebuilt(at);
            at += ms(1_000);
        }
        assert_eq!(settle.rebuilds(), MAX_PER_WINDOW as u64);
        settle.notice(at, RebuildReason::OutputLost);
        let ended = settle.due(at + SETTLE);
        assert!(
            matches!(ended, Err(CaptureError::DeviceChanged)),
            "{ended:?}"
        );
        assert!(
            matches!(settle.due(at + SETTLE * 2), Ok(None)),
            "reported once"
        );
    }

    #[test]
    fn five_rebuilds_spread_past_a_minute_are_all_followed() {
        let t0 = Instant::now();
        let mut settle = Settle::new();
        let mut at = t0;
        for _ in 0..MAX_PER_WINDOW * 3 {
            settle.notice(at, RebuildReason::OutputLost);
            at += SETTLE;
            assert!(settle.due(at).unwrap().is_some(), "at {:?}", at - t0);
            settle.rebuilt(at);
            at += Duration::from_secs(13);
        }
        assert_eq!(settle.rebuilds(), MAX_PER_WINDOW as u64 * 3);
    }

    #[test]
    fn a_notice_during_a_backoff_does_not_shorten_it() {
        let t0 = Instant::now();
        let mut settle = Settle::new();
        settle.notice(t0, RebuildReason::OutputLost);
        assert!(settle.due(t0 + ms(300)).unwrap().is_some());
        settle.failed(t0 + ms(300)).unwrap();
        assert!(settle.due(t0 + ms(301)).unwrap().is_none());
        // Next retry 300 ms later, at 600; a second failure waits 600 more.
        assert!(settle.due(t0 + ms(600)).unwrap().is_some());
        settle.failed(t0 + ms(600)).unwrap();
        settle.notice(t0 + ms(650), RebuildReason::OutputLost);
        assert!(
            settle.due(t0 + ms(950)).unwrap().is_none(),
            "the notice's 300 ms is not sooner than the backoff"
        );
        assert!(settle.due(t0 + ms(1_200)).unwrap().is_some());
    }

    #[test]
    fn a_notice_during_a_backoff_does_not_hold_it_back() {
        let t0 = Instant::now();
        let mut settle = Settle::new();
        settle.notice(t0, RebuildReason::OutputLost);
        assert!(settle.due(t0 + ms(300)).unwrap().is_some());
        settle.failed(t0 + ms(300)).unwrap();
        // Retry due at 600; a notice at 500 would settle at 800.
        settle.notice(t0 + ms(500), RebuildReason::OutputLost);
        assert!(
            settle.due(t0 + ms(600)).unwrap().is_some(),
            "the backoff's 600, not the notice's 800"
        );
    }

    #[test]
    fn notices_before_one_rebuild_merge_their_roles() {
        let t0 = Instant::now();
        let mut settle = Settle::new();
        settle.notice(
            t0,
            RebuildReason::OutputChanged {
                console: true,
                communications: false,
            },
        );
        settle.notice(
            t0 + ms(10),
            RebuildReason::OutputChanged {
                console: false,
                communications: true,
            },
        );
        assert_eq!(
            settle.due(t0 + ms(310)).unwrap(),
            Some(RebuildReason::OutputChanged {
                console: true,
                communications: true,
            })
        );
    }

    #[test]
    fn a_lost_output_merged_into_changed_roles_keeps_the_roles() {
        let changed = RebuildReason::OutputChanged {
            console: false,
            communications: true,
        };
        assert_eq!(changed.merged(RebuildReason::OutputLost), changed);
        assert_eq!(RebuildReason::OutputLost.merged(changed), changed);
    }

    #[test]
    fn settle_carries_the_lost_legs_until_a_rebuild_works() {
        let t0 = Instant::now();
        let mut settle = Settle::new();
        settle.notice_changes(
            t0,
            Changes {
                lost: 0b01,
                ..Changes::default()
            },
        );
        settle.notice_changes(
            t0 + ms(10),
            Changes {
                communications: true,
                lost: 0b10,
                ..Changes::default()
            },
        );
        settle.notice_changes(t0 + ms(20), Changes::default());
        assert_eq!(settle.lost_legs(), 0b11, "ORed across takes");
        assert_eq!(
            settle.due(t0 + ms(400)).unwrap(),
            Some(RebuildReason::OutputChanged {
                console: false,
                communications: true,
            })
        );
        settle.failed(t0 + ms(400)).unwrap();
        assert_eq!(settle.lost_legs(), 0b11, "kept for the retry");
        assert!(settle.due(t0 + ms(700)).unwrap().is_some());
        settle.rebuilt(t0 + ms(700));
        assert_eq!(settle.lost_legs(), 0, "cleared by the rebuild");
    }

    #[test]
    fn a_watchs_changes_name_the_reason() {
        assert_eq!(reason_for(Changes::default()), None);
        assert_eq!(
            reason_for(Changes {
                communications: true,
                ..Changes::default()
            }),
            Some(RebuildReason::OutputChanged {
                console: false,
                communications: true,
            })
        );
        assert_eq!(
            reason_for(Changes {
                lost: 0b10,
                ..Changes::default()
            }),
            Some(RebuildReason::OutputLost)
        );
    }

    /// `seconds` of a 440 Hz tone at `rate`, `channels` wide.
    fn tone(rate: u32, channels: usize, seconds: f32) -> Vec<f32> {
        (0..(rate as f32 * seconds) as usize)
            .flat_map(|i| {
                let s = 0.5 * (i as f32 * 440.0 * std::f32::consts::TAU / rate as f32).sin();
                std::iter::repeat_n(s, channels)
            })
            .collect()
    }

    #[test]
    fn a_rebuild_from_48k_to_24k_keeps_output_on_wall_time() {
        let t0 = Instant::now();
        let before = layout(&format(48_000.0, 2)).unwrap();
        let after = layout(&format(24_000.0, 1)).unwrap();
        let (mut sink, mut chain) = chain_for(before, 20.0).unwrap();
        let mut timeline = Timeline::new(t0);
        let mut out = Vec::new();
        let mut fresh = Vec::new();

        // One second on the old device.
        sink.write(&tone(48_000, 2, 1.0));
        chain.poll_into(&mut fresh).unwrap();
        timeline.push(t0 + ms(1_000), &fresh, chain.held(), &mut out);

        // The rebuild: the old tail out at 48 kHz, then half a second of
        // polls every 20 ms while the new device comes up.
        fresh.clear();
        chain.finish_into(&mut fresh).unwrap();
        timeline.pause(t0 + ms(1_000), &fresh, &mut out);
        let paused_at = out.len();
        for poll in 1..25 {
            timeline.push(t0 + ms(1_000 + poll * 20), &[], 0, &mut out);
        }
        let (mut sink, mut chain) = chain_for(after, 20.0).unwrap();
        timeline.resume(t0 + ms(1_500), &mut out);
        assert_eq!(out.len(), 24_000, "on the wall clock at the resume");
        assert!(out[paused_at..].iter().all(|&s| s == 0.0));

        // One second on the new one.
        sink.write(&tone(24_000, 1, 1.0));
        fresh.clear();
        chain.poll_into(&mut fresh).unwrap();
        chain.finish_into(&mut fresh).unwrap();
        timeline.push(t0 + ms(2_500), &fresh, chain.held(), &mut out);

        assert_eq!(out.len(), 40_000, "2.5 s at 16 kHz");
    }

    #[test]
    fn a_rebuild_longer_than_the_gap_cap_is_filled_whole() {
        // Fifteen seconds of polls every 100 ms: each owes a little, so the
        // ten-second cap on any one gap never fires.
        let t0 = Instant::now();
        let mut timeline = Timeline::new(t0);
        let mut out = Vec::new();
        timeline.pause(t0, &[], &mut out);
        for poll in 1..150u32 {
            timeline.push(t0 + ms(100) * poll, &[], 0, &mut out);
        }
        timeline.resume(t0 + Duration::from_secs(15), &mut out);
        assert_eq!(out.len(), 15 * SAMPLE_RATE as usize);
        assert!(out.iter().all(|&s| s == 0.0));
    }

    #[test]
    fn a_pause_tops_up_to_the_wall_clock_at_once() {
        // An old chain that read its device at half speed for a second:
        // the pause itself pays the other half, without waiting for a poll.
        let t0 = Instant::now();
        let mut timeline = Timeline::new(t0);
        let mut out = Vec::new();
        timeline.push(t0 + ms(1_000), &[0.5; 8_000], 0, &mut out);
        timeline.pause(t0 + ms(1_000), &[], &mut out);
        assert_eq!(out.len(), 16_000);
        assert!(out[8_000..].iter().all(|&s| s == 0.0));
    }

    #[test]
    fn a_200ms_delay_to_the_first_frame_keeps_wall_time() {
        // The new device starts at 1.5 s but its first frame arrives at
        // 1.7 s, read at 1.72 s. Audio at 16 kHz, so nothing is held back.
        let t0 = Instant::now();
        let mut timeline = Timeline::new(t0);
        let mut out = Vec::new();
        timeline.push(t0 + ms(1_000), &[0.5; 16_000], 0, &mut out);
        timeline.pause(t0 + ms(1_000), &[], &mut out);
        timeline.resume(t0 + ms(1_500), &mut out);
        for poll in 1..=10u64 {
            timeline.push(t0 + ms(1_500 + poll * 20), &[], 0, &mut out);
        }
        // 20 ms polls from 1.72 s to 2.7 s, each 320 samples.
        for poll in 0..50u64 {
            timeline.push(t0 + ms(1_720 + poll * 20), &[0.25; 320], 0, &mut out);
        }
        assert_eq!(out.len(), 43_200, "2.7 s at 16 kHz");
        assert!(
            out[16_000..27_200].iter().all(|&s| s == 0.0),
            "zeros up to the first frame"
        );
        assert!(out[27_200..].iter().all(|&s| s == 0.25));
    }

    #[test]
    fn a_pause_before_the_new_devices_first_frame_keeps_topping_up() {
        // A second change after a resume, before any audio came from the
        // new device: the old wait for a first frame must not stop the
        // zeros, or the output ends short of the wall clock.
        let t0 = Instant::now();
        let mut timeline = Timeline::new(t0);
        let mut out = Vec::new();
        timeline.push(t0 + ms(1_000), &[0.5; 16_000], 0, &mut out);
        timeline.pause(t0 + ms(1_000), &[], &mut out);
        timeline.resume(t0 + ms(1_500), &mut out);
        timeline.pause(t0 + ms(1_600), &[], &mut out);
        assert_eq!(out.len(), 25_600, "1.6 s at the second pause");
        timeline.push(t0 + ms(2_000), &[], 0, &mut out);
        assert_eq!(out.len(), 32_000, "2 s, still topped up while paused");
    }

    #[test]
    fn a_resume_without_a_pause_adds_nothing() {
        // A partial Windows rebuild never pauses; a stray resume must not
        // write zeros into live audio.
        let t0 = Instant::now();
        let mut timeline = Timeline::new(t0);
        let mut out = Vec::new();
        timeline.push(t0 + ms(1_000), &[0.5; 8_000], 0, &mut out);
        assert_eq!(timeline.resume(t0 + ms(1_000), &mut out), 0);
        assert_eq!(out.len(), 8_000);
    }

    #[test]
    fn nothing_is_paced_while_no_rebuild_runs() {
        // A chain's own latency is not paced over: audio passes as it
        // comes, however far behind the wall clock it is.
        let t0 = Instant::now();
        let mut timeline = Timeline::new(t0);
        let mut out = Vec::new();
        timeline.push(t0 + Duration::from_secs(5), &[0.5; 160], 0, &mut out);
        assert_eq!(out, [0.5; 160]);
    }

    fn mono(rate: u32) -> Layout {
        Layout {
            rate,
            channels: 1,
            interleaved: true,
        }
    }

    #[test]
    fn many_rebuilds_with_settle_and_backoff_keep_output_on_wall_time() {
        // Twelve rebuilds, 13 s apart, polled every 20 ms. Alternately:
        // the device drops its rate and the old chain reads it too slowly
        // for 100 ms before the notice (time compressed), or the device
        // stops delivering for 200 ms before its loss is noticed. Every
        // third rebuild fails twice first and backs off. Each new device
        // delivers its first frame 60 ms after its start returns.
        let t0 = Instant::now();
        let tick = ms(20);
        let rates = [24_000u32, 48_000, 16_000, 44_100];
        let mut built = 48_000u32;
        let mut actual = built;
        let (mut sink, mut chain) = chain_for(mono(built), 20.0).unwrap();
        let mut live = true;
        let mut stalled = false;
        let mut timeline = Timeline::new(t0);
        let mut settle = Settle::new();
        let mut out = Vec::new();
        let mut fresh = Vec::new();
        let mut next = 0usize;
        let mut fail = 0;
        let mut first_frame_after = 0u32;
        let ticks = 12 * 650;
        for n in 1..=ticks {
            let now = t0 + tick * n;
            let phase = n % 650;
            if live && phase == 10 {
                let to = rates[next % rates.len()];
                if to < built {
                    actual = to;
                } else {
                    stalled = true;
                }
            }
            if live {
                if !stalled && n > first_frame_after {
                    let frames = actual as usize / 50;
                    sink.write(&tone(actual, 1, 0.02)[..frames]);
                }
                fresh.clear();
                chain.poll_into(&mut fresh).unwrap();
                timeline.push(now, &fresh, chain.held(), &mut out);
            } else {
                timeline.push(now, &[], 0, &mut out);
            }
            if live && phase == 20 {
                let reason = if stalled {
                    RebuildReason::OutputLost
                } else {
                    dropped_to_24k()
                };
                settle.notice(now, reason);
                // Stop reading the old ring: its audio is no longer
                // what the chain was built for.
                fresh.clear();
                chain.finish_into(&mut fresh).unwrap();
                timeline.pause(now, &fresh, &mut out);
                live = false;
                if next % 3 == 2 {
                    fail = 2;
                }
            }
            if !live && settle.due(now).unwrap().is_some() {
                if fail > 0 {
                    fail -= 1;
                    settle.failed(now).unwrap();
                } else {
                    built = rates[next % rates.len()];
                    actual = built;
                    next += 1;
                    (sink, chain) = chain_for(mono(built), 20.0).unwrap();
                    timeline.resume(now, &mut out);
                    first_frame_after = n + 3;
                    settle.rebuilt(now);
                    live = true;
                    stalled = false;
                }
            }
        }
        assert_eq!(settle.rebuilds(), 12);
        fresh.clear();
        chain.finish_into(&mut fresh).unwrap();
        timeline.push(t0 + tick * ticks, &fresh, chain.held(), &mut out);
        let expected = (ticks as usize) * SAMPLE_RATE as usize / 50;
        // Exactly on the wall clock: each first top-up counts what the new
        // chain holds back, so none of them runs long. Without that count
        // this ran 400 samples, 25 ms, ahead.
        assert_eq!(out.len(), expected, "samples against the wall clock");
    }

    #[test]
    fn a_mono_16k_hfp_leg_reads_and_needs_no_resample() {
        // A Bluetooth headset in a call: the communications leg drops to
        // 16 kHz mono, which the chain passes through as it is.
        let hfp = WaveFormat {
            tag: crate::system_audio::pure::WAVE_FORMAT_EXTENSIBLE,
            channels: 1,
            rate: 16_000,
            bits: 32,
            sub_format: Some(SubFormat::Float),
        };
        let now = layout(&tap_format(&hfp)).unwrap();
        assert_eq!(now, mono(SAMPLE_RATE));

        let (mut sink, mut chain) = chain_for(now, 20.0).unwrap();
        let speech = [0.25f32, -0.5, 1.28, 0.0, -1.0];
        sink.write(&speech);
        let mut out = Vec::new();
        chain.poll_into(&mut out).unwrap();
        assert_eq!(out, speech, "straight through, not resampled");
    }

    fn leg(id: &str, communications: bool, console: bool) -> LegPlan {
        LegPlan {
            id: id.into(),
            communications,
            console,
        }
    }

    #[test]
    fn one_leg_becoming_two_keeps_the_console_leg_and_opens_communications() {
        let old = [Some(leg("speakers", true, true))];
        // A headset becomes the communications device.
        let now = [leg("headset", true, false), leg("speakers", false, true)];
        let diff = legs_to_change(&old, &now, 0);
        assert_eq!(
            diff,
            LegDiff {
                keep: vec![(0, leg("speakers", false, true))],
                reopen: vec![leg("headset", true, false)],
                drop: vec![],
            }
        );
    }

    #[test]
    fn a_leg_whose_roles_changed_is_relabelled_not_reopened() {
        let old = [
            Some(leg("headset", true, false)),
            Some(leg("speakers", false, true)),
        ];
        // The headset becomes the default for both roles.
        let now = [leg("headset", true, true)];
        let diff = legs_to_change(&old, &now, 0);
        assert_eq!(
            diff,
            LegDiff {
                keep: vec![(0, leg("headset", true, true))],
                reopen: vec![],
                drop: vec![1],
            }
        );
    }

    #[test]
    fn a_lost_leg_is_reopened_even_with_its_id_unchanged() {
        let now = [leg("headset", true, false), leg("speakers", false, true)];
        let old = now.clone().map(Some);
        let diff = legs_to_change(&old, &now, 0b01);
        assert_eq!(
            diff,
            LegDiff {
                keep: vec![(1, leg("speakers", false, true))],
                reopen: vec![leg("headset", true, false)],
                drop: vec![0],
            }
        );
        assert_eq!(
            legs_to_change(&old, &now, 0),
            LegDiff {
                keep: vec![(0, now[0].clone()), (1, now[1].clone())],
                reopen: vec![],
                drop: vec![],
            },
            "nothing lost, nothing changed: everything kept"
        );
    }

    #[test]
    fn a_lost_survivor_after_the_first_leg_was_removed_reopens_the_right_leg() {
        // Mixer slot, watch slot and diff index are one number.
        let watch = DeviceWatch::default();
        let mut mixer = Mixer::new(2);
        let mut slots = vec![
            Some(leg("headset", true, false)),
            Some(leg("speakers", false, true)),
        ];
        let _headset = watch.arm(0);
        let speakers = watch.arm(1);
        mixer.leg(0).extend([0.25; 2]);
        mixer.leg(1).extend([0.5; 3]);

        // The headset stops being the communications default.
        let both = leg("speakers", true, true);
        let diff = legs_to_change(&slots, std::slice::from_ref(&both), 0);
        assert_eq!(
            diff,
            LegDiff {
                keep: vec![(1, both.clone())],
                reopen: vec![],
                drop: vec![0],
            }
        );
        mixer.remove_leg(0);
        slots[0] = None;
        slots[1] = Some(both.clone());

        // Then the speakers' device goes away.
        watch.lost_leg(speakers);
        let lost = watch.take().lost;
        let diff = legs_to_change(&slots, std::slice::from_ref(&both), lost);
        assert_eq!(
            diff,
            LegDiff {
                keep: vec![],
                reopen: vec![both.clone()],
                drop: vec![1],
            }
        );
        mixer.leg(1).extend([0.5; 1]);
        let mut out = Vec::new();
        mixer.remove_leg(1);
        let slot = mixer.add_leg();
        let _token = watch.arm(slot);
        assert_eq!(mixer.mix_into(&mut out), 4);
        assert_eq!(out, [0.75, 0.75, 0.5, 0.5], "nothing of either leg lost");
    }

    #[test]
    fn a_retry_reopens_only_the_leg_that_failed() {
        // Both legs lost; the retry reopens the headset in slot 0 and
        // fails on the speakers, which leaves slot 1 free.
        let t0 = Instant::now();
        let mut settle = Settle::new();
        settle.notice_changes(
            t0,
            Changes {
                lost: 0b11,
                ..Changes::default()
            },
        );
        assert!(settle.due(t0 + SETTLE).unwrap().is_some());
        settle.armed(0);
        settle.failed(t0 + SETTLE).unwrap();
        assert_eq!(settle.lost_legs(), 0b10);

        let now = [leg("headset", true, false), leg("speakers", false, true)];
        let slots = [Some(now[0].clone()), None];
        let diff = legs_to_change(&slots, &now, settle.lost_legs());
        assert_eq!(
            diff,
            LegDiff {
                keep: vec![(0, now[0].clone())],
                reopen: vec![now[1].clone()],
                drop: vec![],
            },
            "the headset just reopened is kept"
        );
    }

    #[test]
    fn the_reason_ends_the_capture_with_todays_error() {
        assert!(matches!(
            dropped_to_24k().ending(),
            CaptureError::FormatChanged
        ));
        assert!(matches!(
            RebuildReason::OutputLost.ending(),
            CaptureError::DeviceChanged
        ));
        assert!(matches!(
            RebuildReason::OutputChanged {
                console: true,
                communications: false
            }
            .ending(),
            CaptureError::DeviceChanged
        ));
    }
}
