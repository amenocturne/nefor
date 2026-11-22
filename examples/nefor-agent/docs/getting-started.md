# Getting started

After [installing Nefor](installation.md), run `nefor --config /path/to/nefor-agent run`. Type a message to try the built-in mock provider. It gives scripted responses, not live model answers.

For one noninteractive mock turn:

```sh
nefor --config /path/to/nefor-agent run -- --frontend cli --mode auto --prompt 'Hello'
```

Add `--format json` for a structured result. Headless runs have no UI for manual approvals; `safe` still allows calls that do not require approval. To install the example's managed classifier without starting a chat, pass `run -- --prepare-packages`.

## Customize the copied composition

See [Configuration](customization.md) for local defaults, prompts, and skills.
