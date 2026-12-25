// `nefor exec` that stays open for prompts: how it ends by a stop on its stdin and by a signal, and that
// everything is saved then.
import assert from "node:assert/strict";
import { createInterface } from "node:readline";
import { Readable } from "node:stream";

const prompt = "Start the example";
for (const [end, exitCode] of [["stop", 0], ["SIGINT", 130], ["SIGTERM", 143]] as const) {
  const command = ["nefor", "exec", "--json", ...(end === "stop" ? [prompt] : [])];
  const nefor = Bun.spawn(command, { stdin: "pipe", stdout: "pipe", stderr: "inherit", timeout: 60_000 });
  const say = (message: object) => {
    nefor.stdin.write(JSON.stringify(message) + "\n");
    nefor.stdin.flush();
  };

  const events: any[] = [];
  for await (const line of createInterface({ input: Readable.fromWeb(nefor.stdout) })) {
    const event = JSON.parse(line);
    events.push(event);
    if (event.type === "ready" && end !== "stop") say({ type: "prompt", text: prompt });
    if (event.type === "turn_finished") end === "stop" ? say({ type: "stop" }) : nefor.kill(end);
  }
  assert.equal(await nefor.exited, exitCode, end);

  const only = (type: string) => {
    const found = events.filter(event => event.type === type);
    assert.equal(found.length, 1, `${end}: ${found.length} times ${type}`);
    return found[0];
  };
  assert(events.every(event => event.kind === undefined), "views are only for --screen");
  assert.equal(only("turn_finished").answer, "Startup turn answered.");
  only("flushed");
  const session = await Bun.file(`${process.env.NEFOR_SESSIONS_DIR}/${only("ready").session_id}.jsonl`).text();
  const last = JSON.parse(session.trim().split("\n").at(-1)!);
  assert.equal(JSON.parse(last.payload).body.kind, "sessions.session_end");
}
