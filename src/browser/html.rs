//! The preview of a local HTML file: a WKWebView in a box of its own, like a
//! browser tab's (`container.rs`), that opens the file from disk so its
//! styles, scripts and pictures load. WebKit lets it read below one folder
//! only, and its scripts cannot fetch other files. Cookies and storage are
//! gone with the view.
//!
//! A link does not lead the preview away: a script of ours hands the ones the
//! user follows to the app (`reports.rs`).

use std::cell::Cell;
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result};
use gpui::{Bounds, Pixels};
use tokio::sync::mpsc::UnboundedSender;
use wry::{NewWindowResponse, WebViewBuilder};

#[cfg(target_os = "macos")]
const REPORTS: &str = r#"(() => {
  const post = (message) => window.webkit.messageHandlers.bencode.postMessage(JSON.stringify(message));
  const focused = (e) => { if (e.isTrusted) post({ type: 'focused' }); };
  window.addEventListener('mousedown', focused, true);
  window.addEventListener('focus', focused);
  document.addEventListener('click', (e) => {
    const a = e.target && e.target.closest ? e.target.closest('a[href]') : null;
    if (!a || !e.isTrusted || e.defaultPrevented) return;
    let url;
    try { url = new URL(a.getAttribute('href'), document.baseURI); } catch (_) { return; }
    if (url.protocol === 'file:' ? url.pathname === location.pathname : !/^https?:$/.test(url.protocol)) return;
    e.preventDefault();
    post({ type: 'open-link', url: url.href });
  });
})();"#;

#[derive(Debug)]
pub enum HtmlEvent {
    /// The user pressed in the page: it has the keyboard now.
    Focused,
    /// A web page or local file (`file://`) the page links to.
    OpenLink(String),
}

pub struct HtmlPage {
    view: wry::WebView,
    /// Dropped after the view it holds.
    #[cfg(target_os = "macos")]
    container: super::container::Container,
    placed: Cell<Option<(Bounds<Pixels>, bool)>>,
    file: PathBuf,
    root: PathBuf,
}

impl HtmlPage {
    /// A hidden view showing `file`, which may use what is below `root`.
    pub fn build(
        file: &Path,
        root: &Path,
        window: &gpui::Window,
        events: UnboundedSender<HtmlEvent>,
    ) -> Result<Self> {
        #[cfg(target_os = "macos")]
        let container = super::container::Container::new(window)?;
        #[cfg(target_os = "macos")]
        let parent = &container;
        #[cfg(not(target_os = "macos"))]
        let parent = window;
        let opened = events.clone();
        let view = WebViewBuilder::new()
            .with_visible(cfg!(target_os = "macos"))
            .with_incognito(true)
            // Pages in frames pass here too.
            .with_navigation_handler(|url| {
                ["file:", "http:", "https:", "about:", "data:", "blob:"]
                    .iter()
                    .any(|scheme| url.starts_with(scheme))
            })
            .with_new_window_req_handler(move |url, _| {
                send(&opened, HtmlEvent::OpenLink(url));
                NewWindowResponse::Deny
            })
            .build_as_child(parent)
            .context("the preview could not be created")?;
        #[cfg(target_os = "macos")]
        {
            container.fill(&view);
            let report = move |body: &str| {
                if let Some(event) = read_message(body) {
                    send(&events, event);
                }
            };
            super::reports::install(&view, REPORTS, Box::new(report))?;
            super::snapshot::load_file(&view, file, root)?;
        }
        #[cfg(not(target_os = "macos"))]
        let _ = events;
        Ok(Self {
            view,
            #[cfg(target_os = "macos")]
            container,
            placed: Cell::new(None),
            file: file.into(),
            root: root.into(),
        })
    }

    /// Reads the file and everything it uses from disk again, where the page
    /// is scrolled to. A page whose script led it elsewhere comes back.
    pub fn reload(&self) {
        #[cfg(target_os = "macos")]
        if super::snapshot::shows_file(&self.view, &self.file) {
            super::snapshot::reload_from_origin(&self.view);
        } else if let Err(err) = super::snapshot::load_file(&self.view, &self.file, &self.root) {
            log::warn!("html preview: reload failed: {err:#}");
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = (&self.file, &self.root);
            if let Err(err) = self.view.reload() {
                log::warn!("html preview: reload failed: {err}");
            }
        }
    }

    /// Puts the view over `bounds` (window coordinates), or hides it.
    pub fn place(&self, bounds: Bounds<Pixels>, visible: bool) {
        if self.placed.get() == Some((bounds, visible)) {
            return;
        }
        let shown = self.placed.get().is_some_and(|(_, shown)| shown);
        self.placed.set(Some((bounds, visible)));
        #[cfg(target_os = "macos")]
        {
            if visible {
                self.container.set_frame(bounds);
            }
            if visible != shown {
                if !visible {
                    self.release_keys();
                }
                self.container.set_hidden(!visible);
            }
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = shown;
            if let Err(err) = self.view.set_visible(visible) {
                log::warn!("html preview: could not show or hide: {err}");
            }
        }
    }

    /// Hides the view (it is not drawn this frame).
    pub fn hide(&self) {
        if let Some((bounds, true)) = self.placed.get() {
            self.place(bounds, false);
        }
    }

    /// Whether the page has the keyboard (the user pressed in it last).
    pub fn has_keys(&self) -> bool {
        #[cfg(target_os = "macos")]
        return self.container.has_keys();
        #[cfg(not(target_os = "macos"))]
        false
    }

    /// Gives the keyboard back to the window (a press anywhere GPUI draws).
    pub fn release_keys(&self) {
        #[cfg(target_os = "macos")]
        self.container.release_keys();
    }
}

impl Drop for HtmlPage {
    fn drop(&mut self) {
        self.release_keys();
    }
}

fn send(events: &UnboundedSender<HtmlEvent>, event: HtmlEvent) {
    if events.send(event).is_err() {
        log::debug!("html preview: event after its file closed");
    }
}

fn read_message(body: &str) -> Option<HtmlEvent> {
    let message: serde_json::Value = serde_json::from_str(body).ok()?;
    match message.get("type")?.as_str()? {
        "focused" => Some(HtmlEvent::Focused),
        "open-link" => Some(HtmlEvent::OpenLink(message.get("url")?.as_str()?.into())),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_page_can_only_report_a_press_or_a_link() {
        assert!(matches!(
            read_message(r#"{"type":"focused"}"#),
            Some(HtmlEvent::Focused)
        ));
        assert!(matches!(
            read_message(r#"{"type":"open-link","url":"file:///tmp/b.html"}"#),
            Some(HtmlEvent::OpenLink(url)) if url == "file:///tmp/b.html"
        ));
        for other in ["", "[]", r#"{"type":"picked"}"#, r#"{"type":"open-link"}"#] {
            assert!(read_message(other).is_none(), "{other}");
        }
    }
}
