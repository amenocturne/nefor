//! Local terminal state after the wrapper has reaped a lost generation.
use crossterm::{
    cursor::{Hide, MoveTo},
    event::{Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers},
    queue,
    style::{Print, ResetColor},
    terminal::{Clear, ClearType},
};
use nefor_protocol::private_executor::{Drain, ExecutorLoss, ExecutorWait, Settlement};
use nefor_tui::{engine::Engine, error::TuiError};
use std::io::{self, Write};

pub(super) struct Request {
    pub generation: String,
    pub id: String,
    pub resume: Option<String>,
    pub mode: &'static str,
}

impl Request {
    // Use the ordinary stock startup correlation, not an old-writer handoff.
    pub(crate) fn seed(&self, engine: &mut Engine) -> Result<(), TuiError> {
        let pending = engine.lua().create_table()?;
        pending.set("request_id", self.id.as_str())?;
        pending.set(
            "operation",
            if self.resume.is_some() {
                "resume"
            } else {
                "new"
            },
        )?;
        pending.set("session_id", self.resume.as_deref())?;
        engine
            .state_table()?
            .raw_set("pending_session_transition", pending)?;
        Ok(())
    }
}

pub(super) enum Action {
    None,
    Quit,
    Open(Request),
}

pub(super) struct Parked {
    loss: ExecutorLoss,
    mode: &'static str,
    line: String,
    invalid: bool,
}

impl Parked {
    pub(crate) fn new(loss: ExecutorLoss, engine: &Engine) -> Self {
        let mode = match engine
            .state_table()
            .and_then(|state| Ok(state.raw_get::<String>("gate_mode")?))
            .as_deref()
        {
            Ok("auto") => "auto",
            Ok("yolo") => "yolo",
            _ => "safe",
        };
        Self {
            loss,
            mode,
            line: String::new(),
            invalid: false,
        }
    }

    pub(crate) fn event(&mut self, event: Event) -> Action {
        if quits(&event) {
            return Action::Quit;
        }
        if matches!(event, Event::Paste(_)) {
            self.invalid = true;
            return Action::None;
        }
        let Event::Key(KeyEvent {
            code,
            modifiers,
            kind: KeyEventKind::Press,
            ..
        }) = event
        else {
            return Action::None;
        };
        if !modifiers.difference(KeyModifiers::SHIFT).is_empty() {
            return Action::None;
        }
        match code {
            KeyCode::Esc => {
                self.line.clear();
                self.invalid = false;
            }
            KeyCode::Backspace => {
                self.line.pop();
            }
            KeyCode::Char(ch) if !ch.is_control() && self.line.len() + ch.len_utf8() <= 512 => {
                self.line.push(ch)
            }
            KeyCode::Char(_) => self.invalid = true,
            KeyCode::Enter => {
                let line = std::mem::take(&mut self.line);
                if std::mem::take(&mut self.invalid) {
                    return Action::None;
                }
                let words: Vec<_> = line.split_whitespace().collect();
                let resume = match words.as_slice() {
                    ["/quit"] => return Action::Quit,
                    ["/new"] => None,
                    ["/resume", id] if *id != "." && *id != ".." && !id.contains(['/', '\\']) => {
                        Some((*id).to_owned())
                    }
                    _ => return Action::None,
                };
                if self.loss.allows_recovery() {
                    return Action::Open(Request {
                        generation: self.loss.generation.clone(),
                        id: format!("executor-recovery-{}", self.loss.generation),
                        resume,
                        mode: self.mode,
                    });
                }
            }
            KeyCode::Left | KeyCode::Right | KeyCode::Delete | KeyCode::Home | KeyCode::End => {
                self.invalid = true
            }
            _ => {}
        }
        Action::None
    }

    pub(crate) fn paint(&self, tty: &mut impl Write) -> io::Result<()> {
        let reason = match self.loss.wait() {
            ExecutorWait::Exit(code) => format!("Lua executor lost (OS exit {code})."),
            ExecutorWait::Signal(signal) => format!("Lua executor lost (OS signal {signal})."),
            ExecutorWait::Unknown => "Lua executor lost (OS wait unknown).".into(),
        };
        let settlement = match self.loss.status.map(|status| status.settlement) {
            Some(Settlement::Unresolved) => "Tracked settlement: unresolved.",
            Some(Settlement::NoOutstanding) => "Tracked settlement: none outstanding.",
            Some(Settlement::Unknown) | None => "Tracked settlement: unknown.",
        };
        let teardown = match self.loss.status.map(|status| status.drain) {
            Some(Drain::Completed) => "Peer teardown: completed.",
            Some(Drain::Forced) => "Peer teardown: forced.",
            Some(Drain::Unknown) | None => "Peer teardown: unknown.",
        };
        // One line of what the wrapper itself saw, e.g. a relay error or a failed boot.
        let observed = self.loss.wrapper_error.as_deref().map(|error| {
            let line: String = error
                .chars()
                .map(|c| if c.is_control() { ' ' } else { c })
                .take(300)
                .collect();
            format!("Wrapper: {line}")
        });
        let recovery = if self.loss.allows_recovery() {
            "/new or /resume <session-id> (recorded history only; no retry)"
        } else {
            "Recovery unavailable for this generation."
        };
        queue!(
            tty,
            ResetColor,
            Hide,
            Clear(ClearType::All),
            MoveTo(0, 0),
            Print(reason),
            MoveTo(0, 1),
            Print(observed.unwrap_or_default()),
            MoveTo(0, 2),
            Print(teardown),
            MoveTo(0, 3),
            Print(settlement),
            MoveTo(0, 4),
            Print("Unconfirmed work and side effects may have occurred; outcomes are unknown."),
            MoveTo(0, 6),
            Print(recovery),
            MoveTo(0, 7),
            Print("/quit or Ctrl+C to exit."),
            MoveTo(0, 9),
            Print("> "),
            Print(&self.line)
        )?;
        tty.flush()
    }
}

pub(super) fn quits(event: &Event) -> bool {
    matches!(
        event,
        Event::Key(KeyEvent {
            code: KeyCode::Char('c'),
            modifiers: KeyModifiers::CONTROL,
            kind: KeyEventKind::Press,
            ..
        })
    )
}

pub(super) enum TerminalState {
    Live,
    Parked(Parked),
    Opening,
}

// Only the actual stock reducer may admit the opening. It checks request,
// producer and session correlation, including the complete resume frame.
pub(super) fn opened(engine: &Engine) -> Result<bool, TuiError> {
    let state = engine.state_table()?;
    let nil = |field| {
        state
            .raw_get::<mlua::Value>(field)
            .map(|value| value.is_nil())
    };
    Ok(nil("pending_session_transition")? && nil("resume_opening")?)
}
