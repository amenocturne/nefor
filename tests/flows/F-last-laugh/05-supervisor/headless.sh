here="$NEFOR_DEV_DIR/examples/05-supervisor"
export PATH="$CARGO_TARGET_DIR/debug:$PATH"
export NEFOR_CONFIG_DIR="$PWD/club"
mkdir "$NEFOR_CONFIG_DIR"
cp "$here"/*.{lua,mag,json} "$NEFOR_CONFIG_DIR/"

run_shift() {
  printf '%s\n' "$1" | "$here/start.sh" > transcript
  grep -Fx "Shift over. Calls spent: $2." transcript
}

run_shift no 6
grep -Fx 'Keeping the original manager.' transcript
grep -Fx 'Manager: Our guest was Vera.' transcript

run_shift yes 5
grep -Fx 'Usage: 2 of 5 calls spent.' transcript
grep -Fx 'Call 4: doorman' transcript
grep -F 'Manager: Seat Vera at' transcript
grep -Fx 'Manager: Closed for the night. The call budget is spent.' transcript

# Room for the manager to make a call, but none for the agent it hires.
sed 's/limit: 5/limit: 3/' "$here/guarded.mag" > "$NEFOR_CONFIG_DIR/guarded.mag"
run_shift yes 3
grep -F 'No call left for doorman.' transcript
grep -Fx 'Usage: 3 of 3 calls spent.' transcript

echo 'bad MAG' > "$NEFOR_CONFIG_DIR/guarded.mag"
run_shift yes 6
grep -F 'Cannot start the proposal:' transcript
grep -Fx 'Manager: Our guest was Vera.' transcript

# The manager's process has no user node. Only the supervisor can ask.
sed 's/nefor.factory.usage/nefor.factory.user/' "$here/guarded.mag" > "$NEFOR_CONFIG_DIR/guarded.mag"
run_shift yes 6
grep -F 'Cannot start the proposal:' transcript
grep -Fx 'Manager: Our guest was Vera.' transcript

# A failure on the last paid call is still a failure. No second attempt.
cp "$here/guarded.mag" "$NEFOR_CONFIG_DIR/"
mv "$NEFOR_CONFIG_DIR/mock.lua" "$NEFOR_CONFIG_DIR/script.lua"
cat > "$NEFOR_CONFIG_DIR/mock.lua" <<'LUA'
local script = require("script")
return function(messages, done, id, system, root)
  local last = messages[#messages]
  if last.role == "tool" and last.content:find("piano") then
    return done(nil, "The manager left.")
  end
  script(messages, done, id, system, root)
end
LUA
printf 'yes\n' | ends_with 1 "$here/start.sh" > transcript
grep -Fx 'Call 5: lead' transcript
grep -F 'The manager left.' transcript
[[ $(grep -c '^Call ' transcript) == 5 ]]
