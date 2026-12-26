#!/bin/bash
# One call: official client A talks to official client B through the official server.
#
# usage: run.sh INPUT.wav   (writes rec.wav and the logs to /out)
# Exit code 3: the rig failed (rig-error.txt). A client that fails gives code 0 and client-error.txt.
#
#   SETTINGS         JSON with the differences from the unattended base (a file from settings/)
#   WARM             seconds between "both clients connected" and the recording
#   NETEM            tc netem arguments; loopback traffic passes it twice
#   CLIENT_A_PORT, CLIENT_B_PORT
#                    port on localhost each client connects to. Default: the server, 64738
#   PROXY_CMD        started after the server and before the clients. Must stay in the foreground: when it
#                    ends, the run is invalid. Output goes to proxy.log
#   PROXY_READY_PORT TCP port to wait for before the clients start
#   AUDIO_START_CMD  runs at the moment the input starts to play
. /rig/pulse.sh
. /rig/clients.sh
cp "$1" /tmp/in.wav || exit 3
export QT_QPA_PLATFORM=xcb DISPLAY=:9
rm -f /work/rig-error.txt

Xvfb :9 -screen 0 1024x768x24 >/dev/null 2>&1 &
xvfb=$!
start_pulse

mkdir -p /srv/m && cd /srv/m || exit 3
openssl req -x509 -newkey rsa:2048 -nodes -keyout k.pem -out ca.crt -days 30 -subj "/CN=localhost" \
  -addext "subjectAltName=DNS:localhost" 2>/dev/null
cp ca.crt /usr/local/share/ca-certificates/rig.crt && update-ca-certificates >/dev/null 2>&1
printf 'sslCert=/srv/m/ca.crt\nsslKey=/srv/m/k.pem\ndatabase=/srv/m/db.sqlite\nport=64738\nbandwidth=558000\nusers=10\nwelcometext=\n' > s.ini
mumble-server -fg -ini /srv/m/s.ini > /work/server.log 2>&1 &
server=$!
wait_for 15 "server port" bash -c 'ss -ltn | grep -q ":64738 "'

if [ -n "$NETEM" ]; then
  # shellcheck disable=SC2086
  tc qdisc add dev lo root handle 1: prio bands 3 priomap 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 \
    && tc qdisc add dev lo parent 1:3 handle 30: netem $NETEM \
    && tc filter add dev lo parent 1: protocol ip prio 1 u32 match ip protocol 17 0xff flowid 1:3 \
    || { echo "rig: netem failed" >> /work/rig-error.txt; exit 3; }
fi
if [ -n "$PROXY_CMD" ]; then
  bash -c "$PROXY_CMD" > /work/proxy.log 2>&1 &
  proxy=$!
  if [ -n "$PROXY_READY_PORT" ]; then
    wait_for 15 "proxy port" bash -c "ss -ltn | grep -q ':$PROXY_READY_PORT '"
  fi
fi

start_client() { # name source sink port
  local d=/client/$1
  mkdir -p "$d"
  python3 /rig/mkcfg.py "$d/cfg.json" "$2" "$3" "${SETTINGS:-{\}}" || exit 3
  cp "$d/cfg.json" "/work/settings-$1.json"
  openssl req -x509 -newkey rsa:2048 -nodes -keyout "$d/k.pem" -out "$d/c.pem" -days 30 -subj "/CN=$1" 2>/dev/null
  openssl pkcs12 -export -inkey "$d/k.pem" -in "$d/c.pem" -passout pass: \
    -out "$d/MumbleAutomaticCertificateBackup.p12"
  dbus-run-session -- env XDG_CONFIG_HOME="$d/conf" mumble -m --default-certificate-dir "$d" -c "$d/cfg.json" \
    "mumble://$1@localhost:$4/?version=1.2.0" > "/work/$1.log" 2>&1 &
  client[$1]=$!
}
authenticated() {
  grep -q "<[0-9]*:$1([-0-9]*)> Authenticated" /work/server.log
}
rig_alive() {
  if ! { kill -0 "$server" && kill -0 "$xvfb" && pactl info; } >/dev/null 2>&1; then
    echo "rig: the server, the display or PulseAudio stopped" >> /work/rig-error.txt
    exit 3
  fi
  if [ -n "$proxy" ] && ! kill -0 "$proxy" 2>/dev/null; then
    echo "rig: the proxy stopped" >> /work/rig-error.txt
    exit 3
  fi
}
start_client A micA trash "${CLIENT_A_PORT:-64738}"
start_client B trash.monitor spkB "${CLIENT_B_PORT:-64738}"
await_client A 30
await_client B 30
rig_alive # or the clients are not to blame
sleep "${WARM:-3}"
play_and_record /tmp/in.wav /work/rec.wav
rig_alive
still_running A B

# Evidence: what each client asked PulseAudio for, and the versions.
pactl list sink-inputs > /work/sink-inputs.txt
pactl list source-outputs > /work/source-outputs.txt
cat /rig/versions.txt > /work/versions.txt
echo "client_reports=$(mumble --version 2>/dev/null | grep -o 'version [0-9.]*' | tail -1 | cut -d' ' -f2)" >> /work/versions.txt
echo "server_reports=$(mumble-server --version 2>&1 | grep -o 'version [0-9.]*' | tail -1 | cut -d' ' -f2)" >> /work/versions.txt
if [ -n "$NETEM" ]; then tc -s qdisc show dev lo > /work/tc.txt; fi
[ -f /work/rig-error.txt ] && exit 3
exit 0
