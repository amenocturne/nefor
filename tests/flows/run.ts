import { installExampleWrapper, localLoaderGit, magCheckout } from "../../tools/example-package-fixtures";
import { createHash } from "node:crypto";
import {
  accessSync, chmodSync, closeSync, constants, copyFileSync, existsSync, linkSync, lstatSync, mkdirSync, mkdtempSync, openSync,
  readFileSync, readdirSync, readlinkSync, realpathSync, rmSync, symlinkSync, writeFileSync, type Stats,
} from "node:fs";
import { dirname, join, resolve } from "node:path";

const flows = import.meta.dir;
const repo = resolve(flows, "../..");
const example = "examples/nefor-agent";
const flowName = /^F-[a-z0-9]+(?:-[a-z0-9]+)*$/;
const assertionSteps = new Set([
  "wait_text", "wait_not_text", "wait_regex", "assert_exit_code", "assert_file_contains",
]);
const optionalAssertions = new Set(["wait_idle", "wait_exit"]);

type Scenario = {
  command: { argv: string[]; cwd: string };
  steps: { kind: string }[];
};
type Flow = { id: string; dir: string; headless: boolean; tui?: {
  scenario: Scenario;
  assertions: Map<number, string>;
} };

function readJson(path: string) {
  try {
    return JSON.parse(readFileSync(path, "utf8"));
  } catch (error) {
    throw new Error(`${path}: ${error.message}`);
  }
}

function loadFlow(id: string): Flow {
  const dir = join(flows, id);
  const statementFlow = id.split("/", 1)[0];
  const headless = existsSync(join(dir, "headless.sh"));
  const tuiPath = join(dir, "tui.json");
  const mapPath = join(dir, "tui-assertions.json");
  if (!existsSync(tuiPath)) {
    if (existsSync(mapPath)) throw new Error(`${id}: tui-assertions.json without tui.json`);
    if (!headless) throw new Error(`${id}: no tui.json or headless.sh`);
    return { id, dir, headless };
  }
  const scenario: Scenario = readJson(tuiPath);
  if (!Array.isArray(scenario?.steps) || !Array.isArray(scenario.command?.argv) ||
      !scenario.command.argv.length || !scenario.command.argv.every(arg => typeof arg === "string")) {
    throw new Error(`${id}: tui.json needs steps and nonempty command.argv`);
  }
  const mapping = readJson(mapPath);
  if (!mapping || typeof mapping !== "object" || Array.isArray(mapping)) {
    throw new Error(`${id}: tui-assertions.json must be an object mapping step numbers to statement IDs`);
  }
  const assertions = new Map<number, string>();
  const uncounted = new Set<number>();
  for (const [index, statement] of Object.entries(mapping)) {
    const step = scenario.steps[Number(index) - 1];
    if (!/^[1-9][0-9]*$/.test(index) ||
        (!assertionSteps.has(step?.kind) && !optionalAssertions.has(step?.kind))) {
      throw new Error(`${id}: step ${index} is not a TUI assertion`);
    }
    if (statement === null) {
      uncounted.add(Number(index));
      continue;
    }
    if (typeof statement !== "string" || !new RegExp(`^${statementFlow}-[0-9]{2}$`).test(statement)) {
      throw new Error(`${id}: step ${index} needs a ${statementFlow}-NN statement ID`);
    }
    assertions.set(Number(index), statement);
  }
  scenario.steps.forEach((step, index) => {
    if (assertionSteps.has(step?.kind) && !assertions.has(index + 1) && !uncounted.has(index + 1)) {
      throw new Error(`${id}: missing statement ID for TUI step ${index + 1} (${step.kind})`);
    }
  });
  if (!assertions.size) throw new Error(`${id}: tui.json has no named assertions`);
  return { id, dir, headless, tui: { scenario, assertions } };
}

function trackedExampleFiles(): string[] {
  const result = Bun.spawnSync(["git", "ls-files", "-z", "--", example], { cwd: repo });
  if (!result.success) throw new Error(`git ls-files: ${result.stderr.toString()}`);
  return result.stdout.toString().split("\0").filter(Boolean);
}

function stageExample(config: string, files: string[]) {
  for (const path of files) {
    const source = join(repo, path);
    if (!lstatSync(source).isFile()) throw new Error(`example agent file is not a regular file: ${path}`);
    const dest = join(config, path.slice(example.length + 1));
    mkdirSync(dirname(dest), { recursive: true });
    copyFileSync(source, dest);
  }
}

// Frontends overlap, so each one's output goes to a file, printed when it ends.
async function runLogged(args: string[], env: FlowEnv, output: number) {
  const child = Bun.spawn(args, { cwd: env.NEFOR_FLOW_WORKSPACE, env, stdout: output, stderr: output });
  await child.exited;
  return child;
}

async function runTui(flow: Flow, root: string, env: FlowEnv, driver: string, output: number, say: Say) {
  const { scenario, assertions } = flow.tui!;
  const script = join(root, "tui.json");
  const artifacts = join(root, "artifacts");
  const launcher = "tests/tui/run-nefor-under-test.sh";
  writeFileSync(script, JSON.stringify({
    ...scenario,
    command: {
      ...scenario.command,
      cwd: env.NEFOR_FLOW_WORKSPACE,
      argv: scenario.command.argv.map(arg => arg === launcher ? join(repo, launcher) : arg),
    },
  }));
  const args = [driver, "run-script", script, "--repo-root", env.NEFOR_FLOW_WORKSPACE,
    "--artifacts-dir", artifacts];
  for (const [name, value] of Object.entries(env)) args.push("--env", `${name}=${value}`);
  const result = await runLogged(args, env, output);
  // actions.jsonl begins with the spawn record; the following records are the
  // script steps in order, up to and including the first failure.
  const runs = existsSync(artifacts) ? readdirSync(artifacts) : [];
  const actions = runs.length === 1 && join(artifacts, runs[0], "actions.jsonl");
  const records = actions && existsSync(actions)
    ? readFileSync(actions, "utf8").trim().split("\n").map(line => JSON.parse(line)) : [];
  let passed = 0;
  for (const [index, id] of assertions) {
    const action = records[index];
    if (!action) continue;
    say(`  ${action.status} ${id} (TUI step ${index})`);
    if (action.status === "pass") passed++;
  }
  if (result.exitCode !== 0 || passed !== assertions.size) {
    throw new Error(`tui-driver exit ${result.exitCode}; ${passed}/${assertions.size} assertions passed`);
  }
}

async function runHeadless(flow: Flow, env: FlowEnv, output: number) {
  const result = await runLogged(["bash", join(flow.dir, "headless.sh")], env, output);
  const log = env.NEFOR_FLOW_ASSERTION_LOG;
  if (!existsSync(log)) throw new Error(`headless.sh exit ${result.exitCode}; no flow_assert calls recorded`);
  const records = readFileSync(log, "utf8").trim().split("\n");
  if (result.exitCode !== 0 || records.some(record => !record.startsWith("pass "))) {
    throw new Error(`headless.sh exit ${result.exitCode}; assertions did not pass (see ${log})`);
  }
}

function executable(path: string, hint: string): string {
  try {
    const actual = realpathSync(path);
    if (!lstatSync(actual).isFile()) throw new Error("not a regular file");
    accessSync(actual, constants.X_OK);
    return actual;
  } catch {
    throw new Error(`${path}: executable not available; ${hint}`);
  }
}

const frontends = ["tui", "headless"] as const;
const plainTurn = "F-plain-turn";
// Each number is the count of engine openings in one journal, including
// resumes appended to it. Journals can be listed in any filename order.
const oneOpening = [1];
const warmFrontends = new Map<string, readonly number[]>([
  [`${plainTurn}/tui`, oneOpening],
  [`${plainTurn}/headless`, oneOpening],
  ["F-compaction/tui", oneOpening],
  ["F-tools/tui", oneOpening],
  ["F-tools/settlement-inspector/tui", oneOpening],
  ["F-busy-and-cancel/slash-stop/tui", oneOpening],
  ["F-busy-and-cancel/sidebar-stop/tui", oneOpening],
  ["F-sessions/headless", [1, 2]],
  ["F-sessions/large-history/headless", [4]],
  ["F-startup/tui", [2]],
]);
// Each frontend has its own terminal, workspace, home, data and sessions.
const parallelFrontends = 5;
const coldWitness = "F-status-and-errors/headless";
const leadPrefix = "lead-turn-load-";

function flowEnv(flow: Flow, root: string, staged: { config: string; localDa: string }, settings: {
  target: string; bin: string; da: string; git: ReturnType<typeof localLoaderGit>;
}) {
  const { config, localDa } = staged;
  const [home, data, sessions, workspace, temp] =
    ["home", "data", "sessions", "workspace", "tmp"].map(name => join(root, name));
  for (const dir of [home, data, sessions, workspace, temp]) mkdirSync(dir, { recursive: true });
  const provider = join(flow.dir, "provider.lua");
  const mock = existsSync(provider) ? provider : join(config, "mock-provider/init.lua");
  return {
    PATH: process.env.PATH ?? "/usr/bin:/bin",
    TERM: "xterm-256color",
    HOME: home,
    TMPDIR: temp,
    XDG_CONFIG_HOME: join(home, ".config"),
    XDG_DATA_HOME: join(home, ".local/share"),
    XDG_CACHE_HOME: join(home, ".cache"),
    XDG_STATE_HOME: join(home, ".local/state"),
    ...settings.git,
    NEFOR_DEV_DIR: repo,
    NEFOR_TEST_MAG_DIR: magCheckout(repo),
    CARGO_TARGET_DIR: settings.target,
    NEFOR_CONFIG_DIR: config,
    NEFOR_DATA_DIR: data,
    NEFOR_SESSIONS_DIR: sessions,
    NEFOR_DEFAULT_PROVIDER: "mock-plugin",
    NEFOR_DEFAULT_MODEL: "mock-model",
    NEFOR_MOCK_PROVIDER_SCRIPT: mock,
    NEFOR_FLOW_ID: flow.id,
    NEFOR_FLOW_BIN: settings.bin,
    NEFOR_FLOW_DIR: flow.dir,
    NEFOR_TEST_EXAMPLE_FIXTURE: join(flows, "example-fixture.lua"),
    NEFOR_FLOW_GATE_FIRST: process.env.NEFOR_FLOW_GATE_FIRST === "1" ? "1" : "0",
    NEFOR_FLOW_WORKSPACE: workspace,
    NEFOR_FLOW_DATA: data,
    NEFOR_FLOW_DA_LINK: join(localDa, "bin/da"),
    // example-fixture.lua installs da from this local directory.
    NEFOR_FLOW_LOCAL_DA: localDa,
    NEFOR_FLOW_PROVIDER: mock,
    NEFOR_FLOW_ASSERTIONS: join(flows, "assertions.sh"),
    NEFOR_FLOW_ASSERTION_LOG: join(root, "assertions.log"),
  };
}

type FlowEnv = ReturnType<typeof flowEnv>;
type Say = (line: string) => void;

function prepareExample(root: string, files: string[], da: string) {
  const config = join(root, "config");
  const localDa = join(root, "local-da");
  mkdirSync(join(localDa, "bin"), { recursive: true });
  symlinkSync(da, join(localDa, "bin/da"));
  stageExample(config, files);
  installExampleWrapper(repo, config);
  return { config, localDa };
}

function freshCache(env: FlowEnv) {
  const data = env.NEFOR_FLOW_DATA;
  if (!lstatSync(data).isDirectory() || realpathSync(data) !== join(realpathSync(dirname(data)), "data") ||
      readdirSync(data).includes("mag")) {
    throw new Error(`${data}: expected private data with no MAG cache`);
  }
  return join(data, "mag/cache");
}

function* regularTree(root: string, allowedDaLink?: string, relative = ""): Generator<{
  path: string; relative: string; stat: Stats;
}> {
  const path = join(root, relative);
  const stat = lstatSync(path);
  if (!stat.isDirectory() && !(stat.isFile() && stat.nlink === 1) &&
      !(path === allowedDaLink && stat.isSymbolicLink())) {
    throw new Error(`${path}: expected a directory or single-link regular file`);
  }
  yield { path, relative, stat };
  if (stat.isDirectory()) {
    for (const child of readdirSync(path).sort()) yield* regularTree(root, allowedDaLink, join(relative, child));
  }
}

function sealTree(root: string, allowedDaLink?: string) {
  if (!lstatSync(root).isDirectory()) throw new Error(`${root}: expected a real directory`);
  const physical = realpathSync(root);
  const entries = [...regularTree(root, allowedDaLink)].reverse();
  for (const { path, stat } of entries) {
    if (!stat.isSymbolicLink()) chmodSync(path, (stat.mode & 0o777) & ~0o222);
  }
  const inventory = () => {
    if (realpathSync(root) !== physical) throw new Error(`${root}: directory was redirected`);
    return [...regularTree(root, allowedDaLink)].map(({ path, relative, stat }) => [
      relative, stat.mode, stat.dev, stat.ino, stat.mtimeMs, stat.ctimeMs,
      stat.isFile() ? createHash("sha256").update(readFileSync(path)).digest("hex") :
        stat.isSymbolicLink() ? readlinkSync(path) : null,
    ]);
  };
  const before = inventory();
  const check = () => {
    if (JSON.stringify(inventory()) !== JSON.stringify(before)) throw new Error(`${root}: read-only tree changed`);
  };
  return {
    check,
    restoreDirectories() {
      check();
      // Do not chmod arbitrary descendants during cleanup: only these verified directories.
      for (const { path, stat } of entries) if (stat.isDirectory()) chmodSync(path, stat.mode & 0o777);
    },
  };
}

function cloneSeed(source: string, dest: string) {
  mkdirSync(dirname(dest));
  let files = 0;
  for (const { path, relative, stat } of regularTree(source)) {
    const out = join(dest, relative);
    if (stat.isDirectory()) mkdirSync(out);
    else {
      copyFileSync(path, out, constants.COPYFILE_EXCL);
      files++;
    }
  }
  if (!files) throw new Error(`${source}: the MISS did not publish a cache`);
  return sealTree(dest);
}

// Use only the original journal rows. A replay envelope can carry a saved
// request/reply as data; it cannot witness a Build in the replacement engine.
function observeLeadBuilds(env: FlowEnv, openings: readonly number[], say: Say, seedHash?: string) {
  const expected = seedHash === undefined ? "miss" : "hit";
  const cache = join(env.NEFOR_FLOW_DATA, "mag/cache");
  const roots = JSON.stringify([join(env.NEFOR_TEST_MAG_DIR, "lib"), join(repo, "mag/lib"), join(env.NEFOR_CONFIG_DIR, "mag/lib")]);
  const producers = new Set<string>();
  const builds = new Set<string>();
  const observed: number[] = [];
  const evidence: { producer: string; buildId: string; hash: string }[] = [];
  for (const file of readdirSync(env.NEFOR_SESSIONS_DIR).filter(name => name.endsWith(".jsonl")).sort()) {
    let completed = 0;
    let active: { producer: string; buildId?: string; hash?: string } | undefined;
    function fail(why: string): never {
      throw new Error(`${file} opening ${completed + 1} (${active?.producer ?? "no producer"}): ${why}`);
    }
    for (const line of readFileSync(join(env.NEFOR_SESSIONS_DIR, file), "utf8").split("\n")) {
      if (!line.includes(leadPrefix) && !line.includes("sessions.session_") &&
          !line.includes("mag.build") && !line.includes("mag.load")) continue;
      const row = JSON.parse(line);
      if (row.origin !== "step" || typeof row.payload !== "string") continue;
      const { from, body } = JSON.parse(row.payload);
      if (row.target == null && from === "sessions" && body?.kind === "sessions.session_start") {
        if (active || `${body.session_id}.jsonl` !== file || typeof body.producer_id !== "string" ||
            !body.producer_id || producers.has(body.producer_id) ||
            (body.from_resume === true) !== (completed > 0)) fail("unexpected fresh/resume journal opening");
        producers.add(body.producer_id);
        active = { producer: body.producer_id };
      } else if (row.target == null && from === "sessions" && body?.kind === "sessions.session_end") {
        if (!active || `${body.session_id}.jsonl` !== file || body.producer_id !== active.producer) {
          fail("unmatched session end");
        }
        if (!active.buildId || !active.hash) fail(`no correlated lead ${expected.toUpperCase()} before shutdown`);
        evidence.push({ producer: active.producer, buildId: active.buildId, hash: active.hash });
        active = undefined;
        completed++;
      } else if (row.target === "mag" && (body?.kind === "mag.build" || body?.kind === "mag.load")) {
        if (!active || active.buildId || from !== "engine" || body.kind !== "mag.build" ||
            typeof body.id !== "string" || !body.id.startsWith(leadPrefix) || builds.has(body.id) ||
            body.cache_dir !== cache || body.no_cache !== false || body.project_root !== env.NEFOR_CONFIG_DIR ||
            body.entry !== "agentic-loop/lead.mag" || JSON.stringify(body.module_roots) !== roots) {
          fail(`expected only one stock lead Build per opening for ${env.NEFOR_CONFIG_DIR} and ${cache}`);
        }
        builds.add(body.id);
        active.buildId = body.id;
      } else if (row.target == null && from === "mag" &&
                 typeof body?.in_reply_to === "string" && body.in_reply_to.startsWith(leadPrefix)) {
        if (!active?.buildId || active.hash || body.in_reply_to !== active.buildId || body.kind !== "mag.loaded" ||
            body.build?.status !== expected || typeof body.hash !== "string" || !/^sha256:[0-9a-f]{64}$/.test(body.hash) ||
            (seedHash !== undefined && (body.hash !== seedHash || body.build.publication_duration_ns !== 0))) {
          fail(`expected correlated lead ${expected.toUpperCase()} for ${active?.buildId ?? "no request"}` +
            `${seedHash ? ` at ${seedHash}` : ""}; observed ${body.kind} ${body.in_reply_to} ` +
            `${body.build?.status ?? "no build status"} ${body.hash ?? ""}`);
        }
        active.hash = body.hash;
      }
    }
    if (active) fail("session did not close");
    observed.push(completed);
  }
  if (JSON.stringify(observed.sort((a, b) => a - b)) !== JSON.stringify(openings)) {
    throw new Error(`${cache}: expected journal opening counts [${openings}], got [${observed}]`);
  }
  for (const { producer, buildId, hash } of evidence) {
    say(`  lead cache ${expected.toUpperCase()} ${hash} (${producer}, ${buildId})`);
  }
  return evidence[0].hash;
}

function prewarm(env: FlowEnv) {
  const cache = freshCache(env);
  const result = Bun.spawnSync([env.NEFOR_FLOW_BIN, "exec", "--one-shot", "Remember this phrase: Indigo-42"], {
    env, cwd: env.NEFOR_FLOW_WORKSPACE, stdout: "inherit", stderr: "inherit", timeout: 60_000,
  });
  if (!result.success) throw new Error(`setup turn failed (exit ${result.exitCode}, signal ${result.signalCode})`);
  const hash = observeLeadBuilds(env, oneOpening, console.log);
  const sealed = sealTree(cache);
  return { cache, hash, sealed };
}

// Any Cargo run on the same target directory, such as a `--features full-tests`
// test build in another lane, re-links the debug binaries. The lead
// cache key includes mag-plugin's bytes, so a seeded cache would miss after
// such a re-link. Every scenario runs from one snapshot taken at the start.
// Cargo replaces a re-linked file, so a hard link keeps the old bytes. macOS
// checks every new executable file on its first run; a link is not a new file.
function snapshotBinaries(built: string, suite: string) {
  const source = join(built, "debug");
  const target = join(suite, "target");
  mkdirSync(join(target, "debug"), { recursive: true });
  for (const entry of readdirSync(source, { withFileTypes: true })) {
    const path = join(source, entry.name);
    if (!entry.isFile()) continue;
    try {
      accessSync(path, constants.X_OK);
    } catch {
      continue;
    }
    const snapshot = join(target, "debug", entry.name);
    try {
      linkSync(path, snapshot);
    } catch (error) {
      if (error.code !== "EXDEV") throw error; // CARGO_TARGET_DIR is on another disk.
      copyFileSync(path, snapshot);
    }
  }
  return target;
}

async function main() {
  const available = readdirSync(flows, { withFileTypes: true })
    .filter(entry => entry.isDirectory() && flowName.test(entry.name)).map(entry => entry.name).sort();
  // A flow may have a separate scenario with its own disposable example agent copy.
  const variants = new Map(available.map(id => [id, readdirSync(join(flows, id), { withFileTypes: true })
    .filter(entry => entry.isDirectory() && /^[a-z0-9]+(?:-[a-z0-9]+)*$/.test(entry.name)
      && ["tui.json", "headless.sh"].some(file => existsSync(join(flows, id, entry.name, file))))
    .map(entry => `${id}/${entry.name}`).sort()]));
  const requested = Bun.argv.slice(2);
  const ids = [...new Set((requested.length ? requested : available)
    .flatMap(id => [id, ...(variants.get(id) ?? [])]))];
  const scenarios = new Set([...available, ...Array.from(variants.values()).flat()]);
  if (!ids.length) throw new Error("no executable scenarios found in tests/flows");
  for (const id of ids) {
    if (!scenarios.has(id)) throw new Error(`unknown flow: ${id}`);
  }
  const selected = ids.map(loadFlow);
  const driver = selected.some(flow => flow.tui) ? Bun.which("tui-driver") : undefined;
  if (driver === null) throw new Error("tui-driver is required for the selected TUI scenarios");

  const built = resolve(repo, process.env.CARGO_TARGET_DIR || "target");
  executable(join(built, "debug/nefor"), "run cargo build --workspace --locked first");
  const classifier = process.env.NEFOR_TEST_DA_BINARY;
  if (!classifier) throw new Error("set NEFOR_TEST_DA_BINARY to a prepared local da executable");
  const da = executable(resolve(repo, classifier), "set NEFOR_TEST_DA_BINARY to a prepared local da executable");
  const files = trackedExampleFiles();
  mkdirSync(join(repo, "tmp"), { recursive: true });
  const suite = mkdtempSync(join(repo, "tmp/check-flows."));
  const target = snapshotBinaries(built, suite);
  const bin = executable(join(target, "debug/nefor"), "the binary snapshot has no nefor");
  const settings = { git: localLoaderGit(repo), target, bin, da };
  const plan = selected.flatMap(flow => frontends.filter(frontend => flow[frontend]).map(frontend => ({
    flow, frontend, key: `${flow.id}/${frontend}`,
  })));
  const restorable: { restoreDirectories(): void }[] = [];
  let stock;
  if (plan.some(item => warmFrontends.has(item.key))) {
    try {
      console.log(`${plainTurn} (lead cache setup)`);
      const source = join(suite, "stock");
      const staged = prepareExample(source, files, da);
      const config = sealTree(source, join(staged.localDa, "bin/da"));
      const seed = prewarm(flowEnv(loadFlow(plainTurn), join(suite, "seed"), staged, settings));
      config.check();
      stock = { staged, config, seed };
      restorable.push(config, seed.sealed);
    } catch (error) {
      throw new Error(`lead cache setup: ${error.message}; artifacts retained in ${suite}`);
    }
  }

  let failed = 0;
  async function runFrontend({ flow, frontend, key }: typeof plan[number]) {
    const root = join(suite, flow.id, frontend);
    mkdirSync(root, { recursive: true });
    const log = join(root, "output.log");
    const output = openSync(log, "a");
    const lines: string[] = [];
    const say = (line: string) => lines.push(line);
    try {
      const openings = warmFrontends.get(key);
      const warm = openings ? stock! : undefined;
      const staged = warm?.staged ?? prepareExample(root, files, da);
      const env = flowEnv(flow, root, staged, settings);
      let clone;
      if (warm) {
        warm.config.check();
        warm.seed.sealed.check();
        clone = cloneSeed(warm.seed.cache, freshCache(env));
        restorable.push(clone);
      } else if (key === coldWitness) {
        freshCache(env);
      }
      if (frontend === "tui") await runTui(flow, root, env, driver!, output, say);
      else await runHeadless(flow, env, output);
      if (warm && openings) {
        clone!.check();
        observeLeadBuilds(env, openings, say, warm.seed.hash);
      } else if (key === coldWitness) {
        observeLeadBuilds(env, oneOpening, say);
      }
    } catch (error) {
      failed++;
      say(`${flow.id} (${frontend}): ${error.message}`);
    } finally {
      closeSync(output);
    }
    console.log(`${flow.id} (${frontend})\n${readFileSync(log, "utf8")}${lines.join("\n")}`);
  }
  const queue = plan.values();
  await Promise.all(Array.from({ length: parallelFrontends }, async () => {
    for (const item of queue) await runFrontend(item);
  }));
  if (failed) throw new Error(`${failed} frontend run(s) failed; artifacts retained in ${suite}`);
  try {
    for (const tree of restorable) tree.restoreDirectories();
    rmSync(suite, { recursive: true });
  } catch (error) {
    throw new Error(`suite cleanup: ${error.message}; artifacts retained in ${suite}`);
  }
}

try {
  await main();
} catch (error) {
  console.error(`check-flows: ${error.message}`);
  process.exitCode = 1;
}
