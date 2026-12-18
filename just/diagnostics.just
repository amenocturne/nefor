set working-directory := ".."

_help:
    @"{{just_executable()}}" --list diagnostics

# Editor diagnostics for Lua (lua-language-server, configured by .luarc.json).
[positional-arguments]
lua *paths:
    #!/usr/bin/env bash
    set -uo pipefail
    server="$(command -v lua-language-server || true)"
    [ -n "$server" ] || server="$HOME/.local/share/nvim/mason/bin/lua-language-server"
    [ -x "$server" ] || { echo "lua-language-server not found (install it or put it on PATH)"; exit 0; }
    out="$(mktemp -d)"; trap 'rm -rf "$out"' EXIT
    "$server" --check . --logpath "$out/log" --check_out_path "$out/report.json" >/dev/null 2>&1
    [ -s "$out/report.json" ] || { echo "no Lua diagnostics"; exit 0; }
    root="file://$PWD/"
    filter='"."'
    if [ "$#" -gt 0 ]; then
      filter="$(printf '%s\n' "$@" | jq -R . | jq -sc 'map(sub("/$";""))')"
    fi
    jq -r --arg root "$root" --argjson only "$filter" '
      to_entries
      | map(.key |= sub("^" + $root; ""))
      | map(select($only == "." or (.key as $k | any($only[]; . as $p | $k == $p or ($k | startswith($p + "/"))))))
      | map(.key as $f | .value[] | "\($f):\(.range.start.line + 1): [\(.code)] \(.message | split("\n")[0])")
      | .[]' "$out/report.json" | sort > "$out/lines"
    cat "$out/lines"
    echo "--- Lua diagnostics: $(wc -l < "$out/lines" | tr -d ' ') total"
    sed -E 's/^[^[]*\[([^]]*)\].*/\1/' "$out/lines" | sort | uniq -c | sort -rn
    exit 0

# Editor diagnostics for Rust (rust-analyzer). Slow: loads the whole workspace.
rust:
    #!/usr/bin/env bash
    set -uo pipefail
    server="$HOME/.local/share/nvim/mason/bin/rust-analyzer"
    [ -x "$server" ] || server="$(command -v rust-analyzer || true)"
    [ -x "$server" ] && "$server" --version >/dev/null 2>&1 || { echo "rust-analyzer not found (install it or put it on PATH)"; exit 0; }
    out="$(mktemp)"; trap 'rm -f "$out"' EXIT
    "$server" diagnostics . 2>&1 | tr '\r' '\n' | grep -oE 'at crate .*: (Error|Warning|WeakWarning) .*' > "$out"
    cat "$out"
    echo "--- Rust diagnostics: $(wc -l < "$out" | tr -d ' ') total"
    sed -E 's/.*: (Error|Warning|WeakWarning) ([A-Za-z]+\("[^"]*"\)?).*/\1 \2/' "$out" | sort | uniq -c | sort -rn
    exit 0
