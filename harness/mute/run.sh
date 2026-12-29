#!/bin/bash
# One recording: the app without its window talks to official Mumble, and mutes at the times in /out/plan.txt.
#
# Reads /out/in.wav, plan.txt and trace.json. Writes rec.wav with three channels (microphone, listener, clicks) and
# the logs to /out. Exit code 3: the rig failed (rig-error.txt).
#
#   TALK      "voice" or "key": when the app sends
#   LISTENER  JSON with the settings of Mumble, a file of rig/settings
#   WARM      seconds between "everybody is connected" and the recording
#   LENGTH    seconds of /out/in.wav
# The programs of Brmble are in /brmble. Only the talker goes through the proxy.
. /rig/pulse.sh
. /rig/clients.sh
. /mute/pulse.sh
export QT_QPA_PLATFORM=xcb DISPLAY=:9
install -m 755 /brmble/* /usr/local/bin/ || exit 3

Xvfb :9 -screen 0 1024x768x24 >/dev/null 2>&1 &
start_pulse

mkdir -p /srv/m && cd /srv/m || exit 3
openssl req -x509 -newkey rsa:2048 -nodes -keyout k.pem -out ca.crt -days 30 -subj "/CN=localhost" \
  -addext "subjectAltName=DNS:localhost" 2>/dev/null
cp ca.crt /usr/local/share/ca-certificates/rig.crt && update-ca-certificates >/dev/null 2>&1
printf 'sslCert=/srv/m/ca.crt\nsslKey=/srv/m/k.pem\ndatabase=/srv/m/db.sqlite\nport=64738\nbandwidth=558000\nusers=10\nwelcometext=\n' > s.ini
mumble-server -fg -ini /srv/m/s.ini > /work/server.log 2>&1 &
server=$!
wait_for 15 "server port" bash -c 'ss -ltn | grep -q ":64738 "'
control=127.0.0.1:64780
brmble-netproxy run --listen 127.0.0.1:64737 --server 127.0.0.1:64738 --control $control \
  --up /out/trace.json --down /out/trace.json > /work/proxy.log 2>&1 &
proxy=$!
wait_for 15 "proxy port" bash -c 'ss -ltn | grep -q ":64737 "'

authenticated() {
  grep -q "<[0-9]*:$1([-0-9]*)> Authenticated" /work/server.log
}
mkdir -p /client/A /client/B
mute-talker --server 127.0.0.1:64737 --data /client/A --microphone micA --loudspeaker trash --talk "${TALK:-voice}" \
  --plan /out/plan.txt --clicks pulse-clicks --clicks-sink clicks --clicks-source bus.monitor \
  > /work/talker.log 2> /work/talker-error.log &
client[A]=$!

python3 /rig/mkcfg.py /client/B/cfg.json trash.monitor spkB "$LISTENER" || exit 3
cp /client/B/cfg.json /work/settings-B.json
openssl req -x509 -newkey rsa:2048 -nodes -keyout /client/B/k.pem -out /client/B/c.pem -days 30 -subj "/CN=B" 2>/dev/null
openssl pkcs12 -export -inkey /client/B/k.pem -in /client/B/c.pem -passout pass: \
  -out /client/B/MumbleAutomaticCertificateBackup.p12
dbus-run-session -- env XDG_CONFIG_HOME=/client/B/conf mumble -m --default-certificate-dir /client/B \
  -c /client/B/cfg.json "mumble://B@localhost:64738/?version=1.2.0" > /work/B.log 2>&1 &
client[B]=$!
await_client A 30
await_client B 30
wait_for 40 "a talker that is ready" grep -qx ready /work/talker.log
# The second listener has no buffer: it writes down every packet as it comes. Nothing passes on its UDP, so it gets all
# of them, and in order.
socat TCP-LISTEN:64739,fork,reuseaddr,nodelay TCP:127.0.0.1:64738,nodelay &
wait_for 15 "the port of the second listener" bash -c 'ss -ltn | grep -q ":64739 "'
brmble-peer --server 127.0.0.1:64739 --name C --mute --wait-for A --wait-for B --record /work/packets.jsonl \
  --duration "$(python3 -c "print($LENGTH + ${WARM:-3} + 6)")" > /work/peer.log 2>&1 &
peer=$!
wait_for 20 "a second listener that is ready" grep -q '"type":"start"' /work/peer.log
sleep "${WARM:-3}"
brmble-netproxy start --control $control > /work/proxy-start.json || echo "rig: the proxy does not start" >> /work/rig-error.txt
play_and_record_three /out/in.wav /work/rec.wav
still_running B
brmble-netproxy stats --control $control > /work/proxy-stats.json
brmble-netproxy packets --control $control > /work/proxy-packets.csv
for one in $server $proxy; do
  kill -0 "$one" 2>/dev/null || echo "rig: the server or the proxy stopped" >> /work/rig-error.txt
done
wait "$peer" || echo "rig: the second listener ended with code $?" >> /work/rig-error.txt
# The plan is over long before the sound is.
wait "${client[A]}" || client_error "client A ended with code $?"
cat /rig/versions.txt > /work/versions.txt
[ -f /work/rig-error.txt ] && exit 3
exit 0
