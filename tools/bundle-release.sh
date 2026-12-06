#!/usr/bin/env bash

set -euo pipefail

if [ "$#" -ne 2 ]; then
  echo "usage: $0 <target-bin-dir> <dist-dir>" >&2
  exit 2
fi

repo_root=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
source_root=${NEFOR_RELEASE_SOURCE_ROOT:-"$repo_root"}
target_bin=$1
dist_dir=$2

if [ -e "$dist_dir" ]; then
  echo "distribution path already exists: $dist_dir" >&2
  exit 2
fi
# The public `nefor` runs the broker and the Lua executor beside its own
# canonical path; bin/nefor is a symlink into that directory.
private_bins="nefor nefor-engine nefor-private-broker nefor-lua-executor"
for name in $private_bins; do
  if [ ! -x "$target_bin/$name" ]; then
    echo "missing launch binary: $target_bin/$name" >&2
    exit 1
  fi
done

lua_dependencies=${NEFOR_LUA_DEPENDENCIES_ROOT:-"$target_bin/../lua-dependencies"}
if [ ! -f "$lua_dependencies/dependencies.lock" ]; then
  echo "missing prepared Lua dependencies: $lua_dependencies; run just prepare-distribution-lua-dependencies" >&2
  exit 1
fi

plugin_dir="$dist_dir/share/nefor/plugins"
manifest="$dist_dir/share/nefor/plugins.manifest"
runtime_root="$dist_dir/share/nefor/runtime"
mkdir -p "$dist_dir/bin" "$plugin_dir" "$dist_dir/share/nefor/examples/nefor-agent" "$runtime_root/lua" "$runtime_root/plugins" "$runtime_root/mag"
for name in $private_bins; do
  cp "$target_bin/$name" "$plugin_dir/$name"
done
ln -s ../share/nefor/plugins/nefor "$dist_dir/bin/nefor"
if [ ! -x "$target_bin/mag" ]; then
  echo "missing compiler binary: $target_bin/mag" >&2
  exit 1
fi
cp "$target_bin/mag" "$dist_dir/bin/mag"

while IFS= read -r name; do
  [ -n "$name" ] || continue
  if [ ! -x "$target_bin/$name" ]; then
    echo "missing plugin binary: $target_bin/$name" >&2
    exit 1
  fi
  cp "$target_bin/$name" "$plugin_dir/$name"
  printf '%s\n' "$name" >> "$manifest"
done < <("$source_root/tools/plugin-binaries.sh")

if [ ! -s "$manifest" ]; then
  echo "plugin manifest is empty" >&2
  exit 1
fi


cp -R "$source_root/lua/." "$runtime_root/lua/"
cp -R "$lua_dependencies" "$runtime_root/lua-dependencies"
cp -R "$source_root/mag/." "$runtime_root/mag/"
for plugin_lua in "$source_root"/plugins/*/lua; do
  [ -d "$plugin_lua" ] || continue
  plugin_name=$(basename "$(dirname "$plugin_lua")")
  mkdir -p "$runtime_root/plugins/$plugin_name"
  cp -R "$plugin_lua" "$runtime_root/plugins/$plugin_name/lua"
done
example="$dist_dir/share/nefor/examples/nefor-agent"
cp -R "$source_root/examples/nefor-agent/." "$example/"
commit=$(git -C "$source_root" rev-parse --verify HEAD)
"$repo_root/tools/stamp-example-packages.sh" "$example/config/packages.lua" "$commit"
"$repo_root/tools/stamp-example-packages.sh" --check "$example/config/packages.lua" "$dist_dir/bin/nefor"
mkdir -p "$runtime_root/examples/nefor-agent"
cp -R "$example/." "$runtime_root/examples/nefor-agent/"
cp "$source_root/LICENSE" "$source_root/README.md" "$dist_dir/share/nefor/"
if [ -f "$source_root/CHANGELOG.md" ]; then
  cp "$source_root/CHANGELOG.md" "$dist_dir/share/nefor/"
fi
