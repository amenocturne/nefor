for (const command of [
  "cargo test -p nefor --lib",
  "cargo test -p nefor-lua-executor --lib",
  "cargo test -p nefor-launch -p nefor-protocol --features nefor-protocol/io",
  "cargo test -p nefor-lua-executor --test conversation_manager_test",
  "cargo test -p nefor-lua-executor --test message_type_test",
  "cargo test -p nefor-lua-executor --test example_tool_gate_test",
  "cargo test -p nefor-lua-executor --test read_only_tools_test",
  "cargo test -p nefor-lua-executor --test tool_constructor_test",
  "cargo test -p nefor-lua-executor --test frontend_lua_test",
  // The file-approval fixture launches these sibling binaries beside nefor.
  "cargo build --bins -p nefor -p nefor-wrapper -p nefor-lua-executor -p nefor-tui -p mag-plugin -p mock-plugin -p basic-tools-plugin -p tool-gate-plugin",
  "cargo test -p nefor-lua-executor --test capability_tools_lua_test",
  "cargo test -p nefor --test capability_tools_test",
  "cargo test -p tool-gate-plugin",
  "cargo test -p git-worktree-plugin",
  "cargo test -p nefor-tui --bin nefor-tui terminal_pump_tests",
]) {
  const child = Bun.spawnSync(command.split(" "), { stdio: ["inherit", "inherit", "inherit"] });
  if (!child.success) process.exit(child.exitCode || 1);
}
