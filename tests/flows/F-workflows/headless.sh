source "$NEFOR_FLOW_DIR/setup.sh"
ask() { nefor exec --one-shot --json --permission-mode yolo "$1"; }
ask 'what is my cwd' > pwd.json
answers pwd.json "sub(\"\\\\n+$\"; \"\") == \"Working directory: $(pwd -P)\""
ask 'list files' > list.json
answers list.json 'startswith("Files in cwd: ") and contains("flow-directory-probe.txt")'
