// Builds Rust tests and runs them; the recipes in just/test.just call it:
//
//   bun tools/rust-tests.ts build                      every program and test, and runs nothing
//   bun tools/rust-tests.ts default                    the tests that `cargo test` runs
//   bun tools/rust-tests.ts full                       and the slow ones, `test = false` in a Cargo.toml
//   bun tools/rust-tests.ts NAME... [-- ARGUMENT...]   some, and what to pass to them
//
// NAME is a test target of any crate. `openai/program` is the one of plugins/openai, since other
// crates have a `program` too, and `openai/unit` are the tests inside its code.
//
// Whenever Cargo builds, it puts the programs into target/debug anew, even if nothing changed, and a
// test that starts one at that moment fails. So everything is built before the first test runs. To
// run several of these commands at a time, run `build` first and the others with NEFOR_TESTS_BUILT=1:
// they run what it built, without Cargo.
import { basename, dirname } from "node:path";
import { magCheckout } from "./example-package-fixtures.ts";
import { print, runIsolated, stopped } from "./run-isolated.ts";

type Test = { name: string; command: string[]; cwd: string; slow: boolean };
type Built = { tests: Test[]; programs: string[] };

const testsAtOnce = 4;
const { CARGO_TARGET_DIR = "target", NEFOR_TESTS_BUILT } = process.env;
const list = `${CARGO_TARGET_DIR}/rust-tests.json`;

const args = Bun.argv.slice(2);
const separator = args.indexOf("--");
const names = separator < 0 ? args : args.slice(0, separator);
const passedOn = separator < 0 ? [] : args.slice(separator + 1);
const [what] = names;
if (!what) {
  console.error("usage: bun tools/rust-tests.ts build | default | full | NAME... [-- ARGUMENT...]");
  process.exit(2);
}
const everything = what === "build" || what === "full";

function cargoBuild(...targets: string[]): Built {
  // Always the whole workspace: for one package Cargo picks other features and builds much of it again.
  const cargo = Bun.spawnSync([
    "cargo", "build", "--workspace", "--locked", "--bins", ...targets, "--message-format=json-render-diagnostics",
  ], { stderr: "inherit" });
  if (!cargo.success) process.exit(cargo.exitCode || 1);
  const built = cargo.stdout.toString().split("\n").filter(Boolean)
    .map(line => JSON.parse(line))
    .filter(({ reason, executable }) => reason === "compiler-artifact" && executable);
  return {
    tests: built.filter(({ profile }) => profile.test).map(asTest),
    programs: built.filter(({ profile }) => !profile.test).map(({ executable }) => executable),
  };
}

function asTest({ executable, target, manifest_path }): Test {
  const cwd = dirname(manifest_path); // Where Cargo runs them too.
  const [kind] = target.kind;
  const name = kind === "test" ? target.name : kind === "bin" ? `unit (${target.name})` : "unit";
  return { name: `${basename(cwd)}/${name}`, command: [executable], cwd, slow: kind === "test" && !target.test };
}

async function build(): Promise<Built> {
  if (NEFOR_TESTS_BUILT === "1") return Bun.file(list).json();
  const isTarget = (name: string) => !name.endsWith("/unit") && !others.some(test => test.name.endsWith(name));
  const quick = everything || !names.every(isTarget) || what === "default";
  const byName = names.filter(isTarget).flatMap(name => ["--test", basename(name)]);
  const some = everything ? ["--test", "*"] : what === "default" ? [] : byName;
  const parts = [...(quick ? [cargoBuild("--tests")] : []), ...(some.length ? [cargoBuild(...some)] : [])];
  const tests = new Map(parts.flatMap(part => part.tests).map(test => [test.command[0], test]));
  const programs = [...new Set(parts.flatMap(part => part.programs))];

  // macOS checks a new program when it first starts, which takes longer the more start at a time, and some
  // tests don't wait that long.
  if (quick) await Promise.all(programs.map(program => Bun.spawn([program, "--version"], {
    stdio: ["ignore", "ignore", "ignore"],
  }).exited));
  return { tests: [...tests.values()], programs };
}

// Two that belong to the Rust programs and are no Cargo targets.
const others: Test[] = [
  {
    name: "examples in the documentation",
    command: ["cargo", "test", "--workspace", "--locked", "--doc"],
    cwd: process.cwd(),
    slow: false,
  },
  {
    name: "wrapper/supervisor",
    command: ["bun", "test", "--no-env-file", "--timeout", "30000", "./wrapper/tests/supervisor.test.ts"],
    cwd: process.cwd(),
    slow: false,
  },
];

function select({ tests }: Built) {
  if (what === "full") return [...others, ...tests];
  if (what === "default") return [...others, ...tests.filter(test => !test.slow)];
  return names.flatMap(name => {
    const found = [...others, ...tests].filter(test =>
      test.name === name || test.name.endsWith(`/${name}`) || test.name.startsWith(`${name} (`));
    if (found.length) return found;
    console.error(`no such test: ${name}`);
    process.exit(2);
  });
}

const built = await build();
if (what === "build") {
  await Bun.write(list, JSON.stringify(built));
  process.exit();
}

process.env.NEFOR_TEST_MAG_DIR ??= magCheckout(process.cwd()); // For tests/mag_checkout.rs.
const tests = select(built).sort((a, b) => a.name < b.name ? -1 : 1);
const failed: string[] = [];
let stop = false;
stopped.then(() => stop = true);

async function run(test: Test) {
  const output: Uint8Array[] = [];
  const start = performance.now();
  const exitCode = await runIsolated({
    command: [...test.command, ...passedOn],
    cwd: test.cwd,
    limitSeconds: test.slow ? 1800 : 600,
    // Several overlap, so the output of each is printed whole when it ends.
    onOutput: tests.length === 1 ? print : (_, text) => void output.push(text),
  });
  const seconds = ((performance.now() - start) / 1000).toFixed(1);
  if (exitCode !== 0) failed.push(test.name);
  const result = exitCode === 0 ? "passed" : `FAILED with exit code ${exitCode}`;
  await print("stdout", Buffer.concat([Buffer.from(`=== ${test.name}: ${result} after ${seconds} s ===\n`), ...output]));
}

async function runAll(waiting: Test[], atOnce: number) {
  const queue = waiting.values();
  await Promise.all(Array.from({ length: atOnce }, async () => {
    for (const test of queue) if (!stop) await run(test);
  }));
}

await runAll(tests.filter(test => !test.slow), testsAtOnce);
await runAll(tests.filter(test => test.slow), 1); // Some of them measure time.
if (stop) process.exit(await stopped);
console.log(`Rust tests: ${tests.length - failed.length} of ${tests.length} programs passed`);
if (failed.length) {
  console.log(`Failed:\n${failed.map(name => `  ${name}`).join("\n")}`);
  process.exit(1);
}
