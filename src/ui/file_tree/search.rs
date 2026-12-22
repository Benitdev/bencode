//! MonoCode `ProjectSearch`: Search in files, shown in the Explorer tab in
//! place of the tree. A back row, the query with Match case / Whole word /
//! Regex, include and exclude globs, a status line, then the matches
//! grouped by file; a click opens the match in the editor.

use bencode_ui::buttons::IconButton;
use bencode_ui::primitives::{Icon, IconName};
use bencode_ui::theme::{ActiveTheme, ControlSize, IconSize};
use gpui::component::{collapsible::Collapsible, live_region::LiveRegion};
use gpui::prelude::*;
use gpui::{
    AnyElement, Context, Entity, FontWeight, HighlightStyle, Hsla, IntoElement, SharedString,
    StyledText, div, relative,
};

use super::{ENTRY_ICON, GLYPH, resolve_entry_icon};
use crate::app::BenCodeApp;
use crate::app::project_search::SearchToggle;
use crate::project_search::SearchMatch;
use crate::ui::scale::px;
use crate::ui::tokens::{Fill, Ink, Text, Tone as _};
use crate::ui::virtual_rows;

/// A file's two lines: its name, then its folder path.
const FILE_ROW: f32 = 44.0;
const MATCH_ROW: f32 = 22.0;

enum Row {
    File { first: usize, count: usize },
    Match(usize),
}

/// Only indices refer to matches. Group and measure once per completed query.
#[derive(Default)]
pub(crate) struct SearchRows {
    rows: Vec<Row>,
    offsets: virtual_rows::RowOffsets,
    summary: SharedString,
}

impl SearchRows {
    pub(crate) fn new(matches: &[SearchMatch], truncated: bool) -> Self {
        let mut rows = Vec::with_capacity(matches.len());
        let mut first = 0;
        for group in matches.chunk_by(|a, b| a.relative == b.relative) {
            rows.push(Row::File {
                first,
                count: group.len(),
            });
            rows.extend((first..first + group.len()).map(Row::Match));
            first += group.len();
        }
        let offsets = virtual_rows::RowOffsets::new(rows.iter().map(|row| match row {
            Row::File { .. } => FILE_ROW,
            Row::Match(_) => MATCH_ROW,
        }));
        let files = rows.len() - matches.len();
        let plural = |n: usize, word: &str| format!("{n} {word}{}", if n == 1 { "" } else { "s" });
        let summary = if matches.is_empty() {
            "No results".into()
        } else {
            format!(
                "{} in {}{}",
                plural(matches.len(), "result"),
                plural(files, "file"),
                if truncated { " (limited)" } else { "" }
            )
            .into()
        };
        Self {
            rows,
            offsets,
            summary,
        }
    }
}

impl BenCodeApp {
    pub fn render_project_search(&self, cx: &Context<Self>) -> AnyElement {
        let fg = cx.theme().colors.fg;
        let root = self.workspace_cwd();
        if matches!(root.trim(), "" | "~") {
            return div()
                .px_3()
                .py_2()
                .text_size(Text::Base.px())
                .text_color(fg.ink(Ink::Secondary))
                .child("No project folder")
                .into_any_element();
        }
        let stroke = fg.fill(Fill::Line);
        let search = &self.project_search;
        let filtered = !search.include_input.read(cx).text().trim().is_empty()
            || !search.exclude_input.read(cx).text().trim().is_empty();
        div()
            .id("project-search")
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap_1()
                    .px(px(6.0))
                    .py_1()
                    .border_b_1()
                    .border_color(stroke)
                    .child(
                        IconButton::new("project-search-back", IconName::ChevronLeft)
                            .size(ControlSize::Md)
                            .icon_size(IconSize::Md)
                            .muted()
                            .tooltip("Back to files")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.close_project_search(cx);
                            })),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(Text::Base.px())
                            .text_color(fg.ink(Ink::Secondary))
                            .child("Search in files"),
                    )
                    .when(filtered && !search.filters_open, |el| {
                        el.child(
                            div()
                                .text_size(Text::Xs.px())
                                .text_color(cx.theme().colors.accent)
                                .child("Filtered"),
                        )
                    })
                    .child(
                        IconButton::new(
                            "project-search-filters",
                            if search.filters_open {
                                IconName::ChevronDown
                            } else {
                                IconName::ChevronRight
                            },
                        )
                        .size(ControlSize::Md)
                        .muted()
                        .tooltip(if search.filters_open {
                            "Hide file filters"
                        } else {
                            "Show file filters"
                        })
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.project_search.filters_open = !this.project_search.filters_open;
                            this.redraw_regions(&[crate::ui::region::Region::Inspector], cx);
                        })),
                    ),
            )
            .child(
                Collapsible::new()
                    .open(search.filters_open)
                    .flex_none()
                    .gap_2()
                    .p_2()
                    .border_b_1()
                    .border_color(stroke)
                    .child(
                        field(&search.query_input, 12.0, fg)
                            .pr_1()
                            .child(self.render_project_search_toggle(SearchToggle::MatchCase, cx))
                            .child(self.render_project_search_toggle(SearchToggle::WholeWord, cx))
                            .child(self.render_project_search_toggle(SearchToggle::Regex, cx)),
                    )
                    .content(
                        gpui::component::v_flex()
                            .gap_2()
                            .child(field(&search.include_input, 11.0, fg))
                            .child(field(&search.exclude_input, 11.0, fg)),
                    ),
            )
            .child(self.render_project_search_status(cx))
            .child(self.render_project_search_results(cx))
            .into_any_element()
    }

    fn render_project_search_toggle(
        &self,
        toggle: SearchToggle,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let on = self.project_search.is_on(toggle);
        let (id, icon, tip) = match toggle {
            SearchToggle::MatchCase => ("search-match-case", IconName::CaseSensitive, "Match case"),
            SearchToggle::WholeWord => {
                ("search-whole-word", IconName::WholeWord, "Match whole word")
            }
            SearchToggle::Regex => ("search-regex", IconName::Regex, "Use regular expression"),
        };
        IconButton::new(id, icon)
            .size(ControlSize::Sm)
            .icon_size(GLYPH)
            .muted()
            .active(on)
            .tooltip(tip)
            .on_click(
                cx.listener(move |this, _, _, cx| this.toggle_project_search_option(toggle, cx)),
            )
    }

    fn render_project_search_status(&self, cx: &Context<Self>) -> impl IntoElement {
        let colors = &cx.theme().colors;
        let fg = colors.fg;
        let search = &self.project_search;
        let line = div()
            .flex()
            .flex_none()
            .items_center()
            .gap_2()
            .min_h(px(32.0))
            .px_3()
            .py(px(6.0))
            .text_size(Text::Sm.px())
            .text_color(fg.ink(Ink::Muted));
        if search.loading {
            return line
                .child(
                    Icon::new(IconName::LoaderCircle)
                        .size(IconSize::Xs)
                        .color(fg.ink(Ink::Muted)),
                )
                .child(LiveRegion::new("project-search-status", "Searching…"));
        }
        if let Some(error) = &search.error {
            return line.child(
                LiveRegion::new("project-search-status", error.clone())
                    .min_w_0()
                    .truncate()
                    .text_color(colors.danger),
            );
        }
        if search.searched.query.is_empty() {
            return line.child("Type to search across the project");
        }
        line.child(LiveRegion::new(
            "project-search-status",
            search.rows.summary.clone(),
        ))
    }

    fn render_project_search_results(&self, cx: &Context<Self>) -> impl IntoElement {
        let search = &self.project_search;
        let visible = search.rows.offsets.visible(&search.scroll, None);
        let matches = &search.result().matches;
        let built = search.rows.rows[visible.range.clone()]
            .iter()
            .map(|row| match *row {
                Row::File { first, count } => {
                    let relative = matches[first].relative.as_str();
                    let name = relative.rsplit('/').next().unwrap_or(relative);
                    render_file_row(name, relative, count, cx).into_any_element()
                }
                Row::Match(index) => self.render_match_row(index, &matches[index], cx),
            });
        crate::ui::scrollbar::framed(
            "project-search-scrollbar",
            &search.scroll,
            div()
                .id("project-search-results")
                .track_scroll(&search.scroll)
                .flex()
                .flex_col()
                .flex_1()
                .w_full()
                .min_h_0()
                .min_w_0()
                .overflow_y_scroll()
                .overflow_x_hidden()
                .child(div().flex_none().h(px(visible.above)))
                .children(built)
                .child(div().flex_none().h(px(visible.below))),
        )
    }

    fn render_match_row(&self, index: usize, hit: &SearchMatch, cx: &Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let fg = theme.colors.fg;
        let searched = &self.project_search.searched;
        // A regex's match length is unknown here; it is not marked.
        let len = if searched.regex {
            0
        } else {
            searched.query.len()
        };
        let preview = hit.preview.trim_end();
        let start = (hit.column as usize).saturating_sub(1);
        let mark =
            (len > 0 && preview.get(start..start + len).is_some()).then(|| start..start + len);
        let style = HighlightStyle {
            background_color: Some(theme.colors.accent.opacity(0.35)),
            color: Some(fg),
            ..Default::default()
        };
        let line = hit.line.to_string();
        let hit = hit.clone();
        div()
            .id(("search-match", index))
            .flex()
            .items_center()
            .gap_2()
            .h(px(MATCH_ROW))
            .px_2()
            .hover(move |s| s.bg(fg.fill(Fill::Hover)))
            .on_click(
                cx.listener(move |this, _, window, cx| this.open_search_match(&hit, window, cx)),
            )
            .font_family(theme.mono_family.clone())
            .text_size(Text::Sm.px())
            .child(
                div()
                    .w(px(28.0))
                    .flex_none()
                    .text_right()
                    .text_color(fg.ink(Ink::Faint))
                    .child(line),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_color(fg.ink(Ink::Strong))
                    .child(
                        StyledText::new(preview.to_string())
                            .with_highlights(mark.map(|range| (range, style))),
                    ),
            )
            .into_any_element()
    }
}

/// The file's icon, name and match count over its path.
fn render_file_row(name: &str, path: &str, count: usize, cx: &gpui::App) -> impl IntoElement {
    let colors = &cx.theme().colors;
    let fg = colors.fg;
    gpui::component::v_flex()
        .justify_center()
        .h(px(FILE_ROW))
        .px_2()
        .border_t_1()
        .border_color(fg.fill(Fill::Line))
        .child(
            gpui::component::h_flex()
                .gap(px(6.0))
                .child(resolve_entry_icon(name, false, false).size(ENTRY_ICON))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_size(Text::Base.px())
                        .text_color(fg)
                        .child(SharedString::from(name.to_string())),
                )
                .child(
                    div()
                        .flex_none()
                        .px(px(6.0))
                        .rounded_full()
                        .bg(colors.accent.opacity(0.2))
                        .text_size(Text::Xs.px())
                        .line_height(relative(1.6))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(colors.accent)
                        .child(count.to_string()),
                ),
        )
        .child(
            div()
                .truncate()
                .text_size(Text::Xs.px())
                .text_color(fg.ink(Ink::Muted))
                .child(SharedString::from(path.to_string())),
        )
}

/// MonoCode's search fields: a tinted box around the input.
fn field(input: &Entity<bencode_ui::forms::TextInput>, size: f32, fg: Hsla) -> gpui::Div {
    gpui::component::h_flex()
        .gap_1()
        .min_h(px(28.0))
        .pl_2()
        .rounded(px(6.0))
        .border_1()
        .border_color(fg.fill(Fill::Strong))
        .bg(fg.fill(Fill::Hover))
        .text_size(px(size))
        .child(div().flex_1().min_w_0().child(input.clone()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hit(relative: &str, line: u32) -> SearchMatch {
        SearchMatch {
            relative: relative.into(),
            line,
            column: 1,
            preview: String::new(),
        }
    }

    #[test]
    fn matches_group_under_their_file() {
        let matches = [hit("src/a.rs", 1), hit("src/a.rs", 4), hit("b.md", 2)];
        let layout = SearchRows::new(&matches, false);
        let rows = layout.rows;
        let shape: Vec<String> = rows
            .iter()
            .map(|row| match row {
                Row::File { first, count } => format!(
                    "{}:{count}",
                    matches[*first].relative.rsplit('/').next().unwrap()
                ),
                Row::Match(ix) => matches[*ix].line.to_string(),
            })
            .collect();
        assert_eq!(shape, ["a.rs:2", "1", "4", "b.md:1", "2"]);
        assert_eq!(
            SearchRows::new(&matches, false).summary.as_ref(),
            "3 results in 2 files"
        );
        assert_eq!(
            SearchRows::new(&matches[..1], true).summary.as_ref(),
            "1 result in 1 file (limited)"
        );
        assert_eq!(SearchRows::new(&[], false).summary.as_ref(), "No results");
    }
}
