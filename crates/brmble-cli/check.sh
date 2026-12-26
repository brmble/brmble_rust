#!/bin/bash
# A whole call on this computer with real devices: `brmble check` with a server of its own.
#
# usage: check.sh ARGUMENTS OF `brmble check`, without --server
#
# The server is the official one in a container. It listens on 127.0.0.1 only, has a password that
# nobody else knows, and is removed at the end. No sound is written to disk, by nobody.
#
#   BRMBLE   the program, target/release/brmble by default
#   SERVER   server image, 1.5.939 by default
#   PREFIX   start of the name of the container
set -euo pipefail
export MSYS_NO_PATHCONV=1
BRMBLE=${BRMBLE:-$(dirname "$0")/../../target/release/brmble}
NAME=${PREFIX:-brmble-test}-check-$RANDOM$RANDOM
MUMBLE_CONFIG_SERVERPASSWORD=$(openssl rand -hex 16)
export MUMBLE_CONFIG_SERVERPASSWORD BRMBLE_PASSWORD=$MUMBLE_CONFIG_SERVERPASSWORD
trap 'docker rm --force "$NAME" > /dev/null 2>&1 || true' EXIT

for _ in 1 2 3 4 5; do
  address=127.0.0.1:$((20000 + RANDOM % 20000))
  docker run --detach --rm --name "$NAME" --publish "$address:64738/tcp" --publish "$address:64738/udp" \
    --env MUMBLE_CONFIG_SERVERPASSWORD "${SERVER:-mumblevoip/mumble-server:v1.5.939}" > /dev/null && break
  docker rm --force "$NAME" > /dev/null 2>&1 || true
done
end=$((SECONDS + 60))
until docker logs "$NAME" 2>&1 | grep "Server listening on" > /dev/null; do
  ((SECONDS < end)) || { echo "the server did not start" >&2; exit 1; }
  sleep 0.2
done
"$BRMBLE" check --server "$address" "$@"
