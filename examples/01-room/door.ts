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
for await (const said of Bun.stdin.stream()) {
  for (const visitor of visitors) visitor.write(said);
}
process.exit();
