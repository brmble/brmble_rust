#!/bin/bash
# What copies do on a line that is too narrow for them: line.sh WORK, after trial.sh.
#
# The loss of a trace does not depend on what is sent. Here it does: all packets share a line of a fixed rate with a
# queue of 100 ms. The rate is a multiple of what the talkers need without copies, 102 kb/s each with all headers. One
# talker is the line of somebody who talks, four are that of somebody who listens to all of them. The copies are always
# sent.
set -euo pipefail

WORK=$1
BIN=${BIN:-$(cd "$(dirname "$0")" && pwd)/../../../target/release}
OUT=$WORK/results/line.jsonl
rm -f "$OUT.part"
for talkers in 1 4; do
    for share in 80 100 120 150 200; do
        for cell in A72 E72 E43; do
            copies=
            [ $cell = A72 ] || copies="--copies 2 --copy-wait-ms 20"
            # shellcheck disable=SC2086 # The options are separate words.
            "$BIN/brmble-sim" --speech "$WORK/trial-speech.wav" --lead-ms 5 --threads "${THREADS:-4}" --voice-activity \
                --minutes 24 --runs 2 --receivers brmble --coder low-delay --bitrate ${cell#?}000 --talkers $talkers \
                --line-kbps $((102 * talkers * share / 100)) $copies --json "$WORK/traces/N1.json" |
                grep '"run":null' |
                sed "s/^{/{\"talkers\":$talkers,\"share\":$share,\"cell\":\"$cell\",/" >>"$OUT.part"
        done
    done
done
mv "$OUT.part" "$OUT"
