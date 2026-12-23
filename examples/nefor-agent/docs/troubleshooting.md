# Troubleshooting

- `invalid_setting` names the file, the environment variable or the option, and the setting that is wrong. If startup reports a bad `config/local.lua`, fix the error or remove the file to return to defaults.
- Headless mode cannot respond to an approval popup. Use the interactive terminal when a turn requires manual approval.
- If package preparation fails, check connectivity to the public release host and that the configured data directory is writable.
- If a plugin is missing, check [Installation](installation.md) and [Distribution paths](distribution.md).
