#!/bin/bash
# A whole call on this computer with real devices: `brmble check` with a server of its own.
#
# usage: check.sh ARGUMENTS OF `brmble check`, without --server
#
# The server is the official one in a container. It listens on 127.0.0.1 only, has a password that
# nobody else knows, and is removed at the end. No sound is written to disk, by nobody.
#
# Everything ends by itself, whatever happens to the rest: the program after --seconds, its own guard
# 5 s later, this script 10 s later, and the server 3 minutes later.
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

seconds=30 # as in the program
previous=
for argument in "$@"; do
  if [ "$previous" = --seconds ]; then seconds=$argument; fi
  if [[ $argument == --seconds=* ]]; then seconds=${argument#*=}; fi
  previous=$argument
done
[[ $seconds =~ ^[0-9]{1,4}$ ]] || { echo "--seconds has to be a whole number" >&2; exit 1; }
seconds=$((10#$seconds))
life=$((seconds + 180))

remove() {
  # It can be gone already, because it removes itself when it ends.
  docker rm --force "$NAME" > /dev/null 2>&1 || true
  if ! left=$(docker ps --all --quiet --filter "name=^$NAME\$") || [ -n "$left" ]; then
    echo "COULD NOT REMOVE the container $NAME. It ends by itself, at most $life s after its start" >&2
  fi
}
trap remove EXIT

for _ in 1 2 3 4 5; do
  address=127.0.0.1:$((20000 + RANDOM % 20000))
  docker run --detach --rm --name "$NAME" --publish "$address:64738/tcp" --publish "$address:64738/udp" \
    --env MUMBLE_CONFIG_SERVERPASSWORD --entrypoint timeout \
    "${SERVER:-mumblevoip/mumble-server:v1.5.939}" --kill-after=5 "$life" /entrypoint.sh /usr/bin/mumble-server \
    > /dev/null && break
  docker rm --force "$NAME" > /dev/null 2>&1 || true
done
end=$((SECONDS + 60))
until docker logs "$NAME" 2>&1 | grep "Server listening on" > /dev/null; do
  ((SECONDS < end)) || { echo "the server did not start" >&2; exit 1; }
  sleep 0.2
done

code=0
timeout --foreground --kill-after=2 $((seconds + 10)) "$BRMBLE" check --server "$address" "$@" || code=$?
case $code in
  2) echo "brmble did not end in time, and stopped itself" >&2 ;;
  124 | 137) echo "brmble did not end in time, and was stopped from outside" >&2 ;;
esac
exit "$code"
