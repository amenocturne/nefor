import {
  accessSync, constants, copyFileSync, existsSync, lstatSync, mkdirSync, mkdtempSync,
  readFileSync, readdirSync, realpathSync, rmSync, symlinkSync, writeFileSync,
} from "node:fs";
import { dirname, join, resolve } from "node:path";

const flows = import.meta.dir;
const repo = resolve(flows, "../..");
const starter = "examples/nefor-agent";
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

function trackedStarterFiles(): string[] {
  const result = Bun.spawnSync(["git", "ls-files", "-z", "--", starter], { cwd: repo });
  if (!result.success) throw new Error(`git ls-files: ${result.stderr.toString()}`);
  return result.stdout.toString().split("\0").filter(Boolean);
}

function stageStarter(config: string, files: string[], localDa: string) {
  for (const path of files) {
    const source = join(repo, path);
    if (!lstatSync(source).isFile()) throw new Error(`starter file is not a regular file: ${path}`);
    const dest = join(config, path.slice(starter.length + 1));
    mkdirSync(dirname(dest), { recursive: true });
    copyFileSync(source, dest);
  }
  // Same local classifier package override as tools/stage-tui-local-package.ts,
  // but only in the tracked starter copy. No release archive can be selected.
  const path = join(config, "config/packages.lua");
  const source = readFileSync(path, "utf8");
  const marker = 'local da_package = require("libs.tool-validator.da")';
  if (source.split(marker).length !== 2) throw new Error("local da package fixture seam missing");
  writeFileSync(path, source.replace(marker, `${marker}
local release_package = da_package.release_package
local da_package = {
  release_package = function(opts)
    local package = release_package(opts)
    package.archive = nil
    package.dir = ${JSON.stringify(localDa)}
    return package
  end,
}
`));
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

function main() {
  const available = readdirSync(flows, { withFileTypes: true })
    .filter(entry => entry.isDirectory() && flowName.test(entry.name)).map(entry => entry.name).sort();
  // A flow may have a separate scenario with its own disposable starter copy.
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
  const dependencies = resolve(repo, process.env.NEFOR_LUA_DEPENDENCIES_ROOT || join(target, "lua-dependencies"));
  if (!existsSync(join(dependencies, "lib/lua/5.4")) || !existsSync(join(dependencies, "share/lua/5.4"))) {
    throw new Error(`${dependencies}: prepared native Lua tree required; see tests/flows/README.md`);
  }
  const classifier = process.env.NEFOR_TEST_DA_BINARY;
  if (!classifier) throw new Error("set NEFOR_TEST_DA_BINARY to a prepared local da executable");
  const da = executable(resolve(repo, classifier), "set NEFOR_TEST_DA_BINARY to a prepared local da executable");
  const files = trackedStarterFiles();
  mkdirSync(join(repo, "tmp"), { recursive: true });
  const suite = mkdtempSync(join(repo, "tmp/check-flows."));
  let failed = 0;
  for (const flow of selected) {
    for (const frontend of ["tui", "headless"] as const) {
      if (!flow[frontend]) continue;
      console.log(`${flow.id} (${frontend})`);
      try {
        const root = join(suite, flow.id, frontend);
        const [home, config, data, sessions, workspace, localDa, temp] =
          ["home", "config", "data", "sessions", "workspace", "local-da", "tmp"].map(name => join(root, name));
        for (const dir of [home, data, sessions, workspace, join(localDa, "bin"), temp]) {
          mkdirSync(dir, { recursive: true });
        }
        const daLink = join(localDa, "bin/da");
        symlinkSync(da, daLink);
        stageStarter(config, files, localDa);
        const provider = join(flow.dir, "provider.lua");
        const mock = existsSync(provider) ? provider : join(config, "mock-provider/init.lua");
        const env = {
          PATH: process.env.PATH ?? "/usr/bin:/bin",
          TERM: "xterm-256color",
          HOME: home,
          TMPDIR: temp,
          XDG_CONFIG_HOME: join(home, ".config"),
          XDG_DATA_HOME: join(home, ".local/share"),
          XDG_CACHE_HOME: join(home, ".cache"),
          XDG_STATE_HOME: join(home, ".local/state"),
          GIT_CONFIG_NOSYSTEM: "1",
          NEFOR_DEV_DIR: repo,
          CARGO_TARGET_DIR: target,
          NEFOR_CONFIG_DIR: config,
          NEFOR_DATA_DIR: data,
          NEFOR_SESSIONS_DIR: sessions,
          NEFOR_EXECUTABLE_ROOT: join(target, "debug"),
          NEFOR_LUA_DEPENDENCIES_ROOT: dependencies,
          NEFOR_DEFAULT_PROVIDER: "mock-plugin",
          NEFOR_DEFAULT_MODEL: "mock-model",
          NEFOR_MOCK_PROVIDER_SCRIPT: mock,
          NEFOR_FLOW_ID: flow.id,
          NEFOR_FLOW_BIN: bin,
          NEFOR_FLOW_DIR: flow.dir,
          NEFOR_FLOW_WORKSPACE: workspace,
          NEFOR_FLOW_DATA: data,
          NEFOR_FLOW_DA_LINK: daLink,
          NEFOR_FLOW_PROVIDER: mock,
          NEFOR_FLOW_ASSERTIONS: join(flows, "assertions.sh"),
          NEFOR_FLOW_ASSERTION_LOG: join(root, "assertions.log"),
        };
        if (frontend === "tui") runTui(flow, root, env, driver!);
        else runHeadless(flow, env);
      } catch (error) {
        failed++;
        console.error(`${flow.id} (${frontend}): ${error.message}`);
      }
    }
  }
  if (failed) throw new Error(`${failed} frontend run(s) failed; artifacts retained in ${suite}`);
  rmSync(suite, { recursive: true });
}

try {
  main();
} catch (error) {
  console.error(`check-flows: ${error.message}`);
  process.exitCode = 1;
}
