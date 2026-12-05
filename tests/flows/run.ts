import { localLoaderGit, useLocalClassifier } from "../../tools/example-package-fixtures";
import { createHash } from "node:crypto";
import {
  accessSync, chmodSync, constants, copyFileSync, existsSync, lstatSync, mkdirSync, mkdtempSync,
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

function stageExample(config: string, files: string[], localDa: string) {
  for (const path of files) {
    const source = join(repo, path);
    if (!lstatSync(source).isFile()) throw new Error(`example agent file is not a regular file: ${path}`);
    const dest = join(config, path.slice(example.length + 1));
    mkdirSync(dirname(dest), { recursive: true });
    copyFileSync(source, dest);
  }
  useLocalClassifier(config, localDa);
}

function runTui(flow: Flow, root: string, env: Record<string, string>, driver: string) {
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
  const result = Bun.spawnSync(args, { cwd: env.NEFOR_FLOW_WORKSPACE, env, stdout: "inherit", stderr: "inherit" });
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
    console.log(`  ${action.status} ${id} (TUI step ${index})`);
    if (action.status === "pass") passed++;
  }
  if (!result.success || passed !== assertions.size) {
    throw new Error(`tui-driver exit ${result.exitCode}; ${passed}/${assertions.size} assertions passed`);
  }
}

function runHeadless(flow: Flow, env: Record<string, string>) {
  const result = Bun.spawnSync(["bash", join(flow.dir, "headless.sh")], {
    cwd: env.NEFOR_FLOW_WORKSPACE, env, stdout: "inherit", stderr: "inherit",
  });
  const log = env.NEFOR_FLOW_ASSERTION_LOG;
  if (!existsSync(log)) throw new Error(`headless.sh exit ${result.exitCode}; no flow_assert calls recorded`);
  const records = readFileSync(log, "utf8").trim().split("\n");
  if (!result.success || records.some(record => !record.startsWith("pass "))) {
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
const warmFrontends = new Set([`${plainTurn}/tui`, `${plainTurn}/headless`]);
const coldWitness = "F-status-and-errors/headless";
const leadPrefix = "lead-turn-load-";

function flowEnv(flow: Flow, root: string, staged: { config: string; localDa: string }, settings: {
  target: string; bin: string; git: ReturnType<typeof localLoaderGit>;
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
    NEFOR_FLOW_PROVIDER: mock,
    NEFOR_FLOW_ASSERTIONS: join(flows, "assertions.sh"),
    NEFOR_FLOW_ASSERTION_LOG: join(root, "assertions.log"),
  };
}

type FlowEnv = ReturnType<typeof flowEnv>;

function prepareExample(root: string, files: string[], da: string) {
  const config = join(root, "config");
  const localDa = join(root, "local-da");
  mkdirSync(join(localDa, "bin"), { recursive: true });
  symlinkSync(da, join(localDa, "bin/da"));
  stageExample(config, files, localDa);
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

// Observe the actual request and reply after shutdown; never inject cache evidence into the bus.
function observeLeadBuild(env: FlowEnv, expected: "miss" | "hit", seed?: { hash: string; roots: string[] }) {
  const cache = join(env.NEFOR_FLOW_DATA, "mag/cache");
  const requests = [], replies = [];
  for (const file of readdirSync(env.NEFOR_SESSIONS_DIR).filter(name => name.endsWith(".jsonl"))) {
    for (const line of readFileSync(join(env.NEFOR_SESSIONS_DIR, file), "utf8").split("\n")) {
      if (!line.includes(leadPrefix)) continue;
      const row = JSON.parse(line);
      if (typeof row.payload !== "string") continue;
      const { from, body } = JSON.parse(row.payload);
      if (row.target === "mag" && from === "engine" && body?.kind === "mag.build" &&
          body.id?.startsWith(leadPrefix)) requests.push(body);
      if (from === "mag" && body?.kind === "mag.loaded" && body.in_reply_to?.startsWith(leadPrefix)) replies.push(body);
    }
  }
  const [request] = requests;
  if (requests.length !== 1 || request.cache_dir !== cache || request.no_cache !== false ||
      request.project_root !== env.NEFOR_CONFIG_DIR || request.entry !== "agentic-loop/lead.mag" ||
      !Array.isArray(request.module_roots) || !request.module_roots.every(root => typeof root === "string") ||
      (seed && JSON.stringify(request.module_roots) !== JSON.stringify(seed.roots))) {
    throw new Error(`${cache}: expected one stock lead Build for this config and private cache`);
  }
  const [reply] = replies;
  if (replies.length !== 1 || reply.in_reply_to !== request.id || reply.build?.status !== expected ||
      typeof reply.hash !== "string" || !/^sha256:[0-9a-f]{64}$/.test(reply.hash) ||
      (seed && (reply.hash !== seed.hash || reply.build.publication_duration_ns !== 0))) {
    throw new Error(`${cache}: expected correlated lead ${expected.toUpperCase()}${seed ? ` for ${seed.hash}` : ""}; ` +
      `observed ${reply?.build?.status ?? "no reply"} ${reply?.hash ?? ""}`);
  }
  console.log(`  lead cache ${expected.toUpperCase()} ${reply.hash}`);
  return { hash: reply.hash as string, roots: request.module_roots as string[] };
}

function prewarm(env: FlowEnv) {
  const cache = freshCache(env);
  const result = Bun.spawnSync([env.NEFOR_FLOW_BIN, "run", "--frontend", "cli",
    "--prompt", "Remember this phrase: Indigo-42"], {
    env, cwd: env.NEFOR_FLOW_WORKSPACE, stdout: "inherit", stderr: "inherit", timeout: 60_000,
  });
  if (!result.success) throw new Error(`setup turn failed (exit ${result.exitCode}, signal ${result.signalCode})`);
  const build = observeLeadBuild(env, "miss");
  const sealed = sealTree(cache);
  return { cache, build, sealed };
}

function main() {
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

  const target = resolve(repo, process.env.CARGO_TARGET_DIR || "target");
  const bin = executable(join(target, "debug/nefor"), "run cargo build --workspace --locked first");
  const classifier = process.env.NEFOR_TEST_DA_BINARY;
  if (!classifier) throw new Error("set NEFOR_TEST_DA_BINARY to a prepared local da executable");
  const da = executable(resolve(repo, classifier), "set NEFOR_TEST_DA_BINARY to a prepared local da executable");
  const files = trackedExampleFiles();
  mkdirSync(join(repo, "tmp"), { recursive: true });
  const suite = mkdtempSync(join(repo, "tmp/check-flows."));
  const settings = { git: localLoaderGit(repo), target, bin };
  const plan = selected.flatMap(flow => frontends.filter(frontend => flow[frontend]).map(frontend => ({
    flow, frontend, key: `${flow.id}/${frontend}`,
  })));
  const restorable: { restoreDirectories(): void }[] = [];
  let stock;
  const firstWarm = plan.find(item => warmFrontends.has(item.key));
  if (firstWarm) {
    try {
      console.log(`${plainTurn} (lead cache setup)`);
      const source = join(suite, "stock");
      const staged = prepareExample(source, files, da);
      const config = sealTree(source, join(staged.localDa, "bin/da"));
      const seed = prewarm(flowEnv(firstWarm.flow, join(suite, "seed"), staged, settings));
      config.check();
      stock = { staged, config, seed };
      restorable.push(config, seed.sealed);
    } catch (error) {
      throw new Error(`lead cache setup: ${error.message}; artifacts retained in ${suite}`);
    }
  }

  let failed = 0;
  for (const { flow, frontend, key } of plan) {
    console.log(`${flow.id} (${frontend})`);
    try {
      const root = join(suite, flow.id, frontend);
      const warm = warmFrontends.has(key) ? stock! : undefined;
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
      if (frontend === "tui") runTui(flow, root, env, driver!);
      else runHeadless(flow, env);
      if (warm) {
        clone!.check();
        observeLeadBuild(env, "hit", warm.seed.build);
      } else if (key === coldWitness) {
        observeLeadBuild(env, "miss");
      }
    } catch (error) {
      failed++;
      console.error(`${flow.id} (${frontend}): ${error.message}`);
    }
  }
  if (failed) throw new Error(`${failed} frontend run(s) failed; artifacts retained in ${suite}`);
  try {
    for (const tree of restorable) tree.restoreDirectories();
    rmSync(suite, { recursive: true });
  } catch (error) {
    throw new Error(`suite cleanup: ${error.message}; artifacts retained in ${suite}`);
  }
}

try {
  main();
} catch (error) {
  console.error(`check-flows: ${error.message}`);
  process.exitCode = 1;
}
