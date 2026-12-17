#!/usr/bin/env bash
set -euo pipefail
source "$NEFOR_FLOW_ASSERTIONS"

# The flow runner stages da separately. The config
# uses the local sources directly, without a Git checkout or a clone.
unset GIT_CONFIG_COUNT GIT_CONFIG_KEY_0 GIT_CONFIG_VALUE_0
export GIT_ALLOW_PROTOCOL=
real_git=$(command -v git)
repo=$NEFOR_DEV_DIR
checkout="$PWD/local-checkout"
mkdir -p "$checkout" "$PWD/bin"
git -C "$repo" archive HEAD lua mag plugins | tar -xf - -C "$checkout"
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
  "$NEFOR_FLOW_BIN" exec --one-shot --json 'Start the example'
}
flow_assert F-startup-05 start > answer.json 2> startup.err
flow_assert F-startup-05 flow_answer '.answer == "Startup turn answered."' answer.json
flow_assert F-startup-05 test ! -e "$NEFOR_DATA_DIR/nefor-pm"
flow_assert F-startup-05 test ! -e "$NEFOR_DATA_DIR/packages/nefor"
flow_assert F-startup-05 test ! -e "$UNEXPECTED_GIT"

reject() {
  local status=0
  start > rejected.out 2> rejected.err || status=$?
  test "$status" -eq 2 && test ! -s rejected.out
}
mv "$checkout/lua/nefor-pm/init.lua" "$checkout/nefor-pm.lua.saved"
flow_assert F-startup-05 reject
flow_assert F-startup-05 grep -Fq "nefor: package_bootstrap: cannot open $checkout/lua/nefor-pm/init.lua:" rejected.err
printf 'return {}\n' > "$checkout/lua/nefor-pm/init.lua"
flow_assert F-startup-05 reject
flow_assert F-startup-05 grep -Fxq "nefor: package_bootstrap: $checkout/lua/nefor-pm/init.lua: expected the nefor-pm function" rejected.err
printf 'return function() end\n' > "$checkout/lua/nefor-pm/init.lua"
flow_assert F-startup-05 reject
flow_assert F-startup-05 grep -Fxq 'nefor: package_bootstrap: nefor-pm returned no packages or error.' rejected.err
reject_prepare() {
  local status=0
  "$NEFOR_FLOW_BIN" --prepare-packages > rejected.out 2> rejected.err || status=$?
  test "$status" -eq 2 && test ! -s rejected.out
}
flow_assert F-startup-05 reject_prepare
flow_assert F-startup-05 grep -Fxq 'nefor: package_bootstrap: nefor-pm returned no packages or error.' rejected.err
mv "$checkout/nefor-pm.lua.saved" "$checkout/lua/nefor-pm/init.lua"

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
flow_assert F-startup-05 grep -Fq "nefor: package_bootstrap: cannot open $checkout/lua/nefor-pm/init.lua:" rejected.err
mv "$checkout/lua.saved" "$checkout/lua"
mv "$checkout/plugins" "$checkout/plugins.saved"
flow_assert F-startup-05 reject
flow_assert F-startup-05 grep -Fq "nefor: filesystem: nefor.fs.list_dir(\"$checkout/plugins\"):" rejected.err
flow_assert F-startup-05 test ! -e "$UNEXPECTED_GIT"
