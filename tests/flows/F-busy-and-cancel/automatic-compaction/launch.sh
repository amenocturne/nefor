# The same session as in engine/tests/compaction_process.rs, on a screen. The example shortens no
# conversation by itself, so its settings are changed here.
export NEFOR_DEFAULT_MODEL=gpt-test
sed -i.old 's/kind = "Disabled"/soft_percent = 60, step_percent = 10, hard_percent = 90/' "$NEFOR_CONFIG_DIR/config/settings.lua"
nefor --permission-mode yolo
