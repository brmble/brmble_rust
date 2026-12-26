# The network impairment proxy with its trace files, and the headless peer, as static Linux binaries.
#
#   docker build -f crates/brmble-testkit/Dockerfile -t brmble-netproxy .
#
# Another image, such as the container rig, can take both from it:
#
#   COPY --from=brmble-netproxy /brmble-netproxy /brmble-peer /usr/local/bin/
#   COPY --from=brmble-netproxy /traces /traces

FROM rust:1.100-alpine AS build
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY crates crates
# For libopus, which is C and built with CMake.
RUN apk add --no-cache cmake g++ make
RUN cargo build --release --locked -p brmble-testkit --bins

FROM scratch
COPY --from=build /src/target/release/brmble-netproxy /src/target/release/brmble-peer \
    /src/target/release/brmble-relay /
COPY traces /traces
ENTRYPOINT ["/brmble-netproxy"]
