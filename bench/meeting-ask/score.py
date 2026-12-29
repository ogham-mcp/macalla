#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
# Scores `macalla ask --json` on questions.json: for an answerable question, does
# a kept quote hold one of its expected phrases; for an unanswerable one, does
# the answer keep no point at all? Standard library only.
import argparse, json, re, shlex, subprocess, sys
from pathlib import Path

HERE = Path(__file__).resolve().parent


def norm(s):
    return " ".join(re.sub(r"[^a-z0-9]+", " ", s.lower()).split())


def spoken(vtt):
    """A VTT file's words, without the header, NOTE blocks, timings or voice tags."""
    words, in_note = [], False
    for line in vtt.read_text().splitlines():
        if not line.strip():
            in_note = False
            continue
        if line.startswith(("WEBVTT", "NOTE")):
            in_note = line.startswith("NOTE")
            continue
        if in_note or "-->" in line:
            continue
        words.append(re.sub(r"<[^>]*>", " ", line))
    return norm(" ".join(words))


def check(questions):
    """Every expected phrase is 2 to 4 words copied from its fixture; returns problems."""
    problems = []
    for q in questions:
        if q.get("expect_none") == bool(q.get("expect_any")):
            problems.append(f"{q['id']}: give exactly one of expect_any and expect_none")
            continue
        text = spoken(HERE / q["fixture"])
        for phrase in q.get("expect_any", []):
            if not 2 <= len(phrase.split()) <= 4:
                problems.append(f"{q['id']}: {phrase!r} is not 2 to 4 words")
            if norm(phrase) not in text:
                problems.append(f"{q['id']}: {phrase!r} is not in {q['fixture']}")
    return problems


def run(binary, fixture, question, extra):
    cmd = [binary, "ask", "--json", str(fixture), question] + extra
    p = subprocess.run(cmd, capture_output=True, text=True)
    if p.returncode != 0:
        raise RuntimeError(f"exit {p.returncode}: {p.stderr.strip()[-300:]}")
    out = p.stdout
    return json.loads(out[out.index("{"):])  # tolerate log lines before the object


def main():
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("--macalla", default="target/release/macalla")
    ap.add_argument("--extra-args", default="", help="provider flags, e.g. \"--endpoint URL --model NAME\"")
    ap.add_argument("--only", help="comma list of question ids")
    ap.add_argument("--out", help="write every answer as JSON here")
    ap.add_argument("--check", action="store_true", help="only check questions.json against the fixtures")
    a = ap.parse_args()
    questions = json.loads((HERE / "questions.json").read_text())
    problems = check(questions)
    if problems or a.check:
        print("\n".join(problems) or f"{len(questions)} questions, every phrase found in its fixture")
        sys.exit(1 if problems else 0)
    if a.only:
        wanted = set(a.only.split(","))
        questions = [q for q in questions if q["id"] in wanted]
    extra = shlex.split(a.extra_args)

    rows, results = [], {}
    found = expected = false_answers = unanswerable = errors = 0
    for q in questions:
        none = bool(q.get("expect_none"))
        if none:
            unanswerable += 1
        else:
            expected += 1
        try:
            data = run(a.macalla, HERE / q["fixture"], q["question"], extra)
        except Exception as ex:  # keep going; one bad run should not hide the rest
            errors += 1
            rows.append((q["id"], "error", "-", "-"))
            results[q["id"]] = {"error": str(ex)}
            print(f"{q['id']}: {ex}", file=sys.stderr)
            continue
        quotes = [norm(p["quote"]) for p in data.get("points", [])]
        if none:
            ok = not quotes
            false_answers += not ok
            result = "ok" if ok else "FALSE ANSWER"
        else:
            ok = any(norm(phrase) in q_ for phrase in q["expect_any"] for q_ in quotes)
            found += ok
            result = "found" if ok else "missing"
        rows.append((q["id"], data.get("verdict", "?"), len(quotes), result))
        results[q["id"]] = dict(question=q["question"], result=result, answer=data)

    hdr = ("question", "verdict", "points", "result")
    w = [max(len(str(r[i])) for r in rows + [hdr]) for i in range(4)]
    for r in [hdr] + rows:
        print("  ".join(str(c).ljust(w[i]) for i, c in enumerate(r)))
    print(f"\nfound {found}/{expected} answerable; false answers {false_answers}/{unanswerable} unanswerable; errors {errors}")
    if a.out:
        Path(a.out).write_text(json.dumps(results, indent=2))


if __name__ == "__main__":
    main()
