//! What only a whole running nefor can show: what `nefor exec` prints and the code it exits with,
//! programs that start and die, signals, a session that a second process opens again, and tools
//! that really run. The model answers from a script (nefor.rs, which has an example).

#[path = "agentic_cli_mock_e2e/agents.rs"]
mod agents;
#[path = "agentic_cli_mock_e2e/answers.rs"]
mod answers;
#[path = "agentic_cli_mock_e2e/checks.rs"]
mod checks;
#[path = "agentic_cli_mock_e2e/compaction.rs"]
mod compaction;
#[path = "agentic_cli_mock_e2e/deadline.rs"]
mod deadline;
#[path = "agentic_cli_mock_e2e/ending.rs"]
mod ending;
#[path = "../../../engine/tests/support/example_wrapper.rs"]
mod example_wrapper;
#[path = "agentic_cli_mock_e2e/images.rs"]
mod images;
#[path = "agentic_cli_mock_e2e/listening.rs"]
mod listening;
#[path = "../../../tests/mag_checkout.rs"]
mod mag_checkout;
#[path = "agentic_cli_mock_e2e/nefor.rs"]
mod nefor;
#[path = "agentic_cli_mock_e2e/reopening.rs"]
mod reopening;
#[path = "agentic_cli_mock_e2e/stock_mag.rs"]
mod stock_mag;
#[path = "agentic_cli_mock_e2e/working.rs"]
mod working;
