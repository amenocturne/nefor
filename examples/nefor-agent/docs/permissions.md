# Permissions

Before a tool runs, it says what it thinks of the call: it is safe, it is not sure, or it
shouldn't run. The permission mode decides what follows:

| The tool says  | `/safe`     | `/auto` | `/yolo` |
| -------------- | ----------- | ------- | ------- |
| safe           | runs        | runs    | runs    |
| not sure       | asks you    | refused | runs    |
| shouldn't run  | refused     | refused | runs    |

The chat starts in `safe` and `nefor exec` in `auto`; it can't ask, so it doesn't accept
`safe`. `/safe`, `/auto` and `/yolo` change the mode of this session, `--permission-mode` sets
it for all sessions of a start.

`A` or `Enter` permits what a question is about, and `D` or `Esc` denies it. While you type, a
question waits until you have pressed no key for a second, so that it doesn't get what you type.

An agent with the policy `ReadOnly` gets only what is safe, in every mode, `yolo` too.

A workflow is asked about once, before it starts. It is as doubtful as its most doubtful
step, and the question lists the steps that aren't safe. Then its commands run without
further questions; what the agents in it do with their tools is judged call by call.

## What counts as safe

- **Reading** files and pictures.
- **Writing** a file in the folder nefor was started in and in `write_folders` of
  `config/settings.lua`. Anywhere else it shouldn't run. Symbolic links are followed first,
  so a link doesn't get around this. An agent in a workflow can also write in its own folder,
  where it leaves an answer that has a type. That is the only place where one with the policy
  `ReadOnly` can write.
- **Commands** that `da`, a separate program, knows to be harmless: those that read, everyday
  Git including `push`, and Cargo builds. It asks a small local model about those it doesn't
  know. `config/classifier.lua` has its options; `--allow` adds a command.
- **A tool of your own** says it itself, in [`tools.lua`](../tools.lua).
