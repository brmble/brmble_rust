#!/bin/bash
# Which way to send helps most when packets are lost: trial.sh HARNESS WORK [CELL...]
#
# HARNESS is the directory of the audio harness with its Python environment and its corpus. WORK holds the traces
# N5.json and N6.json from teams.py in WORK/traces, and gets the sound of one cell at a time, some 9 GB. The numbers go
# to WORK/results. THREADS is 4 by default. The speech is that of the calibration speakers. ONLY are the traces to take,
# and VISQOL those with a score by ViSQOL, which is slow. `-deep` behind a cell gives it deep concealment.
set -euo pipefail

HARNESS=$1
WORK=$2
shift 2
HERE=$(cd "$(dirname "$0")" && pwd)
ROOT=$HERE/../../..
OUT=$WORK/results
THREADS=${THREADS:-4}
PYTHON=$HARNESS/.venv/bin/python
[ -e "$PYTHON" ] || PYTHON=$HARNESS/.venv/Scripts/python.exe
export PYTHONPATH=${HARNESS_SOURCE:-$HARNESS/src} PYTHONDONTWRITEBYTECODE=1 TF_CPP_MIN_LOG_LEVEL=3
mkdir -p "$OUT" "$WORK/traces"

# BIN is a directory that has the programs already.
if [ -z "${BIN:-}" ]; then
    BIN=$ROOT/target/release
    cargo build --release --locked --manifest-path "$ROOT/Cargo.toml" -p brmble-testkit --bins
fi
# Other losses than those of the traces in the repository, which are for the gate.
for name in N1 N2 N3-2 N3-5 N3-10 N4; do
    "$BIN/brmble-netproxy" generate $name --seed 7 --dir "$WORK/traces" >/dev/null
done
TRACES=()
for name in ${ONLY:-N1 N2 N3-2 N3-5 N3-10 N4 N5 N6}; do
    TRACES+=("$WORK/traces/$name.json")
done
SPEECH=$WORK/trial-speech
"$PYTHON" "$HERE/speech.py" calibration 1440 "$SPEECH.wav" \
    6c681636387e3f312a401caa02f3384d1222e54545d532fe5c0748a4651a1701

# What each cell sends, and who listens.
cell() {
    local low="--coder low-delay" speech="--coder speech"
    case $1 in
    A72) echo brmble $low --bitrate 72000 ;;
    A43) echo brmble $low --bitrate 43000 ;;
    B72) echo brmble --bitrate 72000 $speech --fec 15 --copy-wait-ms 10 ;;
    B43) echo brmble --bitrate 43000 $speech --fec 15 --copy-wait-ms 10 ;;
    S72) echo brmble --bitrate 72000 $speech ;;
    S43) echo brmble --bitrate 43000 $speech ;;
    E72) echo brmble --bitrate 72000 $low --copies 2 --copy-wait-ms 20 ;;
    E43) echo brmble --bitrate 43000 $low --copies 2 --copy-wait-ms 20 ;;
    # Copies inside the 72 kb/s of now, and that voice for who has official Mumble.
    E34) echo brmble --bitrate 33600 $low --copies 2 --copy-wait-ms 20 ;;
    M34) echo mumble-tuned --bitrate 33600 $low ;;
    G43) echo brmble --bitrate 72000 $low --sender news ;;
    U43) echo brmble --bitrate 72000 $low --sender no-guard ;;
    E72w) echo brmble --bitrate 72000 $low --copies 2 --copy-wait-ms 20 --copy-wait-always ;;
    L72) echo brmble --bitrate 72000 $low --copies 1,2,3,4 --copy-wait-ms 40 ;;
    M72) echo mumble-tuned --bitrate 72000 $low ;;
    M43) echo mumble-tuned --bitrate 43000 $low ;;
    MB72) echo mumble-tuned --bitrate 72000 $speech --fec 15 ;;
    MB43) echo mumble-tuned --bitrate 43000 $speech --fec 15 ;;
    *) return 1 ;;
    esac
}

for name in "${@:-A72 M72 E72 B72 S72 E72w E43 A43 M43 B43 S43 MB72 MB43 L72}"; do
    for name in $name; do
        read -r receiver options <<<"$(cell "${name%-deep}")"
        [ "$name" = "${name%-deep}" ] || receiver+=-deep
        sound=$WORK/sound-$name
        mkdir -p "$sound"
        # shellcheck disable=SC2086 # The options are separate words.
        "$BIN/brmble-sim" --speech "$SPEECH.wav" --lead-ms 5 --threads 2 --voice-activity --minutes 48 --runs 2 \
            --receivers "$receiver" $options --json --out "$sound" "${TRACES[@]}" >"$OUT/$name.jsonl"
        if [ "${name%-deep}" != E72w ]; then
            "$PYTHON" "$HERE/score.py" "$SPEECH.json" "$sound" "$OUT/$name.jsonl" "$OUT/$name.part" \
                --workers "$THREADS" --visqol "${VISQOL:-N1}"
            mv "$OUT/$name.part" "$OUT/$name.csv"
        fi
        # Without loss two ways to conceal must sound the same.
        if compgen -G "$sound/N1.*.wav" >/dev/null; then
            cat "$sound"/N1.*.wav | sha256sum >"$OUT/$name.N1.sha256"
        fi
        rm "$sound"/*.wav "$sound"/*.log
        rmdir "$sound"
        echo "$name $(date +%H:%M)"
    done
done
