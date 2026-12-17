#!/usr/bin/env bash
set -euo pipefail

root=$(git rev-parse --show-toplevel)
mkdir -p "$root/tmp"
tmp=$(mktemp -d "$root/tmp/build-version-test.XXXXXX")
trap 'rm -rf "$tmp"' EXIT
repo="$tmp/repo"
target="$tmp/target"
mkdir -p "$repo/engine/src"
cp "$root/build-version.rs" "$repo/"
cp "$root/wrapper/build.rs" "$repo/engine/build.rs"
cat > "$repo/engine/Cargo.toml" <<'EOF'
[workspace]

[package]
name = "build-version-fixture"
version = "9.9.9"
edition = "2021"

[[bin]]
name = "nefor"
path = "src/main.rs"
EOF
cat > "$repo/engine/src/main.rs" <<'EOF'
fn main() {
    println!("{}", env!("NEFOR_VERSION"));
    println!("{}", env!("NEFOR_FULL_VERSION"));
}
EOF
cat > "$repo/README.md" <<'EOF'
fixture
EOF
cargo generate-lockfile --manifest-path "$repo/engine/Cargo.toml"

git -C "$repo" init -q
git -C "$repo" config user.email test@example.invalid
git -C "$repo" config user.name "Build version test"
git -C "$repo" add .
git -C "$repo" commit -qm initial
git -C "$repo" tag v1.0.0

build() {
  local out
  if ! out=$(cargo build --color never --manifest-path "$1/engine/Cargo.toml" --target-dir "$target" -v 2>&1); then
    echo "build failed in $1:" >&2
    echo "$out" >&2
    return 1
  fi
  printf '%s\n' "$out"
}
version() {
  "$target/debug/nefor" | sed -n 1p
}
assert_version() {
  local expected=$1 actual
  actual=$(version)
  if [[ "$actual" != "$expected" ]]; then
    echo "expected embedded version '$expected', got '$actual'" >&2
    exit 1
  fi
}

assert_full_version() {
  local expected=$1 actual
  actual=$("$target/debug/nefor" | sed -n 2p)
  if [[ "$actual" != "$expected" ]]; then
    echo "expected full version: $expected; got: $actual" >&2
    exit 1
  fi
}

build "$repo" >/dev/null
assert_version 1.0.0
assert_full_version "1.0.0 commit-g$(git -C "$repo" rev-parse HEAD)"
noop=$(build "$repo")
grep -q 'Fresh build-version-fixture' <<<"$noop" || {
  echo "unchanged normal checkout was not fresh" >&2
  echo "$noop" >&2
  exit 1
}

git -C "$repo" commit --allow-empty -qm move-head
build "$repo" >/dev/null
[[ $(version) == 1.0.0-1-g* ]] || { echo "HEAD movement did not update the version" >&2; exit 1; }
assert_full_version "$(version) commit-g$(git -C "$repo" rev-parse HEAD)"

git -C "$repo" tag v1.1.0
git -C "$repo" pack-refs --all --prune
build "$repo" >/dev/null
assert_version 1.1.0

NEFOR_VERSION_OVERRIDE=release-test build "$repo" >/dev/null
assert_version release-test
assert_full_version "release-test commit-g$(git -C "$repo" rev-parse HEAD)"
head=$(git -C "$repo" rev-parse HEAD)
release="1.1.0-0-g$head"
NEFOR_VERSION_OVERRIDE="$release" build "$repo" >/dev/null
assert_version "$release"
assert_full_version "$release"
NEFOR_VERSION_OVERRIDE="$head" build "$repo" >/dev/null
assert_version "$head"
assert_full_version "$head"
short=$(git -C "$repo" rev-parse --short HEAD)
for label in "$short" "1.1.0-0-g$short"; do
  NEFOR_VERSION_OVERRIDE="$label" build "$repo" >/dev/null
  assert_version "$label"
  assert_full_version "$label commit-g$head"
done
build "$repo" >/dev/null
assert_version 1.1.0

linked="$tmp/linked"
git -C "$repo" worktree add -q -b linked-test "$linked"
rm -rf "$target"
build "$linked" >/dev/null
linked_noop=$(build "$linked")
grep -q 'Fresh build-version-fixture' <<<"$linked_noop" || {
  echo "unchanged linked checkout was not fresh" >&2
  echo "$linked_noop" >&2
  exit 1
}

git -C "$linked" commit --allow-empty -qm move-linked-head
build "$linked" >/dev/null
assert_full_version "$(version) commit-g$(git -C "$linked" rev-parse HEAD)"

# Model the flake source: no Git metadata, with the label and revision supplied separately.
snapshot="$tmp/snapshot"
mkdir -p "$snapshot"
cp -R "$repo/engine" "$snapshot/engine"
cp "$repo/build-version.rs" "$snapshot/"
export GIT_CEILING_DIRECTORIES="$tmp"
NEFOR_VERSION_OVERRIDE="$short" build "$snapshot" >/dev/null
assert_version "$short"
assert_full_version "$short"
NEFOR_VERSION_OVERRIDE="$short" NEFOR_BUILD_REVISION="$head" build "$snapshot" >/dev/null
assert_version "$short"
assert_full_version "$short commit-g$head"
NEFOR_VERSION_OVERRIDE="$short" NEFOR_BUILD_REVISION="$short" build "$snapshot" >/dev/null
assert_version "$short"
assert_full_version "$short"

printf 'build-version invalidation: ok\n'
