# Tests the backend for PulseAudio, which only the test rig uses. No sound card and no other computer is
# involved.
#
#   docker build -f crates/brmble-device/tests/pulse.Dockerfile -t brmble-pulse-test .
#   docker run --rm brmble-pulse-test

FROM rust:1.100-bookworm
RUN apt-get update -qq && apt-get install -y -qq --no-install-recommends \
      cmake libpulse-dev pkg-config pulseaudio pulseaudio-utils \
    && rm -rf /var/lib/apt/lists/*
# The version that CI uses. There is no image with it yet. Clippy 1.100 refuses a line for Linux in lib.rs.
ENV RUSTUP_TOOLCHAIN=1.101.0
RUN rustup toolchain install $RUSTUP_TOOLCHAIN --profile minimal --component clippy
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY crates crates
# For example 5, to leave something for other work.
ARG CARGO_BUILD_JOBS
RUN cargo clippy --locked -p brmble-device -p brmble-cli --features brmble-device/pulse,brmble-cli/pulse \
      --all-targets -- -D warnings \
    && cargo test --locked -p brmble-device --features pulse --lib --test pulse --no-run \
    && cargo build --locked -p brmble-cli --features pulse --example brmble-pulse \
    && ldd target/debug/examples/brmble-pulse | grep -q libpulse \
    && cargo build --locked -p brmble-cli --bin brmble \
    && ! ldd target/debug/brmble | grep libpulse
CMD ["cargo", "test", "--locked", "-p", "brmble-device", "--features", "pulse", "--lib", "--test", "pulse", "--", \
     "--nocapture", "--test-threads", "2"]
