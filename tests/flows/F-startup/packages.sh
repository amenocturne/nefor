#!/usr/bin/env bash
set -euo pipefail
source "$NEFOR_FLOW_ASSERTIONS"
repo=$NEFOR_DEV_DIR
pin=$(git -C "$repo" rev-parse HEAD)
wrong="${pin%?}0"
if [[ $wrong == "$pin" ]]; then wrong="${pin%?}1"; fi

fixture=$(mktemp -d "${TMPDIR:?package fixture requires TMPDIR}/package startup.XXXXXX")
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

# A named checkout is used as it is: one that is not a Git checkout stops
# startup before anything else, and says how to fix it.
export NEFOR_DATA_DIR="$fixture/missing-checkout"
NEFOR_DEV_DIR="$fixture/missing" flow_assert F-startup-05 reject
flow_assert F-startup-05 grep -Fxq "nefor: package_checkout: $fixture/missing is not a Git checkout of nefor ($fixture/missing/.git: not a Git directory or link). Point NEFOR_DEV_DIR at a nefor checkout, or unset it to use the pinned package." "$fixture/stderr"

# Missing and abbreviated stamps must give rebuild guidance. Override only the
# engine's version binding.
export NEFOR_DATA_DIR="$fixture/unstamped-data"
for version in 0.0.0 0.0.0-1-gabcdef; do
  NEFOR_FLOW_ENGINE_VERSION="$version" NEFOR_DEV_DIR="$fixture/other" flow_assert F-startup-05 reject
  flow_assert F-startup-05 grep -Fxq "nefor: engine_commit_missing: Engine $version has no exact build commit. Rebuild the engine from the Git checkout at $fixture/other to stamp its commit." "$fixture/stderr"
done

cp -R "$NEFOR_CONFIG_DIR" "$fixture/installed"
cp -R "$NEFOR_CONFIG_DIR" "$fixture/mismatch"
"$repo/tools/stamp-example-packages.sh" "$fixture/installed/config/packages.lua" "$pin"
"$repo/tools/stamp-example-packages.sh" "$fixture/mismatch/config/packages.lua" "$wrong"
unset NEFOR_DEV_DIR
export NEFOR_DATA_DIR="$fixture/installed-mismatch" NEFOR_CONFIG_DIR="$fixture/mismatch"
flow_assert F-startup-05 reject
flow_assert F-startup-05 grep -Fq "nefor package commit $wrong. Install the matching engine and example agent together." "$fixture/stderr"
flow_assert F-startup-05 grep -Fq "$pin" "$fixture/stderr"

export NEFOR_DATA_DIR="$fixture/clone-failure" NEFOR_CONFIG_DIR="$fixture/installed"
status=0
GIT_CONFIG_KEY_0="url.$fixture/missing.insteadOf" prepare > "$fixture/stdout" 2> "$fixture/stderr" || status=$?
flow_assert F-startup-05 test "$status" -eq 2
flow_assert F-startup-05 test ! -s "$fixture/stdout"
flow_assert F-startup-05 grep -Fxq "Installing package loader at $pin" "$fixture/stderr"
flow_assert F-startup-05 grep -Fq 'nefor: package_bootstrap: exit ' "$fixture/stderr"
flow_assert F-startup-05 grep -Fq "fatal: '$fixture/missing'" "$fixture/stderr"
entries=$(ls -A "$NEFOR_DATA_DIR/package-loader")
flow_assert F-startup-05 test -z "$entries"
flow_assert F-startup-05 test ! -e "$NEFOR_DATA_DIR/packages"

# Exercise the production stop with an error returned by the reviewed loader.
export NEFOR_DATA_DIR="$fixture/loader-error" NEFOR_CONFIG_DIR="$fixture/installed"
blocked="$NEFOR_DATA_DIR/packages/nefor/commit-$pin"
mkdir -p "$(dirname "$blocked")"
touch "$blocked"
status=0
prepare > "$fixture/stdout" 2> "$fixture/stderr" || status=$?
flow_assert F-startup-05 test "$status" -eq 2
flow_assert F-startup-05 grep -Fxq "nefor: filesystem: Package \"nefor\": inspect install: not a directory: $blocked" "$fixture/stderr"

# Model an unpacked release using copies of real binaries. No compiled plugin
# is on PATH or in either pinned checkout. A first CLI turn must actually
# reach the shipped MAG and mock-provider processes, not just prepare packages.
bundle="$fixture/release with space"
plugins="$bundle/share/nefor/plugins"
mkdir -p "$bundle/bin" "$plugins"
# As tools/bundle-release.sh lays it out: nefor and its private programs sit
# with the plugins, and bin/nefor links there.
for name in nefor nefor-engine nefor-private-broker nefor-lua-executor tool-gate basic-tools git-worktree mag-plugin mock-plugin; do
  cp "$CARGO_TARGET_DIR/debug/$name" "$plugins/$name"
done
ln -s ../share/nefor/plugins/nefor "$bundle/bin/nefor"
cat > "$fixture/bin/cargo" <<'TRIPWIRE'
#!/bin/sh
printf '%s\n' "$0 $*" >> "$PACKAGE_BUILD_LOG"
exit 97
TRIPWIRE
chmod +x "$fixture/bin/cargo"
ln -s cargo "$fixture/bin/rustc"
ln -s cargo "$fixture/bin/rustup"
# Keep the fixture's Git and jq available but no Rust toolchain. Poison the
# Cargo target and legacy executable override to catch the wrong root choice.
for command in git jq; do
  ln -s "$(command -v "$command")" "$fixture/bin/$command"
done
export PATH="$fixture/bin:/usr/bin:/bin" PACKAGE_BUILD_LOG="$fixture/build.log"
export CARGO_TARGET_DIR="$fixture/no-target" NEFOR_EXECUTABLE_ROOT="$fixture/no-override"
export NEFOR_CONFIG_DIR="$fixture/installed" NEFOR_DATA_DIR="$fixture/installed-data"
export NEFOR_SESSIONS_DIR="$fixture/installed-sessions"
turn() {
  "$1" run --frontend cli --format json --prompt 'Start the example'
}
flow_assert F-startup-05 turn "$bundle/bin/nefor" > "$fixture/stdout" 2> "$fixture/stderr"
flow_assert F-startup-05 jq -e '.answer == "Startup turn answered."' "$fixture/stdout"
flow_assert F-startup-05 grep -Fxq "Installing package loader at $pin" "$fixture/stderr"
flow_assert F-startup-05 grep -Fxq 'Installing nefor' "$fixture/stderr"
flow_assert F-startup-05 test "$(git -C "$NEFOR_DATA_DIR/package-loader/commit-$pin" rev-parse HEAD)" = "$pin"
package="$NEFOR_DATA_DIR/packages/nefor/commit-$pin"
flow_assert F-startup-05 test "$(git -C "$package" rev-parse HEAD)" = "$pin"
flow_assert F-startup-05 test ! -e "$package/target"
flow_assert F-startup-05 test ! -e "$package/bin"

# A Homebrew-style bin symlink must locate the plugins in the real keg,
# never next to the symlink. Invalidate the Git source to check cache reuse.
export GIT_CONFIG_KEY_0="url.$fixture/missing.insteadOf"
ln -s "$bundle/bin/nefor" "$fixture/bin/nefor"
flow_assert F-startup-05 turn "$fixture/bin/nefor" > "$fixture/stdout" 2> "$fixture/stderr"
flow_assert F-startup-05 jq -e '.answer == "Startup turn answered."' "$fixture/stdout"
flow_assert F-startup-05 bash -c '! grep -Eq "^(Installing|Building|Using) " "$1"' -- "$fixture/stderr"
flow_assert F-startup-05 test -z "$(find "$NEFOR_DATA_DIR" -name '*lockfile*' -o -name 'packages.lock')"

# Source installs and the latest/nightly copy installer use the per-user
# bin directory, even when data and PREFIX are in other locations.
cp -R "$fixture/installed" "$fixture/user-config"
"$repo/tools/stamp-example-packages.sh" --user-install "$fixture/user-config/config/packages.lua"
export HOME="$fixture/home"
mkdir -p "$fixture/user-prefix/bin" "$HOME/.local/share/nefor/bin"
cp "$plugins/"* "$HOME/.local/share/nefor/bin/"
ln -s "$HOME/.local/share/nefor/bin/nefor" "$fixture/user-prefix/bin/nefor"
NEFOR_CONFIG_DIR="$fixture/user-config" flow_assert F-startup-05 turn "$fixture/user-prefix/bin/nefor" \
  > "$fixture/stdout" 2> "$fixture/stderr"
flow_assert F-startup-05 jq -e '.answer == "Startup turn answered."' "$fixture/stdout"

# The same-named binary still exists in the user install and on PATH. Neither
# can stand in for a missing binary in the selected distribution.
ln -s "$HOME/.local/share/nefor/bin/mock-plugin" "$fixture/bin/mock-plugin"
rm "$plugins/mock-plugin"
export NEFOR_SESSIONS_DIR="$fixture/missing-sessions"
status=0
turn "$bundle/bin/nefor" > "$fixture/stdout" 2> "$fixture/stderr" || status=$?
flow_assert F-startup-05 test "$status" -eq 2
flow_assert F-startup-05 test ! -s "$fixture/stdout"
flow_assert F-startup-05 test ! -e "$NEFOR_SESSIONS_DIR"
flow_assert F-startup-05 grep -Fxq "nefor: nefor_executable_missing: Missing or non-executable Nefor binary $plugins/mock-plugin. Reinstall the matching engine and its shipped plugins together." "$fixture/stderr"
flow_assert F-startup-05 test ! -e "$PACKAGE_BUILD_LOG"
