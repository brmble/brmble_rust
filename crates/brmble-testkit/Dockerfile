# The network impairment proxy as one static Linux binary, with the trace files.
#
#   docker build -f crates/brmble-testkit/Dockerfile -t brmble-netproxy .
#
# Another image, such as the container rig, can take both from it:
#
#   COPY --from=brmble-netproxy /brmble-netproxy /usr/local/bin/
#   COPY --from=brmble-netproxy /traces /traces

FROM rust:1.100-alpine AS build
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY crates crates
# For libopus, which is C and built with CMake.
RUN apk add --no-cache cmake g++ make
RUN cargo build --release --locked -p brmble-testkit --bin brmble-netproxy

FROM scratch
COPY --from=build /src/target/release/brmble-netproxy /brmble-netproxy
COPY traces /traces
ENTRYPOINT ["/brmble-netproxy"]
