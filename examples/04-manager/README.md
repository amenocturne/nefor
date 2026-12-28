# The manager of the Last Laugh

In the [workshop](../03-workshop/README.md) you wrote the workflow. Who picks
the steps when a customer walks in with a different problem?

```sh
just run-example 04-manager repair
just run-example 04-manager diary
```

Leave off the last word for a conversation. Try both requests, then press
Enter on an empty line to leave. The [mock model](mock.lua) follows a script
and needs no account. Watch the program it writes and what comes back.

- **repair** calls the workshop. The reviewer objects, then approves a rule
  that still lets ‘swordfishing’ through. The visitor test catches it. The
  manager gets the rule that passed all six checks.
- **diary** puts a [sample guest book](lib/club.mag) in the hands of another
  agent. Only the conclusion returns to the manager. Change Saturday to
  Sunday in the sample and try again. The reader will name the new day.

## Follow one turn

Start in [main.mag](main.mag). The lead and the reader are both made by
[agent](lib/manager.mag). A model can answer or call its one tool,
`mag(program)`. Both carry text. The type tells `derive` which one should
go to MAG and which one should go back to the caller.

[run.lua](run.lua) remembers the conversation while the model waits.
MAG compiles the program in its own folder and runs it with a fresh set of
handlers. The result or error goes back to the model. The program can
use the workshop and start agents. The only command the workshop runs is
its own visitor test. There is no shell or file tool. Each prompt allows
32 handler calls across its graphs. This bounds the example's tool loop,
not the time or memory needed to compile a program.

## Try a model of your own

[provider.lua](provider.lua) uses the plugins built with nefor. Set
`MANAGER_MODEL` to a model that supports tools. For an OpenAI-compatible
service, set `MANAGER_PROVIDER=openai` and `OPENAI_BASE_URL` to the service
URL, with `OPENAI_API_KEY` if required. For a signed-in ChatGPT provider,
set `MANAGER_PROVIDER=chatgpt`. Run the same commands. The service receives
your messages and may receive the guest book in a worker's request. Keep
the sample fictional.
