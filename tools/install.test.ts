// Installs a small stand-in for this repository into a temporary home, with stand-ins for cargo, curl and brew.
import { afterEach, beforeEach, expect, test } from "bun:test";
import {
  cpSync, existsSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, realpathSync, rmSync, symlinkSync,
  writeFileSync,
} from "node:fs";
import { dirname } from "node:path";

const repo = `${import.meta.dir}/..`;
const released = "1234567890abcdef1234567890abcdef12345678";
let root: string, checkout: string, home: string, config: string, commit: string;

function write(path: string, text: string) {
  mkdirSync(dirname(path), { recursive: true });
  writeFileSync(path, text, { mode: 0o755 });
}

function run(...command: string[]) {
  const child = Bun.spawnSync(command, {
    cwd: checkout, stderr: "pipe",
    env: { PATH: `${root}/bin:/usr/bin:/bin`, HOME: home, FIXTURE: root },
  });
  return { ok: child.success, output: child.stdout.toString() + child.stderr.toString() };
}
const install = (...args: string[]) => run("bun", "--no-env-file", "tools/install.ts", ...args);

const nefor = (commit: string) => `#!/bin/sh
case "$1" in
  --version) echo "nefor 0.4.0 commit-g${commit}" ;;
  --prepare-packages) touch "$HOME/prepared" ;;
esac
`;
const pinned = () => readFileSync(`${config}/config/packages.lua`, "utf8").match(/^local nefor_commit = (\S+)/m)?.[1];

beforeEach(() => {
  mkdirSync(`${repo}/tmp`, { recursive: true });
  root = mkdtempSync(`${realpathSync(repo)}/tmp/install-test.`);
  checkout = `${root}/checkout`;
  home = `${root}/home with space`;
  config = `${home}/.config/nefor`;

  for (const file of ["tools/install.ts", "tools/distribution.ts", "examples/nefor-agent/config/packages.lua"]) {
    mkdirSync(dirname(`${checkout}/${file}`), { recursive: true });
    cpSync(`${repo}/${file}`, `${checkout}/${file}`);
  }
  for (const file of [
    "examples/nefor-agent/init.lua", "examples/nefor-agent/tests/some_test.lua", "lua/some.lua", "mag/some.mag",
    "plugins/files/lua/files.lua", "plugins/files/src/main.rs", "LICENSE", "README.md", "CHANGELOG.md",
  ]) write(`${checkout}/${file}`, file);
  run("git", "init", "-q");
  run("git", "-c", "user.name=Test", "-c", "user.email=test@example.invalid", "commit", "--allow-empty", "-qm", "First");
  commit = run("git", "rev-parse", "HEAD").output.trim();

  const plugin = { manifest_path: `${checkout}/plugins/files/Cargo.toml`, targets: [{ kind: ["bin"], name: "files" }] };
  write(`${root}/metadata.json`, JSON.stringify({ packages: [plugin] }));
  write(`${root}/nefor`, nefor(commit));
  write(`${root}/bin/cargo`, `#!/bin/sh
if [ "$1" = metadata ]; then cat "$FIXTURE/metadata.json"; exit; fi
mkdir -p target/release
for name in nefor nefor-engine nefor-lua-executor files; do cp "$FIXTURE/nefor" "target/release/$name"; done
`);
  symlinkSync(process.execPath, `${root}/bin/bun`);
});
afterEach(() => rmSync(root, { recursive: true, force: true }));

function expectPrograms() {
  expect(readdirSync(`${home}/.local/share/nefor/bin`).sort()).toEqual(["files", "nefor", "nefor-engine", "nefor-lua-executor"]);
  expect(realpathSync(`${home}/.local/bin/nefor`)).toBe(`${home}/.local/share/nefor/bin/nefor`);
}

/** What a release of `released` has in it. */
function release() {
  write(`${root}/nefor`, nefor(released));
  run("cargo", "build");
  expect(run("bun", "--no-env-file", "tools/distribution.ts", "target/release", `${root}/release`).ok).toBe(true);
  const packages = `${root}/release/share/nefor/runtime/examples/nefor-agent/config/packages.lua`;
  writeFileSync(packages, readFileSync(packages, "utf8").replace(commit, released));
  cpSync(packages, `${root}/release/share/nefor/examples/nefor-agent/config/packages.lua`);
}

test("a checkout is built and installed, with the example for its commit", () => {
  write(`${home}/.local/bin/other`, "of somebody else");
  write(`${home}/.local/share/nefor/bin/old-plugin`, "");
  const { ok, output } = install("all", "source", "safe");
  expect(output).toContain(".config/nefor (copied from");
  expect(ok).toBe(true);
  expectPrograms();
  expect(pinned()).toBe(`"${commit}"`);
  expect(readdirSync(config).sort()).toEqual(["config", "init.lua"]);
  expect(existsSync(`${home}/prepared`)).toBe(true);
  expect(existsSync(`${home}/.local/bin/other`)).toBe(true);
  expect(readdirSync(`${checkout}/tmp`)).toEqual([]);
});

test("a config that is there stays, unless it is forced", () => {
  write(`${config}/init.lua`, "mine");
  expect(install("all", "source", "safe").output).toContain("already exists");
  expect(readFileSync(`${config}/init.lua`, "utf8")).toBe("mine");
  write(`${config}/more`, "");
  expect(install("example", "force").ok).toBe(true);
  expect(readdirSync(config).sort()).toEqual(["config", "init.lua"]);
});

test("a release is downloaded and installed the same way", () => {
  release();
  run("tar", "-czf", `${root}/release.tar.gz`, "-C", root, "release");
  write(`${root}/bin/curl`, `#!/bin/sh
case "$2" in
  */releases/latest) echo '{ "tag_name": "v0.4.0" }' ;;
  */download/v0.4.0/nefor-*.tar.gz | */download/nightly/nefor-*.tar.gz) cp "$FIXTURE/release.tar.gz" "$4" ;;
  *) exit 1 ;;
esac
`);
  for (const channel of ["latest", "nightly"]) {
    expect(install("all", channel, "force").ok).toBe(true);
    expectPrograms();
    expect(pinned()).toBe(`"${released}"`);
  }
});

test("Homebrew keeps the programs, and the config comes from there", () => {
  release();
  write(`${root}/bin/brew`, `#!/bin/sh
[ "$1" = --prefix ] && echo "$FIXTURE/release"
[ "$2" = amenocturne/tap/nefor ]
`);
  expect(install("all", "latest", "safe").ok).toBe(true);
  expect(pinned()).toBe(`"${released}"`);
  expect(existsSync(`${home}/.local/share/nefor`)).toBe(false);
});

test("an example for another commit than the programs is refused", () => {
  release();
  write(`${root}/nefor`, nefor(commit));
  install("nefor", "source");
  const { ok, output } = install("example", "force", "", `${root}/release/share/nefor/examples/nefor-agent`);
  expect(ok).toBe(false);
  expect(output).toContain(`is for commit ${released}`);
  expect(existsSync(config)).toBe(false);
});
