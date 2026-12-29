#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Diarization error rate for RTTM files. Standard library only.

    python3 -I bench/der.py <reference.rttm> <hypothesis.rttm>
        [--collar 0.25] [--skip-overlap] [--tolerance 0.5] [--json]
    python3 -I bench/der.py <reference.rttm> --baseline one-speaker

Definition (the usual NIST one, as in md-eval and dscore):

* Frame level, 10 ms. A frame is active for a speaker when its centre falls
  inside one of that speaker's segments.
* Overlap is counted per speaker. For each frame, with R reference speakers
  and H hypothesis speakers speaking, and C of those correct under the
  mapping: miss = max(0, R - H), false alarm = max(0, H - R), confusion =
  min(R, H) - C. Each is summed over frames and divided by the total
  reference speech (the sum of R, in speaker-seconds).
* Hypothesis labels are mapped to reference labels one to one, so that the
  total number of correctly attributed speaker-frames is as large as it can
  be. The assignment is exact: the Hungarian algorithm (Kuhn-Munkres), not a
  greedy pass. Unmapped hypothesis speakers count as confusion or false alarm.
* The collar removes frames within +/- collar seconds of every reference
  segment boundary from both reference and hypothesis, as dscore does.
  --skip-overlap also removes frames where two or more reference speakers
  talk.

Extra figures: the number of distinct speakers in the hypothesis against the
reference, and missed speaker changes. A reference change point is the
midpoint where one speaker's segment ends and a different speaker's segment
starts within 0.5 s (a short gap or a short overlap). The hypothesis gets the
same definition, labels ignored. A reference change point is found if an
unused hypothesis change point lies within --tolerance seconds of it.
"""
import argparse
import json
import sys

FRAME_MS = 10
CHANGE_WINDOW_MS = 500


# --- parsing -----------------------------------------------------------------


def parse_rttm(text):
    """Return [(speaker, start_ms, end_ms)] from RTTM text."""
    segs = []
    for line in text.splitlines():
        parts = line.split()
        if not parts or parts[0] != "SPEAKER":
            continue
        start = round(float(parts[3]) * 1000)
        dur = round(float(parts[4]) * 1000)
        segs.append((parts[7], start, start + dur))
    return segs


def one_speaker_baseline(ref):
    """A hypothesis that hears one speaker for all the speech: the union of
    the reference segments, merged, under a single label."""
    merged = []
    for _, s, e in sorted(ref, key=lambda x: (x[1], x[2])):
        if merged and s <= merged[-1][1]:
            merged[-1][1] = max(merged[-1][1], e)
        else:
            merged.append([s, e])
    return [("ALL", s, e) for s, e in merged]


# --- frames -------------------------------------------------------------------


def _ceil_div(a, b):
    return -((-a) // b)


def _frames(start_ms, end_ms):
    """Frame indices whose centre (10*i + 5 ms) lies in [start_ms, end_ms)."""
    lo = _ceil_div(start_ms - FRAME_MS // 2, FRAME_MS)
    hi = _ceil_div(end_ms - FRAME_MS // 2, FRAME_MS)
    return range(max(lo, 0), max(hi, 0))


def _by_frame(segs):
    out = {}
    for spk, s, e in segs:
        for f in _frames(s, e):
            out.setdefault(f, set()).add(spk)
    return out


# --- exact assignment ---------------------------------------------------------


def hungarian(cost):
    """Minimum-cost assignment on a square integer matrix. Returns, for each
    row, the column it is assigned to. O(n^3), exact."""
    n = len(cost)
    inf = float("inf")
    u = [0] * (n + 1)
    v = [0] * (n + 1)
    p = [0] * (n + 1)
    way = [0] * (n + 1)
    for i in range(1, n + 1):
        p[0] = i
        j0 = 0
        minv = [inf] * (n + 1)
        used = [False] * (n + 1)
        while True:
            used[j0] = True
            i0 = p[j0]
            delta = inf
            j1 = 0
            for j in range(1, n + 1):
                if not used[j]:
                    cur = cost[i0 - 1][j - 1] - u[i0] - v[j]
                    if cur < minv[j]:
                        minv[j] = cur
                        way[j] = j0
                    if minv[j] < delta:
                        delta = minv[j]
                        j1 = j
            for j in range(n + 1):
                if used[j]:
                    u[p[j]] += delta
                    v[j] -= delta
                else:
                    minv[j] -= delta
            j0 = j1
            if p[j0] == 0:
                break
        while True:
            j1 = way[j0]
            p[j0] = p[j1]
            j0 = j1
            if j0 == 0:
                break
    row_to_col = [0] * n
    for j in range(1, n + 1):
        row_to_col[p[j] - 1] = j - 1
    return row_to_col


def best_mapping(overlap, ref_spks, hyp_spks):
    """Map hypothesis speakers to reference speakers, maximising total
    overlap. `overlap[(ref, hyp)]` is in frames. Returns {hyp: ref}."""
    n = max(len(ref_spks), len(hyp_spks))
    if n == 0:
        return {}
    cost = [[0] * n for _ in range(n)]
    for i, r in enumerate(ref_spks):
        for j, h in enumerate(hyp_spks):
            cost[i][j] = -overlap.get((r, h), 0)
    assign = hungarian(cost)
    mapping = {}
    for i, j in enumerate(assign):
        if i < len(ref_spks) and j < len(hyp_spks) and overlap.get((ref_spks[i], hyp_spks[j]), 0) > 0:
            mapping[hyp_spks[j]] = ref_spks[i]
    return mapping


# --- scoring ------------------------------------------------------------------


def score(ref, hyp, collar=0.25, skip_overlap=False):
    ref_f = _by_frame(ref)
    hyp_f = _by_frame(hyp)

    excluded = set()
    collar_ms = round(collar * 1000)
    if collar_ms > 0:
        for _, s, e in ref:
            for b in (s, e):
                excluded.update(_frames(b - collar_ms, b + collar_ms))
    if skip_overlap:
        excluded.update(f for f, spks in ref_f.items() if len(spks) > 1)

    ref_spks = sorted({s for s, _, _ in ref})
    hyp_spks = sorted({s for s, _, _ in hyp})

    frames = (set(ref_f) | set(hyp_f)) - excluded
    overlap = {}
    for f in frames:
        for r in ref_f.get(f, ()):
            for h in hyp_f.get(f, ()):
                overlap[(r, h)] = overlap.get((r, h), 0) + 1
    mapping = best_mapping(overlap, ref_spks, hyp_spks)

    total = miss = fa = conf = 0
    for f in frames:
        rs = ref_f.get(f, set())
        hs = hyp_f.get(f, set())
        nr, nh = len(rs), len(hs)
        correct = sum(1 for h in hs if mapping.get(h) in rs)
        total += nr
        miss += max(0, nr - nh)
        fa += max(0, nh - nr)
        conf += min(nr, nh) - correct

    sec = FRAME_MS / 1000.0

    def pct(x):
        return 100.0 * x / total if total else 0.0

    return {
        "collar": collar,
        "skip_overlap": skip_overlap,
        "total_ref_s": round(total * sec, 3),
        "miss_s": round(miss * sec, 3),
        "false_alarm_s": round(fa * sec, 3),
        "confusion_s": round(conf * sec, 3),
        "miss_pct": pct(miss),
        "false_alarm_pct": pct(fa),
        "confusion_pct": pct(conf),
        "der": pct(miss + fa + conf),
        "ref_speakers": len(ref_spks),
        "hyp_speakers": len(hyp_spks),
        "mapping": mapping,
    }


# --- speaker changes ------------------------------------------------------------


def _change_times(segs):
    """Midpoints (ms) where a segment ends and a different speaker's starts
    within CHANGE_WINDOW_MS, as a gap or an overlap."""
    times = []
    for a_spk, _, a_end in segs:
        for b_spk, b_start, _ in segs:
            if a_spk != b_spk and abs(b_start - a_end) <= CHANGE_WINDOW_MS:
                times.append((a_end + b_start) / 2.0)
    return sorted(times)


def change_points(ref, hyp, tolerance=0.5):
    ref_t = _change_times(ref)
    hyp_t = _change_times(hyp)
    tol_ms = tolerance * 1000
    used = set()
    found = 0
    for t in ref_t:
        best = None
        for i, h in enumerate(hyp_t):
            if i in used or abs(h - t) > tol_ms:
                continue
            if best is None or abs(h - t) < abs(hyp_t[best] - t):
                best = i
        if best is not None:
            used.add(best)
            found += 1
    return {
        "ref_changes": len(ref_t),
        "hyp_changes": len(hyp_t),
        "found": found,
        "missed": len(ref_t) - found,
        "extra": len(hyp_t) - found,
        "tolerance": tolerance,
    }


# --- command line ---------------------------------------------------------------


def _report(r, c):
    lines = [
        f"reference speech   {r['total_ref_s']:9.2f} s  (collar {r['collar']} s"
        + (", overlap skipped" if r["skip_overlap"] else "")
        + ")",
        f"missed speech      {r['miss_s']:9.2f} s  {r['miss_pct']:6.2f} %",
        f"false alarm        {r['false_alarm_s']:9.2f} s  {r['false_alarm_pct']:6.2f} %",
        f"speaker confusion  {r['confusion_s']:9.2f} s  {r['confusion_pct']:6.2f} %",
        f"DER                {'':9}    {r['der']:6.2f} %",
        f"speakers           found {r['hyp_speakers']}, real {r['ref_speakers']}",
        f"speaker changes    {c['missed']} of {c['ref_changes']} missed"
        f" (tolerance {c['tolerance']} s), {c['extra']} extra",
    ]
    return "\n".join(lines)


def main(argv=None):
    ap = argparse.ArgumentParser(description="Diarization error rate for RTTM files.")
    ap.add_argument("reference")
    ap.add_argument("hypothesis", nargs="?")
    ap.add_argument("--collar", type=float, default=0.25)
    ap.add_argument("--skip-overlap", action="store_true")
    ap.add_argument("--tolerance", type=float, default=0.5, help="change-point tolerance, seconds")
    ap.add_argument("--baseline", choices=["one-speaker"], help="score a generated hypothesis instead of a file")
    ap.add_argument("--json", action="store_true")
    args = ap.parse_args(argv)

    with open(args.reference, encoding="utf-8") as f:
        ref = parse_rttm(f.read())
    if args.baseline:
        hyp = one_speaker_baseline(ref)
    elif args.hypothesis:
        with open(args.hypothesis, encoding="utf-8") as f:
            hyp = parse_rttm(f.read())
    else:
        ap.error("give a hypothesis RTTM or --baseline")
    if not ref:
        ap.error("the reference has no SPEAKER lines")

    r = score(ref, hyp, collar=args.collar, skip_overlap=args.skip_overlap)
    c = change_points(ref, hyp, tolerance=args.tolerance)
    if args.json:
        print(json.dumps({**r, "changes": c}, indent=2, sort_keys=True))
    else:
        print(_report(r, c))
    return 0


if __name__ == "__main__":
    sys.exit(main())
