#!/usr/bin/env bash
# Stage the opt-in source layout. The source installer publishes the descriptor
# and public symlink only after this and its ordinary installation succeed.
set -euo pipefail

revision=$1 stage=$2 target=$3 data=$4 cache=$5
shift 5
plugins=("$@")
example="$stage/nefor-agent"
refs="$stage/references"
fail() { echo "private source install: $*" >&2; exit 1; }

[[ $revision =~ ^([0-9a-f]{40}|[0-9a-f]{64})$ ]] || fail 'expected a full source commit'
[[ $data == /* && $data != *[';?']* ]] || fail 'expected absolute data root without Lua pattern separators'
# The explicit revision is the owner's approval of the integrated example agent and
# binaries, not a way to make an unreviewed/dirty checkout claim that identity.
[[ $(git rev-parse --verify HEAD) == "$revision" ]] || fail 'checkout does not match opted-in revision'
git diff HEAD --quiet -- || fail 'opt-in requires a clean tracked checkout'
[[ -z $(git ls-files --others --exclude-standard) ]] || fail 'opt-in requires no untracked source files'

mkdir "$refs" "$stage/private-bin"
git archive "$revision" examples/nefor-agent lua mag plugins package-loader/load.lua | tar -xf - -C "$refs"
mv "$refs/examples/nefor-agent" "$example"
[[ ! -e "$example/.nefor-private-tui" && ! -L "$example/.nefor-private-tui" ]] || fail 'stock source must not carry a private marker'
tools/stamp-example-packages.sh "$example/config/packages.lua" "$revision"
tools/stamp-example-packages.sh --check "$example/config/packages.lua" "$target/nefor"
tools/stamp-example-packages.sh --user-install "$example/config/packages.lua"

for name in "${plugins[@]}"; do
  [[ $name =~ ^[a-zA-Z0-9-]+$ && ! -e "$stage/private-bin/$name" ]] || fail "invalid or duplicate plugin name: $name"
  install -m 0755 "$target/$name" "$stage/private-bin/$name"
done
for name in nefor-engine nefor-connector nefor-launcher nefor-private-broker nefor-private-executor; do
  [[ ! -e "$stage/private-bin/$name" ]] || fail "unexpected plugin name: $name"
  build_name=$name
  if [[ $name == nefor-engine ]]; then build_name=nefor; fi
  install -m 0755 "$target/$build_name" "$stage/private-bin/$name"
done
for name in nefor-engine nefor-tui nefor-connector tool-gate basic-tools git-worktree mag-plugin mock-plugin openai-provider chatgpt-provider; do
  [[ -x "$stage/private-bin/$name" ]] || fail "missing required executable: $name"
done

# Fresh source rollout only. Do not execute a cached loader supplied by a
# previous install or overwrite any selected data root's package namespaces.
for name in package-loader packages; do
  [[ ! -e "$data/$name" && ! -L "$data/$name" ]] || fail "existing $data/$name; private source upgrade is not enabled"
done
# Run only the staged stock configuration. In ad488 this exits before config
# loading/provider init; both packages still go through their normal loader.
(
  unset NEFOR_DEV_DIR
  NEFOR_LOG_STDERR=1 "$stage/private-bin/nefor-engine" \
    --config "$example" --data-dir "$cache" run --prepare-packages
) || fail 'stock --prepare-packages failed; no descriptor or launcher published'
loader="$cache/package-loader/commit-$revision/package-loader/load.lua"
selected="$cache/packages/nefor/commit-$revision"
[[ $(git -C "$selected" rev-parse --verify HEAD) == "$revision" ]] || fail 'wrong runtime checkout'
cmp "$refs/package-loader/load.lua" "$loader"
for path in lua mag; do diff -r "$refs/$path" "$selected/$path"; done
# Compare the same set of plugin Lua roots that the launcher will compare.
for tree in "$refs" "$selected"; do
  (cd "$tree"; for path in plugins/*/lua; do [[ -d $path ]] && printf '%s\n' "$path"; done) \
    | LC_ALL=C sort > "$stage/plugin-lua.$(basename "$tree")"
done
cmp "$stage/plugin-lua.references" "$stage/plugin-lua.commit-$revision"
while IFS= read -r path; do diff -r "$refs/$path" "$selected/$path"; done < "$stage/plugin-lua.references"
test -f "$selected/lua/core/ncp.lua" -a -f "$selected/plugins/nefor-tui/lua/init.lua" -a -f "$example/chat/commands.lua"

# Hash the final signed bytes, not the pre-signing build outputs.
if [[ $(uname -s) == Darwin ]]; then
  for file in "$stage/private-bin/"*; do
    codesign --force --sign - "$file"
    codesign --verify --strict "$file"
  done
fi

sha() { shasum -a 256 < "$1" | cut -d ' ' -f1; }
for file in "$stage/private-bin/"*; do
  printf '%s %s\n' "$(basename "$file")" "$(sha "$file")"
done | jq -Rn '[inputs | split(" ") | {(.[0]): .[1]}] | add' > "$stage/binaries.json"
# Validate the shape and the launcher's size limit before any publication.
jq -cn --arg commit "$revision" --slurpfile bins "$stage/binaries.json" \
  --arg init "$(sha "$example/init.lua")" --arg packages "$(sha "$example/config/packages.lua")" \
  --arg host "$(sha "$example/config/package_host.lua")" --arg loader "$(sha "$refs/package-loader/load.lua")" '
  {schema: "nefor-private-source/split-v2", commit: $commit, binaries: $bins[0],
   init_sha256: $init, packages_sha256: $packages, package_host_sha256: $host, loader_sha256: $loader}
  | select([.binaries[], .init_sha256, .packages_sha256, .package_host_sha256, .loader_sha256]
           | all(test("^[0-9a-f]{64}$")))' > "$stage/.nefor-private-install.json"
[[ -s $stage/.nefor-private-install.json && $(wc -c < "$stage/.nefor-private-install.json") -le 8192 ]] || fail 'invalid descriptor'
chmod 0444 "$stage/.nefor-private-install.json"
# Keep reference files read-only; managed directories remain removable by the
# existing raw installers. The copied user configuration is not a reference.
find "$example" "$refs/lua" "$refs/mag" "$refs/plugins" -type f -exec chmod a-w {} +
