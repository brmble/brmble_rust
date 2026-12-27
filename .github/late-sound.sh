#!/bin/bash
# Temporary, see workflows/late-sound.yml: takes parts of the change out. Each time a test has to fail.
capture=crates/brmble-engine/src/capture.rs
permission=crates/brmble-engine/src/capture/permission.rs
sending=crates/brmble-client/src/call/sending.rs
gap='/^        self.permission.end_last_word();$/d'
mute='/^        self.muted = true;$/{n;d}'
gone='s/if self.is_gone {/if false \&\& self.is_gone {/'
back='/^        self.is_gone = false;$/d'
bad=0

try() {
  local name=$1 log=/tmp/out.txt
  shift
  while [ $# -gt 0 ]; do
    cp "$2" /tmp/before
    sed -i "$1" "$2"
    cmp -s "$2" /tmp/before && { echo "$name: nothing was taken out"; bad=1; }
    shift 2
  done
  cargo test -p brmble-client -p brmble-engine --lib --locked --no-fail-fast -- call::sending capture::permission > "$log" 2>&1
  echo "== without $name"
  grep -E '^error|\.\.\. FAILED|^[0-9]+ times|^test result' "$log" | cut -c1-700
  grep -q 'test result: FAILED' "$log" || { echo "NOT NOTICED"; bad=1; }
  git checkout -q -- crates
}

try "all of it" "$gap" $capture "$mute" $permission "$gone" $sending
try "the end after lost sound" "$gap" $capture
try "the end after a mute" "$mute" $permission
try "the release without a microphone" "$gone" $sending
try "the way back" "$back" $sending
exit $bad
