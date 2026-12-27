# Sourced by run.sh when there is a speech.wav: a whole call with speech, there and back.
#
# The official client "mirror" has its own loudspeaker as microphone, so it says everything that it
# hears. Whoever talks to it hears himself after both directions, and one clock is enough to measure
# that. First our program talks, with files for its devices, and then a second official client.
#
# "bus" is a stereo sink for that second client: left is its microphone, right its loudspeaker.
pactl load-module module-null-sink sink_name=bus rate=48000 channels=2 \
  channel_map=front-left,front-right > /dev/null
pactl load-module module-remap-source source_name=mouth master=bus.monitor channels=1 \
  channel_map=mono master_channel_map=front-left remix=no > /dev/null
pactl load-module module-remap-sink sink_name=voice master=bus channels=1 \
  channel_map=mono master_channel_map=front-left remix=no > /dev/null
pactl load-module module-remap-sink sink_name=ear master=bus channels=1 \
  channel_map=mono master_channel_map=front-right remix=no > /dev/null

# Without a short latency, a recording makes PulseAudio slow for everybody.
record() { # source channels file
  parecord --device="$1" --file-format=wav --rate=48000 --channels="$2" --format=s16le --latency-msec=20 "$3" &
}

# Now and then parecord does not react to the first signal.
finish() { # process...
  local process
  for process in "$@"; do
    while kill "$process" 2> /dev/null; do sleep 0.5; done
    wait "$process" || true
  done
}

start_official mirror speaker.monitor speaker
sleep 8 # until its voice goes over UDP

record speaker.monitor 1 there.wav
recording=$!
brmble talk --server server:64738 --name brmble --mode continuous --from speech.wav --to back.wav \
  < /dev/null | tee brmble.txt
finish "$recording"
begins=$(sed -n 's/^the input begins at \([0-9.]*\) s.*/\1/p' brmble.txt)

# Afresh, so that both have the same mirror.
pkill -x mumble || true
sleep 1
start_official mirror speaker.monitor speaker
start_official second mouth ear
sleep 8
record bus.monitor 2 official.wav
recording=$!
record speaker.monitor 1 official-there.wav
recordings="$recording $!"
sleep 1
paplay --device=voice --latency-msec=50 speech.wav
sleep 1.5
finish $recordings

{
  echo "brmble to the official client"
  brmble-compare speech.wav there.wav --align --skip 2
  echo "official client to official client"
  brmble-compare speech.wav official-there.wav --align --skip 2
  echo "brmble to the official client and back"
  brmble-compare speech.wav back.wav --begins "$begins" --skip 2
  echo "official client to official client and back"
  brmble-compare official.wav --skip 3
} | tee result.txt
