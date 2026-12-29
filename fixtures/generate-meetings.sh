#!/usr/bin/env bash
# SPDX-License-Identifier: MIT
#
# Regenerate the fabricated meetings and their ground truth.
#
#   ./fixtures/generate-meetings.sh                          # say, every scenario
#   ./fixtures/generate-meetings.sh three-clean              # say, one scenario
#   ./fixtures/generate-meetings.sh --renderer qwen3 [scenario...]
#   ./fixtures/generate-meetings.sh --renderer phonon --truth local [scenario...]
#
# Renderers: say (default; macOS voices, needs only say and afconvert), qwen3
# and phonon (mlx-audio models; set MEETINGS_TTS_PYTHON to the python of the
# virtualenv that has mlx-audio, see fixtures/meetings/README.md).
#
# Audio goes to fixtures/audio/meetings/ and is NOT committed (the repository
# keeps fixture audio out of git; the script reproduces it). The ground truth
# goes to fixtures/meetings/<scenario>/ (say) or fixtures/meetings/<scenario>/
# <renderer>/ (model renderers, when it reproduces byte for byte) and IS
# committed: it is rewritten on every run, so a voice-data change shows up in
# `git diff`. --truth local writes it beside the audio instead.
#
# Needs macOS: say, afconvert.

set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")"

if [ "$(uname)" != "Darwin" ]; then
  echo "generate-meetings.sh needs macOS (say, afconvert)" >&2
  exit 1
fi

renderer=say
truth=committed
while [ "$#" -gt 0 ]; do
  case "$1" in
    --renderer) renderer="$2"; shift 2 ;;
    --truth) truth="$2"; shift 2 ;;
    --) shift; break ;;
    -*) echo "unknown option $1" >&2; exit 1 ;;
    *) break ;;
  esac
done

if [ "$#" -gt 0 ]; then
  scenarios=("$@")
else
  scenarios=()
  for d in meetings/*/; do
    [ -f "${d}scenario.txt" ] && scenarios+=("$(basename "$d")")
  done
fi

for s in "${scenarios[@]}"; do
  python3 -I generate_meetings.py "$s" --renderer "$renderer" --truth "$truth"
done
