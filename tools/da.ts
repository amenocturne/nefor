// Finds `da`, the classifier of commands, for tests that run the released one, and prints its path. It is
// $NEFOR_TEST_REAL_DA, or the release that the example's config/packages.lua names, downloaded once.
import { existsSync, mkdirSync, mkdtempSync, renameSync, rmSync, writeFileSync } from "node:fs";
import { arch, homedir, platform } from "node:os";
import { dirname } from "node:path";

async function release() {
  const packages = await Bun.file(`${import.meta.dir}/../examples/nefor-agent/config/packages.lua`).text();
  const version = packages.match(/local da_version = "([^"]+)"/)?.[1];
  const system = platform() === "darwin" ? "Darwin" : "Linux";
  const machine = arch() !== "arm64" ? "x86_64" : system === "Darwin" ? "arm64" : "aarch64";
  const entry = packages.match(new RegExp(`\\["${system}/${machine}"\\] = \\{ "([^"]+)", "([0-9a-f]{64})" \\}`));
  if (!version || !entry) throw new Error(`config/packages.lua names no release of da for ${system}/${machine}`);
  const [, target, sha256] = entry;
  return { version, sha256, url: `https://github.com/amenocturne/da/releases/download/v${version}/da-${target}.tar.gz` };
}

export async function da(): Promise<string> {
  const { NEFOR_TEST_REAL_DA } = process.env;
  if (NEFOR_TEST_REAL_DA) return NEFOR_TEST_REAL_DA;

  const { version, sha256, url } = await release();
  const folder = `${homedir()}/.cache/nefor-test/da-${version}`;
  if (existsSync(folder)) return `${folder}/bin/da`;

  const response = await fetch(url);
  if (!response.ok) throw new Error(`${url}: HTTP ${response.status}`);
  const archive = await response.bytes();
  const actual = new Bun.CryptoHasher("sha256").update(archive).digest("hex");
  if (actual !== sha256) throw new Error(`${url} has the checksum ${actual}, and not ${sha256}`);

  // Unpacked beside its place and moved there, so a folder that exists is complete.
  mkdirSync(dirname(folder), { recursive: true });
  const part = mkdtempSync(`${folder}.`);
  try {
    writeFileSync(`${part}/da.tar.gz`, archive);
    const unpacked = Bun.spawnSync(["tar", "-xzf", `${part}/da.tar.gz`, "--strip-components=1", "-C", part]);
    if (!unpacked.success) throw new Error(`cannot unpack ${url}: ${unpacked.stderr}`);
    renameSync(part, folder);
  } finally {
    rmSync(part, { recursive: true, force: true });
  }
  return `${folder}/bin/da`;
}

if (import.meta.main) console.log(await da());
