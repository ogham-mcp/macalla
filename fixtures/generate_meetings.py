# SPDX-License-Identifier: MIT
"""Render a scripted meeting to audio and write its ground truth.

Called by generate-meetings.sh. Standard library plus macOS `say` and
`afconvert`. For one scenario (fixtures/meetings/<name>/scenario.txt) it
writes:

  fixtures/audio/meetings/<name>/{others,you,mixed}.wav   16 kHz mono 16-bit
  fixtures/meetings/<name>/others.rttm                    ground truth, Others
  fixtures/meetings/<name>/meeting.vtt                    ground truth, both tracks

Renderers: `say` (default, macOS built-in voices) or `qwen3` / `phonon`
(mlx-audio models, run in a separate virtualenv by fixtures/render_tts.py).
Optional `voice|<renderer>|<speaker>|<voice>` lines in the scenario pick the
voice for the model renderers.

Timing rule: a turn's start is computed from the RENDERED length of the turn
it is anchored to, not from a guess. See fixtures/meetings/README.md.
"""
import argparse
import array
import json
import os
import subprocess
import sys
import tempfile
import wave

RATE = 16000
SEED = 1234  # base seed for the model renderers
# Samples at or below this magnitude (about -56 dBFS) count as digital
# silence when trimming the head and tail of a rendered turn.
SILENCE = 50
TAIL_PAD_S = 0.5

HERE = os.path.dirname(os.path.abspath(__file__))


def parse_scenario(path):
    title = ""
    speakers = {}
    voices = {}  # renderer -> speaker -> voice
    turns = []
    with open(path, encoding="utf-8") as f:
        for n, raw in enumerate(f, 1):
            line = raw.rstrip("\n")
            if not line.strip() or line.lstrip().startswith("#"):
                continue
            kind, _, rest = line.partition("|")
            if kind == "title":
                title = rest
            elif kind == "speaker":
                name, track, voice, rate = rest.split("|")
                if track not in ("you", "others"):
                    raise SystemExit(f"{path}:{n}: track must be you or others")
                speakers[name] = {"track": track, "voice": voice, "rate": int(rate)}
            elif kind == "voice":
                renderer, name, voice = rest.split("|")
                voices.setdefault(renderer, {})[name] = voice
            elif kind == "turn":
                tid, spk, timing, text = rest.split("|", 3)
                if spk not in speakers:
                    raise SystemExit(f"{path}:{n}: unknown speaker {spk}")
                opts = dict(kv.split("=", 1) for kv in timing.split(",") if kv)
                turns.append({"id": tid, "speaker": spk, "opts": opts, "text": text})
            else:
                raise SystemExit(f"{path}:{n}: unknown line kind {kind!r}")
    return title, speakers, voices, turns


def load_trim(wav):
    """Read a 16 kHz mono 16-bit WAV and trim digital silence at both ends."""
    with wave.open(wav, "rb") as w:
        assert w.getframerate() == RATE and w.getnchannels() == 1 and w.getsampwidth() == 2
        data = array.array("h")
        data.frombytes(w.readframes(w.getnframes()))
    if sys.byteorder == "big":
        data.byteswap()
    lo, hi = 0, len(data)
    while lo < hi and abs(data[lo]) <= SILENCE:
        lo += 1
    while hi > lo and abs(data[hi - 1]) <= SILENCE:
        hi -= 1
    return data[lo:hi]


def to_16k(src, dst):
    subprocess.run(
        ["afconvert", "-f", "WAVE", "-d", f"LEI16@{RATE}", "-c", "1", src, dst],
        check=True,
    )


def render_say(voice, rate, text, tmp, tag):
    aiff = os.path.join(tmp, tag + ".aiff")
    wav = os.path.join(tmp, tag + ".wav")
    subprocess.run(
        ["say", "-v", voice, "-r", str(rate), "-o", aiff, "-f", "-"],
        input=text.encode("utf-8"),
        check=True,
    )
    to_16k(aiff, wav)
    return load_trim(wav)


def render_model(renderer, turns, voices, speakers, tmp):
    """Render every turn with one model in one process of the TTS venv."""
    py = os.environ.get("MEETINGS_TTS_PYTHON")
    if not py or not os.path.exists(py):
        raise SystemExit(
            "set MEETINGS_TTS_PYTHON to the python of the mlx-audio virtualenv "
            "(see fixtures/meetings/README.md)"
        )
    mapping = voices.get(renderer, {})
    missing = sorted({t["speaker"] for t in turns} - set(mapping))
    if missing:
        raise SystemExit(f"scenario has no 'voice|{renderer}|...' line for {', '.join(missing)}")
    raw = os.path.join(tmp, "raw")
    job = {
        "renderer": renderer,
        "seed": SEED,
        "outdir": raw,
        "turns": [{"id": t["id"], "voice": mapping[t["speaker"]], "text": t["text"]} for t in turns],
    }
    job_path = os.path.join(tmp, "job.json")
    with open(job_path, "w", encoding="utf-8") as f:
        json.dump(job, f)
    subprocess.run([py, "-I", os.path.join(HERE, "render_tts.py"), job_path], check=True)
    for t in turns:
        wav = os.path.join(tmp, t["id"] + ".wav")
        to_16k(os.path.join(raw, t["id"] + ".wav"), wav)
        t["samples"] = load_trim(wav)


def place(turns):
    """Fill in start and end (in samples) for every turn."""
    by_id = {}
    for i, t in enumerate(turns):
        o = t["opts"]
        if "start" in o:
            start = round(float(o["start"]) * RATE)
        else:
            if i == 0:
                raise SystemExit("the first turn needs start=")
            ref = by_id[o["ref"]] if "ref" in o else turns[i - 1]
            anchor = o.get("anchor", "end")
            base = ref["end"] if anchor == "end" else ref["start"]
            start = base + round(float(o["gap"]) * RATE)
        if start < 0:
            raise SystemExit(f"turn {t['id']} starts before 0")
        t["start"] = start
        t["end"] = start + len(t["samples"])
        by_id[t["id"]] = t


def sum_track(turns, total):
    acc = [0] * total
    for t in turns:
        s = t["start"]
        for i, v in enumerate(t["samples"]):
            acc[s + i] += v
    return acc


def to_int16(acc):
    """Clamp to int16. Returns (samples, number clamped)."""
    clipped = sum(1 for v in acc if v > 32767 or v < -32768)
    out = array.array("h", (max(-32768, min(32767, v)) for v in acc))
    return out, clipped


def write_wav(path, data):
    os.makedirs(os.path.dirname(path), exist_ok=True)
    if sys.byteorder == "big":
        data = array.array("h", data)
        data.byteswap()
    with wave.open(path, "wb") as w:
        w.setnchannels(1)
        w.setsampwidth(2)
        w.setframerate(RATE)
        w.writeframes(data.tobytes())


def sec(samples):
    return samples / RATE


def vtt_time(samples):
    ms = round(samples * 1000 / RATE)
    h, ms = divmod(ms, 3600000)
    m, ms = divmod(ms, 60000)
    s, ms = divmod(ms, 1000)
    return f"{h:02d}:{m:02d}:{s:02d}.{ms:03d}"


def concurrency(turns):
    """Longest stretch (seconds) with 2 and with 3 or more voices at once."""
    events = []
    for t in turns:
        events.append((t["start"], 1))
        events.append((t["end"], -1))
    events.sort()
    level = 0
    last = 0
    two = three = 0
    for when, d in events:
        span = when - last
        if level == 2:
            two += span
        elif level >= 3:
            three += span
        level += d
        last = when
    return sec(two), sec(three)


def main(name, renderer="say", truth="committed"):
    sdir = os.path.join(HERE, "meetings", name)
    title, speakers, voices, turns = parse_scenario(os.path.join(sdir, "scenario.txt"))
    with tempfile.TemporaryDirectory() as tmp:
        if renderer == "say":
            for t in turns:
                sp = speakers[t["speaker"]]
                t["samples"] = render_say(sp["voice"], sp["rate"], t["text"], tmp, t["id"])
        else:
            render_model(renderer, turns, voices, speakers, tmp)
    place(turns)
    total = max(t["end"] for t in turns) + round(TAIL_PAD_S * RATE)

    others = [t for t in turns if speakers[t["speaker"]]["track"] == "others"]
    yours = [t for t in turns if speakers[t["speaker"]]["track"] == "you"]
    o_acc = sum_track(others, total)
    y_acc = sum_track(yours, total)
    m_acc = [a + b for a, b in zip(o_acc, y_acc)]
    top = max(max(abs(v) for v in acc) for acc in (o_acc, y_acc, m_acc))
    would_clip = sum(
        1 for acc in (o_acc, y_acc, m_acc) for v in acc if v > 32767 or v < -32768
    )
    # One factor for all three, so the You/Others balance survives the mix.
    scale = 1.0
    if top > 32767:
        scale = 32000.0 / top
        o_acc = [round(v * scale) for v in o_acc]
        y_acc = [round(v * scale) for v in y_acc]
    o_wav, o_n = to_int16(o_acc)
    y_wav, y_n = to_int16(y_acc)
    m_wav, m_n = to_int16([a + b for a, b in zip(o_acc, y_acc)])

    if renderer == "say":
        adir = os.path.join(HERE, "audio", "meetings", name)
        tdir = sdir
    else:
        adir = os.path.join(HERE, "audio", "meetings", renderer, name)
        # Ground truth that reproduces byte for byte is committed beside the
        # say one; otherwise it stays with the git-ignored audio it matches.
        tdir = os.path.join(sdir, renderer) if truth == "committed" else adir
    os.makedirs(tdir, exist_ok=True)
    write_wav(os.path.join(adir, "others.wav"), o_wav)
    write_wav(os.path.join(adir, "you.wav"), y_wav)
    write_wav(os.path.join(adir, "mixed.wav"), m_wav)

    # Ground truth: the rendered start and the measured, trimmed length.
    rttm = []
    for t in sorted(others, key=lambda t: (t["start"], t["id"])):
        rttm.append(
            f"SPEAKER {name} 1 {sec(t['start']):.3f} {sec(len(t['samples'])):.3f} "
            f"<NA> <NA> {t['speaker']} <NA> <NA>"
        )
    with open(os.path.join(tdir, "others.rttm"), "w", encoding="utf-8") as f:
        f.write("\n".join(rttm) + "\n")

    vtt = ["WEBVTT", ""]
    for t in sorted(turns, key=lambda t: (t["start"], t["id"])):
        vtt.append(f"{vtt_time(t['start'])} --> {vtt_time(t['end'])}")
        vtt.append(f"<v {t['speaker']}>{t['text']}")
        vtt.append("")
    with open(os.path.join(tdir, "meeting.vtt"), "w", encoding="utf-8") as f:
        f.write("\n".join(vtt))

    two, three = concurrency(others)
    if renderer == "say":
        used = sorted({s["voice"] for s in speakers.values() if s["track"] == "others"})
    else:
        used = sorted({voices[renderer][t["speaker"]] for t in others})
    print(f"{name} [{renderer}]: {title}")
    print(f"  length {sec(total):.1f} s, {len(turns)} turns "
          f"({len(others)} Others, {len(yours)} You), "
          f"{len({t['speaker'] for t in others})} Others speakers")
    print(f"  Others overlap: {two:.2f} s with two voices, {three:.2f} s with three or more")
    print(f"  peak before any scaling {top}; samples that would have clipped {would_clip}; "
          f"scale applied {scale:.3f} (1.000 means none)")
    print(f"  clipped samples after scaling: others {o_n}, you {y_n}, mixed {m_n}")
    print(f"  audio: {adir}")
    print(f"  voices (Others): {', '.join(used)}")
    print(f"  ground truth: {tdir}")


if __name__ == "__main__":
    ap = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    ap.add_argument("scenario")
    ap.add_argument("--renderer", choices=["say", "qwen3", "phonon"], default="say")
    ap.add_argument(
        "--truth",
        choices=["committed", "local"],
        default="committed",
        help="model renderers: write ground truth beside the committed say one, "
        "or beside the git-ignored audio",
    )
    args = ap.parse_args()
    main(args.scenario, args.renderer, args.truth)
