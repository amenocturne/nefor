# Principles

How the rules of the [manifesto](manifesto.md) look in everyday work on this repository. If the two
disagree, the manifesto is right. How code and comments are written is in
[Developing Nefor](development.md).

## Before you add something

1. Ask what breaks without it. If the answer is that somebody has to write a few lines in their config, don't
   add it.
2. If nefor can't be used without it, add the smallest thing that helps.
3. Look for something next to it that can go in the same change.

Solve the problem that is there. No options, formats or layers for one that might come.

## Where it goes

Try these from the top; the first that can do it is the right one:

1. the config that needs it,
2. a Lua library, when a second config needs it too,
3. a plugin, when it takes a program,
4. the executor, when Lua can't get at it otherwise,
5. the engine, when no process could do it.

[Architecture](architecture.md) says what belongs in each folder.

## Changing something that exists

- When a better way is found, the old one goes in the same change. No flag that keeps both, and no
  code for a format nobody writes any more.
- What is left undone is written down where people will meet it: as a limit in the documentation, or as
  a `TODO` in the code.
- Before 1.0, a minor version may break configs. The changelog then says what to write instead.

## States and errors

- A state, a kind or a reason that code acts on is one of a closed list: an enum in Rust, a table in
  Lua. Text is for people.
- If a value has a standard form, take it: SemVer, ISO 8601, UUID, URI.
- An unknown value is an error that says what it was, never a guess.

## Writing documentation

- **Start with what the reader wants to do**, and with a problem before its solution.
- **Say what is there now.** What was there before is in Git and in the changelog.
- **One place for a subject.** The others link to it. What a function or a file does is said at
  its top, and the documents point there.
- **Say what happens, not what somebody ought to do.** "A line that isn't JSON is logged and
  skipped" helps; "Plugins should write valid JSON" doesn't.
- **Say a rule plainly, and then the way around it.** "The engine doesn't restart a process. A
  config that wants that does it in `on_exit`."
- **Examples run.** Copy them from something that works, or try them.
- **A document has one kind of reader.** The [README](../README.md) lists them all. One that
  nothing links to is wrong, old, or needs a link.
