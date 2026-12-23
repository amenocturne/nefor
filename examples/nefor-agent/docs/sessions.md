# Sessions and context

Use `/new` to start fresh, `/resume` to select a saved session, and `/compact` to request manual compaction. Earlier messages can be rewound and edited in chat. The context meter is shown to the user; the model is not told about it, unless `compaction_policy` in `config/settings.lua` has thresholds.

Session data and workflow outputs are persisted. Set `sessions_folder` in `config/settings.lua`, or `NEFOR_SESSIONS_DIR`, to keep it elsewhere. The terminal also remembers submitted input for history navigation.
