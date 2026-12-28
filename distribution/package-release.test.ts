import { afterAll, beforeEach, expect, test } from "bun:test";
import { linkSync, mkdirSync, mkdtempSync, readFileSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { finish, minimumMacos } from "./package-release.ts";

const commits = { runtime: "a".repeat(40), producer: "b".repeat(40) };
const target = {
  "darwin arm64": "aarch64-apple-darwin",
  "linux x64": "x86_64-unknown-linux-gnu",
  "linux arm64": "aarch64-unknown-linux-gnu",
}[`${process.platform} ${process.arch}`]!;

const repo = `${import.meta.dir}/..`;
mkdirSync(`${repo}/tmp`, { recursive: true });
const scratch = mkdtempSync(`${repo}/tmp/package-release.`);
afterAll(() => rmSync(scratch, { recursive: true }));

let folder = scratch;
let release: string;

function run(...command: string[]) {
  const child = Bun.spawnSync(command, { cwd: folder });
  if (!child.success) throw new Error(`${command.join(" ")}: ${child.stderr}`);
  return child.stdout.toString();
}

writeFileSync(`${scratch}/nefor.c`, `#include <stdio.h>\nint main() { puts("nefor 1.2.3-g${commits.runtime}"); }\n`);
run("cc", "nefor.c", "-o", "nefor");

beforeEach(() => {
  folder = mkdtempSync(`${scratch}/`);
  release = `${folder}/nefor-${target}`;
  mkdirSync(`${release}/bin`, { recursive: true });
  mkdirSync(`${release}/share/nefor/plugins`, { recursive: true });
  symlinkSync("../share/nefor/plugins/nefor", `${release}/bin/nefor`);
  writeFileSync(`${release}/share/nefor/plugins.manifest`, "mag-plugin\ntool-gate\n");
  linkSync(`${scratch}/nefor`, `${release}/share/nefor/plugins/nefor`);
});

test("a release describes itself, and its checksums hold after unpacking", () => {
  finish(release, target, commits);

  const description = JSON.parse(readFileSync(`${release}/RUNTIME.json`, "utf8"));
  expect(description).toMatchObject({
    target,
    engine_version: `nefor 1.2.3-g${commits.runtime}`,
    plugins: ["mag-plugin", "tool-gate"],
    producer_commit: commits.producer,
    runtime_commit: commits.runtime,
  });

  run("shasum", "-a", "256", "-c", `nefor-${target}.tar.gz.sha256`);
  rmSync(release, { recursive: true });
  run("tar", "-xzf", `nefor-${target}.tar.gz`);
  const checked = run("sh", "-c", `cd nefor-${target} && shasum -a 256 -c SHA256SUMS`);
  expect(checked.trim().split("\n")).toEqual([
    "RUNTIME.json: OK", "share/nefor/plugins/nefor: OK", "share/nefor/plugins.manifest: OK",
  ]);
});

test("a program built from another commit is refused", () => {
  expect(() => finish(release, target, { ...commits, runtime: "c".repeat(40) })).toThrow("but nefor says");
});

test("a link is refused, since its target may be missing elsewhere", () => {
  symlinkSync("/etc/hosts", `${release}/share/nefor/hosts`);
  expect(() => finish(release, target, commits)).toThrow("share/nefor/hosts");
});

test.if(process.platform === "darwin")("a program that needs a library of this Mac is refused", () => {
  writeFileSync(`${folder}/library.c`, "int answer() { return 42; }\n");
  writeFileSync(`${folder}/program.c`, "int answer(); int main() { return answer(); }\n");
  mkdirSync(`${folder}/programs`);
  run("cc", "-dynamiclib", "library.c", "-o", `${folder}/library.dylib`);
  run("cc", "program.c", `${folder}/library.dylib`, "-o", "programs/program");
  expect(() => minimumMacos(`${folder}/programs`)).toThrow("library.dylib");
});
