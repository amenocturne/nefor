//! Pasting an image. A terminal pastes only text, so on a paste key the system clipboard is
//! asked for an image. It is saved as a PNG file in the folder the config names, and the path of the file is what gets pasted.

use std::path::{Path, PathBuf};
use std::time::SystemTime;

use arboard::ImageData;
use crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers};

#[derive(Debug, thiserror::Error)]
pub(crate) enum ImageError {
    #[error("could not read the clipboard: {0}")]
    Clipboard(#[from] arboard::Error),
    #[error("could not create the directory: {0}")]
    Directory(#[from] std::io::Error),
    #[error("could not write the image: {0}")]
    Write(#[from] image::ImageError),
}

/// Ctrl+V or Command+V.
pub(crate) fn is_paste_key(event: &Event) -> bool {
    let Event::Key(KeyEvent {
        code: KeyCode::Char('v' | 'V'),
        modifiers,
        ..
    }) = event
    else {
        return false;
    };
    modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::SUPER)
        && !modifiers.contains(KeyModifiers::ALT)
}

/// Save the image in the clipboard, if there is one, and return its path.
pub(crate) fn save(directory: &Path) -> Result<Option<PathBuf>, ImageError> {
    let image = match arboard::Clipboard::new()?.get_image() {
        Ok(image) => image,
        Err(arboard::Error::ContentNotAvailable) => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    write(&image, directory).map(Some)
}

fn write(image: &ImageData<'_>, directory: &Path) -> Result<PathBuf, ImageError> {
    std::fs::create_dir_all(directory)?;
    let now = SystemTime::UNIX_EPOCH.elapsed().unwrap_or_default();
    let path = directory.join(format!("clipboard-image-{}.png", now.as_millis()));
    image::save_buffer(
        &path,
        &image.bytes,
        image.width as u32,
        image.height as u32,
        image::ColorType::Rgba8,
    )?;
    Ok(path)
}

#[cfg(test)]
mod tests;
