import assert from "node:assert/strict";
import { join } from "node:path";
import { createInterface } from "node:readline";
import { Readable } from "node:stream";

// Wait for a completed turn before stopping. An empty opening can be pruned.
for (const [action, expected] of [["stop", 0], ["SIGINT", 130], ["SIGTERM", 143]] as const) {
  const child = Bun.spawn([process.env.NEFOR_FLOW_BIN!, "exec", "--json"], {
    stdin: "pipe", stdout: "pipe", stderr: "inherit", timeout: 60_000, killSignal: "SIGKILL",
  });
  let id: string | undefined;
  let finished = false;
  try {
    const lines = createInterface({ input: Readable.fromWeb(child.stdout) });
    for await (const line of lines) {
      const event = JSON.parse(line);
      if (event.type === "ready") {
        assert.equal(id, undefined);
        id = event.session_id;
        child.stdin.write(JSON.stringify({ type: "prompt", text: "Start the example" }) + "\\n");
        await child.stdin.flush();
      } else if (event.type === "turn_finished") {
        assert.ok(id && !finished);
        assert.equal(event.status, "success");
        assert.equal(event.answer, "Startup turn answered.");
        finished = true;
        if (action === "stop") {
          child.stdin.write('{"type":"stop"}\\n');
          await child.stdin.flush();
        } else {
          child.kill(action);
        }
      }
    }
    assert.equal(await child.exited, expected, action);
    assert.ok(id && finished);
    const journal = Bun.file(join(process.env.NEFOR_SESSIONS_DIR!, `${id}.jsonl`));
    const rows = (await journal.text()).trim().split("\\n").map(line => JSON.parse(line));
    assert.ok(rows.some(row => row.from === "sessions" && row.body.kind === "sessions.session_end"
      && row.body.session_id === id), `${action}: missing persisted end`);
  } finally {
    if (child.exitCode === null && !child.signalCode) child.kill("SIGKILL");
    await child.exited;
  }
}
