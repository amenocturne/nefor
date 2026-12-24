//! What a person takes for one letter may be several characters: `й` can be
//! `и` and a breve. This cuts text into letters and says how wide they are.
//!
//! The cursor and the borders of tables stay right only if the terminal moves
//! on by as many columns as we count. For a letter with accents and for a flag
//! terminals agree. For other emoji of several characters they don't: `👩‍💻`
//! takes two columns in iTerm2 and four in Terminal.app. So we send only what
//! they agree on:
//!
//! - U+200D, which joins emoji, is left out. The parts stand side by side.
//! - The color of a skin is left out, and the emoji is yellow.
//! - U+FE0F, which asks for the emoji form of `⚠`, is left out.
//!
//! What is copied has them all.

use std::str::CharIndices;

use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthChar;

/// It makes one emoji of those on both sides of it.
pub(crate) const JOINER: char = '\u{200d}';

pub(crate) struct Letter<'a> {
    /// Where it begins in the text.
    pub(crate) at: usize,
    pub(crate) ch: char,
    /// All its characters, if there are more than `ch`.
    pub(crate) whole: Option<&'a str>,
}

impl Letter<'_> {
    /// Columns it takes.
    pub(crate) fn width(&self) -> usize {
        self.whole.map_or_else(|| char_width(self.ch), letter_width)
    }
}

pub(crate) struct Letters<'a> {
    text: &'a str,
    next: Option<(usize, char)>,
    after_next: CharIndices<'a>,
}

/// The letters of `text`. A joined emoji is cut into its parts, which may also
/// stand in different rows.
pub(crate) fn letters(text: &str) -> Letters<'_> {
    let mut chars = text.char_indices();
    Letters {
        text,
        next: chars.next(),
        after_next: chars,
    }
}

impl<'a> Iterator for Letters<'a> {
    type Item = Letter<'a>;

    #[inline]
    fn next(&mut self) -> Option<Letter<'a>> {
        let (at, ch) = self.next?;
        self.next = self.after_next.next();
        let is_alone = self.next.is_none_or(|(_, next)| is_single(next)) || ch.is_control();
        let whole = if is_alone { None } else { self.whole(at) };
        Some(Letter { at, ch, whole })
    }
}

impl<'a> Letters<'a> {
    /// The letter at `at`, if it has more than the character already taken.
    #[cold]
    fn whole(&mut self, at: usize) -> Option<&'a str> {
        let whole = first_part(self.text[at..].graphemes(true).next()?);
        let more = whole.chars().count() - 1;
        for _ in 0..more {
            self.next = self.after_next.next();
        }
        (more > 0).then_some(whole)
    }
}

/// Whether a character is never a part of the letter before it. The common
/// alphabets are here, so that ordinary text needs no search for letters.
#[inline]
fn is_single(ch: char) -> bool {
    matches!(ch, '\0'..='\u{2ff}' | '\u{370}'..='\u{482}' | '\u{48a}'..='\u{58f}'
        | '\u{2010}'..='\u{2027}' | '\u{20a0}'..='\u{20bf}' | '\u{2100}'..='\u{2bff}'
        | '\u{3041}'..='\u{3096}' | '\u{30a0}'..='\u{30ff}' | '\u{3400}'..='\u{9fff}'
        | '\u{ac00}'..='\u{d7a3}' | '\u{1f300}'..='\u{1f3fa}' | '\u{1f400}'..='\u{1faff}')
}

fn first_part(letter: &str) -> &str {
    let end = letter.find(JOINER).map(|at| at + JOINER.len_utf8());
    end.map_or(letter, |end| &letter[..end])
}

/// Columns a character takes: two for most emoji and East Asian characters,
/// none for a mark.
#[inline]
pub(crate) fn char_width(ch: char) -> usize {
    ch.width().unwrap_or(0)
}

/// Columns a letter takes.
pub(crate) fn letter_width(letter: &str) -> usize {
    drawn(letter).map(char_width).sum()
}

pub(crate) fn text_width(text: &str) -> usize {
    letters(text).map(|letter| letter.width()).sum()
}

/// The characters of a letter that are sent to the terminal.
pub(crate) fn drawn(letter: &str) -> impl Iterator<Item = char> + '_ {
    let mut chars = letter.chars();
    let first = chars.next();
    first
        .into_iter()
        .chain(chars.filter(|ch| !is_left_out(*ch)))
}

fn is_left_out(ch: char) -> bool {
    let is_skin_color = matches!(ch, '\u{1f3fb}'..='\u{1f3ff}');
    let is_invisible = matches!(ch, '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}'
        | '\u{2060}'..='\u{206f}' | '\u{fe00}'..='\u{fe0f}' | '\u{feff}'
        | '\u{e0000}'..='\u{e0fff}');
    is_skin_color || is_invisible || ch.is_control()
}
