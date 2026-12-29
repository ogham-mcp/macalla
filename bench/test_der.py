# SPDX-License-Identifier: MIT
"""Tests for der.py. Standard library only.

Run from the repository root (the first form also works with -I):

    python3 -I bench/test_der.py
    python3 -I -m unittest discover -s bench -p 'test_der.py'

`python3 -I -m unittest bench/test_der.py` does not work: -I drops the
current directory from the import path, so the module `bench` is not found.
Without -I it does.
"""
import os
import sys
import unittest

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import der  # noqa: E402


def seg(spk, start, dur):
    return (spk, round(start * 1000), round((start + dur) * 1000))


def score(ref, hyp, **kw):
    kw.setdefault("collar", 0.0)
    return der.score(ref, hyp, **kw)


class DerTests(unittest.TestCase):
    def test_perfect_hypothesis_is_zero(self):
        ref = [seg("A", 0, 2), seg("B", 2.5, 3)]
        r = score(ref, list(ref))
        self.assertEqual(r["der"], 0.0)
        self.assertEqual(r["miss_s"], 0.0)
        self.assertEqual(r["false_alarm_s"], 0.0)
        self.assertEqual(r["confusion_s"], 0.0)
        self.assertAlmostEqual(r["total_ref_s"], 5.0)

    def test_all_speech_missed_is_100_percent_miss(self):
        ref = [seg("A", 0, 2), seg("B", 2, 2)]
        r = score(ref, [])
        self.assertAlmostEqual(r["miss_pct"], 100.0)
        self.assertAlmostEqual(r["der"], 100.0)
        self.assertEqual(r["false_alarm_s"], 0.0)
        self.assertEqual(r["confusion_s"], 0.0)

    def test_swapped_labels_have_no_confusion(self):
        ref = [seg("A", 0, 2), seg("B", 2, 3), seg("A", 5, 1)]
        hyp = [seg("X", 0, 2), seg("Y", 2, 3), seg("X", 5, 1)]
        r = score(ref, hyp)
        self.assertEqual(r["confusion_s"], 0.0)
        self.assertEqual(r["der"], 0.0)
        self.assertEqual(r["mapping"], {"X": "A", "Y": "B"})

    def test_mapping_is_not_greedy(self):
        # Overlap in seconds: H1-A 6, H1-B 5, H2-A 5, H2-B 0. Greedy takes the
        # largest cell (H1-A) and is left with H2-B: 6 s correct. The exact
        # assignment is H1-B plus H2-A: 10 s correct.
        ref = [seg("A", 0, 11), seg("B", 20, 5)]
        hyp = [seg("H1", 0, 6), seg("H1", 20, 5), seg("H2", 6, 5)]
        r = score(ref, hyp)
        self.assertEqual(r["mapping"], {"H1": "B", "H2": "A"})
        # correct = 5 (H1-B) + 5 (H2-A) = 10 of 16 s
        self.assertAlmostEqual(r["confusion_s"], 6.0)

    def test_merged_two_speaker_hypothesis(self):
        # Reference: A speaks 4 s, B speaks 6 s. Hypothesis: one speaker for
        # all 10 s. The mapping gives it B, so A's 4 s is confusion.
        ref = [seg("A", 0, 4), seg("B", 4, 6)]
        hyp = [seg("ALL", 0, 10)]
        r = score(ref, hyp)
        self.assertAlmostEqual(r["confusion_s"], 4.0)
        self.assertAlmostEqual(r["confusion_pct"], 40.0)
        self.assertEqual(r["miss_s"], 0.0)
        self.assertEqual(r["false_alarm_s"], 0.0)
        self.assertEqual(r["hyp_speakers"], 1)
        self.assertEqual(r["ref_speakers"], 2)

    def test_false_alarm(self):
        ref = [seg("A", 0, 2)]
        hyp = [seg("A", 0, 3)]
        r = score(ref, hyp)
        self.assertAlmostEqual(r["false_alarm_s"], 1.0)
        self.assertAlmostEqual(r["der"], 50.0)

    def test_collar_excludes_boundary_error(self):
        ref = [seg("A", 0, 2), seg("B", 2, 2)]
        # Hypothesis changes speaker 0.2 s late.
        hyp = [seg("A", 0, 2.2), seg("B", 2.2, 1.8)]
        no_collar = score(ref, hyp)
        self.assertAlmostEqual(no_collar["confusion_s"], 0.2)
        with_collar = score(ref, hyp, collar=0.25)
        self.assertEqual(with_collar["confusion_s"], 0.0)
        self.assertEqual(with_collar["der"], 0.0)
        # Scored speech shrinks by the collar zones: 0.25 each side of the
        # boundaries at 0, 2 and 4 s, restricted to where speech exists.
        self.assertLess(with_collar["total_ref_s"], no_collar["total_ref_s"])

    def test_collar_does_not_hide_errors_far_from_boundaries(self):
        ref = [seg("A", 0, 10)]
        hyp = [seg("A", 0, 4)]
        r = score(ref, hyp, collar=0.25)
        self.assertGreater(r["miss_s"], 5.0)

    def test_overlap_is_scored_per_speaker(self):
        # A and B talk together for 2 s. Reference speech is 2 + 2 = 4
        # speaker-seconds. The hypothesis finds only A: B is missed for 2 s.
        ref = [seg("A", 0, 2), seg("B", 0, 2)]
        hyp = [seg("A", 0, 2)]
        r = score(ref, hyp)
        self.assertAlmostEqual(r["total_ref_s"], 4.0)
        self.assertAlmostEqual(r["miss_s"], 2.0)
        self.assertAlmostEqual(r["miss_pct"], 50.0)
        self.assertEqual(r["confusion_s"], 0.0)

    def test_skip_overlap_drops_overlapped_frames(self):
        ref = [seg("A", 0, 4), seg("B", 3, 3)]
        hyp = [seg("A", 0, 4), seg("B", 3, 3)]
        r = score(ref, hyp, skip_overlap=True)
        self.assertAlmostEqual(r["total_ref_s"], 5.0)  # 6 s of speech, 1 s overlapped
        self.assertEqual(r["der"], 0.0)

    def test_overlapping_hypothesis_with_one_speaker_found(self):
        # Hypothesis names one speaker for an overlapped region: one of the
        # two reference speakers is missed, the other is correct.
        ref = [seg("A", 0, 2), seg("B", 0, 2)]
        hyp = [seg("A", 0, 2), seg("B", 0, 1)]
        r = score(ref, hyp)
        self.assertAlmostEqual(r["miss_s"], 1.0)
        self.assertEqual(r["confusion_s"], 0.0)

    def test_boundaries_with_nonzero_start(self):
        ref = [seg("A", 12.345, 1.0)]
        r = score(ref, list(ref), collar=0.25)
        self.assertEqual(r["der"], 0.0)


class ChangePointTests(unittest.TestCase):
    def test_changes_found_when_hypothesis_matches(self):
        ref = [seg("A", 0, 2), seg("B", 2.2, 2), seg("A", 4.4, 2)]
        hyp = [seg("X", 0, 2), seg("Y", 2.3, 2), seg("X", 4.5, 2)]
        c = der.change_points(ref, hyp, tolerance=0.5)
        self.assertEqual(c["ref_changes"], 2)
        self.assertEqual(c["missed"], 0)
        self.assertEqual(c["extra"], 0)

    def test_one_speaker_hypothesis_misses_every_change(self):
        ref = [seg("A", 0, 2), seg("B", 2.2, 2), seg("A", 4.4, 2)]
        hyp = [seg("ALL", 0, 6.4)]
        c = der.change_points(ref, hyp, tolerance=0.5)
        self.assertEqual(c["ref_changes"], 2)
        self.assertEqual(c["missed"], 2)

    def test_far_gap_is_not_a_change(self):
        # B starts 3 s after A ends: not a change point (over 0.5 s).
        ref = [seg("A", 0, 2), seg("B", 5, 2)]
        c = der.change_points(ref, ref, tolerance=0.5)
        self.assertEqual(c["ref_changes"], 0)

    def test_same_speaker_is_not_a_change(self):
        ref = [seg("A", 0, 2), seg("A", 2.2, 2)]
        c = der.change_points(ref, ref, tolerance=0.5)
        self.assertEqual(c["ref_changes"], 0)

    def test_hypothesis_change_outside_tolerance_is_missed(self):
        ref = [seg("A", 0, 2), seg("B", 2.2, 2)]
        hyp = [seg("X", 0, 3.5), seg("Y", 3.6, 2)]
        c = der.change_points(ref, hyp, tolerance=0.5)
        self.assertEqual(c["missed"], 1)
        self.assertEqual(c["extra"], 1)
        self.assertEqual(der.change_points(ref, hyp, tolerance=2.0)["missed"], 0)

    def test_small_overlap_counts_as_a_change(self):
        ref = [seg("A", 0, 2), seg("B", 1.7, 2)]
        c = der.change_points(ref, ref, tolerance=0.5)
        self.assertEqual(c["ref_changes"], 1)


class ParsingTests(unittest.TestCase):
    def test_parse_rttm(self):
        text = (
            "SPEAKER m 1 0.500 1.250 <NA> <NA> alice <NA> <NA>\n"
            "SPEAKER m 1 2.000 0.500 <NA> <NA> bob <NA> <NA>\n"
            "\n"
        )
        segs = der.parse_rttm(text)
        self.assertEqual(segs, [("alice", 500, 1750), ("bob", 2000, 2500)])

    def test_one_speaker_baseline_merges_all_speech(self):
        ref = [seg("A", 0, 2), seg("B", 1, 3)]
        hyp = der.one_speaker_baseline(ref)
        self.assertEqual(len({s for s, _, _ in hyp}), 1)
        r = score(ref, hyp)
        # 4 s of union covers 5 speaker-seconds; the one label takes one
        # speaker's seconds and the other is confusion or a miss.
        self.assertEqual(r["hyp_speakers"], 1)
        self.assertGreater(r["der"], 0.0)


if __name__ == "__main__":
    unittest.main()
