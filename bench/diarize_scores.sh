#!/usr/bin/env bash
# SPDX-License-Identifier: MIT
#
# Score speaker-separation models on the fabricated meetings: every model,
# scenario and renderer, offline and (where the model can) streaming, on the
# Others track only. See bench/diarization-results.md for the results.
#
#   ./bench/diarize_scores.sh <model.gguf> [<model.gguf> ...]
#
# Environment:
#   OUT        output directory (default bench/out/diarization, git-ignored)
#   CHUNK_MS   streaming piece size (default 1000)
#   RENDERERS  default "say qwen3 phonon"
#   SCENARIOS  default "three-clean five-overlap two-similar"
#   MODES      runs per model, each <mode>:<preset>; default
#              "offline:default stream:low". mode is offline (one run over
#              the whole file) or stream (fed in CHUNK_MS pieces, then
#              flushed); preset is default, very-high, high, low, very-low or
#              ultra-low, as the model family has them (see the runner).
#   BIN        a built diarize_rttm example; built here when unset
#   TITANET_PYTHON  python of a virtualenv with sherpa-onnx and numpy, for a
#              model ending in .onnx (TitaNet; see bench/titanet_diarize.py).
#              Its runs are offline only, and the preset is the clustering
#              threshold, e.g. MODES="offline:0.7".
#
# Needs the fixture audio (./fixtures/generate-meetings.sh, once per
# renderer) and the models, which are not in the repository.
#
# This Mac may also run CI jobs. Timings taken beside a CI job or another
# cargo build mean nothing, so before the build and before every run the
# script waits until none is running (see busy below), and it records in each run's JSON
# whether one started while the run was going.
#
# Writes, per run, <OUT>/<model>/<renderer>/<scenario>.<mode>-<preset>.{rttm,json,der.json,time.txt},
# and one line per run to <OUT>/<model>/results.jsonl (rewritten for each
# model named); the one-speaker baseline goes to <OUT>/baseline/results.jsonl.
# bench/diarize_table.py turns those into tables. A model that will not load
# or cannot stream gets a line saying so, and the script goes on.
# Only speaker turns are written: the runner never sees an embedding.

set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.."
export PATH="$HOME/.cargo/bin:$PATH"

if [ "$#" -eq 0 ]; then
  echo "usage: $0 <model.gguf> [<model.gguf> ...]" >&2
  exit 2
fi

OUT=${OUT:-bench/out/diarization}
CHUNK_MS=${CHUNK_MS:-1000}
RENDERERS=${RENDERERS:-"say qwen3 phonon"}
SCENARIOS=${SCENARIOS:-"three-clean five-overlap two-similar"}
MODES=${MODES:-"offline:default stream:low"}

# A CI job, a cargo build, or another model loaded (an Ollama or llama.cpp
# runner, a TTS render): any of them spoils a timing.
busy() {
  pgrep -f '[R]unner.Worker' >/dev/null || pgrep -x cargo >/dev/null ||
    pgrep -f '[o]llama runner|[l]lama-server|[r]ender_tts.py' >/dev/null
}

wait_idle() {
  local waited=0
  while busy; do
    if [ "$waited" -ge 1800 ]; then
      echo "a CI job, cargo build or model process is still running after 30 min; stopping" >&2
      exit 1
    fi
    [ "$waited" -eq 0 ] && echo "waiting for a CI job, cargo build or model process to finish..." >&2
    sleep 60
    waited=$((waited + 60))
  done
}

needs_bin=""
for model in "$@"; do
  case "$model" in *.gguf) needs_bin=1 ;; esac
done
if [ -z "${BIN:-}" ] && [ -n "$needs_bin" ]; then
  wait_idle
  cargo build --release -p macalla-engines --features engine-transcribe --example diarize_rttm
  BIN=target/release/examples/diarize_rttm
fi

audio_for() { # renderer scenario
  if [ "$1" = say ]; then
    echo "fixtures/audio/meetings/$2/others.wav"
  else
    echo "fixtures/audio/meetings/$1/$2/others.wav"
  fi
}

ref_for() { # renderer scenario
  if [ "$1" = say ]; then
    echo "fixtures/meetings/$2/others.rttm"
  else
    echo "fixtures/meetings/$2/$1/others.rttm"
  fi
}

mkdir -p "$OUT/baseline"
results="$OUT/baseline/results.jsonl"
: > "$results"

# The one-speaker baseline: no model, so no timing.
for r in $RENDERERS; do
  for s in $SCENARIOS; do
    mkdir -p "$OUT/baseline/$r"
    python3 -I bench/der.py "$(ref_for "$r" "$s")" --baseline one-speaker --json \
      > "$OUT/baseline/$r/$s.der.json"
    python3 -I - "$OUT/baseline/$r/$s.der.json" "$r" "$s" >> "$results" <<'EOF'
import json, sys
der = json.load(open(sys.argv[1]))
print(json.dumps({"model": "one-speaker baseline", "renderer": sys.argv[2],
                  "scenario": sys.argv[3], "mode": "baseline", "der": der}))
EOF
  done
done

for model in "$@"; do
  name=$(basename "$model")
  name=${name%.*}
  mkdir -p "$OUT/$name"
  results="$OUT/$name/results.jsonl"
  : > "$results"
  failed=""
  for r in $RENDERERS; do
    for s in $SCENARIOS; do
      wav=$(audio_for "$r" "$s")
      ref=$(ref_for "$r" "$s")
      if [ ! -f "$wav" ]; then
        echo "missing $wav: run ./fixtures/generate-meetings.sh --renderer $r $s" >&2
        exit 1
      fi
      dir="$OUT/$name/$r"
      mkdir -p "$dir"
      for item in $MODES; do
        mode=${item%%:*}
        preset=${item#*:}
        [ -n "$failed" ] && break
        base="$dir/$s.$mode-$preset"
        case "$model" in
          *.onnx)
            cmd=("${TITANET_PYTHON:?set TITANET_PYTHON for a TitaNet model}" -I bench/titanet_diarize.py)
            flags=(--threshold "$preset")
            ;;
          *)
            cmd=("$BIN" --verbose)
            flags=(--preset "$preset")
            [ "$mode" = stream ] && flags+=(--stream --chunk-ms "$CHUNK_MS")
            ;;
        esac
        wait_idle
        echo "$name $r $s $mode $preset" >&2
        if ! /usr/bin/time -l "${cmd[@]}" --model "$model" --wav "$wav" --out "$base.rttm" \
            --id "$s" "${flags[@]}" > "$base.json" 2> "$base.time.txt"; then
          # The library's own reason, without the Metal device chatter.
          why=$(grep -v '^ggml_' "$base.time.txt" | grep -v '^ *[0-9]' | grep . | tail -3 | tr '\n' ' ')
          echo "  failed: $why" >&2
          rm -f "$base.json" "$base.rttm"
          python3 -I -c 'import json,sys; print(json.dumps(dict(zip(["model","renderer","scenario","mode","preset","error"], sys.argv[1:]))))' \
            "$(basename "$model")" "$r" "$s" "$mode" "$preset" "$why" >> "$results"
          # A model that will not load fails the same way on every file.
          grep -q 'ModelLoad' "$base.time.txt" && failed=1
          continue
        fi
        contended=false
        busy && contended=true
        python3 -I bench/der.py "$ref" "$base.rttm" --json > "$base.der.json"
        python3 -I - "$base.json" "$base.der.json" "$base.time.txt" "$r" "$s" "$contended" \
          >> "$results" <<'EOF'
import json, re, sys
run = json.load(open(sys.argv[1]))
der = json.load(open(sys.argv[2]))
m = re.search(r"(\d+)\s+maximum resident set size", open(sys.argv[3]).read())
run["peak_rss_bytes"] = int(m.group(1)) if m else None
run.update(renderer=sys.argv[4], scenario=sys.argv[5], der=der,
           contended=sys.argv[6] == "true")
print(json.dumps(run))
EOF
      done
    done
  done
done

echo "wrote $OUT/*/results.jsonl" >&2
