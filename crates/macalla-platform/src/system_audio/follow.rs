// SPDX-License-Identifier: MIT
//! The macOS capture's poll loop, apart from Core Audio, so it is tested on
//! every OS with a fake device and a fake clock: drain the chain, take a
//! notice, and when the format moved, rebuild the capture in place by the
//! rules in `rebuild.rs` instead of ending it.
//!
//! `mac.rs` owns the tap and does what this asks ([`Rebuild`]); this owns
//! the reader, the [`Settle`] and the [`Timeline`], and decides when.
#![cfg_attr(not(target_os = "macos"), allow(dead_code))]

use super::pure::{Change, Layout, ReadFormat, Reader};
use super::rebuild::{RebuildReason, Settle, Timeline};
use super::{CaptureError, OpenError, TapFormat};
use macalla_core::audio::chain::CaptureChain;
use std::time::Instant;

/// A capture built and started: the chain on its ring, what it was built
/// for, and how to read the format again.
pub(super) struct Built {
    pub(super) chain: CaptureChain,
    pub(super) layout: Layout,
    pub(super) format: TapFormat,
    /// The rate the device said it ran at when this was built: the
    /// baseline a re-read's nominal rate is compared with.
    pub(super) nominal_rate: f64,
    pub(super) read_format: ReadFormat,
}

/// What the device does for a rebuild. Each runs to its end on the polling
/// thread. The capture a rebuild returns is not started: [`Follow`] starts
/// it only once the capture has been played, so a rebuild before that never
/// brings the permission prompt up early.
pub(super) trait Rebuild {
    /// Keep the tap; stop and destroy its IO proc, then build a new ring,
    /// chain and IO proc with a fresh clock for the format it delivers now.
    /// No new permission is asked for.
    fn rearm(&mut self) -> Result<Built, OpenError>;
    /// Tear the tap down and build it again, with its aggregate device,
    /// ring, chain and IO proc.
    fn recreate(&mut self) -> Result<Built, OpenError>;
    /// Stop delivering into the old ring, which is no longer read.
    fn halt(&mut self);
    /// Start the device. The first start asks for permission.
    fn start(&mut self) -> Result<(), OpenError>;
}

/// The wall clock, injected so a test can move it.
pub(super) type Now = Box<dyn FnMut() -> Instant + Send>;

/// The poll loop. See [`Settle`] for the order each poll keeps, and
/// [`Timeline`] for how the output stays on meeting time.
pub(super) struct Follow<D> {
    device: D,
    reader: Reader,
    now: Now,
    settle: Settle,
    /// From the instant the capture started playing.
    timeline: Option<Timeline>,
    /// The reader's chain is being read. False from the moment a re-read
    /// shows the format moved until a rebuild works.
    live: bool,
    /// What the waiting rebuild is to do: [`Change::Rearm`] or
    /// [`Change::Recreate`].
    plan: Change,
    /// Given up, or finished: nothing more is read.
    ended: bool,
    /// What earlier chains lost, so the counts run across rebuilds.
    overruns_before: u64,
    gaps_before: u64,
    fresh: Vec<f32>,
}

impl<D: Rebuild> Follow<D> {
    pub(super) fn new(device: D, reader: Reader, now: Now) -> Self {
        Self {
            device,
            reader,
            now,
            settle: Settle::new(),
            timeline: None,
            live: true,
            plan: Change::Same,
            ended: false,
            overruns_before: 0,
            gaps_before: 0,
            fresh: Vec::new(),
        }
    }

    pub(super) fn device(&self) -> &D {
        &self.device
    }

    /// Start the device, and count meeting time from when it returns.
    pub(super) fn play(&mut self) -> Result<(), OpenError> {
        self.device.start()?;
        self.started();
        Ok(())
    }

    /// The capture started playing: meeting time counts from here. A
    /// second call changes nothing.
    pub(super) fn started(&mut self) {
        if self.timeline.is_none() {
            self.timeline = Some(Timeline::new((self.now)()));
        }
    }

    /// Drain what the capture has produced, as 16 kHz mono, rebuilding it
    /// when its format moved. Fails once, with the error the capture ends
    /// with today, when the rebuild is given up; what came before is in
    /// `out`. Says how many samples `out` got.
    pub(super) fn poll_into(&mut self, out: &mut Vec<f32>) -> Result<usize, CaptureError> {
        if self.ended {
            return Ok(0);
        }
        let before = out.len();
        let now = (self.now)();
        self.fresh.clear();
        if self.live {
            self.reader.poll_into(&mut self.fresh)?;
            // Compared with the layout just built for, so the notice a new
            // tap raises about its own format is no change.
            let change = self.reader.changed();
            let held = self.reader.chain.held();
            self.emit(now, held, out);
            if change != Change::Same {
                self.lose(now, change, out)?;
            }
        } else {
            // Waiting to rebuild: a notice now is part of the same burst.
            let change = self.reader.changed();
            if change != Change::Same {
                self.settle.notice(now, self.reason(change));
                self.plan = self.plan.merged(change);
            }
            self.emit(now, 0, out);
        }
        if !self.live {
            self.follow(now, out)?;
        }
        Ok(out.len() - before)
    }

    /// The format moved at `now`: stop reading the old ring, flush the old
    /// chain's tail into the output, pause the timeline, and ask for a
    /// rebuild.
    fn lose(
        &mut self,
        now: Instant,
        change: Change,
        out: &mut Vec<f32>,
    ) -> Result<(), CaptureError> {
        self.device.halt();
        self.live = false;
        self.plan = change;
        self.settle.notice(now, self.reason(change));
        self.overruns_before += self.reader.chain.overruns();
        self.gaps_before += self.reader.chain.gaps();
        self.fresh.clear();
        let flushed = self.reader.finish_into(&mut self.fresh);
        match self.timeline.as_mut() {
            Some(timeline) => {
                timeline.pause(now, &self.fresh, out);
            }
            None => out.extend_from_slice(&self.fresh),
        }
        flushed.map(|_| ())
    }

    /// Rebuild when [`Settle`] says one is due, and say how it went. The
    /// whole rebuild runs here, before the next notice is taken.
    fn follow(&mut self, now: Instant, out: &mut Vec<f32>) -> Result<(), CaptureError> {
        let reason = match self.settle.due(now) {
            Ok(Some(reason)) => reason,
            Ok(None) => return Ok(()),
            Err(end) => {
                self.ended = true;
                return Err(end);
            }
        };
        let built = match self.plan {
            Change::Recreate { .. } => self.device.recreate(),
            _ => self.device.rearm(),
        };
        // Started only if it was playing.
        let built = match (built, self.timeline.is_some()) {
            (Ok(built), true) => self.device.start().map(|()| built),
            (built, _) => built,
        };
        match built {
            Ok(built) => {
                let started = (self.now)();
                if let Some(timeline) = self.timeline.as_mut() {
                    timeline.resume(started, out);
                }
                tracing::info!(
                    ?reason,
                    rate = built.layout.rate,
                    channels = built.layout.channels,
                    "system audio rebuilt in place"
                );
                self.reader = Reader {
                    chain: built.chain,
                    built: built.layout,
                    format: built.format,
                    nominal_rate: built.nominal_rate,
                    recheck: std::sync::Arc::clone(&self.reader.recheck),
                    read_format: built.read_format,
                };
                self.settle.rebuilt(started);
                self.live = true;
                self.plan = Change::Same;
                Ok(())
            }
            Err(error) => {
                tracing::warn!(%error, ?reason, "rebuilding system audio failed");
                // Whatever the failed try left of the tap, the next one
                // builds it whole.
                self.plan = self.plan.merged(Change::Recreate { format: None });
                if let Err(end) = self.settle.failed((self.now)()) {
                    self.ended = true;
                    return Err(end);
                }
                Ok(())
            }
        }
    }

    /// The reason a change gives the rebuild it asks for.
    fn reason(&self, change: Change) -> RebuildReason {
        RebuildReason::FormatChanged {
            from: self.reader.format,
            to: match change {
                Change::Rearm { format, .. } => Some(format),
                Change::Recreate { format } => format,
                Change::Same => Some(self.reader.format),
            },
        }
    }

    /// Stop the capture and flush the tail; while a rebuild waits, top up
    /// to now instead.
    pub(super) fn finish_into(&mut self, out: &mut Vec<f32>) -> Result<usize, CaptureError> {
        if self.ended {
            return Ok(0);
        }
        self.ended = true;
        let before = out.len();
        let now = (self.now)();
        self.fresh.clear();
        if self.live {
            self.device.halt();
            self.reader.finish_into(&mut self.fresh)?;
        }
        let held = self.reader.chain.held();
        self.emit(now, held, out);
        Ok(out.len() - before)
    }

    /// `self.fresh` through the timeline into `out`.
    fn emit(&mut self, now: Instant, held: u64, out: &mut Vec<f32>) {
        match self.timeline.as_mut() {
            Some(timeline) => {
                timeline.push(now, &self.fresh, held, out);
            }
            None => out.extend_from_slice(&self.fresh),
        }
    }

    /// The rate the capture delivers at now.
    pub(super) fn input_rate(&self) -> u32 {
        self.reader.built.rate
    }

    pub(super) fn channels(&self) -> u16 {
        self.reader.built.channels
    }

    /// Across every chain. The old reader's chain, once lost, is already
    /// in the counts from before, so it is not counted again while a
    /// rebuild waits or after giving up.
    pub(super) fn overruns(&self) -> u64 {
        self.overruns_before
            + if self.live {
                self.reader.chain.overruns()
            } else {
                0
            }
    }

    pub(super) fn gaps(&self) -> u64 {
        self.gaps_before
            + if self.live {
                self.reader.chain.gaps()
            } else {
                0
            }
    }

    pub(super) fn rebuilds(&self) -> u64 {
        self.settle.rebuilds()
    }

    pub(super) fn last_rebuild(&self) -> Option<RebuildReason> {
        self.settle.last_rebuild()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::system_audio::pure::{chain_for, layout, Reread};
    use crate::system_audio::rebuild::{BACKOFF, MAX_ATTEMPTS, SETTLE};
    use crate::system_audio::Step;
    use macalla_core::audio::ring::CaptureSink;
    use macalla_core::audio::SAMPLE_RATE;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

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

    fn stereo_48k() -> TapFormat {
        format(48_000.0, 2)
    }

    /// An AirPods microphone opening: playback drops to 24 kHz mono.
    fn mono_24k() -> TapFormat {
        format(24_000.0, 1)
    }

    /// What the fake device is doing, shared with the test.
    struct State {
        /// The format the device delivers now.
        format: TapFormat,
        /// The rate the device says it runs at; the stream's when `None`.
        nominal: Option<f64>,
        /// A re-read fails.
        unreadable: bool,
        /// Where the IO block writes; `None` once halted.
        sink: Option<CaptureSink>,
        rearms: u32,
        recreates: u32,
        /// Times the device was started.
        starts: u32,
        /// Rebuilds still to fail.
        fail: u32,
        /// How long each rebuild takes on the fake clock.
        takes: Duration,
        clock: Instant,
    }

    #[derive(Clone)]
    struct Fake {
        state: Arc<Mutex<State>>,
        recheck: Arc<AtomicBool>,
    }

    impl Fake {
        fn read_format(&self) -> ReadFormat {
            let state = Arc::clone(&self.state);
            Box::new(move || {
                let state = state.lock().unwrap();
                if state.unreadable {
                    return Err(OpenError::CoreAudio {
                        step: Step::ReadStreamFormat,
                        status: -1,
                    });
                }
                Ok(Reread {
                    stream: state.format,
                    nominal_rate: state.nominal.unwrap_or(state.format.sample_rate),
                })
            })
        }

        fn build(&mut self, recreate: bool) -> Result<Built, OpenError> {
            let mut state = self.state.lock().unwrap();
            let takes = state.takes;
            state.clock += takes;
            if recreate {
                state.recreates += 1;
            } else {
                state.rearms += 1;
            }
            if state.fail > 0 {
                state.fail -= 1;
                return Err(OpenError::CoreAudio {
                    step: Step::Start,
                    status: -1,
                });
            }
            if recreate {
                // A new tap reads again; the device's own rate is the
                // device's, and a new tap does not change it.
                state.unreadable = false;
            }
            let format = state.format;
            let nominal_rate = state.nominal.unwrap_or(format.sample_rate);
            let layout = layout(&format)?;
            let (sink, chain) = chain_for(layout, 20.0)?;
            state.sink = Some(sink);
            drop(state);
            // Starting a tap raises a notice about its own format.
            self.recheck.store(true, Ordering::Release);
            Ok(Built {
                chain,
                layout,
                format,
                nominal_rate,
                read_format: self.read_format(),
            })
        }
    }

    impl Rebuild for Fake {
        fn rearm(&mut self) -> Result<Built, OpenError> {
            self.build(false)
        }
        fn recreate(&mut self) -> Result<Built, OpenError> {
            self.build(true)
        }
        fn halt(&mut self) {
            self.state.lock().unwrap().sink = None;
        }
        fn start(&mut self) -> Result<(), OpenError> {
            self.state.lock().unwrap().starts += 1;
            Ok(())
        }
    }

    /// A capture of 48 kHz stereo, started at the returned instant.
    fn capture() -> (Follow<Fake>, Fake, Instant) {
        let (mut follow, fake, t0) = capture_of(stereo_48k());
        follow.started();
        (follow, fake, t0)
    }

    /// A capture of `format`, opened and not started.
    fn capture_of(format: TapFormat) -> (Follow<Fake>, Fake, Instant) {
        let t0 = Instant::now();
        let recheck = Arc::new(AtomicBool::new(false));
        let fake = Fake {
            state: Arc::new(Mutex::new(State {
                format,
                nominal: None,
                unreadable: false,
                sink: None,
                rearms: 0,
                recreates: 0,
                starts: 0,
                fail: 0,
                takes: Duration::ZERO,
                clock: t0,
            })),
            recheck: Arc::clone(&recheck),
        };
        let built = layout(&format).unwrap();
        let (sink, chain) = chain_for(built, 20.0).unwrap();
        fake.state.lock().unwrap().sink = Some(sink);
        let reader = Reader {
            chain,
            built,
            format,
            nominal_rate: format.sample_rate,
            recheck,
            read_format: fake.read_format(),
        };
        let state = Arc::clone(&fake.state);
        let now: Now = Box::new(move || state.lock().unwrap().clock);
        (Follow::new(fake.clone(), reader, now), fake, t0)
    }

    /// 20 ms of a tone, as the device delivers it at `rate`, `channels`
    /// wide, starting at frame `at`.
    fn tick_of(rate: u32, channels: usize, at: u64) -> Vec<f32> {
        let frames = rate as u64 / 50;
        (at..at + frames)
            .flat_map(|i| {
                let s = 0.5 * (i as f32 * 440.0 * std::f32::consts::TAU / rate as f32).sin();
                std::iter::repeat_n(s, channels)
            })
            .collect()
    }

    /// Move the clock 20 ms, deliver 20 ms of what the device plays, then
    /// poll. While `slow`, the old chain is fed the new rate's frame count
    /// in the old layout: a device that changed before its notice.
    fn tick(
        follow: &mut Follow<Fake>,
        fake: &Fake,
        slow: Option<(u32, usize)>,
        out: &mut Vec<f32>,
    ) -> Result<usize, CaptureError> {
        {
            let mut state = fake.state.lock().unwrap();
            state.clock += ms(20);
            let format = state.format;
            if let Some(sink) = state.sink.as_mut() {
                let (rate, channels) = match slow {
                    Some(old) => old,
                    None => (format.sample_rate as u32, format.channels as usize),
                };
                sink.write(&tick_of(rate, channels, 0));
            }
        }
        follow.poll_into(out)
    }

    fn samples_for(elapsed: Duration) -> usize {
        (elapsed.as_millis() as usize) * SAMPLE_RATE as usize / 1_000
    }

    /// One second at 48 kHz, then the device drops to 24 kHz mono: 100 ms
    /// read too slowly by the old chain, then the notice.
    fn drop_to_24k(follow: &mut Follow<Fake>, fake: &Fake, out: &mut Vec<f32>) {
        for _ in 0..50 {
            tick(follow, fake, None, out).unwrap();
        }
        fake.state.lock().unwrap().format = mono_24k();
        for _ in 0..4 {
            tick(follow, fake, Some((24_000, 2)), out).unwrap();
        }
        fake.recheck.store(true, Ordering::Release);
        tick(follow, fake, Some((24_000, 2)), out).expect("a change is not the end");
    }

    #[test]
    fn a_drop_from_48k_to_24k_rebuilds_once_and_stays_on_wall_time() {
        let (mut follow, fake, t0) = capture();
        let mut out = Vec::new();
        drop_to_24k(&mut follow, &fake, &mut out);
        // Two more seconds, polled every 20 ms.
        for _ in 0..100 {
            tick(&mut follow, &fake, None, &mut out).unwrap();
        }
        follow.finish_into(&mut out).unwrap();

        let state = fake.state.lock().unwrap();
        assert_eq!((state.rearms, state.recreates), (1, 0), "one rearm");
        assert_eq!(follow.rebuilds(), 1);
        assert_eq!(
            follow.last_rebuild(),
            Some(RebuildReason::FormatChanged {
                from: stereo_48k(),
                to: Some(mono_24k()),
            })
        );
        assert_eq!(follow.input_rate(), 24_000);
        assert_eq!(follow.channels(), 1);
        assert_eq!(
            out.len(),
            samples_for(state.clock - t0),
            "exactly on the wall clock"
        );
    }

    #[test]
    fn the_new_taps_own_notice_does_not_rebuild_again() {
        let (mut follow, fake, _t0) = capture();
        let mut out = Vec::new();
        drop_to_24k(&mut follow, &fake, &mut out);
        // Through the settle and the rebuild, and its tap's own notice.
        while follow.rebuilds() == 0 {
            tick(&mut follow, &fake, None, &mut out).unwrap();
        }
        assert!(fake.recheck.load(Ordering::Acquire), "the new tap noticed");
        for _ in 0..150 {
            tick(&mut follow, &fake, None, &mut out).unwrap();
        }
        let state = fake.state.lock().unwrap();
        assert_eq!(state.rearms, 1, "no second rebuild");
        assert_eq!(follow.rebuilds(), 1);
    }

    #[test]
    fn a_rate_the_device_disagrees_with_rebuilds_the_tap() {
        let (mut follow, fake, t0) = capture();
        let mut out = Vec::new();
        for _ in 0..50 {
            tick(&mut follow, &fake, None, &mut out).unwrap();
        }
        // The stream still says 48 kHz; the device runs at 16 kHz, and
        // goes on doing so whatever tap is built on it.
        fake.state.lock().unwrap().nominal = Some(16_000.0);
        fake.recheck.store(true, Ordering::Release);
        for _ in 0..250 {
            tick(&mut follow, &fake, None, &mut out).expect("followed, not ended");
        }
        follow.finish_into(&mut out).unwrap();
        let state = fake.state.lock().unwrap();
        assert_eq!(
            (state.rearms, state.recreates),
            (0, 1),
            "one rebuild: the new tap's disagreement is its baseline"
        );
        assert_eq!(out.len(), samples_for(state.clock - t0));
    }

    #[test]
    fn a_re_read_that_fails_rebuilds_the_tap() {
        let (mut follow, fake, t0) = capture();
        let mut out = Vec::new();
        for _ in 0..50 {
            tick(&mut follow, &fake, None, &mut out).unwrap();
        }
        fake.state.lock().unwrap().unreadable = true;
        fake.recheck.store(true, Ordering::Release);
        for _ in 0..100 {
            tick(&mut follow, &fake, None, &mut out).unwrap();
        }
        follow.finish_into(&mut out).unwrap();
        let state = fake.state.lock().unwrap();
        assert_eq!((state.rearms, state.recreates), (0, 1));
        assert_eq!(
            follow.last_rebuild(),
            Some(RebuildReason::FormatChanged {
                from: stereo_48k(),
                to: None,
            })
        );
        assert_eq!(out.len(), samples_for(state.clock - t0));
    }

    #[test]
    fn a_failed_rearm_is_tried_again_as_a_new_tap() {
        let (mut follow, fake, _t0) = capture();
        let mut out = Vec::new();
        fake.state.lock().unwrap().fail = 1;
        drop_to_24k(&mut follow, &fake, &mut out);
        for _ in 0..100 {
            tick(&mut follow, &fake, None, &mut out).unwrap();
        }
        let state = fake.state.lock().unwrap();
        assert_eq!((state.rearms, state.recreates), (1, 1));
        assert_eq!(follow.rebuilds(), 1);
    }

    #[test]
    fn a_tap_that_cannot_be_rebuilt_ends_as_a_changed_format_after_six_tries() {
        let (mut follow, fake, _t0) = capture();
        let mut out = Vec::new();
        fake.state.lock().unwrap().fail = u32::MAX;
        fake.state.lock().unwrap().unreadable = true;
        for _ in 0..50 {
            tick(&mut follow, &fake, None, &mut out).unwrap();
        }
        fake.recheck.store(true, Ordering::Release);
        let mut ended = None;
        // The backoff adds up to under 20 s.
        for _ in 0..1_000 {
            if let Err(error) = tick(&mut follow, &fake, None, &mut out) {
                ended = Some(error);
                break;
            }
        }
        assert!(
            matches!(ended, Some(CaptureError::FormatChanged)),
            "{ended:?}"
        );
        let state = fake.state.lock().unwrap();
        assert_eq!(state.rearms + state.recreates, MAX_ATTEMPTS);
        drop(state);
        assert!(matches!(follow.poll_into(&mut out), Ok(0)), "reported once");
        assert!(follow.finish_into(&mut out).is_ok());
    }

    #[test]
    fn rebuilds_that_each_take_20s_to_fail_give_up_within_the_minute() {
        let (mut follow, fake, t0) = capture();
        let mut out = Vec::new();
        {
            let mut state = fake.state.lock().unwrap();
            state.fail = u32::MAX;
            state.takes = Duration::from_secs(20);
        }
        for _ in 0..50 {
            tick(&mut follow, &fake, None, &mut out).unwrap();
        }
        fake.state.lock().unwrap().format = mono_24k();
        fake.recheck.store(true, Ordering::Release);
        let mut ended = None;
        for _ in 0..1_000 {
            if let Err(error) = tick(&mut follow, &fake, None, &mut out) {
                ended = Some(error);
                break;
            }
        }
        assert!(
            matches!(ended, Some(CaptureError::FormatChanged)),
            "{ended:?}"
        );
        let state = fake.state.lock().unwrap();
        let tries = state.rearms + state.recreates;
        // Tried at 0.3 s, 20.6 s and 41.8 s after the notice, each failing
        // 20 s later: the third failure is past the minute.
        assert_eq!(tries, 3, "the minute ended it, not the six tries");
        let notice = t0 + ms(1_000);
        let at = state.clock - notice;
        assert!(
            at >= Duration::from_secs(60)
                && at <= Duration::from_secs(60) + BACKOFF[BACKOFF.len() - 1] + SETTLE + ms(40),
            "gave up {at:?} after the notice"
        );
    }

    #[test]
    fn counts_lost_before_a_change_are_not_counted_twice() {
        let (mut follow, fake, _t0) = capture();
        let mut out = Vec::new();
        // Three frames of gap the ring did not hold, then a ring overrun.
        {
            let mut state = fake.state.lock().unwrap();
            let sink = state.sink.as_mut().unwrap();
            sink.skip_frames(3, 0);
            // 20 s of 48 kHz stereo fills the ring; three frames more drop.
            sink.write(&vec![0.0; 20 * 48_000 * 2 + 6]);
        }
        tick(&mut follow, &fake, None, &mut out).unwrap();
        let (overruns, gaps) = (follow.overruns(), follow.gaps());
        assert!(overruns > 0 && gaps > 0, "{overruns} {gaps}");
        // A change that cannot be rebuilt, through to the end.
        {
            let mut state = fake.state.lock().unwrap();
            state.fail = u32::MAX;
            state.format = mono_24k();
        }
        fake.recheck.store(true, Ordering::Release);
        tick(&mut follow, &fake, None, &mut out).unwrap();
        assert_eq!(
            (follow.overruns(), follow.gaps()),
            (overruns, gaps),
            "pending"
        );
        while tick(&mut follow, &fake, None, &mut out).is_ok() {}
        assert_eq!(
            (follow.overruns(), follow.gaps()),
            (overruns, gaps),
            "given up"
        );
    }

    #[test]
    fn a_move_up_from_24k_to_48k_runs_ahead_only_past_the_gap() {
        // The microphone closes: playback goes back up to 48 kHz. Until its
        // notice the old chain, built for 24 kHz, reads twice the frames it
        // should, so the audio before the change runs ahead of the wall
        // clock by the notice's delay. The rebuild's gap pays that back:
        // zeros are owed only once the wall clock has caught up.
        let (mut follow, fake, t0) = capture_of(mono_24k());
        follow.started();
        let mut out = Vec::new();
        for _ in 0..50 {
            tick(&mut follow, &fake, None, &mut out).unwrap();
        }
        fake.state.lock().unwrap().format = stereo_48k();
        // 100 ms of 48 kHz read as 24 kHz mono: 200 ms of audio.
        for _ in 0..4 {
            tick(&mut follow, &fake, Some((48_000, 1)), &mut out).unwrap();
        }
        fake.recheck.store(true, Ordering::Release);
        tick(&mut follow, &fake, Some((48_000, 1)), &mut out).unwrap();
        for _ in 0..100 {
            tick(&mut follow, &fake, None, &mut out).unwrap();
        }
        follow.finish_into(&mut out).unwrap();
        let state = fake.state.lock().unwrap();
        assert_eq!((state.rearms, state.recreates), (1, 0));
        assert_eq!(follow.input_rate(), 48_000);
        assert_eq!(
            out.len(),
            samples_for(state.clock - t0),
            "the 100 ms ahead is inside the settle's 300 ms, so none is left"
        );
    }

    #[test]
    fn a_rebuild_before_play_does_not_start_the_device() {
        // Starting is what asks for permission; a poll between opening and
        // playing must not bring the prompt up early.
        let (mut follow, fake, _t0) = capture_of(stereo_48k());
        let mut out = Vec::new();
        fake.state.lock().unwrap().format = mono_24k();
        fake.recheck.store(true, Ordering::Release);
        while follow.rebuilds() == 0 {
            tick(&mut follow, &fake, None, &mut out).unwrap();
        }
        assert_eq!(fake.state.lock().unwrap().starts, 0, "not started");
        follow.play().unwrap();
        assert_eq!(fake.state.lock().unwrap().starts, 1);
    }
}
