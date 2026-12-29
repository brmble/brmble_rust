#!/bin/bash
# Tests the server in the container that it will run in, with all its limits, and with the two rules of the host around
# it. Needs docker with compose and nothing else, and no root.
#
#   container/test.sh [SECONDS]     how long the three clients measure, 600 if not given
#   JOBS=2 WORK=/somewhere ...      build with 2 threads, and keep the files there and not in /tmp
#
# The rules are set inside the network of the container, by a second container. So this machine keeps its own. The two
# files with rules are only for that, and never for a host. What it cannot test is the rule about the country.
set -euo pipefail

seconds=${1:-600}
here=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$here/../../.." && pwd)
work=$(mktemp -d "${WORK:-/tmp}/line-XXXXXX")
port=45992
# The server reads one that belongs to it alone, and this test one of its own.
codes=$work/own-codes.txt
export LINE_COMMIT=test LINE_PORT=$port LINE_CODES=$work/codes.txt
compose=(docker compose --project-name brmble-line-test --file "$here/../compose.yml")

say() { printf '\n== %s\n' "$*"; }
fail() { echo "FAILED: $*"; exit 1; }

clean() {
    docker rm --force line-{inside,outside,short} line-client-{0,1,2,3,4} > "$work/rm.log" 2>&1 || true
    "${compose[@]}" down --timeout 1 > "$work/down.log" 2>&1 || true
}
trap clean EXIT

# Two containers stay up for the test: one in the network of the server, and one that comes in from outside, by way of
# the published port.
within() { docker exec line-inside "$@"; }
outside() { docker exec line-outside "$@"; }
send() { outside python3 /test/send.py "$host" "$port" "$@"; }

# check [OPTION] NAME...: the files of those clients.
check() { outside python3 /test/check.py "$@"; }

counter() { within nft list counter inet line_in "$1" | sed -n 's/.*packets \([0-9]*\).*/\1/p'; }

# Packets that the server read, and packets for which its queue had no room.
udp() { within cat /proc/net/snmp | awk '/^Udp: [0-9]/ { print $2, $6 }'; }

log() { docker logs "$server" 2>&1; }

start() {
    # Docker writes down what a container prints, unless it is told not to.
    (umask 077 && docker run --rm --log-driver none brmble-line:test new-codes 8 > "$codes")
    docker run --rm --volume "$work:/data" brmble-line-tools:test \
        install -o 65532 -g 65532 -m 0400 /data/own-codes.txt /data/codes.txt
    [ "$(stat -c '%u %a' "$LINE_CODES")" = "65532 400" ] || fail "others can read the codes"
    docker rm --force line-inside > "$work/rm.log" 2>&1
    "${compose[@]}" down --timeout 1 > "$work/down.log" 2>&1
    "${compose[@]}" up --detach > "$work/up.log" 2>&1 || { cat "$work/up.log"; exit 1; }
    server=$("${compose[@]}" ps --quiet line)
    host=$(docker inspect --format '{{range .NetworkSettings.Networks}}{{.Gateway}}{{end}}' "$server")
    docker run --detach --name line-inside --network "container:$server" --cap-add NET_ADMIN \
        brmble-line-tools:test sleep infinity > "$work/run.log"
}

# client CODE SECONDS NAME: measures with that code. Never fails, the check of the file does.
client() {
    local folder=$work/$3
    mkdir -p "$folder"
    { echo "server $host:$port"; sed -n "$(($1 + 1))p" "$codes"; } > "$folder/line.txt"
    docker run --rm --name "line-client-$1" --network host --user "$(id -u):$(id -g)" \
        --volume "$folder:/data" brmble-line-client:test --file /data/line.txt --folder /data \
        --connection cable --seconds "$2" > "$folder/screen.txt" 2>&1 || true
}

# Waits until that client measures.
begun() {
    for _ in $(seq 100); do
        ! grep -qs "^began" "$work/$1"/line-test-?.txt || return 0
        sleep 0.2
    done
    fail "client $1 does not begin: $(tail -c 300 "$work/$1/screen.txt")"
}

# Nothing that anybody can read has a code or an address in it.
says_nothing() {
    local code
    while read -r _ _ code; do
        ! grep -q "${code:0:8}" "$@" || fail "there is a code in $*"
    done < "$codes"
    ! grep -Eq '[0-9]+\.[0-9]+\.[0-9]+\.[0-9]+' "$@" || fail "there is an address in $*"
}

say "Build it twice, and get the same program"
build() {
    docker build --quiet --file "$here/../Dockerfile" ${JOBS:+--build-arg "CARGO_BUILD_JOBS=$JOBS"} \
        "$@" "$root" > "$work/build.log"
}
program() {
    local id
    id=$(docker create "$1")
    docker cp "$id:/line-server" - | tar --extract --to-stdout | sha256sum | cut -d' ' -f1
    docker rm "$id" > "$work/rm.log"
}
build --target server --tag brmble-line:test
build --target client --tag brmble-line-client:test
docker build --quiet --tag brmble-line-tools:test "$here" > "$work/build.log"
build --target server --tag brmble-line:again --no-cache
first=$(program brmble-line:test)
again=$(program brmble-line:again)
echo "line-server $first"
[ "$first" = "$again" ] || fail "the second one is $again"
# As on a computer of another kind.
build --target server --tag brmble-line:other --platform linux/arm64
other=$(program brmble-line:other)
[ "$first" = "$other" ] || fail "built for another platform it is $other"

say "One that lasts a minute ends by itself"
docker run --detach --name line-outside --network host --volume "$work:/data:ro" \
    brmble-line-tools:test sleep infinity > "$work/run.log"
start
docker run --detach --name line-short --network none --volume "$LINE_CODES:/codes.txt:ro" \
    brmble-line:test --port 1024 --codes /codes.txt --minutes 1 > "$work/short.log"

say "Nobody can read the codes from outside"
docker inspect "$server" > "$work/inspect.txt"
while read -r _ _ code; do
    ! grep -q "$code" "$work/inspect.txt" || fail "docker inspect shows a code"
done < "$codes"

say "Only answers may leave"
docker exec --detach line-outside python3 -m http.server 45993 --bind "$host"
sleep 2
out() { within wget -q -O /dev/null -T 3 "http://$host:45993/"; }
out || fail "without the rule it should reach the host, so this test says nothing"
within nft -f /test/answers-only.nft
! out 2> "$work/out.log" || fail "it can start a connection"
outside pkill -f http.server
within nft -D port=$port -f /test/filter.nft

say "Three clients for $seconds s, with both rules. There is no room for a fourth"
client 0 "$seconds" a & client 1 "$seconds" b & client 2 "$seconds" c &
begun a; begun b; begun c
client 3 5 d
grep -q "no room" "$work/d/screen.txt" || fail "the fourth client: $(tail -3 "$work/d/screen.txt")"
wait
check --calm a b c
[ "$(counter refused)" = 0 ] || fail "the filter took something away"
echo "The filter let $(counter taken) packets in and took none away"

say "Three stalls of 10 s that end at the same moment get through"
sleep 6
taken=$(counter taken)
sent=$(send 104 3000 0.5 3000)
echo "$(($(counter taken) - taken)) of $sent"
[ "$sent" = 3000 ] && [ "$(counter refused)" = 0 ] || fail "the filter refused $(counter refused) of them"

say "Another size does not get through"
taken=$(counter taken) refused=$(counter refused) sent=0
for size in 0 103 105 1400; do
    sent=$((sent + $(send $size 500 0.4)))
done
[ "$(counter taken)" = "$taken" ] || fail "the filter let $(($(counter taken) - taken)) in"
[ $(($(counter refused) - refused)) = "$sent" ] || fail "sent $sent, refused $(counter refused)"
echo "$sent packets refused"

say "900 a second do not get through"
sleep 6
taken=$(counter taken)
sent=$(send 104 900 20)
taken=$(($(counter taken) - taken))
echo "$taken of $sent got through in 20 s"
[ "$taken" -le 15100 ] && [ "$taken" -lt "$sent" ] || fail "that is too much"

say "Junk of the right size fills the filter, and only its counter knows"
sleep 6
refused=$(counter refused)
client 3 30 j &
begun j
echo "$(send 104 5000 15) sent"
wait
refused=$(($(counter refused) - refused))
echo "The filter refused $refused"
[ "$refused" -gt 50000 ] || fail "it did not fill"
# At both ends this looks like a bad line. So the minutes in which that counter goes up may not count.
! check j || fail "the file explains it now, so the rule about those minutes can go"

say "The server stands still for 8 s, and its queue gets full. No filter from here on"
log > "$work/log-1.txt"
says_nothing "$work/log-1.txt" "$work"/{a,b,c}/{screen,line-test-?}.txt
start
client 0 40 e & client 1 40 f & client 2 40 g &
begun e; begun f; begun g
sleep 10
docker pause "$server" > "$work/pause.log"
sleep 8
docker unpause "$server" > "$work/pause.log"
wait
check --stood e f g

say "5,000 packets of junk in each second, next to a client"
start
client 3 30 h &
begun h
echo "$(send 104 5000 20) sent"
wait
check h

say "Junk as fast as it comes, with half a processor. The client does not get through then"
client 4 30 i &
begun i
before=$(udp)
for _ in 1 2 3; do send 104 0 15 & done | paste -sd' '
after=$(udp)
wait
echo "$before $after" | awk '{ printf "%.0f a second were read, and for %.0f there was no room\n", ($3 - $1) / 15, ($4 - $2) / 15 }'
echo "$before $after" | awk '{ exit ($3 - $1) / 15 < 6000 }' || fail "it cannot read ten times what the filter lets in"
check --only-look i

say "Docker can stop it at once"
began=$(date +%s%N)
docker stop "$server" > "$work/stop.log"
took=$((($(date +%s%N) - began) / 1000000))
log | tee "$work/log-2.txt"
says_nothing "$work/log-2.txt"
echo "after $took ms, with $(docker inspect --format '{{.State.ExitCode}}' "$server")"
[ "$took" -lt 3000 ] || fail "that took too long"

[ "$(docker wait line-short)" = 0 ] || fail "the one that lasts a minute"
docker logs line-short 2>&1 | tee "$work/short.txt"
grep -q "the time is over" "$work/short.txt" || fail "it does not say why it ended"

say "All of it is good"
