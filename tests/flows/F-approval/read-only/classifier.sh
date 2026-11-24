#!/usr/bin/env bash
# Stand in only for the ReadOnly classifier, and only for these marker writes.
set -euo pipefail
if [[ $# == 1 && $1 == --version ]]; then
  printf 'da 0.3.0\n'
  exit 0
fi
[[ $# == 5 && $* == '--read-only --macos-only --help-bypass --git read' ]] || exit 70
command=$(cat)
for mode in safe auto yolo; do
  for verdict in allowed uncertain denied; do
    row="$mode-$verdict"
    marker="readonly-$row.txt"
    if [[ $command == "printf '%s\n' $row > $marker; cat $marker" ]]; then
      case $verdict in
        allowed) exit 0 ;;
        uncertain) exit 1 ;;
        denied) exit 2 ;;
      esac
    fi
  done
done
printf 'unexpected ReadOnly approval fixture command\n' >&2
exit 70
