-- Which commands count as safe.
--
-- When a workflow runs a command, `da` is asked about it, a program that knows shell
-- commands (`da --help`). It gets these flags, and each of them allows more. A command
-- none of them allows is "unsure", and the permission mode decides what follows. Don't
-- add --interactive or --autonomous: they make that decision in da.
--
-- To allow one more command, whatever follows it, add "--allow", "just test" to `Default`.
return {
  -- For the workflows of an agent that may only read. "Unsure" is refused here in every
  -- mode, and no model is asked, so nothing gets through because it looked harmless.
  ReadOnly = {
    "--read-only",
    "--macos-only",
    "--help-bypass",
    "--git", "read",
  },
  -- For everybody else. --ml asks a small model about commands no other flag knows: it
  -- allows what it is confident is safe, and calls some dangerous. --mkdir-cwd isn't here:
  -- it allows new folders under the folder da runs in, and a command can run elsewhere.
  Default = {
    "--read-only",
    "--macos-only",
    "--help-bypass",
    "--git",   "read,add,commit,restore-staged,tag,fetch,pull,push",
    "--cargo", "local",
    "--ml",
  },
}
