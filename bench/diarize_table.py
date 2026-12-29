#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Markdown tables from bench/diarize_scores.sh output. Standard library only.

    python3 -I bench/diarize_table.py [bench/out/diarization]

One table per model: scenario x renderer x run (mode and preset), with DER,
missed speech, false alarm and confusion (percent of reference speech),
speakers found against real, speaker changes missed, real-time factor, peak
resident memory, and the one-speaker baseline's DER for the same file. A run
taken while a CI job, cargo build or other model process started is marked
with an asterisk on its RTF. Runs that failed are listed under the table.
"""
import json
import re
import sys
from pathlib import Path

SCENARIOS = ["three-clean", "five-overlap", "two-similar"]
RENDERERS = ["say", "qwen3", "phonon"]


def load(out):
    rows = []
    for path in sorted(out.glob("*/results.jsonl")):
        for line in path.read_text().splitlines():
            if line.strip():
                rows.append(json.loads(line))
    return rows


def run_name(row):
    return f"{row['mode']} {row.get('preset', 'default')}"


def order(row):
    s = SCENARIOS.index(row["scenario"]) if row["scenario"] in SCENARIOS else 99
    r = RENDERERS.index(row["renderer"]) if row["renderer"] in RENDERERS else 99
    return (s, r)


def main():
    out = Path(sys.argv[1] if len(sys.argv) > 1 else "bench/out/diarization")
    rows = load(out)
    baseline = {
        (r["renderer"], r["scenario"]): r["der"]["der"] for r in rows if r["mode"] == "baseline"
    }
    models = []
    for r in rows:
        if r["mode"] != "baseline" and r["model"] not in models:
            models.append(r["model"])
    for model in models:
        mine = [r for r in rows if r["model"] == model]
        ok = [r for r in mine if "error" not in r]
        bad = [r for r in mine if "error" in r]
        print(f"### {model}\n")
        if ok:
            runs = []
            for r in ok:
                if run_name(r) not in runs:
                    runs.append(run_name(r))
            print(
                "| Scenario | Renderer | Run | DER % | Miss % | FA % | Conf % "
                "| Speakers | Changes missed | RTF | Peak RSS MB | 1-spk DER % |"
            )
            print("| --- | --- | --- | ---: | ---: | ---: | ---: | --- | --- | ---: | ---: | ---: |")
            for r in sorted(ok, key=lambda r: (order(r), runs.index(run_name(r)))):
                d = r["der"]
                c = d["changes"]
                rss = r.get("peak_rss_bytes")
                star = "*" if r.get("contended") else ""
                base = baseline.get((r["renderer"], r["scenario"]))
                print(
                    f"| {r['scenario']} | {r['renderer']} | {run_name(r)} "
                    f"| {d['der']:.2f} | {d['miss_pct']:.2f} | {d['false_alarm_pct']:.2f} "
                    f"| {d['confusion_pct']:.2f} | {d['hyp_speakers']}/{d['ref_speakers']} "
                    f"| {c['missed']}/{c['ref_changes']} | {r['rtf']:.4f}{star} "
                    f"| {'?' if rss is None else f'{rss / 1048576:.0f}'} "
                    f"| {'' if base is None else f'{base:.2f}'} |"
                )
            print()
            print("Mean DER per run over the nine files:\n")
            print("| Run | Mean DER % | Mean RTF | Max peak RSS MB |")
            print("| --- | ---: | ---: | ---: |")
            for name in runs:
                sel = [r for r in ok if run_name(r) == name]
                der = sum(r["der"]["der"] for r in sel) / len(sel)
                rtf = sum(r["rtf"] for r in sel) / len(sel)
                rss = max(r.get("peak_rss_bytes") or 0 for r in sel) / 1048576
                print(f"| {name} | {der:.2f} | {rtf:.4f} | {rss:.0f} |")
            print()
        if bad:
            # Directory names say where the models sat on one machine; drop them.
            errors = sorted({re.sub(r"/(?:[^/\s]+/)+", "", r["error"]).strip() for r in bad})
            runs = sorted({run_name(r) for r in bad})
            print(f"Failed ({len(bad)} runs: {', '.join(runs)}): " + "; ".join(errors) + "\n")


if __name__ == "__main__":
    main()
