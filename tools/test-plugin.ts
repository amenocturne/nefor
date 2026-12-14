import { chmodSync, mkdirSync, mkdtempSync, writeFileSync } from "node:fs";

const [phase, requested, ...args] = Bun.argv.slice(2);
if (phase !== "mag-plugin" && phase !== "basic-tools") throw new Error(`Unknown plugin: ${phase}`);
const mag = phase === "mag-plugin";
const pkg = mag ? "mag-plugin" : "basic-tools-plugin";
const directory = mag ? "mag" : "basic-tools";
const target = requested ?? (mag ? "mag_plugin_default" : "basic_tools_default");
const repo = process.cwd();
mkdirSync("tmp/prepared-tests", { recursive: true });
const artifacts = mkdtempSync(`${repo}/tmp/prepared-tests/${phase}.`);

function run(...argv: string[]) {
  const child = Bun.spawnSync(argv, { stdio: ["inherit", "inherit", "inherit"] });
  if (!child.success) process.exit(child.exitCode || 1);
}

type Artifact = { executable: string; target: { name: string }; profile: { test: boolean } };
function cargo(file: string, ...args: string[]): Artifact[] {
  const child = Bun.spawnSync(["cargo", ...args, "--message-format=json-render-diagnostics"], {
    stderr: "inherit",
  });
  writeFileSync(`${artifacts}/${file}.jsonl`, child.stdout);
  if (!child.success) process.exit(child.exitCode || 1);
  return child.stdout.toString().split("\n").filter(Boolean)
    .map(line => JSON.parse(line)).filter(message => message.executable != null);
}

const helpers = cargo("helpers", "build", "-p", "nefor-test-watchdog");
const tests = cargo("tests", "test", "-p", pkg, "--features", "full-tests", "--test", target, "--no-run");
const executables = [...new Set([...helpers, ...tests].map(item => item.executable))].sort();
const manifest = `${artifacts}/executables.txt`;
writeFileSync(manifest, executables.join("\n") + "\n");
chmodSync(manifest, 0o444);
const watchdog = helpers.find(item => item.target.name === "nefor-test-watchdog");
const binaries = tests.filter(item => item.profile.test);
if (!watchdog || binaries.length !== 1) throw new Error(`Expected watchdog and one test executable in ${artifacts}`);

if (process.platform === "darwin") {
  for (const path of executables) {
    run("codesign", "--force", "--sign", "-", path);
    run("codesign", "--verify", "--strict", path);
  }
}
run(watchdog.executable, "--phase", phase, "--working-directory", `${repo}/plugins/${directory}`,
  "--artifact-root", artifacts, "--", binaries[0].executable, ...args);
if (process.platform === "darwin") {
  for (const path of executables) run("codesign", "--verify", "--strict", path);
}
