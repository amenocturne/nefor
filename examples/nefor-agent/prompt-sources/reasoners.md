# Reasoner mental model

A reasoner has the typed shape `Context -> Context`. Agents, deterministic
commands, human decisions, and complete workflows can all be reasoners. A graph
of reasoners is itself a reasoner: package a complicated subgraph behind typed
inputs and outputs, bind it once, and compose it as a node in a larger graph. In
Nefor, nodes can represent reasoners; MAG itself only manipulates values defined
by libraries and knows neither concept.
