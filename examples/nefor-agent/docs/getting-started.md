# Getting started

After [installing Nefor](installation.md), run `nefor --config /path/to/nefor-agent`. Type a message to try the built-in mock provider. It gives scripted responses, not live model answers.

For one noninteractive mock turn:

```sh
nefor --config /path/to/nefor-agent exec --one-shot 'Hello'
```

Add `--json` to stream events as JSON lines. Headless runs default to `auto`; `safe` requires manual approvals and is rejected. To install packages without starting a chat, pass `--prepare-packages`.

## Customize the copied composition

See [Configuration](customization.md) for local defaults, prompts, and skills.
