//! MonoCode `notifications.rs`: desktop notifications through
//! `UNUserNotificationCenter`, which reports the real permission and hands a
//! click back through its delegate. The center only exists for a bundled
//! app: run from `cargo run`, BenCode has no bundle id and notifications
//! are `Unsupported`. On Windows, toasts (`platform` below). Blocking
//! calls; run them on a background executor.

#[cfg(target_os = "macos")]
use std::time::Duration;

/// MonoCode `NotificationPermission`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Permission {
    /// Never asked, or not answered yet.
    #[default]
    Prompt,
    Granted,
    /// Declined at the prompt, or alerts switched off in System Settings.
    Denied,
    /// No notification center (not running as BenCode.app).
    Unsupported,
}

/// What a click on a notification asks for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Click {
    Session(String),
    Reminder { session_id: String, due_at: i64 },
}

const SESSION_PREFIX: &str = "session:";
const REMINDER_PREFIX: &str = "reminder:";

/// A thread's notification id. Each gets a fresh suffix: reusing one
/// replaces the previous banner, and macOS drops replacements that land
/// while the app is frontmost.
pub fn session_identifier(session_id: &str) -> String {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    format!("{SESSION_PREFIX}{session_id}/{nanos}")
}

/// MonoCode's reminder id: `reminder:<session>:<due>`.
pub fn reminder_identifier(session_id: &str, due_at: i64) -> String {
    format!("{REMINDER_PREFIX}{session_id}:{due_at}")
}

pub fn parse_click(identifier: &str) -> Option<Click> {
    if let Some(rest) = identifier.strip_prefix(SESSION_PREFIX) {
        let id = rest.split('/').next().unwrap_or(rest);
        return (!id.is_empty()).then(|| Click::Session(id.to_string()));
    }
    let (session_id, due_at) = identifier.strip_prefix(REMINDER_PREFIX)?.rsplit_once(':')?;
    Some(Click::Reminder {
        session_id: session_id.to_string(),
        due_at: due_at.parse().ok()?,
    })
}

/// A dispatch still unanswered by now has lost to the in-app cue.
#[cfg(target_os = "macos")]
const DISPATCH_TIMEOUT: Duration = Duration::from_secs(5);

#[cfg(windows)]
pub use platform::register_app_id;
pub use platform::{install_delegate, open_settings, permission, request_permission, show};

/// Windows toasts through WinRT's `ToastNotificationManager`. An unpackaged
/// app shows them under an AppUserModelID it registers for itself in the
/// user's registry (its name in the banner and in Settings ›
/// Notifications); a click reaches the toast's `Activated` handler while
/// BenCode runs. Blocking calls; run them on a background executor.
#[cfg(windows)]
mod platform {
    use std::collections::VecDeque;
    use std::sync::{Mutex, OnceLock};

    use anyhow::{Context as _, Result, bail};
    use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
    use windows::Data::Xml::Dom::XmlDocument;
    use windows::Foundation::TypedEventHandler;
    use windows::UI::Notifications::{
        NotificationSetting, ToastNotification, ToastNotificationManager, ToastNotifier,
    };
    use windows::core::{HSTRING, IInspectable};

    use super::Permission;

    /// BenCode's AppUserModelID: the taskbar groups its windows under it and
    /// Windows files its toasts under it.
    const APP_ID: &str = "Kozocom.BenCode";
    /// Toasts kept alive so their `Activated` handlers still fire; Windows
    /// drops the handler with the last reference.
    const KEPT: usize = 32;

    /// Names this process `APP_ID` and registers the id once, so toasts and
    /// the taskbar show "BenCode". Idempotent; failures only log.
    pub fn register_app_id() {
        static DONE: OnceLock<()> = OnceLock::new();
        DONE.get_or_init(|| {
            if let Err(err) = registry::register(APP_ID, "BenCode") {
                log::warn!("notifications: could not register {APP_ID}: {err}");
            }
            let id = HSTRING::from(APP_ID);
            // SAFETY: a valid, NUL-terminated wide string for the call.
            let set =
                unsafe { windows::Win32::UI::Shell::SetCurrentProcessExplicitAppUserModelID(&id) };
            if let Err(err) = set {
                log::warn!("notifications: could not name the process {APP_ID}: {err}");
            }
        });
    }

    fn notifier() -> windows::core::Result<ToastNotifier> {
        register_app_id();
        ToastNotificationManager::CreateToastNotifierWithId(&HSTRING::from(APP_ID))
    }

    pub fn permission() -> Permission {
        match notifier().and_then(|notifier| notifier.Setting()) {
            Ok(NotificationSetting::Enabled) => Permission::Granted,
            Ok(_) => Permission::Denied,
            Err(err) => {
                log::debug!("notification setting: {err}");
                Permission::Unsupported
            }
        }
    }

    /// Windows never prompts: toasts are on unless switched off in Settings.
    pub fn request_permission() -> Permission {
        permission()
    }

    fn clicks() -> &'static Mutex<Option<UnboundedSender<String>>> {
        static CLICKS: OnceLock<Mutex<Option<UnboundedSender<String>>>> = OnceLock::new();
        CLICKS.get_or_init(|| Mutex::new(None))
    }

    fn kept() -> &'static Mutex<VecDeque<ToastNotification>> {
        static KEPT_TOASTS: OnceLock<Mutex<VecDeque<ToastNotification>>> = OnceLock::new();
        KEPT_TOASTS.get_or_init(|| Mutex::new(VecDeque::new()))
    }

    pub fn install_delegate() -> Option<UnboundedReceiver<String>> {
        register_app_id();
        let (tx, rx) = unbounded_channel();
        match clicks().lock() {
            Ok(mut slot) => *slot = Some(tx),
            Err(err) => {
                log::warn!("notification clicks: {err}");
                return None;
            }
        }
        Some(rx)
    }

    /// Escapes text for an XML element or attribute.
    pub(super) fn xml_escape(text: &str) -> String {
        let mut out = String::with_capacity(text.len());
        for ch in text.chars() {
            match ch {
                '&' => out.push_str("&amp;"),
                '<' => out.push_str("&lt;"),
                '>' => out.push_str("&gt;"),
                '"' => out.push_str("&quot;"),
                '\'' => out.push_str("&apos;"),
                // XML 1.0 has no other control characters.
                c if c < ' ' && !matches!(c, '\t' | '\n' | '\r') => {}
                c => out.push(c),
            }
        }
        out
    }

    /// The toast's XML: title, subtitle and body lines, a "Show" button.
    pub(super) fn toast_xml(
        identifier: &str,
        title: &str,
        subtitle: &str,
        body: &str,
        sound: bool,
    ) -> String {
        let launch = xml_escape(identifier);
        let lines: String = [title, subtitle, body]
            .into_iter()
            .filter(|line| !line.is_empty())
            .map(|line| format!("<text>{}</text>", xml_escape(line)))
            .collect();
        let audio = if sound {
            ""
        } else {
            r#"<audio silent="true"/>"#
        };
        format!(
            r#"<toast launch="{launch}" activationType="foreground"><visual><binding template="ToastGeneric">{lines}</binding></visual><actions><action content="Show" arguments="{launch}" activationType="foreground"/></actions>{audio}</toast>"#
        )
    }

    pub fn show(
        identifier: &str,
        title: &str,
        subtitle: &str,
        body: &str,
        sound: bool,
    ) -> Result<()> {
        let notifier = notifier().context("no toast notifier")?;
        if notifier.Setting().ok() != Some(NotificationSetting::Enabled) {
            bail!("notifications are switched off in Windows Settings");
        }
        let xml = XmlDocument::new()?;
        xml.LoadXml(&HSTRING::from(toast_xml(
            identifier, title, subtitle, body, sound,
        )))?;
        let toast = ToastNotification::CreateToastNotification(&xml)?;
        let identifier = identifier.to_string();
        toast.Activated(&TypedEventHandler::<ToastNotification, IInspectable>::new(
            move |_, _| {
                if let Ok(slot) = clicks().lock()
                    && let Some(tx) = slot.as_ref()
                    && tx.send(identifier.clone()).is_err()
                {
                    log::debug!("notification click after the app stopped listening");
                }
                Ok(())
            },
        ))?;
        notifier.Show(&toast)?;
        if let Ok(mut kept) = kept().lock() {
            kept.push_back(toast);
            while kept.len() > KEPT {
                kept.pop_front();
            }
        }
        Ok(())
    }

    /// Settings › System › Notifications.
    pub fn open_settings() -> Result<()> {
        bencode_core::platform::command("explorer.exe")
            .arg("ms-settings:notifications")
            .spawn()?;
        Ok(())
    }

    /// `HKCU\Software\Classes\AppUserModelId\<id>`, where Windows looks up
    /// an unpackaged app's toast name.
    mod registry {
        use windows_sys::Win32::Foundation::ERROR_SUCCESS;
        use windows_sys::Win32::System::Registry::{
            HKEY, HKEY_CURRENT_USER, KEY_SET_VALUE, REG_OPTION_NON_VOLATILE, REG_SZ, RegCloseKey,
            RegCreateKeyExW, RegSetValueExW,
        };

        fn wide(text: &str) -> Vec<u16> {
            text.encode_utf16().chain(std::iter::once(0)).collect()
        }

        pub fn register(app_id: &str, name: &str) -> std::io::Result<()> {
            let path = wide(&format!(r"Software\Classes\AppUserModelId\{app_id}"));
            let mut key: HKEY = std::ptr::null_mut();
            // SAFETY: valid wide strings and out-pointer; the key is closed below.
            let status = unsafe {
                RegCreateKeyExW(
                    HKEY_CURRENT_USER,
                    path.as_ptr(),
                    0,
                    std::ptr::null(),
                    REG_OPTION_NON_VOLATILE,
                    KEY_SET_VALUE,
                    std::ptr::null(),
                    &mut key,
                    std::ptr::null_mut(),
                )
            };
            if status != ERROR_SUCCESS {
                return Err(std::io::Error::from_raw_os_error(status as i32));
            }
            let value = wide("DisplayName");
            let data = wide(name);
            // SAFETY: `data` is a NUL-terminated REG_SZ; its size is in bytes.
            let status = unsafe {
                RegSetValueExW(
                    key,
                    value.as_ptr(),
                    0,
                    REG_SZ,
                    data.as_ptr().cast(),
                    (data.len() * 2) as u32,
                )
            };
            // SAFETY: the key opened above.
            unsafe { RegCloseKey(key) };
            if status != ERROR_SUCCESS {
                return Err(std::io::Error::from_raw_os_error(status as i32));
            }
            Ok(())
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn toast_text_is_escaped() {
            let xml = toast_xml("session:a&b/1", "<Done>", "", "it's \"ok\"", false);
            assert!(xml.contains(r#"launch="session:a&amp;b/1""#));
            assert!(xml.contains("<text>&lt;Done&gt;</text>"));
            assert!(xml.contains("<text>it&apos;s &quot;ok&quot;</text>"));
            assert_eq!(xml.matches("<text>").count(), 2);
            assert!(xml.contains("silent"));
        }
    }
}

#[cfg(not(any(target_os = "macos", windows)))]
mod platform {
    use super::Permission;

    pub fn install_delegate() -> Option<tokio::sync::mpsc::UnboundedReceiver<String>> {
        None
    }

    pub fn permission() -> Permission {
        Permission::Unsupported
    }

    pub fn request_permission() -> Permission {
        Permission::Unsupported
    }

    pub fn show(_: &str, _: &str, _: &str, _: &str, _: bool) -> anyhow::Result<()> {
        anyhow::bail!("notifications are not supported on this platform")
    }

    pub fn open_settings() -> anyhow::Result<()> {
        anyhow::bail!("notifications are not supported on this platform")
    }
}

// objc 0.2's `msg_send!` expands to a `cargo-clippy` feature check.
#[cfg(target_os = "macos")]
#[allow(unexpected_cfgs)]
mod platform {
    use std::ffi::{CStr, CString, c_char, c_void};
    use std::sync::mpsc;
    use std::sync::{Mutex, OnceLock};

    use anyhow::{Result, bail};
    use block::{Block, ConcreteBlock};
    use objc::declare::ClassDecl;
    use objc::runtime::{BOOL, Class, Object, Protocol, Sel};
    use objc::{class, msg_send, sel, sel_impl};
    use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};

    use super::{DISPATCH_TIMEOUT, Permission};

    #[link(name = "UserNotifications", kind = "framework")]
    unsafe extern "C" {}

    type Id = *mut Object;

    /// A banner category with one "Show" button, so the jump back is offered
    /// explicitly rather than only on a click on the body.
    const CATEGORY: &str = "bencode.session";
    const SHOW_ACTION: &str = "bencode.session.show";

    /// `UNAuthorizationOptionBadge | Sound | Alert`.
    const AUTHORIZATION_OPTIONS: usize = 1 | 2 | 4;
    /// `UNNotificationPresentationOptionSound | List | Banner`.
    const PRESENT_OPTIONS: usize = 2 | 8 | 16;
    /// `UNNotificationActionOptionForeground`.
    const ACTION_FOREGROUND: usize = 4;

    /// Runs `f` inside an autorelease pool: the calls below may run on a
    /// background thread, which has none of its own.
    fn pooled<T>(f: impl FnOnce() -> T) -> T {
        unsafe {
            let pool: Id = msg_send![class!(NSAutoreleasePool), new];
            let out = f();
            let _: () = msg_send![pool, drain];
            out
        }
    }

    fn ns_string(text: &str) -> Id {
        let text = CString::new(text.replace('\0', "")).unwrap_or_default();
        unsafe { msg_send![class!(NSString), stringWithUTF8String: text.as_ptr()] }
    }

    fn rust_string(string: Id) -> String {
        if string.is_null() {
            return String::new();
        }
        unsafe {
            let utf8: *const c_char = msg_send![string, UTF8String];
            if utf8.is_null() {
                return String::new();
            }
            CStr::from_ptr(utf8).to_string_lossy().into_owned()
        }
    }

    /// The center exists only for an app with a bundle id; asking for it
    /// anywhere else raises an Objective-C exception.
    fn supported() -> bool {
        static SUPPORTED: OnceLock<bool> = OnceLock::new();
        *SUPPORTED.get_or_init(|| {
            pooled(|| unsafe {
                let bundle: Id = msg_send![class!(NSBundle), mainBundle];
                let id: Id = msg_send![bundle, bundleIdentifier];
                let path: Id = msg_send![bundle, bundlePath];
                !id.is_null() && rust_string(path).ends_with(".app")
            })
        })
    }

    fn center() -> Id {
        unsafe { msg_send![class!(UNUserNotificationCenter), currentNotificationCenter] }
    }

    fn map_permission(
        authorization: isize,
        alert_setting: isize,
        alert_style: isize,
    ) -> Permission {
        match authorization {
            // UNAuthorizationStatusNotDetermined, …Denied.
            0 => Permission::Prompt,
            1 => Permission::Denied,
            // Authorized does not promise a visible alert: alerts can be on
            // with no style picked (UNNotificationSettingDisabled = 1,
            // UNAlertStyleNone = 0).
            _ if alert_setting == 1 || alert_style == 0 => Permission::Denied,
            _ => Permission::Granted,
        }
    }

    /// `None` waits for the user, as the permission prompt needs.
    fn query_permission(timeout: Option<std::time::Duration>) -> Permission {
        if !supported() {
            return Permission::Unsupported;
        }
        let (tx, rx) = mpsc::channel();
        pooled(|| {
            let handler = ConcreteBlock::new(move |settings: Id| {
                let permission = unsafe {
                    let status: isize = msg_send![settings, authorizationStatus];
                    let alert: isize = msg_send![settings, alertSetting];
                    let style: isize = msg_send![settings, alertStyle];
                    map_permission(status, alert, style)
                };
                if tx.send(permission).is_err() {
                    log::debug!("notification permission answered after its caller left");
                }
            })
            .copy();
            unsafe {
                let _: () =
                    msg_send![center(), getNotificationSettingsWithCompletionHandler: &*handler];
            }
        });
        let answer = match timeout {
            Some(timeout) => rx.recv_timeout(timeout).ok(),
            None => rx.recv().ok(),
        };
        answer.unwrap_or(Permission::Denied)
    }

    pub fn permission() -> Permission {
        query_permission(None)
    }

    /// Shows the macOS prompt when undecided; otherwise reports the state.
    pub fn request_permission() -> Permission {
        if !supported() {
            return Permission::Unsupported;
        }
        let (tx, rx) = mpsc::channel();
        pooled(|| {
            let handler = ConcreteBlock::new(move |_granted: BOOL, _error: Id| {
                if tx.send(()).is_err() {
                    log::debug!("notification prompt answered after its caller left");
                }
            })
            .copy();
            unsafe {
                let _: () = msg_send![center(),
                    requestAuthorizationWithOptions: AUTHORIZATION_OPTIONS
                    completionHandler: &*handler];
            }
        });
        if rx.recv().is_err() {
            log::debug!("notification prompt dropped its handler");
        }
        permission()
    }

    /// Sends one banner and waits for the center to accept it. Asks for the
    /// permission first: one switched off in System Settings is refused
    /// here, so the caller's in-app cue stands in.
    pub fn show(
        identifier: &str,
        title: &str,
        subtitle: &str,
        body: &str,
        sound: bool,
    ) -> Result<()> {
        match query_permission(Some(DISPATCH_TIMEOUT)) {
            Permission::Granted => {}
            Permission::Unsupported => bail!("notifications need BenCode.app"),
            _ => bail!("notifications are not authorized"),
        }
        let (tx, rx) = mpsc::channel();
        pooled(|| unsafe {
            let content: Id = msg_send![class!(UNMutableNotificationContent), new];
            let _: () = msg_send![content, setTitle: ns_string(title)];
            let _: () = msg_send![content, setSubtitle: ns_string(subtitle)];
            let _: () = msg_send![content, setBody: ns_string(body)];
            let _: () = msg_send![content, setCategoryIdentifier: ns_string(CATEGORY)];
            if sound {
                let default: Id = msg_send![class!(UNNotificationSound), defaultSound];
                let _: () = msg_send![content, setSound: default];
            }
            let request: Id = msg_send![class!(UNNotificationRequest),
                requestWithIdentifier: ns_string(identifier)
                content: content
                trigger: std::ptr::null_mut::<Object>()];
            let _: () = msg_send![content, release];
            let handler = ConcreteBlock::new(move |error: Id| {
                let result = if error.is_null() {
                    Ok(())
                } else {
                    let description: Id = msg_send![error, localizedDescription];
                    Err(rust_string(description))
                };
                if tx.send(result).is_err() {
                    log::debug!("notification answered after its caller left");
                }
            })
            .copy();
            let _: () = msg_send![center(), addNotificationRequest: request withCompletionHandler: &*handler];
        });
        match rx.recv_timeout(DISPATCH_TIMEOUT) {
            Ok(Ok(())) => Ok(()),
            Ok(Err(reason)) => bail!("notification rejected: {reason}"),
            Err(_) => bail!("notification dispatch timed out"),
        }
    }

    /// BenCode's page in System Settings › Notifications.
    pub fn open_settings() -> Result<()> {
        let id = pooled(|| unsafe {
            let bundle: Id = msg_send![class!(NSBundle), mainBundle];
            rust_string(msg_send![bundle, bundleIdentifier])
        });
        let url =
            format!("x-apple.systempreferences:com.apple.Notifications-Settings.extension?id={id}");
        bencode_core::platform::command("open").arg(url).spawn()?;
        Ok(())
    }

    /// Where the delegate sends a clicked notification's identifier.
    fn clicks() -> &'static Mutex<Option<UnboundedSender<String>>> {
        static CLICKS: OnceLock<Mutex<Option<UnboundedSender<String>>>> = OnceLock::new();
        CLICKS.get_or_init(|| Mutex::new(None))
    }

    /// Without this macOS drops banners while the app is frontmost, and a
    /// finished thread in another pane deserves one either way.
    extern "C" fn will_present(
        _: &Object,
        _: Sel,
        _center: Id,
        _notification: Id,
        completion: *mut c_void,
    ) {
        let completion = completion as *mut Block<(usize,), ()>;
        unsafe { (*completion).call((PRESENT_OPTIONS,)) };
    }

    extern "C" fn did_receive(
        _: &Object,
        _: Sel,
        _center: Id,
        response: Id,
        completion: *mut c_void,
    ) {
        let identifier = unsafe {
            let notification: Id = msg_send![response, notification];
            let request: Id = msg_send![notification, request];
            rust_string(msg_send![request, identifier])
        };
        match clicks().lock() {
            Ok(sender) => {
                if let Some(sender) = sender.as_ref()
                    && sender.send(identifier).is_err()
                {
                    log::debug!("notification clicked after the app left");
                }
            }
            Err(err) => log::warn!("notification click: {err}"),
        }
        let completion = completion as *mut Block<(), ()>;
        unsafe { (*completion).call(()) };
    }

    fn delegate_class() -> &'static Class {
        static CLASS: OnceLock<usize> = OnceLock::new();
        let class = *CLASS.get_or_init(|| {
            let mut decl = ClassDecl::new("BenCodeNotificationDelegate", class!(NSObject))
                .expect("the delegate class is declared once");
            if let Some(protocol) = Protocol::get("UNUserNotificationCenterDelegate") {
                decl.add_protocol(protocol);
            }
            unsafe {
                decl.add_method(
                    sel!(userNotificationCenter:willPresentNotification:withCompletionHandler:),
                    will_present as extern "C" fn(&Object, Sel, Id, Id, *mut c_void),
                );
                decl.add_method(
                    sel!(userNotificationCenter:didReceiveNotificationResponse:withCompletionHandler:),
                    did_receive as extern "C" fn(&Object, Sel, Id, Id, *mut c_void),
                );
            }
            decl.register() as *const Class as usize
        });
        unsafe { &*(class as *const Class) }
    }

    /// Becomes the center's delegate (it keeps a weak reference, so the
    /// delegate lives for the app) and registers the "Show" category. Call
    /// once, on the main thread. Clicks arrive on the returned channel.
    pub fn install_delegate() -> Option<UnboundedReceiver<String>> {
        if !supported() {
            return None;
        }
        let (tx, rx) = unbounded_channel();
        match clicks().lock() {
            Ok(mut slot) => *slot = Some(tx),
            Err(err) => {
                log::warn!("notification clicks: {err}");
                return None;
            }
        }
        pooled(|| unsafe {
            let delegate: Id = msg_send![delegate_class(), new];
            let center = center();
            let _: () = msg_send![center, setDelegate: delegate];
            let show: Id = msg_send![class!(UNNotificationAction),
                actionWithIdentifier: ns_string(SHOW_ACTION)
                title: ns_string("Show")
                options: ACTION_FOREGROUND];
            let actions: Id = msg_send![class!(NSArray), arrayWithObject: show];
            let empty: Id = msg_send![class!(NSArray), array];
            let category: Id = msg_send![class!(UNNotificationCategory),
                categoryWithIdentifier: ns_string(CATEGORY)
                actions: actions
                intentIdentifiers: empty
                options: 0usize];
            let categories: Id = msg_send![class!(NSSet), setWithObject: category];
            let _: () = msg_send![center, setNotificationCategories: categories];
        });
        Some(rx)
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn permission_requires_a_visible_alert_style() {
            // Authorized, alerts enabled, no style.
            assert_eq!(map_permission(2, 2, 0), Permission::Denied);
            assert_eq!(map_permission(2, 2, 1), Permission::Granted);
            assert_eq!(map_permission(2, 1, 1), Permission::Denied);
            assert_eq!(map_permission(0, 0, 0), Permission::Prompt);
            assert_eq!(map_permission(1, 2, 1), Permission::Denied);
        }

        #[test]
        fn a_test_binary_has_no_notification_center() {
            assert!(!supported());
            assert_eq!(permission(), Permission::Unsupported);
            assert!(install_delegate().is_none());
        }

        #[test]
        fn the_delegate_answers_both_center_callbacks() {
            let class = delegate_class();
            assert!(
                class
                    .instance_method(
                        sel!(userNotificationCenter:willPresentNotification:withCompletionHandler:)
                    )
                    .is_some()
            );
            assert!(
                class
                    .instance_method(sel!(userNotificationCenter:didReceiveNotificationResponse:withCompletionHandler:))
                    .is_some()
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_session_identifier_round_trips() {
        let id = session_identifier("549ae7ac");
        assert_eq!(parse_click(&id), Some(Click::Session("549ae7ac".into())));
    }

    #[test]
    fn a_reminder_identifier_round_trips() {
        let id = reminder_identifier("549ae7ac", 1_700_000_000_000);
        assert_eq!(
            parse_click(&id),
            Some(Click::Reminder {
                session_id: "549ae7ac".into(),
                due_at: 1_700_000_000_000
            })
        );
        assert_eq!(parse_click("other"), None);
        assert_eq!(parse_click("reminder:x:soon"), None);
    }
}
