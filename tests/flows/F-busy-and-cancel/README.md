# Busy input and interruption

TUI only: the CLI accepts one prompt and does not expose the live composer,
queued row, or Esc gesture. This scenario checks the observed lead interruption
and the queued row separately; it does not require any of the later queue
restoration, steering, or workflow cancellation behaviour.
