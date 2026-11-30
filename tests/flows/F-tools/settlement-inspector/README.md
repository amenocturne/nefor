# Settlement inspector smoke

**F-tools-07:** Run the stock TUI with the real engine bus and the offline
mock provider subprocess. Four 30,000-byte reads fit individually but exceed
one continuation's shared budget. The mock verifies that all four arrive in
order with retained head and tail text and an omission marker, then removes
the source files before returning the answer. Open the completed workflow's
node details and verify the first result's head, full omission marker (the
same one checked by the mock), and tail. The marker also says there is no
persisted full-output path for this read.

The wide viewport, compact Unicode filler, and batch of 18 Page Down presses
keep the first omission marker and both sentinels visible together. This is
terminal smoke evidence, not a byte comparison of the wrapped output. The
production popup fixture used by `starter_mag_kernel_tool_truncation_parity`
compares whole widget strings before wrapping. Separately,
`fresh_resume_reconstructs_exact_tool_result_bytes` compares serialized live
and resumed provider bytes. The smoke does not inventory other runtime files or claim that no
other MAG artifact holds the payload.
