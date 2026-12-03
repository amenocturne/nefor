//! Unpublished broker-to-wrapper status. This is not a bus message.
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum ExecutorWait {
    Exit(i32),
    Signal(i32),
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Drain {
    Completed,
    Forced,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Status {
    pub selected_status: Option<i32>,
    pub host_finished: bool,
    pub wait: ExecutorWait,
    pub drain: Drain,
}

impl Status {
    // A selected status describes intent. Only the conjunction confirms it.
    pub fn confirmed_shutdown(self) -> Option<i32> {
        match self {
            Self {
                selected_status,
                host_finished: true,
                wait: ExecutorWait::Exit(0),
                drain: Drain::Completed,
            } => selected_status,
            _ => None,
        }
    }
}
