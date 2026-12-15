//! Local PDF tabs use PDFKit's `PDFView` in a native macOS container.

use std::path::Path;

use bencode_ui::buttons::{ButtonVariant, IconButton};
use bencode_ui::data_display::Badge;
use bencode_ui::feedback::EmptyState;
use bencode_ui::primitives::{Icon, IconName};
use bencode_ui::theme::{ActiveTheme, ControlSize, IconSize, TextSize};
use gpui::{AnyElement, Context, IntoElement, ParentElement, Styled, div};

use crate::app::BenCodeApp;
#[cfg(target_os = "macos")]
use crate::app::file_pane::PaneTab;
use crate::ui::scale::px;

pub fn is_pdf(path: &Path) -> bool {
    path.extension()
        .and_then(|s| s.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("pdf"))
}

/// Opens a local file in the OS default application (e.g. Preview on macOS).
pub fn open_in_default_app(path: &str) {
    if crate::remote::is_remote(path) {
        return;
    }
    #[cfg(target_os = "macos")]
    let result = std::process::Command::new("open").arg(path).spawn();
    #[cfg(target_os = "linux")]
    let result = std::process::Command::new("xdg-open").arg(path).spawn();
    #[cfg(target_os = "windows")]
    let result = std::process::Command::new("cmd")
        .args(["/C", "start", "", path])
        .spawn();
    if let Err(err) = result {
        log::warn!("Could not open {path} in default app: {err}");
    }
}

#[cfg(target_os = "macos")]
enum PdfEntry {
    Ready {
        viewer: std::rc::Rc<native::PdfViewer>,
        stamp: Option<(std::time::SystemTime, u64)>,
    },
    Error(String),
}

#[derive(Default)]
pub struct Pdfs {
    #[cfg(target_os = "macos")]
    entries: std::collections::HashMap<String, PdfEntry>,
}

impl Pdfs {
    pub fn open(&mut self, path: &str, window: &gpui::Window) {
        #[cfg(target_os = "macos")]
        {
            if crate::remote::is_remote(path) {
                self.entries.insert(
                    path.to_owned(),
                    PdfEntry::Error("Download this PDF to view it locally.".into()),
                );
                return;
            }
            let meta = match std::fs::metadata(path) {
                Ok(meta) => meta,
                Err(err) => {
                    self.entries
                        .insert(path.to_owned(), PdfEntry::Error(err.to_string()));
                    return;
                }
            };
            if !meta.is_file() {
                self.entries.insert(
                    path.to_owned(),
                    PdfEntry::Error("Not a regular file.".into()),
                );
                return;
            }
            let stamp = meta.modified().ok().map(|modified| (modified, meta.len()));
            if matches!(
                self.entries.get(path),
                Some(PdfEntry::Ready { stamp: current, .. }) if *current == stamp
            ) {
                return;
            }
            let entry = match native::PdfViewer::new(path, window) {
                Ok(viewer) => PdfEntry::Ready {
                    viewer: std::rc::Rc::new(viewer),
                    stamp,
                },
                Err(err) => {
                    log::warn!("Could not open PDF {path}: {err}");
                    PdfEntry::Error(err.to_string())
                }
            };
            self.entries.insert(path.to_owned(), entry);
        }
        #[cfg(not(target_os = "macos"))]
        let _ = (path, window);
    }

    #[cfg(target_os = "macos")]
    pub fn settle(&mut self, pane: &crate::app::file_pane::FilePane) {
        if self.entries.is_empty() {
            return;
        }
        let active = pane.active();
        self.entries.retain(|path, entry| {
            if matches!(active, Some(PaneTab::Pdf { path: p }) if p == path) {
                return true;
            }
            if let PdfEntry::Ready { viewer, .. } = entry {
                viewer.hide();
            }
            pane.entries()
                .iter()
                .any(|tab| matches!(&tab.tab, PaneTab::Pdf { path: p } if p == path))
        });
    }

    #[cfg(not(target_os = "macos"))]
    pub fn settle(&mut self, _: &crate::app::file_pane::FilePane) {}

    pub fn hide(&self) {
        #[cfg(target_os = "macos")]
        for entry in self.entries.values() {
            if let PdfEntry::Ready { viewer, .. } = entry {
                viewer.hide();
            }
        }
    }
}

impl BenCodeApp {
    pub(crate) fn render_pdf_tab(&self, path: &str, cx: &Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let colors = &theme.colors;
        let display_path =
            crate::ui::editor_pane::files::relative_to(&self.workspace(cx).cwd, path);
        let is_remote = crate::remote::is_remote(path);

        #[cfg(target_os = "macos")]
        let ready_viewer = match self.pdfs.entries.get(path) {
            Some(PdfEntry::Ready { viewer, .. }) => Some(viewer.clone()),
            _ => None,
        };

        let mut actions = div().flex_none().flex().items_center().gap_1();

        #[cfg(target_os = "macos")]
        if let Some(viewer) = ready_viewer.as_ref() {
            let pages = viewer.page_count();
            let page_label = if pages == 1 {
                "1 page".to_string()
            } else {
                format!("{pages} pages")
            };
            let zoom_out = viewer.clone();
            let fit = viewer.clone();
            let zoom_in = viewer.clone();
            actions = actions
                .child(Badge::new(page_label))
                .child(
                    IconButton::new("pdf-zoom-out", IconName::ZoomOut)
                        .size(ControlSize::Sm)
                        .variant(ButtonVariant::Ghost)
                        .tooltip("Zoom out")
                        .on_click(move |_, _, _| zoom_out.zoom_out()),
                )
                .child(
                    IconButton::new("pdf-fit", IconName::RotateCcw)
                        .size(ControlSize::Sm)
                        .variant(ButtonVariant::Ghost)
                        .tooltip("Fit to width")
                        .on_click(move |_, _, _| fit.fit()),
                )
                .child(
                    IconButton::new("pdf-zoom-in", IconName::ZoomIn)
                        .size(ControlSize::Sm)
                        .variant(ButtonVariant::Ghost)
                        .tooltip("Zoom in")
                        .on_click(move |_, _, _| zoom_in.zoom_in()),
                );
        }

        if !is_remote {
            let open_path = path.to_owned();
            actions = actions.child(
                IconButton::new("pdf-open-external", IconName::ExternalLink)
                    .size(ControlSize::Sm)
                    .variant(ButtonVariant::Ghost)
                    .tooltip("Open in default app")
                    .on_click(move |_, _, _| open_in_default_app(&open_path)),
            );
        }

        let toolbar = div()
            .flex_none()
            .flex()
            .items_center()
            .justify_between()
            .gap_2()
            .min_h(px(36.0))
            .w_full()
            .min_w_0()
            .overflow_hidden()
            .px_3()
            .py_1()
            .child(
                div()
                    .flex()
                    .flex_1()
                    .items_center()
                    .gap_1p5()
                    .min_w_0()
                    .text_size(theme.text_size(TextSize::Xs))
                    .text_color(colors.fg_muted)
                    .child(
                        div()
                            .flex_none()
                            .child(Icon::new(IconName::FileText).size(IconSize::Xs)),
                    )
                    .child(div().flex_1().min_w_0().truncate().child(display_path)),
            )
            .child(actions);

        #[cfg(target_os = "macos")]
        let body: AnyElement = if let Some(viewer) = ready_viewer {
            let obscured = self.browser.obscured.clone();
            let placed = viewer.clone();
            div()
                .flex_1()
                .min_h_0()
                .child(
                    gpui::canvas(
                        move |bounds, window, _| {
                            if bounds.intersects(&window.content_mask().bounds) {
                                placed.show(bounds);
                            } else {
                                placed.hide();
                            }
                        },
                        move |bounds, _, window, _| {
                            if !bounds.intersects(&window.content_mask().bounds) {
                                return;
                            }
                            if obscured.get() {
                                viewer.release_keys();
                            }
                            window.on_mouse_event(move |_: &gpui::MouseDownEvent, phase, _, _| {
                                if phase == gpui::DispatchPhase::Capture {
                                    viewer.release_keys();
                                }
                            });
                            window.paint_quad(gpui::fill(bounds, gpui::black()).border_color(
                                gpui_apple::metal_renderer::hole_punch_marker(!obscured.get()),
                            ));
                        },
                    )
                    .size_full(),
                )
                .into_any_element()
        } else {
            let message = match self.pdfs.entries.get(path) {
                Some(PdfEntry::Error(err)) => err.clone(),
                _ => "This PDF could not be opened.".into(),
            };
            div()
                .flex()
                .flex_1()
                .items_center()
                .justify_center()
                .child(
                    EmptyState::new("pdf-empty", IconName::FileText, "Could not open PDF")
                        .body(message),
                )
                .into_any_element()
        };

        #[cfg(not(target_os = "macos"))]
        let body: AnyElement = {
            let message = if is_remote {
                "Download this PDF to view it locally."
            } else {
                "In-app PDF viewing requires macOS. Use the button above to open in your default viewer."
            };
            div()
                .flex()
                .flex_1()
                .items_center()
                .justify_center()
                .child(
                    EmptyState::new("pdf-empty", IconName::FileText, "PDF preview unavailable")
                        .body(message),
                )
                .into_any_element()
        };

        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .child(toolbar)
            .child(body)
            .into_any_element()
    }
}

#[cfg(target_os = "macos")]
mod native {
    #![allow(unexpected_cfgs)]

    use std::cell::Cell;

    use anyhow::{Result, ensure};
    use objc::runtime::{Object, YES};
    use objc::{class, msg_send, sel, sel_impl};

    use crate::browser::container::Container;

    #[link(name = "PDFKit", kind = "framework")]
    unsafe extern "C" {}

    /// `kPDFDisplaySinglePageContinuous`: vertical scrolling across all pages.
    const DISPLAY_SINGLE_PAGE_CONTINUOUS: isize = 1;

    pub(super) struct PdfViewer {
        container: Container,
        view: *mut Object,
        page_count: usize,
        bounds: Cell<Option<gpui::Bounds<gpui::Pixels>>>,
    }

    impl PdfViewer {
        pub(super) fn new(path: &str, window: &gpui::Window) -> Result<Self> {
            let container = Container::new(window)?;
            let path = std::ffi::CString::new(path)?;
            // SAFETY: called on the AppKit thread. The container retains the
            // PDFView, which retains the PDFDocument until the tab closes.
            unsafe {
                let name: *mut Object =
                    msg_send![class!(NSString), stringWithUTF8String: path.as_ptr()];
                ensure!(!name.is_null(), "Invalid PDF path.");
                let url: *mut Object = msg_send![class!(NSURL), fileURLWithPath: name];
                ensure!(!url.is_null(), "Invalid PDF URL.");
                let doc: *mut Object = msg_send![class!(PDFDocument), alloc];
                let doc: *mut Object = msg_send![doc, initWithURL: url];
                ensure!(!doc.is_null(), "This file is not a valid PDF document.");
                let page_count: usize = msg_send![doc, pageCount];
                let view: *mut Object = msg_send![class!(PDFView), new];
                if view.is_null() {
                    let _: () = msg_send![doc, release];
                    anyhow::bail!("PDFView unavailable");
                }
                let _: () = msg_send![view, setDocument: doc];
                let _: () = msg_send![doc, release];
                let _: () = msg_send![view, setAutoScales: YES];
                let _: () = msg_send![view, setDisplayMode: DISPLAY_SINGLE_PAGE_CONTINUOUS];
                let _: () = msg_send![view, setDisplaysPageBreaks: YES];
                container.attach(view, true);
                let _: () = msg_send![view, release];
                Ok(Self {
                    container,
                    view,
                    page_count,
                    bounds: Cell::new(None),
                })
            }
        }

        pub(super) fn page_count(&self) -> usize {
            self.page_count
        }

        pub(super) fn zoom_in(&self) {
            // SAFETY: `self.view` is owned by `self.container` on the AppKit thread.
            unsafe {
                let _: () = msg_send![self.view, zoomIn: std::ptr::null_mut::<Object>()];
            }
        }

        pub(super) fn zoom_out(&self) {
            // SAFETY: `self.view` is owned by `self.container` on the AppKit thread.
            unsafe {
                let _: () = msg_send![self.view, zoomOut: std::ptr::null_mut::<Object>()];
            }
        }

        pub(super) fn fit(&self) {
            // SAFETY: `self.view` is owned by `self.container` on the AppKit thread.
            unsafe {
                let _: () = msg_send![self.view, setAutoScales: YES];
            }
        }

        pub(super) fn show(&self, bounds: gpui::Bounds<gpui::Pixels>) {
            let previous = self.bounds.replace(Some(bounds));
            if previous != Some(bounds) {
                self.container.set_frame(bounds);
            }
            if previous.is_none() {
                self.container.set_hidden(false);
            }
        }

        pub(super) fn release_keys(&self) {
            self.container.release_keys();
        }

        pub(super) fn hide(&self) {
            if self.bounds.take().is_some() {
                self.container.release_keys();
                self.container.set_hidden(true);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pdf_extensions() {
        for path in ["57 tem.pdf", "report.PDF", "/tmp/a/b.Pdf"] {
            assert!(is_pdf(Path::new(path)));
        }
        for path in ["doc.pdf.md", "doc.pdf/source", "pdf", "data.csv"] {
            assert!(!is_pdf(Path::new(path)));
        }
    }
}
