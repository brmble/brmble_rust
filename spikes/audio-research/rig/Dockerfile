FROM debian:sid
RUN apt-get update -qq && apt-get install -y -qq --no-install-recommends \
    mumble mumble-server pulseaudio pulseaudio-utils xvfb iproute2 procps \
    python3 python3-numpy python3-scipy dbus-x11 openssl ca-certificates x11-utils imagemagick x11-apps
COPY run.sh mkcfg.py /rig/
RUN chmod +x /rig/run.sh
ENTRYPOINT ["/rig/run.sh"]
