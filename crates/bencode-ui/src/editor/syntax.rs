use super::buffer::Buffer;
use crate::forms::{Kind, lex};

/// Each line that opens a block, and the last line the block holds, read from indentation.
pub(crate) fn folds(buffer: &Buffer) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut stack: Vec<(usize, usize)> = Vec::new();
    let mut last_non_blank: Option<usize> = None;
    for line in 0..buffer.lines() {
        if buffer.line(line).trim().is_empty() {
            continue;
        }
        let indent = buffer.indent(line);
        while let Some(&(open, open_indent)) = stack.last() {
            if indent <= open_indent {
                stack.pop();
                if let Some(end) = last_non_blank
                    && end > open
                {
                    out.push((open, end));
                }
            } else {
                break;
            }
        }
        stack.push((line, indent));
        last_non_blank = Some(line);
    }
    if let Some(end) = last_non_blank {
        while let Some((open, _)) = stack.pop() {
            if end > open {
                out.push((open, end));
            }
        }
    }
    out.sort_unstable_by_key(|(start, _)| *start);
    out
}

/// The headers of the blocks around `line`, outermost first, at most `limit` of them.
pub(crate) fn around(folds: &[(usize, usize)], line: usize, limit: usize) -> Vec<usize> {
    let mut headers: Vec<usize> = folds
        .iter()
        .filter(|(header, end)| *header < line && line <= *end)
        .map(|(header, _)| *header)
        .collect();
    headers.sort_unstable();
    headers.truncate(limit);
    headers
}

/// A bracket in the code and how deep it sits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Bracket {
    pub offset: usize,
    pub depth: usize,
}

fn opener(close: char) -> char {
    match close {
        ')' => '(',
        ']' => '[',
        _ => '{',
    }
}

/// Every bracket outside strings and comments; a closer takes its opener's depth.
pub(crate) fn brackets(buffer: &Buffer) -> Vec<Bracket> {
    let mut out: Vec<Bracket> = Vec::new();
    let mut open: Vec<char> = Vec::new();
    for line in 0..buffer.lines() {
        let start = buffer.line_range(line).start;
        let text = buffer.line(line);
        for (range, kind) in lex(text) {
            if kind != Kind::Mark {
                continue;
            }
            let Some(ch) = text[range.clone()].chars().next() else {
                continue;
            };
            let offset = start + range.start;
            match ch {
                '(' | '[' | '{' => {
                    open.push(ch);
                    out.push(Bracket {
                        offset,
                        depth: open.len() - 1,
                    });
                }
                ')' | ']' | '}' => {
                    if open.last() == Some(&opener(ch)) {
                        open.pop();
                    }
                    out.push(Bracket {
                        offset,
                        depth: open.len(),
                    });
                }
                _ => {}
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blocks_fold_by_indentation_and_skip_blank_lines() {
        let buffer = Buffer::new("fn a() {\n    one();\n\n    two();\n}\nfn b() {}");
        assert_eq!(folds(&buffer), [(0, 3)]);
    }

    #[test]
    fn nested_and_trailing_blank_folds_match_indentation() {
        let nested = Buffer::new("a\n  b\n    c\n\n  d\n\ne\n");
        assert_eq!(folds(&nested), [(0, 4), (1, 2)]);
        let flat = Buffer::new("one\ntwo\nthree");
        assert!(folds(&flat).is_empty());
    }

    #[test]
    fn brackets_count_depth_outside_strings_and_comments() {
        let buffer = Buffer::new("f(a[0], \"(\") // )\n{ }");
        let found = brackets(&buffer);
        let offsets: Vec<usize> = found.iter().map(|bracket| bracket.offset).collect();
        assert_eq!(
            offsets,
            [1, 3, 5, 11, 18, 20],
            "the quoted and the commented ones do not count"
        );
        let depths: Vec<usize> = found.iter().map(|bracket| bracket.depth).collect();
        assert_eq!(
            depths,
            [0, 1, 1, 0, 0, 0],
            "a closer sits as deep as its opener"
        );
    }

    #[test]
    fn the_blocks_around_a_line_come_outermost_first() {
        let folds = [(0, 4), (1, 2)];
        assert_eq!(around(&folds, 2, 3), [0, 1]);
        assert_eq!(around(&folds, 2, 1), [0]);
        assert_eq!(
            around(&folds, 0, 3),
            [0; 0],
            "a header is not inside its own block"
        );
    }
}
