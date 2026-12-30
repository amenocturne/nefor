# The Last Laugh

The bar has a parrot, a diary and a small problem at the door.

Run the first five from the nefor checkout. Each is a config of its own.
Start with its `init.lua` and follow the comments. The agents follow scripts
so you can try the whole story without a model account.

## 1. Who hears what?

```sh
just run-example 01-room
```

In another terminal, run `nc -U /tmp/room.sock` and say something.
The parrot repeats it louder. Close the room with Ctrl+C and open it again.
Who remembered what you said?

Look at [the list of guests](01-room/init.lua). The diary is one more program
listening to the room. It writes to `/tmp/room-diary.jsonl`, so stick to
things you'd say in public.

## 2. Who gets in?

```sh
just run-example 02-doorman password
```

Knock with `nc -U /tmp/door.sock` in another terminal. Say `swordfish`.
Now say `swordfishing`. The door opens both times.

Stop it with Ctrl+C and run `just run-example 02-doorman you`. Take the
doorman's post in a second terminal with `nc -U /tmp/doorman.sock`.
Then knock from a third terminal with `nc -U /tmp/door.sock` and say
something. In the second terminal, reply `yes` or `no`. The same
[door](02-doorman/init.lua) now asks a person. There's also
[a model](02-doorman/doormen/model.lua) if you have one running locally.

## 3. Who checks the fix?

```sh
just run-example 03-workshop
```

An implementer proposes a rule. A reviewer approves it. A visitor proves
them both wrong. Read [the graph](03-workshop/main.mag) to see how
the failure gets back to the implementer. This is MAG, a language we use
here to write down the order of work. [Take over the review](03-workshop/README.md)
and see how much authority you really have.

## 4. Who writes the graph?

```sh
just run-example 04-manager repair
just run-example 04-manager diary
```

Give [the manager](04-manager/README.md) a job. For `repair`, the manager
writes a MAG program that tests a replacement rule in the workshop.
For `diary`, it hires another agent like itself to read a sample guest book.
Only the conclusion comes back. The live door and diary stay untouched.

## 5. Who can change the manager?

```sh
just run-example 05-supervisor
```

The bar is spending too much on consultants. The manager proposes a limit
on how many model calls the whole team can make. Follow [the proposal](05-supervisor/README.md)
and decide, as the owner, whether to let the manager change its own workflow.

## 6. Who owns the place?

[A word from the developer of nefor.](06-your-turn/README.md)

## The coding agent

For a full-size config, see [nefor-agent](nefor-agent/README.md).

## Principles

**Let the config tell the story.** Start at `init.lua`. Show what gets
installed, which components start and how they connect. Keep editable choices
together, apart from their implementation. Make policy choices—such as limits,
routing, approvals and persistence—visible instead of hiding them in search
paths, import order or automatic registration.

**Compose, don't inherit.** Each config builds its own application by importing
focused mechanisms directly. Moving an example's entire assembly behind a
library call still leaves the library making the decisions. Could you build and
run this config with all other configs and examples absent?

**Repeat decisions, not mechanisms.** Two configs can make the same choice if
either could choose differently; extract repetitive plumbing into a library.

**Pass values, not names.** Within a config, define a tool, message type or
package once and pass the value where needed instead of repeating its name.
Give components their settings and dependencies rather than making them search
for them.

**When a config chooses actors.** Plain Lua is enough for many programs. In
configs that use actors, each actor keeps its own state and communicates
through shared message types. Pass changes, not copies of accumulated history.
Match responses to requests explicitly rather than depending on another actor's
timing.
