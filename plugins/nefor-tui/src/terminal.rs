//! The loop that runs the terminal: lines from the config, and keys, mouse and pastes from the
//! person.

use std::io::{self, Write as _};
use std::path::Path;
use std::time::{Duration, Instant};

use crossterm::event::{Event, EventStream};
use futures::StreamExt as _;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender};
use tokio::time::sleep_until;

use crate::clipboard_image;
use crate::screen::{Request, Screen};
use crate::tty::{open_tty, RawModeGuard};

/// The least time between two frames. What comes faster is drawn together.
const FRAME_INTERVAL: Duration = Duration::from_millis(8);

/// Show what comes in until the config closes the terminal or `incoming` ends, and send what the
/// person does to `out`. Pasted images are saved in `images`. The terminal is given back as it
/// was.
pub async fn run(
    out: UnboundedSender<String>,
    mut incoming: UnboundedReceiver<Vec<u8>>,
    images: &Path,
) -> io::Result<()> {
    let mut tty = open_tty()?;
    let guard = RawModeGuard::enter(open_tty()?)?;
    let (width, height) = crossterm::terminal::size().unwrap_or((80, 24));
    let mut screen = Screen::new(width, height);
    let mut events = EventStream::new();
    let mut last_drawn = Instant::now();
    let message = loop {
        let next_frame = screen.is_changed().then_some(last_drawn + FRAME_INTERVAL);
        tokio::select! {
            line = incoming.recv() => {
                let request = line.map_or(Some(Request::Close(None)), |line| screen.show(&line));
                match request {
                    Some(Request::Close(message)) => break message,
                    Some(Request::Copy(text)) => copy(text),
                    None => {}
                }
            }
            event = events.next() => match event {
                Some(Ok(event)) => {
                    let event = paste_image(&mut screen, event, images);
                    screen.handle(event);
                }
                Some(Err(error)) => tracing::warn!(%error, "terminal event failed"),
                None => break None,
            },
            () = until(next_frame) => screen.draw(),
            () = until(screen.next_scroll()) => screen.scroll_selection(),
        }
        for input in screen.take_inputs() {
            // Nobody listens any more once the session ends.
            let _ = out.send(input);
        }
        let output = screen.take_output();
        if !output.is_empty() {
            tty.write_all(output.as_bytes())?;
            last_drawn = Instant::now();
        }
    };
    screen.draw();
    let _ = write!(tty, "{}\x1b[0m", screen.take_output());
    drop(guard);
    if let Some(message) = message {
        eprintln!("nefor: {message}");
    }
    Ok(())
}

/// Never, if there is nothing to wait for.
async fn until(time: Option<Instant>) {
    match time {
        Some(time) => sleep_until(time.into()).await,
        None => std::future::pending().await,
    }
}

fn copy(text: String) {
    let copied = arboard::Clipboard::new().and_then(|mut clipboard| clipboard.set_text(text));
    if let Err(error) = copied {
        tracing::warn!(%error, "clipboard copy failed");
    }
}

/// A key that pastes becomes a paste of the path of the image in the clipboard, if there is one
/// and a text input to take it.
fn paste_image(screen: &mut Screen, event: Event, images: &Path) -> Event {
    if !clipboard_image::is_paste_key(&event) || !screen.has_focused_input() {
        return event;
    }
    match clipboard_image::save(images) {
        Ok(Some(path)) => Event::Paste(path.to_string_lossy().into_owned()),
        Ok(None) => event,
        Err(error) => {
            tracing::warn!(%error, "clipboard image paste failed");
            event
        }
    }
}
