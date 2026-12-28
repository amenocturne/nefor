here="$NEFOR_DEV_DIR/examples/03-workshop"
export PATH="$CARGO_TARGET_DIR/debug:$PATH"
export NEFOR_CONFIG_DIR="$here"
export NEFOR_DATA_DIR="$NEFOR_DATA_DIR/first-run"

ends_with 1 env -u NEFOR_DEV_DIR "$here/start.sh" 2> missing-checkout
grep -Fq 'just run-example 03-workshop' missing-checkout

"$here/start.sh" > default
grep -Fx 'Reviewer: changes requested.' default
grep -Fx 'Visitors (exit 1): "swordfishing" left the door open. Expected closed.' default
grep -Fx 'Implementer hears: "swordfishing" left the door open. Expected closed.' default
grep -Fx 'Passed: whole word, ignore case' default
[[ $(grep -c '^Visitors' default) == 2 ]]

# Both a review and a failed check spend the same budget.
ends_with 1 "$here/start.sh" scripted 1 > short
grep -Fx 'Stuck: "swordfishing" left the door open. Expected closed.' short
[[ $(grep -c '^Proposal' short) == 2 ]]

# A human can object to a perfectly good proposal. No objection runs Bash.
printf 'no\nno\ntry again\n' | ends_with 1 "$here/start.sh" you > human
grep -Fx 'Stuck: try again' human
if grep -q '^Visitors' human; then exit 1; fi

export NEFOR_CONFIG_DIR="$NEFOR_FLOW_DIR"
"$here/start.sh" > nested
grep -Fx 'Nested graph, compiler error and unknown handler passed.' nested
grep -Fx 'Missing visitors factory prevented the workshop from starting.' nested
