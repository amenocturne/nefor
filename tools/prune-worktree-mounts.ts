import { dlopen, ptr } from "bun:ffi";
import { statSync } from "node:fs";
import { dirname, isAbsolute, normalize } from "node:path";

export const directoryKey = ({ dev, ino }: { dev: bigint; ino: bigint }) => `${dev}:${ino}`;
export const qualifiedHost = process.platform === "darwin" && process.arch === "arm64";

const absolutePath = (path: string) => isAbsolute(path) && normalize(path) === path &&
  (path === "/" || !path.endsWith("/")) && !path.includes("\0");

// Darwin arm64's 64-bit struct statfs (sys/mount.h, sys/syslimits.h).
const recordBytes = 2168;
const fsidOffset = 48;
const mountedOnOffset = 88;
const mountedOnBytes = 1024;
const capacity = 512;
const MNT_NOWAIT = 2;

function mountPaths(): string[] {
  if (!qualifiedHost) throw new Error("unsupported mount inspection host");
  const lib = dlopen("/usr/lib/libSystem.B.dylib", {
    getfsstat: { args: ["ptr", "int", "int"], returns: "int" },
    statfs: { args: ["ptr", "ptr"], returns: "int" },
  });
  try {
    const table = Buffer.alloc(capacity * recordBytes);
    const expected = lib.symbols.getfsstat(null, 0, MNT_NOWAIT);
    if (expected < 1 || expected >= capacity) throw new Error("unavailable or overfull mount table");
    const count = lib.symbols.getfsstat(ptr(table), table.length, MNT_NOWAIT);
    // A full buffer can mean truncation. An incomplete or changing inventory
    // is not evidence that a mount is absent.
    if (count !== expected) throw new Error("mount table size changed during inspection");
    const decoder = new TextDecoder("utf-8", { fatal: true, ignoreBOM: true });
    const current = Buffer.alloc(recordBytes);
    const ids = new Set<bigint>();
    const paths: string[] = [];
    for (let i = 0; i < count; i++) {
      const offset = i * recordBytes;
      const name = table.subarray(offset + mountedOnOffset, offset + mountedOnOffset + mountedOnBytes);
      const end = name.indexOf(0);
      if (end < 1 || end >= mountedOnBytes - 1) throw new Error("incomplete mount path");
      const path = decoder.decode(name.subarray(0, end));
      if (!absolutePath(path)) throw new Error("invalid mount path");
      // Reject hidden or stale entries whose registered path no longer resolves
      // to the listed mount (e.g. after an ancestor rename).
      const id = table.readBigUInt64LE(offset + fsidOffset);
      if (ids.has(id) || lib.symbols.statfs(ptr(Buffer.from(path + "\0")), ptr(current)) !== 0 ||
          current.readBigUInt64LE(fsidOffset) !== id) {
        throw new Error("mount path did not resolve to the listed filesystem");
      }
      ids.add(id);
      paths.push(path);
    }
    return paths;
  } finally {
    lib.close();
  }
}

function ancestors(path: string) {
  const paths = [];
  for (; path !== "/"; path = dirname(path)) paths.push(path);
  return paths;
}

export function overlappingMount(path: string, mounts: readonly string[],
    identity = (entry: string) => directoryKey(statSync(entry, { bigint: true }))) {
  if (!absolutePath(path) || path === "/" || mounts.filter((mount) => mount === "/").length !== 1 ||
      mounts.some((mount) => !absolutePath(mount))) throw new Error("inconclusive mount paths");
  const candidatePaths = ancestors(path);
  const candidateIds = new Set(candidatePaths.map(identity));
  const candidate = identity(path);
  // The host root is unavoidable. For other mounts compare both the names
  // and resolved identities, so a firmlink, case alias, etc. can't hide overlap.
  return mounts.find((mount) => mount !== "/" && (
    candidatePaths.includes(mount) || mount.startsWith(path + "/") ||
    candidateIds.has(identity(mount)) || ancestors(mount).slice(1).reverse().some((parent) => identity(parent) === candidate)
  ));
}

// In a separate process so the caller can time out even if a mount stalls a
// metadata lookup. No compiler, temporary files, or human-formatted listing.
if (import.meta.main) {
  const path = process.argv[2];
  if (!path) throw new Error("missing mount inspection path");
  console.log(overlappingMount(path, mountPaths()) === undefined ? "clear" : "overlap");
}
