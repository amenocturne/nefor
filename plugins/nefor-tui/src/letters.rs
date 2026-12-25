//! What a person takes for one letter may be several characters: `й` can be `и` and a breve.
//! This cuts text into letters and says how wide they are.
//!
//! The cursor and the borders of tables stay right only if the terminal moves on by as many
//! columns as we count. For a letter with accents and for a flag terminals agree. For other
//! emoji of several characters they don't: `👩‍💻` takes two columns in iTerm2 and four in
//! Terminal.app. So we send only what they agree on:
//!
//! - U+200D, which joins emoji, is left out. The parts stand side by side.
//! - The color of a skin is left out, and the emoji is yellow.
//! - U+FE0F, which asks for the emoji form of `⚠`, is left out.
//!
//! What is copied has them all.

use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthChar;

/// It makes one emoji of those on both sides of it.
pub(crate) const JOINER: char = '\u{200d}';

/// The letters of `text`. A joined emoji is cut into its parts, which may also stand in
/// different rows.
pub(crate) fn letters(text: &str) -> impl Iterator<Item = &str> {
    let mut rest = text;
    std::iter::from_fn(move || {
        let mut chars = rest.char_indices();
        let (_, first) = chars.next()?;
        let (end, next) = chars.next().unwrap_or((rest.len(), ' '));
        let letter = match begins_a_letter(next) && first != '\r' {
            true => &rest[..end],
            false => {
                let whole = rest.graphemes(true).next()?;
                whole.split_inclusive(JOINER).next()?
            }
        };
        rest = &rest[letter.len()..];
        Some(letter)
    })
}

/// Whether a character surely is no part of the letter before it. The common alphabets are
/// here, so that ordinary text needs no search for whole letters, which is slow.
fn begins_a_letter(ch: char) -> bool {
    matches!(ch, '\0'..='\u{2ff}' | '\u{370}'..='\u{482}' | '\u{48a}'..='\u{58f}'
        | '\u{2010}'..='\u{2027}' | '\u{2100}'..='\u{2bff}' | '\u{3400}'..='\u{9fff}')
}

/// The letters, each with the byte it begins at.
pub(crate) fn letter_indices(text: &str) -> impl Iterator<Item = (usize, &str)> {
    let mut next = 0;
    letters(text).map(move |letter| {
        let at = next;
        next += letter.len();
        (at, letter)
    })
}

pub(crate) fn text_width(text: &str) -> usize {
    letters(text).map(letter_width).sum()
}

/// Columns a letter takes.
pub(crate) fn letter_width(letter: &str) -> usize {
    drawn(letter).map(char_width).sum()
}

/// Columns a character takes: two for most emoji and East Asian characters, none for a mark.
#[inline]
pub(crate) fn char_width(ch: char) -> usize {
    ch.width().unwrap_or(0)
}

/// The characters of a letter that are sent to the terminal.
pub(crate) fn drawn(letter: &str) -> impl Iterator<Item = char> + '_ {
    let characters = letter.chars().enumerate();
    characters.filter_map(|(at, ch)| (at == 0 || !is_left_out(ch)).then_some(ch))
}

fn is_left_out(ch: char) -> bool {
    let is_skin_color = matches!(ch, '\u{1f3fb}'..='\u{1f3ff}');
    let is_invisible = matches!(ch, '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}'
        | '\u{2060}'..='\u{206f}' | '\u{fe00}'..='\u{fe0f}' | '\u{feff}'
        | '\u{e0000}'..='\u{e0fff}');
    is_skin_color || is_invisible || ch.is_control()
}
