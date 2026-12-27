# Two official Mumble clients and the official server in one container.
#
# Everything is pinned:
#   base image and server  the official mumble-server image v1.5.939, by digest
#   client                 built from the official v1.5.939 release tarball, by SHA-256
#   Ubuntu packages        snapshot.ubuntu.com at a fixed time
#
# Why the client is built from source: see harness/README.md, "Where the client comes from".

ARG BASE=mumblevoip/mumble-server@sha256:57ba5de7c25697ecec9b8adce72e0bce90e27b0bac1e9702a6aec15266f26101

FROM ${BASE} AS base
USER root
ENV DEBIAN_FRONTEND=noninteractive
# Every apt call below reads the archive as it was at this moment.
ARG APT_SNAPSHOT=20261223T000000Z
RUN printf 'APT::Snapshot "%s";\nAPT::Install-Recommends "false";\nAcquire::Retries "5";\n' "${APT_SNAPSHOT}" \
    > /etc/apt/apt.conf.d/50rig-snapshot

FROM base AS client-build
RUN apt-get update -qq && apt-get install -y -qq \
    build-essential cmake ninja-build pkg-config python3 curl ca-certificates \
    qtbase5-dev qttools5-dev qttools5-dev-tools libqt5svg5-dev \
    libboost-dev libssl-dev libprotobuf-dev protobuf-compiler libprotoc-dev libcap-dev \
    libxi-dev libsm-dev libgl-dev libasound2-dev libogg-dev libsndfile1-dev libopus-dev libpoco-dev \
    libavahi-compat-libdnssd-dev
ARG MUMBLE_VERSION=1.5.939
ARG MUMBLE_SHA256=da181098ab062a44ab7f2b65ab2b65926898ebca5d8c665ca2ce50d38cd11414
WORKDIR /src
RUN curl -fsSL --retry 5 -o mumble.tar.gz \
      "https://github.com/mumble-voip/mumble/releases/download/v${MUMBLE_VERSION}/mumble-${MUMBLE_VERSION}.tar.gz" \
    && echo "${MUMBLE_SHA256}  mumble.tar.gz" | sha256sum -c - \
    && tar xzf mumble.tar.gz --strip-components=1 && rm mumble.tar.gz
# Only parts that never touch the audio path are switched off. Nothing in src/ is patched.
RUN cmake -G Ninja -S . -B build -DCMAKE_BUILD_TYPE=Release -DBUILD_NUMBER="${MUMBLE_VERSION##*.}" \
      -Dserver=OFF -Dclient=ON -Dtests=OFF -Dplugins=OFF -Doverlay=OFF -Dtranslations=OFF -Dupdate=OFF \
      -Dspeechd=OFF -Djackaudio=OFF -Dportaudio=OFF -Dpipewire=OFF -Doss=OFF -Dg15=OFF -Dcrash-report=OFF \
      -Dwarnings-as-errors=OFF \
    && cmake --build build --target mumble

FROM base AS rig
RUN apt-get update -qq && apt-get install -y -qq \
    libqt5gui5t64 libqt5widgets5t64 libqt5svg5 libqt5network5t64 libqt5sql5-sqlite libqt5dbus5t64 libqt5concurrent5t64 \
    libsndfile1 libopus0 libpocoxml112 libpocozip112 libpocofoundation112 libasound2t64 libxi6 libsm6 libcap2-bin \
    pulseaudio pulseaudio-utils xvfb xauth iproute2 procps socat dbus dbus-x11 openssl ca-certificates python3 \
    && rm -rf /var/lib/apt/lists/*
COPY --from=client-build /src/build/mumble /usr/local/bin/mumble
COPY run.sh floor.sh pulse.sh clients.sh mkcfg.py stall.py forward.py /rig/
RUN chmod +x /rig/*.sh && ldd /usr/local/bin/mumble | (! grep 'not found') \
    && { echo "client=$(sha256sum /usr/local/bin/mumble | cut -d' ' -f1)"; \
         echo "server=$(sha256sum /usr/bin/mumble-server | cut -d' ' -f1)"; \
         dpkg-query -W -f '${Package}=${Version}\n' libopus0 pulseaudio libsndfile1 libqt5core5t64; } > /rig/versions.txt
ENTRYPOINT ["/rig/run.sh"]
