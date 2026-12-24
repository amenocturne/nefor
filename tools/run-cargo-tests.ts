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

type TestProgram = { name: string; command: string[]; cwd: string };

function build() {
  const cargo = Bun.spawnSync([
    "cargo", "build", "--workspace", "--locked", "--lib", "--bins", "--tests", ...features,
    "--message-format=json-render-diagnostics",
  ], { stderr: "inherit" });
  if (!cargo.success) process.exit(cargo.exitCode || 1);
  const built = cargo.stdout.toString().split("\n").filter(Boolean)
    .map(line => JSON.parse(line))
    .filter(message => message.reason === "compiler-artifact" && message.executable);
  return {
    tests: built.filter(({ profile }) => profile.test),
    programs: built.filter(({ profile }) => !profile.test).map(({ executable }) => executable as string),
  };
}

/** macOS checks a new program when it first starts, longer than some tests wait for it. Get that over with. */
async function startOnce(programs: string[]) {
  const quiet = { stdio: ["ignore", "ignore", "ignore"] } as const;
  await Promise.all(programs.map(program => Bun.spawn([program, "--version"], quiet).exited));
}

function asTest({ executable, target, manifest_path }): TestProgram {
  const cwd = dirname(manifest_path); // Where Cargo runs them too.
  return { name: `${basename(cwd)} ${target.kind[0]} ${target.name}`, command: [executable], cwd };
}

const documentation: TestProgram = {
  name: "examples in the documentation",
  command: ["cargo", "test", "--workspace", "--locked", "--doc", ...features],
  cwd: process.cwd(),
};

const { tests, programs } = build();
await startOnce(programs);
const waiting = [documentation, ...tests.map(asTest).sort((a, b) => a.name < b.name ? -1 : 1)];
const count = waiting.length;
const failed: string[] = [];
let stop = false;
stopped.then(() => stop = true);

async function run(test: TestProgram) {
  const output: Uint8Array[] = [];
  const start = performance.now();
  const exitCode = await runIsolated({
    command: test.command,
    cwd: test.cwd,
    limitSeconds,
    onOutput: (_, text) => void output.push(text),
  });
  const seconds = ((performance.now() - start) / 1000).toFixed(1);
  const result = exitCode === 0 ? "passed" : `FAILED with exit code ${exitCode}`;
  if (exitCode !== 0) failed.push(test.name);
  // They overlap, so each one's output is printed whole when it ends.
  const title = `=== ${test.name}: ${result} after ${seconds} s ===\n`;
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
