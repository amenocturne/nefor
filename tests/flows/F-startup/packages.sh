#!/usr/bin/env bash
set -euo pipefail
source "$NEFOR_FLOW_ASSERTIONS"
repo=$NEFOR_DEV_DIR
pin=$(git -C "$repo" rev-parse HEAD)
wrong="${pin%?}0"
if [[ $wrong == "$pin" ]]; then wrong="${pin%?}1"; fi

fixture="$PWD/package-startup"
mkdir -p "$fixture/bin" "$fixture/other"
git -C "$fixture/other" init -q
git -C "$fixture/other" -c user.name=fixture -c user.email=fixture@localhost commit -qm 'Different checkout' --allow-empty
other=$(git -C "$fixture/other" rev-parse HEAD)

prepare() {
  "$NEFOR_FLOW_BIN" run --prepare-packages
}
reject() {
  local status=0
  prepare > "$fixture/stdout" 2> "$fixture/stderr" || status=$?
  test "$status" -eq 2 && test ! -s "$fixture/stdout" && test ! -e "$NEFOR_DATA_DIR/package-loader" &&
    ! grep -Fq 'Installing package loader' "$fixture/stderr"
}

export NEFOR_DATA_DIR="$fixture/dev-mismatch"
NEFOR_DEV_DIR="$fixture/other" flow_assert F-startup-05 reject
flow_assert F-startup-05 grep -Fq "nefor package commit $other. Rebuild the engine from $fixture/other" "$fixture/stderr"
flow_assert F-startup-05 grep -Fq "$pin" "$fixture/stderr"

# Missing and abbreviated stamps must give rebuild guidance even when the dev
# path cannot be queried. Override only the version binding in a disposable copy.
cp -R "$NEFOR_CONFIG_DIR" "$fixture/unstamped"
export NEFOR_DATA_DIR="$fixture/unstamped-data"
for version in 0.0.0 0.0.0-1-gabcdef; do
  {
    printf 'nefor.engine.version = function() return "%s" end\n' "$version"
    cat "$NEFOR_CONFIG_DIR/init.lua"
  } > "$fixture/unstamped/init.lua"
  NEFOR_DEV_DIR="$fixture/missing" NEFOR_CONFIG_DIR="$fixture/unstamped" flow_assert F-startup-05 reject
  flow_assert F-startup-05 grep -Fxq "nefor: engine_commit_missing: Engine $version has no exact build commit. Rebuild the engine from the Git checkout at $fixture/missing to stamp its commit." "$fixture/stderr"
done

export NEFOR_DATA_DIR="$fixture/clone-failure"
status=0
GIT_CONFIG_KEY_0="url.$fixture/missing.insteadOf" prepare > "$fixture/stdout" 2> "$fixture/stderr" || status=$?
flow_assert F-startup-05 test "$status" -eq 2
flow_assert F-startup-05 test ! -s "$fixture/stdout"
flow_assert F-startup-05 grep -Fxq "Installing package loader at $pin" "$fixture/stderr"
flow_assert F-startup-05 grep -Fq 'nefor: package_bootstrap: exit ' "$fixture/stderr"
flow_assert F-startup-05 grep -Fq "fatal: '$fixture/missing'" "$fixture/stderr"
flow_assert F-startup-05 test -z "$(ls -A "$NEFOR_DATA_DIR/package-loader")"

export NEFOR_DATA_DIR="$fixture/dev-data"
flow_assert F-startup-05 prepare > "$fixture/stdout" 2> "$fixture/stderr"
flow_assert F-startup-05 test ! -s "$fixture/stdout"
flow_assert F-startup-05 grep -Fxq "Installing package loader at $pin" "$fixture/stderr"
flow_assert F-startup-05 test "$(git -C "$NEFOR_DATA_DIR/package-loader/commit-$pin" rev-parse HEAD)" = "$pin"

cp -R "$NEFOR_CONFIG_DIR" "$fixture/installed"
cp -R "$NEFOR_CONFIG_DIR" "$fixture/mismatch"
"$repo/tools/stamp-starter-packages.sh" "$fixture/installed/config/packages.lua" "$pin"
"$repo/tools/stamp-starter-packages.sh" "$fixture/mismatch/config/packages.lua" "$wrong"
unset NEFOR_DEV_DIR
export NEFOR_DATA_DIR="$fixture/installed-mismatch" NEFOR_CONFIG_DIR="$fixture/mismatch"
flow_assert F-startup-05 reject
flow_assert F-startup-05 grep -Fq "nefor package commit $wrong. Install the matching engine and starter together." "$fixture/stderr"
flow_assert F-startup-05 grep -Fq "$pin" "$fixture/stderr"

# Exercise the production stop with an error returned by the reviewed loader.
export NEFOR_DATA_DIR="$fixture/loader-error" NEFOR_CONFIG_DIR="$fixture/installed"
blocked="$NEFOR_DATA_DIR/packages/nefor/commit-$pin"
mkdir -p "$(dirname "$blocked")"
touch "$blocked"
status=0
prepare > "$fixture/stdout" 2> "$fixture/stderr" || status=$?
flow_assert F-startup-05 test "$status" -eq 2
flow_assert F-startup-05 grep -Fxq "nefor: filesystem: Package \"nefor\": inspect install: not a directory: $blocked" "$fixture/stderr"

# Only the compiler is substituted: the Git loader and the build callback run
# normally, including publishing bin/ by a relative symlink after staging.
cat > "$fixture/bin/cargo" <<'BUILD'
#!/usr/bin/env bash
set -eu
test "$*" = 'build --release --workspace --bins --locked --target-dir target'
mkdir target
ln -s "$CARGO_TARGET_DIR/debug" target/release
printf 'build\n' >> "$PACKAGE_BUILD_LOG"
BUILD
chmod +x "$fixture/bin/cargo"
export PATH="$fixture/bin:$PATH" PACKAGE_BUILD_LOG="$fixture/build.log"
export NEFOR_DATA_DIR="$fixture/installed-data" NEFOR_CONFIG_DIR="$fixture/installed"
export NEFOR_SESSIONS_DIR="$fixture/installed-sessions"
flow_assert F-startup-05 prepare > "$fixture/stdout" 2> "$fixture/stderr"
flow_assert F-startup-05 test ! -s "$fixture/stdout"
flow_assert F-startup-05 grep -Fxq "Installing package loader at $pin" "$fixture/stderr"
flow_assert F-startup-05 grep -Fxq 'Installing nefor' "$fixture/stderr"
flow_assert F-startup-05 grep -Fxq 'Building nefor' "$fixture/stderr"
flow_assert F-startup-05 test ! -e "$NEFOR_SESSIONS_DIR"
flow_assert F-startup-05 test "$(git -C "$NEFOR_DATA_DIR/package-loader/commit-$pin" rev-parse HEAD)" = "$pin"
flow_assert F-startup-05 test "$(git -C "$NEFOR_DATA_DIR/packages/nefor/commit-$pin" rev-parse HEAD)" = "$pin"

# Invalidate the clone source: the next startup must use both cached checkouts.
export GIT_CONFIG_KEY_0="url.$fixture/missing.insteadOf"
flow_assert F-startup-05 "$NEFOR_FLOW_BIN" run --frontend cli --format json \
  --prompt 'Start the example' > "$fixture/stdout" 2> "$fixture/stderr"
flow_assert F-startup-05 jq -e '.answer == "Startup turn answered."' "$fixture/stdout"
# A CLI turn reports its session ID on stderr; package reuse itself is quiet.
flow_assert F-startup-05 bash -c '! grep -Eq "^(Installing|Building|Using) " "$1"' -- "$fixture/stderr"
flow_assert F-startup-05 test "$(cat "$PACKAGE_BUILD_LOG")" = build
flow_assert F-startup-05 test -z "$(find "$NEFOR_DATA_DIR" -name '*lockfile*' -o -name 'packages.lock')"
