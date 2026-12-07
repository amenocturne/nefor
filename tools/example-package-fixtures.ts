import { readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";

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

export function useLocalClassifier(config: string, classifier: string) {
  const path = join(config, "init.lua");
  const source = readFileSync(path, "utf8");
  const marker = "nefor = env_path(\"NEFOR_DEV_DIR\"),";
  if (source.split(marker).length !== 2) throw new Error("local da package fixture seam missing");
  writeFileSync(path, source.replace(marker, `${marker} da = ${JSON.stringify(classifier)},`));
}
