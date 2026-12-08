-- Static run help, available before any packages have been installed.
return [[
Usage: nefor run [OPTIONS]

  --frontend tui|cli    the terminal UI (default) or one headless turn
  --prompt TEXT         the first prompt (required by the CLI)
  --format text|json    the CLI's output format
  --resume ID           continue a saved session (also --session ID)
  --mode safe|auto|yolo the permission mode (--yolo is short for yolo)
  --prepare-packages    install the configured packages and exit
  --help                print this help
]]
