# The bus and its processes

What a config can rely on when it sends a message or runs a program. The functions are listed
in [`lua/meta/nefor.lua`](../lua/meta/nefor.lua), and the lines between the engine and the
Lua executor in [`engine/README.md`](../engine/README.md).

Two programs run a config. The engine starts processes, carries their lines and orders the bus.
It never looks into a line, and knows nothing of Lua or sessions. The Lua executor
is the first process it starts, and runs `init.lua`.

## The bus

The bus is a list of lines in the executor's memory. It is gone when the engine ends; what
should stay is written by the config ([sessions](#saved-sessions)).

- Everyone who listens gets the entries in the same order, the sender too. What a sender
  adds as `target` is stored with the entry and changes nothing about who gets it.
- `on_event` and `on_entry` give entries appended after the call. With a start position,
  `on_entry` begins there and then goes on with new ones, without a gap or a repetition.
- `send` returning means that the entry is on the bus. It doesn't mean that anybody has read it.
- An entry is one line. One line feed at its end is dropped; one inside is refused, so that no
  half of a message ever arrives as a message. There is no limit on its size.

Between nefor's libraries an entry is a JSON object, `{ type = "event", from, ts, body }`,
and `body.kind` names the message. `core.envelope` writes it and `core.event` reads it.
`on_event` looks at `body.kind`, so it needs this form; `on_entry` doesn't.

## Processes

- `nefor.spawn` starts `command[1]` with the rest as arguments. There is no shell. The process
  gets nefor's working directory and environment, with `NEFOR_CONFIG_DIR` and
  `NEFOR_DATA_DIR` as they were resolved.
- What it writes goes to the config that started it, and never to the bus by itself. Lines end
  at a line feed; a carriage return is part of the line. A last line without a line feed
  arrives too, and an empty line is an empty string.
- `on_exit` comes after the last line of both outputs. An exit ends nothing else.
- A write is queued. The queue has no limit: a process that reads slowly is never cut off, and
  the engine logs how far behind it is. If the process dies, what it hasn't read is lost, and
  nothing says how much that was.
- Output that isn't UTF-8 closes the stdin of the process, because its lines can't be trusted
  any more.

## Errors in the config

An error in a function that nefor calls is logged with its traceback and put on the bus as
`actor.handler_failed { message }` from `lua-executor`. The next function runs as if nothing
had happened. The message says that there is a bug, not whose request it broke, so a part that
others wait for should catch what can go wrong and answer them. An error while handling
this message is only logged.

For an actor that is started with `core.actor`, [`nefor.unanswered`](../lua/nefor/unanswered.lua)
does that when the error comes while it handles a tool call, a file or a command, or a request
to a provider: who asked gets the error as the answer. It doesn't know what a later callback of
the actor was about, such as one of a timer or a process.

## Stopping

nefor ends when the config calls `nefor.engine.exit(code)`, or when the Lua executor ends.
Processes are not killed then. Their stdin ends, and a process is expected to stop at that.
Each process leads a process group of its own, and `child:kill()` ends the whole group.

## Saved sessions

[`libs.sessions`](../lua/libs/sessions/init.lua) writes the entries of the bus to a file, and
reads the file when the session is opened again. The old entries are not put on the bus: an
old "run this command" must not run it again. An actor that has to know the past has a second
function for it:

- `read_old(rows, saved_count)` is called once, before anything else, with the saved entries
  and those already on the bus. The first `saved_count` are the saved ones. It may only
  rebuild what the actor remembers: no messages, no tools.
- `receive_msg(entry)` gets everything that comes after.

`sessions.session_start` says that a session is open, new or old, and
`sessions.transition_failed` that it couldn't be opened. One engine runs one session; the
example agent starts a new engine to switch to another.
