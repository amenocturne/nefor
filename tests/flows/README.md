# Flows

A flow uses the built example agent like a person does, in a terminal and from a command line. Its
model is a script. Nothing reaches the network, a real model or your own config.

```sh
just check flows                        # all of them
just check flows F-sessions             # one, with its parts
just check flows F-sessions/rewind      # one part
```

This builds nefor first. It needs `tui-driver`, which plays the person in the terminal, and
the classifier `da` ([Tests](../../docs/testing.md)). When something fails, the screens, logs
and sessions stay in `tmp/check-flows.*`.

| Flow | What it checks |
| --- | --- |
| `F-demo` | The demo model that comes with the example, from the first prompt to Ctrl-C. |
| `F-last-laugh` | The workshop's shared retries and nested graphs, the manager's generated programs and both clients with fake transports, and the supervisor's approval and call budget. |
| `F-startup` | Options, mistakes in the settings, signing in; an unpacked release (`installed`) and a checkout (`dev-loader`). |
| `F-plain-turn` | A question, a tool and an answer; the same with a service that speaks OpenAI's protocol (`openai`). |
| `F-input-and-skills` | Writing, completion, commands; which skills and instructions the model is told of. |
| `F-tools` | How calls and results look; their order; a tool that isn't there. |
| `F-approval` | What runs, what asks and what is refused in each permission mode, also for an agent that may only read. |
| `F-workflows` | Starting, following, correcting and ending workflows, also ones that are longer than the screen. |
| `F-busy-and-cancel` | Writing while the agent works, stopping it, and what goes on without it. |
| `F-sessions` | Resuming, going back, switching, large sessions, another provider or model. |
| `F-compaction` | Shortening a conversation; the same for an agent of a workflow, by itself (`worker`). |
| `F-status-and-errors` | The status line, failures of the provider, and bugs in an actor or in the view; what waits for an actor with a bug goes on (`actor-bugs`). |

## Writing one

A flow is a folder, and its parts are folders in it. Each has at least one of:

- `tui.json`: what the person sees and does, described below.
- `headless.sh`: Bash, run in an empty folder. Every command is a check: the first that fails ends the
  flow. `flow.sh` has helpers such as `answers`.

Beside them can be `provider.lua`, the script of the model (`mock`; without it, the
example's demo answers), and `fixture.lua`, which changes the running agent (`example-fixture.lua`).

```json
{
  "size": [120, 40],
  "run": "nefor --permission-mode yolo",
  "steps": [
    { "see": "mock-model", "within": 30 },
    { "enter": "Hello" },
    { "gone": "[thinking" },
    { "key": "CtrlC", "times": 2 },
    { "exit": 0 }
  ]
}
```

`run` is Bash, and without it `nefor` is started. `provider` names another script than `provider.lua`.
A step is one of these:

| Step | |
| --- | --- |
| `see`, `gone`, `match` | Waits until a text is on the screen, or isn't, or a regular expression matches. |
| `idle` | Waits until the screen hasn't changed for so many milliseconds. |
| `enter`, `paste`, `type` | Pastes a text and presses Enter; only pastes it; types it key by key. |
| `key` | Presses a key, such as `Tab` or `CtrlC`. |
| `resize` | Gives the terminal other columns and rows. |
| `exit` | Waits until the program ends with this code. |

A step waits up to 10 seconds, or `within` so many. `times` repeats it.

Check what a person would notice: text on the screen, output, exit codes, files. Don't look at
messages on the bus or at names inside the program, which can change without anybody noticing. Each flow has its
own home, config and folder, and several run at a time, so put independent checks into a part
of their own instead of making a long one longer.

`NEFOR_FLOW_GATE_FIRST=1 just check flows` starts the actors in another order, which must make no difference.

## By hand

The flows bring their own folders, so nothing here checks the usual ones. In a home that is
thrown away afterwards:

```sh
mkdir -p tmp && home=$(mktemp -d "$PWD/tmp/home.XXXXXX")
agent() {
    env -i PATH="$PATH" HOME="$home" CARGO_HOME="${CARGO_HOME:-$HOME/.cargo}" \
        RUSTUP_HOME="${RUSTUP_HOME:-$HOME/.rustup}" just run-example nefor-agent "$@"
}
agent --prepare-packages   # downloads da
agent exec --one-shot --permission-mode auto 'count to 3'
```

It prints `1, 2, 3`. The session and `logs/programs.log` are in
`$home/.local/share/nefor-example`, and `$home/.local/share/nefor` doesn't exist.
