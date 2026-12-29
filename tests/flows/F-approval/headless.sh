# What each mode does with what the released `da` says about a command. The mock picks the commands.
# Only a person can decide in safe mode, so that is in tui.json.
review() { # mode, verdict: writes $probe.json, and the command writes $marker if it runs
  probe=$1-$2 marker=approval-$1-$2.txt
  nefor exec --one-shot --json --permission-mode "$1" "Review workflow $probe" > "$probe.json"
}
runs() { answers "$probe.json" 'rtrimstr("\n") == "Workflow wrote: amber"'; }
refuses() { # reason
  answers "$probe.json" "startswith(\"Workflow review returned: [tool error]\") and contains(\"$1\")"
  [[ ! -e $marker ]]
}

probe=default-uncertain marker=approval-default-uncertain.txt
nefor exec --one-shot --json "Review workflow $probe" > "$probe.json"
refuses 'auto mode refuses uncertain calls'

review auto allowed; runs
review yolo allowed; runs
review auto uncertain; refuses 'auto mode refuses uncertain calls'; refuses 'not shown to be safe'
review yolo uncertain; runs
[[ $(cat "$marker") == amber ]]
review auto denied; refuses 'forbidden by the command classifier'
review yolo denied; runs
