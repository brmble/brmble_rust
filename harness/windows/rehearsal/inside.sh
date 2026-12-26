#!/bin/bash
# Entry point of the rehearsal container: a sound server with null devices only, then the harness under Wine.
# Mounted read-only: /client, /python, /packages, /repo. /work is shared with rehearse.py. Arguments: variants.
export XDG_RUNTIME_DIR=/run/rig DISPLAY=:9 WINEDEBUG=-all PYTHONUTF8=1 PYTHONUNBUFFERED=1 PYTHONPATH='Z:\repo\harness\windows'
mkdir -p $XDG_RUNTIME_DIR /opt/python && chmod 700 $XDG_RUNTIME_DIR
Xvfb :9 -screen 0 1280x900x24 >/dev/null 2>&1 &
null() { echo "module-null-sink sink_name=$1 rate=48000 channels=2 sink_properties=device.description=$1"; }
pulseaudio -n --daemonize=no --exit-idle-time=-1 --log-level=error -L module-native-protocol-unix \
  -L "$(null headset)" -L "$(null m1feed)" -L "$(null m1sink)" \
  -L "module-remap-source source_name=realmic master=headset.monitor source_properties=device.description=realmic" \
  -L "module-remap-source source_name=m1mic master=m1feed.monitor source_properties=device.description=m1mic" \
  >/work/pulse.log 2>&1 &
sleep 2
pactl set-default-sink headset; pactl set-default-source realmic
# Copies, because Wine maps empty pages from a folder that docker shares with Windows.
cp -r /client /opt/client; [ -d /plugin ] && cp -r /plugin /opt/plugin; cp -r /python/. /opt/python; cp -r /packages/. /opt/python/Lib/site-packages
timeout 90 wineboot -i >/dev/null 2>&1
timeout 800 wine /opt/python/python.exe "Z:\\repo\\harness\\windows\\rehearsal\\${SCRIPT:-inside.py}" "$@" 2>&1 | stdbuf -oL tr -d '\r'
wineserver -k
