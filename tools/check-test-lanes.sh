#!/usr/bin/env bash
set -euo pipefail

repo="$(cd "$(dirname "$0")/.." && pwd)"
registry="$repo/tools/test-lanes.json"
fixture_mode=0

if [ "$#" -eq 0 ]; then
  mkdir -p "$repo/tmp"
  scratch="$(mktemp -d "$repo/tmp/test-lanes.XXXXXX")"
  trap 'rm -rf "$scratch"' EXIT
  root_metadata="$scratch/root.json"
  cargo metadata --no-deps --format-version 1 --manifest-path "$repo/Cargo.toml" >"$root_metadata"
elif { [ "$#" -eq 2 ] || [ "$#" -eq 3 ]; } && [ "$1" = "--metadata" ]; then
  fixture_mode=1
  root_metadata="$2"
  if [ "$#" -eq 3 ]; then registry="$3"; fi
else
  echo "usage: tools/check-test-lanes.sh [--metadata ROOT_JSON [REGISTRY_JSON]]" >&2
  exit 2
fi

fail() {
  echo "test-lane completeness error: $*" >&2
  exit 1
}

jq -e '
  ([.packages[].id] | sort) == (.workspace_members | sort)
' "$root_metadata" >/dev/null || fail "workspace member package missing from classification input"

jq -e '
  (.workspace_default_members | sort) == (.workspace_members | sort)
' "$root_metadata" >/dev/null || fail "workspace default members differ from workspace members"

unknown_root="$(jq -r '
  [.packages[] as $package
   | $package.targets[]
   | select(.test or .doctest)
   | select(((.["required-features"] // []) != []) and ((.["required-features"] // []) != ["full-tests"]))
   | "\($package.name)::\(.name) requires \((.["required-features"] // []) | tojson)"]
  | .[]?
' "$root_metadata")"
[ -z "$unknown_root" ] || fail "unknown or compound lane requirement: $unknown_root"

jq -e '
  (.cargo_full.harness_packages | type == "array" and all(type == "string"))
  and ((.cargo_full.harness_packages | length) == (.cargo_full.harness_packages | unique | length))
  and (.cargo_full.separate | type == "array")
  and (.cargo_full.separate | all(
    (.package | type == "string")
    and (.test_args == ["--test-threads=1"])
  ))
  and ((.cargo_full.separate | map(.package) | length) == (.cargo_full.separate | map(.package) | unique | length))
  and (([.cargo_full.harness_packages[], .cargo_full.separate[].package] | length)
    == ([.cargo_full.harness_packages[], .cargo_full.separate[].package] | unique | length))
' "$registry" >/dev/null || fail "invalid, duplicate, or non-serial Cargo full execution membership"

metadata_full_packages="$(jq -c '
  [.packages[]
   | select(any(.targets[]; (.test or .doctest) and ((.["required-features"] // []) == ["full-tests"])))
   | .name] | unique | sort
' "$root_metadata")"
planned_full_packages="$(jq -c '
  [.cargo_full.harness_packages[], .cargo_full.separate[].package] | unique | sort
' "$registry")"
[ "$planned_full_packages" = "$metadata_full_packages" ] || fail "Cargo full execution packages do not exactly match metadata: planned=$planned_full_packages metadata=$metadata_full_packages"

jq -e '
  (.aggregates.default == "test::default")
  and (.aggregates.full == "test::full")
  and ((.aggregates | keys | sort) == ["default", "full"])
  and (.non_cargo | map(.lane) | all(. == "default" or . == "full"))
  and ((.non_cargo | map(.recipe) | length) == (.non_cargo | map(.recipe) | unique | length))
' "$registry" >/dev/null || fail "invalid checked command registry"

# The engine dependency check belongs to pre-commit lint, not either test lane.
discovered_entrypoints="$(cd "$repo" && rg --files tools -g '!tools/check-engine-boundary.ts' \
  | rg '^tools/(check-[^/]+\.(sh|ts)|test-[^/]+\.sh|.+\.test\.ts)$' \
  | sort)"
registered_entrypoints="$(jq -r '.non_cargo[].entrypoint // empty' "$registry" | sort)"
[ "$registered_entrypoints" = "$discovered_entrypoints" ] || fail "non-Cargo verification entrypoints are not registered exactly: registered=[$registered_entrypoints] discovered=[$discovered_entrypoints]"

if [ "$fixture_mode" -eq 0 ]; then
  summary="$(cd "$repo" && just --summary)"
  while IFS= read -r recipe; do
    case " $summary " in
      *" $recipe "*) ;;
      *) fail "registered non-Cargo recipe is missing: $recipe" ;;
    esac
  done < <(jq -r '.non_cargo[].recipe, .aggregates[]' "$registry")

  default_recipe="$(jq -r .aggregates.default "$registry")"
  full_recipe="$(jq -r .aggregates.full "$registry")"
  default_definition="$(cd "$repo" && just --show "$default_recipe" && just --show test::_default-cargo)"
  [[ "$default_definition" == *'(_default-cargo timeout)'* ]] || fail "$default_recipe does not run the Cargo part of its lane"
  full_definition="$(cd "$repo" && just --show "$full_recipe")"
  [[ "$default_definition" == *'cargo run --quiet -p nefor-cargo-test-harness -- --lane default'* ]] || fail "$default_recipe does not reach the metadata-driven default harness"
  [[ "$full_definition" == *'bun --no-env-file tools/test-full.ts'* ]] || fail "$full_recipe does not run the full lane script"
  full_script="$(cat "$repo/tools/test-full.ts")"
  [[ "$full_script" == *'cargo run --quiet -p nefor-cargo-test-harness -- --lane full'* ]] || fail "$full_recipe does not reach the metadata-driven full harness"
  harness_source="$repo/tools/cargo-test-harness/src/main.rs"
  rg -q 'load_full_execution_plan' "$harness_source" || fail "Cargo harness does not consume the authoritative full execution plan"
  if rg -q 'FULL_FEATURES' "$harness_source"; then fail "Cargo harness duplicates full feature membership outside the registry"; fi
  harness_library="$repo/tools/cargo-test-harness/src/lib.rs"
  rg -q 'package_test_args' "$harness_library" || fail "prepared runner does not consume serialized-package policy from the authoritative plan"
  rg -q 'build_prepared_manifest' "$harness_source" || fail "Cargo harness does not execute a metadata-proven prepared manifest"
  lanes_bridge="$(cd "$repo" && just --show test::_check-lanes)"
  [[ "$lanes_bridge" == *'check test-lanes'* ]] || fail "_check-lanes does not invoke check test-lanes"
  while IFS=$'\t' read -r recipe lane; do
    case "$recipe" in
      check::test-lanes) dependency=_check-lanes ;;
      test::*) dependency=${recipe#test::} ;;
      *) fail "unknown lane dependency: $recipe" ;;
    esac
    if [ "$lane" = "default" ]; then
      [[ "$default_definition" =~ [[:space:]]$dependency[[:space:]] ]] || fail "$recipe is not reachable from $default_recipe"
    fi
    [[ "$full_definition" =~ [[:space:]]$dependency[[:space:]] || "$full_script" == *"run(\"just test $dependency\""* || "$full_script" == *"run(\"just test $dependency "* ]] || fail "$recipe is not reachable from $full_recipe"
  done < <(jq -r '.non_cargo[] | [.recipe, .lane] | @tsv' "$registry")

  ignored="$(rg -n '^[[:space:]]*#\[ignore' "$repo" --glob '*.rs' --glob '!target/**' --glob '!tmp/**' --glob '!.worktrees/**' || true)"
  [ -z "$ignored" ] || fail "#[ignore] cannot encode lane membership: $ignored"
  hidden="$(rg -n 'cfg\s*\(\s*feature\s*=\s*"[^"]*-tests"' "$repo" --glob '*.rs' --glob '!target/**' --glob '!tmp/**' --glob '!.worktrees/**' || true)"
  [ -z "$hidden" ] || fail "function-level test-lane cfg bypasses Cargo metadata: $hidden"

  ci="$repo/.github/workflows/ci.yml"
  rg -q 'just check test-lanes' "$ci" || fail "CI does not run the lane completeness checker"
  rg -q 'just test default' "$ci" || fail "CI does not run the deterministic default lane"
  rg -q 'just test full' "$ci" || fail "CI does not run the deterministic full lane"
fi

default_count="$(jq '[.packages[].targets[] | select(.test or .doctest) | select((.["required-features"] // []) == [])] | length' "$root_metadata")"
full_count="$(jq '[.packages[].targets[] | select(.test or .doctest) | select((.["required-features"] // []) == ["full-tests"])] | length' "$root_metadata")"
echo "test-lane inventory complete: default=$default_count full=$full_count"
