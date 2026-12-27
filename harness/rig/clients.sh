# Sourced by run.sh: is a failure the client's or the rig's?
#
# A client that crashes or never connects is a result of that client. The recording is still made, and it is
# silent. client-error.txt says why, and the run stays valid. Only trouble with the rig itself ends in
# rig-error.txt and exit code 3, which makes a run invalid.
WORK=${WORK:-/work}
declare -A client   # name -> process id
declare -A commands # name -> file for its commands, if it takes any

client_error() {
  echo "$*" >> "$WORK/client-error.txt"
}

await_client() { # name seconds
  local end=$((SECONDS + $2))
  until authenticated "$1"; do
    if ! kill -0 "${client[$1]}" 2>/dev/null; then
      wait "${client[$1]}"
      client_error "client $1 ended with code $? before it was connected"
      return 0
    fi
    if [ "$SECONDS" -ge "$end" ]; then
      client_error "client $1 was not connected after $2 s"
      return 0
    fi
    sleep 0.05
  done
}

still_running() { # name...
  local name
  for name in "$@"; do
    # One that failed at the start has been reported already.
    grep -qs "^client $name " "$WORK/client-error.txt" && continue
    if ! kill -0 "${client[$name]}" 2>/dev/null; then
      wait "${client[$name]}"
      client_error "client $name ended with code $? during the call"
    fi
  done
}

quit_clients() { # those that can be asked to
  local name i
  for name in "${!commands[@]}"; do
    kill -0 "${client[$name]}" 2>/dev/null || continue # reported already
    echo quit >&"${commands[$name]}"
    for i in {1..100}; do
      kill -0 "${client[$name]}" 2>/dev/null || continue 2
      sleep 0.05
    done
    client_error "client $name did not end when it was asked to"
  done
}
