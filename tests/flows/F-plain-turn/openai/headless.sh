# The agent with a model behind OpenAI's protocol, through plugins/openai. service.ts is that service,
# and starts the agent.
ask() { bun --no-env-file "$NEFOR_FLOW_DIR/service.ts" "$@"; }

echo 'ARCTIC POSTCARD' > postcard.txt
ask 'Read the postcard' > postcard.json
answers postcard.json 'startswith("It says: ") and contains("ARCTIC POSTCARD")'
jq -es '.[0].key == "Bearer sesame" and .[0].model == "small"
  and any(.[0].tools[]; .function.name == "read_file") and .[0].usage == {"include": true}
  and .[1].messages[-2].tool_calls[0].function.name == "read_file"' requests.jsonl

ask 'And now?' resume "$(session_of postcard.json)" > resumed.json
answers resumed.json '. == "You have said 2 things."'

# The first answer of the service is that it is busy.
ask 'Are you busy?' --screen > busy.json
answers busy.json '. == "You have said 1 things."'
grep -Eq '[0-9]+ tok/s' busy.json

# Two answers break off, one in its text and one in a tool call. Nothing of them is left.
rm requests.jsonl
ask 'Tell the story on the postcard' > story.json
answers story.json 'startswith("It says: ") and contains("ARCTIC POSTCARD") and (contains("Once") | not)'
jq -es 'length == 4 and (.[0:3] | unique | length) == 1
  and ([.[3].messages[] | select(.role == "tool")] | length) == 1' requests.jsonl

ends_with 1 ask 'Something forbidden' --screen > forbidden.json
turn forbidden.json | jq -e '.status == "error"'
grep -Fq 'this model is not for you' forbidden.json

# The program of the provider is killed in the middle of the answer.
ends_with 1 ask 'Be silent' --screen > silent.json
turn silent.json | jq -e '.status == "error"'
grep -Fq 'lab stopped with exit code 137' silent.json
