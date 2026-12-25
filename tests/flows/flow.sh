# For the scripts of flows, which run.ts starts with this. Every command in them is a check: the first
# that fails ends the flow, and is named.
set -Eeuo pipefail
trap 'echo "failed: ${BASH_SOURCE[0]##*/} line $LINENO: $BASH_COMMAND" >&2' ERR

# Runs a command that has to end with this exit code: ends_with 2 nefor --no-such-option
ends_with() {
  local expected=$1 actual=0
  shift
  "$@" || actual=$?
  [[ $actual == "$expected" ]] || { echo "exit code $actual, not $expected: $*" >&2; return 1; }
}

# The end of the only turn in what `nefor exec --json` printed.
turn() { jq -es 'map(select(.type == "turn_finished")) | select(length == 1) | .[0]' "$1"; }

# The turn succeeded, and its answer is as a jq filter says: answers file.json 'startswith("Yes")'
answers() {
  turn "$1" | jq -e ".status == \"success\" and (.answer | $2)" > /dev/null || { cat "$1" >&2; return 1; }
}

session_of() { jq -er 'select(.type == "ready") | .session_id' "$1"; }

# The ID of the only saved session.
saved_session() {
  local files=("$NEFOR_SESSIONS_DIR"/*.jsonl)
  [[ ${#files[@]} == 1 && -e ${files[0]} ]] || { echo "not one session: ${files[*]}" >&2; return 1; }
  basename "${files[0]}" .jsonl
}

# Clears the screen, so that nothing on it is taken for what comes next, and goes on when tui.json has
# seen this title and changed the width of the terminal.
next_screen() { # title, columns
  printf '\033[2J\033[H%s\n' "$1"
  local _
  for _ in {1..200}; do
    [[ $(stty size < "$NEFOR_FLOW_TTY") == *" $2" ]] && return
    sleep 0.05
  done
  echo "the terminal never got $2 columns" >&2
  return 1
}
