// A service that speaks OpenAI's chat completions, on a free port, and one agent that uses it.
//
//   bun service.ts <what to ask> [arguments of `nefor exec`]
//
// Prints what the agent prints. What the service was asked goes to requests.jsonl.
import { appendFileSync } from "node:fs";

const events = { headers: { "Content-Type": "text/event-stream" } };
const chunk = (id: string, delta: object, finish_reason: string | null = null) =>
  `data: ${JSON.stringify({ id, choices: [{ index: 0, delta, finish_reason }] })}\n\n`;

function complete(id: string, cost: number, finish_reason: string, ...deltas: object[]): Response {
  const usage = { prompt_tokens: 20, completion_tokens: 5, total_tokens: 25, cost, is_byok: false };
  return new Response(deltas.map((delta) => chunk(id, delta)).join("") + chunk(id, {}, finish_reason) +
    `data: ${JSON.stringify({ id, choices: [], usage })}\n\ndata: [DONE]\n\n`, events);
}

// The answer breaks off: the connection ends, and nothing said that this was all.
const half = (delta: object) => new Response(chunk("half", delta), events);

const postcard = (path: string) => ({ tool_calls: [{ index: 0, id: "call-1", type: "function",
  function: { name: "read_file", arguments: path } }] });

let refused = false;
let halves = 0;
const answering = Promise.withResolvers<void>(); // when it has begun the answer that never ends

function answer(request: any): Response {
  const last = request.messages.at(-1);
  // Half a text, half a call, and then the call.
  if (last.content.includes("story") && halves < 2) {
    halves += 1;
    return half(halves === 1 ? { content: "Once upon a" } : postcard('{"path": "postc'));
  }
  if (last.role === "tool") {
    return complete("second", 0.002, "stop", { content: "It says: " }, { content: last.content.trim() });
  }
  if (last.content.includes("busy") && !refused) {
    refused = true;
    return new Response("try later", { status: 503 });
  }
  if (last.content.includes("forbidden")) return new Response("this model is not for you", { status: 403 });
  if (last.content.includes("silent")) {
    // It begins, and never ends.
    const beginning = new TextEncoder().encode(chunk("endless", { content: "Well, " }));
    answering.resolve();
    return new Response(new ReadableStream({ start: (controller) => controller.enqueue(beginning) }), events);
  }
  if (last.content.includes("postcard")) {
    return complete("first", 0.001, "tool_calls", { reasoning: "I should look." }, postcard('{"path": "postcard.txt"}'));
  }
  const said = request.messages.filter((message: any) => message.role === "user").length;
  return complete("other", 0.004, "stop", { content: `You have said ${said} things.` });
}

const service = Bun.serve({
  port: 0,
  idleTimeout: 0,
  async fetch(request) {
    if (new URL(request.url).pathname === "/v1/models") return Response.json({ data: [{ id: "small" }] });
    const body = await request.json();
    appendFileSync("requests.jsonl", JSON.stringify({ key: request.headers.get("authorization"), ...body }) + "\n");
    return answer(body);
  },
});

const [ask, ...args] = Bun.argv.slice(2);
await Bun.write(`${process.env.NEFOR_CONFIG_DIR}/config/local.lua`, `return {
  provider = "lab", model = "small",
  extra_providers = { { name = "lab", kind = "openai", base_url = "http://localhost:${service.port}",
    static_token = "sesame", reports_cost = true } },
}
`);
const { NEFOR_DEFAULT_PROVIDER, NEFOR_DEFAULT_MODEL, ...env } = process.env;
const agent = Bun.spawn(
  ["nefor", "exec", "--one-shot", "--json", "--permission-mode", "yolo", ...args, ask],
  { stdout: "inherit", stderr: "inherit", timeout: 60_000, killSignal: "SIGKILL", env },
);
if (ask.includes("silent")) {
  // The program dies while the answer is on its way.
  await Promise.race([answering.promise, agent.exited]);
  await Bun.sleep(500);
  const processes = Bun.spawnSync(["ps", "-axo", "pid=,command="]).stdout.toString().split("\n");
  const program = processes.find((line) => line.includes("openai-provider ") && line.includes(`localhost:${service.port}`));
  process.kill(Number(program!.trim().split(" ")[0]), "SIGKILL");
}
const status = await agent.exited;
service.stop(true);
process.exit(status);
