use std::ops::Range;

/// Source text and where each line starts, in bytes.
#[derive(Clone, Debug)]
pub(crate) struct Buffer {
    text: String,
    starts: Vec<usize>,
}

fn starts(text: &str) -> Vec<usize> {
    std::iter::once(0)
        .chain(text.match_indices('\n').map(|(at, _)| at + 1))
        .collect()
}

impl Buffer {
    pub fn new(text: impl Into<String>) -> Self {
        let text = text.into();
        let starts = starts(&text);
        Self { text, starts }
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    /// How many lines it holds; an empty buffer holds one.
    pub fn lines(&self) -> usize {
        self.starts.len()
    }

    /// A line's bytes, without its line break.
    pub fn line_range(&self, line: usize) -> Range<usize> {
        let start = self.starts[line];
        let end = self
            .starts
            .get(line + 1)
            .map_or(self.text.len(), |next| next - 1);
        start..end
    }

    pub fn line(&self, line: usize) -> &str {
        &self.text[self.line_range(line)]
    }

    /// The line holding `offset`.
    pub fn line_of(&self, offset: usize) -> usize {
        self.starts.partition_point(|start| *start <= offset) - 1
    }

    /// An offset's line, and its column in characters.
    pub fn point(&self, offset: usize) -> (usize, usize) {
        let line = self.line_of(offset);
        let column = self.text[self.starts[line]..offset].chars().count();
        (line, column)
    }

    /// The offset at a line and column, or the nearest there is; undoes
    /// [`Self::point`].
    pub fn offset_at(&self, line: usize, column: usize) -> usize {
        let range = self.line_range(line.min(self.lines() - 1));
        let text = &self.text[range.clone()];
        range.start
            + text
                .char_indices()
                .nth(column)
                .map_or(text.len(), |(at, _)| at)
    }

    /// How far a line is indented, in characters.
    pub fn indent(&self, line: usize) -> usize {
        self.line(line)
            .chars()
            .take_while(|ch| *ch == ' ' || *ch == '\t')
            .count()
    }
}

/// What kind of run a character belongs to.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Class {
    Space,
    Word,
    Mark,
}

fn class(ch: char) -> Class {
    if ch.is_alphanumeric() || ch == '_' {
        Class::Word
    } else if ch.is_whitespace() {
        Class::Space
    } else {
        Class::Mark
    }
}

impl Buffer {
    /// The word around `offset`, or the run of marks or spaces it sits in.
    pub fn word_at(&self, offset: usize) -> Range<usize> {
        let range = self.line_range(self.line_of(offset));
        let line = &self.text[range.clone()];
        let at = offset - range.start;
        let kind = line[at..]
            .chars()
            .next()
            .or_else(|| line[..at].chars().next_back())
            .map(class);
        let Some(kind) = kind else {
            return offset..offset;
        };
        let start = line[..at]
            .char_indices()
            .rev()
            .take_while(|(_, ch)| class(*ch) == kind)
            .last()
            .map_or(at, |(ix, _)| ix);
        let end = line[at..]
            .char_indices()
            .find(|(_, ch)| class(*ch) != kind)
            .map_or(line.len(), |(ix, _)| at + ix);
        range.start + start..range.start + end
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_split_at_breaks_and_points_count_characters() {
        let buffer = Buffer::new("fn main() {\n    let π = 3.14;\n}");
        assert_eq!(buffer.lines(), 3);
        assert_eq!(buffer.line(1), "    let π = 3.14;");
        let pi = buffer.text().find('π').expect("pi");
        assert_eq!(buffer.point(pi), (1, 8));
        assert_eq!(
            buffer.point(pi + 'π'.len_utf8()),
            (1, 9),
            "a column is a character"
        );
        assert_eq!(buffer.offset_at(1, 9), pi + 'π'.len_utf8());
        assert_eq!(buffer.offset_at(1, 99), buffer.line_range(1).end);
        assert_eq!(buffer.offset_at(99, 0), buffer.line_range(2).start);
        assert_eq!(Buffer::new("").lines(), 1);
        assert_eq!(buffer.indent(1), 4);
    }

    #[test]
    fn a_word_stops_at_its_class() {
        let buffer = Buffer::new("let total = price * 2;\nnext");
        assert_eq!(buffer.word_at(6), 4..9);
        assert_eq!(buffer.word_at(10), 10..11, "a mark is its own run");
    }
}
