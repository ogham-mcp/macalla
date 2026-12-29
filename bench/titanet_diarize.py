#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Speaker separation with TitaNet embeddings and clustering, for comparison
with the transcribe.cpp diarizers. Runs under a virtualenv with sherpa-onnx
(Apache-2.0) and numpy; nothing here is part of the product.

    python -I bench/titanet_diarize.py --model <titanet.onnx> --wav <wav> \
        --out <hyp.rttm> [--id <file id>] [--threshold 0.5] [--threads 4]

Pipeline: an energy gate finds speech, every speech region is cut into
1.5 s windows with a 0.75 s hop, each window gets a TitaNet embedding, the
embeddings are clustered (sherpa-onnx FastClustering, cosine threshold), and
each 10 ms frame takes the label of the window whose centre is nearest.

The energy gate is only fair on these fixtures: their Others track is
digital silence between turns, so it finds speech almost exactly and the
missed-speech and false-alarm figures say nothing about TitaNet. Judge this
pipeline on confusion: separation within one meeting.

Embeddings are voiceprints. They live in memory for the length of one run
and are never written anywhere; only the speaker turns are.

Prints one JSON object: audio seconds, model load ms, run wall ms, RTF,
speakers found, windows.
"""
import argparse
import json
import time
import wave

import numpy as np
import sherpa_onnx

RATE = 16000
FRAME_S = 0.01
WIN_S = 1.5
HOP_S = 0.75
GATE_S = 0.03
GATE_DB = -50.0
MERGE_GAP_S = 0.3
MIN_REGION_S = 0.2


def read_wav(path):
    with wave.open(path) as w:
        if w.getframerate() != RATE or w.getnchannels() != 1 or w.getsampwidth() != 2:
            raise SystemExit(f"{path}: need 16 kHz mono 16-bit")
        pcm = np.frombuffer(w.readframes(w.getnframes()), dtype="<i2")
    return pcm.astype(np.float32) / 32768.0


def speech_regions(pcm):
    hop = int(GATE_S * RATE)
    n = len(pcm) // hop
    frames = pcm[: n * hop].reshape(n, hop)
    rms = np.sqrt(np.mean(frames * frames, axis=1) + 1e-12)
    active = 20 * np.log10(rms) > GATE_DB
    regions = []
    start = None
    for i, a in enumerate(active):
        if a and start is None:
            start = i
        elif not a and start is not None:
            regions.append([start * GATE_S, i * GATE_S])
            start = None
    if start is not None:
        regions.append([start * GATE_S, n * GATE_S])
    merged = []
    for r in regions:
        if merged and r[0] - merged[-1][1] < MERGE_GAP_S:
            merged[-1][1] = r[1]
        else:
            merged.append(r)
    return [r for r in merged if r[1] - r[0] >= MIN_REGION_S]


def windows(regions):
    out = []
    for s, e in regions:
        if e - s <= WIN_S:
            out.append((s, e))
            continue
        t = s
        while t + WIN_S < e:
            out.append((t, t + WIN_S))
            t += HOP_S
        out.append((e - WIN_S, e))
    return out


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--model", required=True)
    ap.add_argument("--wav", required=True)
    ap.add_argument("--out", required=True)
    ap.add_argument("--id")
    ap.add_argument("--threshold", type=float, default=0.5)
    ap.add_argument("--threads", type=int, default=4)
    args = ap.parse_args()

    pcm = read_wav(args.wav)
    audio_s = len(pcm) / RATE
    file_id = args.id or args.wav.rstrip("/").split("/")[-2]

    t0 = time.perf_counter()
    extractor = sherpa_onnx.SpeakerEmbeddingExtractor(
        sherpa_onnx.SpeakerEmbeddingExtractorConfig(
            model=args.model, num_threads=args.threads, provider="cpu"
        )
    )
    load_ms = (time.perf_counter() - t0) * 1000

    t0 = time.perf_counter()
    wins = windows(speech_regions(pcm))
    embs = []
    for s, e in wins:
        stream = extractor.create_stream()
        stream.accept_waveform(RATE, pcm[int(s * RATE) : int(e * RATE)])
        stream.input_finished()
        embs.append(extractor.compute(stream))
    labels = []
    if embs:
        clustering = sherpa_onnx.FastClustering(
            sherpa_onnx.FastClusteringConfig(num_clusters=-1, threshold=args.threshold)
        )
        labels = list(clustering(np.array(embs, dtype=np.float32)))
    del embs

    n_frames = int(audio_s / FRAME_S)
    frame_label = np.full(n_frames, -1, dtype=np.int64)
    best = np.full(n_frames, np.inf)
    for (s, e), lab in zip(wins, labels):
        centre = (s + e) / 2
        lo, hi = int(s / FRAME_S), min(n_frames, int(e / FRAME_S))
        idx = np.arange(lo, hi)
        dist = np.abs(idx * FRAME_S + FRAME_S / 2 - centre)
        take = dist < best[lo:hi]
        best[lo:hi][take] = dist[take]
        frame_label[lo:hi][take] = lab
    # Keep labels only inside the gated speech, not in window padding.
    gated = np.zeros(n_frames, dtype=bool)
    for s, e in speech_regions(pcm):
        gated[int(s / FRAME_S) : int(e / FRAME_S)] = True
    frame_label[~gated] = -1
    run_ms = (time.perf_counter() - t0) * 1000

    lines = []
    i = 0
    while i < n_frames:
        lab = frame_label[i]
        j = i
        while j < n_frames and frame_label[j] == lab:
            j += 1
        if lab >= 0:
            lines.append(
                f"SPEAKER {file_id} 1 {i * FRAME_S:.3f} {(j - i) * FRAME_S:.3f} "
                f"<NA> <NA> spk{lab + 1} <NA> <NA>\n"
            )
        i = j
    with open(args.out, "w") as f:
        f.writelines(lines)

    print(
        json.dumps(
            {
                "model": args.model.split("/")[-1],
                "arch": "titanet+fastclustering",
                "mode": "offline",
                "preset": f"threshold {args.threshold}",
                "file_id": file_id,
                "audio_s": audio_s,
                "load_ms": load_ms,
                "run_wall_ms": run_ms,
                "rtf": run_ms / 1000 / audio_s,
                "speakers_found": len(set(labels)),
                "windows": len(wins),
            }
        )
    )


if __name__ == "__main__":
    main()
