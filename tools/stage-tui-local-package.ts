import { localClassifierFixture } from "./example-package-fixtures";
// Explicit test-only local package override: production source/pins stay intact.
import { cpSync, mkdirSync, readFileSync, realpathSync, symlinkSync, writeFileSync } from "node:fs";
import { join } from "node:path";

const [repo, suite, binary] = Bun.argv.slice(2);
if (!repo || !suite || !binary) throw new Error("repo, suite and local da executable required");
const config = join(suite, "config");
const packageRoot = join(suite, "local-da");
mkdirSync(join(packageRoot, "bin"), { recursive: true });
symlinkSync(realpathSync(binary), join(packageRoot, "bin", "da"));
cpSync(join(repo, "examples/nefor-agent"), config, { recursive: true });
writeFileSync(join(suite, "local-da-fixture.lua"), localClassifierFixture(packageRoot));
for (const name of ["example-initial-prompt", "example-mock-smoke", "example-mock-multi-turn", "example-permission-commands", "example-sidebar-overflow", "example-interrupt-recovery"]) {
  const scenario = JSON.parse(readFileSync(join(repo, "tests/tui", `${name}.json`), "utf8"));
  scenario.command.argv = scenario.command.argv.map((arg: string) => arg.replaceAll("NEFOR_CONFIG_DIR=$PWD/examples/nefor-agent", `NEFOR_CONFIG_DIR=${JSON.stringify(config)}`));
  writeFileSync(join(suite, `${name}.json`), JSON.stringify(scenario));
}
