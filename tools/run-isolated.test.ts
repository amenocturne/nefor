import { expect, test } from "bun:test";
import { inTerminal } from "../tests/in-terminal.ts";

const launcher = `${import.meta.dir}/run-isolated.ts`;
const isolated = ["bun", "--no-env-file", launcher];

async function run(command: string[]) {
  const child = Bun.spawn(command, { stdin: "ignore", stdout: "pipe", stderr: "pipe" });
  const [stdout, stderr, exitCode] = await Promise.all([child.stdout.text(), child.stderr.text(), child.exited]);
  return { stdout, stderr, exitCode };
}

function isRunning(pid: number) {
  try {
    return process.kill(pid, 0);
  } catch {
    return false;
  }
}

test("a command started from a terminal cannot open it", async () => {
  const probe = "if (exec </dev/tty) 2>/dev/null; then echo has a terminal; else echo has none; fi";
  const alone = await run(inTerminal(probe));
  const inside = await run(inTerminal(`${isolated.join(" ")} sh -c '${probe}'`));
  expect(alone.stdout).toContain("has a terminal");
  expect(inside.stdout).toContain("has none");
});

test("output and exit code are the command's own", async () => {
  const result = await run([...isolated, "sh", "-c", "echo out; echo err >&2; exit 37"]);
  expect(result).toEqual({ stdout: "out\n", stderr: "err\n", exitCode: 37 });
});

test("a command that hangs is stopped at its limit, with everything it started", async () => {
  const stubborn = `trap "" TERM; sleep 60 & echo $!; echo $$; wait`;
  const result = await run([...isolated, "--limit", "1", "sh", "-c", stubborn]);
  expect(result.exitCode).toBe(124);
  expect(result.stderr).toContain("ran past its limit of 1 s");
  for (const pid of result.stdout.trim().split("\n").map(Number)) {
    expect(result.stderr).toContain(`  ${pid} `);
    expect(isRunning(pid)).toBe(false);
  }
});

test("what a finished command left running is stopped", async () => {
  const result = await run([...isolated, "sh", "-c", "sleep 60 & echo $!"]);
  expect(result.exitCode).toBe(0);
  expect(result.stderr).toContain("sleep 60");
  expect(isRunning(Number(result.stdout))).toBe(false);
});

test("stopping the tests stops the command", async () => {
  const child = Bun.spawn([...isolated, "sh", "-c", "echo $$; sleep 60"], { stdout: "pipe" });
  const reader = child.stdout.getReader();
  const pid = Number(new TextDecoder().decode((await reader.read()).value));
  child.kill("SIGTERM");
  expect(await child.exited).toBe(143);
  expect(isRunning(pid)).toBe(false);
});
