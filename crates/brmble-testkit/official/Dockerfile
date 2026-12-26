# The Mumble rig with our headless peer in it, see check.sh.
#
# RIG is an image with the official client, PulseAudio, Xvfb and libopus, such as the one from
# spikes/audio-research/rig.
ARG RIG=mumble-rig

# A static program, so that it runs in any Linux container.
FROM rust:1.100-alpine AS build
RUN apk add --no-cache musl-dev gcc
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY crates crates
RUN --mount=type=cache,target=/usr/local/cargo/registry --mount=type=cache,target=/src/target \
    cargo build --release --locked --jobs 6 --package brmble-testkit --bin brmble-peer --bin brmble-relay \
    && cp target/release/brmble-peer target/release/brmble-relay /usr/local/bin/

FROM ${RIG}
COPY --from=build /usr/local/bin/brmble-peer /usr/local/bin/brmble-relay /usr/local/bin/
COPY crates/brmble-testkit/official/run.sh crates/brmble-testkit/official/tones.py /official/
ENTRYPOINT ["bash", "/official/run.sh"]
