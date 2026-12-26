#!/bin/bash
# Pulse-only floor: same graph as rig/run.sh, Mumble replaced by module-loopback.
# usage, inside the rig image: floor.sh LOOP_LATENCY_MSEC (needs /out/in.wav)
LAT=${1:-1}
export HOME=/root XDG_RUNTIME_DIR=/run/rig
mkdir -p $XDG_RUNTIME_DIR; chmod 700 $XDG_RUNTIME_DIR
pulseaudio -n --daemonize=no --exit-idle-time=-1 --log-level=warning --realtime=no \
  -L "module-native-protocol-unix" \
  -L "module-null-sink sink_name=bus rate=48000 channels=2 channel_map=front-left,front-right" \
  -L "module-null-sink sink_name=trash rate=48000" \
  -L "module-remap-source source_name=micA master=bus.monitor channels=1 channel_map=mono master_channel_map=front-left remix=no" \
  -L "module-remap-sink sink_name=playA master=bus channels=1 channel_map=mono master_channel_map=front-left remix=no" \
  -L "module-remap-sink sink_name=spkB master=bus channels=1 channel_map=mono master_channel_map=front-right remix=no" \
  > /out/pulse_floor.log 2>&1 &
sleep 2
pactl load-module module-loopback source=micA sink=spkB latency_msec=$LAT source_dont_move=true sink_dont_move=true
sleep 2
parecord --device=bus.monitor --file-format=wav --rate=48000 --channels=2 --format=s16le --latency-msec=20 /out/floor_$LAT.wav &
REC=$!
sleep 1
paplay --device=playA --latency-msec=50 /out/in.wav
sleep 1
kill $REC; sleep 0.3
mumble --version 2>&1 | head -2 > /out/mumble_version.txt
dpkg -l mumble mumble-server pulseaudio 2>/dev/null | tail -3 >> /out/mumble_version.txt
grep -a -o -E '"?(output_delay|jitter_buffer_size|frames_per_packet|noise_cancel_mode|min_loudness|exclusive_input|exclusive_output|allow_low_delay_mode|quality)"?' /usr/bin/mumble | sort | uniq -c >> /out/mumble_version.txt
exit 0
