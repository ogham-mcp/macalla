// SPDX-License-Identifier: MIT
//! A speaker separator for tests: no model, a script of what it hears.

use macalla_core::audio::SAMPLE_RATE;
use macalla_core::speakers::{Separation, SeparatorStream, SpeakerSeparator};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// What the fake says once it has been fed `fed_ms` of audio; `finished`
/// is true for the closing snapshot.
type Script = dyn Fn(u64, bool) -> Separation + Send + Sync;

pub(crate) struct FakeSeparator {
    script: Arc<Script>,
    /// While set, every feed waits for it to clear, as a model that cannot
    /// keep up does; a waiter gives up after eight seconds.
    pub(crate) stuck: Arc<AtomicBool>,
    /// Feeds begun.
    pub(crate) feeds: Arc<AtomicUsize>,
    /// Streams opened.
    pub(crate) streams: Arc<AtomicUsize>,
    /// Streams finished.
    pub(crate) finishes: Arc<AtomicUsize>,
    /// Whole-recording calls.
    pub(crate) separates: Arc<AtomicUsize>,
    /// How long each feed, and a whole-recording call, takes.
    takes: Duration,
    /// From this feed on (counted from 1), every feed and the finish fail,
    /// as a separator that breaks does; `None` never fails.
    fails_from: Option<usize>,
}

impl FakeSeparator {
    pub(crate) fn new(script: impl Fn(u64, bool) -> Separation + Send + Sync + 'static) -> Self {
        Self {
            script: Arc::new(script),
            stuck: Arc::new(AtomicBool::new(false)),
            feeds: Arc::new(AtomicUsize::new(0)),
            streams: Arc::new(AtomicUsize::new(0)),
            finishes: Arc::new(AtomicUsize::new(0)),
            separates: Arc::new(AtomicUsize::new(0)),
            takes: Duration::ZERO,
            fails_from: None,
        }
    }

    /// Every feed, and a whole-recording call, takes `takes`.
    pub(crate) fn slow(mut self, takes: Duration) -> Self {
        self.takes = takes;
        self
    }

    /// Every feed and finish fails.
    pub(crate) fn failing(self) -> Self {
        self.failing_from(1)
    }

    /// Feed `feed` (counted from 1) and every one after, and the finish,
    /// fail; those before answer as the script says.
    pub(crate) fn failing_from(mut self, feed: usize) -> Self {
        self.fails_from = Some(feed);
        self
    }
}

fn failed() -> macalla_core::Error {
    macalla_core::Error::Unsupported {
        engine: "fake-separator",
        what: "separating",
    }
}

struct FakeStream {
    script: Arc<Script>,
    stuck: Arc<AtomicBool>,
    feeds: Arc<AtomicUsize>,
    finishes: Arc<AtomicUsize>,
    takes: Duration,
    fails_from: Option<usize>,
    fed: u64,
    /// Feeds this stream has begun.
    began: usize,
}

impl FakeStream {
    fn fed_ms(&self) -> u64 {
        self.fed * 1_000 / u64::from(SAMPLE_RATE)
    }
}

impl SeparatorStream for FakeStream {
    fn feed(&mut self, samples: &[f32]) -> macalla_core::Result<Separation> {
        self.feeds.fetch_add(1, Ordering::SeqCst);
        self.began += 1;
        if self.fails_from.is_some_and(|from| self.began >= from) {
            return Err(failed());
        }
        let deadline = Instant::now() + Duration::from_secs(8);
        while self.stuck.load(Ordering::SeqCst) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        std::thread::sleep(self.takes);
        self.fed += samples.len() as u64;
        Ok((self.script)(self.fed_ms(), false))
    }

    fn finish(self: Box<Self>) -> macalla_core::Result<Separation> {
        self.finishes.fetch_add(1, Ordering::SeqCst);
        if self.fails_from.is_some() {
            return Err(failed());
        }
        Ok((self.script)(self.fed_ms(), true))
    }
}

impl SpeakerSeparator for FakeSeparator {
    fn id(&self) -> &'static str {
        "fake-separator"
    }

    fn max_speakers(&self) -> u8 {
        4
    }

    fn stream(&self) -> macalla_core::Result<Box<dyn SeparatorStream>> {
        self.streams.fetch_add(1, Ordering::SeqCst);
        Ok(Box::new(FakeStream {
            script: Arc::clone(&self.script),
            stuck: Arc::clone(&self.stuck),
            feeds: Arc::clone(&self.feeds),
            finishes: Arc::clone(&self.finishes),
            takes: self.takes,
            fails_from: self.fails_from,
            fed: 0,
            began: 0,
        }))
    }

    fn separate(&self, samples: &[f32]) -> macalla_core::Result<Separation> {
        self.separates.fetch_add(1, Ordering::SeqCst);
        std::thread::sleep(self.takes);
        if self.fails_from.is_some() {
            return Err(failed());
        }
        let ms = samples.len() as u64 * 1_000 / u64::from(SAMPLE_RATE);
        Ok((self.script)(ms, true))
    }
}
