// Whoever connects can talk, and hears the room.
import { rmSync } from "node:fs";

const path = "/tmp/room.sock";
const visitors = new Set<Bun.Socket>();

rmSync(path, { force: true });
Bun.listen({
  unix: path,
  socket: {
    open(visitor) { visitors.add(visitor); },
    data(visitor, said) { process.stdout.write(said); },
    close(visitor) { visitors.delete(visitor); },
  },
});

// What the room says goes to every visitor. When the room closes, so does the door.
for await (const line of console) {
  if (!line) break; // bun ends its input with an empty line
  for (const visitor of visitors) visitor.write(line + "\n");
}
process.exit();
