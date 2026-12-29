//! The Preview of an HTML file (BenCode's own): the page as a browser shows it
//! (`browser/html.rs`). It opens the file on disk, not the buffer, so that
//! relative styles and pictures work; a save or an outside change reloads it.

use std::path::Path;
use std::rc::Rc;

use bencode_ui::feedback::EmptyState;
use bencode_ui::primitives::IconName;
use gpui::{
    AnyElement, Context, DispatchPhase, IntoElement, MouseDownEvent, ParentElement, Styled, Window,
    canvas, div,
};

use super::preview::FileViewMode;
use crate::app::BenCodeApp;
use crate::app::file_pane::PaneTab;
use crate::browser::html::{HtmlEvent, HtmlPage};

pub(super) struct HtmlPreview {
    /// `Err`: why there is no page.
    page: Result<Rc<HtmlPage>, String>,
    /// The `disk_hash` it shows.
    shown: u64,
}

pub fn is_html_path(path: &str) -> bool {
    cfg!(target_os = "macos")
        && !crate::remote::is_remote(path)
        && Path::new(path)
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("html") || ext.eq_ignore_ascii_case("htm"))
}

/// The folder a page may use files of: its project, or its own folder when it
/// is not in the project.
fn read_root<'a>(file: &'a Path, project: &'a str) -> &'a Path {
    let project = Path::new(project);
    if project.is_absolute() && file.starts_with(project) {
        project
    } else {
        file.parent().unwrap_or(file)
    }
}

impl super::EditorHandle {
    pub(super) fn previews_html(&self) -> bool {
        self.abs_path.to_str().is_some_and(is_html_path)
    }

    fn html_page(&self) -> Option<Rc<HtmlPage>> {
        self.html_preview.borrow().as_ref()?.page.clone().ok()
    }
}

impl BenCodeApp {
    /// Readies the page the file pane is about to draw and hides the others.
    pub(crate) fn sync_html_preview(&self, window: &mut Window, cx: &mut Context<Self>) {
        let active = match self.file_pane.active() {
            Some(PaneTab::File { path }) => Some(path.as_str()),
            _ => None,
        };
        for file in self.editor.files.iter() {
            let handle = &file.handle;
            let drawn = active == Some(file.path.as_str())
                && handle.previews_html()
                && self.file_view_mode(&file.path) == FileViewMode::Preview;
            if !drawn {
                if let Some(page) = handle.html_page() {
                    page.hide();
                }
                continue;
            }
            let mut preview = handle.html_preview.borrow_mut();
            match preview.as_mut() {
                Some(HtmlPreview {
                    page: Ok(page),
                    shown,
                }) => {
                    if *shown != handle.disk_hash {
                        *shown = handle.disk_hash;
                        page.reload();
                    }
                }
                Some(HtmlPreview { shown, .. }) if *shown == handle.disk_hash => {}
                _ => {
                    let page = self
                        .build_html_page(&file.path, &handle.abs_path, window, cx)
                        .map(Rc::new)
                        .map_err(|err| {
                            log::warn!("no preview of {}: {err:#}", file.path);
                            format!("{err:#}")
                        });
                    *preview = Some(HtmlPreview {
                        page,
                        shown: handle.disk_hash,
                    });
                }
            }
        }
    }

    pub(crate) fn hide_html_previews(&self) {
        for file in self.editor.files.iter() {
            if let Some(page) = file.handle.html_page() {
                page.hide();
            }
        }
    }

    fn build_html_page(
        &self,
        path: &str,
        file: &Path,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> anyhow::Result<HtmlPage> {
        let (events, mut received) = tokio::sync::mpsc::unbounded_channel();
        let project = self.workspace_cwd();
        let page = HtmlPage::build(file, read_root(file, &project), window, events)?;
        let path = path.to_string();
        // Ends with the page, which holds the only senders.
        cx.spawn_in(window, async move |this, cx| {
            while let Some(event) = received.recv().await {
                let landed = this.update_in(cx, |this, window, cx| {
                    this.on_html_event(&path, event, window, cx)
                });
                if landed.is_err() {
                    break;
                }
            }
        })
        .detach();
        Ok(page)
    }

    fn on_html_event(
        &mut self,
        path: &str,
        event: HtmlEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let page = (self.editor.files.get(path)).and_then(|f| f.handle.html_page());
        // A page that lost the keyboard since does not get it back.
        if !page.is_some_and(|page| page.has_keys()) {
            return;
        }
        match event {
            HtmlEvent::Focused => {
                self.file_pane_focused = true;
                if !self.focus_handle.is_focused(window) {
                    window.focus(&self.focus_handle, cx);
                }
            }
            HtmlEvent::OpenLink(url) if url.starts_with("file:") => {
                if let Some((file, _)) = crate::ui::transcript::markdown::link_file(&url) {
                    self.open_file_in_editor(&file, window, cx);
                }
            }
            HtmlEvent::OpenLink(url) => crate::browser::open_web_url(&url, cx),
        }
    }

    pub(super) fn reload_html_preview(&self, path: &str) {
        if let Some(page) = (self.editor.files.get(path)).and_then(|f| f.handle.html_page()) {
            page.reload();
        }
    }

    /// The page's box: a hole in what GPUI draws, with the native view behind.
    pub(super) fn render_html_preview(&self, handle: &super::EditorHandle) -> AnyElement {
        let page = match handle.html_preview.borrow().as_ref() {
            Some(HtmlPreview { page: Ok(page), .. }) => page.clone(),
            preview => {
                let why = preview.and_then(|preview| preview.page.as_ref().err().cloned());
                return div()
                    .flex()
                    .flex_1()
                    .items_center()
                    .justify_center()
                    .child(
                        EmptyState::new("html-empty", IconName::FileCode, "No preview")
                            .body(why.unwrap_or_default()),
                    )
                    .into_any_element();
            }
        };
        let pressed = page.clone();
        let obscured = self.browser.obscured.clone();
        let obscured_paint = obscured.clone();
        canvas(
            move |bounds, window, _| {
                let in_view = bounds.intersects(&window.content_mask().bounds);
                page.place(bounds, in_view);
                if in_view && obscured.get() {
                    page.release_keys();
                }
            },
            move |bounds, _, window, _| {
                #[cfg(target_os = "macos")]
                if bounds.intersects(&window.content_mask().bounds) {
                    window.paint_quad(gpui::fill(bounds, gpui::black()).border_color(
                        gpui_apple::metal_renderer::hole_punch_marker(!obscured_paint.get()),
                    ));
                }
                #[cfg(not(target_os = "macos"))]
                let _ = (bounds, &obscured_paint);
                window.on_mouse_event(move |_: &MouseDownEvent, phase, _, _| {
                    if phase == DispatchPhase::Capture {
                        pressed.release_keys();
                    }
                });
            },
        )
        .size_full()
        .into_any_element()
    }
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;

    #[test]
    fn html_files_on_this_machine_have_a_preview() {
        for path in ["a.html", "/tmp/report.HTML", "docs/old.htm"] {
            assert!(is_html_path(path), "{path}");
        }
        for path in ["html", "a.html.md", "page.xhtml.txt", "App.vue"] {
            assert!(!is_html_path(path), "{path}");
        }
    }

    #[test]
    fn a_page_uses_files_of_its_project_or_its_own_folder() {
        let root = |file, project| read_root(Path::new(file), project).to_path_buf();
        assert_eq!(root("/p/docs/a.html", "/p"), Path::new("/p"));
        assert_eq!(root("/tmp/x/a.html", "/p"), Path::new("/tmp/x"));
        assert_eq!(root("/project/a.html", "/p"), Path::new("/project"));
        assert_eq!(root("/tmp/x/a.html", ""), Path::new("/tmp/x"));
    }
}
