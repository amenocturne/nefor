# A second provider, whose model has no reasoning effort. After the session moved to it, only the file of
# the session is kept, and nefor starts with another provider's effort as its setting.
cat > "$NEFOR_CONFIG_DIR/config/local.lua" <<'LUA'
return {
  reasoning_effort = assert(os.getenv("EFFORT")),
  extra_providers = { { kind = "mock", name = "effortless", mock_script = os.getenv("NEFOR_MOCK_PROVIDER_SCRIPT") } },
}
LUA
NEFOR_DEFAULT_MODEL=prior-model EFFORT=low nefor
rm -r "$NEFOR_DATA_DIR"
next_screen 'Only the session file is left' 151
EFFORT=high nefor resume "$(saved_session)"
# Then the settings don't start that provider any more.
echo 'return {}' > "$NEFOR_CONFIG_DIR/config/local.lua"
next_screen 'The second provider is gone' 150
NEFOR_DEFAULT_MODEL=prior-model nefor resume "$(saved_session)"
diff requests.txt - <<'REQUESTS'
mock-plugin prior-model low
effortless effortless-model nil
effortless effortless-model nil
mock-plugin prior-model nil
REQUESTS
