#!/bin/bash
# The second exam for copies inside 72 kb/s, by the rules in README.md: exam.sh HARNESS WORK [CELL...]
#
# HARNESS and WORK are as for trial.sh. WORK/traces has the losses from exam_traces.py and nothing else. The cells are
# A72 (what the program sends), X34 (copies while the server says that much gets lost), M72 (tuned Mumble that hears
# A72), MX34 (the same that hears X34), `E72w` (a check of the simulator), `line`, for a line that is full, and `test`,
# for rule 15. By default all of them, on all traces.
#
# More computers can share the work: then ONLY are the traces to take, and the cells have to be named, so that nobody
# does the last two twice. The numbers go to WORK/results and WORK/frames, which exam.py reads. A trace that has its
# numbers never runs again. This prints no scores.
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
# Of the samples. Another is only for such a test too.
HASH=${HASH:-9fd9179cba0322720a633038787fbdaa5d1e65cbdf52b9305320c46e9a55fc32}
PYTHON=$HARNESS/.venv/bin/python
[ -e "$PYTHON" ] || PYTHON=$HARNESS/.venv/Scripts/python.exe
export PYTHONPATH=${HARNESS_SOURCE:-$HARNESS/src} PYTHONDONTWRITEBYTECODE=1 TF_CPP_MIN_LOG_LEVEL=3
mkdir -p "$OUT" "$WORK/frames"

if [ -n "${ONLY:-}" ] && [ $# = 0 ]; then
    echo "ONLY needs the names of the cells" >&2
    exit 1
fi
# What is examined, without what is around it. The verdict wants the same everywhere.
cd "$HERE/../../.."
if [ -n "$(git status --porcelain -- crates harness Cargo.lock)" ]; then
    echo "there are changes that are not committed" >&2
    exit 1
fi
CODE=$(git rev-parse HEAD:crates HEAD:harness HEAD:Cargo.lock | sha256sum | cut -c1-64)
cd - >/dev/null
# Makes the speech if it is not there, and stops if it is other speech.
"$PYTHON" "$HERE/speech.py" calibration $((60 * MINUTES)) "$SPEECH.wav" "$HASH" 190

hash_of() {
    cat "$@" | sha256sum | cut -c1-64
}

# Says with what the numbers of a cell and a trace were made. Without this they do not count.
finish() {
    printf '{"code":"%s","programs":"%s","speech":"%s","trace":"%s"}\n' "$CODE" \
        "$(hash_of "$BIN/brmble-sim" "$BIN/examples/loud")" "$(hash_of "$SPEECH.wav")" "$(hash_of "${@:2}")" \
        >"$OUT/$1.made.json"
}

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

# X34 never sends a larger packet than A72, by a test of this crate. A test that did not run says nothing about that.
rule_15() {
    local name=the_switch_never_sends_more_than_without_copies passed said
    said=$(cd "$HERE" && cargo test --locked -p brmble-testkit --test live -- --exact "$name" 2>&1) || true
    echo "$said" | tail -5
    case $said in
    *"test $name ... ok"*) passed=true ;;
    *"test $name ... FAILED"*) passed=false ;;
    *)
        echo "the test of rule 15 did not run" >&2
        exit 1
        ;;
    esac
    printf '{"code":"%s","passed":%s}\n' "$CODE" "$passed" >"$OUT/test.made.json"
}

full_line() {
    local talkers share pauses cell kbps n1=$WORK/traces/N1-101.json n4=$WORK/traces/N4-101.json
    for cell in never switch; do
        for pauses in "--voice-activity" ""; do
            for talkers in 1 4; do
                for share in 80 100; do
                    kbps=$(awk "BEGIN { printf \"%.1f\", 102 * $talkers * $share / 100 }")
                    # shellcheck disable=SC2086 # Nothing, or one word.
                    sim --receivers brmble --sender $cell --own-clocks $pauses --talkers $talkers --minutes $((2 * MINUTES)) \
                        --runs 2 --line-kbps "$kbps" "$n1" | grep -v '"run":null' |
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

for cell in "${@:-A72 X34 M72 MX34 E72w line test}"; do
    for cell in $cell; do
        if [ "$cell" = line ] || [ "$cell" = test ]; then
            if [ -e "$OUT/$cell.made.json" ]; then
                echo "$cell has its numbers already" >&2
                exit 1
            fi
            if [ "$cell" = test ]; then
                rule_15
            else
                full_line >"$OUT/line.jsonl"
                finish line "$WORK/traces/N1-101.json" "$WORK/traces/N4-101.json"
            fi
            continue
        fi
        sender=(--sender never)
        [ "${cell%X34}" = "$cell" ] || sender=(--sender switch)
        [ "$cell" != E72w ] || sender=(--copies 2 --copy-wait-ms 20 --copy-wait-always)
        receiver=brmble visqol=N1-101
        if [ "${cell#M}" != "$cell" ]; then
            receiver=mumble-tuned visqol=N1-101,N3-5-101,N3-5-102,N3-5-103,N3-5-104,N3-5-105
        fi
        sound=$WORK/sound-$cell
        for trace in "$WORK"/traces/*.json; do
            name=$(basename "$trace" .json)
            [[ -z "${ONLY:-}" || " $ONLY " == *" $name "* ]] || continue
            # Rule 5 asks no more of a listener with Mumble, and the check needs losses of whole slots.
            [[ $cell != MX34 || $name =~ ^N(1|3-5|4)- ]] || continue
            [[ $cell != E72w || $name =~ ^N(4-|5$|6$) ]] || continue
            if [ -e "$OUT/$cell.$name.made.json" ]; then
                echo "$cell has its numbers for $name already" >&2
                exit 1
            fi
            runs=$(calls "$name")
            to=(--out "$sound")
            [ "$cell" != E72w ] || to=()
            sim --voice-activity --receivers $receiver "${sender[@]}" --minutes $((MINUTES * runs)) --runs "$runs" \
                "${to[@]}" "$trace" >"$OUT/$cell.$name.jsonl"
            if [ "$cell" = E72w ]; then
                "$PYTHON" "$HERE/exam.py" losses "$trace" $((MINUTES * runs)) >"$OUT/$cell.$name.losses.json"
            else
                "$PYTHON" "$HERE/score.py" "$SPEECH.json" "$sound" "$OUT/$cell.$name.jsonl" "$OUT/$cell.$name.csv" \
                    --workers "$THREADS" --visqol "$visqol"
                rm "$sound"/*.wav "$sound"/*.log
                rmdir "$sound"
            fi
            # Rule 11. How a voice sounds to Mumble is not in it, and neither are N7 and N42.
            if [[ $cell =~ ^(A72|X34|M72)$ && $name =~ ^N(3-5|3-10|4|5|6)(-|$) ]]; then
                for ((call = 0; call < runs; call++)); do
                    "$BIN/examples/loud" "$cell" "$SPEECH.wav" "$trace" "$WORK/frames/$cell.$name.$call.json" "$call"
                done
            fi
            finish "$cell.$name" "$trace"
        done
        echo "$cell $(date +%H:%M)"
    done
done
