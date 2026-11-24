#!/usr/bin/env bash
# Pass the package version probe but fail this fixture's real classification.
set -euo pipefail
if [[ ${1:-} == --version ]]; then
  printf 'da 0.3.0\n'
  exit 0
fi
cat >/dev/null
printf 'approval fixture classifier failure\n' >&2
exit 70
