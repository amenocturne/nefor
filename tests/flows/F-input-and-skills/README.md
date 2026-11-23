# Input and skills

Both frontends exercise the project skill notices, with disposable Git roots
and skill folders. Attachment expansion, prompt history, and slash-command
feedback are TUI-only because the CLI does not expose the prompt editor.

The first skills response allows 20 seconds: on the cold debug build,
compilation and starting the nested worker can consume nearly all of the
ordinary 10-second UI wait before the response is ready. The individual
notice and editor checks keep their shorter waits.
