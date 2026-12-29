//! What each piece of a source line is, for the languages the editor opens.
//! A line is read on its own plus what the lines above left open
//! ([`Carry`]), so an edit re-reads one line, not the file. Hand-written
//! because compiled grammars cost the binary megabytes per language.

use std::ops::Range;

/// What a line inherits from the lines above it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Carry {
    #[default]
    Code,
    /// Inside a block comment, this many deep.
    Comment(u8),
    /// Inside the multi-line string with this index in [`Lang::strings`].
    Text(u8),
    /// Inside a Markdown fence.
    Fence,
    /// Inside an HTML tag, after its name.
    Tag,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Token {
    Comment,
    Text,
    Number,
    Keyword,
    Constant,
    Function,
    Type,
    Property,
    Tag,
    Attribute,
    Variable,
    Punctuation,
    Operator,
}

#[derive(Debug)]
struct Quote {
    open: &'static str,
    close: &'static str,
    escapes: bool,
    multiline: bool,
}

const fn quote(open: &'static str, close: &'static str, escapes: bool, multiline: bool) -> Quote {
    Quote {
        open,
        close,
        escapes,
        multiline,
    }
}

/// How a name before a mark reads as a key.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Keys {
    None,
    /// `name:` anywhere (CSS, JSON).
    Colon,
    /// `name:` at the end of a word, before a space or the line's end (YAML).
    ColonSpace,
    /// `name =` (TOML).
    Equals,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Reader {
    Code,
    Markup,
    Markdown,
}

#[derive(Debug)]
pub(crate) struct Lang {
    reader: Reader,
    comments: &'static [&'static str],
    /// A line comment opens only where a word starts (`#` in Shell and YAML).
    word_comment: bool,
    block: Option<(&'static str, &'static str)>,
    nested: bool,
    /// Longer openers first.
    strings: &'static [Quote],
    /// Separated by spaces.
    keywords: &'static str,
    constants: &'static str,
    keys: Keys,
    any_case: bool,
    /// Characters words hold besides letters, digits and `_`.
    word_marks: &'static str,
    /// `'a` is a lifetime unless a quote closes it.
    lifetimes: bool,
    /// What **Toggle Comment** writes.
    pub marker: &'static str,
}

const DOUBLE: Quote = quote("\"", "\"", true, false);
const SINGLE: Quote = quote("'", "'", true, false);

const BASE: Lang = Lang {
    reader: Reader::Code,
    comments: &["//"],
    word_comment: false,
    block: Some(("/*", "*/")),
    nested: false,
    strings: &[DOUBLE, SINGLE, quote("`", "`", true, true)],
    keywords: "abstract as async await break case catch class const continue def default defer \
               delete do else enum export extends extern final finally fn for foreach from func \
               function goto if impl implements import in include inline instanceof interface \
               internal let match mod module mut namespace new operator override package private \
               protected protocol pub public require return sealed select static struct super \
               switch template throw throws trait try type typedef typeof union unsafe use using \
               val var virtual void volatile when where while with yield",
    constants: "false nil None null nullptr self this true undefined NULL",
    keys: Keys::None,
    any_case: false,
    word_marks: "$",
    lifetimes: false,
    marker: "//",
};
const GENERIC: Lang = BASE;
const RUST: Lang = Lang {
    nested: true,
    strings: &[
        quote("r##\"", "\"##", false, true),
        quote("r#\"", "\"#", false, true),
        quote("r\"", "\"", false, true),
        quote("\"", "\"", true, true),
    ],
    keywords: "as async await break const continue crate dyn else enum extern fn for if impl in \
               let loop match mod move mut pub ref return static struct super trait type union \
               unsafe use where while yield",
    constants: "false self Self true",
    word_marks: "",
    lifetimes: true,
    ..BASE
};
const SCRIPT: Lang = Lang {
    keywords: "abstract any as asserts async await boolean break case catch class const continue \
               debugger declare default delete do else enum export extends finally for from \
               function get if implements import in infer instanceof interface is keyof let \
               namespace never new number object of override private protected public readonly \
               return satisfies set static string super switch symbol throw try type typeof \
               unknown var void while with yield",
    constants: "false Infinity NaN null this true undefined",
    ..BASE
};
const HASH: Lang = Lang {
    comments: &["#"],
    word_comment: true,
    block: None,
    marker: "#",
    ..BASE
};
const PYTHON: Lang = Lang {
    word_comment: false,
    strings: &[
        quote("\"\"\"", "\"\"\"", true, true),
        quote("'''", "'''", true, true),
        DOUBLE,
        SINGLE,
    ],
    keywords: "and as assert async await break case class continue def del elif else except \
               finally for from global if import in is lambda match nonlocal not or pass raise \
               return try while with yield",
    constants: "cls False None self True",
    word_marks: "",
    ..HASH
};
const RUBY: Lang = Lang {
    keywords: "alias and begin break case class def do else elsif end ensure for if in module \
               next not or redo require require_relative rescue retry return super then undef \
               unless until when while yield",
    constants: "false nil self true",
    word_marks: "@$?",
    ..HASH
};
const SHELL: Lang = Lang {
    strings: &[
        quote("\"", "\"", true, true),
        quote("'", "'", false, true),
        quote("`", "`", true, true),
    ],
    keywords: "case do done elif else esac export fi for function if in local readonly return \
               select set shift source then trap unset until while",
    constants: "false true",
    word_marks: "$-",
    ..HASH
};
const YAML: Lang = Lang {
    strings: &[quote("\"", "\"", true, true), quote("'", "'", false, true)],
    keywords: "",
    constants: "false no null off on true yes False No Null Off On True Yes",
    keys: Keys::ColonSpace,
    word_marks: "-./$",
    ..HASH
};
const TOML: Lang = Lang {
    word_comment: false,
    strings: &[
        quote("\"\"\"", "\"\"\"", true, true),
        quote("'''", "'''", false, true),
        DOUBLE,
        quote("'", "'", false, false),
    ],
    keywords: "",
    constants: "false inf nan true",
    keys: Keys::Equals,
    word_marks: "-",
    ..HASH
};
const JSON: Lang = Lang {
    strings: &[DOUBLE],
    keywords: "",
    constants: "false null true",
    keys: Keys::Colon,
    ..BASE
};
const CSS: Lang = Lang {
    comments: &[],
    strings: &[DOUBLE, SINGLE],
    keywords: "@charset @container @font-face @import @include @keyframes @layer @media @mixin \
               @property @supports @use",
    constants: "auto inherit initial none unset",
    keys: Keys::Colon,
    word_marks: "-@$",
    ..BASE
};
const SQL: Lang = Lang {
    comments: &["--"],
    strings: &[
        quote("'", "'", false, true),
        quote("\"", "\"", false, false),
        quote("`", "`", false, false),
    ],
    keywords: "add all alter and as asc begin between by cascade case check column commit \
               constraint create cross database declare default delete desc distinct drop else end \
               except exists explain foreign from full function grant group having if ilike in \
               index inner insert intersect interval into is join key left like limit materialized \
               natural not offset on or order outer over partition primary procedure recursive \
               references replace returning revoke right rollback row rows schema select set table \
               temporary then to transaction trigger truncate union unique update using values \
               view when where window with",
    constants: "current_date current_timestamp false null true",
    any_case: true,
    word_marks: "",
    marker: "--",
    ..BASE
};
const HTML: Lang = Lang {
    reader: Reader::Markup,
    comments: &[],
    block: Some(("<!--", "-->")),
    strings: &[quote("\"", "\"", false, true), quote("'", "'", false, true)],
    ..BASE
};
const MARKDOWN: Lang = Lang {
    reader: Reader::Markdown,
    ..BASE
};

/// The language Kit or the file's name calls `name`; `None` for plain text.
pub(crate) fn lang(name: &str) -> Option<&'static Lang> {
    Some(match name {
        "text" | "csv" | "tsv" | "diff" | "" => return None,
        "rust" => &RUST,
        "typescript" | "tsx" | "javascript" => &SCRIPT,
        "python" => &PYTHON,
        "ruby" => &RUBY,
        "bash" | "make" | "cmake" => &SHELL,
        "yaml" => &YAML,
        "toml" => &TOML,
        "json" => &JSON,
        "css" => &CSS,
        "sql" => &SQL,
        "html" | "xml" | "svelte" | "astro" | "erb" | "ejs" => &HTML,
        "markdown" => &MARKDOWN,
        "elixir" | "graphql" => &HASH,
        _ => &GENERIC,
    })
}

/// Reads one line (without its break), giving `emit` its tokens in order,
/// and returns what the next line inherits. Spaces fall between tokens.
pub(crate) fn line(
    lang: &Lang,
    text: &str,
    carry: Carry,
    emit: &mut dyn FnMut(Range<usize>, Token),
) -> Carry {
    match lang.reader {
        Reader::Code => code(lang, text, carry, true, emit),
        Reader::Markup => markup(lang, text, carry, emit),
        Reader::Markdown => markdown(text, carry, emit),
    }
}

/// What the line below inherits, without telling the line's names apart.
pub(crate) fn carry(lang: &Lang, text: &str, carry: Carry) -> Carry {
    match lang.reader {
        Reader::Code => code(lang, text, carry, false, &mut |_, _| {}),
        _ => line(lang, text, carry, &mut |_, _| {}),
    }
}

fn is_word(ch: char, lang: &Lang) -> bool {
    ch.is_alphanumeric() || ch == '_' || lang.word_marks.contains(ch)
}

/// The end of the block comment open `depth` deep at `from`, and what is
/// still open there.
fn comment_end(lang: &Lang, text: &str, from: usize, mut depth: u8) -> (usize, Carry) {
    let Some((open, close)) = lang.block else {
        return (text.len(), Carry::Code);
    };
    let mut at = from;
    while let Some(ch) = text[at..].chars().next() {
        if text[at..].starts_with(close) {
            at += close.len();
            depth -= 1;
            if depth == 0 {
                return (at, Carry::Code);
            }
        } else if lang.nested && text[at..].starts_with(open) {
            at += open.len();
            depth = depth.saturating_add(1);
        } else {
            at += ch.len_utf8();
        }
    }
    (text.len(), Carry::Comment(depth))
}

/// The end of the string `ix` whose content starts at `from`.
fn string_end(lang: &Lang, text: &str, from: usize, ix: usize) -> (usize, Carry) {
    let quote = &lang.strings[ix];
    let mut at = from;
    while let Some(ch) = text[at..].chars().next() {
        if quote.escapes && ch == '\\' {
            at += 1;
            at += text[at..].chars().next().map_or(0, char::len_utf8);
        } else if text[at..].starts_with(quote.close) {
            return (at + quote.close.len(), Carry::Code);
        } else {
            at += ch.len_utf8();
        }
    }
    let carry = if quote.multiline {
        Carry::Text(ix as u8)
    } else {
        Carry::Code
    };
    (text.len(), carry)
}

/// What an open comment or string takes of the line, or `None` for code.
fn resume(
    lang: &Lang,
    text: &str,
    carry: Carry,
    emit: &mut dyn FnMut(Range<usize>, Token),
) -> Option<(usize, Carry)> {
    let ((end, next), token) = match carry {
        Carry::Comment(depth) => (comment_end(lang, text, 0, depth), Token::Comment),
        Carry::Text(ix) => (string_end(lang, text, 0, ix.into()), Token::Text),
        _ => return None,
    };
    if end > 0 {
        emit(0..end, token);
    }
    Some((end, next))
}

fn listed(words: &str, word: &str, any_case: bool) -> bool {
    words.split_ascii_whitespace().any(|listed| {
        if any_case {
            listed.eq_ignore_ascii_case(word)
        } else {
            listed == word
        }
    })
}

/// Whether the name ending where `rest` starts is a key.
fn is_key(keys: Keys, rest: &str) -> bool {
    match keys {
        Keys::None => false,
        Keys::Colon => rest.trim_start().starts_with(':'),
        Keys::ColonSpace => rest
            .strip_prefix(':')
            .is_some_and(|rest| rest.is_empty() || rest.starts_with(char::is_whitespace)),
        Keys::Equals => rest.trim_start().starts_with('='),
    }
}

/// The end of a character literal at `at`, when it is one and not a lifetime.
fn char_literal(text: &str, at: usize) -> Option<usize> {
    let mut chars = text[at + 1..].char_indices();
    let (_, first) = chars.next()?;
    if first == '\\' {
        chars.next()?;
        return chars
            .find(|(_, ch)| *ch == '\'')
            .map(|(ix, _)| at + 1 + ix + 1);
    }
    let (ix, next) = chars.next()?;
    (next == '\'').then_some(at + 1 + ix + 1)
}

fn code(
    lang: &Lang,
    text: &str,
    carry: Carry,
    names: bool,
    emit: &mut dyn FnMut(Range<usize>, Token),
) -> Carry {
    let mut at = 0;
    if let Some((end, next)) = resume(lang, text, carry, emit) {
        if next != Carry::Code {
            return next;
        }
        at = end;
    }
    // `fn name`, whatever follows the name.
    let mut names_function = false;
    while let Some(ch) = text[at..].chars().next() {
        let rest = &text[at..];
        if ch.is_whitespace() {
            at += ch.len_utf8();
            continue;
        }
        let word_start = !lang.word_comment
            || text[..at]
                .chars()
                .next_back()
                .is_none_or(char::is_whitespace);
        if word_start && lang.comments.iter().any(|mark| rest.starts_with(mark)) {
            emit(at..text.len(), Token::Comment);
            return Carry::Code;
        }
        if let Some((open, _)) = lang.block
            && rest.starts_with(open)
        {
            let (end, next) = comment_end(lang, text, at + open.len(), 1);
            emit(at..end, Token::Comment);
            if next != Carry::Code {
                return next;
            }
            at = end;
            continue;
        }
        if let Some(ix) = lang.strings.iter().position(|q| rest.starts_with(q.open)) {
            let (end, next) = string_end(lang, text, at + lang.strings[ix].open.len(), ix);
            let key = next == Carry::Code && is_key(lang.keys, &text[end..]);
            emit(at..end, if key { Token::Property } else { Token::Text });
            if next != Carry::Code {
                return next;
            }
            at = end;
            continue;
        }
        if ch == '\'' && lang.lifetimes {
            if let Some(end) = char_literal(text, at) {
                emit(at..end, Token::Text);
                at = end;
            } else {
                let end = at
                    + 1
                    + rest[1..]
                        .find(|ch| !is_word(ch, lang))
                        .unwrap_or(rest.len() - 1);
                emit(at..end, Token::Attribute);
                at = end;
            }
            continue;
        }
        if ch.is_ascii_digit() {
            let mut end = at;
            while let Some(ch) = text[end..].chars().next() {
                // `0..n` is a range, not a number with dots.
                let dot = ch == '.' && text[end + 1..].starts_with(|c: char| c.is_ascii_digit());
                if !(ch.is_ascii_alphanumeric() || ch == '_' || dot) {
                    break;
                }
                end += ch.len_utf8();
            }
            let key = is_key(lang.keys, &text[end..]);
            emit(at..end, if key { Token::Property } else { Token::Number });
            at = end;
            continue;
        }
        if is_word(ch, lang) {
            let end = at + rest.find(|ch| !is_word(ch, lang)).unwrap_or(rest.len());
            if !names {
                at = end;
                continue;
            }
            let (word, after) = (&text[at..end], &text[end..]);
            let token = if listed(lang.keywords, word, lang.any_case) {
                Token::Keyword
            } else if is_key(lang.keys, after) {
                Token::Property
            } else if listed(lang.constants, word, lang.any_case) {
                Token::Constant
            } else if names_function
                || after.starts_with('(')
                || (lang.lifetimes && after.starts_with('!') && !after.starts_with("!="))
            {
                Token::Function
            } else if word.starts_with(char::is_uppercase) {
                Token::Type
            } else {
                Token::Variable
            };
            names_function = matches!(word, "fn" | "def" | "func" | "function");
            emit(at..end, token);
            at = end;
            continue;
        }
        names_function = false;
        let end = at + ch.len_utf8();
        let token = if "()[]{},.;".contains(ch) {
            Token::Punctuation
        } else {
            Token::Operator
        };
        emit(at..end, token);
        at = end;
    }
    Carry::Code
}

fn markup(
    lang: &Lang,
    text: &str,
    carry: Carry,
    emit: &mut dyn FnMut(Range<usize>, Token),
) -> Carry {
    let mut at = 0;
    let mut in_tag = matches!(carry, Carry::Tag | Carry::Text(_));
    if let Some((end, next)) = resume(lang, text, carry, emit) {
        if next != Carry::Code {
            return next;
        }
        at = end;
    }
    while at < text.len() {
        let rest = &text[at..];
        if !in_tag {
            let Some(found) = rest.find('<') else { break };
            at += found;
            let rest = &text[at..];
            if rest.starts_with("<!--") {
                let (end, next) = comment_end(lang, text, at + 4, 1);
                emit(at..end, Token::Comment);
                if next != Carry::Code {
                    return next;
                }
                at = end;
                continue;
            }
            let name = at + 1 + usize::from(rest[1..].starts_with(['/', '!', '?']));
            let end = name
                + text[name..]
                    .find(|ch: char| !(ch.is_alphanumeric() || "-_:.".contains(ch)))
                    .unwrap_or(text.len() - name);
            emit(at..name, Token::Punctuation);
            if end > name {
                emit(name..end, Token::Tag);
                in_tag = true;
            }
            at = end;
            continue;
        }
        let ch = rest.chars().next().unwrap_or(' ');
        if let Some(ix) = lang.strings.iter().position(|q| rest.starts_with(q.open)) {
            let (end, next) = string_end(lang, text, at + 1, ix);
            emit(at..end, Token::Text);
            if next != Carry::Code {
                return next;
            }
            at = end;
        } else if ch == '>' {
            emit(at..at + 1, Token::Punctuation);
            in_tag = false;
            at += 1;
        } else if ch.is_alphanumeric() || "-_:@".contains(ch) {
            let end = at
                + rest
                    .find(|ch: char| !(ch.is_alphanumeric() || "-_:@.".contains(ch)))
                    .unwrap_or(rest.len());
            emit(at..end, Token::Attribute);
            at = end;
        } else {
            if !ch.is_whitespace() {
                emit(at..at + ch.len_utf8(), Token::Punctuation);
            }
            at += ch.len_utf8();
        }
    }
    if in_tag { Carry::Tag } else { Carry::Code }
}

fn markdown(text: &str, carry: Carry, emit: &mut dyn FnMut(Range<usize>, Token)) -> Carry {
    let start = text.len() - text.trim_start().len();
    let body = &text[start..];
    let fence = body.starts_with("```") || body.starts_with("~~~");
    if fence || carry == Carry::Fence {
        if !body.is_empty() {
            let token = if fence { Token::Comment } else { Token::Text };
            emit(start..text.len(), token);
        }
        return match (fence, carry) {
            (true, Carry::Fence) => Carry::Code,
            _ => Carry::Fence,
        };
    }
    let hashes = body.len() - body.trim_start_matches('#').len();
    if (1..=6).contains(&hashes) && body[hashes..].starts_with(' ') {
        emit(start..text.len(), Token::Keyword);
        return Carry::Code;
    }
    if body.starts_with('>') {
        emit(start..text.len(), Token::Comment);
        return Carry::Code;
    }
    let mut at = start;
    let digits = body.len() - body.trim_start_matches(|c: char| c.is_ascii_digit()).len();
    let mark = if body.starts_with("- ") || body.starts_with("* ") || body.starts_with("+ ") {
        1
    } else if digits > 0 && body[digits..].starts_with(". ") {
        digits + 1
    } else {
        0
    };
    if mark > 0 {
        emit(at..at + mark, Token::Operator);
        at += mark;
    }
    while let Some(found) = text[at..].find(['`', '[', '*']) {
        at += found;
        let rest = &text[at..];
        let link = || {
            let close = rest.find("](")?;
            Some((close, close + rest[close..].find(')')?))
        };
        if let Some(end) = rest.strip_prefix('`').and_then(|r| r.find('`')) {
            emit(at..at + end + 2, Token::Text);
            at += end + 2;
        } else if let Some(end) = rest.strip_prefix("**").and_then(|r| r.find("**")) {
            emit(at..at + end + 4, Token::Constant);
            at += end + 4;
        } else if rest.starts_with('[')
            && let Some((close, end)) = link()
        {
            emit(at..at + close + 1, Token::Function);
            emit(at + close + 1..at + end + 1, Token::Property);
            at += end + 1;
        } else {
            at += 1;
        }
    }
    Carry::Code
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read<'a>(name: &str, source: &'a str) -> Vec<(&'a str, Token)> {
        let lang = lang(name).expect("a language with colors");
        let mut carry = Carry::Code;
        let mut out = Vec::new();
        for text in source.split('\n') {
            let mut last = 0;
            carry = line(lang, text, carry, &mut |range, token| {
                assert!(range.start >= last && range.end > range.start, "{range:?}");
                last = range.end;
                out.push((&text[range], token));
            });
        }
        out
    }

    fn token(name: &str, source: &str, piece: &str) -> Token {
        let tokens = read(name, source);
        let found = tokens.iter().find(|(text, _)| *text == piece);
        found.unwrap_or_else(|| panic!("{piece:?} in {tokens:?}")).1
    }

    #[test]
    fn rust_tells_lifetimes_from_characters_and_nests_comments() {
        let source = "fn f<'a>(x: &'a str) -> char { 'x' }\n/* a /* b */ c */ let y = '\\'';";
        assert_eq!(token("rust", source, "'a"), Token::Attribute);
        assert_eq!(token("rust", source, "'x'"), Token::Text);
        assert_eq!(token("rust", source, "'\\''"), Token::Text);
        assert_eq!(token("rust", source, "/* a /* b */ c */"), Token::Comment);
        assert_eq!(token("rust", source, "f"), Token::Function);
        assert_eq!(token("rust", "for i in 0..10 {}", "10"), Token::Number);
        assert_eq!(token("rust", "println!(\"x\")", "println"), Token::Function);
    }

    #[test]
    fn open_strings_and_comments_reach_the_lines_below() {
        let rust = "let a = r#\"one\n// two\"#; let b = 1;";
        assert_eq!(token("rust", rust, "// two\"#"), Token::Text);
        assert_eq!(token("rust", rust, "b"), Token::Variable);
        let script = "/* one\ntwo */ const a = `x\ny`;";
        assert_eq!(token("typescript", script, "two */"), Token::Comment);
        assert_eq!(token("typescript", script, "y`"), Token::Text);
        let python = "\"\"\"doc\nimport x\n\"\"\"\nimport y";
        assert_eq!(token("python", python, "import x"), Token::Text);
        assert_eq!(token("python", python, "import"), Token::Keyword);
        // A plain quote stops at its line.
        assert_eq!(token("typescript", "'open\nlet a", "let"), Token::Keyword);
    }

    #[test]
    fn keys_read_apart_from_values() {
        assert_eq!(token("json", r#"{"a": "b"}"#, "\"a\""), Token::Property);
        assert_eq!(token("json", r#"{"a": "b"}"#, "\"b\""), Token::Text);
        let yaml = "on: push # why\nurl: http://x\ncolor: a#b";
        assert_eq!(token("yaml", yaml, "on"), Token::Property);
        assert_eq!(token("yaml", yaml, "# why"), Token::Comment);
        assert_eq!(token("yaml", yaml, "http"), Token::Variable);
        assert_eq!(token("yaml", yaml, "b"), Token::Variable);
        assert_eq!(token("toml", "opt-level = 3", "opt-level"), Token::Property);
        assert_eq!(
            token("css", "a { max-width: 3px }", "max-width"),
            Token::Property
        );
    }

    #[test]
    fn sql_and_shell_follow_their_own_rules() {
        assert_eq!(token("sql", "Select 1 -- x", "Select"), Token::Keyword);
        assert_eq!(token("sql", "Select 1 -- x", "-- x"), Token::Comment);
        assert_eq!(token("bash", "echo $HOME#x # y", "# y"), Token::Comment);
        assert_eq!(token("bash", "echo $HOME", "$HOME"), Token::Variable);
    }

    #[test]
    fn markup_and_markdown() {
        let html = "<!-- a\nb --><a href=\"x\"\n  title='y'>text</a>";
        assert_eq!(token("html", html, "b -->"), Token::Comment);
        assert_eq!(token("html", html, "a"), Token::Tag);
        assert_eq!(token("html", html, "title"), Token::Attribute);
        assert!(read("html", html).iter().all(|(text, _)| *text != "text"));
        let notes = "# Title\n```rust\nfn a() {}\n```\n- see `b` and [c](d)";
        assert_eq!(token("markdown", notes, "# Title"), Token::Keyword);
        assert_eq!(token("markdown", notes, "fn a() {}"), Token::Text);
        assert_eq!(token("markdown", notes, "`b`"), Token::Text);
        assert_eq!(token("markdown", notes, "(d)"), Token::Property);
    }

    #[test]
    fn every_language_reads_odd_text_without_panicking() {
        let odd = "🌱'\\\"\"\"Việt'''`<!--</ <é <a é=\"\\\n**[](`#\t/*🌱*/ r#\"\\🌱\n'\\\n1.é 0x1.2.\n---";
        for name in [
            "rust", "tsx", "python", "ruby", "bash", "yaml", "toml", "json", "css", "sql", "html",
            "markdown", "elixir", "go",
        ] {
            read(name, odd);
            for (at, _) in odd.char_indices() {
                read(name, &odd[at..]);
            }
        }
        assert!(lang("text").is_none());
    }
}
