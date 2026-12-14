import { mkdirSync } from "node:fs";

const [commit, command, engine, plugins, target = "target"] = Bun.argv.slice(2);
function capture(...argv: string[]) {
  const child = Bun.spawnSync(argv, { stderr: "inherit" });
  if (!child.success) process.exit(child.exitCode || 1);
  return child.stdout.toString().trimEnd();
}
function run(...argv: string[]) {
  const child = Bun.spawnSync(argv, { stdio: ["inherit", "inherit", "inherit"] });
  if (!child.success) process.exit(child.exitCode || 1);
}
function fail(message: string): never {
  console.error(message);
  process.exit(1);
}

if (!commit) fail("expected_commit is required");
if (engine === plugins) fail("engine_dir and plugin_root must be distinct");
const actual = capture("git", "rev-parse", "--verify", "HEAD^{commit}");
const expected = capture("git", "rev-parse", "--verify", `${commit}^{commit}`);
if (actual !== expected) fail(`refusing runtime build: checkout HEAD ${actual} != expected ${expected}`);

run("just", "check", "source-install");
run("just", "prepare", "lua-dependencies", `${target}/lua-dependencies`);
run("cargo", "build", "--workspace", "--release", "--locked", "--target-dir", target);
mkdirSync(engine, { recursive: true });
mkdirSync(plugins, { recursive: true });
function install(name: string, dest: string) {
  run("install", "-m", "0755", `${target}/release/${name}`, dest);
}
install("nefor", `${engine}/${command}`);
for (const name of ["nefor-engine", "nefor-lua-executor"]) install(name, `${engine}/${name}`);
for (const name of capture("tools/plugin-binaries.sh").split(/\s+/).filter(Boolean)) {
  install(name, `${plugins}/${name}`);
}
console.log(`  ${engine}/${command}`);
console.log(`  plugins -> ${plugins}`);
