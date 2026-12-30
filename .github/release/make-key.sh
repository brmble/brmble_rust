#!/bin/bash
# Makes the key that signs our releases, and gives the secret half straight to GitHub. For the owner, once.
#
# In PowerShell, in the folder of the repository, with Git for Windows and gh:
#   & "C:\Program Files\Git\bin\bash.exe" .github\release\make-key.sh
#
# It shows the public half only. The secret half is in the memory of this script and in two pipes. It is in no file, in no
# argument of a program and not in the history of the shell. Nobody can read it back from GitHub, and there is no copy.
set -euo pipefail
set +x
umask 077

repo=brmble/brmble_rust
name=UPDATE_KEY
stop() { echo "Nothing was made: $*" >&2; exit 1; }

command -v openssl > /dev/null || stop "there is no openssl here. Start this with the bash of Git for Windows"
command -v gh > /dev/null || stop "there is no gh here"

# The place has to be closed before the key goes in: it asks somebody, and only the branch main gets there. A tag can be
# called main too.
place="repos/$repo/environments/release"
rules=$(gh api "$place" --jq '[.protection_rules[].type] | join(" ")') || stop "$repo has no environment 'release' yet"
[[ " $rules " == *" required_reviewers "* ]] || stop "the environment asks nobody for a click"
open=$(gh api "$place/deployment-branch-policies" --jq '[.branch_policies[] | "\(.type) \(.name)"] | join(", ")') ||
  stop "GitHub does not say for which branches the environment is open"
[ "$open" = "branch main" ] ||
  stop "the environment has to be open for the branch main alone. It is open for: ${open:-everything}"

# A new key makes every program out there unable to update. So it never takes the place of one that is there. "all" shows
# that GitHub answered, also if there is no secret at all.
there=$(gh api "$place/secrets?per_page=100" --jq '[.secrets[].name, "all"] | join(" ")') ||
  stop "GitHub does not say which secrets it has"
[[ "$there" == *all ]] || stop "GitHub does not say which secrets it has"
[[ " $there " != *" $name "* ]] || stop "$name is there already. Ask before you replace it"

secret=$(openssl genpkey -algorithm ed25519)
public=$(printf '%s\n' "$secret" | openssl pkey -pubout -outform DER | tail -c 32 | od -An -v -tx1 | tr -d ' \n')
[[ "$public" =~ ^[0-9a-f]{64}$ ]] || stop "openssl made something else"
printf '%s\n' "$secret" | gh secret set "$name" --repo "$repo" --env release
unset secret

echo
echo "Done. This is the public half, which everybody may see:"
echo "$public"
