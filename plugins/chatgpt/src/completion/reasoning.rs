//! A reasoning summary as a numbered list.
//!
//! The model writes `**Title**` and then some text, over and over, without a
//! line break between them. Each title becomes a numbered line and its text is
//! indented below it, while the summary still streams.

#[derive(Default)]
pub(super) struct Steps {
    /// What has arrived and could still be the start of something.
    pending: String,
    titles: usize,
    in_text: bool,
}

impl Steps {
    pub(super) fn push(&mut self, delta: &str) -> Vec<String> {
        self.pending.push_str(delta);
        self.take(false)
    }

    /// Nothing more comes: what is pending is all there is of it.
    pub(super) fn finish(&mut self) -> Vec<String> {
        self.take(true)
    }

    fn take(&mut self, all: bool) -> Vec<String> {
        let mut lines = Vec::new();
        while !self.pending.is_empty() {
            if let Some(titled) = self.pending.strip_prefix("**") {
                let (title, end) = match titled.find("**") {
                    Some(end) => (&titled[..end], end + 4),
                    None if all => (titled, self.pending.len()),
                    None => break,
                };
                let title = title.trim().to_owned();
                self.pending.drain(..end);
                lines.extend(self.title(&title));
            } else {
                let end = match self.pending.find("**") {
                    Some(start) => start,
                    // One asterisk may be half of a title's mark.
                    None if !all && self.pending.ends_with('*') => self.pending.len() - 1,
                    None => self.pending.len(),
                };
                if end == 0 {
                    break;
                }
                let text: String = self.pending.drain(..end).collect();
                lines.extend(self.text(&text));
            }
        }
        lines
    }

    fn title(&mut self, title: &str) -> Option<String> {
        if title.is_empty() {
            return None;
        }
        self.titles += 1;
        let newline = if std::mem::take(&mut self.in_text) && self.titles > 1 {
            "\n"
        } else {
            ""
        };
        Some(format!("{newline}{}. {title}\n", self.titles))
    }

    fn text(&mut self, text: &str) -> Option<String> {
        let (indent, text) = if self.in_text {
            ("", text)
        } else {
            ("   ", text.trim_start())
        };
        if text.trim().is_empty() {
            return None;
        }
        self.in_text = true;
        Some(format!("{indent}{}", text.replace('\n', "\n   ")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn titles_are_numbered_and_their_text_is_indented() {
        for (deltas, streamed, rest) in [
            (
                vec!["**Reading****Planning**I'm working\nthrough it.**Writing**"],
                "1. Reading\n2. Planning\n   I'm working\n   through it.\n3. Writing\n",
                "",
            ),
            (
                vec!["**Split", " title*", "*text"],
                "1. Split title\n   text",
                "",
            ),
            (
                vec!["**Done**text**Part"],
                "1. Done\n   text",
                "\n2. Part\n",
            ),
            (vec!["just text*"], "   just text", "*"),
            (vec![" ", "** **"], "", ""),
        ] {
            let mut steps = Steps::default();
            let lines: Vec<_> = deltas.iter().flat_map(|delta| steps.push(delta)).collect();
            assert_eq!(lines.concat(), streamed, "{deltas:?}");
            assert_eq!(steps.finish().concat(), rest, "{deltas:?}");
        }
    }
}
