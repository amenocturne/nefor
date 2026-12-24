// Points the Homebrew formula at a new release, and writes a formula for that version alone:
//
//   TAG=v0.5.0 VERSION=0.5.0 SHA_MACOS_ARM64=... SHA_LINUX_X86_64=... SHA_LINUX_ARM64=... \
//     bun tools/update-homebrew-formula.ts FORMULA_FOLDER
import { readFileSync, writeFileSync } from "node:fs";

function required(name: string) {
  const value = process.env[name];
  if (!value) throw new Error(`${name} is not set`);
  return value;
}

const folder = Bun.argv[2];
if (!folder) throw new Error("usage: bun tools/update-homebrew-formula.ts FORMULA_FOLDER");
const version = required("VERSION");
const downloads = `https://github.com/amenocturne/nefor/releases/download/${required("TAG")}`;
const description = "Agentic runtime with Lua-composed tools, providers, and workflows";

// Each url in the formula has a comment above it that names its slot.
const slots = [
  { slot: "MACOS_ARM64", target: "aarch64-apple-darwin", sha: required("SHA_MACOS_ARM64") },
  { slot: "LINUX_X86_64", target: "x86_64-unknown-linux-gnu", sha: required("SHA_LINUX_X86_64") },
  { slot: "LINUX_ARM64", target: "aarch64-unknown-linux-gnu", sha: required("SHA_LINUX_ARM64") },
];

const caveats = `
  def caveats
    <<~EOS
      From a Nefor checkout, run \`just install all latest\` to install a matching example.
    EOS
  end
`;

const versionedInstall = `
  def install
    bin.install "bin/nefor"
    (share/"nefor/plugins").install Dir["share/nefor/plugins/*"]
    (share/"nefor/runtime").install Dir["share/nefor/runtime/*"]
    (share/"nefor/examples/nefor-agent").install Dir["share/nefor/examples/nefor-agent/*"]
    share.install "share/nefor/LICENSE", "share/nefor/README.md"
    share.install "share/nefor/CHANGELOG.md" if File.exist?("share/nefor/CHANGELOG.md")
  end
`;

const versionedCaveats = `
  def caveats
    <<~EOS
      This is a keg-only versioned formula. To use it without linking:
        #{opt_bin}/nefor

      To scaffold a config for this version, from a Nefor checkout run:
        just install example safe "#{opt_bin}/nefor" "#{share}/nefor/examples/nefor-agent"
    EOS
  end
`;

function setField(formula: string, field: string, value: string) {
  return formula.replace(new RegExp(`^(\\s*${field}\\s+)"[^"]*"`, "m"), (_, name) => `${name}"${value}"`);
}

function setDownload(formula: string, { slot, target, sha }: typeof slots[number]) {
  const download = new RegExp(`(# slot: ${slot}\\n\\s+url\\s+)"[^"]*"(\\n\\s+sha256\\s+)"[^"]*"`);
  if (!download.test(formula)) throw new Error(`nefor.rb has no "# slot: ${slot}" above a url and a sha256`);
  const url = `${downloads}/nefor-${target}.tar.gz`;
  return formula.replace(download, (_, beforeUrl, beforeSha) => `${beforeUrl}"${url}"${beforeSha}"${sha}"`);
}

function replaceMethod(formula: string, name: string, method: string) {
  return formula.replace(new RegExp(`\\n  def ${name}\\n.*?\\n  end\\n`, "s"), () => method);
}

/** A build of the latest commit would install an example agent that doesn't know its commit. */
function removeHeadBuild(formula: string) {
  const removed = formula.replace(/\n(?:  # `brew install --HEAD [^\n]*\n)?  head do\n.*?\n  end\n/gs, "\n");
  if (/^\s*head\b/m.test(removed)) throw new Error("nefor.rb still has a head build; remove it in the tap");
  return removed;
}

function forLatest(formula: string) {
  formula = setField(formula, "desc", description);
  formula = setField(formula, "version", version);
  for (const slot of slots) formula = setDownload(formula, slot);
  formula = removeHeadBuild(formula);
  return replaceMethod(formula, "caveats", caveats);
}

function forThisVersion(latest: string) {
  const className = `NeforAT${version.replace(/\D/g, "")}`;
  let formula = latest.replace(/^class Nefor < Formula$/m, `class ${className} < Formula`);
  formula = formula.replace(
    /^(  license "MIT"\n)(?:\n  keg_only :versioned_formula\n)?/m,
    (_, license) => `${license}\n  keg_only :versioned_formula\n`,
  );
  formula = replaceMethod(formula, "install", versionedInstall);
  return replaceMethod(formula, "caveats", versionedCaveats);
}

const latest = forLatest(readFileSync(`${folder}/nefor.rb`, "utf8"));
writeFileSync(`${folder}/nefor.rb`, latest);
writeFileSync(`${folder}/nefor@${version}.rb`, forThisVersion(latest));
