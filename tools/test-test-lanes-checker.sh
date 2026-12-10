#!/usr/bin/env bash
set -euo pipefail

repo="$(cd "$(dirname "$0")/.." && pwd)"
mkdir -p "$repo/tmp"
scratch="$(mktemp -d "$repo/tmp/test-lane-checker.XXXXXX")"
trap 'rm -rf "$scratch"' EXIT

cargo metadata --no-deps --format-version 1 --manifest-path "$repo/Cargo.toml" >"$scratch/root.json"

expect_failure() {
  name="$1"
  root="$2"
  registry="${3:-$repo/tools/test-lanes.json}"
  expected="${4:-test-lane completeness error}"
  if "$repo/tools/check-test-lanes.sh" --metadata "$root" "$registry" >"$scratch/$name.out" 2>&1; then
    echo "negative checker fixture unexpectedly passed: $name" >&2
    exit 1
  fi
  rg -q "$expected" "$scratch/$name.out" || {
    echo "negative checker fixture had no actionable '$expected' diagnostic: $name" >&2
    cat "$scratch/$name.out" >&2
    exit 1
  }
}

jq 'del(.packages[0])' "$scratch/root.json" >"$scratch/missing-package.json"
expect_failure missing-package "$scratch/missing-package.json"

jq '(.packages[].targets[] | select((.["required-features"] // []) == ["full-tests"]) | .["required-features"]) = ["unknown-tests"]' "$scratch/root.json" >"$scratch/unknown-lane.json"
expect_failure unknown-lane "$scratch/unknown-lane.json"

jq '.workspace_default_members = []' "$scratch/root.json" >"$scratch/default-member-gap.json"
expect_failure default-member-gap "$scratch/default-member-gap.json"

jq 'del(.cargo_full.harness_packages[0])' "$repo/tools/test-lanes.json" >"$scratch/missing-harness-package.json"
expect_failure missing-harness-package "$scratch/root.json" "$scratch/missing-harness-package.json" "Cargo full execution packages do not exactly match metadata"

jq '.non_cargo |= map(select(.recipe != "test-test-lanes-checker"))' "$repo/tools/test-lanes.json" >"$scratch/unregistered-verification.json"
expect_failure unregistered-verification "$scratch/root.json" "$scratch/unregistered-verification.json" "non-Cargo verification entrypoints are not registered exactly"

echo "test-lane checker rejected all negative fixtures"
