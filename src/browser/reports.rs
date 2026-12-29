//! What an HTML preview's own script reports to the app. wry drops every
//! message of a page opened from disk (its `file:///` address has no host, so
//! the request wry wraps a message in is refused), so this adds a handler of
//! its own. Script and handler live in a content world apart from the page's:
//! the page's scripts cannot see or call them.

#![allow(unexpected_cfgs)]

use std::ffi::{CStr, CString, c_char, c_void};
use std::sync::OnceLock;

use anyhow::{Result, anyhow};
use objc::declare::ClassDecl;
use objc::runtime::{Class, Object, Sel, YES};
use objc::{class, msg_send, sel, sel_impl};
use wry::WebViewExtMacOS;

type Id = *mut Object;
type OnReport = Box<dyn Fn(&str)>;

/// `window.webkit.messageHandlers.bencode` in the world of its own.
const NAME: &CStr = c"bencode";
/// Where the class keeps its boxed `OnReport`.
const CALLBACK: &str = "callback";
/// `WKUserScriptInjectionTimeAtDocumentStart`.
const AT_START: isize = 0;

/// Runs `script` in every page `view` loads and gives `on_report` the text it
/// posts, on the main thread. Lives as long as the view.
pub fn install(view: &wry::WebView, script: &str, on_report: OnReport) -> Result<()> {
    let manager = view.manager();
    let manager: Id = &*manager as *const _ as Id;
    let script = CString::new(script)?;
    unsafe {
        let name: Id = msg_send![class!(NSString), stringWithUTF8String: NAME.as_ptr()];
        let source: Id = msg_send![class!(NSString), stringWithUTF8String: script.as_ptr()];
        let world: Id = msg_send![class!(WKContentWorld), worldWithName: name];
        let user_script: Id = msg_send![class!(WKUserScript), alloc];
        let user_script: Id = msg_send![user_script,
            initWithSource: source
            injectionTime: AT_START
            forMainFrameOnly: YES
            inContentWorld: world];
        if user_script.is_null() {
            return Err(anyhow!("the page's script could not be made"));
        }
        let _: () = msg_send![manager, addUserScript: user_script];
        let _: () = msg_send![user_script, release];
        let handler: Id = msg_send![handler_class(), new];
        (*handler).set_ivar(CALLBACK, Box::into_raw(Box::new(on_report)) as *mut c_void);
        // The manager keeps the handler.
        let _: () =
            msg_send![manager, addScriptMessageHandler: handler contentWorld: world name: name];
        let _: () = msg_send![handler, release];
    }
    Ok(())
}

fn handler_class() -> &'static Class {
    static CLASS: OnceLock<&'static Class> = OnceLock::new();
    CLASS.get_or_init(|| {
        let mut decl = ClassDecl::new("BenCodePageReports", class!(NSObject))
            .expect("the report handler class is declared once");
        decl.add_ivar::<*mut c_void>(CALLBACK);
        unsafe {
            decl.add_method(
                sel!(userContentController:didReceiveScriptMessage:),
                received as extern "C" fn(&Object, Sel, Id, Id),
            );
            decl.add_method(sel!(dealloc), dealloc as extern "C" fn(&Object, Sel));
        }
        decl.register()
    })
}

extern "C" fn received(this: &Object, _: Sel, _manager: Id, message: Id) {
    unsafe {
        let callback = *this.get_ivar::<*mut c_void>(CALLBACK) as *const OnReport;
        let body: Id = msg_send![message, body];
        if callback.is_null() || body.is_null() {
            return;
        }
        let is_text: objc::runtime::BOOL = msg_send![body, isKindOfClass: class!(NSString)];
        if is_text != YES {
            return;
        }
        let utf8: *const c_char = msg_send![body, UTF8String];
        if !utf8.is_null() {
            (*callback)(&CStr::from_ptr(utf8).to_string_lossy());
        }
    }
}

extern "C" fn dealloc(this: &Object, _: Sel) {
    unsafe {
        let callback = *this.get_ivar::<*mut c_void>(CALLBACK) as *mut OnReport;
        if !callback.is_null() {
            drop(Box::from_raw(callback));
        }
        let _: () = msg_send![super(this, class!(NSObject)), dealloc];
    }
}
