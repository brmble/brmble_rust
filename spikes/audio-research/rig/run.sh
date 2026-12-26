#!/bin/bash
# usage: run.sh INPUT.wav OUT.wav SECONDS [netem args] ; OVERRIDES env = settings json
IN=$1; OUT=$2; SECS=$3; NETEM=$4
export HOME=/root XDG_RUNTIME_DIR=/run/rig QT_QPA_PLATFORM=xcb DISPLAY=:9
mkdir -p $XDG_RUNTIME_DIR /root/.config/Mumble/Mumble /a /b; chmod 700 $XDG_RUNTIME_DIR
Xvfb :9 -screen 0 1024x768x24 >/dev/null 2>&1 &
pulseaudio -n --daemonize=no --exit-idle-time=-1 --log-level=warning --realtime=no \
  -L "module-native-protocol-unix" \
  -L "module-null-sink sink_name=bus rate=48000 channels=2 channel_map=front-left,front-right" \
  -L "module-null-sink sink_name=trash rate=48000" \
  -L "module-remap-source source_name=micA master=bus.monitor channels=1 channel_map=mono master_channel_map=front-left remix=no" \
  -L "module-remap-sink sink_name=playA master=bus channels=1 channel_map=mono master_channel_map=front-left remix=no" \
  -L "module-remap-sink sink_name=spkB master=bus channels=1 channel_map=mono master_channel_map=front-right remix=no" \
  > /out/pulse.log 2>&1 &
sleep 2
mkdir -p /srv/m; cd /srv/m
openssl req -x509 -newkey rsa:2048 -nodes -keyout k.pem -out ca.crt -days 3650 -subj "/CN=localhost" -addext "subjectAltName=DNS:localhost" 2>/dev/null
cp ca.crt /usr/local/share/ca-certificates/rig.crt; update-ca-certificates >/dev/null 2>&1; chmod -R 777 /srv/m
printf 'sslCert=/srv/m/ca.crt\nsslKey=/srv/m/k.pem\ndatabase=/srv/m/db.sqlite\nport=64738\nbandwidth=558000\nusers=10\nwelcometext=\n' > /srv/m/s.ini; chmod 777 /srv/m/s.ini
SRV=$(command -v mumble-server || command -v murmurd)
$SRV -fg -ini /srv/m/s.ini > /out/server.log 2>&1 &
sleep 2
[ -n "$NETEM" ] && tc qdisc add dev lo root handle 1: prio bands 3 priomap 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 \
  && tc qdisc add dev lo parent 1:3 handle 30: netem $NETEM \
  && tc filter add dev lo parent 1: protocol ip prio 1 u32 match ip protocol 17 0xff flowid 1:3
start() { # name source sink
  D=/$1; mkdir -p $D
  python3 /rig/mkcfg.py $D/cfg.json $2 $3 "${OVERRIDES:-{\}}"
  openssl req -x509 -newkey rsa:2048 -nodes -keyout $D/k.pem -out $D/c.pem -days 3650 -subj "/CN=$1" 2>/dev/null
  openssl pkcs12 -export -inkey $D/k.pem -in $D/c.pem -passout pass: -out $D/MumbleAutomaticCertificateBackup.p12
  dbus-run-session -- env XDG_CONFIG_HOME=$D/conf mumble -m --default-certificate-dir $D -c $D/cfg.json \
    "mumble://$1@localhost:64738/?version=1.2.0" > /out/$1.log 2>&1 &
}
start A micA trash
start B trash.monitor spkB
sleep 6
import -window root /out/screen1.png
# dismiss certificate wizard / dialogs if present
xwininfo -root -tree | grep -iE '"[A-Z]' > /out/windows.txt
sleep ${WARM:-3}
parecord --device=bus.monitor --file-format=wav --rate=48000 --channels=2 --format=s16le --latency-msec=20 $OUT &
REC=$!
sleep 1
paplay --device=playA --latency-msec=50 $IN
sleep 1.5
kill $REC; sleep 0.3
import -window root /out/screen2.png
tc -s qdisc show dev lo > /out/tc.txt
pactl list sink-inputs > /out/sinkinputs.txt; pactl list source-outputs > /out/sourceoutputs.txt
exit 0
