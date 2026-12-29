// SPDX-License-Identifier: MIT
//! The Windows capture's poll loop, apart from WASAPI, so it is tested on
//! every OS with fake outputs and a fake clock: drain and mix the legs,
//! take what the watch saw, and when a default output changed or a leg was
//! lost, rebuild only the legs that changed, by the rules in `rebuild.rs`,
//! instead of ending the capture.
//!
//! `windows.rs` owns the devices and the threads and does what this asks
//! ([`Outputs`]); this owns the [`Mixdown`], the [`Settle`] and the
//! [`Timeline`], and decides when and which.
//!
//! A rebuild, once [`Settle`] says one is due, all on the polling thread:
//!
//! 1. Read the default outputs again, and diff them with the legs heard
//!    ([`legs_to_change`]), the legs lost since the last rebuild included.
//! 2. Relabel the legs kept.
//! 3. Drop the legs dropped: stop and join the thread, disarm the slot on
//!    the watch, and flush the chain's tail into the mix.
//! 4. When that leaves no leg at all, the old audio is done with: flush the
//!    mix and pause the timeline. A rebuild that keeps a leg playing never
//!    touches the timeline: the reopened legs join the mix through the
//!    mixer's prefill.
//! 5. Open each leg to reopen, at its own mix rate, in the first free slot,
//!    armed on the watch first so its thread can report its loss. Started
//!    only once the capture has been played. The first to start after every
//!    leg was down resumes the timeline the moment its start returns.
//! 6. [`Settle::rebuilt`] when every leg opened, [`Settle::failed`] when
//!    one did not; the retry reopens only what is still missing.
//! 7. When the defaults could not be read, the legs lost are still
//!    dropped, as in 3 and 4, so the mix does not wait on a dead leg while
//!    the tries go on; then [`Settle::failed`].
//! 8. Each leg listens for a change of default on its own thread, so from
//!    the last leg going down to the first one back nothing listens. After
//!    a rebuild that brought a leg back from none, the defaults are read
//!    once more, and a difference is taken as a notice.
//!
//! Giving up, or a chain failing at any point, ends the capture: every leg
//! is stopped and what the chains and the mix hold goes out first.
#![cfg_attr(not(windows), allow(dead_code))]

use super::follow::Now;
use super::pure::{DeviceWatch, LegPlan, LegToken, Mixdown};
use super::rebuild::{legs_to_change, RebuildReason, Settle, Timeline};
use super::{CaptureError, LegFate, LegReport, OpenError};
use macalla_core::audio::chain::CaptureChain;
use std::time::Instant;

/// A leg opened and not started: what owns its thread, the chain on its
/// ring, and the format its loopback delivers.
pub(super) struct OpenedLeg<L> {
    pub(super) leg: L,
    pub(super) chain: CaptureChain,
    pub(super) rate: u32,
    pub(super) channels: u16,
}

/// What the outputs do for the poll loop. Each runs to its end on the
/// polling thread. Dropping a leg stops its thread and joins it.
pub(super) trait Outputs {
    type Leg;
    /// The legs to hear now, from the default outputs read again.
    fn plans(&mut self) -> Result<Vec<LegPlan>, OpenError>;
    /// Open a loopback on `plan`'s output, without starting it. The leg
    /// reports its loss to `watch` with `token`, and nothing else.
    fn open(
        &mut self,
        plan: &LegPlan,
        watch: &DeviceWatch,
        token: LegToken,
    ) -> Result<OpenedLeg<Self::Leg>, OpenError>;
    /// Start a leg opened by [`Outputs::open`].
    fn start(&mut self, leg: &mut Self::Leg) -> Result<(), OpenError>;
}

/// A leg being heard.
struct Live<L> {
    plan: LegPlan,
    /// Dropped, it stops and joins its thread.
    leg: L,
    rate: u32,
    channels: u16,
}

impl<L> Live<L> {
    fn report(&self, fate: LegFate) -> LegReport {
        LegReport {
            id: self.plan.id.clone(),
            console: self.plan.console,
            communications: self.plan.communications,
            format: Some((self.rate, self.channels)),
            fate,
        }
    }
}

/// The poll loop. See the module's notes for the order a rebuild keeps.
pub(super) struct FollowLegs<D: Outputs> {
    device: D,
    mixdown: Mixdown,
    /// Each slot's leg; the same slots as the mixdown's and the watch's.
    slots: Vec<Option<Live<D::Leg>>>,
    now: Now,
    settle: Settle,
    /// From the instant the capture started playing.
    timeline: Option<Timeline>,
    /// An earlier try at the waiting rebuild changed some legs before it
    /// failed, so the try that finishes it counts as a rebuild whatever it
    /// finds left to do.
    touched: bool,
    /// A rebuild took every leg down, and no rebuild that worked has read
    /// the defaults again since a leg came back: nothing was listening.
    unheard: bool,
    /// Given up, failed, or finished: nothing more is read.
    ended: bool,
    /// What dropped legs lost, so the counts run across rebuilds.
    overruns_before: u64,
    gaps_before: u64,
    /// The first leg's format, kept when no leg is left.
    rate: u32,
    channels: u16,
    last_legs: Vec<LegReport>,
    fresh: Vec<f32>,
}

impl<D: Outputs> FollowLegs<D> {
    /// Find the default outputs, and open a leg on each distinct one,
    /// without starting them. A leg that fails to open fails the whole
    /// open; the legs before it are dropped.
    pub(super) fn open(device: D, watch: DeviceWatch, now: Now) -> Result<Self, OpenError> {
        let mut this = Self {
            device,
            mixdown: Mixdown::new(Vec::new(), watch),
            slots: Vec::new(),
            now,
            settle: Settle::new(),
            timeline: None,
            touched: false,
            unheard: false,
            ended: false,
            overruns_before: 0,
            gaps_before: 0,
            rate: 0,
            channels: 0,
            last_legs: Vec::new(),
            fresh: Vec::new(),
        };
        let plans = this.device.plans()?;
        for plan in &plans {
            this.join(plan, &mut Vec::new())
                .map_err(|error| match error {
                    Joined::Open(error) => error,
                    Joined::Chain(error) => OpenError::Chain(error),
                })?;
        }
        if this.mixdown.legs() == 0 {
            return Err(OpenError::NoRenderDevice);
        }
        Ok(this)
    }

    /// Start every leg, and count meeting time from when they return. A
    /// second call changes nothing.
    pub(super) fn play(&mut self) -> Result<(), OpenError> {
        if self.timeline.is_some() {
            return Ok(());
        }
        for live in self.slots.iter_mut().flatten() {
            self.device.start(&mut live.leg)?;
        }
        let now = (self.now)();
        let mut timeline = Timeline::new(now);
        if self.mixdown.legs() == 0 {
            // Every leg went before the capture was played: the first to
            // come back resumes the timeline.
            timeline.pause(now, &[], &mut Vec::new());
        }
        self.timeline = Some(timeline);
        Ok(())
    }

    /// Drain the legs, as 16 kHz mono, rebuilding those that changed. Says
    /// how many samples `out` got.
    ///
    /// Fails once, and that ends the capture: with
    /// [`CaptureError::DeviceChanged`] when the rebuild is given up, or with
    /// [`CaptureError::Chain`] when a chain fails, in a rebuild or not.
    /// Either way every leg is stopped and what the chains and the mix hold
    /// is flushed into `out` first, so `out` has everything heard up to the
    /// end; after it, this and [`FollowLegs::finish_into`] give nothing.
    pub(super) fn poll_into(&mut self, out: &mut Vec<f32>) -> Result<usize, CaptureError> {
        if self.ended {
            return Ok(0);
        }
        let before = out.len();
        if let Err(error) = self.poll_and_follow(out) {
            if let Err(also) = self.end_into(out) {
                tracing::warn!(%also, "flushing system audio at its end failed");
            }
            return Err(error);
        }
        Ok(out.len() - before)
    }

    fn poll_and_follow(&mut self, out: &mut Vec<f32>) -> Result<(), CaptureError> {
        let now = (self.now)();
        self.fresh.clear();
        self.mixdown.poll_into(&mut self.fresh)?;
        let held = self.mixdown.held();
        self.emit(now, held, out);
        // Taken only after the last rebuild finished: see `Settle`.
        self.settle.notice_changes(now, self.mixdown.changes());
        self.follow(now, out)
    }

    /// Rebuild when [`Settle`] says one is due, and say how it went.
    fn follow(&mut self, now: Instant, out: &mut Vec<f32>) -> Result<(), CaptureError> {
        let Some(reason) = self.settle.due(now)? else {
            return Ok(());
        };
        let plans = match self.device.plans() {
            Ok(plans) => plans,
            Err(error) => {
                tracing::warn!(%error, ?reason, "reading the default outputs failed");
                self.drop_lost(out)?;
                return self.settle.failed((self.now)());
            }
        };
        let old: Vec<Option<LegPlan>> = self
            .slots
            .iter()
            .map(|live| live.as_ref().map(|live| live.plan.clone()))
            .collect();
        let diff = legs_to_change(&old, &plans, self.settle.lost_legs());
        let mut report = Vec::new();
        for (slot, plan) in diff.keep {
            if let Some(live) = self.slots.get_mut(slot).and_then(Option::as_mut) {
                let fate = if live.plan == plan {
                    LegFate::Kept
                } else {
                    LegFate::Relabelled
                };
                live.plan = plan;
                report.push(live.report(fate));
            }
        }
        let had_legs = self.mixdown.legs() > 0;
        for &slot in &diff.drop {
            if let Some(dropped) = self.drop_leg(slot)? {
                report.push(dropped);
            }
        }
        let mut touched = !diff.drop.is_empty();
        self.pause_if_down(had_legs, out)?;
        let mut failed = false;
        for plan in &diff.reopen {
            match self.join(plan, out) {
                Ok(slot) => {
                    touched = true;
                    if let Some(live) = &self.slots[slot] {
                        report.push(live.report(LegFate::Reopened));
                    }
                }
                Err(Joined::Open(error)) => {
                    tracing::warn!(%error, id = %plan.id, "opening a system audio output failed");
                    failed = true;
                    report.push(LegReport {
                        id: plan.id.clone(),
                        console: plan.console,
                        communications: plan.communications,
                        format: None,
                        fate: LegFate::Failed,
                    });
                }
                Err(Joined::Chain(error)) => return Err(error.into()),
            }
        }
        self.first_format();
        self.last_legs = report;
        if failed {
            self.touched |= touched;
            return self.settle.failed((self.now)());
        }
        if touched || self.touched {
            tracing::info!(?reason, legs = ?self.last_legs, "system audio outputs rebuilt in place");
            self.settle.rebuilt((self.now)());
        } else {
            tracing::debug!(
                ?reason,
                "the system audio outputs heard are still the right ones"
            );
            self.settle.unchanged();
        }
        self.touched = false;
        if self.unheard && self.mixdown.legs() > 0 {
            self.unheard = false;
            self.recheck(&plans);
        }
        Ok(())
    }

    /// The defaults could not be read: drop the legs lost anyway, which
    /// are gone whatever the defaults are, so the mix does not wait on
    /// them. The retry reopens them if they are still wanted.
    fn drop_lost(&mut self, out: &mut Vec<f32>) -> Result<(), CaptureError> {
        let lost = self.settle.lost_legs();
        let had_legs = self.mixdown.legs() > 0;
        let mut report = Vec::new();
        for slot in 0..self.slots.len().min(32) {
            if lost & (1 << slot) != 0 {
                if let Some(dropped) = self.drop_leg(slot)? {
                    report.push(dropped);
                }
            }
        }
        if report.is_empty() {
            return Ok(());
        }
        self.touched = true;
        self.last_legs = report;
        self.pause_if_down(had_legs, out)
    }

    /// When this try took the last leg down, what the legs gave is done
    /// with: flush the mix, and pause the timeline from now.
    fn pause_if_down(&mut self, had_legs: bool, out: &mut Vec<f32>) -> Result<(), CaptureError> {
        if !had_legs || self.mixdown.legs() > 0 {
            return Ok(());
        }
        self.unheard = true;
        self.fresh.clear();
        let flushed = self.mixdown.finish_into(&mut self.fresh);
        let at = (self.now)();
        match self.timeline.as_mut() {
            Some(timeline) => {
                timeline.pause(at, &self.fresh, out);
            }
            None => out.extend_from_slice(&self.fresh),
        }
        flushed.map(drop)
    }

    /// A rebuild brought a leg back after none was listening: a default
    /// that moved meanwhile sent no notice. Read the defaults once more,
    /// now that the legs back are listening, and take a role whose default
    /// is not the one `heard` as a notice.
    fn recheck(&mut self, heard: &[LegPlan]) {
        let now = match self.device.plans() {
            Ok(now) => now,
            Err(error) => {
                tracing::warn!(%error, "reading the default outputs again failed");
                return;
            }
        };
        let console = |plans: &[LegPlan]| {
            plans
                .iter()
                .find(|plan| plan.console)
                .map(|plan| plan.id.clone())
        };
        let communications = |plans: &[LegPlan]| {
            plans
                .iter()
                .find(|plan| plan.communications)
                .map(|plan| plan.id.clone())
        };
        let reason = RebuildReason::OutputChanged {
            console: console(heard) != console(&now),
            communications: communications(heard) != communications(&now),
        };
        if reason
            != (RebuildReason::OutputChanged {
                console: false,
                communications: false,
            })
        {
            tracing::info!(?reason, "a default output moved while no leg listened");
            self.settle.notice((self.now)(), reason);
        }
    }

    /// Open a leg on `plan` in the first free slot, start it if the capture
    /// is playing, and add it to the mix. Says the slot.
    fn join(&mut self, plan: &LegPlan, out: &mut Vec<f32>) -> Result<usize, Joined> {
        let slot = self.mixdown.free_slot();
        let token = self.mixdown.watch().arm(slot);
        let opened = match self.device.open(plan, self.mixdown.watch(), token) {
            Ok(opened) => opened,
            Err(error) => {
                self.mixdown.watch().disarm(slot);
                return Err(Joined::Open(error));
            }
        };
        let OpenedLeg {
            mut leg,
            chain,
            rate,
            channels,
        } = opened;
        if self.timeline.is_some() {
            if let Err(error) = self.device.start(&mut leg) {
                drop(leg);
                self.mixdown.watch().disarm(slot);
                return Err(Joined::Open(error));
            }
            let started = (self.now)();
            if self.mixdown.legs() == 0 {
                if let Some(timeline) = self.timeline.as_mut() {
                    timeline.resume(started, out);
                }
            }
        }
        // What the other legs have played up to now, so the new one joins
        // the mix after it.
        self.mixdown.drain().map_err(Joined::Chain)?;
        let added = self.mixdown.add(chain);
        debug_assert_eq!(added, slot, "the mixer and the watch agree on the slot");
        self.settle.armed(slot);
        if self.slots.len() <= slot {
            self.slots.resize_with(slot + 1, || None);
        }
        tracing::debug!(
            id = %plan.id,
            console = plan.console,
            communications = plan.communications,
            rate,
            channels,
            slot,
            "system audio leg opened"
        );
        self.slots[slot] = Some(Live {
            plan: plan.clone(),
            leg,
            rate,
            channels,
        });
        self.first_format();
        Ok(slot)
    }

    /// Stop the leg in `slot` and join its thread, disarm the slot, and
    /// flush its chain into the mix. Says what it was.
    fn drop_leg(&mut self, slot: usize) -> Result<Option<LegReport>, CaptureError> {
        let Some(live) = self.slots.get_mut(slot).and_then(Option::take) else {
            return Ok(None);
        };
        let report = live.report(LegFate::Dropped);
        drop(live);
        self.mixdown.watch().disarm(slot);
        let (overruns, gaps) = self.mixdown.remove(slot)?;
        self.overruns_before += overruns;
        self.gaps_before += gaps;
        Ok(Some(report))
    }

    /// The format of the first leg heard, as `input_rate` and `channels`
    /// say it; kept as it was when no leg is left.
    fn first_format(&mut self) {
        if let Some(live) = self.slots.iter().flatten().next() {
            self.rate = live.rate;
            self.channels = live.channels;
        }
    }

    /// Stop every leg and flush the tail; while every leg is down, top up
    /// to now instead. Nothing after the capture ended.
    pub(super) fn finish_into(&mut self, out: &mut Vec<f32>) -> Result<usize, CaptureError> {
        if self.ended {
            return Ok(0);
        }
        let before = out.len();
        self.end_into(out)?;
        Ok(out.len() - before)
    }

    /// End the capture: stop every leg, and flush what the chains and the
    /// mix hold through the timeline into `out`.
    fn end_into(&mut self, out: &mut Vec<f32>) -> Result<(), CaptureError> {
        self.ended = true;
        // Stop and join every thread first, so each ring holds its whole
        // tail before the chains flush.
        let legs: Vec<_> = self
            .slots
            .iter_mut()
            .map(|live| live.take().map(|live| live.leg))
            .collect();
        drop(legs);
        let now = (self.now)();
        self.fresh.clear();
        let flushed = self.mixdown.finish_into(&mut self.fresh);
        let held = self.mixdown.held();
        self.emit(now, held, out);
        flushed.map(drop)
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

    /// The rate the first leg delivers at.
    pub(super) fn input_rate(&self) -> u32 {
        self.rate
    }

    pub(super) fn channels(&self) -> u16 {
        self.channels
    }

    /// Across every leg, dropped ones included, each counted once.
    pub(super) fn overruns(&self) -> u64 {
        self.overruns_before + self.mixdown.overruns()
    }

    pub(super) fn gaps(&self) -> u64 {
        self.gaps_before + self.mixdown.gaps()
    }

    pub(super) fn rebuilds(&self) -> u64 {
        self.settle.rebuilds()
    }

    pub(super) fn last_rebuild(&self) -> Option<RebuildReason> {
        self.settle.last_rebuild()
    }

    /// What the last try at a rebuild did with each leg.
    pub(super) fn last_legs(&self) -> &[LegReport] {
        &self.last_legs
    }
}

/// Why a leg did not join.
enum Joined {
    /// Its output could not be opened or started: try again later.
    Open(OpenError),
    /// A chain failed while the other legs were drained: the capture's
    /// end.
    Chain(macalla_core::Error),
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::system_audio::pure::{chain_for, legs_for, Flow, Layout, Role};
    use crate::system_audio::rebuild::MAX_ATTEMPTS;
    use crate::system_audio::WasapiStep;
    use macalla_core::audio::ring::CaptureSink;
    use macalla_core::audio::SAMPLE_RATE;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    /// One leg the fake opened.
    struct FakeLegState {
        id: String,
        /// Where its thread writes; `None` once dropped or lost.
        sink: Option<CaptureSink>,
        started: bool,
        token: LegToken,
        watch: DeviceWatch,
        rate: u32,
        channels: u16,
    }

    /// What the fake outputs are doing, shared with the test.
    struct State {
        console: Option<String>,
        communications: Option<String>,
        /// An output's rate and channels; 16 kHz mono when not named.
        formats: Vec<(String, u32, u16)>,
        /// Every leg ever opened, in order.
        legs: Vec<FakeLegState>,
        /// Outputs whose next opens fail, one entry per failure.
        fail_open: Vec<String>,
        plans_read: u32,
        starts: u32,
        /// The ids of the legs dropped, in order.
        drops: Vec<String>,
        /// How long each open takes on the fake clock.
        open_takes: Duration,
        /// How many of the next reads of the defaults fail.
        fail_plans: u32,
        /// When the output named is opened, the default for the role moves
        /// to the id given, with no notice: no leg is listening.
        silently_on_open: Vec<(String, Role, Option<String>)>,
        /// Set by the next open: the mixdown's drain that follows it fails.
        fault_on_open: Option<Arc<AtomicBool>>,
        clock: Instant,
    }

    #[derive(Clone)]
    struct Fake(Arc<Mutex<State>>);

    struct FakeLeg {
        n: usize,
        state: Arc<Mutex<State>>,
    }

    impl Drop for FakeLeg {
        fn drop(&mut self) {
            // Not poisoned twice when a test's assertion fails.
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            state.legs[self.n].sink = None;
            let id = state.legs[self.n].id.clone();
            state.drops.push(id);
        }
    }

    impl Outputs for Fake {
        type Leg = FakeLeg;

        fn plans(&mut self) -> Result<Vec<LegPlan>, OpenError> {
            let mut state = self.0.lock().unwrap();
            state.plans_read += 1;
            if state.fail_plans > 0 {
                state.fail_plans -= 1;
                return Err(OpenError::Wasapi {
                    step: WasapiStep::GetDevice,
                    hresult: -1,
                });
            }
            legs_for(state.console.clone(), state.communications.clone())
        }

        fn open(
            &mut self,
            plan: &LegPlan,
            watch: &DeviceWatch,
            token: LegToken,
        ) -> Result<OpenedLeg<FakeLeg>, OpenError> {
            let mut state = self.0.lock().unwrap();
            let takes = state.open_takes;
            state.clock += takes;
            if let Some(fault) = state.fault_on_open.take() {
                fault.store(true, Ordering::Release);
            }
            if let Some(at) = state
                .silently_on_open
                .iter()
                .position(|(id, _, _)| *id == plan.id)
            {
                let (_, role, to) = state.silently_on_open.remove(at);
                match role {
                    Role::Console => state.console = to,
                    Role::Communications => state.communications = to,
                    _ => unreachable!(),
                }
            }
            if let Some(at) = state.fail_open.iter().position(|id| *id == plan.id) {
                state.fail_open.remove(at);
                return Err(OpenError::Wasapi {
                    step: WasapiStep::GetDevice,
                    hresult: -1,
                });
            }
            let (rate, channels) = state
                .formats
                .iter()
                .find(|(id, _, _)| *id == plan.id)
                .map_or((SAMPLE_RATE, 1), |&(_, rate, channels)| (rate, channels));
            let (sink, chain) = chain_for(
                Layout {
                    rate,
                    channels,
                    interleaved: true,
                },
                20.0,
            )?;
            let n = state.legs.len();
            state.legs.push(FakeLegState {
                id: plan.id.clone(),
                sink: Some(sink),
                started: false,
                token,
                watch: watch.clone(),
                rate,
                channels,
            });
            Ok(OpenedLeg {
                leg: FakeLeg {
                    n,
                    state: Arc::clone(&self.0),
                },
                chain,
                rate,
                channels,
            })
        }

        fn start(&mut self, leg: &mut FakeLeg) -> Result<(), OpenError> {
            let mut state = self.0.lock().unwrap();
            state.starts += 1;
            state.legs[leg.n].started = true;
            Ok(())
        }
    }

    impl Fake {
        fn state(&self) -> std::sync::MutexGuard<'_, State> {
            self.0.lock().unwrap_or_else(|e| e.into_inner())
        }

        /// The ids opened, in order.
        fn opens(&self) -> Vec<String> {
            self.state().legs.iter().map(|leg| leg.id.clone()).collect()
        }

        fn drops(&self) -> Vec<String> {
            self.state().drops.clone()
        }

        /// The open leg on `id` goes away under its thread, which reports
        /// it through its token.
        fn lose(&self, id: &str) {
            let mut state = self.state();
            let leg = state
                .legs
                .iter_mut()
                .find(|leg| leg.id == id && leg.sink.is_some())
                .expect("an open leg");
            leg.sink = None;
            leg.watch.lost_leg(leg.token);
        }

        /// The default for `role` moves to `id`, and Windows says so.
        fn set_default(&self, role: Role, id: Option<&str>) {
            let watch = {
                let mut state = self.state();
                let id = id.map(str::to_string);
                match role {
                    Role::Console => state.console = id,
                    Role::Communications => state.communications = id,
                    _ => unreachable!(),
                }
                state.legs[0].watch.clone()
            };
            watch.default_changed(Flow::Render, role);
        }
    }

    /// What `id` plays: a level of its own, so a mix can be read back.
    fn level(id: &str) -> f32 {
        match id {
            "speakers" => 0.25,
            "headset" => 0.5,
            _ => 0.125,
        }
    }

    /// A capture of the outputs `console` and `communications`, played at
    /// the returned instant.
    fn capture(
        console: &str,
        communications: &str,
        formats: &[(&str, u32, u16)],
    ) -> (FollowLegs<Fake>, Fake, Instant) {
        let t0 = Instant::now();
        let fake = Fake(Arc::new(Mutex::new(State {
            console: Some(console.into()),
            communications: Some(communications.into()),
            formats: formats
                .iter()
                .map(|&(id, rate, channels)| (id.to_string(), rate, channels))
                .collect(),
            legs: Vec::new(),
            fail_open: Vec::new(),
            plans_read: 0,
            starts: 0,
            drops: Vec::new(),
            open_takes: Duration::ZERO,
            fail_plans: 0,
            silently_on_open: Vec::new(),
            fault_on_open: None,
            clock: t0,
        })));
        let state = Arc::clone(&fake.0);
        let now: Now = Box::new(move || state.lock().unwrap().clock);
        let mut follow = FollowLegs::open(fake.clone(), DeviceWatch::default(), now).unwrap();
        follow.play().unwrap();
        fake.state().plans_read = 0;
        (follow, fake, t0)
    }

    /// Move the clock 20 ms, have every started leg deliver 20 ms of its
    /// level, then poll.
    fn tick(
        follow: &mut FollowLegs<Fake>,
        fake: &Fake,
        out: &mut Vec<f32>,
    ) -> Result<usize, CaptureError> {
        {
            let mut state = fake.state();
            state.clock += ms(20);
            for leg in &mut state.legs {
                let frames = (leg.rate / 50) as usize;
                let value = level(&leg.id);
                let channels = leg.channels as usize;
                if let (true, Some(sink)) = (leg.started, leg.sink.as_mut()) {
                    sink.write(&vec![value; frames * channels]);
                }
            }
        }
        follow.poll_into(out)
    }

    fn ticks(follow: &mut FollowLegs<Fake>, fake: &Fake, n: usize, out: &mut Vec<f32>) {
        for _ in 0..n {
            tick(follow, fake, out).expect("followed, not ended");
        }
    }

    fn samples_for(elapsed: Duration) -> usize {
        (elapsed.as_millis() as usize) * SAMPLE_RATE as usize / 1_000
    }

    fn fates(follow: &FollowLegs<Fake>) -> Vec<(String, LegFate)> {
        follow
            .last_legs()
            .iter()
            .map(|leg| (leg.id.clone(), leg.fate))
            .collect()
    }

    fn finish_on_wall_time(
        follow: &mut FollowLegs<Fake>,
        fake: &Fake,
        t0: Instant,
        out: &mut Vec<f32>,
    ) {
        follow.finish_into(out).unwrap();
        let clock = fake.state().clock;
        assert_eq!(
            out.len(),
            samples_for(clock - t0),
            "exactly on the wall clock"
        );
    }

    #[test]
    fn one_leg_becomes_two_and_the_console_leg_plays_on() {
        let (mut follow, fake, t0) = capture("speakers", "speakers", &[]);
        let mut out = Vec::new();
        ticks(&mut follow, &fake, 50, &mut out);
        // A headset becomes the default communications device.
        fake.set_default(Role::Communications, Some("headset"));
        ticks(&mut follow, &fake, 100, &mut out);

        assert_eq!(fake.opens(), ["speakers", "headset"], "the speakers once");
        assert!(fake.drops().is_empty(), "the console leg was not rebuilt");
        assert!(fake.state().legs[0].sink.is_some());
        assert_eq!(follow.rebuilds(), 1);
        assert_eq!(
            follow.last_rebuild(),
            Some(RebuildReason::OutputChanged {
                console: false,
                communications: true,
            })
        );
        assert_eq!(
            fates(&follow),
            [
                ("speakers".to_string(), LegFate::Relabelled),
                ("headset".to_string(), LegFate::Reopened),
            ]
        );
        let speakers = &follow.last_legs()[0];
        assert_eq!(
            (
                speakers.id.as_str(),
                speakers.console,
                speakers.communications
            ),
            ("speakers", true, false),
            "relabelled: the console's alone now"
        );
        finish_on_wall_time(&mut follow, &fake, t0, &mut out);
        assert!(
            out.iter().all(|&s| s == 0.25 || s == 0.75),
            "no gap: the timeline never paused, the headset joined prefilled"
        );
        assert_eq!(*out.last().unwrap(), 0.75, "both heard at the end");
    }

    #[test]
    fn two_legs_become_one_when_the_headset_becomes_both_defaults() {
        let (mut follow, fake, t0) = capture("speakers", "headset", &[]);
        let mut out = Vec::new();
        ticks(&mut follow, &fake, 50, &mut out);
        fake.set_default(Role::Console, Some("headset"));
        ticks(&mut follow, &fake, 100, &mut out);

        assert_eq!(fake.opens(), ["headset", "speakers"], "nothing reopened");
        assert_eq!(fake.drops(), ["speakers"]);
        assert_eq!(follow.rebuilds(), 1);
        assert_eq!(
            fates(&follow),
            [
                ("headset".to_string(), LegFate::Relabelled),
                ("speakers".to_string(), LegFate::Dropped),
            ]
        );
        finish_on_wall_time(&mut follow, &fake, t0, &mut out);
        assert!(out.iter().all(|&s| s == 0.75 || s == 0.5), "no gap");
        assert_eq!(*out.last().unwrap(), 0.5);
    }

    #[test]
    fn two_legs_become_one_when_the_headset_is_unplugged() {
        let (mut follow, fake, t0) = capture("speakers", "headset", &[]);
        let mut out = Vec::new();
        ticks(&mut follow, &fake, 50, &mut out);
        // Its loopback is invalidated, and the speakers take the calls.
        fake.lose("headset");
        fake.set_default(Role::Communications, Some("speakers"));
        ticks(&mut follow, &fake, 100, &mut out);

        assert_eq!(fake.opens(), ["headset", "speakers"], "nothing reopened");
        assert_eq!(fake.drops(), ["headset"]);
        assert_eq!(follow.rebuilds(), 1);
        finish_on_wall_time(&mut follow, &fake, t0, &mut out);
        assert!(
            out.iter().all(|&s| s == 0.75 || s == 0.25),
            "no gap: the headset's last audio mixed in, then the speakers alone"
        );
    }

    #[test]
    fn both_defaults_changing_pauses_the_timeline_and_stays_on_wall_time() {
        // At 48 kHz stereo and 24 kHz mono, so each chain holds some audio
        // back, and the new output takes 50 ms to open.
        let (mut follow, fake, t0) = capture(
            "speakers",
            "speakers",
            &[("speakers", 48_000, 2), ("headset", 24_000, 1)],
        );
        let mut out = Vec::new();
        ticks(&mut follow, &fake, 50, &mut out);
        fake.state().open_takes = ms(50);
        fake.set_default(Role::Console, Some("headset"));
        fake.set_default(Role::Communications, Some("headset"));
        ticks(&mut follow, &fake, 100, &mut out);

        assert_eq!(fake.opens(), ["speakers", "headset"]);
        assert_eq!(fake.drops(), ["speakers"]);
        assert_eq!(follow.rebuilds(), 1);
        assert_eq!(
            follow.last_rebuild(),
            Some(RebuildReason::OutputChanged {
                console: true,
                communications: true,
            })
        );
        assert_eq!((follow.input_rate(), follow.channels()), (24_000, 1));
        finish_on_wall_time(&mut follow, &fake, t0, &mut out);
        let longest_silence = out.split(|&s| s != 0.0).map(<[f32]>::len).max().unwrap();
        assert!(
            longest_silence >= samples_for(ms(50)),
            "the open's 50 ms written as zeros: {longest_silence}"
        );
    }

    #[test]
    fn a_lost_leg_is_reopened_alone_with_its_id_unchanged() {
        let (mut follow, fake, t0) = capture("speakers", "headset", &[]);
        let mut out = Vec::new();
        ticks(&mut follow, &fake, 50, &mut out);
        fake.lose("speakers");
        ticks(&mut follow, &fake, 100, &mut out);

        assert_eq!(fake.opens(), ["headset", "speakers", "speakers"]);
        assert_eq!(fake.drops(), ["speakers"], "the headset played on");
        assert_eq!(follow.rebuilds(), 1);
        assert_eq!(follow.last_rebuild(), Some(RebuildReason::OutputLost));
        assert_eq!(
            fates(&follow),
            [
                ("headset".to_string(), LegFate::Kept),
                ("speakers".to_string(), LegFate::Dropped),
                ("speakers".to_string(), LegFate::Reopened),
            ]
        );
        finish_on_wall_time(&mut follow, &fake, t0, &mut out);
        assert!(out.iter().all(|&s| s == 0.75 || s == 0.5), "no gap");
        assert_eq!(*out.last().unwrap(), 0.75);
    }

    #[test]
    fn a_late_loss_from_a_dropped_leg_does_nothing() {
        let (mut follow, fake, _t0) = capture("speakers", "headset", &[]);
        let mut out = Vec::new();
        ticks(&mut follow, &fake, 10, &mut out);
        fake.set_default(Role::Console, Some("headset"));
        ticks(&mut follow, &fake, 50, &mut out);
        assert_eq!(fake.drops(), ["speakers"]);
        let read = fake.state().plans_read;
        // The dropped leg's thread, on its way out, says its device went.
        {
            let state = fake.state();
            let dropped = &state.legs[1];
            dropped.watch.lost_leg(dropped.token);
        }
        ticks(&mut follow, &fake, 100, &mut out);
        assert_eq!(fake.state().plans_read, read, "no rebuild was tried");
        assert_eq!(fake.opens(), ["headset", "speakers"]);
        assert_eq!(follow.rebuilds(), 1);
    }

    #[test]
    fn a_partial_retry_reopens_only_the_leg_that_failed() {
        let (mut follow, fake, t0) = capture("speakers", "speakers", &[]);
        let mut out = Vec::new();
        ticks(&mut follow, &fake, 50, &mut out);
        // Both defaults move, each to a device of its own; the monitor's
        // first open fails.
        fake.state().fail_open.push("monitor".into());
        fake.set_default(Role::Console, Some("monitor"));
        fake.set_default(Role::Communications, Some("headset"));
        ticks(&mut follow, &fake, 20, &mut out);
        assert_eq!(follow.rebuilds(), 0, "not rebuilt yet");
        assert_eq!(
            fates(&follow),
            [
                ("speakers".to_string(), LegFate::Dropped),
                ("headset".to_string(), LegFate::Reopened),
                ("monitor".to_string(), LegFate::Failed),
            ]
        );
        ticks(&mut follow, &fake, 100, &mut out);

        assert_eq!(fake.opens(), ["speakers", "headset", "monitor"]);
        assert_eq!(fake.drops(), ["speakers"], "the headset was kept");
        assert_eq!(follow.rebuilds(), 1);
        assert_eq!(
            fates(&follow),
            [
                ("headset".to_string(), LegFate::Kept),
                ("monitor".to_string(), LegFate::Reopened),
            ]
        );
        finish_on_wall_time(&mut follow, &fake, t0, &mut out);
    }

    #[test]
    fn a_retry_after_both_legs_were_lost_keeps_the_one_reopened() {
        let (mut follow, fake, t0) = capture("speakers", "headset", &[]);
        let mut out = Vec::new();
        ticks(&mut follow, &fake, 50, &mut out);
        fake.state().fail_open.push("speakers".into());
        fake.lose("headset");
        fake.lose("speakers");
        ticks(&mut follow, &fake, 100, &mut out);

        assert_eq!(fake.opens(), ["headset", "speakers", "headset", "speakers"]);
        assert_eq!(
            fake.drops(),
            ["headset", "speakers"],
            "the headset reopened by the first try is kept by the retry"
        );
        assert_eq!(follow.rebuilds(), 1);
        finish_on_wall_time(&mut follow, &fake, t0, &mut out);
    }

    #[test]
    fn giving_up_ends_as_a_changed_device_once() {
        // At 48 kHz, so the chain holds some audio back until it is flushed.
        let (mut follow, fake, t0) = capture("speakers", "speakers", &[("speakers", 48_000, 2)]);
        let mut out = Vec::new();
        ticks(&mut follow, &fake, 10, &mut out);
        fake.state().fail_open = vec!["headset".into(); 100];
        fake.set_default(Role::Communications, Some("headset"));
        let mut ended = None;
        for _ in 0..5_000 {
            if let Err(error) = tick(&mut follow, &fake, &mut out) {
                ended = Some(error);
                break;
            }
        }
        assert!(
            matches!(ended, Some(CaptureError::DeviceChanged)),
            "{ended:?}"
        );
        assert_eq!(
            100 - fake.state().fail_open.len(),
            MAX_ATTEMPTS as usize,
            "six tries"
        );
        assert_eq!(follow.rebuilds(), 0);
        let clock = fake.state().clock;
        assert_eq!(
            out.len(),
            samples_for(clock - t0),
            "the speakers' tail flushed when it gave up"
        );
        assert!(
            matches!(tick(&mut follow, &fake, &mut out), Ok(0)),
            "reported once"
        );
        assert!(matches!(follow.finish_into(&mut out), Ok(0)));
    }

    #[test]
    fn a_lost_leg_is_dropped_while_the_outputs_cannot_be_read() {
        let (mut follow, fake, t0) = capture("speakers", "headset", &[]);
        let mut out = Vec::new();
        ticks(&mut follow, &fake, 50, &mut out);
        fake.state().fail_plans = 3;
        fake.lose("headset");
        while fake.state().plans_read == 0 {
            tick(&mut follow, &fake, &mut out).unwrap();
        }
        assert_eq!(fake.drops(), ["headset"], "dropped though unread");
        tick(&mut follow, &fake, &mut out).unwrap();
        for _ in 0..20 {
            assert_eq!(
                tick(&mut follow, &fake, &mut out).unwrap(),
                samples_for(ms(20)),
                "the speakers play on while the reads fail"
            );
        }
        ticks(&mut follow, &fake, 300, &mut out);
        assert_eq!(fake.state().fail_plans, 0, "every failure seen");
        assert_eq!(fake.opens(), ["headset", "speakers", "headset"]);
        assert_eq!(follow.rebuilds(), 1);
        finish_on_wall_time(&mut follow, &fake, t0, &mut out);
        assert!(
            out.iter().all(|&s| s == 0.75 || s == 0.25),
            "no gap, nothing lost"
        );
        assert_eq!(*out.last().unwrap(), 0.75, "the headset back");
    }

    #[test]
    fn giving_up_while_the_outputs_cannot_be_read_keeps_the_live_legs_audio() {
        let (mut follow, fake, t0) = capture("speakers", "headset", &[]);
        let mut out = Vec::new();
        ticks(&mut follow, &fake, 50, &mut out);
        fake.state().fail_plans = 100;
        fake.lose("headset");
        let mut ended = None;
        for _ in 0..5_000 {
            if let Err(error) = tick(&mut follow, &fake, &mut out) {
                ended = Some(error);
                break;
            }
        }
        assert!(
            matches!(ended, Some(CaptureError::DeviceChanged)),
            "{ended:?}"
        );
        let clock = fake.state().clock;
        assert_eq!(out.len(), samples_for(clock - t0), "none of it lost");
        assert!(out.iter().all(|&s| s == 0.75 || s == 0.25), "no gap");
    }

    #[test]
    fn a_default_moved_while_no_leg_was_listening_is_followed() {
        let (mut follow, fake, t0) = capture("speakers", "speakers", &[]);
        let mut out = Vec::new();
        ticks(&mut follow, &fake, 50, &mut out);
        // Both move to the headset. While it opens, before it listens, the
        // console moves on to a monitor, and nothing hears of it.
        fake.state().silently_on_open.push((
            "headset".into(),
            Role::Console,
            Some("monitor".into()),
        ));
        fake.set_default(Role::Console, Some("headset"));
        fake.set_default(Role::Communications, Some("headset"));
        ticks(&mut follow, &fake, 200, &mut out);

        assert_eq!(fake.opens(), ["speakers", "headset", "monitor"]);
        assert_eq!(follow.rebuilds(), 2);
        assert_eq!(
            follow.last_rebuild(),
            Some(RebuildReason::OutputChanged {
                console: true,
                communications: false,
            })
        );
        assert_eq!(
            fates(&follow),
            [
                ("headset".to_string(), LegFate::Relabelled),
                ("monitor".to_string(), LegFate::Reopened),
            ]
        );
        finish_on_wall_time(&mut follow, &fake, t0, &mut out);
    }

    #[test]
    fn a_chain_failing_mid_rebuild_ends_the_capture_with_what_came_before() {
        let (mut follow, fake, t0) = capture("speakers", "headset", &[("speakers", 48_000, 2)]);
        let fault = Arc::new(AtomicBool::new(false));
        follow.mixdown.fault = Arc::clone(&fault);
        let mut out = Vec::new();
        ticks(&mut follow, &fake, 50, &mut out);
        fake.state().fault_on_open = Some(fault);
        fake.lose("headset");
        let mut ended = None;
        for _ in 0..500 {
            if let Err(error) = tick(&mut follow, &fake, &mut out) {
                ended = Some(error);
                break;
            }
        }
        assert!(matches!(ended, Some(CaptureError::Chain(_))), "{ended:?}");
        assert_eq!(fake.opens(), ["headset", "speakers", "headset"]);
        assert_eq!(
            fake.drops(),
            ["headset", "headset", "speakers"],
            "every thread stopped"
        );
        let clock = fake.state().clock;
        assert_eq!(
            out.len(),
            samples_for(clock - t0),
            "the speakers' tail flushed"
        );
        assert!(matches!(tick(&mut follow, &fake, &mut out), Ok(0)), "ended");
        assert!(matches!(follow.finish_into(&mut out), Ok(0)));
    }

    #[test]
    fn a_retry_that_only_relabels_still_counts_the_earlier_tries_changes() {
        let (mut follow, fake, t0) = capture("speakers", "speakers", &[]);
        let mut out = Vec::new();
        ticks(&mut follow, &fake, 50, &mut out);
        // The console moves to a monitor whose open fails, the calls to a
        // headset: the first try drops the speakers and opens the headset.
        fake.state().fail_open.push("monitor".into());
        fake.set_default(Role::Console, Some("monitor"));
        fake.set_default(Role::Communications, Some("headset"));
        ticks(&mut follow, &fake, 20, &mut out);
        assert_eq!(fake.drops(), ["speakers"]);
        assert_eq!(follow.rebuilds(), 0, "not rebuilt yet");
        // Before the retry the console moves to the headset too, so the
        // retry finds only a relabel to do.
        fake.set_default(Role::Console, Some("headset"));
        ticks(&mut follow, &fake, 100, &mut out);

        assert_eq!(fake.opens(), ["speakers", "headset"]);
        assert_eq!(
            fates(&follow),
            [("headset".to_string(), LegFate::Relabelled)]
        );
        assert_eq!(follow.rebuilds(), 1, "the first try's changes counted");
        assert_eq!(
            follow.last_rebuild(),
            Some(RebuildReason::OutputChanged {
                console: true,
                communications: true,
            })
        );
        finish_on_wall_time(&mut follow, &fake, t0, &mut out);
    }

    #[test]
    fn counts_are_not_counted_twice_across_legs_and_rebuilds() {
        let (mut follow, fake, _t0) = capture("speakers", "headset", &[]);
        let mut out = Vec::new();
        {
            let mut state = fake.state();
            for leg in &mut state.legs {
                let sink = leg.sink.as_mut().unwrap();
                sink.skip_frames(3, 0);
                // 20 s at 16 kHz fills the ring; five samples more drop.
                sink.write(&vec![0.0; 20 * SAMPLE_RATE as usize + 5]);
            }
        }
        follow.poll_into(&mut out).unwrap();
        assert_eq!((follow.overruns(), follow.gaps()), (10, 6), "both legs");
        // The speakers are dropped, then lost and reopened by a rebuild.
        fake.set_default(Role::Console, Some("headset"));
        ticks(&mut follow, &fake, 50, &mut out);
        assert_eq!(fake.drops(), ["speakers"]);
        assert_eq!((follow.overruns(), follow.gaps()), (10, 6), "after a drop");
        fake.lose("headset");
        ticks(&mut follow, &fake, 50, &mut out);
        assert_eq!(follow.rebuilds(), 2);
        assert_eq!(
            (follow.overruns(), follow.gaps()),
            (10, 6),
            "after a reopen"
        );
        follow.finish_into(&mut out).unwrap();
        assert_eq!(
            (follow.overruns(), follow.gaps()),
            (10, 6),
            "after the finish"
        );
    }

    #[test]
    fn a_notice_naming_the_outputs_already_heard_is_not_a_rebuild() {
        let (mut follow, fake, t0) = capture("speakers", "headset", &[]);
        let mut out = Vec::new();
        ticks(&mut follow, &fake, 10, &mut out);
        fake.set_default(Role::Console, Some("speakers"));
        ticks(&mut follow, &fake, 50, &mut out);
        assert_eq!(fake.state().plans_read, 1, "looked");
        assert_eq!(follow.rebuilds(), 0, "and found nothing to do");
        assert_eq!(follow.last_rebuild(), None);
        assert_eq!(fake.opens(), ["headset", "speakers"]);
        finish_on_wall_time(&mut follow, &fake, t0, &mut out);
    }

    #[test]
    fn a_rebuild_before_play_does_not_start_the_new_leg() {
        let t0 = Instant::now();
        let fake = Fake(Arc::new(Mutex::new(State {
            console: Some("speakers".into()),
            communications: Some("speakers".into()),
            formats: Vec::new(),
            legs: Vec::new(),
            fail_open: Vec::new(),
            plans_read: 0,
            starts: 0,
            drops: Vec::new(),
            open_takes: Duration::ZERO,
            fail_plans: 0,
            silently_on_open: Vec::new(),
            fault_on_open: None,
            clock: t0,
        })));
        let state = Arc::clone(&fake.0);
        let now: Now = Box::new(move || state.lock().unwrap().clock);
        let mut follow = FollowLegs::open(fake.clone(), DeviceWatch::default(), now).unwrap();
        let mut out = Vec::new();
        fake.set_default(Role::Console, Some("headset"));
        fake.set_default(Role::Communications, Some("headset"));
        while follow.rebuilds() == 0 {
            tick(&mut follow, &fake, &mut out).unwrap();
        }
        assert_eq!(fake.state().starts, 0, "not started");
        follow.play().unwrap();
        assert_eq!(fake.state().starts, 1, "the headset, at play");
        let played = fake.state().clock;
        ticks(&mut follow, &fake, 50, &mut out);
        follow.finish_into(&mut out).unwrap();
        assert_eq!(out.len(), samples_for(fake.state().clock - played));
    }
}
