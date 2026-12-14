for (const command of [
  "cargo test -p openai-provider --lib",
  "cargo test -p openai-provider --test openai_provider_default",
  "cargo test -p openai-provider --features full-tests --test stream_integration",
  "cargo test -p openai-provider --features full-tests --test completion_dispatch",
  "cargo test -p chatgpt-provider --features full-tests",
  "cargo test -p nefor-lua-executor --test openai_provider_lib_test",
  "cargo test -p nefor-lua-executor --test example_openai_provider_test",
]) {
  const child = Bun.spawnSync(command.split(" "), { stdio: ["inherit", "inherit", "inherit"] });
  if (!child.success) process.exit(child.exitCode || 1);
}
