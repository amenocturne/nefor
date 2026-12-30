set working-directory := ".."

_help:
    @"{{just_executable()}}" --list diagnostics

# Editor diagnostics for Lua (lua-language-server, configured by .luarc.json).
[positional-arguments]
lua *paths:
    #!/usr/bin/env bash
    set -euo pipefail
    server="$(command -v lua-language-server || true)"
    [ -n "$server" ] || server="$HOME/.local/share/nvim/mason/bin/lua-language-server"
    [ -x "$server" ] || { echo "lua-language-server not found (install it or put it on PATH)" >&2; exit 1; }
    out="$(mktemp -d)"; trap 'rm -rf "$out"' EXIT
    # LuaLS exits 1 for workspace findings, even outside the selected paths.
    status=0
    "$server" --check . --logpath "$out/log" --check_out_path "$out/report.json" >/dev/null || status=$?
    [ "$status" -le 1 ] || { echo "lua-language-server failed ($status)" >&2; exit "$status"; }
    [ -s "$out/report.json" ] || { echo "lua-language-server produced no report" >&2; exit 1; }
    jq -sr --arg root "$PWD" --argjson status "$status" --args '
      def relative:
        ltrimstr("file://") | . + "/" | ltrimstr($root + "/")
        | split("/") | map(select(. != "" and . != ".")) | join("/");
      ($ARGS.positional | map(relative)) as $only
      | if length != 1 or (.[0] != [] and (.[0] | type) != "object") then error("invalid LuaLS report") else .[0] end
      | if any(.[]; type != "array") then error("invalid LuaLS diagnostics") else . end
      | if $status == 1 and all(.[]; length == 0) then error("LuaLS failed without findings") else . end
      | to_entries[] | (.key | relative) as $f | .value[]
      | if (.range.start.line | type) != "number" or (.code | type) != "string" or (.message | type) != "string"
        then error("invalid LuaLS finding") else . end
      | select($only == [] or any($only[]; . as $p | $p == "" or $f == $p or ($f | startswith($p + "/"))))
      | "\($f):\(.range.start.line + 1): [\(.code)] \(.message | split("\n")[0])"' -- "$@" < "$out/report.json" | sort > "$out/lines"
    cat "$out/lines"
    echo "--- Lua diagnostics: $(wc -l < "$out/lines" | tr -d ' ') total"
    sed -E 's/^[^[]*\[([^]]*)\].*/\1/' "$out/lines" | sort | uniq -c | sort -rn
    [ ! -s "$out/lines" ]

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
