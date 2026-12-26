#!/bin/bash
# Repeat one Mumble configuration with varied start timing to see its spread.
# usage: WORK=dir PY=python repeat.sh SETTINGS_NAME RUNS ["netem args"]
# SETTINGS_NAME is a file in settings/ without .json. WORK must hold in.wav.
set -e
HERE=$(cd "$(dirname "$0")" && pwd)
: "${WORK:?set WORK to a folder holding in.wav}"
PY=${PY:-python}
NAME=$1; RUNS=$2; NETEM=$3
OVERRIDES=$(cat "$HERE/settings/$NAME.json")
for i in $(seq 1 "$RUNS"); do
  T="$WORK/$NAME-$i"; mkdir -p "$T"; cp "$WORK/in.wav" "$T/in.wav"
  # Tuned Mumble settles 10 ms apart between runs, so do not fix the start timing.
  WARM=$((3 + RANDOM % 5)).$((RANDOM % 1000))
  MSYS_NO_PATHCONV=1 docker run --rm --cap-add NET_ADMIN -e OVERRIDES="$OVERRIDES" -e WARM="$WARM" \
    -v "$(cygpath -w "$T" 2>/dev/null || echo "$T")":/out mumble-rig /out/in.wav /out/rec.wav 40 "$NETEM"
  echo "$WARM" > "$T/warm.txt"
  # compare_runs.py groups by this line, so runs with another input or network never mix.
  echo "$NAME | netem: ${NETEM:-none} | input: $(md5sum < "$WORK/in.wav" | cut -c1-8)" > "$T/config.txt"
  "$PY" "$HERE/analyse.py" "$T/rec.wav" --visqol > "$T/result.json"
done
"$PY" "$HERE/compare_runs.py" "$WORK"
