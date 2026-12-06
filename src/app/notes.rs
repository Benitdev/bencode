//! Notes: the surface's state, the open note's fields, and loading and
//! saving without blocking the UI thread. MonoCode
//! `features/notes/notes.ts` (titles, previews, tags) and the logic of
//! `features/notes/ui/NotesView.tsx`. The views are in `ui/notes/`.

use std::collections::HashMap;
use std::path::PathBuf;
use std::time::Duration;

use bencode_ui::forms::{InputEvent, TextInput};
use gpui::{App, AppContext, Context, Entity, ListAlignment, ListState, Window};

use super::note_images::{
    insert_images_markdown, is_note_image, remove_note_images, save_note_images,
};
use super::{BenCodeApp, NEW_SESSION_TITLE, Surface, now_ms, text_input, unique_id};
use crate::db::{Note, NoteUpsert};
use crate::ui::composer::attachments::{pasted_files, write_pasted_images};
use crate::ui::tokens::{Ink, Tone as _};

pub const UNTITLED_NOTE: &str = "Untitled";
/// MonoCode `MAX_TITLE`, in characters.
const MAX_TITLE: usize = 200;
pub const MAX_NOTE_TAGS: usize = 20;
const MAX_NOTE_TAG_LENGTH: usize = 48;
/// A preview stops growing at this many characters.
const PREVIEW_CHARS: usize = 120;
/// MonoCode saves this long after the last keystroke (`NotesView.tsx`).
const AUTOSAVE_DELAY: Duration = Duration::from_millis(400);
/// MonoCode `min-h-[448px]` at `leading-5`: the Source field's least rows.
const SOURCE_MIN_ROWS: usize = 22;

/// How a note's body is shown (MonoCode `MarkdownViewMode`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum NoteMode {
    #[default]
    Preview,
    Source,
}

/// The Notes surface's data, selection, fields and pending dialogs.
pub struct NotesState {
    pub items: Vec<Note>,
    pub selected_id: Option<String>,
    pub filter_input: Entity<TextInput>,
    pub title_input: Entity<TextInput>,
    pub body_input: Entity<TextInput>,
    pub tag_input: Entity<TextInput>,
    /// The open note's tags as edited; saved with its title and body.
    pub tags: Vec<String>,
    /// Preview or Source, remembered per note while the app runs.
    modes: HashMap<String, NoteMode>,
    /// The list's and the note's share of the width.
    pub shares: [f32; 2],
    /// A new note is on its way to the database.
    pub creating: bool,
    /// The Source field takes the keyboard on the next frame (a new note).
    pub focus_source: bool,
    /// Dropped images are being copied into the note.
    pub adding_images: bool,
    /// Note id awaiting delete confirmation.
    pub pending_delete: Option<String>,
    /// Last failed save of the open note, shown with a Retry action.
    pub save_error: Option<String>,
    /// Last failed load, shown in place of an empty list.
    pub load_error: Option<String>,
    /// Bumped on every edit; a pending autosave only runs if it still matches.
    autosave_generation: u64,
    /// Counts list loads; `listed` is the newest one shown.
    list_requests: u64,
    listed: u64,
    /// Virtualized note list state and the matched note IDs/indices it holds.
    pub list: ListState,
    pub list_keys: Vec<String>,
    pub list_indices: Vec<usize>,
}

impl NotesState {
    /// The fields, with no notes loaded yet.
    pub fn new(window: &mut Window, cx: &mut Context<BenCodeApp>) -> Self {
        let body_input = cx.new(|cx| {
            TextInput::new(window, cx)
                .multi_line(SOURCE_MIN_ROWS, usize::MAX)
                .placeholder("Write markdown…")
                .highlighter(source_highlights)
        });
        Self {
            items: Vec::new(),
            selected_id: None,
            filter_input: text_input(window, cx, "Filter notes"),
            title_input: text_input(window, cx, UNTITLED_NOTE),
            body_input,
            tag_input: text_input(window, cx, "Add tag…"),
            tags: Vec::new(),
            modes: HashMap::new(),
            shares: [0.24, 0.76],
            creating: false,
            focus_source: false,
            adding_images: false,
            pending_delete: None,
            save_error: None,
            load_error: None,
            autosave_generation: 0,
            list_requests: 0,
            listed: 0,
            list: ListState::new(0, ListAlignment::Top, crate::ui::scale::px(240.0)),
            list_keys: Vec::new(),
            list_indices: Vec::new(),
        }
    }

    pub fn selected(&self) -> Option<&Note> {
        let id = self.selected_id.as_deref()?;
        self.items.iter().find(|note| note.id == id)
    }

    /// The open note's mode: what was last chosen for it, else Preview.
    pub fn mode(&self) -> NoteMode {
        self.selected_id
            .as_ref()
            .and_then(|id| self.modes.get(id))
            .copied()
            .unwrap_or_default()
    }
}

/// MonoCode `isAtxHeadingLine`: up to three spaces, one to six `#`, then a
/// space or the line's end. Returns what follows the marker.
fn atx_heading(line: &str) -> Option<&str> {
    let indent = line.len() - line.trim_start_matches(' ').len();
    let rest = line.get(indent..).filter(|_| indent <= 3)?;
    let marks = rest.len() - rest.trim_start_matches('#').len();
    let text = rest.get(marks..).filter(|_| (1..=6).contains(&marks))?;
    (text.is_empty() || text.starts_with(char::is_whitespace)).then_some(text)
}

/// MonoCode `MarkdownSourceHighlight`: heading lines in full ink, the rest
/// a step quieter.
fn source_highlights(
    text: &str,
    cx: &App,
) -> Vec<(std::ops::Range<usize>, bencode_ui::forms::Highlight)> {
    use bencode_ui::forms::Highlight;
    use bencode_ui::theme::ActiveTheme;
    let fg = cx.theme().colors.fg;
    let mut spans = Vec::new();
    let mut start = 0;
    for line in text.split_inclusive('\n') {
        let end = start + line.trim_end_matches('\n').len();
        if end > start {
            let ink = if atx_heading(&text[start..end]).is_some() {
                fg
            } else {
                fg.ink(Ink::Strong)
            };
            spans.push((start..end, Highlight::new(ink)));
        }
        start += line.len();
    }
    spans
}

/// MonoCode `unwrapMarkdown`: images dropped, links reduced to their text,
/// emphasis and code marks removed.
fn unwrap_markdown(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut rest = value;
    while let Some(open) = rest.find('[') {
        let image = rest[..open].ends_with('!');
        // `[text](url)`: the text may not hold a `]`, the url not a `)`.
        let link = rest[open + 1..].find(']').and_then(|close| {
            let close = open + 1 + close;
            let url = rest[close + 1..].strip_prefix('(')?;
            let end = url.find(')')?;
            Some((close, close + 2 + end + 1))
        });
        match link {
            Some((close, after)) if image || close > open + 1 => {
                out.push_str(&rest[..open - usize::from(image)]);
                if !image {
                    out.push_str(&rest[open + 1..close]);
                }
                rest = &rest[after..];
            }
            _ => {
                out.push_str(&rest[..=open]);
                rest = &rest[open + 1..];
            }
        }
    }
    out.push_str(rest);
    out.retain(|c| !matches!(c, '*' | '_' | '`'));
    out.trim().to_string()
}

fn is_fence(line: &str) -> bool {
    line.trim_start().starts_with("```")
}

/// The lines outside fenced code blocks.
fn prose_lines(text: &str) -> impl Iterator<Item = &str> {
    let mut in_fence = false;
    text.lines().filter(move |line| {
        if is_fence(line) {
            in_fence = !in_fence;
            return false;
        }
        !in_fence
    })
}

fn clipped(text: String, chars: usize) -> String {
    text.chars().take(chars).collect()
}

/// MonoCode `noteTitle`: the first markdown heading, else the first line of
/// prose, else "Untitled".
pub fn note_title(text: &str) -> String {
    let heading = text
        .lines()
        .filter_map(atx_heading)
        .map(str::trim)
        .find(|heading| !heading.is_empty());
    let candidates = heading.into_iter().chain(
        prose_lines(text)
            .map(str::trim)
            .filter(|line| !line.is_empty() && *line != "---"),
    );
    candidates
        .map(|line| clipped(unwrap_markdown(line), MAX_TITLE))
        .find(|title| !title.is_empty())
        .unwrap_or_else(|| UNTITLED_NOTE.to_string())
}

/// MonoCode `notePreview`: the note's first prose, without headings, list
/// marks or its own title; at most a line's worth.
pub fn note_preview(text: &str, title: &str) -> String {
    let mut preview = String::new();
    for line in prose_lines(text) {
        let line = line.trim();
        if line.is_empty() || line == "---" || atx_heading(line).is_some() {
            continue;
        }
        let item = ['-', '*', '+']
            .into_iter()
            .find_map(|mark| line.strip_prefix(mark))
            .filter(|rest| rest.starts_with(char::is_whitespace))
            .map_or(line, str::trim_start);
        let next = unwrap_markdown(item);
        if next.is_empty() || next == title {
            continue;
        }
        if !preview.is_empty() {
            preview.push(' ');
        }
        preview.push_str(&next);
        if preview.chars().count() >= PREVIEW_CHARS {
            break;
        }
    }
    if preview.chars().count() > PREVIEW_CHARS {
        preview = clipped(preview, PREVIEW_CHARS - 1);
        preview.push('…');
    }
    preview
}

/// MonoCode `normalizeNoteTags`: lower-case, `#` and spaces removed, no
/// repeats, at most `MAX_NOTE_TAGS`.
pub fn normalize_note_tags<S: AsRef<str>>(tags: &[S]) -> Vec<String> {
    let mut normalized: Vec<String> = Vec::new();
    for input in tags {
        let words: Vec<&str> = input
            .as_ref()
            .trim()
            .trim_start_matches('#')
            .split_whitespace()
            .collect();
        let tag = clipped(words.join("-").to_lowercase(), MAX_NOTE_TAG_LENGTH);
        let tag = tag.trim_end_matches('-');
        if tag.is_empty() || normalized.iter().any(|seen| seen == tag) {
            continue;
        }
        normalized.push(tag.to_string());
        if normalized.len() == MAX_NOTE_TAGS {
            break;
        }
    }
    normalized
}

/// MonoCode `looksLikeProject`: a folder a note can belong to, so not the
/// root, the home folder or the inside of an app bundle.
fn looks_like_project(path: &str, home: Option<&str>) -> bool {
    looks_like_project_in(path, home, SEPARATORS)
}

/// What ends a path's parts: Windows takes `\` as well as `/`.
const SEPARATORS: &[char] = if cfg!(windows) { &['/', '\\'] } else { &['/'] };

fn looks_like_project_in(path: &str, home: Option<&str>, separators: &[char]) -> bool {
    let trimmed = path.trim_end_matches(separators);
    let is_home = home.is_some_and(|home| {
        let home = home.trim_end_matches(separators);
        // Windows' paths do not care about case.
        home == trimmed || (separators.len() > 1 && home.eq_ignore_ascii_case(trimmed))
    });
    !(trimmed.is_empty() || trimmed == "~" || is_home || path.contains(".app/"))
}

/// The last part of `cwd`, its folder's name.
fn folder_name<'a>(cwd: &'a str, separators: &[char]) -> Option<&'a str> {
    cwd.trim_end_matches(separators)
        .rsplit(separators)
        .next()
        .filter(|name| !name.is_empty())
}

/// `looks_like_project` for the home folder of this user.
pub fn is_project_folder(path: &str) -> bool {
    let home = bencode_core::paths::home_var().ok();
    looks_like_project(path, home.as_deref())
}

/// MonoCode `noteSourceProject`: the folder name of the note's project.
pub fn note_project(note: &Note) -> Option<&str> {
    let cwd = note.source_cwd.as_deref()?;
    let home = bencode_core::paths::home_var().ok();
    let name = folder_name(cwd, SEPARATORS)?;
    looks_like_project(cwd, home.as_deref()).then_some(name)
}

/// MonoCode's filter: title, body, slug, tags (with or without `#`) and
/// project. `query` must already be lower-case.
pub fn note_matches(note: &Note, query: &str) -> bool {
    let tag = query.trim_start_matches('#');
    query.is_empty()
        || [&note.title, &note.body, &note.slug]
            .into_iter()
            .any(|text| text.to_lowercase().contains(query))
        || note.tags.iter().any(|t| t.contains(tag))
        || note_project(note).is_some_and(|p| p.to_lowercase().contains(query))
}

/// MonoCode `noteSlugsInText`: the slugs of `@note/slug` mentions, each
/// once, in order. A mention starts the text or follows white space.
fn note_slugs_in_text(text: &str) -> Vec<&str> {
    let mut slugs: Vec<&str> = Vec::new();
    for (at, _) in text.match_indices("@note/") {
        if text[..at]
            .chars()
            .next_back()
            .is_some_and(|c| !c.is_whitespace())
        {
            continue;
        }
        let rest = &text[at + "@note/".len()..];
        let end = rest
            .find(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '_' | '-')))
            .unwrap_or(rest.len());
        let slug = &rest[..end];
        if !slug.is_empty() && !slugs.contains(&slug) {
            slugs.push(slug);
        }
    }
    slugs
}

/// MonoCode `applyNotesToTurn`: `text` followed by the body of every note
/// it mentions as `@note/slug`, so the agent can read them.
pub fn apply_notes_to_turn(text: &str, notes: &[Note]) -> String {
    let mut picked: Vec<&Note> = Vec::new();
    for slug in note_slugs_in_text(text) {
        if let Some(note) = notes.iter().find(|note| note.slug == slug)
            && !picked.iter().any(|seen| seen.id == note.id)
        {
            picked.push(note);
        }
    }
    if picked.is_empty() {
        return text.to_string();
    }
    let mut prompt = format!("{}\n\n---", text.trim_end());
    for note in picked {
        let heading = match note.title.trim() {
            "" => UNTITLED_NOTE,
            title => title,
        };
        prompt.push_str(&format!(
            "\nReferenced note \"{heading}\":\n\n{}",
            note.body.trim()
        ));
    }
    prompt
}

/// The title a note is saved under: what was typed, else `note_title`.
fn saved_title(typed: &str, body: &str) -> String {
    match typed.trim() {
        "" => note_title(body),
        typed => typed.to_string(),
    }
}

/// MonoCode `onSaved`'s order: newest edit first.
fn sort_notes(notes: &mut [Note]) {
    notes.sort_by(|a, b| {
        b.updated_at
            .cmp(&a.updated_at)
            .then_with(|| a.id.cmp(&b.id))
    });
}

impl BenCodeApp {
    pub fn open_notes(&mut self, cx: &mut Context<Self>) {
        self.show_surface(Surface::Notes, cx);
        self.refresh_notes(cx);
        cx.notify();
    }

    pub fn close_notes(&mut self, cx: &mut Context<Self>) {
        if self.surface_open(Surface::Notes) {
            self.close_surface(cx);
        }
    }

    fn next_note_list(&mut self) -> u64 {
        self.notes.list_requests += 1;
        self.notes.list_requests
    }

    /// The list read again, after a note changed elsewhere (`bencode app`).
    pub(crate) fn reload_notes(&mut self, cx: &mut Context<Self>) {
        self.refresh_notes(cx);
    }

    fn refresh_notes(&mut self, cx: &mut Context<Self>) {
        let request = self.next_note_list();
        self.db_then(
            cx,
            |db| db.list_notes(),
            move |this, listed, cx| match listed {
                Ok(items) => this.show_notes(request, items, cx),
                Err(err) => {
                    log::error!("list_notes failed: {err:#}");
                    this.notes.load_error = Some(format!("Could not load notes: {err}"));
                    cx.notify();
                }
            },
        );
    }

    /// Shows the list `request` loaded, unless a later load is already
    /// shown. The open note stays open; a deleted one gives way to the first.
    fn show_notes(&mut self, request: u64, items: Vec<Note>, cx: &mut Context<Self>) {
        if request < self.notes.listed {
            return;
        }
        self.notes.listed = request;
        self.notes.load_error = None;
        self.notes.items = items;
        if self.notes.selected().is_none() {
            self.notes.selected_id = None;
            match self.notes.items.first().map(|n| n.id.clone()) {
                Some(id) => self.select_note(id, cx),
                None => self.load_note_fields(None, cx),
            }
        }
        cx.notify();
    }

    /// Puts `note` (or nothing) in the title, tags and Source fields.
    fn load_note_fields(&mut self, note: Option<&Note>, cx: &mut Context<Self>) {
        let (title, body, tags) = note.map_or_else(Default::default, |note| {
            (note.title.clone(), note.body.clone(), note.tags.clone())
        });
        self.notes
            .title_input
            .update(cx, |input, cx| input.set_text(title, cx));
        self.notes
            .body_input
            .update(cx, |input, cx| input.set_text(body, cx));
        self.notes
            .tag_input
            .update(cx, |input, cx| input.set_text("", cx));
        self.notes.tags = tags;
        self.notes.save_error = None;
    }

    pub(crate) fn select_note(&mut self, id: String, cx: &mut Context<Self>) {
        if self.notes.selected_id.as_ref() != Some(&id) {
            self.save_note_if_dirty(cx);
        }
        let note = self.notes.items.iter().find(|n| n.id == id).cloned();
        self.load_note_fields(note.as_ref(), cx);
        self.notes.selected_id = Some(id);
        cx.notify();
    }

    pub(crate) fn set_note_mode(&mut self, mode: NoteMode, cx: &mut Context<Self>) {
        if let Some(id) = self.notes.selected_id.clone() {
            self.notes.modes.insert(id, mode);
            cx.notify();
        }
    }

    /// MonoCode `onCreate`: an Untitled note in the open project, opened in
    /// Source so typing is not behind the preview.
    pub(crate) fn create_new_note(&mut self, cx: &mut Context<Self>) {
        if self.notes.creating {
            return;
        }
        self.save_note_if_dirty(cx);
        self.notes.creating = true;
        let home = bencode_core::paths::home_var().ok();
        let upsert = NoteUpsert {
            id: unique_id("note"),
            title: UNTITLED_NOTE.to_string(),
            body: String::new(),
            tags: Vec::new(),
            source_session_id: None,
            source_cwd: Some(self.current_cwd.clone())
                .filter(|cwd| looks_like_project(cwd, home.as_deref())),
        };
        self.store_new_note(upsert, true, cx);
        cx.notify();
    }

    /// Saves a turn as a note titled after its thread (or the text's first
    /// line), linked to that thread and project, then opens it (MonoCode
    /// `SessionPane` "Save as note").
    pub fn save_turn_to_note(&mut self, text: &str, cx: &mut Context<Self>) {
        let session = self.selected_session();
        let title = session
            .map(|s| s.title.clone())
            .filter(|t| !t.is_empty() && t != NEW_SESSION_TITLE)
            .unwrap_or_else(|| note_title(text));
        let upsert = NoteUpsert {
            id: unique_id("note"),
            title: clipped(title, MAX_TITLE),
            body: text.to_string(),
            tags: Vec::new(),
            source_session_id: session.map(|s| s.id.clone()),
            source_cwd: session.map(|s| s.cwd.clone()).filter(|cwd| !cwd.is_empty()),
        };
        self.store_new_note(upsert, false, cx);
    }

    /// Stores a new note, then shows it in the Notes view; `blank` notes
    /// open in Source with the keyboard.
    fn store_new_note(&mut self, upsert: NoteUpsert, blank: bool, cx: &mut Context<Self>) {
        let request = self.next_note_list();
        self.db_then(
            cx,
            move |db| {
                let note = db.upsert_note(&upsert)?;
                Ok((note.id, db.list_notes()?))
            },
            move |this, stored, cx| {
                this.notes.creating = false;
                match stored {
                    Ok((id, items)) => {
                        this.open_notes(cx);
                        this.show_notes(request, items, cx);
                        this.notes
                            .filter_input
                            .update(cx, |input, cx| input.set_text("", cx));
                        if blank {
                            this.notes.modes.insert(id.clone(), NoteMode::Source);
                            this.notes.focus_source = true;
                        } else {
                            // MonoCode: a turn saved as a note plays Copy.
                            this.play_cue(crate::sounds::Cue::Copy);
                        }
                        this.select_note(id, cx);
                    }
                    Err(err) => {
                        log::error!("could not create the note: {err:#}");
                        this.notes.load_error = Some(format!("Could not create the note: {err}"));
                        cx.notify();
                    }
                }
            },
        );
    }

    /// Title and body edits save themselves `AUTOSAVE_DELAY` after typing
    /// stops, and right away when a field loses focus. A title left empty
    /// becomes the note's first line.
    pub(crate) fn on_note_input_event(
        &mut self,
        input: Entity<TextInput>,
        event: &InputEvent,
        cx: &mut Context<Self>,
    ) {
        match event {
            InputEvent::Changed => {
                self.schedule_note_autosave(cx);
                self.redraw_regions(&[crate::ui::region::Region::Surface], cx);
            }
            InputEvent::Blur | InputEvent::Submit => {
                if input == self.notes.title_input && input.read(cx).text().trim().is_empty() {
                    let title = note_title(self.notes.body_input.read(cx).text());
                    input.update(cx, |input, cx| input.set_text(title, cx));
                }
                self.save_note_if_dirty(cx);
            }
            InputEvent::Focus => {}
        }
    }

    /// MonoCode `NoteTagsEditor`: Enter, a comma or leaving the field adds
    /// what was typed.
    pub(crate) fn on_note_tag_input_event(
        &mut self,
        input: Entity<TextInput>,
        event: &InputEvent,
        cx: &mut Context<Self>,
    ) {
        let typed = input.read(cx).text().to_string();
        let add = match event {
            InputEvent::Changed => typed.ends_with(','),
            InputEvent::Submit | InputEvent::Blur => !typed.trim().is_empty(),
            InputEvent::Focus => false,
        };
        if add {
            input.update(cx, |input, cx| input.set_text("", cx));
            self.add_note_tag(typed.trim_end_matches(','), cx);
        }
    }

    fn add_note_tag(&mut self, tag: &str, cx: &mut Context<Self>) {
        let mut tags = self.notes.tags.clone();
        tags.push(tag.to_string());
        self.set_note_tags(normalize_note_tags(&tags), cx);
    }

    pub(crate) fn remove_note_tag(&mut self, tag: &str, cx: &mut Context<Self>) {
        let tags = self
            .notes
            .tags
            .iter()
            .filter(|t| *t != tag)
            .cloned()
            .collect();
        self.set_note_tags(tags, cx);
    }

    /// Backspace in the empty tag field removes the last tag (MonoCode
    /// `NoteTagsEditor`). False when the key is the field's own.
    pub(crate) fn pop_note_tag(&mut self, cx: &mut Context<Self>) -> bool {
        if !self.notes.tag_input.read(cx).text().is_empty() || self.notes.tags.is_empty() {
            return false;
        }
        let mut tags = self.notes.tags.clone();
        tags.pop();
        self.set_note_tags(tags, cx);
        true
    }

    /// MonoCode `addDroppedImages`: copies the images among `paths` into
    /// the open note and puts their markdown where the Source cursor is
    /// (at the end while the Preview is shown).
    pub(crate) fn drop_note_images(&mut self, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        self.add_note_images(paths, Vec::new(), cx);
    }

    /// ⌘V in the Source field: images on the clipboard (copied as data, or
    /// as files in Finder) go into the note. False when the clipboard holds
    /// none, so the paste stays the field's own.
    pub(crate) fn paste_into_note(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(files) = cx.read_from_clipboard().as_ref().and_then(pasted_files) else {
            return false;
        };
        let paths: Vec<PathBuf> = files
            .paths
            .into_iter()
            .filter(|p| is_note_image(p))
            .collect();
        if paths.is_empty() && files.images.is_empty() {
            return false;
        }
        self.add_note_images(paths, files.images, cx);
        true
    }

    /// Copies image files, and `pasted` image data, into the open note,
    /// then inserts their markdown.
    fn add_note_images(
        &mut self,
        paths: Vec<PathBuf>,
        pasted: Vec<(Vec<u8>, &'static str)>,
        cx: &mut Context<Self>,
    ) {
        let (Some(note_id), Some(data_dir)) =
            (self.notes.selected_id.clone(), crate::storage::data_dir())
        else {
            return;
        };
        if self.notes.adding_images {
            return;
        }
        let field = self.notes.body_input.read(cx);
        let range = match self.notes.mode() {
            NoteMode::Source => field.selection(),
            NoteMode::Preview => field.text().len()..field.text().len(),
        };
        self.notes.adding_images = true;
        let stamp = now_ms();
        let save = cx.background_executor().spawn({
            let note_id = note_id.clone();
            async move {
                // Pasted data passes through temporary files: the note
                // keeps its own copy.
                let temporary = write_pasted_images(
                    pasted,
                    stamp,
                    &crate::ui::composer::attachments::paste_temp_dir(),
                );
                let all: Vec<PathBuf> =
                    paths.into_iter().chain(temporary.iter().cloned()).collect();
                let saved = save_note_images(&data_dir, &note_id, &all);
                for file in temporary {
                    if let Err(err) = std::fs::remove_file(&file) {
                        log::debug!("pasted image {} not removed: {err}", file.display());
                    }
                }
                saved
            }
        });
        cx.spawn(async move |this, cx| {
            let saved = save.await;
            let landed = this.update(cx, |this, cx| {
                this.notes.adding_images = false;
                match saved {
                    // The note is still the open one: its field takes them.
                    Ok(images) if this.notes.selected_id.as_deref() == Some(note_id.as_str()) => {
                        this.notes.body_input.update(cx, |field, cx| {
                            let (value, cursor) = insert_images_markdown(
                                field.text(),
                                range.start,
                                range.end,
                                &images,
                            );
                            field.set_text(value, cx);
                            field.select(cursor..cursor, cx);
                        });
                        this.notes.save_error = None;
                        this.save_note_if_dirty(cx);
                    }
                    Ok(_) => {}
                    Err(err) => this.notes.save_error = Some(err.to_string()),
                }
                cx.notify();
            });
            if let Err(err) = landed {
                log::debug!("note images after app drop: {err:#}");
            }
        })
        .detach();
        cx.notify();
    }

    fn set_note_tags(&mut self, tags: Vec<String>, cx: &mut Context<Self>) {
        if tags != self.notes.tags {
            self.notes.tags = tags;
            self.save_note_if_dirty(cx);
            cx.notify();
        }
    }

    fn schedule_note_autosave(&mut self, cx: &mut Context<Self>) {
        self.notes.autosave_generation += 1;
        let generation = self.notes.autosave_generation;
        let timer = cx.background_executor().timer(AUTOSAVE_DELAY);
        cx.spawn(async move |this, cx| {
            timer.await;
            let saved = this.update(cx, |this, cx| {
                if this.notes.autosave_generation == generation {
                    this.save_note_if_dirty(cx);
                }
            });
            if let Err(err) = saved {
                log::debug!("note autosave after app drop: {err:#}");
            }
        })
        .detach();
    }

    /// The open note as its fields have it now: MonoCode's `draft`.
    pub(crate) fn note_draft(&self, cx: &App) -> Option<Note> {
        let note = self.notes.selected()?;
        let body = self.notes.body_input.read(cx).text().to_string();
        Some(Note {
            title: saved_title(self.notes.title_input.read(cx).text(), &body),
            body,
            tags: self.notes.tags.clone(),
            ..note.clone()
        })
    }

    /// Saves the open note when its fields differ from what is stored, so
    /// switching, creating or closing never drops edits.
    pub(crate) fn save_note_if_dirty(&mut self, cx: &mut Context<Self>) {
        let (Some(draft), Some(stored)) = (self.note_draft(cx), self.notes.selected()) else {
            return;
        };
        if draft.title != stored.title || draft.body != stored.body || draft.tags != stored.tags {
            self.save_note(draft, None, cx);
        }
    }

    /// Retry after a failed save.
    pub(crate) fn retry_note_save(&mut self, cx: &mut Context<Self>) {
        self.notes.save_error = None;
        if let Some(draft) = self.note_draft(cx) {
            self.save_note(draft, None, cx);
        }
        cx.notify();
    }

    /// MonoCode's project picker in `move` mode: the note now belongs to
    /// `project`.
    pub(crate) fn move_note_to_project(&mut self, project: &str, cx: &mut Context<Self>) {
        if let Some(draft) = self.note_draft(cx) {
            self.save_note(draft, Some(project.to_string()), cx);
        }
    }

    /// Stores `draft`; `project` moves it (`None` keeps where it is). Saves
    /// run on the database thread in the order they were asked for.
    fn save_note(&mut self, draft: Note, project: Option<String>, cx: &mut Context<Self>) {
        let upsert = NoteUpsert {
            id: draft.id,
            title: draft.title,
            body: draft.body,
            tags: draft.tags,
            source_session_id: draft.source_session_id,
            source_cwd: project,
        };
        self.db_then(
            cx,
            move |db| db.upsert_note(&upsert),
            |this, saved, cx| {
                match saved {
                    Ok(saved) => {
                        if let Some(note) = this.notes.items.iter_mut().find(|n| n.id == saved.id) {
                            let open = this.notes.selected_id.as_deref() == Some(saved.id.as_str());
                            *note = saved;
                            sort_notes(&mut this.notes.items);
                            if open {
                                this.notes.save_error = None;
                            }
                        }
                    }
                    Err(err) => {
                        log::error!("upsert_note failed: {err:#}");
                        this.notes.save_error = Some(format!("Could not save note: {err}"));
                    }
                }
                cx.notify();
            },
        );
    }

    pub(crate) fn delete_note(&mut self, id: &str, cx: &mut Context<Self>) {
        self.notes.pending_delete = None;
        // The note is going: its unsaved edits go with it.
        if self.notes.selected_id.as_deref() == Some(id) {
            self.notes.autosave_generation += 1;
            self.notes.selected_id = None;
        }
        let (request, id) = (self.next_note_list(), id.to_string());
        self.db_then(
            cx,
            move |db| {
                db.delete_note(&id)?;
                // The note is gone either way; its images are only tidied up.
                if let Some(dir) = crate::storage::data_dir()
                    && let Err(err) = remove_note_images(&dir, &id)
                {
                    log::warn!("could not remove the images of note {id}: {err:#}");
                }
                db.list_notes()
            },
            move |this, listed, cx| match listed {
                Ok(items) => this.show_notes(request, items, cx),
                Err(err) => {
                    log::error!("delete_note failed: {err:#}");
                    this.notes.load_error = Some(format!("Could not delete the note: {err}"));
                    this.refresh_notes(cx);
                }
            },
        );
        cx.notify();
    }

    /// MonoCode "Add to chat": a new thread carrying the note as a card.
    pub(crate) fn add_selected_note_to_chat(&mut self, cx: &mut Context<Self>) {
        if let Some(note) = self.note_draft(cx) {
            self.save_note_if_dirty(cx);
            self.add_note_to_chat(&note, cx);
        }
    }

    /// When the open note was last saved, for "Updated …".
    pub(crate) fn note_updated(&self) -> Option<String> {
        let note = self.notes.selected()?;
        Some(crate::ui::relative_time::since(note.updated_at, now_ms()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn note(title: &str, body: &str, tags: &[&str]) -> Note {
        Note {
            id: "n".into(),
            slug: "release-plan".into(),
            title: title.into(),
            body: body.into(),
            tags: tags.iter().map(|t| t.to_string()).collect(),
            source_cwd: Some("/work/storefront".into()),
            ..Default::default()
        }
    }

    #[test]
    fn titles_come_from_the_first_heading_or_line() {
        assert_eq!(note_title("intro\n\n## The **Plan**\nmore"), "The Plan");
        assert_eq!(
            note_title("\n---\n[Ship](https://x.dev) on `Friday`"),
            "Ship on Friday"
        );
        assert_eq!(note_title("```\ncode\n```\nafter"), "after");
        assert_eq!(note_title("![shot](a.png)\n\nreal"), "real");
        assert_eq!(note_title("  \n"), "Untitled");
        // `#hashtag` is not a heading.
        assert_eq!(note_title("#tag first"), "#tag first");
        assert_eq!(note_title(&"x".repeat(300)).chars().count(), 200);
    }

    #[test]
    fn previews_skip_headings_fences_and_the_title() {
        let body = "# Plan\nPlan\n- ship *it*\n```\ncode\n```\n+ then rest";
        assert_eq!(note_preview(body, "Plan"), "ship it then rest");
        assert_eq!(note_preview("# Only a heading", "Only a heading"), "");
        let long = note_preview(&"word ".repeat(60), "t");
        assert_eq!(long.chars().count(), 120);
        assert!(long.ends_with('…'));
    }

    #[test]
    fn tags_are_normalized_like_monocode() {
        assert_eq!(
            normalize_note_tags(&["  #Release Plan ", "release-plan", "", "##x", "a b  c-"]),
            ["release-plan", "x", "a-b-c"]
        );
        let many: Vec<String> = (0..30).map(|n| format!("t{n}")).collect();
        assert_eq!(normalize_note_tags(&many).len(), MAX_NOTE_TAGS);
        assert_eq!(normalize_note_tags(&["x".repeat(80)])[0].len(), 48);
    }

    #[test]
    fn the_filter_reads_title_body_slug_tags_and_project() {
        let n = note("Plan", "Ship the Parser", &["rust"]);
        for query in ["", "parser", "rust", "#rust", "release-plan", "storefront"] {
            assert!(note_matches(&n, query), "{query}");
        }
        assert!(!note_matches(&n, "golang"));
    }

    #[test]
    fn projects_exclude_home_root_and_app_bundles() {
        let home = Some("/Users/me");
        assert!(looks_like_project("/Users/me/code/app", home));
        for path in [
            "",
            "/",
            "~",
            "/Users/me",
            "/Users/me/",
            "/Applications/X.app/Contents",
        ] {
            assert!(!looks_like_project(path, home), "{path}");
        }
        assert_eq!(note_project(&note("t", "", &[])), Some("storefront"));
    }

    #[test]
    fn windows_paths_name_their_folder_and_spot_home() {
        let windows: &[char] = &['/', '\\'];
        let home = Some(r"C:\Users\Me");
        assert_eq!(folder_name(r"C:\Users\Me\proj\", windows), Some("proj"));
        assert_eq!(folder_name("C:/Users/Me/proj", windows), Some("proj"));
        assert!(looks_like_project_in(r"C:\Users\Me\proj", home, windows));
        for path in [r"C:\Users\Me", r"C:\Users\Me\", r"c:\users\me"] {
            assert!(!looks_like_project_in(path, home, windows), "{path}");
        }
    }

    #[test]
    fn an_empty_title_is_taken_from_the_body() {
        assert_eq!(saved_title("  ", "# From body"), "From body");
        assert_eq!(saved_title(" Typed ", "# From body"), "Typed");
        assert_eq!(saved_title("", ""), "Untitled");
    }

    #[test]
    fn mentioned_notes_follow_the_prompt() {
        let plan = note("Release", "  Ship on Friday.\n", &[]);
        let other = Note {
            id: "o".into(),
            slug: "other".into(),
            title: " ".into(),
            body: "B".into(),
            ..Default::default()
        };
        let notes = [plan, other];
        assert_eq!(
            apply_notes_to_turn("check @note/release-plan, then @note/other \n", &notes),
            "check @note/release-plan, then @note/other\n\n---\nReferenced note \"Release\":\n\nShip on Friday.\nReferenced note \"Untitled\":\n\nB"
        );
        // Unknown slugs, repeats and mid-word marks add nothing.
        assert_eq!(
            apply_notes_to_turn("see @note/missing", &notes),
            "see @note/missing"
        );
        assert_eq!(
            note_slugs_in_text("@note/a @note/a x@note/b @note/ (@note/c)"),
            ["a"]
        );
    }

    #[test]
    fn headings_need_a_space_after_the_marks() {
        assert_eq!(atx_heading("## Two"), Some(" Two"));
        assert_eq!(atx_heading("   # indented"), Some(" indented"));
        assert_eq!(atx_heading("#"), Some(""));
        for line in ["#tag", "    # code", "####### seven", "plain"] {
            assert_eq!(atx_heading(line), None, "{line}");
        }
    }
}
