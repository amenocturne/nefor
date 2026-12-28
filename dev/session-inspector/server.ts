// Shows in the browser what a saved session is made of: how many bytes each kind of message and each of
// its fields take. `just inspect-sessions [HOST] [PORT]` starts it and prints the address. The page
// gets sizes and names only, not what was said.
import { createReadStream } from "node:fs";
import { readdir, stat } from "node:fs/promises";
import { join } from "node:path";
import { env } from "node:process";
import { createInterface } from "node:readline";

type Weight = { rows: number; bytes: number };

function add(weights: Map<string, Weight>, name: string, bytes: number) {
  const weight = weights.get(name) ?? { rows: 0, bytes: 0 };
  weights.set(name, { rows: weight.rows + 1, bytes: weight.bytes + bytes });
}
const heaviestFirst = (weights: Map<string, Weight>) =>
  [...weights].map(([name, weight]) => ({ name, ...weight })).sort((a, b) => b.bytes - a.bytes);

function bodyOf(line: string): Record<string, unknown> | undefined {
  try {
    return JSON.parse(JSON.parse(line).payload).body;
  } catch {
    return undefined;
  }
}

export async function analyze(path: string) {
  const families = new Map<string, Weight>(); // the first word of a kind, such as `tool`
  const kinds = new Map<string, Weight>();
  const fields = new Map<string, Map<string, Weight>>();
  let largest: { line: number; kind: string; bytes: number; fields: string[] }[] = [];
  let rows = 0, unreadable = 0;
  for await (const line of createInterface({ input: createReadStream(path), crlfDelay: Infinity })) {
    rows += 1;
    const body = bodyOf(line);
    if (!body) unreadable += 1;
    const kind = String(body?.kind ?? "(no kind)");
    const bytes = Buffer.byteLength(line) + 1;
    add(families, kind.split(".")[0], bytes);
    add(kinds, kind, bytes);
    if (!fields.has(kind)) fields.set(kind, new Map());
    for (const [field, value] of Object.entries(body ?? {})) {
      add(fields.get(kind)!, field, Buffer.byteLength(JSON.stringify(value)));
    }
    if (largest.length < 20 || bytes > largest.at(-1)!.bytes) {
      largest.push({ line: rows, kind, bytes, fields: Object.keys(body ?? {}).sort() });
      largest = largest.sort((a, b) => b.bytes - a.bytes).slice(0, 20);
    }
  }
  return {
    rows, unreadable, largest,
    families: heaviestFirst(families),
    kinds: heaviestFirst(kinds).map(kind => ({ ...kind, fields: heaviestFirst(fields.get(kind.name)!) })),
  };
}

export function inspector(folder: string) {
  const sessions = async () => {
    const files = (await readdir(folder)).filter(name => name.endsWith(".jsonl"));
    return Promise.all(files.map(async name => {
      const { size, mtimeMs } = await stat(join(folder, name));
      return { id: name.slice(0, -".jsonl".length), bytes: size, mtimeMs };
    }));
  };
  const page = (name: string) => () => new Response(Bun.file(join(import.meta.dir, name)));
  return {
    "/": page("index.html"),
    "/app.js": page("app.js"),
    "/styles.css": page("styles.css"),
    "/api/sessions": async () => Response.json({ folder, sessions: await sessions() }),
    "/api/sessions/:id": async ({ params }: { params: { id: string } }) => {
      const known = (await sessions()).some(({ id }) => id === params.id);
      if (!known) return Response.json({ error: "no such session" }, { status: 404 });
      return Response.json(await analyze(join(folder, `${params.id}.jsonl`)));
    },
  };
}

if (import.meta.main) {
  // The same folder as nefor's.
  const data = env.NEFOR_DATA_DIR || join(env.XDG_DATA_HOME || `${env.HOME}/.local/share`, "nefor");
  const folder = env.NEFOR_SESSIONS_DIR || join(data, "sessions");
  const { url } = Bun.serve({
    hostname: env.NEFOR_SESSION_INSPECTOR_HOST,
    port: env.NEFOR_SESSION_INSPECTOR_PORT,
    routes: inspector(folder),
    idleTimeout: 0, // A large session takes a while.
  });
  console.log(`${url} shows the sessions in ${folder}`);
}
