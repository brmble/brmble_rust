# The app without its window, the clicks and the network proxy, from the files of one commit. See ../brmble.Dockerfile.
#
# The target folder is kept between two builds, because the six faults on purpose are six builds. cargo looks at the
# time of a file and not at what is in it, and an older commit has older files. So every file of ours is new each time.

FROM rust:1.100-bookworm AS build
RUN apt-get update -qq && apt-get install -y -qq --no-install-recommends cmake libpulse-dev pkg-config \
    && rm -rf /var/lib/apt/lists/*
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY crates crates
ARG CARGO_BUILD_JOBS=default
RUN --mount=type=cache,target=/src/target --mount=type=cache,target=/usr/local/cargo/registry \
    find crates -type f -exec touch {} + \
    && cargo build --release --locked -p brmble-app -p brmble-device -p brmble-testkit \
         --features brmble-app/pulse,brmble-device/pulse \
         --example mute-talker --example pulse-clicks --example encoder --bin brmble-netproxy --bin brmble-peer \
    && mkdir /programs \
    && cd target/release \
    && cp examples/mute-talker examples/pulse-clicks examples/libencoder.so brmble-netproxy brmble-peer /programs/

FROM scratch
COPY --from=build /programs/ /
