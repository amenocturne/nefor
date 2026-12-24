// Builds every Rust test of the workspace once, then runs the test programs, several at a time:
//
//   bun tools/run-cargo-tests.ts default|full LIMIT_SECONDS
//
// `default` runs the targets that need no feature; `full` runs those behind `full-tests` too. Cargo says
// which programs it built, so a new test target joins its lane by being in a Cargo.toml.
// `cargo test` would run the programs one after another, and without a time limit for each.
import { basename, dirname } from "node:path";
import { runIsolated, stopped } from "./run-isolated.ts";

const [lane, limit] = Bun.argv.slice(2);
const limitSeconds = Number(limit);
if (!["default", "full"].includes(lane) || !(limitSeconds > 0)) {
  console.error("usage: bun tools/run-cargo-tests.ts default|full LIMIT_SECONDS");
  process.exit(2);
}
const features = lane === "full" ? ["--all-features"] : [];
// The full lane has tests that measure time, so its programs run alone.
const programsAtOnce = lane === "full" ? 1 : 4;

type Program = { name: string; command: string[]; cwd: string };

function buildTests(): Program[] {
  const build = Bun.spawnSync([
    "cargo", "build", "--workspace", "--locked", "--lib", "--bins", "--tests", ...features,
    "--message-format=json-render-diagnostics",
  ], { stderr: "inherit" });
  if (!build.success) process.exit(build.exitCode || 1);
  return build.stdout.toString().split("\n").filter(Boolean)
    .map(line => JSON.parse(line))
    .filter(message => message.reason === "compiler-artifact" && message.executable && message.profile.test)
    .map(({ executable, target, manifest_path }) => {
      const cwd = dirname(manifest_path); // Where Cargo runs them too.
      return { name: `${basename(cwd)} ${target.kind[0]} ${target.name}`, command: [executable], cwd };
    })
    .sort((a, b) => a.name < b.name ? -1 : 1);
}

const documentation: Program = {
  name: "examples in the documentation",
  command: ["cargo", "test", "--workspace", "--locked", "--doc", ...features],
  cwd: process.cwd(),
};

const waiting = [documentation, ...buildTests()];
const count = waiting.length;
const failed: string[] = [];
let stop = false;
stopped.then(() => stop = true);

async function run(program: Program) {
  const output: Uint8Array[] = [];
  const start = performance.now();
  const exitCode = await runIsolated({
    command: program.command,
    cwd: program.cwd,
    limitSeconds,
    onOutput: (_, text) => void output.push(text),
  });
  const seconds = ((performance.now() - start) / 1000).toFixed(1);
  const result = exitCode === 0 ? "passed" : `FAILED with exit code ${exitCode}`;
  if (exitCode !== 0) failed.push(program.name);
  // Programs overlap, so each one's output is printed whole when it ends.
  const title = `=== ${program.name}: ${result} after ${seconds} s ===\n`;
  await Bun.write(Bun.stdout, Buffer.concat([Buffer.from(title), ...output]));
}

async function runNext() {
  while (!stop && waiting.length) await run(waiting.shift()!);
}

await Promise.all(Array.from({ length: programsAtOnce }, runNext));
if (stop) process.exit(await stopped);
console.log(`Rust tests (${lane}): ${count - failed.length} of ${count} programs passed`);
if (failed.length) {
  console.log(`Failed:\n${failed.map(name => `  ${name}`).join("\n")}`);
  process.exit(1);
}
