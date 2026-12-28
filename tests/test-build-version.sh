#!/usr/bin/env bash
# Checks what build-version.rs puts into a program: which version `nefor --version` names, and that it
# is built again after a commit or a tag, and not otherwise. `just test build-version` runs it.
set -euo pipefail

root=$(git rev-parse --show-toplevel)
mkdir -p "$root/tmp"
tmp=$(mktemp -d "$root/tmp/build-version.XXXXXX")
trap 'rm -rf "$tmp"' EXIT
repo="$tmp/repo"
target="$tmp/target"

mkdir -p "$repo/engine/src"
cp "$root/build-version.rs" "$repo/"
cp "$root/wrapper/build.rs" "$repo/engine/"
cat > "$repo/engine/Cargo.toml" <<'EOF'
[workspace]

[package]
name = "fixture"
version = "9.9.9"
edition = "2021"
EOF
cat > "$repo/engine/src/main.rs" <<'EOF'
fn main() {
    println!("{} | {}", env!("NEFOR_VERSION"), env!("NEFOR_FULL_VERSION"));
}
EOF
cargo generate-lockfile --manifest-path "$repo/engine/Cargo.toml"
git -C "$repo" init -q
git -C "$repo" config user.email test@example.invalid
git -C "$repo" config user.name Test
git -C "$repo" config core.hooksPath /dev/null

commit() { git -C "$1" add . && git -C "$1" commit --allow-empty -qm "$2"; }
build() { cargo build --color never --manifest-path "$1/engine/Cargo.toml" --target-dir "$target" -v 2>&1; }
expect() { # folder, version, full version
  local output actual
  output=$(build "$1") || { echo "$output" >&2; exit 1; }
  actual=$("$target/debug/fixture")
  [[ $actual == "$2 | $3" ]] || { echo "expected '$2 | $3', got '$actual'" >&2; exit 1; }
}
expect_fresh() {
  local output
  output=$(build "$1")
  grep -q 'Fresh fixture' <<< "$output" || { echo "built again without a change: $output" >&2; exit 1; }
}
head() { git -C "$1" rev-parse "${@:2}" HEAD; }

commit "$repo" initial
git -C "$repo" tag v1.0.0
expect "$repo" 1.0.0 "1.0.0 commit-g$(head "$repo")"
expect_fresh "$repo"

commit "$repo" second
version="1.0.0-1-g$(head "$repo" --short)"
expect "$repo" "$version" "$version commit-g$(head "$repo")"

git -C "$repo" tag v1.1.0
git -C "$repo" pack-refs --all --prune
expect "$repo" 1.1.0 "1.1.0 commit-g$(head "$repo")"

# A release is given its label, which names the commit already.
release="1.1.0-0-g$(head "$repo")"
NEFOR_VERSION_OVERRIDE=$release expect "$repo" "$release" "$release"

# In a worktree HEAD and the branches are in different folders.
git -C "$repo" worktree add -q -b linked "$tmp/linked"
expect "$tmp/linked" 1.1.0 "1.1.0 commit-g$(head "$tmp/linked")"
expect_fresh "$tmp/linked"
commit "$tmp/linked" third
version="1.1.0-1-g$(head "$tmp/linked" --short)"
expect "$tmp/linked" "$version" "$version commit-g$(head "$tmp/linked")"

echo 'build-version: ok'
