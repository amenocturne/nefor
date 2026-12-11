import { copyFileSync, renameSync } from "node:fs";
import { dirname, join } from "node:path";

let checkout: string | undefined;
export function magCheckout(repo: string): string {
  if (checkout) return checkout;
  const host = Bun.spawnSync(["rustc", "--print", "host-tuple"], { cwd: repo });
  if (!host.success) throw new Error(`rustc --print host-tuple failed: ${host.stderr.toString()}`);
  const platform = host.stdout.toString().trim();
  const result = Bun.spawnSync([
    "cargo", "metadata", "--format-version=1", "--locked", "--offline", "--filter-platform", platform,
  ], { cwd: repo });
  if (!result.success) {
    throw new Error(`cargo metadata --offline failed; run cargo fetch --locked --target ${platform} and retry:\n${result.stderr.toString()}`);
  }
  const { packages } = JSON.parse(result.stdout.toString());
  const mag = packages.find((p: { name: string; source?: string }) => p.name === "mag" && p.source?.startsWith("git+"));
  if (!mag) throw new Error("missing locked MAG git dependency");
  checkout = dirname(mag.manifest_path);
  return checkout;
}

export function installExampleWrapper(repo: string, config: string) {
  const init = join(config, "init.lua");
  renameSync(init, join(config, "stock-init.lua"));
  copyFileSync(join(repo, "tests/fixtures/example-wrapper.lua"), init);
}

// Leave the production coordinate and pin untouched; Git uses the local object
// database as a clone source. --no-local in the loader still uses upload-pack.
export function localLoaderGit(repo: string) {
  return {
    GIT_CONFIG_NOSYSTEM: "1",
    GIT_CONFIG_GLOBAL: "/dev/null",
    GIT_CONFIG_COUNT: "1",
    GIT_CONFIG_KEY_0: `url.${repo}.insteadOf`,
    GIT_CONFIG_VALUE_0: "https://github.com/amenocturne/nefor.git",
    GIT_ALLOW_PROTOCOL: "file",
  };
}

// The staged example wrapper installs da from a local
// directory instead of its pinned release.
export function localClassifierFixture(classifier: string) {
  return `return function(phase, value)
  if phase == "package-checkouts" then value.da = ${JSON.stringify(classifier)} end
  return value
end
`;
}

if (import.meta.main) console.log(magCheckout(Bun.argv[2]));
