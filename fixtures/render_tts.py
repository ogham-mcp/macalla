# SPDX-License-Identifier: MIT
"""Render turns with an mlx-audio model. Runs under the TTS virtualenv's
python, not the system one: see fixtures/meetings/README.md.

    <venv>/bin/python -I fixtures/render_tts.py <job.json>

The job file is written by generate_meetings.py:

    {"renderer": "qwen3" | "phonon", "seed": 1234, "outdir": "...",
     "turns": [{"id": "t01", "voice": "ryan", "text": "..."}, ...]}

One model is loaded, every turn is rendered serially, one WAV per turn is
written (16-bit mono at the model's own rate), and the process exits. Each
turn is seeded with seed + its index, so a turn renders the same whatever
order or subset is rendered.
"""
import glob
import json
import os
import sys
import wave

import mlx.core as mx
import numpy as np

QWEN3_MODEL = "mlx-community/Qwen3-TTS-12Hz-0.6B-CustomVoice-8bit"
PHONON_MODEL = "gradium/phonon-31m-en"  # the 40m models are CC-BY-NC: never use them


def phonon_voice_files():
    """Map lower-case voice name -> embedding path from the phonon-voices
    snapshot in the Hugging Face cache."""
    root = os.path.expanduser("~/.cache/huggingface/hub")
    if os.environ.get("HF_HOME"):
        root = os.path.join(os.environ["HF_HOME"], "hub")
    snaps = glob.glob(os.path.join(root, "models--gradium--phonon-voices", "snapshots", "*"))
    if not snaps:
        raise SystemExit("gradium/phonon-voices is not in the Hugging Face cache")
    snap = sorted(snaps)[-1]
    out = {}
    with open(os.path.join(snap, "voices.jsonl"), encoding="utf-8") as f:
        for line in f:
            v = json.loads(line)
            out[v["name"].lower()] = os.path.join(snap, v["filename"])
    return out


def write_wav(path, audio, rate):
    pcm = np.clip(np.asarray(audio, dtype=np.float32), -1.0, 1.0)
    pcm = np.round(pcm * 32767.0).astype("<i2")
    with wave.open(path, "wb") as w:
        w.setnchannels(1)
        w.setsampwidth(2)
        w.setframerate(rate)
        w.writeframes(pcm.tobytes())


def main(job_path):
    with open(job_path, encoding="utf-8") as f:
        job = json.load(f)
    from mlx_audio.tts.utils import load_model

    if job["renderer"] == "qwen3":
        model = load_model(QWEN3_MODEL)
        known = [s.lower() for s in model.get_supported_speakers()]

        def voice_arg(name):
            if name.lower() not in known:
                raise SystemExit(f"qwen3 has no speaker {name!r}; it has {known}")
            return name.lower()

        extra = {"lang_code": "english"}
    elif job["renderer"] == "phonon":
        model = load_model(PHONON_MODEL)
        files = phonon_voice_files()

        def voice_arg(name):
            if name.lower() not in files:
                raise SystemExit(f"phonon-voices has no voice {name!r}")
            return files[name.lower()]

        extra = {}
    else:
        raise SystemExit(f"unknown renderer {job['renderer']!r}")

    os.makedirs(job["outdir"], exist_ok=True)
    for i, t in enumerate(job["turns"]):
        mx.random.seed(job["seed"] + i)
        opts = dict(extra)
        parts = [
            np.array(r.audio, dtype=np.float32).reshape(-1)
            for r in model.generate(
                text=t["text"], voice=voice_arg(t["voice"]), verbose=False, **opts
            )
        ]
        audio = np.concatenate(parts) if parts else np.zeros(0, dtype=np.float32)
        write_wav(os.path.join(job["outdir"], t["id"] + ".wav"), audio, model.sample_rate)
        print(f"{t['id']} {t['voice']} {len(audio) / model.sample_rate:.2f}s", file=sys.stderr)
    print(f"peak MLX memory {mx.get_peak_memory() / 1e9:.2f} GB", file=sys.stderr)


if __name__ == "__main__":
    main(sys.argv[1])
