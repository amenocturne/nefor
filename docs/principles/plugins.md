# Plugins

## Make the plugin useful on its own

A plugin declares its inputs, outputs, settings, environment and lifecycle.
It can be Lua alone or use a separate program. Neither form should require
a particular neighbor, startup order or application vocabulary.

Could another application use the plugin without impersonating its neighbors?

## Keep the relationship outside the endpoints

If two plugins speak different languages, give translation one visible home
in the composition. The same goes for routing and policy. Neither plugin
should need editing when the other is replaced.
