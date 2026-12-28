# check=skip=FromPlatformFlagConstDisallowed
# The server of the line test: one static program and nothing else.
#
#   docker build --platform linux/amd64 -f crates/brmble-line/Dockerfile -t brmble-line:COMMIT .
#
# The same commit gives the same program, byte for byte. GitHub builds it twice and compares. It is always for
# linux/amd64, also when another kind of computer builds it.

FROM --platform=linux/amd64 rust:1.100-alpine@sha256:1906bb6dd3d6de828a5b0707f06fb35c1f1de4e79c3bceb0193df54e7caa6d32 AS build
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY crates crates
# For example 8, to leave something for other work.
ARG CARGO_BUILD_JOBS
RUN cargo build --release --locked -p brmble-line --bins

# Only for the test of the container, see container/test.sh.
FROM --platform=linux/amd64 scratch AS client
COPY --from=build /src/target/release/line-test /
ENTRYPOINT ["/line-test"]

FROM --platform=linux/amd64 scratch AS server
COPY --from=build /src/target/release/line-server /
USER 65532:65532
ENTRYPOINT ["/line-server"]
