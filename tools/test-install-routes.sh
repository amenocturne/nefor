#!/usr/bin/env bash
set -euo pipefail
repo=$(cd "$(dirname "$0")/.." && pwd)
mkdir -p "$repo/tmp"
root=$(mktemp -d "$repo/tmp/install-routes.XXXXXX")
trap 'rm -rf "$root"' EXIT
checkout="$root/checkout"
mkdir -p "$checkout/tools" "$checkout/lua" "$checkout/plugins" "$checkout/mag" "$root/bin"
cp -R "$repo/just" "$checkout/"
cp "$repo"/tools/install*.ts "$checkout/tools/"
cp "$repo/justfile" "$checkout/"
cp "$repo/tools/stamp-example-packages.sh" "$checkout/tools/"
cp -R "$repo/examples" "$checkout/"
cd "$checkout"
git init -q
git -c core.hooksPath=/dev/null -c user.name=Fixture -c user.email=fixture@example.invalid commit --allow-empty -qm Fixture
source_pin=$(git rev-parse HEAD)
artifact_pin=1234567890abcdef1234567890abcdef12345678
packages=config/packages.lua
export HOME="$root/home" PREFIX="$root/prefix with space" XDG_CONFIG_HOME="$root/config"
export FIXTURE="$root"
mkdir -p "$HOME"
# Use only local fixtures, even on hosts with Homebrew installed.
for command in ln readlink cat chmod dirname sh bash just bun env git awk basename cp grep head install mkdir mktemp mv rm sed tar gzip tr uname; do
  ln -s "$(command -v "$command")" "$root/bin/$command"
done
export PATH="$root/bin"
stub() {
  { printf '#!/usr/bin/env bash\n'; cat; } > "$1"
  chmod +x "$1"
}
stub tools/preflight-source-install.sh <<'STUB'
exit 0
STUB
stub tools/prepare-lua-dependencies.sh <<'STUB'
mkdir -p "$3"
STUB
stub tools/plugin-binaries.sh <<'STUB'
echo mock-plugin
STUB
stub "$root/bin/cargo" <<'STUB'
set -eu
mkdir -p target/release
printf '#!/usr/bin/env bash\necho "nefor 0.4.0 commit-g%s"\n' "$NEFOR_BUILD_REVISION" > target/release/nefor
for name in mock-plugin nefor-engine nefor-lua-executor; do
  cp target/release/nefor "target/release/$name"
done
chmod +x target/release/*
STUB
assert_pin() { grep -Fxq "local nefor_commit = \"$1\" -- installed nefor commit" "$XDG_CONFIG_HOME/nefor/$packages"; }
assert_layout() { grep -Fxq "local nefor_layout = \"$1\" -- installed executable layout" "$XDG_CONFIG_HOME/nefor/$packages"; }
mkdir -p "$PREFIX/bin"
echo independent > "$PREFIX/bin/mag"
just install all source
assert_pin "$source_pin"
assert_layout user-install
test -x "$HOME/.local/share/nefor/bin/mock-plugin"
assert_launcher() {
  grep -Fxq independent "$PREFIX/bin/mag"
  test "$(readlink "$PREFIX/bin/nefor")" = "$HOME/.local/share/nefor/bin/nefor"
  for name in nefor nefor-engine nefor-lua-executor; do
    test -x "$HOME/.local/share/nefor/bin/$name"
  done
}
assert_launcher
grep -Fxq 'local nefor_commit = nil -- installed nefor commit' "examples/nefor-agent/$packages"
target="$(uname -m)-unknown-linux-gnu"
case "$(uname -s)/$(uname -m)" in
  Darwin/arm64) target=aarch64-apple-darwin ;;
  Darwin/x86_64) target=x86_64-apple-darwin ;;
  Linux/aarch64|Linux/arm64) target=aarch64-unknown-linux-gnu ;;
esac
bundle="$root/nefor-$target"
example="$bundle/share/nefor/runtime/examples/nefor-agent"
mkdir -p "$bundle/bin" "$bundle/share/nefor/plugins" "$(dirname "$example")"
cp -R examples/nefor-agent "$example"
stub "$bundle/share/nefor/plugins/nefor" <<STUB
echo "nefor fixture-g$artifact_pin"
STUB
for name in mock-plugin nefor-engine nefor-lua-executor; do
  cp "$bundle/share/nefor/plugins/nefor" "$bundle/share/nefor/plugins/$name"
done
ln -s ../share/nefor/plugins/nefor "$bundle/bin/nefor"
tar -czf "$root/bad.tar.gz" -C "$root" "nefor-$target"
tools/stamp-example-packages.sh "$example/$packages" "$artifact_pin"
tar -czf "$root/good.tar.gz" -C "$root" "nefor-$target"
stub "$root/bin/curl" <<'STUB'
case "$2" in
  */releases/latest) echo '{ "tag_name": "v0.4.0" }' ;;
  */download/*) cp "$FIXTURE/$ARTIFACT.tar.gz" "$4" ;;
  *) exit 1 ;;
esac
STUB
for channel in latest nightly; do
  if ARTIFACT=bad just install all "$channel" force > "$root/out" 2>&1; then exit 1; fi
  grep -Fq 'No matching stamped example agent' "$root/out"
  assert_pin "$source_pin"
done
ARTIFACT=good just install all latest force
assert_pin "$artifact_pin"
assert_layout user-install
ARTIFACT=good just install all nightly force
assert_pin "$artifact_pin"
assert_layout user-install
test -x "$HOME/.local/share/nefor/bin/mock-plugin"
assert_launcher
mkdir "$bundle/share/nefor/examples"
cp -R "$example" "$bundle/share/nefor/examples/"
export KEG="$bundle"
stub "$root/bin/brew" <<'STUB'
case "$1" in
  install) test "$2" = amenocturne/tap/nefor ;;
  --prefix) test "$2" = amenocturne/tap/nefor && echo "$KEG" ;;
  *) exit 1 ;;
esac
STUB
echo keep > "$XDG_CONFIG_HOME/nefor/user-file"
just install all latest safe
test -f "$XDG_CONFIG_HOME/nefor/user-file"
just install all latest force
assert_pin "$artifact_pin"
assert_layout distribution
test -x "$KEG/share/nefor/plugins/mock-plugin"
test ! -e "$XDG_CONFIG_HOME/nefor/user-file"
if just install example force "$KEG/bin/nefor" examples/nefor-agent > "$root/out" 2>&1; then exit 1; fi
grep -Fq 'No matching stamped example agent' "$root/out"
assert_pin "$artifact_pin"
