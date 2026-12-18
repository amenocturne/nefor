import { chmodSync, existsSync, mkdirSync, mkdtempSync, renameSync, rmSync, writeFileSync } from "node:fs";
import { arch, homedir, platform } from "node:os";
import { join } from "node:path";

// The example config pins the released `da` classifier in packages.lua; the
// full lane runs the same release, so read the pin from there instead of
// repeating it.
const packages = await Bun.file(join(import.meta.dir, "../examples/nefor-agent/config/packages.lua")).text();

function pinnedRelease() {
  const version = packages.match(/local da_version = "([^"]+)"/)?.[1];
  if (!version) throw new Error("packages.lua declares no da_version");
  const system = platform() === "darwin" ? "Darwin" : "Linux";
  const machine = arch() === "arm64" ? (system === "Darwin" ? "arm64" : "aarch64") : "x86_64";
  const entry = packages.match(new RegExp(`\\["${system}/${machine}"\\] = \\{ "([^"]+)", "([0-9a-f]{64})" \\}`));
  if (!entry) throw new Error(`packages.lua pins no da release for ${system}/${machine}`);
  return { version, triple: entry[1], sha256: entry[2] };
}

/** The pinned `da` executable, downloaded once into the user cache and checked against the pinned checksum. */
export async function realDa(): Promise<string> {
  const { version, triple, sha256 } = pinnedRelease();
  const root = join(
    process.env.XDG_CACHE_HOME || join(homedir(), ".cache"),
    "nefor-test",
    `da-${version}-${sha256.slice(0, 12)}`,
  );
  const executable = join(root, "bin/da");
  if (existsSync(executable)) return executable;

  const url = `https://github.com/amenocturne/da/releases/download/v${version}/da-${triple}.tar.gz`;
  const response = await fetch(url);
  if (!response.ok) throw new Error(`downloading ${url}: HTTP ${response.status}`);
  const archive = new Uint8Array(await response.arrayBuffer());
  const actual = new Bun.CryptoHasher("sha256").update(archive).digest("hex");
  if (actual !== sha256) throw new Error(`${url}: sha256 ${actual}, expected ${sha256}`);

  mkdirSync(join(root, ".."), { recursive: true });
  const staging = mkdtempSync(join(root, "..", "da-staging-"));
  try {
    const tarball = join(staging, "da.tar.gz");
    writeFileSync(tarball, archive);
    const unpack = Bun.spawnSync(["tar", "-xzf", tarball, "--strip-components=1", "-C", staging]);
    if (!unpack.success) throw new Error(`unpacking da: ${unpack.stderr.toString()}`);
    chmodSync(join(staging, "bin/da"), 0o755);
    const reported = Bun.spawnSync([join(staging, "bin/da"), "--version"]).stdout.toString().trim();
    if (reported !== `da ${version}`) throw new Error(`downloaded da reports "${reported}", expected "da ${version}"`);
    rmSync(root, { recursive: true, force: true });
    renameSync(staging, root);
  } finally {
    rmSync(staging, { recursive: true, force: true });
  }
  return executable;
}

if (import.meta.main) console.log(await realDa());
