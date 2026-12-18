for (const command of [
  "cargo test -p nefor-lua-executor --test example_tool_gate_test",
  "cargo test -p nefor-lua-executor --features full-tests --test example_sessions_test",
  "cargo test -p nefor-lua-executor --test example_startup_test",
  "cargo test -p nefor-lua-executor --test example_openai_provider_test",
  "cargo test -p nefor-lua-executor --test example_agentic_workflow_test",
  "cargo test -p nefor-lua-executor --test example_agentic_cli_test",
  "cargo test -p nefor-lua-executor --features full-tests --test example_lead_workflow_test",
  "cargo test -p nefor-lua-executor --test example_lead_role_test",
  "cargo test -p nefor-lua-executor --test example_mag_kernel_test",
  "cargo test -p nefor-lua-executor --test example_adapters_test",
  "cargo test -p nefor-lua-executor --test instruction_files_test",
  "cargo test -p nefor-lua-executor --test read_only_tools_test",
]) {
  const child = Bun.spawnSync(command.split(" "), { stdio: ["inherit", "inherit", "inherit"] });
  if (!child.success) process.exit(child.exitCode || 1);
}
