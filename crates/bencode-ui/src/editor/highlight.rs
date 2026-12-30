//! The editor's colors, folds and typing rules, from [`lexer`] rather than
//! Kit's Tree-sitter: its grammars would add over 20 MB to the binary.

use std::cell::RefCell;
use std::ops::Range;
use std::rc::Rc;

use gpui::base::input::{
    AutoClosingPair, BracketPair, EditorState, FoldRange, HighlightStyleResolver, IndentationRules,
    InputEdit, InputHighlighter, InputHighlighterFactory, LanguageProvider, SyntaxContext,
    SyntaxContextProvider, language_config::LanguageConfig, set_language_provider,
};
use gpui::component::{Rope, RopeExt as _};
use gpui::{App, Context, HighlightStyle, SharedString, Window};
use regex::Regex;

use super::{
    buffer::Buffer,
    lexer::{self, Carry, Lang, Token},
    syntax,
};
use crate::theme::Syntax;

fn style(token: Token, colors: &Syntax) -> HighlightStyle {
    let color = match token {
        Token::Comment => colors.comment,
        Token::Text => colors.string,
        Token::Number => colors.number,
        Token::Keyword => colors.keyword,
        Token::Constant => colors.constant,
        Token::Function => colors.function,
        Token::Type => colors.type_name,
        Token::Property => colors.property,
        Token::Tag => colors.tag,
        Token::Attribute => colors.attribute,
        Token::Variable => colors.variable,
        Token::Punctuation => colors.punctuation,
        Token::Operator => colors.operator,
    };
    HighlightStyle {
        color: Some(color),
        ..HighlightStyle::default()
    }
}

/// Colors for a whole piece of code in `language` (Kit's name for it), as a
/// diff shows it; safe to call off the UI thread.
pub fn source_highlights(
    language: &str,
    source: &str,
    colors: &Syntax,
) -> Vec<(Range<usize>, HighlightStyle)> {
    let Some(lang) = lexer::lang(language) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut carry = Carry::Code;
    let mut start = 0;
    for text in source.split('\n') {
        carry = lexer::line(lang, text, carry, &mut |range, token| {
            out.push((start + range.start..start + range.end, style(token, colors)));
        });
        start += text.len() + 1;
    }
    out
}

/// Reads a document's lines with `colors`; made anew when the theme changes.
pub(super) fn factory(colors: Syntax) -> InputHighlighterFactory {
    Rc::new(move |language| {
        let lang = lexer::lang(&language.to_lowercase())?;
        Some(Box::new(Highlighter {
            lang,
            name: language.to_owned().into(),
            colors: colors.clone(),
            text: Rope::new(),
            carries: Vec::new(),
        }))
    })
}

struct Highlighter {
    lang: &'static Lang,
    name: SharedString,
    colors: Syntax,
    /// Shares the editor's storage.
    text: Rope,
    /// What each line inherits.
    carries: Vec<Carry>,
}

impl Highlighter {
    fn read_all(&mut self) {
        self.carries.clear();
        let mut carry = Carry::Code;
        for line in self.text.to_string().split('\n') {
            self.carries.push(carry);
            carry = lexer::carry(self.lang, line, carry);
        }
    }

    /// Re-reads from the edited line down to where nothing changes.
    fn read_edit(&mut self, edit: InputEdit) {
        let first = edit.start_position.row;
        let (old_end, new_end) = (edit.old_end_position.row, edit.new_end_position.row);
        if first > old_end || first > new_end || old_end >= self.carries.len() {
            return self.read_all();
        }
        self.carries
            .splice(first + 1..=old_end, (first..new_end).map(|_| Carry::Code));
        if self.carries.len() != self.text.lines_len() {
            return self.read_all();
        }
        for row in first..self.carries.len().saturating_sub(1) {
            let line = self.text.slice_line(row).to_string();
            let next = lexer::carry(self.lang, &line, self.carries[row]);
            if row >= new_end && self.carries[row + 1] == next {
                break;
            }
            self.carries[row + 1] = next;
        }
    }
}

impl InputHighlighter for Highlighter {
    fn language(&self) -> SharedString {
        self.name.clone()
    }

    fn update(
        &mut self,
        edit: Option<InputEdit>,
        text: &Rope,
        _folding: bool,
        _: &mut Window,
        _: &mut Context<EditorState>,
    ) {
        self.text = text.clone();
        match edit {
            Some(edit) => self.read_edit(edit),
            None => self.read_all(),
        }
    }

    fn styles(
        &self,
        range: &Range<usize>,
        _: &dyn HighlightStyleResolver,
    ) -> Vec<(Range<usize>, HighlightStyle)> {
        let end = range.end.min(self.text.len());
        let mut out = Vec::new();
        let mut at = range.start;
        if at < end {
            let rows =
                self.text.offset_to_point(range.start).row..=self.text.offset_to_point(end).row;
            for row in rows {
                let Some(carry) = self.carries.get(row) else {
                    break;
                };
                let start = self.text.line_start_offset(row);
                let line = self.text.slice_line(row).to_string();
                lexer::line(self.lang, &line, *carry, &mut |token, kind| {
                    let from = (start + token.start).max(at);
                    let to = (start + token.end).min(end);
                    if from < to {
                        if at < from {
                            out.push((at..from, HighlightStyle::default()));
                        }
                        out.push((from..to, style(kind, &self.colors)));
                        at = to;
                    }
                });
            }
        }
        if at < range.end {
            out.push((at..range.end, HighlightStyle::default()));
        }
        out
    }

    fn fold_ranges(&self, text: &Rope) -> Vec<FoldRange> {
        // Kit keeps a fold's last line in view: the closing bracket, or the
        // line below a block that has none.
        syntax::folds(&Buffer::new(text.to_string()))
            .into_iter()
            .map(|(open, last)| FoldRange::new(open, last + 1))
            .collect()
    }
}

/// Whether the caret is in code, a string or a comment, so a quote typed in
/// a comment does not gain a partner.
struct Contexts {
    lang: &'static Lang,
    read: RefCell<(Rope, Vec<Carry>)>,
}

impl SyntaxContextProvider for Contexts {
    fn context_at(&self, text: &Rope, offset: usize) -> SyntaxContext {
        let row = text.offset_to_point(offset.min(text.len())).row;
        let mut read = self.read.borrow_mut();
        if read.0 != *text {
            *read = (text.clone(), vec![Carry::Code]);
        }
        let carries = &mut read.1;
        while carries.len() <= row {
            let at = carries.len() - 1;
            let line = text.slice_line(at).to_string();
            let next = lexer::carry(self.lang, &line, carries[at]);
            carries.push(next);
        }
        let column = offset - text.line_start_offset(row);
        let line = text.slice_line(row).to_string();
        let open = |carry| match carry {
            Carry::Comment(_) => SyntaxContext::Comment,
            Carry::Text(_) | Carry::Fence => SyntaxContext::String,
            Carry::Code | Carry::Tag => SyntaxContext::Code,
        };
        if column == 0 {
            return open(carries[row]);
        }
        let mut found = SyntaxContext::Code;
        // Up to the caret: an open quote or comment ends the piece there.
        let upto = line.get(..column).unwrap_or(&line);
        let mut last = None;
        let end = lexer::line(self.lang, upto, carries[row], &mut |range, token| {
            last = Some((range, token));
        });
        if end != Carry::Code {
            return open(end);
        }
        if let Some((range, token)) = last
            && range.end == upto.len()
        {
            found = match token {
                Token::Comment if !upto.ends_with("*/") => SyntaxContext::Comment,
                // The whole line says whether the quote before the caret
                // closed the string or opened it.
                Token::Text => {
                    let mut inside = false;
                    lexer::line(self.lang, &line, carries[row], &mut |full, _| {
                        inside |= full.start == range.start && full.end > range.end;
                    });
                    let quoted = &upto[range];
                    if inside || quoted.len() == 1 || !quoted.ends_with(['"', '\'', '`']) {
                        SyntaxContext::String
                    } else {
                        SyntaxContext::Code
                    }
                }
                _ => SyntaxContext::Code,
            };
        }
        found
    }
}

/// Kit's typing rules for each language, with [`Contexts`] for its grammars.
struct Languages {
    text: Rc<LanguageConfig>,
    json: Rc<LanguageConfig>,
    python: Rc<LanguageConfig>,
    other: Rc<LanguageConfig>,
}

impl LanguageProvider for Languages {
    fn config(&self, name: &str) -> Rc<LanguageConfig> {
        match name {
            "text" => &self.text,
            "json" => &self.json,
            "python" => &self.python,
            _ => &self.other,
        }
        .clone()
    }

    fn syntax_context_provider(&self, name: &str) -> Option<Rc<dyn SyntaxContextProvider>> {
        Some(Rc::new(Contexts {
            lang: lexer::lang(name)?,
            read: RefCell::new((Rope::new(), vec![Carry::Code])),
        }))
    }
}

/// Replaces the language service Kit installs; call after `gpui::init`.
pub(crate) fn init(cx: &mut App) {
    let not_in = [SyntaxContext::String, SyntaxContext::Comment];
    let json = [("{", "}"), ("[", "]"), ("\"", "\"")]
        .map(|(open, close)| AutoClosingPair::new(open, close).not_in(not_in));
    let regex = |pattern| Regex::new(pattern).expect("a valid pattern");
    set_language_provider(
        Rc::new(Languages {
            text: Rc::new(
                LanguageConfig::default()
                    .brackets([])
                    .auto_closing_pairs([]),
            ),
            json: Rc::new(
                LanguageConfig::default()
                    .brackets([BracketPair::new("{", "}"), BracketPair::new("[", "]")])
                    .auto_closing_pairs(json),
            ),
            python: Rc::new(
                LanguageConfig::default().indentation_rules(IndentationRules::new(
                    regex(r"[\{\(\[:]\s*$"),
                    regex(r"^\s*[\}\)\]]"),
                )),
            ),
            other: Rc::default(),
        }),
        cx,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn highlighter(language: &str) -> Highlighter {
        Highlighter {
            lang: lexer::lang(language).expect("a language with colors"),
            name: language.to_owned().into(),
            colors: crate::theme::Palette::light(false).syntax,
            text: Rope::new(),
            carries: Vec::new(),
        }
    }

    #[test]
    fn edits_read_the_same_as_the_whole_file() {
        let mut live = highlighter("rust");
        live.text = Rope::from("let a = 1;\nlet b = 2;\nlet c = 3;\nlet d = 4;");
        live.read_all();
        let edits = [
            (4..5, "/* x"),
            (18..18, "\n*/\n"),
            (0..12, ""),
            (3..3, "r#\"\n\n"),
            (5..8, "\"# \n"),
            (0..6, "/*"),
        ];
        for (range, new) in edits {
            let old = live.text.clone();
            let mut text = old.clone();
            text.replace(range.clone(), new);
            live.text = text.clone();
            let end = range.start + new.len();
            live.read_edit(InputEdit {
                start_byte: range.start,
                old_end_byte: range.end,
                new_end_byte: end,
                start_position: old.offset_to_point(range.start),
                old_end_position: old.offset_to_point(range.end),
                new_end_position: text.offset_to_point(end),
            });
            let mut whole = highlighter("rust");
            whole.text = text.clone();
            whole.read_all();
            assert_eq!(live.carries, whole.carries, "after {new:?} in {text}");
        }
    }

    #[test]
    fn styles_cover_the_asked_range_in_order() {
        let mut code = highlighter("rust");
        code.text = Rope::from("fn a() {\n    /* 🌱\n x */ let é = \"b\";\n}\n");
        code.read_all();
        let theme = gpui::component::highlighter::HighlightTheme::default_light();
        let len = code.text.len();
        for start in 0..len {
            for end in start + 1..=len {
                let mut at = start;
                for (range, _) in code.styles(&(start..end), theme.as_ref()) {
                    assert_eq!(range.start, at);
                    assert!(range.end > at);
                    at = range.end;
                }
                assert_eq!(at, end);
            }
        }
    }

    #[test]
    fn folds_hide_a_block_up_to_its_closing_line() {
        let text = Rope::from("fn a() {\n    one();\n}\nfn b() {}");
        assert_eq!(
            highlighter("rust").fold_ranges(&text),
            [FoldRange::new(0, 2)]
        );
    }

    #[test]
    fn quotes_pair_in_code_but_not_in_strings_and_comments() {
        let contexts = Contexts {
            lang: lexer::lang("rust").expect("rust"),
            read: RefCell::new((Rope::new(), vec![Carry::Code])),
        };
        let text = Rope::from("let a = \"b\"; // don\n/* x\ny */ z");
        let at = |needle: &str| {
            let start = text.to_string().find(needle).expect("in the text");
            contexts.context_at(&text, start + needle.len())
        };
        assert_eq!(at("let"), SyntaxContext::Code);
        assert_eq!(at("\"b"), SyntaxContext::String);
        assert_eq!(at("\"b\""), SyntaxContext::Code);
        assert_eq!(at("// don"), SyntaxContext::Comment);
        assert_eq!(at("\ny"), SyntaxContext::Comment);
        assert_eq!(at("*/ z"), SyntaxContext::Code);
    }
}
