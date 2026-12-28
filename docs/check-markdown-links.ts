#!/usr/bin/env bun

import { existsSync, lstatSync, readFileSync } from "node:fs";
import { dirname, extname, join, normalize, relative, resolve } from "node:path";

const root = resolve(import.meta.dir, "..");

// Only what belongs to this checkout: .worktrees/ holds other people's unfinished work.
function markdownFiles(): string[] {
  const git = Bun.spawnSync(
    ["git", "ls-files", "-z", "--cached", "--others", "--exclude-standard", "*.md"],
    { cwd: root, stderr: "inherit" },
  );
  if (!git.success) process.exit(git.exitCode || 1);
  return git.stdout.toString().split("\0").filter(Boolean)
    .map((name) => join(root, name))
    .filter((file) => existsSync(file)); // Git also lists a file that was just deleted.
}

function slugify(heading: string): string {
  return heading
    .trim()
    .toLowerCase()
    .replace(/<[^>]*>/g, "")
    .replace(/[`*_~]/g, "")
    .replace(/[^\p{L}\p{N}\s-]/gu, "")
    .replace(/\s/g, "-");
}

function anchors(markdown: string): Set<string> {
  const seen = new Map<string, number>();
  const result = new Set<string>();
  for (const line of markdown.split("\n")) {
    const match = /^(#{1,6})\s+(.+?)\s*#*\s*$/.exec(line);
    if (!match) continue;
    const base = slugify(match[2]);
    const count = seen.get(base) ?? 0;
    seen.set(base, count + 1);
    result.add(count === 0 ? base : `${base}-${count}`);
  }
  return result;
}

const errors: string[] = [];
for (const file of markdownFiles()) {
  const markdown = readFileSync(file, "utf8");
  const withoutFences = markdown.replace(/^```[\s\S]*?^```\s*$/gm, "");
  const links = withoutFences.matchAll(/(?<!!)\[[^\]]*\]\(([^)\s]+)(?:\s+["'][^"']*["'])?\)/g);
  for (const match of links) {
    const destination = match[1];
    if (/^(?:https?:|mailto:)/i.test(destination)) continue;
    const [encodedPath, encodedFragment] = destination.split("#", 2);
    let targetPath: string;
    try {
      targetPath = encodedPath
        ? normalize(resolve(dirname(file), decodeURIComponent(encodedPath)))
        : file;
    } catch {
      errors.push(`${relative(root, file)}: malformed URL encoding in ${destination}`);
      continue;
    }
    if (!existsSync(targetPath)) {
      errors.push(`${relative(root, file)}: missing target ${destination}`);
      continue;
    }
    if (lstatSync(targetPath).isDirectory()) continue;
    const target = targetPath;
    if (encodedFragment && extname(target) === ".md") {
      const fragment = decodeURIComponent(encodedFragment).toLowerCase();
      if (!anchors(readFileSync(target, "utf8")).has(fragment)) {
        errors.push(`${relative(root, file)}: missing anchor #${encodedFragment} in ${relative(root, target)}`);
      }
    }
  }
}

if (errors.length > 0) {
  console.error(errors.join("\n"));
  process.exit(1);
}
console.log("Markdown links and anchors are valid.");
