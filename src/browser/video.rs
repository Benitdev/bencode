//! Local video tabs use AVKit's playback controls and streaming file reader.
use crate::app::BenCodeApp;
#[cfg(target_os = "macos")]
use crate::app::file_pane::PaneTab;
use gpui::{AnyElement, IntoElement};
use std::path::Path;

pub fn is_video(path: &Path) -> bool {
    matches!(
        path.extension()
            .and_then(|s| s.to_str())
            .map(str::to_ascii_lowercase)
            .as_deref(),
        Some("mp4" | "mov" | "m4v")
    )
}

#[derive(Default)]
pub struct Videos {
    #[cfg(target_os = "macos")]
    players: std::collections::HashMap<String, std::rc::Rc<native::Player>>,
}

impl Videos {
    pub fn open(&mut self, path: &str, window: &gpui::Window) {
        #[cfg(target_os = "macos")]
        if !crate::remote::is_remote(path) && !self.players.contains_key(path) {
            match native::Player::new(path, window) {
                Ok(player) => {
                    self.players
                        .insert(path.to_owned(), std::rc::Rc::new(player));
                }
                Err(err) => log::warn!("Could not open video: {err}"),
            }
        }
        #[cfg(not(target_os = "macos"))]
        let _ = (path, window);
    }
    #[cfg(target_os = "macos")]
    pub fn settle(&mut self, pane: &crate::app::file_pane::FilePane) {
        if self.players.is_empty() {
            return;
        }
        let active = pane.active();
        self.players.retain(|path, player| {
            if matches!(active, Some(PaneTab::Video { path: p }) if p == path) {
                return true;
            }
            player.hide();
            pane.entries()
                .iter()
                .any(|entry| matches!(&entry.tab, PaneTab::Video { path: p } if p == path))
        });
    }
    #[cfg(not(target_os = "macos"))]
    pub fn settle(&mut self, _: &crate::app::file_pane::FilePane) {}
    pub fn hide(&self) {
        #[cfg(target_os = "macos")]
        for player in self.players.values() {
            player.hide();
        }
    }
}

impl BenCodeApp {
    pub(crate) fn render_video_tab(&self, path: &str) -> AnyElement {
        use gpui::{ParentElement, Styled, div};
        #[cfg(target_os = "macos")]
        if let Some(player) = self.videos.players.get(path).cloned() {
            let obscured = self.browser.obscured.clone();
            let placed = player.clone();
            return div()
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
                                player.release_keys();
                            }
                            window.on_mouse_event(move |_: &gpui::MouseDownEvent, phase, _, _| {
                                if phase == gpui::DispatchPhase::Capture {
                                    player.release_keys();
                                }
                            });
                            window.paint_quad(gpui::fill(bounds, gpui::black()).border_color(
                                gpui_apple::metal_renderer::hole_punch_marker(!obscured.get()),
                            ));
                        },
                    )
                    .size_full(),
                )
                .into_any_element();
        }
        let message = if crate::remote::is_remote(path) {
            "Download this video to play it locally."
        } else {
            "This video could not be opened. Local playback requires macOS."
        };
        div()
            .flex_1()
            .flex()
            .items_center()
            .justify_center()
            .child(message)
            .into_any_element()
    }
}

#[cfg(target_os = "macos")]
mod native {
    #![allow(unexpected_cfgs)]
    use crate::browser::container::Container;
    use anyhow::{Result, ensure};
    use objc::{class, msg_send, runtime::Object, sel, sel_impl};
    use std::cell::Cell;
    #[link(name = "AVKit", kind = "framework")]
    unsafe extern "C" {}
    #[link(name = "AVFoundation", kind = "framework")]
    unsafe extern "C" {}

    pub(super) struct Player {
        container: Container,
        player: *mut Object,
        bounds: Cell<Option<gpui::Bounds<gpui::Pixels>>>,
    }
    impl Player {
        pub(super) fn new(path: &str, window: &gpui::Window) -> Result<Self> {
            let container = Container::new(window)?;
            let path = std::ffi::CString::new(path)?;
            // SAFETY: called on the AppKit thread. The container retains the
            // player view, which retains the AVPlayer until the tab closes.
            unsafe {
                let name: *mut Object =
                    msg_send![class!(NSString),stringWithUTF8String:path.as_ptr()];
                let url: *mut Object = msg_send![class!(NSURL),fileURLWithPath:name];
                let player: *mut Object = msg_send![class!(AVPlayer),playerWithURL:url];
                ensure!(!player.is_null(), "AVPlayer unavailable");
                let view: *mut Object = msg_send![class!(AVPlayerView), new];
                ensure!(!view.is_null(), "AVPlayerView unavailable");
                let _: () = msg_send![view,setPlayer:player];
                container.attach(view, true);
                let _: () = msg_send![view, release];
                Ok(Self {
                    container,
                    player,
                    bounds: Cell::new(None),
                })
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
                // SAFETY: the view still owns the player here.
                unsafe {
                    let _: () = msg_send![self.player, pause];
                }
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
    fn video_extensions() {
        for path in ["PDB0320-SP9-repro.mp4", "my clip.MOV", "a.M4V"] {
            assert!(is_video(Path::new(path)));
        }
        for path in ["clip.mp4.md", "clip.mp4/source", "clip", "clip.png"] {
            assert!(!is_video(Path::new(path)));
        }
    }
}
