# Sourced by run.sh and floor.sh: one PulseAudio graph for both.
#
# "bus" is a stereo null sink that is both sides of the call:
#   left  = the talker's microphone, right = the listener's speaker.
# One recording of it is aligned to the sample, so delay needs no clock synchronisation.
export HOME=/root XDG_RUNTIME_DIR=/run/rig
# Everything is written inside the container and copied to the mount at the end: a slow bind mount
# must not be able to stall a recording.
mkdir -p /work
trap 'cp -r /work/. /out/' EXIT

wait_for() { # seconds description command...
  local end=$((SECONDS + $1)) what=$2
  shift 2
  until "$@" >/dev/null 2>&1; do
    if [ "$SECONDS" -ge "$end" ]; then
      echo "rig: timeout waiting for $what" | tee -a /work/rig-error.txt >&2
      exit 3
    fi
    sleep 0.05
  done
}

# norewinds: when a stream has sound again after a silence, PulseAudio puts it in the place of silence that it made
# already. A real device plays that, but whoever records this one got the silence before, and would miss up to 10 ms.
# A virtual device makes a block of sound at once, and whoever records it gets that before it sounds. That time is
# missing from every delay that we measure. The stream that asks for the shortest block decides for everybody: tuned
# Mumble makes it 0.5 ms, Brmble and default Mumble 10 ms. So a stream that never gets any sound asks for the shortest
# one there is. Then every client finds the same device, and rig.py refuses a recording with another one.
keep_blocks_small() {
  local device
  for device in bus trash; do
    sleep infinity | pacat --playback --device="$device" --rate=48000 --channels=1 --format=s16le \
      --latency=96 --process-time=48 --client-name=small-blocks 2>> /work/pulse.log &
    small_blocks+=($!)
  done
  wait_for 10 "small blocks" blocks_are_small
}
small_blocks=()
blocks_are_small() {
  [ "$(pactl list sinks | awk '/^\tName: /{ name = $2 } /configured 500 usec/{ print name }' | grep -cx 'bus\|trash')" = 2 ]
}
# With tuned Mumble as the listener the blocks stay small without these streams, and with Brmble they do not. So the
# length of the blocks alone does not tell whether the streams were there for everybody.
blocks_were_kept() {
  local stream
  for stream in "${small_blocks[@]}"; do
    kill -0 "$stream" 2>/dev/null || return 1
  done
  [ "${#small_blocks[@]}" = 2 ]
}

start_pulse() {
  mkdir -p "$XDG_RUNTIME_DIR" && chmod 700 "$XDG_RUNTIME_DIR"
  pulseaudio -n --daemonize=no --exit-idle-time=-1 --log-level=warning --realtime=no \
    -L "module-native-protocol-unix" \
    -L "module-null-sink sink_name=bus rate=48000 channels=2 channel_map=front-left,front-right norewinds=1" \
    -L "module-null-sink sink_name=trash rate=48000 norewinds=1" \
    -L "module-remap-source source_name=micA master=bus.monitor channels=1 channel_map=mono master_channel_map=front-left remix=no" \
    -L "module-remap-sink sink_name=playA master=bus channels=1 channel_map=mono master_channel_map=front-left remix=no" \
    -L "module-remap-sink sink_name=spkB master=bus channels=1 channel_map=mono master_channel_map=front-right remix=no" \
    > /work/pulse.log 2>&1 &
  wait_for 10 pulseaudio pactl info
  keep_blocks_small
}

# play_and_record INPUT OUTPUT
play_and_record() {
  parecord --device=bus.monitor --file-format=wav --rate=48000 --channels=2 --format=s16le \
    --latency-msec=20 "$2" &
  local rec=$!
  python3 /rig/stall.py > /work/stall.json &
  local stall=$!
  sleep 1
  pactl list sinks > /work/sinks-before.txt
  # Hook: tells a proxy that the audio starts now, so its trace runs on audio time.
  # Without its trace a bad network looks like a good one, so then there is no recording at all.
  if [ -n "$AUDIO_START_CMD" ] && ! bash -c "$AUDIO_START_CMD" >> /work/proxy.log 2>&1; then
    echo "rig: AUDIO_START_CMD failed, see proxy.log" >> /work/rig-error.txt
    exit 3
  fi
  paplay --device=playA --latency-msec=50 "$1" || echo "rig: playback failed" >> /work/rig-error.txt
  pactl list sinks > /work/sinks-after.txt
  blocks_were_kept || echo "rig: a stream that keeps the blocks small stopped" >> /work/rig-error.txt
  sleep 1.2
  kill -INT "$stall"
  kill "$rec"
  wait "$stall" "$rec" 2>/dev/null
}
