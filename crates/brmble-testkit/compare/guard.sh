#!/bin/bash
# Whether the guard stops copies where they do harm, and lets them be where they help: guard.sh WORK, after trial.sh.
#
# The talkers decide during the call by what the server tells them, up to 5 s late. Ten minutes, twice, for one and for
# four talkers. guard.py judges it. The rate of a line is a multiple of what the talkers need without copies, 102 kb/s
# each. They share it on their way to the server, except in the third part, where the listener has it. In the last
# part everybody talks without a pause.
set -euo pipefail

WORK=$1
BIN=${BIN:-$(cd "$(dirname "$0")" && pwd)/../../../target/release}
OUT=$WORK/results/guard.jsonl
mkdir -p "$WORK/results"
rm -f "$OUT.part"

# trace, percent of the need or 0 for no line, who has it, how they talk
run() {
    local talkers sender line= how=${4:---voice-activity} name=$3
    [ "$how" != nonstop ] || how= name=nonstop
    for talkers in 1 4; do
        [ "$2" = 0 ] || line="--line-kbps $((102 * talkers * $2 / 100)) --line-at $3"
        for sender in never news no-guard; do
            # shellcheck disable=SC2086 # The options are separate words.
            "$BIN/brmble-sim" --speech "$WORK/trial-speech.wav" --lead-ms 5 --threads "${THREADS:-2}" $how \
                --minutes 20 --runs 2 --receivers brmble --coder low-delay --bitrate 72000 --talkers $talkers \
                --sender $sender $line --json "$WORK/traces/$1.json" |
                sed "s/^{/{\"talkers\":$talkers,\"share\":$2,\"line\":\"$name\",\"sender\":\"$sender\",/" >>"$OUT.part"
        done
    done
}

run N1 80 server
for share in 100 120 150; do run N4 $share server; done
for trace in N4 N5 N6; do run $trace 0 none; done
for share in 80 100 120 150; do run N4 $share listener; done
run N1 80 server nonstop
for share in 100 120 150; do run N4 $share server nonstop; done
mv "$OUT.part" "$OUT"
