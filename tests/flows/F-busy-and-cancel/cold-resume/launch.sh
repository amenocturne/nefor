nefor --permission-mode yolo
next_screen 'Cold reopen' 181
export NEFOR_FLOW_REOPENED=1
nefor --permission-mode yolo resume "$(saved_session)"
# The model was asked nothing until the person wrote.
[[ $(cat cold-provider-prompts.txt) == 'Human input after cold reopen' ]]
