// Repeats what comes through the door, louder.
for await (const line of console) {
  if (!line) break; // bun ends its input with an empty line
  const { from, text } = JSON.parse(line);
  if (from === "door") console.log(text.toUpperCase() + "!");
}
