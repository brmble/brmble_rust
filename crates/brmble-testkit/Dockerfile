# The network impairment proxy with its trace files, the headless peer and the program for the command
# line, as static Linux binaries.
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
# For example 8, to leave something for other work.
ARG CARGO_BUILD_JOBS
RUN cargo build --release --locked -p brmble-testkit -p brmble-cli --bins

FROM scratch
COPY --from=build /src/target/release/brmble-netproxy /src/target/release/brmble-peer \
    /src/target/release/brmble-relay /src/target/release/brmble-compare /src/target/release/brmble /
COPY traces /traces
ENTRYPOINT ["/brmble-netproxy"]
