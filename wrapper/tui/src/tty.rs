//! Taking over the terminal, and giving it back as it was.
//!
//! The terminal is opened by its own name: standard output may be redirected.

use std::fs::{File, OpenOptions};
use std::io::Write;

use crossterm::cursor::Show;
use crossterm::event::{
    DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste, EnableMouseCapture,
};
use crossterm::execute;
use crossterm::terminal::{
    disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen,
};

pub(crate) fn open_tty() -> std::io::Result<File> {
    OpenOptions::new().read(true).write(true).open("/dev/tty")
}

/// While this lives, the terminal is ours: we get each key as it is pressed,
/// and draw on a screen of our own, so that what was there before comes back
/// afterwards.
pub(crate) struct RawModeGuard {
    writer: File,
}

impl RawModeGuard {
    pub(crate) fn enter(mut writer: File) -> std::io::Result<Self> {
        enable_raw_mode()?;
        if let Err(error) = execute!(writer, EnterAlternateScreen) {
            let _ = disable_raw_mode();
            return Err(error);
        }
        // Without it the wheel scrolls the terminal's own history.
        if let Err(error) = execute!(writer, EnableMouseCapture) {
            let _ = execute!(writer, LeaveAlternateScreen);
            let _ = disable_raw_mode();
            return Err(error);
        }
        // Without it a paste comes as a key press for every character, which
        // is slow but works.
        if let Err(error) = execute!(writer, EnableBracketedPaste) {
            tracing::warn!(%error, "pastes will arrive character by character");
        }
        Ok(RawModeGuard { writer })
    }
}

impl Drop for RawModeGuard {
    fn drop(&mut self) {
        // One step that fails must not keep the others from being tried.
        let writer = &mut self.writer;
        for (step, result) in [
            ("paste mode", execute!(writer, DisableBracketedPaste)),
            ("mouse capture", execute!(writer, DisableMouseCapture)),
            ("alternate screen", execute!(writer, LeaveAlternateScreen)),
            ("hidden cursor", execute!(writer, Show)),
            ("buffered output", writer.flush()),
            ("raw mode", disable_raw_mode()),
        ] {
            if let Err(error) = result {
                tracing::error!(%error, "could not leave {step} on exit");
            }
        }
    }
}
