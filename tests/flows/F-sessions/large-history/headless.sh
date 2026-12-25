# Each page is an answer of 1.5 MB.
nefor exec --one-shot --json 'Save page 1' > seed.json
session=$(session_of seed.json)
for page in 2 3; do nefor exec --one-shot --json resume "$session" "Save page $page" > "page-$page.json"; done
nefor exec --one-shot --json resume "$session" 'Check the saved pages' > resumed.json
answers resumed.json '. == "All three pages restored in order."'
