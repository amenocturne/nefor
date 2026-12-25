nefor exec --help > help.txt
grep -Fq 'Usage: nefor exec' help.txt

for command in 'nefor' 'nefor exec --one-shot probe'; do
  ends_with 2 $command --permission-mode no-such-mode 2> error.txt
  grep -Fq 'no-such-mode' error.txt
done

nefor --prepare-packages > /dev/null
[[ ! -e $NEFOR_SESSIONS_DIR || -z $(ls "$NEFOR_SESSIONS_DIR") ]] # It starts no session.

bun --no-env-file "$NEFOR_FLOW_DIR/server.ts"

# Nobody can approve anything here, so safe mode is refused before anything runs.
ends_with 2 nefor exec --one-shot --json --permission-mode safe 'Request a write' > safe.json 2> error.txt
[[ ! -s safe.json && ! -e startup-write.txt ]]
grep -qi 'manual approval.*auto.*yolo' <<< "$(tr '\n' ' ' < error.txt)"

# config/local.lua goes before the environment.
settings=$NEFOR_CONFIG_DIR/config/local.lua
echo 'return { model = "flow-local-model" }' > "$settings"
NEFOR_DEFAULT_MODEL=flow-environment-model nefor exec --one-shot --json 'Which model is running?' > model.json
answers model.json '. == "Requested model: flow-local-model"'

# A mistake in it stops the start with a message that says where, and without a screen nothing else is printed.
stops_with() { # what is in local.lua, the message
  echo "$1" > "$settings"
  local command
  for command in 'nefor' 'nefor exec --one-shot probe'; do
    ends_with 2 $command > output.txt 2> error.txt
    [[ ! -s output.txt ]]
    grep '^nefor: invalid_' error.txt | grep -Fq "$2"
  done
  [[ $(wc -l < error.txt) -eq 1 ]]
}
stops_with 'return { model =' 'config/config/local.lua:2: unexpected symbol'
stops_with 'return false' "nefor: invalid_local_config: $settings: must return a table"
stops_with 'error("two\nlines", 0)' "nefor: invalid_local_config: $settings: two\nlines"
stops_with 'return { extra_providers = { [2] = { kind = "mock", name = "second" } } }' \
  'nefor: invalid_setting: config/local.lua: `extra_providers` must be a list of providers'
echo 'return {}' > "$settings"

# One that shows only when the actors are made: the script of the mock doesn't load.
echo 'return {' > broken-mock.lua
NEFOR_MOCK_PROVIDER_SCRIPT=$PWD/broken-mock.lua ends_with 2 nefor exec --one-shot probe 2> error.txt
grep -Eq '^nefor: invalid_setting: mock-plugin: `mock_script`: .*broken-mock[.]lua:' error.txt
