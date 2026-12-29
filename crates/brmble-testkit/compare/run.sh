#!/bin/bash
# Repeats the whole comparison: run.sh HARNESS WORK [STEP...]
#
# HARNESS is the directory of the audio harness with its Python environment and its corpus. WORK gets the sound,
# some 20 GB. The numbers go to results/ next to this script. THREADS is 8 by default. Without steps it does all:
# speech calls starts reorder clips.
set -euo pipefail

HARNESS=$1
WORK=$2
shift 2
HERE=$(cd "$(dirname "$0")" && pwd)
ROOT=$HERE/../../..
OUT=$HERE/results
THREADS=${THREADS:-8}
PYTHON=$HARNESS/.venv/bin/python
[ -e "$PYTHON" ] || PYTHON=$HARNESS/.venv/Scripts/python.exe
export PYTHONPATH=$HARNESS/src PYTHONDONTWRITEBYTECODE=1 TF_CPP_MIN_LOG_LEVEL=3
mkdir -p "$OUT" "$WORK"

cargo build --release --locked --manifest-path "$ROOT/Cargo.toml" -p brmble-testkit --bin brmble-sim
RECEIVERS=brmble,mumble-tuned,brmble-20,mumble-default,neteq
TRACES=("$ROOT"/traces/{N0,N1,N2,N3-2,N3-5,N3-10,N4,N8}.json)

sim() {
    "$ROOT/target/release/brmble-sim" --speech "$WORK/speech.wav" --lead-ms 5 --threads "$THREADS" --json "$@"
}

for step in "${@:-speech calls starts reorder clips}"; do
    for step in $step; do
        case $step in
        speech)
            "$PYTHON" "$HERE/speech.py" evaluation 720 "$WORK/speech.wav"
            cp "$WORK/speech.json" "$OUT/speech.json"
            ;;
        calls) # An hour of each trace in 5 calls, with and without voice activity.
            sim --receivers $RECEIVERS --voice-activity "${TRACES[@]}" >"$OUT/calls.jsonl"
            sim --receivers $RECEIVERS "${TRACES[@]}" >>"$OUT/calls.jsonl"
            ;;
        starts) # The start of speech, for callbacks of several sizes and 10 phases of each.
            : >"$OUT/starts.jsonl"
            for block in 128 240 480 512 960; do
                sim --receivers $RECEIVERS --voice-activity --runs 10 --block $block \
                    "$ROOT/traces/N0.json" >>"$OUT/starts.jsonl"
            done
            ;;
        reorder) # Another price for late packets while packets overtake each other.
            : >"$OUT/reorder.jsonl"
            for cost in 10 20 30 40; do
                for voice in "" --voice-activity; do
                    sim --receivers brmble --set reorder-cost=$cost $voice "${TRACES[@]}" |
                        sed "s/^{/{\"reorder_cost_ms\":$cost,/" >>"$OUT/reorder.jsonl"
                done
            done
            ;;
        clips) # The scores: 24 minutes of each trace in 2 calls that say the same.
            mkdir -p "$WORK/sound"
            THREADS=2 sim --receivers $RECEIVERS --voice-activity --minutes 24 --runs 2 --out "$WORK/sound" \
                "${TRACES[@]:1}" >"$WORK/scored.jsonl"
            "$PYTHON" "$HERE/score.py" "$WORK/speech.json" "$WORK/sound" "$WORK/scored.jsonl" "$OUT/clips.csv" \
                --workers $((THREADS - 1)) --visqol N1
            ;;
        *)
            echo "unknown step: $step" >&2
            exit 1
            ;;
        esac
    done
done
"$PYTHON" "$HERE/tables.py" "$OUT"
