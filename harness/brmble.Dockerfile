# Brmble for one side of a call in the rig, with the devices of PulseAudio.
#
# `harness compare --commit COMMIT` builds it from the files of that commit. It is not a part of the rig image,
# because then every change of Brmble would be another rig, and no older recording could be used.
#
# Debian 12 has an older C library than the rig, so the program runs there.

FROM rust:1.100-bookworm AS build
RUN apt-get update -qq && apt-get install -y -qq --no-install-recommends cmake libpulse-dev pkg-config \
    && rm -rf /var/lib/apt/lists/*
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY crates crates
ARG CARGO_BUILD_JOBS=default
RUN cargo build --release --locked -p brmble-cli --features pulse --example brmble-pulse

FROM scratch
COPY --from=build /src/target/release/examples/brmble-pulse /
