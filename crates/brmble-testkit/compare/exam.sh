#!/bin/bash
# The second exam for copies inside 72 kb/s, by the rules in README.md: exam.sh HARNESS WORK [CELL...]
#
# HARNESS and WORK are as for trial.sh. WORK/traces has the losses from exam_traces.py and nothing else. The cells are
# A72 (what the program sends), X34 (copies while the server says that much gets lost), M72 (tuned Mumble that hears
# A72), MX34 (the same that hears X34), and `line`, for a line that is full. ONLY are the
# traces to take, by default all, so that more computers can share the work. The numbers go to WORK/results and
# WORK/frames, which exam.py reads.
set -euo pipefail

HARNESS=$1
WORK=$2
shift 2
HERE=$(cd "$(dirname "$0")" && pwd)
BIN=${BIN:-$HERE/../../../target/release}
OUT=$WORK/results
SPEECH=$WORK/exam-speech
THREADS=${THREADS:-4}
# The length of the speech. Less is only for a test of these scripts.
MINUTES=${MINUTES:-14}
PYTHON=$HARNESS/.venv/bin/python
[ -e "$PYTHON" ] || PYTHON=$HARNESS/.venv/Scripts/python.exe
export PYTHONPATH=${HARNESS_SOURCE:-$HARNESS/src} PYTHONDONTWRITEBYTECODE=1 TF_CPP_MIN_LOG_LEVEL=3
mkdir -p "$OUT" "$WORK/frames"

# How many calls as long as the speech fit in the losses of a trace. The others have one for each seed.
calls() {
    case $1 in
    N5) echo 5 ;;
    N6) echo 3 ;;
    *) echo 1 ;;
    esac
}

sim() {
    "$BIN/brmble-sim" --speech "$SPEECH.wav" --lead-ms 5 --coder low-delay --bitrate 72000 --json "$@"
}

full_line() {
    local talkers share pauses cell n1=$WORK/traces/N1-101.json n4=$WORK/traces/N4-101.json
    for cell in never switch; do
        for pauses in "--voice-activity" ""; do
            for talkers in 1 4; do
                for share in 80 100; do
                    # shellcheck disable=SC2086 # Nothing, or one word.
                    sim --receivers brmble --sender $cell --own-clocks $pauses --talkers $talkers --minutes $((2 * MINUTES)) \
                        --runs 2 --line-kbps $((102 * talkers * share / 100)) "$n1" | grep -v '"run":null' |
                        sed "s/^{/{\"line\":\"server\",\"cell\":\"$cell\",\"talkers\":$talkers,\"share\":$share,/"
                done
            done
            # One of four has a bad network, and the listener has a line for exactly four voices.
            # shellcheck disable=SC2086
            sim --receivers brmble --sender $cell --own-clocks $pauses --talkers 4 --minutes $((2 * MINUTES)) --runs 2 \
                --line-at listener --line-kbps 408 --bad 1 --good "$n1" "$n4" | grep -v '"run":null' |
                sed "s/^{/{\"line\":\"listener\",\"cell\":\"$cell\",\"talkers\":4,\"share\":100,/"
        done
    done
}

for cell in "${@:-A72 X34 M72 MX34 line}"; do
    for cell in $cell; do
        if [ "$cell" = line ]; then
            full_line >"$OUT/line.part"
            mv "$OUT/line.part" "$OUT/line.jsonl"
            continue
        fi
        sender=never
        [ "${cell%X34}" = "$cell" ] || sender=switch
        receiver=brmble visqol=N1-101
        if [ "${cell#M}" != "$cell" ]; then
            receiver=mumble-tuned visqol=N1-101,N3-5-101,N3-5-102,N3-5-103,N3-5-104,N3-5-105
        fi
        sound=$WORK/sound-$cell
        mkdir -p "$sound"
        for trace in "$WORK"/traces/*.json; do
            name=$(basename "$trace" .json)
            [[ -z "${ONLY:-}" || " $ONLY " == *" $name "* ]] || continue
            # Rule 5 asks no more of a listener with Mumble.
            [[ $cell != MX34 || $name =~ ^N(1|3-5|4)- ]] || continue
            runs=$(calls "$name")
            sim --voice-activity --receivers $receiver --sender $sender --minutes $((MINUTES * runs)) --runs "$runs" \
                --out "$sound" "$trace" >"$OUT/$cell.$name.jsonl"
            "$PYTHON" "$HERE/score.py" "$SPEECH.json" "$sound" "$OUT/$cell.$name.csv" --workers "$THREADS" \
                --visqol "$visqol"
            rm "$sound"/*.wav "$sound"/*.log
            # Rule 11. How a voice sounds to Mumble is not in it, and N7 neither.
            if [[ $cell != MX34 && $name =~ ^N(3-5|3-10|4|5|6)(-|$) ]]; then
                for ((call = 0; call < runs; call++)); do
                    "$BIN/examples/loud" "$cell" "$SPEECH.wav" "$trace" "$WORK/frames/$cell.$name.$call.json" "$call"
                done
            fi
        done
        rmdir "$sound"
        echo "$cell $(date +%H:%M)"
    done
done
