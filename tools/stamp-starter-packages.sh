#!/usr/bin/env bash
set -euo pipefail

usage() {
  echo "usage: $0 <config/packages.lua> <full nefor commit> | --check <config/packages.lua> <nefor binary>" >&2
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
  echo "No matching stamped starter at $2 for engine $3 (${version:-version unavailable}). Use 'just install source' or a matching engine and starter from 'just package'." >&2
  exit 1
fi

[[ $# == 2 && $2 =~ ^([0-9a-f]{40}|[0-9a-f]{64})$ ]] || usage
marker="${prefix}nil$suffix"
if [[ $(grep -F "$prefix" "$1") != "$marker" ]]; then
  echo "missing or duplicate starter commit marker in $1" >&2
  exit 1
fi
sed "s/^$marker\$/${prefix}\"$2\"$suffix/" "$1" > "$1.stamped"
mv "$1.stamped" "$1"
