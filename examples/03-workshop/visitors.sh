#!/bin/bash
# Even a reviewer who approves every proposal cannot get a bad rule past these visitors.
set -eu
pattern=swordfish
if [[ $1 == word ]]; then pattern='(^|[^[:alnum:]_])swordfish($|[^[:alnum:]_])'; fi
if [[ $2 == fold ]]; then shopt -s nocasematch; fi

visit() {
  local expected=$1 said=$2 actual=closed
  if [[ $said =~ $pattern ]]; then actual=open; fi
  if [[ $actual != "$expected" ]]; then
    printf '"%s" left the door %s. Expected %s.\n' "$said" "$actual" "$expected"
    exit 1
  fi
}

visit open 'swordfish'
visit open 'SWORDFISH'
visit open 'The password is swordfish!'
visit closed 'swordfishing'
visit closed 'broadswordfish'
visit closed 'let me in'
echo 'All six visitors got the right answer.'
