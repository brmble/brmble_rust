#!/bin/bash
# Runs inside the container of the official client, see check.sh. The server is at server:64738 with
# the certificate /work/server.pem and the password in BRMBLE_PASSWORD.
set -euo pipefail
export HOME=/root XDG_RUNTIME_DIR=/run/rig QT_QPA_PLATFORM=xcb DISPLAY=:9
mkdir -p "$XDG_RUNTIME_DIR" /client && chmod 700 "$XDG_RUNTIME_DIR"
cd /work

wait_for() { # seconds description command...
  local end=$((SECONDS + $1)) what=$2
  shift 2
  until "$@" > /dev/null 2>&1; do
    ((SECONDS < end)) || { echo "no $what in time" >&2; exit 1; }
    sleep 0.2
  done
}

screenshot() {
  import -window root "$1" 2> /dev/null || echo "no $1: this image cannot make screenshots"
}

# The official client asks about a certificate it cannot check, and nobody is there to answer.
cp server.pem /usr/local/share/ca-certificates/rig.crt
update-ca-certificates > /dev/null 2>&1

# Tuned for low latency. Noise suppression has to be off anyway, because it removes steady tones.
start_official() { # name source sink
  local home=/client/$1
  mkdir -p "$home"
  openssl req -x509 -newkey rsa:2048 -nodes -keyout "$home/k.pem" -out "$home/c.pem" -days 30 \
    -subj "/CN=$1" 2> /dev/null
  openssl pkcs12 -export -inkey "$home/k.pem" -in "$home/c.pem" -passout pass: \
    -out "$home/MumbleAutomaticCertificateBackup.p12"
  python3 /rig/mkcfg.py "$home/settings.json" "$2" "$3" \
    "{\"audio\": {\"output_delay\": 1, \"noise_cancel_mode\": \"Off\", \"audio_quality\": ${QUALITY:-40000}},
      \"network\": {\"frames_per_packet\": 1}}"
  dbus-run-session -- env XDG_CONFIG_HOME="$home" mumble -m --default-certificate-dir "$home" \
    -c "$home/settings.json" "mumble://$1:$BRMBLE_PASSWORD@server:64738/?version=1.2.0" \
    > "$1.log" 2>&1 &
}

Xvfb :9 -screen 0 1024x768x24 > /dev/null 2>&1 &
pulseaudio -n --daemonize=no --exit-idle-time=-1 --log-level=warning --realtime=no \
  -L "module-native-protocol-unix" \
  -L "module-null-sink sink_name=microphone rate=48000 channels=1" \
  -L "module-null-sink sink_name=speaker rate=48000 channels=1" > pulse.log 2>&1 &
wait_for 10 PulseAudio pactl info

if [ -e speech.wav ]; then
  QUALITY=72000
  . /official/talk.sh
  exit
fi
python3 /official/tones.py make /work
start_official official microphone.monitor speaker

# Part 1: both talk at the same time.
parecord --device=speaker.monitor --file-format=wav --rate=48000 --channels=1 --format=s16le played.wav &
recording=$!
brmble-peer --server server:64738 --name brmble --wait-for official \
  --send tones.jsonl --record heard.jsonl --duration 10 > ready.txt &
peer=$!
wait_for 60 "conversation" test -s ready.txt
sleep 2
paplay --device=microphone tones.wav
wait "$peer"
sleep 1
kill -INT "$recording"
wait "$recording" || true
mumble --version 2> /dev/null | head -1 || true

# Part 2: a muted user loses the network. What does the official client show after it came back?
mkfifo commands
brmble-relay server:64738 < commands > relay.txt &
exec 3> commands
wait_for 10 relay test -s relay.txt
brmble-peer --server "$(cat relay.txt)" --name muted --mute --wait-for official \
  --record muted.jsonl --duration 12 > muted.txt &
peer=$!
wait_for 60 "muted user" test -s muted.txt
sleep 1
screenshot before.png
echo cut >&3
sleep 8
screenshot after.png
wait "$peer"
grep -o '"event":"\(Connecting\|Offline\|Online\)[^"]*' muted.jsonl

python3 /official/tones.py check /work
