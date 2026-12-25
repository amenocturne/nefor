mkdir origin elsewhere
(cd origin && NEFOR_DEFAULT_MODEL=opening-model nefor exec --one-shot --json 'Save the copper lantern') > seed.json
answers seed.json 'endswith("Model: opening-model")'
session=$(session_of seed.json)

# In another folder and with another default model, a resumed session keeps its own.
cd elsewhere
nefor exec --one-shot --json resume "$session" 'Recall the saved item' > resumed.json
answers resumed.json '. == "Recalled copper lantern once. Model: opening-model. Origin: origin"'
[[ $(session_of resumed.json) == "$session" ]]
nefor exec --one-shot --json 'Save the copper lantern' > fresh.json
answers fresh.json 'endswith("Model: mock-model")'
