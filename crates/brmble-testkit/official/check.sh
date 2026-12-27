#!/bin/bash
# Voice in both directions between our client and the official one, and how the official client shows
# a muted user of ours after a reconnect.
#
# usage: check.sh FOLDER [SPEECH.wav]    an empty folder for the recordings and screenshots
#
# With SPEECH.wav, one channel at 48 kHz, it is another test: a call with that speech there and back,
# with our program for the command line and between two official clients. See result.txt.
#
#   RIG      image with the official client, mumble-rig by default (spikes/audio-research/rig)
#   SERVER   server image, 1.5.939 by default
#   PREFIX   start of the names of everything in Docker
#   JOBS     processors for the build, all by default
#
# Everything talks inside a Docker network of its own; no port is opened on this computer. Only the
# last part needs eyes: after.png must show the user "muted" with a crossed-out microphone.
set -euo pipefail
export MSYS_NO_PATHCONV=1
RIG=${RIG:-mumble-rig}
SERVER=${SERVER:-mumblevoip/mumble-server:v1.5.939}
NAME=${PREFIX:-brmble-test}-official-$RANDOM$RANDOM
mkdir -p "$1"
WORK=$(cd "$1" && (pwd -W 2> /dev/null || pwd))
[ -z "${2:-}" ] || cp "$2" "$WORK/speech.wav"
cd "$(dirname "$0")/../../.."

docker build --quiet ${JOBS:+--build-arg CARGO_BUILD_JOBS="$JOBS"} --tag "$NAME-tools" --file crates/brmble-testkit/Dockerfile .
docker build --quiet --build-arg RIG="$RIG" --build-arg TOOLS="$NAME-tools" --tag "$NAME" \
  crates/brmble-testkit/official
cleanup() {
  rm -f "$WORK/server.key"
  docker rm --force "$NAME-server" "$NAME-client" > /dev/null 2>&1 || true
  docker network rm "$NAME" > /dev/null 2>&1 || true
  docker rmi "$NAME" "$NAME-tools" > /dev/null 2>&1 || true
}
trap cleanup EXIT
docker network create "$NAME" > /dev/null

# A server that nobody else can mistake for theirs.
MUMBLE_CONFIG_SERVERPASSWORD=$(openssl rand -hex 16)
export MUMBLE_CONFIG_SERVERPASSWORD BRMBLE_PASSWORD=$MUMBLE_CONFIG_SERVERPASSWORD
openssl req -x509 -newkey rsa:2048 -nodes -keyout "$WORK/server.key" -out "$WORK/server.pem" -days 30 \
  -subj "/CN=server" -addext "subjectAltName=DNS:server" 2> /dev/null
docker run --detach --name "$NAME-server" --network "$NAME" --network-alias server --volume "$WORK:/work" \
  --env MUMBLE_CONFIG_SERVERPASSWORD --env MUMBLE_CONFIG_SSLCERT=/work/server.pem \
  --env MUMBLE_CONFIG_SSLKEY=/work/server.key --env PUID=0 --env PGID=0 "$SERVER" > /dev/null
# Without the password that the server makes for its administrator.
server_log() {
  docker logs "$NAME-server" 2>&1 | grep -v SuperUser
}
end=$((SECONDS + 60))
until server_log | grep "Server listening on" > /dev/null; do
  ((SECONDS < end)) || { server_log; echo "the server did not start" >&2; exit 1; }
  sleep 0.2
done
status=0
docker run --name "$NAME-client" --network "$NAME" --volume "$WORK:/work" --env BRMBLE_PASSWORD "$NAME" || status=$?
server_log > "$WORK/server.log"
exit $status
