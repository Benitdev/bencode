//! What wry does not pass on from a WKWebView. A PNG of what it shows
//! (`takeSnapshotWithConfiguration:`): the page draws in WebKit's own
//! process, so the view cannot be drawn into a bitmap from here. And its
//! address without panicking on `nil`, whether it is loading, whether it
//! has the keyboard, and a reload that skips the cache.

#![allow(unexpected_cfgs)]

use std::cell::RefCell;
use std::ffi::{CStr, CString, c_char};
use std::os::unix::ffi::OsStrExt as _;
use std::path::Path;

use anyhow::{Result, anyhow};
use block::ConcreteBlock;
use objc::runtime::{BOOL, NO, Object};
use objc::{class, msg_send, sel, sel_impl};
use wry::WebViewExtMacOS;

type Id = *mut Object;

/// `NSBitmapImageFileTypePNG`.
const PNG: usize = 4;

/// The widest a snapshot may be, for a view `view_width` points wide.
pub struct Limit {
    pub view_width: f64,
    pub max_pixels: u32,
}

/// `WKWebView.URL.absoluteString`, or `None` when WebKit has no committed
/// address yet (e.g. an initial load that failed or has not committed).
/// wry's `WebView::url` unwraps `WKWebView.URL` and panics on `nil`.
pub fn url(view: &wry::WebView) -> Option<String> {
    let webview = view.webview();
    let webview: Id = &*webview as *const _ as Id;
    unsafe { ns_url_string(msg_send![webview, URL]) }
}

unsafe fn ns_url_string(ns_url: Id) -> Option<String> {
    if ns_url.is_null() {
        return None;
    }
    unsafe {
        let absolute: Id = msg_send![ns_url, absoluteString];
        if absolute.is_null() {
            return None;
        }
        let utf8: *const c_char = msg_send![absolute, UTF8String];
        if utf8.is_null() {
            return None;
        }
        let text = CStr::from_ptr(utf8).to_string_lossy();
        (!text.is_empty()).then(|| text.into_owned())
    }
}

/// Shows a local file that may use what is below `root`. A plain load of its
/// address, which is all wry offers, does not say what WebKit may read.
pub fn load_file(view: &wry::WebView, file: &Path, root: &Path) -> Result<()> {
    let webview = view.webview();
    let webview: Id = &*webview as *const _ as Id;
    unsafe {
        let (file, root) = (file_url(file)?, file_url(root)?);
        let _: Id = msg_send![webview, loadFileURL: file allowingReadAccessToURL: root];
    }
    Ok(())
}

/// Whether the view's page is `file`, at any anchor of it.
pub fn shows_file(view: &wry::WebView, file: &Path) -> bool {
    let webview = view.webview();
    let webview: Id = &*webview as *const _ as Id;
    unsafe {
        let shown: Id = msg_send![webview, URL];
        let Ok(file) = file_url(file) else {
            return false;
        };
        if shown.is_null() {
            return false;
        }
        let is_file: BOOL = msg_send![shown, isFileURL];
        let (shown, file): (Id, Id) = (msg_send![shown, path], msg_send![file, path]);
        if is_file == NO || shown.is_null() {
            return false;
        }
        let same: BOOL = msg_send![shown, isEqualToString: file];
        same != NO
    }
}

unsafe fn file_url(path: &Path) -> Result<Id> {
    let path = CString::new(path.as_os_str().as_bytes())?;
    unsafe {
        let name: Id = msg_send![class!(NSString), stringWithUTF8String: path.as_ptr()];
        if name.is_null() {
            return Err(anyhow!("the path is not valid text"));
        }
        Ok(msg_send![class!(NSURL), fileURLWithPath: name])
    }
}

/// `WKWebView.isLoading`: a load asked for, under way, or neither.
pub fn is_loading(view: &wry::WebView) -> bool {
    let webview = view.webview();
    let webview: Id = &*webview as *const _ as Id;
    let loading: BOOL = unsafe { msg_send![webview, isLoading] };
    loading != NO
}

/// `WKWebView.reloadFromOrigin`: every file asked of the server again. A
/// plain reload keeps what was served `immutable` without asking, and a
/// dev server may rebuild such a file under the same address (Vite's
/// pre-bundled dependencies keep their `?v=`).
pub fn reload_from_origin(view: &wry::WebView) {
    let webview = view.webview();
    let webview: Id = &*webview as *const _ as Id;
    // The navigation it returns is followed like any load's.
    let _navigation: Id = unsafe { msg_send![webview, reloadFromOrigin] };
}

/// Whether the view, or a view inside it, is its window's first responder.
pub fn has_keys(view: &wry::WebView) -> bool {
    let webview = view.webview();
    let webview: Id = &*webview as *const _ as Id;
    unsafe {
        let window: Id = msg_send![webview, window];
        if window.is_null() {
            return false;
        }
        let responder: Id = msg_send![window, firstResponder];
        if responder.is_null() {
            return false;
        }
        if responder == webview {
            return true;
        }
        // A window or a text field's editor is a responder but no view.
        let is_view: BOOL = msg_send![responder, isKindOfClass: class!(NSView)];
        if is_view == NO {
            return false;
        }
        let inside: BOOL = msg_send![responder, isDescendantOf: webview];
        inside != NO
    }
}

/// A configuration that keeps the snapshot within `limit`, or nil when it
/// already is: WebKit draws `snapshotWidth` points at the window's scale,
/// so the PNG made on the main thread is the small one.
unsafe fn configuration(webview: Id, limit: &Limit) -> Id {
    let nil: Id = std::ptr::null_mut();
    unsafe {
        let window: Id = msg_send![webview, window];
        if window.is_null() {
            return nil;
        }
        let scale: f64 = msg_send![window, backingScaleFactor];
        let max = f64::from(limit.max_pixels);
        if scale <= 0.0 || limit.view_width * scale <= max {
            return nil;
        }
        let width: Id = msg_send![class!(NSNumber), numberWithDouble: max / scale];
        let config: Id = msg_send![class!(WKSnapshotConfiguration), new];
        let _: () = msg_send![config, setSnapshotWidth: width];
        config
    }
}

/// Asks WebKit for a snapshot; `done` gets the PNG on the main thread.
pub fn take(
    view: &wry::WebView,
    limit: Option<Limit>,
    done: impl FnOnce(Result<Vec<u8>>) + 'static,
) {
    let webview = view.webview();
    let webview: Id = &*webview as *const _ as Id;
    let done = RefCell::new(Some(done));
    let handler = ConcreteBlock::new(move |image: Id, _error: Id| {
        let Some(done) = done.borrow_mut().take() else {
            return;
        };
        if image.is_null() {
            done(Err(anyhow!("WebKit took no snapshot (is the page shown?)")));
            return;
        }
        done(unsafe { png_bytes(image) });
    })
    .copy();
    unsafe {
        let config = match &limit {
            Some(limit) => configuration(webview, limit),
            None => std::ptr::null_mut(),
        };
        let _: () =
            msg_send![webview, takeSnapshotWithConfiguration: config completionHandler: &*handler];
        if !config.is_null() {
            // WebKit read it; `new` left this owning it.
            let _: () = msg_send![config, release];
        }
    }
}

/// An `NSImage` as PNG bytes, through its TIFF and a bitmap rep.
unsafe fn png_bytes(image: Id) -> Result<Vec<u8>> {
    unsafe {
        let tiff: Id = msg_send![image, TIFFRepresentation];
        if tiff.is_null() {
            return Err(anyhow!("the snapshot has no bitmap"));
        }
        let rep: Id = msg_send![class!(NSBitmapImageRep), imageRepWithData: tiff];
        if rep.is_null() {
            return Err(anyhow!("the snapshot has no bitmap"));
        }
        let properties: Id = msg_send![class!(NSDictionary), dictionary];
        let png: Id = msg_send![rep, representationUsingType: PNG properties: properties];
        if png.is_null() {
            return Err(anyhow!("the snapshot could not be made a PNG"));
        }
        let length: usize = msg_send![png, length];
        let bytes: *const u8 = msg_send![png, bytes];
        if bytes.is_null() || length == 0 {
            return Err(anyhow!("the snapshot is empty"));
        }
        Ok(std::slice::from_raw_parts(bytes, length).to_vec())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ns_url_string_handles_nil_and_valid_urls() {
        objc::rc::autoreleasepool(|| unsafe {
            assert_eq!(ns_url_string(std::ptr::null_mut()), None);

            let raw: Id = msg_send![
                class!(NSString),
                stringWithUTF8String: c"http://localhost:3000/app?q=1#top".as_ptr()
            ];
            let ns_url: Id = msg_send![class!(NSURL), URLWithString: raw];
            assert_eq!(
                ns_url_string(ns_url).as_deref(),
                Some("http://localhost:3000/app?q=1#top")
            );
        });
    }
}
