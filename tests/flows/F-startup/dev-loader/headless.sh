#!/usr/bin/env bash
set -euo pipefail
source "$NEFOR_FLOW_ASSERTIONS"

# The flow runner stages da separately. Do not redirect Nefor's URL. The config
# reads the checkout's HEAD from Git's files, so only the read-only Git-root
# query may run during startup; record any other attempt.
unset GIT_CONFIG_COUNT GIT_CONFIG_KEY_0 GIT_CONFIG_VALUE_0
export GIT_ALLOW_PROTOCOL=
real_git=$(command -v git)
repo=$NEFOR_DEV_DIR
checkout="$PWD/local-checkout"
mkdir -p "$checkout" "$PWD/bin"
git -C "$repo" archive HEAD lua mag plugins package-loader | tar -xf - -C "$checkout"
git -C "$checkout" init -q
git -C "$checkout" add .
git -C "$checkout" -c user.name=fixture -c user.email=fixture@localhost commit -qm 'Local-only Nefor fixture'
pin=$(git -C "$checkout" rev-parse HEAD)

# The disposable commit was never sent anywhere. Match the already built
# engine to it at the version binding, leaving the real HEAD check intact.
export NEFOR_FLOW_ENGINE_VERSION="$pin"
export NEFOR_DEV_DIR="$checkout"
export NEFOR_MOCK_PROVIDER_SCRIPT="$NEFOR_FLOW_DIR/../provider.lua"
export REAL_GIT="$real_git" GIT_CALLS="$PWD/git.calls" UNEXPECTED_GIT="$PWD/git.unexpected" PATH="$PWD/bin:$PATH"
cat > bin/git <<'GIT'
#!/usr/bin/env bash
printf '%s\n' "$*" >> "$GIT_CALLS"
if [[ $# -eq 4 && $1 == -C && $3 == rev-parse && $4 == --show-toplevel ]]; then
  exec "$REAL_GIT" "$@"
fi
printf '%s\n' "$*" >> "$UNEXPECTED_GIT"
cat "$UNEXPECTED_GIT" >&2
exit 99
GIT
chmod +x bin/git

start() {
  "$NEFOR_FLOW_BIN" run --frontend cli --format json --prompt 'Start the example'
}
flow_assert F-startup-05 start > answer.json 2> startup.err
flow_assert F-startup-05 jq -e '.answer == "Startup turn answered."' answer.json
flow_assert F-startup-05 test ! -e "$NEFOR_DATA_DIR/package-loader"
flow_assert F-startup-05 test ! -e "$NEFOR_DATA_DIR/packages/nefor"
# The commit the config compares is the checkout's own HEAD: an engine built
# at another commit is told the checkout's commit, read without running git.
wrong="${pin%?}0"
if [[ $wrong == "$pin" ]]; then wrong="${pin%?}1"; fi
status=0
NEFOR_FLOW_ENGINE_VERSION="$wrong" start > mismatch.json 2> mismatch.err || status=$?
flow_assert F-startup-05 test "$status" -ne 0
flow_assert F-startup-05 grep -Fxq "nefor: engine_and_package_differ: Engine $wrong; nefor package commit $pin. Rebuild the engine from $checkout." mismatch.err
flow_assert F-startup-05 test ! -e "$UNEXPECTED_GIT"

reject() {
  local status=0
  start > rejected.out 2> rejected.err || status=$?
  test "$status" -eq 2 && test ! -s rejected.out
}
mv "$checkout/package-loader/load.lua" "$checkout/load.lua.saved"
flow_assert F-startup-05 reject
flow_assert F-startup-05 grep -Fq "nefor: package_bootstrap: cannot open $checkout/package-loader/load.lua:" rejected.err
printf 'return {}\n' > "$checkout/package-loader/load.lua"
flow_assert F-startup-05 reject
flow_assert F-startup-05 grep -Fxq "nefor: package_bootstrap: $checkout/package-loader/load.lua: expected the loader function" rejected.err
printf 'return function() end\n' > "$checkout/package-loader/load.lua"
flow_assert F-startup-05 reject
flow_assert F-startup-05 grep -Fxq 'nefor: package_bootstrap: Package loader returned no packages or error.' rejected.err
reject_prepare() {
  local status=0
  "$NEFOR_FLOW_BIN" run --prepare-packages > rejected.out 2> rejected.err || status=$?
  test "$status" -eq 2 && test ! -s rejected.out
}
flow_assert F-startup-05 reject_prepare
flow_assert F-startup-05 grep -Fxq 'nefor: package_bootstrap: Package loader returned no packages or error.' rejected.err
mv "$checkout/load.lua.saved" "$checkout/package-loader/load.lua"

specs="$NEFOR_CONFIG_DIR/config/packages.lua"
cp "$specs" packages.saved
sed '/^    da = /d' packages.saved > "$specs"
flow_assert F-startup-05 reject_prepare
flow_assert F-startup-05 grep -Fxq 'nefor: package_bootstrap: Required example package missing: da' rejected.err
flow_assert F-startup-05 reject
flow_assert F-startup-05 grep -Fxq 'nefor: package_bootstrap: Required example package missing: da' rejected.err
mv packages.saved "$specs"

mv "$checkout/lua" "$checkout/lua.saved"
flow_assert F-startup-05 reject
flow_assert F-startup-05 grep -Fxq "nefor: filesystem: Missing Nefor Lua root: $checkout/lua" rejected.err
mv "$checkout/lua.saved" "$checkout/lua"
mv "$checkout/plugins" "$checkout/plugins.saved"
flow_assert F-startup-05 reject
flow_assert F-startup-05 grep -Fq "nefor: filesystem: nefor.fs.list_dir(\"$checkout/plugins\"):" rejected.err
flow_assert F-startup-05 test ! -e "$UNEXPECTED_GIT"
