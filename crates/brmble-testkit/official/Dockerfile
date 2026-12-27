# The Mumble rig with our headless peer in it, see check.sh.
#
# RIG is an image with the official client, PulseAudio, Xvfb and libopus, such as the one from
# spikes/audio-research/rig. TOOLS is the image of ../Dockerfile.
ARG RIG=mumble-rig
ARG TOOLS=brmble-netproxy

FROM ${TOOLS} AS tools

FROM ${RIG}
COPY --from=tools /brmble /brmble-compare /brmble-peer /brmble-relay /usr/local/bin/
COPY run.sh talk.sh tones.py /official/
ENTRYPOINT ["bash", "/official/run.sh"]
