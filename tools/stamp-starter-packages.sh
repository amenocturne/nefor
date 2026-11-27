#!/usr/bin/env bash
set -euo pipefail

if [[ $# != 2 || ! $2 =~ ^([0-9a-f]{40}|[0-9a-f]{64})$ ]]; then
  echo "usage: $0 <installed config/packages.lua> <full nefor commit>" >&2
  exit 2
fi
marker='local nefor_commit = nil -- installed nefor commit'
if [[ $(grep -Fxc "$marker" "$1") != 1 ]]; then
  echo "missing or duplicate starter commit marker in $1" >&2
  exit 1
fi
sed "s/^$marker\$/local nefor_commit = \"$2\" -- installed nefor commit/" "$1" > "$1.stamped"
mv "$1.stamped" "$1"
