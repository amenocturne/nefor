#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
source tools/source-prerequisites.sh
source_prerequisites
command -v bun >/dev/null || { echo "source install requires bun (see docs/source-install.md)" >&2; exit 1; }
