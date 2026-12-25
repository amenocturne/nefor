import { afterEach, expect, test } from "bun:test";
import { mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { inspector } from "./server.ts";

const folder = mkdtempSync(join(tmpdir(), "session-inspector-"));
afterEach(() => rmSync(folder, { recursive: true }));

test("lists the sessions and says what one is made of, without what was said in it", async () => {
  const saved = (body: unknown) => JSON.stringify({ origin: "test", ts: "1", payload: JSON.stringify({ body }) });
  writeFileSync(join(folder, "one.jsonl"), [
    saved({ kind: "tool.result", name: "read", output: "something secret" }),
    saved({ kind: "tool.call", name: "read" }),
    saved({ kind: "chat.input.submit", text: "hello" }),
    "not JSON",
  ].join("\n"));
  using server = Bun.serve({ port: 0, routes: inspector(folder) });

  const list = await (await fetch(`${server.url}api/sessions`)).json();
  expect(list.sessions).toMatchObject([{ id: "one" }]);
  const answer = await (await fetch(`${server.url}api/sessions/one`)).text();
  expect(answer).not.toContain("something secret");
  const { rows, unreadable, families, kinds, largest } = JSON.parse(answer);
  expect([rows, unreadable]).toEqual([4, 1]);
  expect(families[0]).toMatchObject({ name: "tool", rows: 2 });
  expect(kinds[0]).toMatchObject({ name: "tool.result", rows: 1 });
  expect(kinds[0].fields[0]).toMatchObject({ name: "output", rows: 1, bytes: 18 });
  expect(largest[0]).toMatchObject({ line: 1, kind: "tool.result", fields: ["kind", "name", "output"] });
  expect((await fetch(`${server.url}api/sessions/two`)).status).toBe(404);
});
