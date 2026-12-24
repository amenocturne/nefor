//! Cutting text into rows of a limited width.

use crate::desc::WrapMode;
use crate::frame::{char_width, string_width, StyledChar};

pub(crate) fn wrap_text(content: &str, width: u16, wrap: WrapMode) -> Vec<String> {
    if width == 0 {
        return vec![];
    }
    let mut out: Vec<String> = Vec::new();
    for raw_line in content.split('\n') {
        match wrap {
            WrapMode::None => {
                let truncated: String = take_columns(raw_line, width);
                out.push(truncated);
            }
            WrapMode::Ellipsis => out.push(take_columns_with_ellipsis(raw_line, width)),
            WrapMode::Tail => out.push(take_tail_columns(raw_line, width)),
            WrapMode::TailEllipsis => out.push(take_tail_columns_with_ellipsis(raw_line, width)),
            WrapMode::Char => out.extend(wrap_char(raw_line, width)),
            WrapMode::Word => out.extend(wrap_word(raw_line, width)),
        }
    }
    out
}

pub(crate) fn take_columns(s: &str, width: u16) -> String {
    let limit = width as usize;
    let mut taken = 0usize;
    let mut out = String::new();
    for ch in s.chars() {
        let w = char_width(ch);
        if taken + w > limit {
            break;
        }
        out.push(ch);
        taken += w;
    }
    out
}

pub(crate) fn take_columns_with_ellipsis(s: &str, width: u16) -> String {
    let limit = width as usize;
    if string_width(s) <= limit {
        return s.to_owned();
    }
    let ellipsis_width = char_width('…');
    if ellipsis_width > limit {
        return String::new();
    }
    let mut out = take_columns(s, (limit - ellipsis_width) as u16);
    out.push('…');
    out
}

pub(crate) fn take_tail_columns(s: &str, width: u16) -> String {
    let limit = width as usize;
    let mut taken = 0usize;
    let mut start = s.len();
    for (index, ch) in s.char_indices().rev() {
        let char_width = char_width(ch);
        if taken + char_width > limit {
            break;
        }
        start = index;
        taken += char_width;
    }
    s[start..].to_owned()
}

pub(crate) fn take_tail_columns_with_ellipsis(s: &str, width: u16) -> String {
    let limit = width as usize;
    if string_width(s) <= limit {
        return s.to_owned();
    }
    let ellipsis_width = char_width('…');
    if ellipsis_width > limit {
        return String::new();
    }
    let mut out = String::from('…');
    out.push_str(&take_tail_columns(s, (limit - ellipsis_width) as u16));
    out
}

pub(crate) fn wrap_char(line: &str, width: u16) -> Vec<String> {
    let limit = width as usize;
    let mut out: Vec<String> = Vec::new();
    let mut current = String::new();
    let mut col = 0usize;
    for ch in line.chars() {
        let w = char_width(ch);
        if col + w > limit && !current.is_empty() {
            out.push(std::mem::take(&mut current));
            col = 0;
        }
        if w > limit {
            // Single grapheme wider than the line; emit on its own row.
            if !current.is_empty() {
                out.push(std::mem::take(&mut current));
            }
            current.push(ch);
            out.push(std::mem::take(&mut current));
            col = 0;
            continue;
        }
        current.push(ch);
        col += w;
    }
    if !current.is_empty() {
        out.push(current);
    }
    out
}

pub(crate) fn wrap_word(line: &str, width: u16) -> Vec<String> {
    let limit = width as usize;
    let mut out: Vec<String> = Vec::new();
    let mut current = String::new();
    let mut col = 0usize;
    for word in split_keeping_spaces(line) {
        let ww = string_width(word);
        let is_ws = word.chars().all(char::is_whitespace);

        // Word doesn't fit on the current line — flush before deciding
        // what to do with it.
        if col > 0 && col + ww > limit {
            out.push(std::mem::take(&mut current));
            col = 0;
            if is_ws {
                // Skip pure-whitespace words at line starts so we don't
                // leave a trailing-space artefact.
                continue;
            }
        }

        // Word is wider than the line itself — char-wrap it. Runs AFTER
        // the flush so mid-line oversized words first get pushed to their
        // own line, then char-wrapped. The previous version only caught
        // oversized words that arrived with col == 0 by coincidence,
        // leaving mid-line oversized words to overflow.
        if col == 0 && ww > limit {
            for sub in wrap_char(word, width) {
                out.push(sub);
            }
            current.clear();
            col = 0;
            continue;
        }

        current.push_str(word);
        col += ww;
    }
    if !current.is_empty() {
        out.push(current);
    }
    out
}

/// Split `s` into runs that alternate whitespace and non-whitespace.
pub(crate) fn split_keeping_spaces(s: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut start = 0usize;
    let mut in_space = s.starts_with(char::is_whitespace);
    let bytes = s.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        let c = s[i..].chars().next().unwrap_or(' ');
        let cw = c.is_whitespace();
        if cw != in_space {
            out.push(&s[start..i]);
            start = i;
            in_space = cw;
        }
        i += c.len_utf8();
    }
    if start < s.len() {
        out.push(&s[start..]);
    }
    out
}

/// Wrap a styled-char run into rows of `width` cells. Honors `\n` as a
/// hard line break; otherwise uses the same word/char/none algorithm as
/// the unstyled path.
pub(crate) fn wrap_styled(
    chars: &[StyledChar],
    width: u16,
    wrap: WrapMode,
) -> Vec<Vec<StyledChar>> {
    if width == 0 {
        return Vec::new();
    }
    let limit = width as usize;
    if chars.is_empty() {
        return Vec::new();
    }
    let mut wrapped: Vec<Vec<StyledChar>> = Vec::new();
    // Split on `\n` first so wrapping operates on logical lines.
    for raw in chars.split(|c| c.ch == '\n') {
        // Empty logical lines (consecutive `\n`s) carry the markdown
        // walker's block separators. Preserve them as empty visual rows
        // so blank lines actually render between blocks — without this
        // passthrough, `wrap_styled_word`/`_char` produce zero rows for
        // empty input and the spacing collapses.
        if raw.is_empty() {
            wrapped.push(Vec::new());
            continue;
        }
        match wrap {
            WrapMode::None => wrapped.push(take_styled_columns(raw, limit)),
            WrapMode::Ellipsis => wrapped.push(take_styled_columns_with_ellipsis(raw, limit)),
            WrapMode::Tail => wrapped.push(take_styled_tail_columns(raw, limit)),
            WrapMode::TailEllipsis => {
                wrapped.push(take_styled_tail_columns_with_ellipsis(raw, limit))
            }
            WrapMode::Char => wrapped.extend(wrap_styled_char(raw, limit)),
            WrapMode::Word => wrapped.extend(wrap_styled_word(raw, limit)),
        }
    }
    wrapped
}

pub(crate) fn take_styled_columns(line: &[StyledChar], limit: usize) -> Vec<StyledChar> {
    let mut taken = 0usize;
    let mut out = Vec::new();
    for c in line {
        let w = char_width(c.ch);
        if taken + w > limit {
            break;
        }
        out.push(c.clone());
        taken += w;
    }
    out
}

pub(crate) fn take_styled_columns_with_ellipsis(
    line: &[StyledChar],
    limit: usize,
) -> Vec<StyledChar> {
    let content_width: usize = line.iter().map(|c| char_width(c.ch)).sum();
    if content_width <= limit {
        return line.to_vec();
    }
    let ellipsis_width = char_width('…');
    if ellipsis_width > limit {
        return Vec::new();
    }
    let mut out = take_styled_columns(line, limit - ellipsis_width);
    out.push(StyledChar {
        ch: '…',
        style: line.last().map(|c| c.style).unwrap_or_default(),
        link: line.last().and_then(|c| c.link.clone()),
    });
    out
}

pub(crate) fn take_styled_tail_columns(line: &[StyledChar], limit: usize) -> Vec<StyledChar> {
    let mut taken = 0usize;
    let mut start = line.len();
    for (index, c) in line.iter().enumerate().rev() {
        let width = char_width(c.ch);
        if taken + width > limit {
            break;
        }
        start = index;
        taken += width;
    }
    line[start..].to_vec()
}

pub(crate) fn take_styled_tail_columns_with_ellipsis(
    line: &[StyledChar],
    limit: usize,
) -> Vec<StyledChar> {
    let content_width: usize = line.iter().map(|c| char_width(c.ch)).sum();
    if content_width <= limit {
        return line.to_vec();
    }
    let ellipsis_width = char_width('…');
    if ellipsis_width > limit {
        return Vec::new();
    }
    let mut out = vec![StyledChar {
        ch: '…',
        style: line.first().map(|c| c.style).unwrap_or_default(),
        link: line.first().and_then(|c| c.link.clone()),
    }];
    out.extend(take_styled_tail_columns(line, limit - ellipsis_width));
    out
}

pub(crate) fn wrap_styled_char(line: &[StyledChar], limit: usize) -> Vec<Vec<StyledChar>> {
    let mut out: Vec<Vec<StyledChar>> = Vec::new();
    let mut current: Vec<StyledChar> = Vec::new();
    let mut col = 0usize;
    for c in line {
        let w = char_width(c.ch);
        if col + w > limit && !current.is_empty() {
            out.push(std::mem::take(&mut current));
            col = 0;
        }
        if w > limit {
            if !current.is_empty() {
                out.push(std::mem::take(&mut current));
            }
            current.push(c.clone());
            out.push(std::mem::take(&mut current));
            col = 0;
            continue;
        }
        current.push(c.clone());
        col += w;
    }
    if !current.is_empty() {
        out.push(current);
    }
    out
}

pub(crate) fn wrap_styled_word(line: &[StyledChar], limit: usize) -> Vec<Vec<StyledChar>> {
    let mut out: Vec<Vec<StyledChar>> = Vec::new();
    let mut current: Vec<StyledChar> = Vec::new();
    let mut col = 0usize;
    for word in split_styled_words(line) {
        let ww: usize = word.iter().map(|c| char_width(c.ch)).sum();
        let is_ws = word.iter().all(|c| c.ch.is_whitespace());

        // Word doesn't fit on the current line — flush before we decide
        // what to do with it.
        if col > 0 && col + ww > limit {
            out.push(std::mem::take(&mut current));
            col = 0;
            if is_ws {
                // Skip pure-whitespace words at line starts so we don't
                // leave a trailing-space artefact at the start of the
                // next line.
                continue;
            }
        }

        // Word is wider than the line itself — fall back to char wrap so
        // it doesn't overflow. Order matters: this check runs AFTER the
        // flush above so a long word arriving mid-line first gets pushed
        // to its own line, then char-wrapped from there. The previous
        // version only caught oversized words that started at col == 0
        // by coincidence, leaving mid-line oversized words to overflow.
        if col == 0 && ww > limit {
            for sub in wrap_styled_char(word, limit) {
                out.push(sub);
            }
            current.clear();
            col = 0;
            continue;
        }

        current.extend_from_slice(word);
        col += ww;
    }
    if !current.is_empty() {
        out.push(current);
    }
    out
}

pub(crate) fn split_styled_words(line: &[StyledChar]) -> Vec<&[StyledChar]> {
    let mut out: Vec<&[StyledChar]> = Vec::new();
    if line.is_empty() {
        return out;
    }
    let mut start = 0usize;
    let mut in_space = line[0].ch.is_whitespace();
    for (i, c) in line.iter().enumerate() {
        let cw = c.ch.is_whitespace();
        if cw != in_space {
            out.push(&line[start..i]);
            start = i;
            in_space = cw;
        }
    }
    if start < line.len() {
        out.push(&line[start..]);
    }
    out
}

#[cfg(test)]
mod tests;
