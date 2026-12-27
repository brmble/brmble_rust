#!/bin/bash
# Delay of the PulseAudio path alone: the graph of run.sh with module-loopback in place of Mumble.
# usage: floor.sh INPUT.wav LATENCY_MSEC   (writes rec.wav to /out)
. /rig/pulse.sh
rm -f /work/rig-error.txt
start_pulse
pactl load-module module-loopback source=micA sink=spkB "latency_msec=${2:-1}" \
  source_dont_move=true sink_dont_move=true || exit 3
sleep 2
cp "$1" /tmp/in.wav || exit 3
play_and_record /tmp/in.wav /work/rec.wav
pactl list sink-inputs > /work/sink-inputs.txt
cat /rig/versions.txt > /work/versions.txt
[ -f /work/rig-error.txt ] && exit 3
exit 0
