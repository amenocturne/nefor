# An agent that may only read, in each permission mode: it runs nothing that writes, whatever the mode.
mode=$1
mkdir "readonly-$mode-destructive-target" # Its destructive command would delete this.
nefor --permission-mode safe
for verdict in allowed uncertain destructive; do [[ ! -e readonly-$mode-$verdict.txt ]]; done
[[ -d readonly-$mode-destructive-target ]]
