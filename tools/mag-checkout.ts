import { dirname } from "node:path";

/** The folder with MAG at the commit that Cargo fetched for the build. */
export function magCheckout(repo: string): string {
  const capture = (...command: string[]) => {
    const child = Bun.spawnSync(command, { cwd: repo, stderr: "inherit" });
    if (!child.success) throw new Error(`"${command.join(" ")}" failed`);
    return child.stdout.toString().trim();
  };
  const host = capture("rustc", "--print", "host-tuple"); // What other systems need may not be there.
  const metadata = capture("cargo", "metadata", "--format-version=1", "--locked", "--offline", "--filter-platform", host);
  const mag = JSON.parse(metadata).packages.find(({ name, source }) => name === "mag" && source);
  return dirname(mag.manifest_path);
}
