#!/usr/bin/env bash
# The agent with a model behind OpenAI's protocol, through plugins/openai.
set -euo pipefail
source "$NEFOR_FLOW_ASSERTIONS"
ask() { bun --no-env-file "$NEFOR_FLOW_DIR/service.ts" "$@"; }

printf 'ARCTIC POSTCARD\n' > postcard.txt
flow_assert F-plain-turn-06 ask 'Read the postcard' > postcard.json
flow_assert F-plain-turn-06 flow_answer '.answer | startswith("It says: ") and contains("ARCTIC POSTCARD")' postcard.json
flow_assert F-plain-turn-06 jq -es '.[0].key == "Bearer sesame" and .[0].model == "small"
  and any(.[0].tools[]; .function.name == "read_file") and .[0].usage == {"include": true}
  and .[1].messages[-2].tool_calls[0].function.name == "read_file"' requests.jsonl

ask 'And now?' resume "$(flow_session postcard.json)" > resumed.json
flow_assert F-plain-turn-06 flow_answer '.answer == "You have said 2 things."' resumed.json

ask 'Are you busy?' --screen > busy.json
flow_assert F-plain-turn-06 flow_answer '.answer == "You have said 1 things."' busy.json
flow_assert F-plain-turn-06 grep -Eq '[0-9]+ tok/s' busy.json

ends_in_error() { ask "$1" --screen > "$2" || true; flow_turn "$2" | jq -e '.status == "error"'; }
flow_assert F-plain-turn-06 ends_in_error 'Something forbidden' forbidden.json
flow_assert F-plain-turn-06 grep -Fq 'this model is not for you' forbidden.json
flow_assert F-plain-turn-06 ends_in_error 'Be silent' silent.json
flow_assert F-plain-turn-06 grep -Fq 'lab stopped with exit code 137' silent.json
