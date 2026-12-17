#!/usr/bin/env bash
# Sourced by the source installers; discovery never changes user configuration.
source_prerequisites() {
  local os tool
  os=$(uname -s)
  case "$os" in Linux|Darwin) ;; *) echo "unsupported source-install OS: $os" >&2; return 1;; esac
  for tool in bash cc git just jq cargo rustc; do
    command -v "$tool" >/dev/null || { echo "source install requires $tool (see docs/source-install.md)" >&2; return 1; }
  done
  RUSTUP_TOOLCHAIN="${RUSTUP_TOOLCHAIN:-stable}" RUSTUP_AUTO_INSTALL=0 rustc --version >&2 || { echo "usable installed Rust toolchain required" >&2; return 1; }
  RUSTUP_TOOLCHAIN="${RUSTUP_TOOLCHAIN:-stable}" RUSTUP_AUTO_INSTALL=0 cargo --version >&2 || { echo "usable installed Cargo required" >&2; return 1; }
}
