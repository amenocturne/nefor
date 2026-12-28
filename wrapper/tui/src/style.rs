//! Colors and attributes of letters, and how a terminal is told about them.
//!
//! What the config leaves out is drawn without: the terminal has no looks of its own.

use std::fmt::Write as _;

use serde::Deserialize;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub(crate) struct Style {
    pub(crate) fg: Option<Color>,
    pub(crate) bg: Option<Color>,
    pub(crate) bold: bool,
    pub(crate) italic: bool,
    pub(crate) underline: bool,
    pub(crate) strikethrough: bool,
    /// Only for the cursor and for what is selected.
    #[serde(skip)]
    pub(crate) reverse: bool,
}

/// Red, green and blue, from `#rrggbb`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(try_from = "String")]
pub(crate) struct Color(u8, u8, u8);

impl TryFrom<String> for Color {
    type Error = String;

    fn try_from(text: String) -> Result<Self, String> {
        let digits = text.strip_prefix('#').filter(|digits| digits.len() == 6);
        let number = digits.and_then(|digits| u32::from_str_radix(digits, 16).ok());
        let number = number.ok_or(format!("expected a #rrggbb color, not {text:?}"))?;
        let [_, red, green, blue] = number.to_be_bytes();
        Ok(Self(red, green, blue))
    }
}

impl Style {
    /// This style with `more` laid over it.
    pub(crate) fn with(self, more: Self) -> Self {
        Self {
            fg: more.fg.or(self.fg),
            bg: more.bg.or(self.bg),
            bold: self.bold || more.bold,
            italic: self.italic || more.italic,
            underline: self.underline || more.underline,
            strikethrough: self.strikethrough || more.strikethrough,
            reverse: self.reverse || more.reverse,
        }
    }

    /// Write the escape sequence that sets this style and nothing of the one before.
    pub(crate) fn write(&self, out: &mut String) {
        out.push_str("\x1b[0");
        for (is_set, code) in [
            (self.bold, ";1"),
            (self.italic, ";3"),
            (self.underline, ";4"),
            (self.reverse, ";7"),
            (self.strikethrough, ";9"),
        ] {
            if is_set {
                out.push_str(code);
            }
        }
        for (color, code) in [(self.fg, 38), (self.bg, 48)] {
            if let Some(Color(red, green, blue)) = color {
                let _ = write!(out, ";{code};2;{red};{green};{blue}");
            }
        }
        out.push('m');
    }
}
