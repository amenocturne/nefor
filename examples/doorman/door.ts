// Whoever connects can talk, and hears what is said to the door.
import { rmSync } from "node:fs";

const path = Bun.argv[2];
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

// When nefor closes, so does the door.
for await (const line of console) {
  if (!line) break; // bun ends its input with an empty line
  for (const visitor of visitors) visitor.write(line + "\n");
}
process.exit();
