//! Virtualized table preview for CSV and TSV files in the editor pane.

use std::path::Path;
use std::rc::Rc;

use bencode_ui::feedback::EmptyState;
use bencode_ui::primitives::IconName;
use bencode_ui::theme::ActiveTheme;
use gpui::{
    AnyElement, Context, FontWeight, IntoElement, ParentElement, SharedString, Styled, div,
    prelude::*,
};

use crate::app::BenCodeApp;
use crate::ui::scale::px;
use crate::ui::tokens::{Fill, Ink, Text, Tone as _};

const ROW_HEIGHT: f32 = 28.0;
const HEADER_HEIGHT: f32 = 30.0;
const COL_MIN_WIDTH: f32 = 76.0;
const COL_MAX_WIDTH: f32 = 300.0;
const CHAR_WIDTH_ESTIMATE: f32 = 7.4;
const CELL_PAD_X: f32 = 22.0;
const WIDTH_SAMPLE_ROWS: usize = 200;

pub fn is_csv_path(path: &str) -> bool {
    Path::new(path)
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("csv") || ext.eq_ignore_ascii_case("tsv"))
}

// Bound both the number of elements per rendered row and the parsed heap.
const MAX_COLUMNS: usize = 128;
const MAX_CELLS: usize = 500_000;

pub(super) enum CsvPreviewCache {
    Loading {
        _task: gpui::Task<()>,
    },
    Limited(&'static str),
    Ready {
        table: Rc<CsvTable>,
        scroll: gpui::UniformListScrollHandle,
    },
}

#[derive(Debug, PartialEq)]
pub(super) struct CsvTable {
    headers: Vec<SharedString>,
    rows: Vec<Vec<SharedString>>,
    col_widths: Vec<f32>,
    delimiter: u8,
}

impl CsvTable {
    fn col_count(&self) -> usize {
        self.col_widths.len()
    }

    fn row_gutter_width(&self) -> f32 {
        let digits = self.rows.len().max(1).ilog10() as usize + 1;
        ((digits as f32) * 8.0 + 24.0).max(44.0)
    }

    fn total_width(&self) -> f32 {
        self.row_gutter_width() + self.col_widths.iter().sum::<f32>()
    }

    fn delimiter_label(&self) -> Option<&'static str> {
        match self.delimiter {
            b';' => Some("Semicolon-delimited"),
            b'\t' => Some("Tab-delimited"),
            _ => None,
        }
    }
}

/// Chooses `,`, `;`, or `\t` from the file extension and first few lines.
fn detect_delimiter(path: &str, text: &str) -> u8 {
    if Path::new(path)
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("tsv"))
    {
        return b'\t';
    }
    let text = text.strip_prefix('\u{FEFF}').unwrap_or(text);
    let sample: Vec<&str> = text
        .lines()
        .filter(|line| !line.trim().is_empty())
        .take(10)
        .collect();
    if sample.is_empty() {
        return b',';
    }
    let score = |delim: u8| -> usize {
        let counts: Vec<usize> = sample
            .iter()
            .map(|line| count_unquoted(line.as_bytes(), delim))
            .collect();
        let first = counts[0];
        if first == 0 {
            return 0;
        }
        let consistent = counts.iter().filter(|&&c| c == first).count();
        consistent * 1000 + first
    };
    let comma = score(b',');
    let semi = score(b';');
    let tab = score(b'\t');
    if tab > comma && tab >= semi {
        b'\t'
    } else if semi > comma {
        b';'
    } else {
        b','
    }
}

fn count_unquoted(bytes: &[u8], delim: u8) -> usize {
    let mut in_quotes = false;
    let mut count = 0;
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'"' {
            if in_quotes && bytes.get(i + 1) == Some(&b'"') {
                i += 2;
                continue;
            }
            in_quotes = !in_quotes;
        } else if !in_quotes && bytes[i] == delim {
            count += 1;
        }
        i += 1;
    }
    count
}

/// RFC 4180 CSV/TSV parser supporting quoted fields, escaped quotes (`""`),
/// and embedded newlines.
fn parse_csv(text: &str, delimiter: u8) -> Result<CsvTable, &'static str> {
    let text = text.strip_prefix('\u{FEFF}').unwrap_or(text);
    let mut records = parse_records(text, delimiter)?;
    if records.is_empty() {
        return Ok(CsvTable {
            headers: Vec::new(),
            rows: Vec::new(),
            col_widths: Vec::new(),
            delimiter,
        });
    }
    let headers = records.remove(0);
    let rows = records;
    let col_count = rows.iter().map(Vec::len).fold(headers.len(), usize::max);
    let col_widths = (0..col_count)
        .map(|col| {
            let max_chars = std::iter::once(&headers)
                .chain(rows.iter().take(WIDTH_SAMPLE_ROWS))
                .filter_map(|row| row.get(col))
                .map(|cell| cell.chars().count())
                .max()
                .unwrap_or(0);
            ((max_chars as f32) * CHAR_WIDTH_ESTIMATE + CELL_PAD_X)
                .clamp(COL_MIN_WIDTH, COL_MAX_WIDTH)
        })
        .collect();
    Ok(CsvTable {
        headers,
        rows,
        col_widths,
        delimiter,
    })
}

fn parse_records(text: &str, delimiter: u8) -> Result<Vec<Vec<SharedString>>, &'static str> {
    if text.is_empty() {
        return Ok(Vec::new());
    }
    let bytes = text.as_bytes();
    let mut records = Vec::new();
    let mut row = Vec::new();
    let mut field = String::new();
    let mut i = 0;
    let mut in_quotes = false;
    let mut field_start = true;

    let mut cells = 0;
    let mut push_field = |row: &mut Vec<SharedString>, field: &mut String| {
        if row.len() >= MAX_COLUMNS {
            return Err("More than 128 columns. Switch to Source to view the full file.");
        }
        if cells >= MAX_CELLS {
            return Err("More than 500,000 cells. Switch to Source to view the full file.");
        }
        cells += 1;
        row.push(SharedString::from(single_line_cell(field)));
        field.clear();
        Ok(())
    };

    while i < bytes.len() {
        let b = bytes[i];
        if in_quotes {
            if b == b'"' {
                if bytes.get(i + 1) == Some(&b'"') {
                    field.push('"');
                    i += 2;
                } else {
                    in_quotes = false;
                    i += 1;
                }
            } else {
                let ch = text[i..].chars().next().unwrap();
                field.push(ch);
                i += ch.len_utf8();
            }
            continue;
        }
        if field_start && b == b'"' {
            in_quotes = true;
            field_start = false;
            i += 1;
            continue;
        }
        if b == delimiter {
            push_field(&mut row, &mut field)?;
            field_start = true;
            i += 1;
        } else if b == b'\r' {
            push_field(&mut row, &mut field)?;
            records.push(std::mem::take(&mut row));
            field_start = true;
            i += if bytes.get(i + 1) == Some(&b'\n') {
                2
            } else {
                1
            };
        } else if b == b'\n' {
            push_field(&mut row, &mut field)?;
            records.push(std::mem::take(&mut row));
            field_start = true;
            i += 1;
        } else {
            let ch = text[i..].chars().next().unwrap();
            field.push(ch);
            field_start = false;
            i += ch.len_utf8();
        }
    }
    if !field_start || !row.is_empty() {
        push_field(&mut row, &mut field)?;
        records.push(row);
    }
    Ok(records)
}

fn single_line_cell(raw: &str) -> String {
    if !raw.contains(['\n', '\r']) {
        return raw.to_owned();
    }
    raw.replace("\r\n", " ↵ ").replace(['\n', '\r'], " ↵ ")
}

impl BenCodeApp {
    /// Virtualized table preview for CSV/TSV buffers.
    pub(super) fn render_csv_preview(
        &self,
        path: &str,
        handle: &super::EditorHandle,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let mut cache = handle.csv_preview.borrow_mut();
        if cache.is_none() {
            let source = handle.entity.read(cx).text().to_owned();
            let key = path.to_owned();
            let csv_path = key.clone();
            let parse = cx
                .background_executor()
                .spawn(async move { parse_csv(&source, detect_delimiter(&csv_path, &source)) });
            // Edits, reloads and closing the tab drop the task before it can
            // install stale rows. Keep only the parsed table after completion.
            let task = cx.spawn(async move |this, cx| {
                let result = parse.await;
                if let Err(err) = this.update(cx, |app, cx| {
                    if let Some(handle) = app.editor.files.get_handle_mut(&key) {
                        *handle.csv_preview.get_mut() = Some(match result {
                            Ok(table) => CsvPreviewCache::Ready {
                                table: Rc::new(table),
                                scroll: gpui::UniformListScrollHandle::new(),
                            },
                            Err(message) => CsvPreviewCache::Limited(message),
                        });
                        app.redraw_regions(&[crate::ui::region::Region::FilePane], cx);
                    }
                }) {
                    log::debug!("CSV preview closed: {err:#}");
                }
            });
            *cache = Some(CsvPreviewCache::Loading { _task: task });
        }
        let (table, scroll) = match cache.as_ref().expect("csv preview cache populated") {
            CsvPreviewCache::Ready { table, scroll } => (table.clone(), scroll),
            CsvPreviewCache::Loading { .. } => {
                return div()
                    .p_3()
                    .text_size(Text::Base.px())
                    .text_color(cx.theme().colors.fg.ink(Ink::Secondary))
                    .child(gpui::component::live_region::LiveRegion::new(
                        "csv-preview-loading",
                        "Loading table…",
                    ))
                    .into_any_element();
            }
            CsvPreviewCache::Limited(message) => {
                return div()
                    .p_3()
                    .text_size(Text::Base.px())
                    .text_color(cx.theme().colors.fg.ink(Ink::Secondary))
                    .child(*message)
                    .into_any_element();
            }
        };
        if table.headers.is_empty() && table.rows.is_empty() {
            return div()
                .flex()
                .flex_1()
                .items_center()
                .justify_center()
                .child(EmptyState::new(
                    "csv-empty",
                    IconName::FileSpreadsheet,
                    "Empty CSV file",
                ))
                .into_any_element();
        }

        let colors = &cx.theme().colors;
        let fg = colors.fg;
        let surface = colors.surface;
        let border = fg.fill(Fill::Line);
        let stripe = fg.fill(Fill::Faint);
        let gutter_w = table.row_gutter_width();
        let total_w = table.total_width();
        let col_count = table.col_count();
        let row_count = table.rows.len();

        let mut summary = format!(
            "{row_count} {} · {col_count} {}",
            if row_count == 1 { "row" } else { "rows" },
            if col_count == 1 { "column" } else { "columns" }
        );
        if let Some(delim) = table.delimiter_label() {
            summary.push_str(" · ");
            summary.push_str(delim);
        }

        let header_row = div()
            .flex_none()
            .flex()
            .items_center()
            .h(px(HEADER_HEIGHT))
            .w_full()
            .bg(surface)
            .border_b_1()
            .border_color(fg.fill(Fill::Strong))
            .text_size(Text::Sm.px())
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(fg.ink(Ink::Strong))
            .child(
                div()
                    .flex_none()
                    .w(px(gutter_w))
                    .h_full()
                    .px_2()
                    .flex()
                    .items_center()
                    .justify_end()
                    .border_r_1()
                    .border_color(border)
                    .text_color(fg.ink(Ink::Muted))
                    .child("#"),
            )
            .children((0..col_count).map(|col| {
                let width = table.col_widths[col];
                let label = table
                    .headers
                    .get(col)
                    .cloned()
                    .unwrap_or_else(|| SharedString::from(format!("Col {}", col + 1)));
                div()
                    .flex_none()
                    .w(px(width))
                    .h_full()
                    .px_2()
                    .flex()
                    .items_center()
                    .overflow_hidden()
                    .border_r_1()
                    .border_color(border)
                    .child(div().min_w_0().truncate().child(label))
            }));

        let list_table = table.clone();
        let mono_family = cx.theme().mono_family.clone();
        let list_id = SharedString::from(format!("csv-rows:{path}"));
        let rows = gpui::uniform_list(list_id, row_count, move |range, _window, _cx| {
            range
                .map(|row_ix| {
                    let row = &list_table.rows[row_ix];
                    div()
                        .flex()
                        .items_center()
                        .h(px(ROW_HEIGHT))
                        .w_full()
                        .when(row_ix % 2 == 1, |el| el.bg(stripe))
                        .border_b_1()
                        .border_color(border)
                        .text_size(Text::Sm.px())
                        .text_color(fg.ink(Ink::Body))
                        .child(
                            div()
                                .flex_none()
                                .w(px(gutter_w))
                                .h_full()
                                .px_2()
                                .flex()
                                .items_center()
                                .justify_end()
                                .border_r_1()
                                .border_color(border)
                                .font_family(mono_family.clone())
                                .text_color(fg.ink(Ink::Muted))
                                .child(SharedString::from((row_ix + 1).to_string())),
                        )
                        .children((0..col_count).map(|col| {
                            let width = list_table.col_widths[col];
                            let value = row.get(col).cloned().unwrap_or_default();
                            div()
                                .flex_none()
                                .w(px(width))
                                .h_full()
                                .px_2()
                                .flex()
                                .items_center()
                                .overflow_hidden()
                                .border_r_1()
                                .border_color(border)
                                .child(div().min_w_0().truncate().child(value))
                        }))
                        .into_any_element()
                })
                .collect()
        })
        .track_scroll(scroll)
        .flex_1()
        .min_h_0()
        .w_full();

        gpui::component::v_flex()
            .flex_1()
            .min_h_0()
            .w_full()
            .child(
                div()
                    .flex_none()
                    .px_3()
                    .py_1()
                    .border_b_1()
                    .border_color(border)
                    .text_size(Text::Sm.px())
                    .text_color(fg.ink(Ink::Muted))
                    .child(summary),
            )
            .child(
                div()
                    .id(SharedString::from(format!("csv-x-scroll:{path}")))
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .overflow_x_scroll()
                    .child(
                        gpui::component::v_flex()
                            .h_full()
                            .w(px(total_w))
                            .min_w_full()
                            .child(header_row)
                            .child(rows),
                    ),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn csv_path_detection() {
        assert!(is_csv_path("57_tem.csv"));
        assert!(is_csv_path("export/data.CSV"));
        assert!(is_csv_path("sheet.tsv"));
        assert!(!is_csv_path("notes.md"));
        assert!(!is_csv_path("report.pdf"));
    }

    #[test]
    fn parses_rfc4180_quoted_fields_bom_and_newlines() {
        let input =
            "\u{FEFF}id,name,note\r\n1,\"Tem \"\"57\"\"\",\"line1\nline2\"\r\n2,Plain,ok\r\n";
        let table = parse_csv(input, b',').unwrap();
        assert_eq!(table.headers, vec!["id", "name", "note"]);
        assert_eq!(table.rows.len(), 2);
        assert_eq!(table.rows[0], vec!["1", "Tem \"57\"", "line1 ↵ line2"]);
        assert_eq!(table.rows[1], vec!["2", "Plain", "ok"]);
    }

    #[test]
    fn preserves_empty_quoted_record_with_or_without_newline() {
        for end in ["", "\n", "\r\n"] {
            let input = format!("name\nAlice\n\"\"{end}");
            let table = parse_csv(&input, b',').unwrap();
            assert_eq!(table.rows.len(), 2);
            assert_eq!(table.rows[1], vec![""]);
        }
    }

    #[test]
    fn rejects_excessive_table_sizes() {
        assert!(parse_csv(&",".repeat(MAX_COLUMNS - 1), b',').is_ok());
        assert!(parse_csv(&",".repeat(MAX_COLUMNS), b',').is_err());
        assert!(
            parse_csv(
                &format!("{}\n", ",".repeat(99)).repeat(MAX_CELLS / 100 + 1),
                b','
            )
            .is_err()
        );
    }

    #[test]
    fn detects_semicolon_and_tab_delimiters() {
        assert_eq!(detect_delimiter("a.csv", "a;b;c\n1;2;3\n"), b';');
        assert_eq!(detect_delimiter("a.csv", "a,b,c\n1,2,3\n"), b',');
        assert_eq!(detect_delimiter("a.tsv", "a,b\tc\n1,2\t3\n"), b'\t');
    }
}
