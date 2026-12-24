/** Runs a shell command in a terminal of its own, using the `script` program that macOS and Linux ship. */
export function inTerminal(command: string) {
  return process.platform === "darwin"
    ? ["script", "-q", "/dev/null", "sh", "-c", command]
    : ["script", "-qec", command, "/dev/null"];
}
