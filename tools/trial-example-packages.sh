#!/usr/bin/env bash
# Owner-only acceptance check. Builds local artifacts; never pushes or publishes.
set -euo pipefail
if [[ $# != 1 || ! $1 =~ ^([0-9a-f]{40}|[0-9a-f]{64})$ ]]; then
  echo "usage: $0 <full nefor commit>" >&2
  exit 2
fi
pin=$1
repo=$(cd "$(dirname "$0")/.." && pwd -P)
cd "$repo"
head=$(git rev-parse --verify HEAD)
if [[ $head != "$pin" ]]; then
  echo "Trial revision $pin does not match HEAD $head." >&2
  exit 2
fi
changes=$(git status --porcelain --untracked-files=all)
if [[ -n $changes ]]; then
  echo 'Run the trial from a clean checkout (including untracked files).' >&2
  exit 2
fi
# --no-local clone needs the objects reachable from an advertised ref.
if [[ -z $(git for-each-ref --contains "$pin" --format='%(refname)' refs/heads) ]]; then
  echo 'Check out a local branch containing the trial commit before running.' >&2
  exit 2
fi
case "$(uname -s)/$(uname -m)" in
  Darwin/arm64) target=aarch64-apple-darwin ;;
  Linux/aarch64) target=aarch64-unknown-linux-gnu ;;
  Linux/x86_64) target=x86_64-unknown-linux-gnu ;;
  *) echo 'Unsupported native package host.' >&2; exit 2 ;;
esac
limit=$(command -v gtimeout || command -v timeout) || {
  echo 'Install GNU timeout (timeout or gtimeout) before running.' >&2; exit 2;
}
mkdir -p "$repo/tmp"
trial=$(mktemp -d "$repo/tmp/example-trial.XXXXXX")
echo "Trial files and logs: $trial"
trap 'rc=$?; if (( rc != 0 )); then echo "Trial failed ($rc); inspect $trial" >&2; fi' EXIT
unset NEFOR_VERSION_OVERRIDE NEFOR_BUILD_REVISION
CARGO_TARGET_DIR="$trial/cargo-target" "$limit" -k 30s 45m \
  just package "$target" "$trial/package" "$pin" > "$trial/package.log" 2>&1
bundle="$trial/package/nefor-$target"
engine="$bundle/bin/nefor"
test -x "$engine"
cp -R "$bundle/share/nefor/examples/nefor-agent" "$trial/match"
cp -R "$trial/match" "$trial/mismatch"
marker="local nefor_commit = \"$pin\" -- installed nefor commit"
packages="$trial/mismatch/config/packages.lua"
if [[ $(grep -Fxc "$marker" "$packages") != 1 ]]; then
  echo "Missing or duplicate bundled example agent commit marker in $packages" >&2
  exit 1
fi
wrong="${pin%?}0"
if [[ $wrong == "$pin" ]]; then wrong="${pin%?}1"; fi
sed "s/^$marker\$/local nefor_commit = \"$wrong\" -- installed nefor commit/" "$packages" > "$packages.changed"
mv "$packages.changed" "$packages"

# The producer above may use Cargo; startup below cannot. Keep a tripwire
# even on hosts where the system tool directories contain the Rust toolchain.
mkdir -p "$trial/no-rust"
cat > "$trial/no-rust/cargo" <<'TRIPWIRE'
#!/bin/sh
printf '%s\n' "$0 $*" >> "$TRIAL_RUST_LOG"
exit 97
TRIPWIRE
chmod +x "$trial/no-rust/cargo"
ln -s cargo "$trial/no-rust/rustc"
ln -s cargo "$trial/no-rust/rustup"
export PATH="$trial/no-rust:/usr/bin:/bin" TRIAL_RUST_LOG="$trial/rust.log"
unset CARGO_HOME CARGO_TARGET_DIR RUSTUP_HOME
export HOME="$trial/home" TMPDIR="$trial/temp"
export XDG_CONFIG_HOME="$HOME/config" XDG_DATA_HOME="$HOME/data" XDG_CACHE_HOME="$HOME/cache" XDG_STATE_HOME="$HOME/state"
mkdir -p "$HOME" "$TMPDIR"
unset NEFOR_DEV_DIR NEFOR_EXECUTABLE_ROOT NEFOR_LOG_STDERR NEFOR_MOCK_PROVIDER_SCRIPT GIT_CONFIG_PARAMETERS GIT_DIR GIT_WORK_TREE GIT_COMMON_DIR
export GIT_CONFIG_NOSYSTEM=1 GIT_CONFIG_GLOBAL=/dev/null GIT_CONFIG_COUNT=1 GIT_TERMINAL_PROMPT=0
# Real clone/checkout through upload-pack; does NOT verify the public Nefor fetch.
export GIT_CONFIG_KEY_0="url.$repo.insteadOf" GIT_CONFIG_VALUE_0=https://github.com/amenocturne/nefor.git
# The nefor rewrite is local; the pinned da package still clones over HTTPS.
export GIT_ALLOW_PROTOCOL=file:https
start() {
  NEFOR_CONFIG_DIR="$trial/$1" NEFOR_SESSIONS_DIR="$trial/$1-sessions" GIT_TRACE="$trial/$1-git.log" \
    NEFOR_DEFAULT_PROVIDER=mock-plugin NEFOR_DEFAULT_MODEL=mock-model NEFOR_TEST_FAST_MOCK=1 \
    NEFOR_ENABLE_CHATGPT=0 NEFOR_ENABLE_OLLAMA=0 NEFOR_ENABLE_OPENROUTER=0 \
    "$limit" -k 30s "$2" "$engine" --config "$trial/$1" --data-dir "$trial/$1-data" \
      --log-file "$trial/$1-engine.log" run --frontend cli --format json --prompt 'Show the mock demo help' \
      > "$trial/$1.out" 2> "$trial/$1.err"
}
status=0
start mismatch 30s || status=$?
test "$status" -eq 2
test ! -e "$trial/mismatch-data/package-loader"
test ! -s "$trial/mismatch-git.log"
grep -F 'nefor: engine_and_package_differ:' "$trial/mismatch.err" | grep -F "$pin" | \
  grep -F "nefor package commit $wrong. Install the matching engine and example agent together."

start match 3m
grep -Fq '**MOCK PROVIDER**' "$trial/match.out"
test ! -e "$TRIAL_RUST_LOG"
data="$trial/match-data"
grep -Fx "Installing package loader at $pin" "$trial/match.err"
if grep -Fxq 'Building nefor' "$trial/match.err"; then
  echo 'Unexpected Nefor build during packaged startup.' >&2
  exit 1
fi
test "$(git -C "$data/package-loader/commit-$pin" rev-parse HEAD)" = "$pin"
package="$data/packages/nefor/commit-$pin"
test "$(git -C "$package" rev-parse HEAD)" = "$pin"
test ! -e "$package/target"
test ! -e "$package/bin"
test -x "$data/packages/da/tag-v0%2e3%2e0/bin/da"
test -d "$trial/match-sessions"
echo "PASS: local Git manager and nefor package checked out $pin; shipped plugins answered a mock CLI turn without Cargo; mismatch stopped before Git."
