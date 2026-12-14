#!/usr/bin/env bash
set -euo pipefail

usage() {
  echo "usage: $0 <config/packages.lua> <full nefor commit> | --check <config/packages.lua> <nefor binary> | --user-install <config/packages.lua>" >&2
  exit 2
}

prefix='local nefor_commit = '
suffix=' -- installed nefor commit'
if [[ ${1:-} == --check ]]; then
  [[ $# == 3 ]] || usage
  version=$({ "$3" --version; } 2>/dev/null) || version=''
  if [[ $version =~ ^nefor\ (.*-g)?([0-9a-f]{40}|[0-9a-f]{64})$ ]]; then
    expected="$prefix\"${BASH_REMATCH[2]}\"$suffix"
    if [[ $(grep -F "$prefix" "$2") == "$expected" ]]; then exit 0; fi
  fi
  echo "No matching stamped example agent at $2 for engine $3 (${version:-version unavailable}). Use 'just install all source' or a matching engine and example agent from 'just build package'." >&2
  exit 1
fi

# The source and tarball installers copy plugins into the per-user bin
# directory, unlike a standalone tarball, Brew keg or Nix store output.
if [[ ${1:-} == --user-install ]]; then
  [[ $# == 2 ]] || usage
  layout='local nefor_layout = "distribution" -- installed executable layout'
  if [[ $(grep -F 'local nefor_layout = ' "$2") != "$layout" ]]; then
    echo "missing or unexpected example-config executable layout marker in $2" >&2
    exit 1
  fi
  sed "s/^$layout\$/local nefor_layout = \"user-install\" -- installed executable layout/" "$2" > "$2.stamped"
  mv "$2.stamped" "$2"
  exit 0
fi

[[ $# == 2 && $2 =~ ^([0-9a-f]{40}|[0-9a-f]{64})$ ]] || usage
marker="${prefix}nil$suffix"
if [[ $(grep -F "$prefix" "$1") != "$marker" ]]; then
  echo "missing or duplicate example agent commit marker in $1" >&2
  exit 1
fi
sed "s/^$marker\$/${prefix}\"$2\"$suffix/" "$1" > "$1.stamped"
mv "$1.stamped" "$1"
