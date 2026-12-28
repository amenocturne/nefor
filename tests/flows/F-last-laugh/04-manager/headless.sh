here="$NEFOR_DEV_DIR/examples/04-manager"
export PATH="$CARGO_TARGET_DIR/debug:$PATH"
export NEFOR_CONFIG_DIR="$here" MANAGER_PROVIDER=mock
unset OPENAI_API_KEY
export OPENAI_BASE_URL=http://offline.invalid

"$here/start.sh" diary > answer
grep -Fx 'Model: reader' answer
grep -F 'The Last Laugh reports: "The door policy changed on Saturday."' answer
printf 'repair\ndiary\n\n' | "$here/start.sh" > chat
grep -F 'Visitors (exit 0)' chat
grep -F 'The door policy changed on Saturday.' chat

export NEFOR_CONFIG_DIR="$NEFOR_FLOW_DIR"
"$here/start.sh" tests > tests
grep -Fx 'Manager checks passed.' tests
