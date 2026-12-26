# Built on the image of the research rig (spikes/audio-research/rig/Dockerfile), which has the sound server.
FROM mumble-rig:latest
RUN apt-get update -qq && apt-get install -y -qq --no-install-recommends wine wine64
ENV WINEPREFIX=/root/wine HOME=/root
ENTRYPOINT ["bash", "/repo/harness/windows/rehearsal/inside.sh"]
