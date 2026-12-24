/**
 * Runs a shell command in a terminal of its own, using the `script` program that macOS and Linux ship.
 * What is written to its stdin is typed there; `cat` is between them because `script` on macOS refuses
 * the socket Bun gives a child as its stdin.
 */
export function inTerminal(command: string) {
  const script = process.platform === "darwin"
    ? 'script -q /dev/null sh -c "$1"'
    : 'script -qec "$1" /dev/null';
  return ["sh", "-c", `cat | ${script}`, "sh", command];
}
