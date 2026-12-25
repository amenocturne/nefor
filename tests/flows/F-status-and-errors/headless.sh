ends_with 1 nefor exec --one-shot --json 'Trigger provider overload' > failure.json
turn failure.json | jq -e '.status == "error" and (.error | tostring | contains("Mock provider overloaded"))'
