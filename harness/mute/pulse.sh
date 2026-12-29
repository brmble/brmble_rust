# Sourced by run.sh after rig/pulse.sh: the same virtual devices, with a third channel for clicks.
#
#   left = the microphone of the talker, right = the loudspeaker of the listener, aux0 = the clicks
# All of it is one block of sound of one device. So a click is in the recording at the sample at which it sounded,
# next to what the microphone heard at that moment.
start_pulse() {
  local bus="master=bus channels=1 channel_map=mono remix=no"
  mkdir -p "$XDG_RUNTIME_DIR" && chmod 700 "$XDG_RUNTIME_DIR"
  pulseaudio -n --daemonize=no --exit-idle-time=-1 --log-level=warning --realtime=no \
    -L "module-native-protocol-unix" \
    -L "module-null-sink sink_name=bus rate=48000 channels=3 channel_map=front-left,front-right,aux0 norewinds=1" \
    -L "module-null-sink sink_name=trash rate=48000 norewinds=1" \
    -L "module-remap-source source_name=micA master=bus.monitor channels=1 channel_map=mono master_channel_map=front-left remix=no" \
    -L "module-remap-sink sink_name=playA $bus master_channel_map=front-left" \
    -L "module-remap-sink sink_name=spkB $bus master_channel_map=front-right" \
    -L "module-remap-sink sink_name=clicks $bus master_channel_map=aux0" \
    > /work/pulse.log 2>&1 &
  wait_for 10 pulseaudio pactl info
  keep_blocks_small
}

# play_and_record_three INPUT OUTPUT
play_and_record_three() {
  parecord --device=bus.monitor --file-format=wav --rate=48000 --channels=3 --channel-map=front-left,front-right,aux0 \
    --format=s16le --latency-msec=20 "$2" &
  local rec=$!
  python3 /rig/stall.py > /work/stall.json &
  local stall=$!
  sleep 1
  pactl list sinks > /work/sinks-before.txt
  paplay --device=playA --latency-msec=50 "$1" || echo "rig: playback failed" >> /work/rig-error.txt
  pactl list sinks > /work/sinks-after.txt
  blocks_were_kept || echo "rig: a stream that keeps the blocks small stopped" >> /work/rig-error.txt
  sleep 1.2
  kill -INT "$stall"
  kill "$rec"
  wait "$stall" "$rec" 2>/dev/null
}
