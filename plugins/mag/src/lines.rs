//! What this program says: one JSON object per line.

use serde::Serialize;

/// Lines nobody has written out yet.
#[derive(Debug, Default)]
pub(crate) struct Lines(Vec<u8>);

impl Lines {
    pub(crate) fn say(&mut self, line: &impl Serialize) {
        let start = self.0.len();
        match serde_json::to_writer(&mut self.0, line) {
            Ok(()) => self.0.push(b'\n'),
            Err(error) => {
                tracing::error!(%error, "a line could not be written");
                self.0.truncate(start);
            }
        }
    }

    pub(crate) fn append(&mut self, mut other: Lines) {
        self.0.append(&mut other.0);
    }

    pub(crate) fn take(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.0)
    }
}
