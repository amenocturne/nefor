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

/// The broker's observation of tracked settlement, not a result or persistence receipt.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Settlement {
    NoOutstanding,
    Unresolved,
    Unknown,
}

/// The broker's observation of the requested journal finalization, not a drain or wait result.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Persistence {
    Unknown,
    NotRequested,
    RequestedUnconfirmed,
    ConfirmedNoJournal,
    ConfirmedSynced,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Status {
    pub selected_status: Option<i32>,
    pub host_finished: bool,
    pub wait: ExecutorWait,
    pub drain: Drain,
    pub settlement: Settlement,
    pub persistence: Persistence,
}

impl Status {
    // Explicit recovery requires a valid executor wait and completed drain;
    // settlement and persistence neither grant nor substitute for that authority.
    pub fn allows_replacement(self) -> bool {
        self.drain == Drain::Completed && self.wait.observed()
    }

    // A selected status describes intent. Only the conjunction confirms it.
    pub fn confirmed_shutdown(self) -> Option<i32> {
        match self {
            Self {
                selected_status,
                host_finished: true,
                wait: ExecutorWait::Exit(0),
                drain: Drain::Completed,
                settlement: Settlement::NoOutstanding,
                persistence:
                    Persistence::NotRequested
                    | Persistence::ConfirmedNoJournal
                    | Persistence::ConfirmedSynced,
            } => selected_status,
            _ => None,
        }
    }
}

impl ExecutorWait {
    pub fn observed(self) -> bool {
        match self {
            Self::Exit(code) => (0..=255).contains(&code),
            Self::Signal(signal) => signal > 0,
            Self::Unknown => false,
        }
    }
}

/// Wrapper-to-terminal control, never a stamped connector display event.
#[doc(hidden)]
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExecutorLoss {
    pub generation: String,
    pub status: Option<Status>,
    pub can_recover: bool,
}

impl ExecutorLoss {
    pub fn wait(&self) -> ExecutorWait {
        self.status
            .map(|status| status.wait)
            .filter(|wait| wait.observed())
            .unwrap_or(ExecutorWait::Unknown)
    }

    pub fn allows_recovery(&self) -> bool {
        self.can_recover
            && !self.generation.is_empty()
            && self.status.is_some_and(Status::allows_replacement)
    }
}

#[doc(hidden)]
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TerminalControl {
    ExecutorLost(ExecutorLoss),
}
