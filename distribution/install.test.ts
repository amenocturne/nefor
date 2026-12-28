// Installs a small stand-in for this repository into a temporary home, with stand-ins for cargo, curl and brew.
import { afterEach, beforeEach, expect, test } from "bun:test";
import {
  cpSync, existsSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, realpathSync, renameSync, rmSync, symlinkSync,
  writeFileSync,
} from "node:fs";
import { dirname } from "node:path";

const repo = `${import.meta.dir}/..`;
let root: string, checkout: string, home: string, config: string;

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
const install = (...args: string[]) => run("bun", "--no-env-file", "distribution/install.ts", ...args);

const nefor = `#!/bin/sh
[ "$1" = --prepare-packages ] && touch "$HOME/prepared"
`;
const installedExample = () => readFileSync(`${config}/init.lua`, "utf8");

beforeEach(() => {
  mkdirSync(`${repo}/tmp`, { recursive: true });
  root = mkdtempSync(`${realpathSync(repo)}/tmp/install-test.`);
  checkout = `${root}/checkout`;
  home = `${root}/home with space`;
  config = `${home}/.config/nefor`;

  for (const file of ["distribution/install.ts", "distribution/assemble.ts"]) {
    mkdirSync(dirname(`${checkout}/${file}`), { recursive: true });
    cpSync(`${repo}/${file}`, `${checkout}/${file}`);
  }
  for (const file of [
    "examples/nefor-agent/init.lua", "examples/nefor-agent/config/some.lua", "examples/nefor-agent/tests/some_test.lua", "lua/some.lua", "lua/libs/demo/tests/demo_test.lua",
    "plugins/mag/lib/nefor.mag", "plugins/mag/docs/workflows/intro.md", "plugins/mag/examples/check.mag",
    "plugins/files/lua/files.lua", "plugins/files/src/main.rs", "LICENSE", "README.md", "CHANGELOG.md",
  ]) write(`${checkout}/${file}`, file);

  const plugin = { manifest_path: `${checkout}/plugins/files/Cargo.toml`, targets: [{ kind: ["bin"], name: "files" }] };
  write(`${root}/metadata.json`, JSON.stringify({ packages: [plugin] }));
  write(`${root}/nefor`, nefor);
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

function assemble() {
  run("cargo", "build");
  return run("bun", "--no-env-file", "distribution/assemble.ts", "target/release", `${root}/release`);
}

/** What a release has in it. */
function release() {
  expect(assemble().ok).toBe(true);
  expect(existsSync(`${root}/release/share/nefor/runtime/mag`)).toBe(false);
  for (const path of ["lib/nefor.mag", "docs/workflows/intro.md", "examples/check.mag"]) {
    expect(existsSync(`${root}/release/share/nefor/runtime/plugins/mag/${path}`)).toBe(true);
  }
  const lib = `${root}/release/share/nefor/runtime/lua`;
  expect(existsSync(`${lib}/some.lua`)).toBe(true);
  expect(existsSync(`${lib}/libs/demo/tests`)).toBe(false);
  for (const share of ["share/nefor", "share/nefor/runtime"]) {
    writeFileSync(`${root}/release/${share}/examples/nefor-agent/init.lua`, "of the release");
  }
}

for (const file of [".DS_Store", "nefor.mag"]) {
  test(`the MAG plugin wins even if mag/lib/${file} remains after checkout`, () => {
    write(`${checkout}/mag/lib/${file}`, "old");
    release();
  });
}

test("a revision from before the MAG move keeps its original paths", () => {
  renameSync(`${checkout}/plugins/mag`, `${checkout}/mag`);
  renameSync(`${checkout}/mag/docs`, `${checkout}/mag/book`);
  expect(assemble().ok).toBe(true);
  const runtime = `${root}/release/share/nefor/runtime`;
  for (const path of ["lib/nefor.mag", "book/workflows/intro.md", "examples/check.mag"]) {
    expect(existsSync(`${runtime}/mag/${path}`)).toBe(true);
  }
  expect(existsSync(`${runtime}/plugins/mag/lib`)).toBe(false);
});

test("a revision missing both MAG entrypoints cannot be packaged", () => {
  renameSync(`${checkout}/plugins/mag/lib/nefor.mag`, `${root}/missing`);
  write(`${checkout}/mag/lib/.DS_Store`, "");
  const result = assemble();
  expect(result.ok).toBe(false);
  expect(result.output).toContain("plugins/mag/lib/nefor.mag or mag/lib/nefor.mag");
});

test("a checkout is built and installed, with its example", () => {
  write(`${home}/.local/bin/other`, "of somebody else");
  write(`${home}/.local/share/nefor/bin/old-plugin`, "");
  const { ok, output } = install("all", "source", "safe");
  expect(output).toContain(".config/nefor (copied from");
  expect(ok).toBe(true);
  expectPrograms();
  expect(installedExample()).toBe("examples/nefor-agent/init.lua");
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
    expect(installedExample()).toBe("of the release");
  }
});

test("Homebrew keeps the programs, and the config comes from there", () => {
  release();
  write(`${root}/bin/brew`, `#!/bin/sh
[ "$1" = --prefix ] && echo "$FIXTURE/release"
[ "$2" = amenocturne/tap/nefor ]
`);
  expect(install("all", "latest", "safe").ok).toBe(true);
  expect(installedExample()).toBe("of the release");
  expect(existsSync(`${home}/.local/share/nefor`)).toBe(false);
});
