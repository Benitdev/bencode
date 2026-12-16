//! Markdown as the blocks MonoCode's `AgentMarkdown` (Streamdown) draws:
//! paragraphs, headings, quotes, lists and tasks, fenced code with its
//! file path, tables and rules, each with its inline styles and links.
//! Display math (`$$…$$`) becomes a `math` fence, for bencode-ui to typeset.

use std::ops::Range;

use pulldown_cmark::{Alignment, CodeBlockKind, Event, HeadingLevel, Options, Parser, Tag, TagEnd};

use crate::app::note_images::NOTE_IMAGE_PREFIX;

/// How a stretch of inline text prints.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Span {
    Strong,
    Emphasis,
    Strike,
    Code,
    /// A link and its address.
    Link(String),
}

/// Inline text and the styled stretches of it, as byte ranges.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Inline {
    pub text: String,
    pub spans: Vec<(Range<usize>, Span)>,
}

/// A fenced block: MonoCode `parseCodeFence`. A fence named after a path
/// (```` ```src/app.rs ````, or the `12:20:src/app.rs` citation form)
/// carries that path, and the language its extension gives.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Fence {
    pub language: String,
    pub path: Option<String>,
    pub start_line: Option<u64>,
    pub line_numbers: bool,
    pub code: String,
    /// Its closing fence has come: a streaming reply may still be writing
    /// it, and a diagram or formula draws only once it is whole.
    pub closed: bool,
}

impl Fence {
    /// What bencode-ui draws in place of the code: a Mermaid diagram, a formula.
    pub fn drawing(&self) -> Option<Drawing> {
        if !self.closed || self.path.is_some() {
            return None;
        }
        match self.language.to_ascii_lowercase().as_str() {
            "mermaid" => Some(Drawing::Diagram),
            "math" => Some(Drawing::Formula),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Drawing {
    Diagram,
    Formula,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Item {
    /// `Some(done)` for a task item.
    pub task: Option<bool>,
    pub blocks: Vec<Block>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Block {
    Paragraph(Inline),
    Heading(u8, Inline),
    Quote(Vec<Block>),
    Code(Fence),
    /// Numbered from `start` when ordered.
    List {
        start: Option<u64>,
        items: Vec<Item>,
    },
    Table {
        aligns: Vec<Alignment>,
        head: Vec<Inline>,
        rows: Vec<Vec<Inline>>,
    },
    Rule,
    /// One of a note's own images (`/note-assets/…`), with its alt text.
    Image {
        src: String,
        alt: String,
    },
}

enum Frame {
    Quote,
    List(Option<u64>, Vec<Item>),
    Item(Option<bool>),
}

/// A table being read: its columns' alignment, its head, its rows.
type TableParts = (Vec<Alignment>, Vec<Inline>, Vec<Vec<Inline>>);

/// Builds blocks from parser events: open containers on a stack, the
/// inline text being gathered, and the spans still open in it.
#[derive(Default)]
struct Builder {
    out: Vec<Block>,
    out_ranges: Vec<Range<usize>>,
    top_range: Option<Range<usize>>,
    stack: Vec<(Frame, Vec<Block>)>,
    inline: Inline,
    open: Vec<(usize, Span)>,
    heading: Option<u8>,
    code: Option<Fence>,
    table: Option<TableParts>,
    row: Vec<Inline>,
    in_head: bool,
    /// A note image being read: its path and where its alt text starts.
    image: Option<(String, usize)>,
    /// Depth of nested `Tag::Image` elements inside a note image's alt text.
    nested_images: usize,
    /// The next text opens the paragraph after an image: no leading space.
    after_image: bool,
}

impl Builder {
    fn note_range(&mut self, range: &Range<usize>) {
        self.top_range = Some(match &self.top_range {
            Some(prev) => prev.start.min(range.start)..prev.end.max(range.end),
            None => range.clone(),
        });
    }

    fn push(&mut self, block: Block) {
        match self.stack.last_mut() {
            Some((_, blocks)) => blocks.push(block),
            None => {
                let range = self.top_range.take().unwrap_or(0..0);
                self.out.push(block);
                self.out_ranges.push(range);
            }
        }
    }

    fn push_with_range(&mut self, block: Block, range: Range<usize>) {
        match self.stack.last_mut() {
            Some((_, blocks)) => blocks.push(block),
            None => {
                self.out.push(block);
                self.out_ranges.push(range);
            }
        }
    }

    /// Text gathered outside a paragraph (a tight list item's) becomes one.
    fn flush(&mut self) {
        if self.inline.text.trim().is_empty() {
            self.inline = Inline::default();
            return;
        }
        let mut inline = std::mem::take(&mut self.inline);
        autolink(&mut inline);
        self.push(Block::Paragraph(inline));
    }

    fn take_inline(&mut self) -> Inline {
        let mut inline = std::mem::take(&mut self.inline);
        let trimmed = inline.text.trim_end().len();
        inline.text.truncate(trimmed);
        for (range, _) in &mut inline.spans {
            range.end = range.end.min(trimmed);
            range.start = range.start.min(range.end);
        }
        inline.spans.retain(|(range, _)| !range.is_empty());
        autolink(&mut inline);
        inline
    }

    fn text(&mut self, text: &str) {
        let text = if std::mem::take(&mut self.after_image) && self.code.is_none() {
            text.trim_start()
        } else {
            text
        };
        match &mut self.code {
            Some(fence) => fence.code.push_str(text),
            None => self.inline.text.push_str(text),
        }
    }

    fn open(&mut self, span: Span) {
        self.open.push((self.inline.text.len(), span));
    }

    fn close(&mut self) {
        if let Some((start, span)) = self.open.pop() {
            let end = self.inline.text.len();
            if end > start {
                self.inline.spans.push((start..end, span));
            }
        }
    }

    fn event(&mut self, event: Event<'_>, range: Range<usize>) {
        match event {
            Event::Start(Tag::Paragraph) => {
                self.flush();
                self.note_range(&range);
            }
            Event::End(TagEnd::Paragraph) => {
                let inline = self.take_inline();
                if !inline.text.is_empty() {
                    self.push(Block::Paragraph(inline));
                } else if self.stack.is_empty() {
                    self.top_range = None;
                }
            }
            Event::Start(Tag::Heading { level, .. }) => {
                self.flush();
                self.note_range(&range);
                self.heading = Some(depth(level));
            }
            Event::End(TagEnd::Heading(_)) => {
                let inline = self.take_inline();
                let level = self.heading.take().unwrap_or(1);
                self.push(Block::Heading(level, inline));
            }
            Event::Start(Tag::BlockQuote(_)) => {
                self.flush();
                self.note_range(&range);
                self.stack.push((Frame::Quote, Vec::new()));
            }
            Event::End(TagEnd::BlockQuote(_)) => {
                self.flush();
                if let Some((Frame::Quote, blocks)) = self.stack.pop() {
                    self.push(Block::Quote(blocks));
                }
            }
            Event::Start(Tag::List(start)) => {
                self.flush();
                self.note_range(&range);
                self.stack
                    .push((Frame::List(start, Vec::new()), Vec::new()));
            }
            Event::End(TagEnd::List(_)) => {
                if let Some((Frame::List(start, items), _)) = self.stack.pop() {
                    self.push(Block::List { start, items });
                }
            }
            Event::Start(Tag::Item) => self.stack.push((Frame::Item(None), Vec::new())),
            Event::End(TagEnd::Item) => {
                self.flush();
                if let Some((Frame::Item(task), blocks)) = self.stack.pop()
                    && let Some((Frame::List(_, items), _)) = self.stack.last_mut()
                {
                    items.push(Item { task, blocks });
                }
            }
            Event::TaskListMarker(done) => {
                if let Some((Frame::Item(task), _)) = self.stack.last_mut() {
                    *task = Some(done);
                }
            }
            Event::Start(Tag::CodeBlock(kind)) => {
                self.flush();
                self.note_range(&range);
                self.code = Some(match kind {
                    CodeBlockKind::Fenced(info) => fence(&info),
                    CodeBlockKind::Indented => Fence {
                        line_numbers: true,
                        ..Fence::default()
                    },
                });
            }
            Event::End(TagEnd::CodeBlock) => {
                if let Some(mut fence) = self.code.take() {
                    let kept = fence.code.trim_end_matches(['\n', '\r']).len();
                    fence.code.truncate(kept);
                    self.push(Block::Code(fence));
                }
            }
            Event::Start(Tag::Table(aligns)) => {
                self.flush();
                self.note_range(&range);
                self.table = Some((aligns, Vec::new(), Vec::new()));
            }
            Event::End(TagEnd::Table) => {
                if let Some((aligns, head, rows)) = self.table.take() {
                    self.push(Block::Table { aligns, head, rows });
                }
            }
            Event::Start(Tag::TableHead) => self.in_head = true,
            Event::End(TagEnd::TableHead) => {
                self.in_head = false;
                let row = std::mem::take(&mut self.row);
                if let Some((_, head, _)) = &mut self.table {
                    *head = row;
                }
            }
            Event::End(TagEnd::TableRow) => {
                let row = std::mem::take(&mut self.row);
                if let Some((_, _, rows)) = &mut self.table {
                    rows.push(row);
                }
            }
            Event::End(TagEnd::TableCell) => {
                let cell = self.take_inline();
                self.row.push(cell);
            }
            Event::Start(Tag::Emphasis) => {
                self.note_range(&range);
                self.open(Span::Emphasis);
            }
            Event::Start(Tag::Strong) => {
                self.note_range(&range);
                self.open(Span::Strong);
            }
            Event::Start(Tag::Strikethrough) => {
                self.note_range(&range);
                self.open(Span::Strike);
            }
            // MonoCode `MarkdownImage` draws a note's own images; any other
            // image stays a link.
            Event::Start(Tag::Image { .. }) if self.image.is_some() => {
                self.nested_images += 1;
            }
            Event::End(TagEnd::Image) if self.nested_images > 0 => {
                self.nested_images -= 1;
            }
            Event::Start(Tag::Image { dest_url, .. })
                if dest_url.starts_with(NOTE_IMAGE_PREFIX) && self.open.is_empty() =>
            {
                self.image = Some((dest_url.to_string(), self.inline.text.len()));
            }
            Event::End(TagEnd::Image) if self.image.is_some() => {
                if let Some((src, alt_from)) = self.image.take() {
                    let alt = self.inline.text.split_off(alt_from);
                    // Discard any unclosed inline spans started inside alt text
                    // so their byte offsets can never leak into text after the image.
                    self.open.clear();
                    // The text before it is a paragraph of its own, and so
                    // is the text after.
                    let before = self.take_inline();
                    let top_start = self.top_range.as_ref().map_or(range.start, |r| r.start);
                    if !before.text.is_empty() {
                        self.push_with_range(
                            Block::Paragraph(before),
                            top_start.min(range.start)..range.start,
                        );
                    }
                    self.push_with_range(Block::Image { src, alt }, range);
                    if self.stack.is_empty() {
                        self.top_range = None;
                    }
                    self.after_image = true;
                }
            }
            Event::Start(Tag::Link { dest_url, .. })
            | Event::Start(Tag::Image { dest_url, .. }) => {
                self.note_range(&range);
                self.open(Span::Link(dest_url.to_string()));
            }
            Event::End(
                TagEnd::Emphasis
                | TagEnd::Strong
                | TagEnd::Strikethrough
                | TagEnd::Link
                | TagEnd::Image,
            ) => self.close(),
            Event::Code(code) => {
                self.note_range(&range);
                let start = self.inline.text.len();
                self.inline.text.push_str(&code);
                let end = self.inline.text.len();
                if end > start {
                    self.inline.spans.push((start..end, Span::Code));
                }
            }
            Event::Text(text) => {
                self.note_range(&range);
                self.text(&text);
            }
            Event::Html(html) | Event::InlineHtml(html) => {
                self.note_range(&range);
                self.text(&html);
            }
            Event::SoftBreak => {
                self.note_range(&range);
                self.text(" ");
            }
            Event::HardBreak => {
                self.note_range(&range);
                self.text("\n");
            }
            Event::Rule => {
                self.flush();
                self.note_range(&range);
                self.push(Block::Rule);
            }
            Event::FootnoteReference(label) => {
                self.note_range(&range);
                self.text(&format!("[{label}]"));
            }
            Event::InlineMath(math) | Event::DisplayMath(math) => {
                self.note_range(&range);
                let start = self.inline.text.len();
                self.inline.text.push_str(&math);
                let end = self.inline.text.len();
                self.inline.spans.push((start..end, Span::Code));
            }
            _ => {}
        }
    }

    fn finish(mut self) -> (Vec<Block>, Vec<Range<usize>>) {
        // A stream can stop mid-fence or mid-list; show what came.
        if let Some(fence) = self.code.take() {
            self.push(Block::Code(fence));
        }
        self.flush();
        while let Some((frame, blocks)) = self.stack.pop() {
            let block = match frame {
                Frame::Quote => Block::Quote(blocks),
                Frame::List(start, items) => Block::List { start, items },
                Frame::Item(task) => Block::List {
                    start: None,
                    items: vec![Item { task, blocks }],
                },
            };
            self.push(block);
        }
        debug_assert_eq!(self.out.len(), self.out_ranges.len());
        (self.out, self.out_ranges)
    }
}

/// Where the address starting at `at` begins after its prefix, and whether
/// that prefix is `www.` (no scheme).
fn address_prefix(text: &str, at: usize) -> Option<(usize, bool)> {
    let rest = &text.as_bytes()[at..];
    let starts = |prefix: &str| {
        rest.len() >= prefix.len() && rest[..prefix.len()].eq_ignore_ascii_case(prefix.as_bytes())
    };
    if starts("https://") {
        Some((at + 8, false))
    } else if starts("http://") {
        Some((at + 7, false))
    } else if starts("www.") {
        Some((at + 4, true))
    } else {
        None
    }
}

/// GFM's rule for where a bare address ends: closing punctuation and a
/// bracket that nothing in the address opened belong to the sentence.
fn address_len(address: &str) -> usize {
    let mut end = address.len();
    while let Some(last) = address[..end].chars().next_back() {
        let link = &address[..end];
        let unopened = |open: char, close: char| {
            last == close && link.matches(close).count() > link.matches(open).count()
        };
        if "?!.,:;*_~'\"".contains(last) || unopened('(', ')') || unopened('[', ']') {
            end -= last.len_utf8();
        } else {
            break;
        }
    }
    end
}

/// GFM autolink literals: an `http://`, `https://` or `www.` address typed
/// bare becomes a link. pulldown-cmark leaves them as text; MonoCode's
/// Streamdown links them (remark-gfm). Addresses in code or in a link stay
/// as they are, and emails stay text: nothing here opens `mailto:`.
fn autolink(inline: &mut Inline) {
    let text = inline.text.as_str();
    // Most text holds no address: one pass over its bytes settles that.
    let may_hold_one = text.contains("://")
        || text
            .as_bytes()
            .windows(4)
            .any(|word| word.eq_ignore_ascii_case(b"www."));
    if !may_hold_one {
        return;
    }
    let taken: Vec<Range<usize>> = inline
        .spans
        .iter()
        .filter(|(_, span)| matches!(span, Span::Code | Span::Link(_)))
        .map(|(range, _)| range.clone())
        .collect();
    let mut links = Vec::new();
    let mut resume = 0;
    for (at, _) in text.char_indices() {
        if at < resume || taken.iter().any(|range| range.contains(&at)) {
            continue;
        }
        let Some((domain, www)) = address_prefix(text, at) else {
            continue;
        };
        let before = text[..at].chars().next_back();
        let starts_a_word = match before {
            None => true,
            // remark-gfm: `www.` after a space or an opening mark, a scheme
            // anywhere but inside a word.
            Some(c) if www => c.is_whitespace() || "(*_[]~".contains(c),
            Some(c) => !c.is_alphanumeric(),
        };
        let has_domain = text[domain..]
            .chars()
            .next()
            .is_some_and(char::is_alphanumeric);
        if !starts_a_word || !has_domain {
            continue;
        }
        // Up to the next space, or the code or link that follows.
        let limit = taken
            .iter()
            .map(|range| range.start)
            .filter(|start| *start > at)
            .min()
            .unwrap_or(text.len());
        let stop = text[at..limit]
            .find(|c: char| c.is_whitespace() || c == '<')
            .map_or(limit, |offset| at + offset);
        let end = at + address_len(&text[at..stop]);
        if end <= domain {
            continue;
        }
        let address = &text[at..end];
        let url = if www {
            format!("http://{address}")
        } else {
            address.to_string()
        };
        links.push((at..end, Span::Link(url)));
        resume = end;
    }
    inline.spans.extend(links);
}

fn depth(level: HeadingLevel) -> u8 {
    match level {
        HeadingLevel::H1 => 1,
        HeadingLevel::H2 => 2,
        HeadingLevel::H3 => 3,
        HeadingLevel::H4 => 4,
        HeadingLevel::H5 => 5,
        HeadingLevel::H6 => 6,
    }
}

/// MonoCode `parseCodeFence` over a fence's info string.
fn fence(info: &str) -> Fence {
    let mut words = info.split_whitespace();
    let raw = words.next().unwrap_or_default();
    let meta: Vec<&str> = words.collect();
    let meta_start = meta
        .iter()
        .find_map(|word| word.strip_prefix("startLine="))
        .and_then(|n| n.parse().ok());
    let line_numbers = !meta.contains(&"noLineNumbers");
    let mut citation = raw.splitn(3, ':');
    if let (Some(start), Some(end), Some(path)) =
        (citation.next(), citation.next(), citation.next())
        && let (Ok(start), Ok(_)) = (start.parse::<u64>(), end.parse::<u64>())
        && !path.is_empty()
    {
        return Fence {
            language: language_for(path),
            path: Some(path.to_string()),
            start_line: Some(start),
            line_numbers,
            code: String::new(),
            closed: false,
        };
    }
    if raw.contains(['/', '\\']) {
        return Fence {
            language: language_for(raw),
            path: Some(raw.to_string()),
            start_line: meta_start,
            line_numbers,
            code: String::new(),
            closed: false,
        };
    }
    Fence {
        language: raw.to_string(),
        path: None,
        start_line: meta_start,
        line_numbers,
        code: String::new(),
        closed: false,
    }
}

/// The language a file's extension names (MonoCode `languageFromFileName`,
/// the common cases).
fn language_for(path: &str) -> String {
    let name = path
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(path)
        .to_lowercase();
    if name == "dockerfile" || name == "makefile" {
        return name;
    }
    let ext = name.rsplit_once('.').map_or(name.as_str(), |(_, ext)| ext);
    match ext {
        "rs" => "rust",
        "ts" | "mts" | "cts" => "typescript",
        "tsx" => "tsx",
        "js" | "mjs" | "cjs" => "javascript",
        "jsx" => "jsx",
        "py" => "python",
        "rb" => "ruby",
        "md" | "mdx" => "markdown",
        "yml" | "yaml" => "yaml",
        "sh" | "bash" | "zsh" => "bash",
        "h" | "c" => "c",
        "hpp" | "cc" | "cpp" => "cpp",
        "kt" => "kotlin",
        other => other,
    }
    .to_string()
}

/// `markdown` as blocks, GitHub flavoured (tables, tasks, strikethrough),
/// and a paragraph that is all `$$…$$` or `\[…\]` as a formula. Inline math stays
/// off: `$` is too common in replies (prices, `$HOME`) and the parser
/// would take code spans into a formula.
pub fn parse(markdown: &str) -> Vec<Block> {
    parse_with_ranges(markdown).0
}

/// Like [`parse`], also returning each top-level block's byte range in
/// `markdown` so raw-source Find matches map directly to their virtual row.
pub fn parse_with_ranges(markdown: &str) -> (Vec<Block>, Vec<Range<usize>>) {
    parse_document(markdown, false)
}

/// File previews interpret a few layout tags in table cells. Chat keeps
/// literal HTML so generated snippets remain readable and searchable.
pub(super) fn parse_preview(markdown: &str) -> Vec<Block> {
    parse_document(markdown, true).0
}

fn parse_document(markdown: &str, preview: bool) -> (Vec<Block>, Vec<Range<usize>>) {
    let options = Options::ENABLE_TABLES
        | Options::ENABLE_STRIKETHROUGH
        | Options::ENABLE_TASKLISTS
        | Options::ENABLE_FOOTNOTES;
    let mut builder = Builder::default();
    let mut in_formula = false;
    for (event, range) in Parser::new_ext(markdown, options).into_offset_iter() {
        if in_formula {
            in_formula = !matches!(event, Event::End(TagEnd::Paragraph));
            continue;
        }
        if matches!(event, Event::Start(Tag::Paragraph))
            && let Some(math) = display_math(&markdown[range.clone()])
        {
            builder.flush();
            builder.note_range(&range);
            builder.push(Block::Code(Fence {
                language: "math".into(),
                code: math.to_string(),
                closed: true,
                ..Fence::default()
            }));
            in_formula = true;
            continue;
        }
        if matches!(event, Event::End(TagEnd::CodeBlock))
            && let Some(fence) = &mut builder.code
        {
            fence.closed = closes_fence(&markdown[range.clone()]);
        }
        if preview
            && builder.table.is_some()
            && let Event::InlineHtml(html) = &event
        {
            // Only parser-recognized tags. Never evaluate attributes or touch
            // code spans, escaped text, or tags such as <div-custom>.
            let name = html
                .trim_start_matches('<')
                .trim_start_matches('/')
                .split([' ', '\t', '\n', '\r', '/', '>'])
                .next()
                .unwrap_or_default();
            if name.eq_ignore_ascii_case("br") {
                builder.event(Event::HardBreak, range);
                continue;
            }
            if name.eq_ignore_ascii_case("div") {
                if !builder.inline.text.is_empty() && !builder.inline.text.ends_with('\n') {
                    builder.event(Event::HardBreak, range);
                }
                continue;
            }
            if name.eq_ignore_ascii_case("span") {
                continue;
            }
        }
        builder.event(event, range);
    }
    builder.finish()
}

/// The formula of a paragraph written as `$$…$$` or `\[…\]` (LaTeX's
/// own, as agents often write it), as written (escapes and all); none
/// inside a quote, whose lines carry their `>`.
fn display_math(paragraph: &str) -> Option<&str> {
    let paragraph = paragraph.trim();
    let delimited = |open: &str, close: &str| {
        paragraph
            .strip_prefix(open)?
            .strip_suffix(close)
            .filter(|math| !math.contains(close))
    };
    let math = delimited("$$", "$$")
        .or_else(|| delimited("\\[", "\\]"))?
        .trim();
    (!math.is_empty() && !math.contains("\n>")).then_some(math)
}

/// Whether a fenced block's source ends with its closing fence (the
/// parser ends an unclosed one at the end of the text).
fn closes_fence(block: &str) -> bool {
    let block = block.trim_end();
    let Some((open, rest)) = block.split_once('\n') else {
        return false;
    };
    let open = open.trim_start();
    let mark = open.chars().next().filter(|c| matches!(c, '`' | '~'));
    let Some(mark) = mark else {
        return false;
    };
    let width = open.chars().take_while(|&c| c == mark).count();
    let last = rest.rsplit('\n').next().unwrap_or(rest).trim();
    last.len() >= width && last.chars().all(|c| c == mark)
}

/// The text of a `code` span when it names a file (MonoCode
/// `inlineFileName`): one word whose last part has a short extension or is
/// a known extensionless name, with any `:line` or `#L` suffix dropped.
pub fn inline_file(text: &str) -> Option<(String, Option<u64>)> {
    let text = text.trim();
    if text.is_empty() || text.len() > 240 || text.contains(char::is_whitespace) {
        return None;
    }
    let (path, line) = split_location(text);
    let name = path.rsplit(['/', '\\']).find(|part| !part.is_empty())?;
    let name_ok = name
        .chars()
        .all(|c| c.is_alphanumeric() || "_%@+().-".contains(c));
    if !name_ok || name.starts_with("..") {
        return None;
    }
    const BARE: [&str; 6] = [
        "Dockerfile",
        "Makefile",
        "LICENSE",
        "README",
        "Procfile",
        "Gemfile",
    ];
    let has_dir = path.contains(['/', '\\']);
    let ext_ok = match name.rsplit_once('.') {
        Some((stem, ext)) => {
            let shaped = !stem.is_empty()
                && (1..=12).contains(&ext.len())
                && ext.chars().next().is_some_and(|c| c.is_ascii_alphabetic())
                && ext
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '+' || c == '-');
            // Without a directory, `self.list` reads as code: only a
            // known file type makes a bare name a file.
            shaped && (has_dir || KNOWN_EXTENSIONS.contains(&ext.to_ascii_lowercase().as_str()))
        }
        None => BARE.contains(&name),
    };
    ext_ok.then(|| (path.to_string(), line))
}

/// Splits a URL `#fragment` (extracting `#L12` / `#L12-L20` line numbers and
/// dropping other fragments like `#page=2`) and any `?query` before decoding.
fn split_url_parts(raw: &str) -> (&str, Option<u64>) {
    let (before_hash, line) = match raw.split_once('#') {
        Some((before, frag)) => {
            let line = frag
                .strip_prefix('L')
                .and_then(|rest| rest.split('-').next())
                .and_then(|n| n.parse().ok());
            (before, line)
        }
        None => (raw, None),
    };
    let path = before_hash
        .split_once('?')
        .map_or(before_hash, |(path, _)| path);
    (path, line)
}

/// Whether `url` starts with a non-file URI scheme (`mailto:`, `javascript:`, …).
fn has_uri_scheme(url: &str) -> bool {
    if url.contains("://") {
        return true;
    }
    let Some((scheme, rest)) = url.split_once(':') else {
        return false;
    };
    let line_suffix = rest
        .split(':')
        .next()
        .is_some_and(|part| !part.is_empty() && part.chars().all(|c| c.is_ascii_digit()));
    if line_suffix && !scheme.eq_ignore_ascii_case("tel") {
        return false;
    }
    !scheme.is_empty()
        && scheme.as_bytes()[0].is_ascii_alphabetic()
        && scheme
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.'))
        && !matches!(
            scheme.to_ascii_lowercase().as_str(),
            // Windows drive letter (`C:\...`) or relative file with `:line` (`foo.rs:12`).
            s if s.len() == 1 || s.contains('.')
        )
}

/// The file a link's target names: a `file://` address (as agents write
/// absolute paths, Antigravity's included), or an address with no scheme
/// that reads as a file.
pub fn link_file(url: &str) -> Option<(String, Option<u64>)> {
    let url = url.trim();
    if url.is_empty() || url.starts_with('#') {
        return None;
    }
    if let Some(rest) = url.strip_prefix("file://") {
        let rest = rest.strip_prefix("localhost").unwrap_or(rest);
        if !rest.starts_with('/') {
            return None;
        }
        let (raw_path, hash_line) = split_url_parts(rest);
        let decoded = percent_decode(raw_path)?;
        let (path, colon_line) = split_colon_location(&decoded);
        return (!path.is_empty()).then(|| (path.to_string(), hash_line.or(colon_line)));
    }
    if has_uri_scheme(url) {
        return None;
    }
    let (raw_path, hash_line) = split_url_parts(url);
    if raw_path.is_empty() {
        return None;
    }
    let decoded = percent_decode(raw_path)?;
    if decoded.chars().any(char::is_control) {
        return None;
    }
    let (path, colon_line) = split_colon_location(&decoded);
    let line = hash_line.or(colon_line);
    if path.is_empty() {
        return None;
    }
    // Explicit filesystem path in a Markdown link (`/tmp/57 tem.pdf`, `./a.csv`, `~/a.csv`).
    let explicit = path.starts_with('/')
        || path.starts_with("./")
        || path.starts_with("../")
        || path.starts_with("~/");
    if explicit {
        return Some((path.to_string(), line));
    }
    // Relative path with folders (`exports/57 tem.pdf`) or a bare known file name (`report.csv`).
    if !path.contains("#L")
        && let Some((inline_path, inline_line)) = inline_file(path)
    {
        return Some((inline_path, line.or(inline_line)));
    }
    let name = path.rsplit(['/', '\\']).find(|part| !part.is_empty())?;
    if name.starts_with("..") {
        return None;
    }
    let has_dir = path.contains(['/', '\\']);
    let ext_ok = name.rsplit_once('.').is_some_and(|(stem, ext)| {
        !stem.is_empty()
            && (1..=12).contains(&ext.len())
            && ext.chars().next().is_some_and(|c| c.is_ascii_alphabetic())
            && ext
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '+' || c == '-')
            && (has_dir || KNOWN_EXTENSIONS.contains(&ext.to_ascii_lowercase().as_str()))
    });
    ext_ok.then(|| (path.to_string(), line))
}

/// `%20` and the like as the bytes they stand for; `None` when they do not
/// make UTF-8.
fn percent_decode(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut ix = 0;
    while ix < bytes.len() {
        let hex = (bytes[ix] == b'%')
            .then(|| text.get(ix + 1..ix + 3))
            .flatten()
            .and_then(|hex| u8::from_str_radix(hex, 16).ok());
        match hex {
            Some(byte) => {
                out.push(byte);
                ix += 3;
            }
            None => {
                out.push(bytes[ix]);
                ix += 1;
            }
        }
    }
    String::from_utf8(out).ok()
}

/// Extensions that make a bare `name.ext` a file.
const KNOWN_EXTENSIONS: &[&str] = &[
    "rs", "toml", "lock", "ts", "tsx", "mts", "js", "jsx", "mjs", "cjs", "json", "jsonc", "md",
    "mdx", "txt", "yml", "yaml", "py", "rb", "go", "java", "kt", "swift", "c", "h", "cc", "cpp",
    "hpp", "cs", "css", "scss", "html", "vue", "svelte", "sh", "bash", "zsh", "fish", "sql", "xml",
    "svg", "png", "jpg", "jpeg", "gif", "webp", "pdf", "csv", "tsv", "mp4", "mov", "m4v", "env",
    "ini", "cfg", "conf", "plist", "gradle", "proto", "graphql", "dart", "lua", "php", "ex", "exs",
    "zig", "nix",
];

/// `src/a.rs:12:4` or `src/a.rs#L12-L20` as the path and its first line.
fn split_location(text: &str) -> (&str, Option<u64>) {
    if let Some((path, anchor)) = text.split_once("#L") {
        let line = anchor.split('-').next().and_then(|n| n.parse().ok());
        return (path, line);
    }
    split_colon_location(text)
}

fn split_colon_location(text: &str) -> (&str, Option<u64>) {
    let mut parts = text.splitn(3, ':');
    let path = parts.next().unwrap_or(text);
    match parts.next().map(str::parse::<u64>) {
        Some(Ok(line)) => (path, Some(line)),
        _ => (text, None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn literal_hash_and_local_video_links() {
        for (url, path) in [
            ("./report%23London.pdf", "./report#London.pdf"),
            ("file:///tmp/report%23L2.csv", "/tmp/report#L2.csv"),
            ("dir/report%23London.pdf", "dir/report#London.pdf"),
            ("demo.mp4", "demo.mp4"),
            ("demo.MOV", "demo.MOV"),
            ("demo.m4v", "demo.m4v"),
        ] {
            assert_eq!(link_file(url), Some((path.into(), None)));
        }
        assert_eq!(
            link_file("./a%23L.csv#L42"),
            Some(("./a#L.csv".into(), Some(42)))
        );
    }

    fn para(text: &str) -> Block {
        Block::Paragraph(Inline {
            text: text.into(),
            spans: Vec::new(),
        })
    }

    fn links(markdown: &str) -> Vec<(String, String)> {
        let blocks = parse(markdown);
        let Some(Block::Paragraph(inline)) = blocks.first() else {
            panic!("a paragraph: {blocks:?}");
        };
        inline
            .spans
            .iter()
            .filter_map(|(range, span)| match span {
                Span::Link(url) => Some((inline.text[range.clone()].to_string(), url.clone())),
                _ => None,
            })
            .collect()
    }

    fn link(text: &str, url: &str) -> (String, String) {
        (text.to_string(), url.to_string())
    }

    #[test]
    fn bare_addresses_become_links() {
        let url = "https://github.com/Benitdev/bencode/pull/new/fix/codex-update-offer";
        assert_eq!(
            links(&format!("Mở link này: {url}. Nhánh chỉ có một commit")),
            [link(url, url)]
        );
        // Underscores split the text the parser hands over; the address is one.
        assert_eq!(
            links("see https://x.dev/a_b_c, then"),
            [link("https://x.dev/a_b_c", "https://x.dev/a_b_c")]
        );
        assert_eq!(
            links("go to www.example.com/docs now"),
            [link("www.example.com/docs", "http://www.example.com/docs")]
        );
    }

    #[test]
    fn a_bare_address_ends_before_the_sentence_does() {
        assert_eq!(
            links("(see https://x.dev/a_(b))."),
            [link("https://x.dev/a_(b)", "https://x.dev/a_(b)")]
        );
        assert_eq!(
            links("**https://x.dev/a**!"),
            [link("https://x.dev/a", "https://x.dev/a")]
        );
        assert_eq!(
            links("is it https://x.dev/a?b=1&c=2?"),
            [link("https://x.dev/a?b=1&c=2", "https://x.dev/a?b=1&c=2")]
        );
    }

    #[test]
    fn code_links_and_plain_words_are_left_alone() {
        assert_eq!(
            links("`https://x.dev` and [docs](https://y.dev) and <https://z.dev>"),
            [
                link("docs", "https://y.dev"),
                link("https://z.dev", "https://z.dev")
            ]
        );
        assert_eq!(
            links("[https://x.dev/a](https://x.dev/b)"),
            [link("https://x.dev/a", "https://x.dev/b")]
        );
        let none: [(String, String); 0] = [];
        assert_eq!(links("xhttps://x.dev https:// www. awww.x.dev"), none);
        assert_eq!(links("me@example.com"), none);
    }

    #[test]
    fn bare_addresses_link_in_lists_headings_and_tables() {
        let blocks =
            parse("- one https://x.dev/1\n\n# Head www.x.dev\n\n| a |\n| - |\n| https://x.dev/2 |");
        let has = |inline: &Inline, url: &str| {
            inline
                .spans
                .iter()
                .any(|(_, span)| *span == Span::Link(url.to_string()))
        };
        let Block::List { items, .. } = &blocks[0] else {
            panic!("a list: {blocks:?}");
        };
        let Block::Paragraph(item) = &items[0].blocks[0] else {
            panic!("an item's text: {items:?}");
        };
        assert!(has(item, "https://x.dev/1"));
        let Block::Heading(_, head) = &blocks[1] else {
            panic!("a heading: {blocks:?}");
        };
        assert!(has(head, "http://www.x.dev"));
        let Block::Table { rows, .. } = &blocks[2] else {
            panic!("a table: {blocks:?}");
        };
        assert!(has(&rows[0][0], "https://x.dev/2"));
    }

    #[test]
    fn paragraphs_join_soft_breaks() {
        assert_eq!(parse("one\ntwo\n\nthree"), [para("one two"), para("three")]);
    }

    #[test]
    fn inline_styles_keep_their_ranges() {
        let blocks = parse("a **bold** `code` [link](https://x.dev)");
        let Block::Paragraph(inline) = &blocks[0] else {
            panic!("a paragraph: {blocks:?}");
        };
        assert_eq!(inline.text, "a bold code link");
        assert_eq!(
            inline.spans,
            [
                (2..6, Span::Strong),
                (7..11, Span::Code),
                (12..16, Span::Link("https://x.dev".into())),
            ]
        );
    }

    #[test]
    fn a_notes_own_image_is_a_block_and_others_stay_links() {
        let blocks =
            parse("before ![my shot](/note-assets/n1/1-a.png) after\n\n![x](https://x.dev/a.png)");
        assert_eq!(blocks[0], para("before"));
        assert_eq!(
            blocks[1],
            Block::Image {
                src: "/note-assets/n1/1-a.png".into(),
                alt: "my shot".into()
            }
        );
        assert_eq!(blocks[2], para("after"));
        let Block::Paragraph(link) = &blocks[3] else {
            panic!("a paragraph: {blocks:?}");
        };
        assert_eq!(
            link.spans,
            [(0..1, Span::Link("https://x.dev/a.png".into()))]
        );
    }

    #[test]
    fn tight_and_task_lists_hold_paragraphs() {
        let blocks = parse("- [x] done\n- open\n  - nested");
        let Block::List { start, items } = &blocks[0] else {
            panic!("a list: {blocks:?}");
        };
        assert_eq!(*start, None);
        assert_eq!(items[0].task, Some(true));
        assert_eq!(items[0].blocks, [para("done")]);
        assert_eq!(items[1].task, None);
        assert_eq!(items[1].blocks[0], para("open"));
        assert!(matches!(items[1].blocks[1], Block::List { .. }));
    }

    #[test]
    fn ordered_lists_keep_their_start() {
        let blocks = parse("3. c\n4. d");
        assert!(matches!(blocks[0], Block::List { start: Some(3), .. }));
    }

    #[test]
    fn fences_name_language_path_and_lines() {
        let blocks = parse("```rust\nfn a() {}\n```");
        let Block::Code(fence) = &blocks[0] else {
            panic!("code: {blocks:?}");
        };
        assert_eq!(fence.language, "rust");
        assert_eq!(fence.path, None);
        assert_eq!(fence.code, "fn a() {}");
        assert!(fence.line_numbers);

        let cited = fence_of("12:20:src/app/mod.rs");
        assert_eq!(cited.path.as_deref(), Some("src/app/mod.rs"));
        assert_eq!(cited.start_line, Some(12));
        assert_eq!(cited.language, "rust");

        let path = fence_of("src/ui/view.tsx startLine=4 noLineNumbers");
        assert_eq!(path.path.as_deref(), Some("src/ui/view.tsx"));
        assert_eq!(path.language, "tsx");
        assert_eq!(path.start_line, Some(4));
        assert!(!path.line_numbers);
    }

    fn fence_of(info: &str) -> Fence {
        fence(info)
    }

    #[test]
    fn an_unclosed_fence_still_shows() {
        let blocks = parse("text\n\n```py\nprint(1)");
        assert_eq!(blocks.len(), 2);
        assert!(matches!(&blocks[1], Block::Code(f) if f.code.starts_with("print(1)")));
    }

    fn only_fence(markdown: &str) -> Fence {
        match parse(markdown).into_iter().next() {
            Some(Block::Code(fence)) => fence,
            other => panic!("a fence: {other:?}"),
        }
    }

    #[test]
    fn diagrams_draw_once_their_fence_closes() {
        let open = only_fence("```mermaid\ngraph TD\n  A --> B");
        assert!(!open.closed);
        assert_eq!(open.drawing(), None);
        let whole = only_fence("```mermaid\ngraph TD\n  A --> B\n```\n");
        assert_eq!(whole.drawing(), Some(Drawing::Diagram));
        assert_eq!(whole.code, "graph TD\n  A --> B");
        // A longer opening fence needs as long a closing one.
        assert!(!only_fence("````mermaid\ngraph TD\n```").closed);
        assert!(only_fence("~~~math\nx^2\n~~~").closed);
        assert_eq!(only_fence("```math\n```").drawing(), Some(Drawing::Formula));
        assert_eq!(only_fence("```rust\nfn a() {}\n```").drawing(), None);
    }

    #[test]
    fn display_math_is_a_formula_and_inline_math_stays_text() {
        let blocks =
            parse("Energy:\n\n$$\nE = mc^2 + \\frac{a\\,b}{2}\n$$\n\nCosts $5, see `$HOME/$PATH`.");
        assert!(matches!(&blocks[0], Block::Paragraph(p) if p.text == "Energy:"));
        let Block::Code(formula) = &blocks[1] else {
            panic!("a formula: {blocks:?}");
        };
        // As written: `\,` is TeX, not a Markdown escape.
        assert_eq!(formula.code, "E = mc^2 + \\frac{a\\,b}{2}");
        assert_eq!(formula.drawing(), Some(Drawing::Formula));
        let Block::Paragraph(prose) = &blocks[2] else {
            panic!("prose: {blocks:?}");
        };
        assert_eq!(prose.text, "Costs $5, see $HOME/$PATH.");
        assert!(prose.spans.iter().any(|(_, span)| *span == Span::Code));
        // A formula inside a quote, or one sharing its paragraph, stays text.
        assert!(matches!(&parse("> $$\n> x\n> $$")[0], Block::Quote(_)));
        assert!(matches!(&parse("see $$x$$ here")[0], Block::Paragraph(_)));
    }

    #[test]
    fn bracketed_display_math_is_a_formula() {
        let blocks = parse("Area:\n\n\\[\n\\pi r^2\n\\]\n\nDone.");
        let Block::Code(formula) = &blocks[1] else {
            panic!("a formula: {blocks:?}");
        };
        assert_eq!(formula.code, "\\pi r^2");
        assert_eq!(formula.drawing(), Some(Drawing::Formula));
        assert!(matches!(&blocks[2], Block::Paragraph(p) if p.text == "Done."));
        // Two formulas in one paragraph, or one inside prose, stay text.
        assert!(matches!(
            &parse("\\[a\\] and \\[b\\]")[0],
            Block::Paragraph(_)
        ));
        assert!(matches!(&parse("see \\[x\\] here")[0], Block::Paragraph(_)));
    }

    #[test]
    fn preview_table_layout_tags_preserve_text_and_code() {
        let md = r#"| A | B |
|---|---|
|<div style="width:20px"><span>入荷</span><BR />確認</div><div>OK</div>|`<br>` <div-custom>|
"#;
        let preview = parse_preview(md);
        let Block::Table { rows, .. } = &preview[0] else {
            panic!()
        };
        assert_eq!(rows[0][0].text, "入荷\n確認\nOK");
        assert_eq!(rows[0][1].text, "<br> <div-custom>");
        assert_eq!(&rows[0][1].text[rows[0][1].spans[0].0.clone()], "<br>");
        let chat = parse(md);
        let Block::Table { rows, .. } = &chat[0] else {
            panic!()
        };
        assert!(rows[0][0].text.contains("width:20px"));
    }

    #[test]
    fn tables_split_head_and_rows() {
        let blocks = parse("| a | b |\n|:-|-:|\n| 1 | 2 |");
        let Block::Table { aligns, head, rows } = &blocks[0] else {
            panic!("a table: {blocks:?}");
        };
        assert_eq!(aligns, &[Alignment::Left, Alignment::Right]);
        assert_eq!(head[1].text, "b");
        assert_eq!(rows[0][0].text, "1");
    }

    #[test]
    fn quotes_and_headings_nest() {
        let blocks = parse("# Title\n\n> quoted\n\n---");
        assert!(matches!(&blocks[0], Block::Heading(1, h) if h.text == "Title"));
        assert_eq!(blocks[1], Block::Quote(vec![para("quoted")]));
        assert_eq!(blocks[2], Block::Rule);
    }

    #[test]
    fn code_spans_that_name_files() {
        assert_eq!(inline_file("src/app.rs"), Some(("src/app.rs".into(), None)));
        assert_eq!(
            link_file("file:///Users/me/a%20b/src/resources.rs"),
            Some(("/Users/me/a b/src/resources.rs".into(), None))
        );
        assert_eq!(
            link_file("file://localhost/r/a.rs#L12"),
            Some(("/r/a.rs".into(), Some(12)))
        );
        assert_eq!(link_file("src/a.rs:3"), Some(("src/a.rs".into(), Some(3))));
        assert_eq!(link_file("https://example.com/a.rs"), None);
        assert_eq!(link_file("file://host/a.rs"), None);
        assert_eq!(link_file("#evidence"), None);
        assert_eq!(link_file("mailto:user@example.com"), None);
        assert_eq!(
            link_file("file:///tmp/57%20tem.pdf#page=2"),
            Some(("/tmp/57 tem.pdf".into(), None))
        );
        assert_eq!(
            link_file("/tmp/57 tem [final].pdf"),
            Some(("/tmp/57 tem [final].pdf".into(), None))
        );
        assert_eq!(
            link_file("exports/57%20tem.csv"),
            Some(("exports/57 tem.csv".into(), None))
        );
        assert_eq!(
            link_file("~/Downloads/report.csv"),
            Some(("~/Downloads/report.csv".into(), None))
        );
        assert_eq!(
            link_file("Makefile:12"),
            Some(("Makefile".into(), Some(12)))
        );
        assert_eq!(
            inline_file("Cargo.toml:12"),
            Some(("Cargo.toml".into(), Some(12)))
        );
        assert_eq!(
            inline_file("src/a.ts#L4-L9"),
            Some(("src/a.ts".into(), Some(4)))
        );
        assert_eq!(inline_file("Makefile"), Some(("Makefile".into(), None)));
        assert_eq!(inline_file("cargo test"), None);
        assert_eq!(inline_file("self.list"), None);
        assert_eq!(
            inline_file("app/self.list"),
            Some(("app/self.list".into(), None))
        );
        assert_eq!(inline_file("cx.notify()"), None);
        assert_eq!(inline_file("ListState::viewport_bounds"), None);
        assert_eq!(inline_file("v0.13"), None);
    }

    #[test]
    fn nested_image_inside_note_image_keeps_all_span_ranges_valid_utf8() {
        let md = "![outer x ![inner](https://x.dev/a.png)](/note-assets/n1/b.png) Tiếng Việt";
        let blocks = parse(md);
        assert!(matches!(
            &blocks[0],
            Block::Image { src, alt } if src == "/note-assets/n1/b.png" && alt == "outer x inner"
        ));
        let Block::Paragraph(after) = &blocks[1] else {
            panic!("expected trailing paragraph: {blocks:?}");
        };
        assert_eq!(after.text, "Tiếng Việt");
        for (range, _) in &after.spans {
            assert!(
                after.text.get(range.clone()).is_some(),
                "invalid UTF-8/OOB span {range:?} in {:?}",
                after.text
            );
        }
    }
}
