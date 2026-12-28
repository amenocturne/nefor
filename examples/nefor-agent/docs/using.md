# Using the agent

Type a message and press `Enter`; `Shift+Enter` makes a new line. `/help`, or `?` in an empty
prompt, lists all keys, and typing `/` lists the commands.

- **`@path`** puts a text file into your message, or the beginning of a long one
  (`mentioned_file_bytes` in the settings). `Tab` completes the path, which is relative to the
  folder nefor was started in.
- **Pictures** from the clipboard are pasted with `Ctrl+V`: nefor saves the picture and
  writes its path into the prompt, and an agent looks at it with `read_image`. Where they go is
  `pasted_images_folder` in the settings; `false` turns it off.
- **Selecting** text with the mouse copies it. A click on a link opens it in the browser.
- **`Ctrl+O`** shows what a tool was given and what it answered, and the model's reasoning.
  `/raw N` shows the raw data of one call.

What you send while the agent works waits until its turn is over. `Esc` hands it over
earlier, after the model's current answer. `Esc Esc` or `/stop` ends the lead's turn and gives
you the text back. Check what an interrupted tool did before trying it again. A workflow
that has started continues, even if its receipt hasn't arrived. A third `Esc` stops those
workflows too. In an idle chat, `Esc Esc` lets you go back to
an earlier message, change it and continue from there. Another model or effort and `/compact`
wait for the end of the turn too, and count before the messages that wait.

The bottom line shows the model, the permission mode and how full the model's context is.
`/usage` shows what is left of a ChatGPT plan, and what a session has cost where the
provider says so.

## Workflows

The agent you talk to is the lead. It reads files itself and gives most other work to
workflows: small programs in MAG that run commands and other agents. It gets the result when
the workflow is done, and you can go on talking to it meanwhile. An agent in a workflow can
start workflows of its own.

The Workflows sidebar starts open. `Ctrl+B` hides it or shows it again. Press `Tab` to
move there and use `↑` and `↓` to select a row. Press `Space` on a workflow to follow its
activity or on a step to see what it received and returned. Press `q` to close the
inspector and `Tab` to return to the prompt. To stop a running workflow, select it
and press `x`.

The sources of the workflows are kept with the session, in `<session id>/mag/` of the sessions
folder: `lead/` has those of the lead, `runs/` those of other agents.
[Nefor MAG in Five Minutes](../../../plugins/mag/docs/workflows/00.%20Nefor%20MAG%20in%20Five%20Minutes.md)
shows how to go from a shell command to a workflow. Ask the lead to use
`mag-inspect` to see what it can import or to evaluate a MAG file without
running its workflow.

For a worked example, [ask the lead to run the review loop](../mag/review/README.md#run-with-the-example-agent)
with your task and check command. The [annotated workflow](../mag/lib/review/inferred.mag)
shows why an objection and a failing check spend the same retry budget.

## Sessions

Everything is saved while you talk. `/new` starts a session and `/resume` opens an earlier
one, as does `nefor resume`. Opening a session repeats nothing: no tool or model is called again,
and a workflow that ran when nefor closed is not continued. A prompt that the model hadn't read
yet is back in the input.

A session is one file, `<session id>.jsonl`, in `sessions/` of the data folder or in
`sessions_folder` of the settings. To back up a session with the sources of its workflows,
copy the folder `<session id>/` too.

`/compact` lets the model shorten the conversation when its context gets full. The chat
keeps the whole text.

## When something is wrong

- A start that stops prints the reason. `invalid_setting` names the setting and where it was
  set; to rule out `config/local.lua`, move it away.
- `<data folder>/logs/` has `nefor.log`, with errors of nefor and of the config, and
  `programs.log`, with what the programs of the agent complained about.
- `nefor exec` can't ask you anything, so it refuses what `/safe` would ask about.
