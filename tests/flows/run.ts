// Runs flows: the built example agent in a terminal and from a command line, with a script as its model.
// `just check flows [F-NAME | F-NAME/PART ...]` builds nefor and calls this. README.md says how a flow is
// written.
import {
  copyFileSync, cpSync, existsSync, mkdirSync, mkdtempSync, openSync, readFileSync, readdirSync, renameSync, rmSync, symlinkSync,
  writeFileSync,
} from "node:fs";
import { homedir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { da } from "../../tools/da.ts";

const flows = import.meta.dir;
const repo = resolve(flows, "../..");
const programs = resolve(repo, process.env.CARGO_TARGET_DIR || "target", "debug");
const parallelFrontends = 5;
const secondsToWait = 10; // for a step that doesn't say `within`

type Step = Record<string, any>;
type Scenario = { size: [number, number]; run?: string; provider?: string; steps: Step[] };
type Run = { name: string; folder: string; scenario?: Scenario };

/** The steps of tui.json in the words of tui-driver, which runs them. */
function driverSteps({ within = secondsToWait, times = 1, ...step }: Step): Step[] {
  const [[what, value]] = Object.entries(step);
  const timeout_ms = within * 1000;
  const enter = { kind: "key", key: "Enter" };
  const steps: Record<string, Step[]> = {
    see: [{ kind: "wait_text", text: value, timeout_ms }],
    gone: [{ kind: "wait_not_text", text: value, timeout_ms }],
    match: [{ kind: "wait_regex", regex: value, timeout_ms }],
    idle: [{ kind: "wait_idle", idle_ms: value, timeout_ms }],
    enter: [{ kind: "paste", text: value }, enter],
    paste: [{ kind: "paste", text: value }],
    type: [{ kind: "type", text: value }],
    key: [{ kind: "key", key: value }],
    resize: [{ kind: "resize", cols: value?.[0], rows: value?.[1] }],
    exit: [{ kind: "wait_exit", timeout_ms }, { kind: "assert_exit_code", expected: value }],
  };
  if (!steps[what]) throw new Error(`unknown step ${JSON.stringify(step)}`);
  return Array.from({ length: times }, () => steps[what]).flat();
}

function runsIn(name: string): Run[] {
  const folder = join(flows, name);
  const scenario = existsSync(join(folder, "tui.json")) && JSON.parse(readFileSync(join(folder, "tui.json"), "utf8"));
  return [
    ...(scenario ? [{ name: `${name} (tui)`, folder, scenario }] : []),
    ...(existsSync(join(folder, "headless.sh")) ? [{ name: `${name} (headless)`, folder }] : []),
  ];
}

function select(names: string[]): Run[] {
  const foldersIn = (path: string) => readdirSync(path, { withFileTypes: true })
    .filter(entry => entry.isDirectory()).map(({ name }) => name).sort();
  const wanted = names.length ? names : foldersIn(flows).filter(name => name.startsWith("F-"));
  return [...new Set(wanted)].flatMap(name => {
    if (!existsSync(join(flows, name))) throw new Error(`no flow ${name}`);
    const runs = [name, ...foldersIn(join(flows, name)).map(part => `${name}/${part}`)].flatMap(runsIn);
    if (!runs.length) throw new Error(`${name} has no tui.json and no headless.sh`);
    return runs;
  });
}

/** The commit of MAG that Cargo fetched for the build. */
function magCheckout() {
  const capture = (...command: string[]) => {
    const child = Bun.spawnSync(command, { cwd: repo, stderr: "inherit" });
    if (!child.success) throw new Error(`"${command.join(" ")}" failed`);
    return child.stdout.toString().trim();
  };
  const host = capture("rustc", "--print", "host-tuple"); // What other systems need may not be there.
  const metadata = capture("cargo", "metadata", "--format-version=1", "--locked", "--offline", "--filter-platform", host);
  const mag = JSON.parse(metadata).packages.find(({ name, source }) => name === "mag" && source);
  return dirname(mag.manifest_path);
}

/** A copy of the example agent, with an init.lua that calls example-fixture.lua. */
function copyExample(config: string) {
  cpSync(join(repo, "examples/nefor-agent"), config, { recursive: true });
  renameSync(join(config, "init.lua"), join(config, "stock-init.lua"));
  copyFileSync(join(repo, "tests/fixtures/example-wrapper.lua"), join(config, "init.lua"));
}

async function run({ name, folder, scenario }: Run, root: string, shared: Record<string, string>) {
  const inRoot = (path: string) => {
    mkdirSync(join(root, path), { recursive: true });
    return join(root, path);
  };
  const home = inRoot("home"), workspace = inRoot("workspace"), config = join(root, "config");
  copyExample(config);
  const provider = [
    join(folder, scenario?.provider ?? "provider.lua"), join(folder, "../provider.lua"), join(config, "mock-provider/init.lua"),
  ].find(existsSync)!;
  const env = {
    ...shared,
    TERM: "xterm-256color",
    HOME: home,
    TMPDIR: inRoot("tmp"),
    NEFOR_CONFIG_DIR: config,
    NEFOR_DATA_DIR: inRoot("data"),
    NEFOR_SESSIONS_DIR: inRoot("sessions"),
    NEFOR_DEFAULT_PROVIDER: "mock-plugin",
    NEFOR_DEFAULT_MODEL: "mock-model",
    NEFOR_MOCK_PROVIDER_SCRIPT: provider,
    NEFOR_TEST_EXAMPLE_FIXTURE: join(flows, "example-fixture.lua"),
    NEFOR_FLOW_DIR: folder,
    NEFOR_FLOW_WORKSPACE: workspace,
  };
  const bash = (script: string) => ["bash", "-c", `source "${flows}/flow.sh"\n${script}`];

  let command = bash(`source "$NEFOR_FLOW_DIR/headless.sh"`);
  if (scenario) {
    const [cols, rows] = scenario.size;
    writeFileSync(join(root, "tui.json"), JSON.stringify({
      name,
      command: { argv: bash(`export NEFOR_FLOW_TTY=$(tty)\n${scenario.run ?? "nefor"}`), cwd: workspace, cols, rows },
      steps: scenario.steps.flatMap(driverSteps),
    }));
    command = [
      "tui-driver", "run-script", join(root, "tui.json"), "--repo-root", workspace, "--artifacts-dir", join(root, "screen"),
      ...Object.entries(env).flatMap(([key, value]) => ["--env", `${key}=${value}`]),
    ];
  }
  // Several run at a time, so the output of each is printed whole when it ends.
  const log = join(root, "output.log");
  const output = openSync(log, "w");
  const child = Bun.spawn(command, { cwd: workspace, env, stdout: output, stderr: output });
  const passed = await child.exited === 0;
  console.log(`=== ${name}: ${passed ? "passed" : "FAILED"} ===\n${readFileSync(log, "utf8")}`);
  return passed;
}

const runs = select(Bun.argv.slice(2));
if (runs.some(({ scenario }) => scenario) && !Bun.which("tui-driver")) throw new Error("tui-driver isn't installed");
mkdirSync(join(repo, "tmp"), { recursive: true });
const root = mkdtempSync(join(repo, "tmp/check-flows."));
mkdirSync(join(root, "bin"));
symlinkSync(join(programs, "nefor"), join(root, "bin/nefor"));
mkdirSync(join(root, "da/bin"), { recursive: true });
symlinkSync(await da(), join(root, "da/bin/da"));
const shared = {
  PATH: `${root}/bin:${process.env.PATH}`,
  CARGO_TARGET_DIR: dirname(programs),
  NEFOR_DEV_DIR: repo,
  // In the home of a flow, rustup would install Rust again.
  CARGO_HOME: process.env.CARGO_HOME ?? join(homedir(), ".cargo"),
  RUSTUP_HOME: process.env.RUSTUP_HOME ?? join(homedir(), ".rustup"),
  NEFOR_TEST_MAG_DIR: magCheckout(),
  NEFOR_FLOW_DA: join(root, "da"),
  // Moves an actor to the front: nothing may depend on the order in which they start.
  NEFOR_FLOW_GATE_FIRST: process.env.NEFOR_FLOW_GATE_FIRST ?? "",
};

const failed: string[] = [];
const queue = runs.entries();
await Promise.all(Array.from({ length: parallelFrontends }, async () => {
  for (const [index, each] of queue) if (!await run(each, join(root, String(index)), shared)) failed.push(each.name);
}));
if (failed.length) {
  console.error(`${failed.length} of ${runs.length} failed: ${failed.join(", ")}\nWhat they left is in ${root}`);
  process.exit(1);
}
rmSync(root, { recursive: true });
console.log(`all ${runs.length} passed`);
