#!/bin/bash
# run1.sh tag "netem" 'overrides'
cd "${WORK:?set WORK to a work folder holding out/in.wav, rig/ and venv/}"
mkdir -p out/$1; cp out/in.wav out/$1/in.wav
MSYS_NO_PATHCONV=1 docker run --rm --cap-add NET_ADMIN -e OVERRIDES="$3" -v "$(cygpath -w $PWD/out/$1)":/out mumble-rig /out/in.wav /out/rec.wav 40 "$2"
venv/m/Scripts/python rig/analyse.py out/$1/rec.wav --visqol | tee out/$1/result.json
