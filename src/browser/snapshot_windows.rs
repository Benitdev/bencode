//! What wry does not pass on from WebView2, as `snapshot.rs` does for
//! WebKit: a PNG of what the page shows (`CapturePreview`), whether it is
//! loading (between `NavigationStarting` and `NavigationCompleted`),
//! whether it has the keyboard (the controller's `GotFocus`/`LostFocus`),
//! and a reload that skips the cache (DevTools' `Page.reload`).

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::io::Cursor;
use std::rc::Rc;

use anyhow::{Result, anyhow};
use webview2_com::Microsoft::Web::WebView2::Win32::{
    COREWEBVIEW2_CAPTURE_PREVIEW_IMAGE_FORMAT_PNG, ICoreWebView2, ICoreWebView2Controller,
};
use webview2_com::{
    CallDevToolsProtocolMethodCompletedHandler, CapturePreviewCompletedHandler,
    FocusChangedEventHandler, NavigationCompletedEventHandler, NavigationStartingEventHandler,
};
use windows::Win32::System::Com::{IStream, STATFLAG_NONAME, STATSTG, STREAM_SEEK_SET};
use windows::Win32::UI::Shell::SHCreateMemStream;
use windows::core::{Interface as _, w};
use wry::WebViewExtWindows as _;

/// The widest a snapshot may be, for a view `view_width` points wide.
pub struct Limit {
    #[allow(dead_code)]
    pub view_width: f64,
    pub max_pixels: u32,
}

/// What the handlers saw, and the tokens that take them off again.
struct Watched {
    loading: Rc<Cell<bool>>,
    focused: Rc<Cell<bool>>,
    starting: i64,
    completed: i64,
    got_focus: i64,
    lost_focus: i64,
}

thread_local! {
    /// By the page's `ICoreWebView2`; WebView2 calls back on the UI thread,
    /// where pages are built.
    static VIEWS: RefCell<HashMap<usize, Watched>> = RefCell::new(HashMap::new());
}

fn key(view: &wry::WebView) -> usize {
    view.webview().as_raw() as usize
}

/// Follows the page's loads and focus, until `forget`. Called as the page
/// is built, before WebView2 has run its first navigation's events.
pub fn watch(view: &wry::WebView) {
    let webview = view.webview();
    let controller = view.controller();
    let loading = Rc::new(Cell::new(false));
    let focused = Rc::new(Cell::new(false));
    let mut watched = Watched {
        loading: loading.clone(),
        focused: focused.clone(),
        starting: 0,
        completed: 0,
        got_focus: 0,
        lost_focus: 0,
    };
    let started = loading.clone();
    let starting = NavigationStartingEventHandler::create(Box::new(move |_, _| {
        started.set(true);
        Ok(())
    }));
    let completed = NavigationCompletedEventHandler::create(Box::new(move |_, _| {
        loading.set(false);
        Ok(())
    }));
    let gained = focused.clone();
    let got_focus = FocusChangedEventHandler::create(Box::new(move |_, _| {
        gained.set(true);
        Ok(())
    }));
    let lost_focus = FocusChangedEventHandler::create(Box::new(move |_, _| {
        focused.set(false);
        Ok(())
    }));
    // SAFETY: a live WebView2 and controller, and handlers they keep a
    // reference to until removed.
    let added = unsafe {
        webview
            .add_NavigationStarting(&starting, &mut watched.starting)
            .and_then(|()| webview.add_NavigationCompleted(&completed, &mut watched.completed))
            .and_then(|()| controller.add_GotFocus(&got_focus, &mut watched.got_focus))
            .and_then(|()| controller.add_LostFocus(&lost_focus, &mut watched.lost_focus))
    };
    if let Err(err) = added {
        log::warn!("browser: could not follow the page's loads and focus: {err}");
    }
    VIEWS.with_borrow_mut(|views| views.insert(key(view), watched));
}

/// Takes the handlers `watch` added off the page (the tab is going).
pub fn forget(view: &wry::WebView) {
    let Some(watched) = VIEWS.with_borrow_mut(|views| views.remove(&key(view))) else {
        return;
    };
    remove(&view.webview(), &view.controller(), &watched);
}

fn remove(webview: &ICoreWebView2, controller: &ICoreWebView2Controller, watched: &Watched) {
    // SAFETY: tokens `watch` got from this WebView2 and controller; a token
    // never added (0) is ignored by WebView2.
    let removed = unsafe {
        webview
            .remove_NavigationStarting(watched.starting)
            .and_then(|()| webview.remove_NavigationCompleted(watched.completed))
            .and_then(|()| controller.remove_GotFocus(watched.got_focus))
            .and_then(|()| controller.remove_LostFocus(watched.lost_focus))
    };
    if let Err(err) = removed {
        log::debug!("browser: page handlers: {err}");
    }
}

/// Whether a navigation started and has not finished, failed or not.
pub fn is_loading(view: &wry::WebView) -> bool {
    VIEWS.with_borrow(|views| views.get(&key(view)).is_some_and(|w| w.loading.get()))
}

/// Whether the page has the keyboard.
pub fn has_keys(view: &wry::WebView) -> bool {
    VIEWS.with_borrow(|views| views.get(&key(view)).is_some_and(|w| w.focused.get()))
}

/// Every file asked of the server again, as `WKWebView.reloadFromOrigin`:
/// a plain reload keeps what was served `immutable` without asking.
pub fn reload_from_origin(view: &wry::WebView) {
    let webview = view.webview();
    let handler = CallDevToolsProtocolMethodCompletedHandler::create(Box::new(|result, _| {
        if let Err(err) = result {
            log::warn!("browser: reload failed: {err}");
        }
        Ok(())
    }));
    // SAFETY: a live WebView2, static strings and a handler it keeps.
    let asked = unsafe {
        webview.CallDevToolsProtocolMethod(
            w!("Page.reload"),
            w!(r#"{"ignoreCache":true}"#),
            &handler,
        )
    };
    if let Err(err) = asked {
        log::warn!("browser: reload not asked ({err}); reloading as usual");
        if let Err(err) = view.reload() {
            log::warn!("browser: reload failed: {err}");
        }
    }
}

/// Asks WebView2 for a PNG of the page; `done` gets it on the UI thread.
pub fn take(
    view: &wry::WebView,
    limit: Option<Limit>,
    done: impl FnOnce(Result<Vec<u8>>) + 'static,
) {
    let webview = view.webview();
    // SAFETY: an empty stream of WebView2's own kind, written by it.
    let Some(stream) = (unsafe { SHCreateMemStream(None) }) else {
        return done(Err(anyhow!("no memory for the snapshot")));
    };
    let done = Rc::new(RefCell::new(Some(done)));
    let finish = done.clone();
    let written = stream.clone();
    let handler = CapturePreviewCompletedHandler::create(Box::new(move |result| {
        if let Some(done) = finish.borrow_mut().take() {
            done(
                result
                    .map_err(|err| anyhow!("WebView2 took no snapshot: {err}"))
                    .and_then(|()| read_all(&written))
                    .and_then(|png| fit(png, limit.as_ref())),
            );
        }
        Ok(())
    }));
    // SAFETY: a live WebView2, a stream it writes, and a handler it keeps.
    let asked = unsafe {
        webview.CapturePreview(
            COREWEBVIEW2_CAPTURE_PREVIEW_IMAGE_FORMAT_PNG,
            &stream,
            &handler,
        )
    };
    if let Err(err) = asked
        && let Some(done) = done.borrow_mut().take()
    {
        done(Err(anyhow!("WebView2 took no snapshot: {err}")));
    }
}

/// Everything WebView2 wrote to `stream`.
fn read_all(stream: &IStream) -> Result<Vec<u8>> {
    let mut stat = STATSTG::default();
    // SAFETY: a memory stream, read from its start into a buffer its size.
    unsafe {
        stream.Stat(&mut stat, STATFLAG_NONAME)?;
        stream.Seek(0, STREAM_SEEK_SET, None)?;
        let mut bytes = vec![0u8; usize::try_from(stat.cbSize)?];
        let mut filled = 0;
        while filled < bytes.len() {
            let mut read = 0u32;
            let rest = &mut bytes[filled..];
            let ask = u32::try_from(rest.len()).unwrap_or(u32::MAX);
            stream
                .Read(rest.as_mut_ptr().cast(), ask, Some(&mut read))
                .ok()?;
            if read == 0 {
                break;
            }
            filled += read as usize;
        }
        bytes.truncate(filled);
        if bytes.is_empty() {
            return Err(anyhow!("the snapshot is empty"));
        }
        Ok(bytes)
    }
}

/// `png` no wider than the limit's pixels, scaled down when it is.
fn fit(png: Vec<u8>, limit: Option<&Limit>) -> Result<Vec<u8>> {
    let Some(limit) = limit else {
        return Ok(png);
    };
    let image = image::load_from_memory_with_format(&png, image::ImageFormat::Png)?;
    if image.width() <= limit.max_pixels || limit.max_pixels == 0 {
        return Ok(png);
    }
    let height =
        (u64::from(image.height()) * u64::from(limit.max_pixels) / u64::from(image.width())).max(1);
    let scaled = image.resize_exact(
        limit.max_pixels,
        u32::try_from(height)?,
        image::imageops::FilterType::Triangle,
    );
    let mut out = Cursor::new(Vec::new());
    scaled.write_to(&mut out, image::ImageFormat::Png)?;
    Ok(out.into_inner())
}
