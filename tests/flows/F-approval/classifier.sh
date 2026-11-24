#!/usr/bin/env bash
# Classify only the fixture's harmless marker commands, independently of mode.
set -euo pipefail
if [[ ${1:-} == --version ]]; then
  printf 'da 0.3.0\n'
  exit 0
fi
command=$(cat)
for probe in safe-allowed auto-allowed yolo-allowed auto-uncertain yolo-uncertain \
             safe-denied auto-denied yolo-denied allow deny failure; do
  marker="approval-$probe.txt"
  if [[ $command == "printf '%s\n' amber > $marker; cat $marker" ]]; then
    case $probe in
      *-allowed) exit 0 ;;
      *-uncertain|allow|deny) exit 1 ;;
      *-denied) exit 2 ;;
      failure) printf 'approval fixture classifier failure\n' >&2; exit 70 ;;
    esac
  fi
done
printf 'unexpected command in approval fixture classifier\n' >&2
exit 70
