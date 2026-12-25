echo 'ARCTIC POSTCARD' > postcard.txt
nefor exec --one-shot --json --screen --permission-mode yolo 'Read the postcard' > answer.json
answers answer.json '. == "Final answer: ARCTIC POSTCARD."'
# --screen adds views, and nothing prints messages of the bus.
jq -es 'any(.[]; .kind == "view" and (.root | type == "object")) and all(.[]; (has("from") and has("body")) | not)' \
  answer.json
