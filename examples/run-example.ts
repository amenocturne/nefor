// Builds this checkout and runs one of its examples: run-example.ts <example> [arguments]
import { existsSync, readdirSync } from "node:fs";

const repo = process.cwd();
const [example, ...args] = Bun.argv.slice(2);
const examples = readdirSync(`${repo}/examples`, { withFileTypes: true })
  .filter((entry) => entry.isDirectory() && existsSync(`${repo}/examples/${entry.name}/init.lua`))
  .map((entry) => entry.name)
  .sort();
if (!examples.includes(example)) {
  console.error(`Usage: just run-example <example> [arguments]\nExamples: ${examples.join(", ")}`);
  process.exit(2);
}
const env = process.env;
if (!env.HOME) throw new Error("HOME must be set");
env.NEFOR_DEV_DIR = repo;
env.NEFOR_CONFIG_DIR = `${repo}/examples/${example}`;
env.NEFOR_DATA_DIR = `${env.HOME}/.local/share/nefor-example`;
env.NEFOR_SESSIONS_DIR = `${env.NEFOR_DATA_DIR}/sessions`;
env.CARGO_TARGET_DIR = `${repo}/target`;
env.PATH = `${repo}/target/debug:${env.PATH}`;
delete env.NEFOR_EXECUTABLE_ROOT;
delete env.NEFOR_LOG_FILE;
delete env.NEFOR_LOG_STDERR;

// A small example starts the engine itself, and the agent is started by `nefor`.
const own = `${env.NEFOR_CONFIG_DIR}/start.sh`;
const start = existsSync(own) ? own : `${repo}/target/debug/nefor`;

// Ctrl+C is for nefor: wait until it has closed.
process.on("SIGINT", () => {});

for (const argv of [
  ["cargo", "build", "--workspace", "--locked", "--target-dir", env.CARGO_TARGET_DIR],
  [start, ...args],
]) {
  // Without `env` the child gets the variables as they were before the changes above.
  const child = Bun.spawnSync(argv, { env, stdio: ["inherit", "inherit", "inherit"] });
  if (!child.success) process.exit(child.exitCode || 1);
}
