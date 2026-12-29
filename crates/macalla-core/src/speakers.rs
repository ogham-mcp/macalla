// SPDX-License-Identifier: MIT
//! The speaker-separation port, and the rule that puts a number on a
//! transcript span.
//!
//! A live meeting has two tracks: the microphone, which is always one person,
//! and the call audio, which is several. Separation runs on the call audio,
//! while the call runs and once more over a whole file, and says who spoke
//! when. It does not say who anyone is: only turns, `(slot, start, end)`.
//! No voiceprint or embedding crosses this port.
//!
//! An engine reports a cumulative snapshot: every feed returns every turn
//! since the stream began, plus how far the audio has been processed. A turn
//! that ends at `processed_ms` is still open. After the stream finishes all
//! turns are closed and equal a one-shot run over the same audio.
//!
//! [`assign`] is the policy: it turns an engine's slot ids into speaker
//! numbers (1, 2, 3 ... in the order first heard) and gives each transcript
//! span the number that overlaps it most. Numbers are data; the apps turn
//! them into words.
//!
//! No I/O here, and no model: a backend lives in `macalla-engines`.

use crate::Result;

/// One stretch of one speaker. `slot` is the engine's own id for the voice,
/// small and not meaningful across runs; use [`assign`] to get a number.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SpeakerTurn {
    pub slot: u8,
    pub start_ms: u64,
    pub end_ms: u64,
}

/// A cumulative snapshot: every turn since the stream began, and the audio
/// covered by final output. A turn ending at `processed_ms` is still open.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Separation {
    pub turns: Vec<SpeakerTurn>,
    pub processed_ms: u64,
}

/// An open separation session. Samples are 16 kHz mono f32
/// ([`crate::audio::SAMPLE_RATE`]).
///
/// Snapshots only grow: a turn in an earlier snapshot keeps its slot and start
/// in every later one (its end may extend while it is open), and new turns
/// start at or after the earlier snapshot's open turns. [`assign`] numbers
/// speakers stably only under this contract.
pub trait SeparatorStream: Send {
    /// Feed captured samples; returns the cumulative snapshot so far.
    fn feed(&mut self, samples: &[f32]) -> Result<Separation>;

    /// Close the stream; returns the final snapshot, all turns closed.
    fn finish(self: Box<Self>) -> Result<Separation>;
}

pub trait SpeakerSeparator: Send + Sync {
    fn id(&self) -> &'static str;

    /// The most speakers this backend tells apart (slots are below this).
    fn max_speakers(&self) -> u8;

    fn stream(&self) -> Result<Box<dyn SeparatorStream>>;

    /// A whole recording in one go. The default streams it in
    /// [`crate::stt::STREAM_CHUNK`] pieces, as live audio arrives, and
    /// finishes; a backend with a faster one-shot path overrides it.
    fn separate(&self, samples: &[f32]) -> Result<Separation> {
        let mut stream = self.stream()?;
        for chunk in samples.chunks(crate::stt::STREAM_CHUNK) {
            stream.feed(chunk)?;
        }
        stream.finish()
    }
}

/// For each transcript span `(start_ms, end_ms)`, the speaker number (1-based)
/// whose turns overlap it for the most milliseconds, or `None` when nothing
/// overlaps and the caller keeps the plain "Others" label.
///
/// Numbers follow each slot's earliest turn start across the whole
/// separation, first heard = 1, whatever the engine's slot ids are. A later
/// snapshot that only adds turns after earlier ones therefore never renumbers
/// anyone. Slots first heard at the same millisecond: lower slot id first.
/// Ties go to the lower number; an open turn counts with its current
/// end; zero-length or inverted turns and spans contribute nothing. One entry
/// per span, in order.
pub fn assign(spans: &[(u64, u64)], separation: &Separation) -> Vec<Option<u8>> {
    let turns: Vec<&SpeakerTurn> = separation
        .turns
        .iter()
        .filter(|t| t.end_ms > t.start_ms)
        .collect();

    // (earliest start, slot) per slot, sorted: index + 1 is the number.
    let mut firsts: Vec<(u64, u8)> = Vec::new();
    for t in &turns {
        match firsts.iter_mut().find(|(_, slot)| *slot == t.slot) {
            Some(entry) => entry.0 = entry.0.min(t.start_ms),
            None => firsts.push((t.start_ms, t.slot)),
        }
    }
    firsts.sort();
    // Each turn's speaker index, once, outside the per-span loop.
    let indexed: Vec<(usize, &SpeakerTurn)> = turns
        .iter()
        .filter_map(|&t| {
            firsts
                .iter()
                .position(|(_, s)| *s == t.slot)
                .map(|i| (i, t))
        })
        .collect();

    spans
        .iter()
        .map(|&(span_start, span_end)| {
            let mut totals = vec![0u64; firsts.len()];
            for &(i, t) in &indexed {
                totals[i] += span_end
                    .min(t.end_ms)
                    .saturating_sub(span_start.max(t.start_ms));
            }
            let mut best: Option<(usize, u64)> = None;
            for (i, &ms) in totals.iter().enumerate() {
                if ms > 0 && best.is_none_or(|(_, top)| ms > top) {
                    best = Some((i, ms));
                }
            }
            // Slots are u8, so a 256th number cannot occur in practice (the
            // engines in scope top out at 8); it would read as unassigned.
            best.and_then(|(i, _)| u8::try_from(i + 1).ok())
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    fn turn(slot: u8, start_ms: u64, end_ms: u64) -> SpeakerTurn {
        SpeakerTurn {
            slot,
            start_ms,
            end_ms,
        }
    }

    fn sep(turns: Vec<SpeakerTurn>, processed_ms: u64) -> Separation {
        Separation {
            turns,
            processed_ms,
        }
    }

    #[test]
    fn most_overlap_wins() {
        let s = sep(vec![turn(0, 0, 1000), turn(1, 1000, 3000)], 3000);
        // 300 ms with speaker 1, 700 ms with speaker 2.
        assert_eq!(assign(&[(700, 1700)], &s), vec![Some(2)]);
    }

    #[test]
    fn tie_goes_to_the_lower_number() {
        let s = sep(vec![turn(0, 0, 1000), turn(1, 1000, 2000)], 2000);
        assert_eq!(assign(&[(500, 1500)], &s), vec![Some(1)]);
    }

    #[test]
    fn no_overlap_is_none() {
        let s = sep(vec![turn(0, 0, 1000)], 1000);
        assert_eq!(assign(&[(1000, 2000), (5000, 6000)], &s), vec![None, None]);
        assert_eq!(assign(&[(0, 500)], &Separation::default()), vec![None]);
    }

    #[test]
    fn numbers_follow_first_heard_not_slot_ids() {
        let s = sep(vec![turn(5, 0, 1000), turn(2, 1000, 2000)], 2000);
        assert_eq!(
            assign(&[(0, 1000), (1000, 2000)], &s),
            vec![Some(1), Some(2)]
        );
    }

    #[test]
    fn equal_first_starts_number_the_lower_slot_first() {
        let s = sep(vec![turn(5, 0, 500), turn(2, 0, 500)], 500);
        // Same span for both: overlap ties, so the lower number (slot 2) wins.
        assert_eq!(assign(&[(0, 500)], &s), vec![Some(1)]);
        let s = sep(vec![turn(5, 0, 500), turn(2, 0, 300)], 500);
        // Slot 5 holds the most overlap in the tail and is number 2.
        assert_eq!(assign(&[(300, 500)], &s), vec![Some(2)]);
    }

    #[test]
    fn first_heard_uses_earliest_turn_even_if_listed_late() {
        // Slot 3 is listed second but started first.
        let s = sep(vec![turn(1, 500, 1000), turn(3, 0, 500)], 1000);
        assert_eq!(assign(&[(0, 500), (500, 1000)], &s), vec![Some(1), Some(2)]);
    }

    #[test]
    fn numbering_is_stable_as_the_stream_grows() {
        let early = sep(vec![turn(4, 0, 1000), turn(1, 1000, 2000)], 2000);
        let later = sep(
            vec![
                turn(4, 0, 1000),
                turn(1, 1000, 2000),
                turn(0, 2000, 3000),
                turn(4, 3000, 4000),
            ],
            4000,
        );
        let spans = [(0, 1000), (1000, 2000)];
        assert_eq!(assign(&spans, &early), assign(&spans, &later));
        assert_eq!(assign(&[(2000, 3000)], &later), vec![Some(3)]);
    }

    #[test]
    fn an_open_turn_counts_with_its_current_end() {
        // Ends at processed_ms: still open, still heard.
        let s = sep(vec![turn(0, 0, 1000), turn(1, 1000, 1800)], 1800);
        assert_eq!(assign(&[(1000, 1800)], &s), vec![Some(2)]);
    }

    #[test]
    fn zero_length_and_inverted_are_ignored() {
        // The zero-length turn would be first heard; it must not take number 1.
        let s = sep(
            vec![turn(7, 0, 0), turn(8, 900, 100), turn(0, 1000, 2000)],
            2000,
        );
        assert_eq!(assign(&[(0, 2000)], &s), vec![Some(1)]);
        // Empty and inverted spans overlap nothing.
        assert_eq!(assign(&[(1500, 1500), (1800, 1200)], &s), vec![None, None]);
    }

    #[test]
    fn one_entry_per_span_including_none() {
        let s = sep(vec![turn(0, 0, 1000)], 1000);
        assert!(assign(&[], &s).is_empty());
        assert_eq!(assign(&[(0, 10), (2000, 3000), (10, 20)], &s).len(), 3);
    }

    /// A separator that replays a canned result: each feed reveals the turns
    /// that start before the audio fed so far, `finish` returns everything.
    struct Fake {
        canned: Separation,
        total: Arc<AtomicUsize>,
        max_chunk: Arc<AtomicUsize>,
    }

    struct FakeStream {
        canned: Separation,
        fed: usize,
        total: Arc<AtomicUsize>,
        max_chunk: Arc<AtomicUsize>,
    }

    impl SeparatorStream for FakeStream {
        fn feed(&mut self, samples: &[f32]) -> Result<Separation> {
            self.fed += samples.len();
            self.total.fetch_add(samples.len(), Ordering::SeqCst);
            self.max_chunk.fetch_max(samples.len(), Ordering::SeqCst);
            let now = self.fed as u64 * 1000 / crate::audio::SAMPLE_RATE as u64;
            Ok(Separation {
                turns: self
                    .canned
                    .turns
                    .iter()
                    .filter(|t| t.start_ms < now)
                    .map(|t| SpeakerTurn {
                        end_ms: t.end_ms.min(now),
                        ..*t
                    })
                    .collect(),
                processed_ms: now.min(self.canned.processed_ms),
            })
        }

        fn finish(self: Box<Self>) -> Result<Separation> {
            Ok(self.canned)
        }
    }

    impl SpeakerSeparator for Fake {
        fn id(&self) -> &'static str {
            "fake"
        }
        fn max_speakers(&self) -> u8 {
            8
        }
        fn stream(&self) -> Result<Box<dyn SeparatorStream>> {
            Ok(Box::new(FakeStream {
                canned: self.canned.clone(),
                fed: 0,
                total: self.total.clone(),
                max_chunk: self.max_chunk.clone(),
            }))
        }
    }

    fn call() -> Fake {
        Fake {
            total: Arc::default(),
            max_chunk: Arc::default(),
            canned: sep(
                vec![turn(6, 0, 1500), turn(2, 1500, 2500), turn(6, 2500, 3000)],
                3000,
            ),
        }
    }

    #[test]
    fn default_separate_streams_in_chunks_and_returns_the_final_snapshot() {
        let samples = vec![0.0f32; crate::audio::SAMPLE_RATE as usize * 3];
        let fake = call();
        let got = fake.separate(&samples).unwrap();
        assert_eq!(got, fake.canned);
        assert_eq!(fake.total.load(Ordering::SeqCst), samples.len());
        let biggest = fake.max_chunk.load(Ordering::SeqCst);
        assert!(biggest > 0 && biggest <= crate::stt::STREAM_CHUNK);
    }

    #[test]
    fn a_stream_grows_and_assign_labels_three_spans() {
        let fake = call();
        let mut stream = fake.stream().unwrap();
        let chunk = vec![0.0f32; crate::stt::STREAM_CHUNK];
        let mut snapshots = Vec::new();
        for _ in 0..30 {
            snapshots.push(stream.feed(&chunk).unwrap());
        }
        // Mid-call the second speaker is not heard yet; the first is number 1.
        let mid = &snapshots[9]; // 1000 ms
        assert_eq!(assign(&[(0, 1000), (1600, 2000)], mid), vec![Some(1), None]);
        assert!(mid.turns.iter().all(|t| t.end_ms <= mid.processed_ms));

        let done = stream.finish().unwrap();
        let spans = [(0, 1400), (1600, 2400), (2600, 3000)];
        assert_eq!(assign(&spans, &done), vec![Some(1), Some(2), Some(1)]);
    }
}
