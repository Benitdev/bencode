//! System-wide shortcuts through Carbon's RegisterEventHotKey (Windows:
//! `RegisterHotKey`). The app installs one handler and passes each
//! shortcut's presses to its consumer.

use tokio::sync::mpsc::UnboundedReceiver;

/// Carbon's modifier bits and key codes: the app's own on every OS.
#[cfg(target_os = "macos")]
pub const COMMAND: u32 = 1 << 8;
pub const SHIFT: u32 = 1 << 9;
pub const OPTION: u32 = 1 << 11;
pub const CONTROL: u32 = 1 << 12;
pub const SPACE: u32 = 49;
#[cfg(target_os = "macos")]
pub const PERIOD: u32 = 47;

#[derive(Clone, Copy)]
#[repr(usize)]
pub enum Shortcut {
    Summon,
    #[cfg(target_os = "macos")]
    StopComputerUse,
}

#[cfg(target_os = "macos")]
const SHORTCUT_COUNT: usize = 2;

pub use platform::{listen, register, unregister};

/// Windows: `RegisterHotKey` on a thread of its own, whose message queue
/// gets each press as `WM_HOTKEY`; registering happens on that thread too,
/// as Windows ties a hot key to the thread that registered it.
#[cfg(windows)]
mod platform {
    use std::sync::{Mutex, OnceLock, mpsc};

    use tokio::sync::mpsc::{UnboundedSender, unbounded_channel};
    use windows_sys::Win32::System::Threading::GetCurrentThreadId;
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
        MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, MOD_SHIFT, RegisterHotKey, UnregisterHotKey, VK_SPACE,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetMessageW, MSG, PM_NOREMOVE, PeekMessageW, PostThreadMessageW, WM_APP, WM_HOTKEY,
    };

    use super::*;

    const REGISTER: u32 = WM_APP + 1;
    const UNREGISTER: u32 = WM_APP + 2;
    const SHORTCUT_COUNT: usize = 1;

    /// A `REGISTER` message's payload, boxed through its `lParam`.
    struct Request {
        key: u32,
        modifiers: u32,
        reply: mpsc::Sender<Result<(), i32>>,
    }

    fn presses() -> &'static Mutex<[Option<UnboundedSender<()>>; SHORTCUT_COUNT]> {
        static PRESSES: OnceLock<Mutex<[Option<UnboundedSender<()>>; SHORTCUT_COUNT]>> =
            OnceLock::new();
        PRESSES.get_or_init(|| Mutex::new([None]))
    }

    /// Carbon's key code and modifier bits (the app's) as Windows'.
    fn windows_key(code: u32, modifiers: u32) -> Option<(u32, u32)> {
        let key = match code {
            SPACE => u32::from(VK_SPACE),
            _ => return None,
        };
        let mut mods = MOD_NOREPEAT;
        for (carbon, win) in [
            (SHIFT, MOD_SHIFT),
            (OPTION, MOD_ALT),
            (CONTROL, MOD_CONTROL),
        ] {
            if modifiers & carbon != 0 {
                mods |= win;
            }
        }
        Some((key, mods))
    }

    /// The shortcut thread's id, started on first use.
    fn thread_id() -> Option<u32> {
        static THREAD: OnceLock<Option<u32>> = OnceLock::new();
        *THREAD.get_or_init(|| {
            let (tx, rx) = mpsc::channel();
            let started = std::thread::Builder::new()
                .name("global-shortcuts".into())
                .spawn(move || run(tx));
            if let Err(err) = started {
                log::warn!("could not start the global shortcut thread: {err}");
                return None;
            }
            rx.recv().ok()
        })
    }

    fn run(started: mpsc::Sender<u32>) {
        // SAFETY: plain data the calls fill.
        let mut msg: MSG = unsafe { std::mem::zeroed() };
        // SAFETY: makes this thread's message queue before anyone posts to it.
        unsafe { PeekMessageW(&mut msg, std::ptr::null_mut(), 0, 0, PM_NOREMOVE) };
        // SAFETY: no arguments.
        if started.send(unsafe { GetCurrentThreadId() }).is_err() {
            return;
        }
        // SAFETY: `msg` is valid for each call; `GetMessageW` returns 0 on
        // WM_QUIT and -1 on failure.
        while unsafe { GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) } > 0 {
            let id = msg.wParam as i32;
            match msg.message {
                WM_HOTKEY => {
                    let Ok(slots) = presses().lock() else {
                        continue;
                    };
                    if let Some(Some(sender)) = (id as usize)
                        .checked_sub(1)
                        .and_then(|index| slots.get(index))
                        && sender.send(()).is_err()
                    {
                        log::debug!("shortcut pressed after its consumer left");
                    }
                }
                REGISTER => {
                    // SAFETY: `register` boxed this request and gave up ownership.
                    let request = unsafe { Box::from_raw(msg.lParam as *mut Request) };
                    // SAFETY: drops any earlier binding of this id, then binds it.
                    let result = unsafe {
                        UnregisterHotKey(std::ptr::null_mut(), id);
                        if RegisterHotKey(std::ptr::null_mut(), id, request.modifiers, request.key)
                            != 0
                        {
                            Ok(())
                        } else {
                            Err(std::io::Error::last_os_error().raw_os_error().unwrap_or(-1))
                        }
                    };
                    if request.reply.send(result).is_err() {
                        log::debug!("shortcut registered after its caller left");
                    }
                }
                UNREGISTER => {
                    // SAFETY: an id this thread may have bound; unbound ones fail harmlessly.
                    unsafe { UnregisterHotKey(std::ptr::null_mut(), id) };
                }
                _ => {}
            }
        }
    }

    pub fn listen(shortcut: Shortcut) -> Option<UnboundedReceiver<()>> {
        thread_id()?;
        let mut slots = presses().lock().ok()?;
        let slot = &mut slots[shortcut as usize];
        if slot.as_ref().is_some_and(|sender| !sender.is_closed()) {
            return None;
        }
        let (tx, rx) = unbounded_channel();
        *slot = Some(tx);
        Some(rx)
    }

    pub fn register(shortcut: Shortcut, code: u32, modifiers: u32) -> Result<(), i32> {
        let thread = thread_id().ok_or(-1)?;
        let (key, modifiers) = windows_key(code, modifiers).ok_or(-1)?;
        let (reply, answer) = mpsc::channel();
        let request = Box::into_raw(Box::new(Request {
            key,
            modifiers,
            reply,
        }));
        let id = shortcut as usize + 1;
        // SAFETY: the thread takes the box back from `lParam`.
        let posted = unsafe { PostThreadMessageW(thread, REGISTER, id, request as isize) };
        if posted == 0 {
            // SAFETY: not posted, so still ours.
            drop(unsafe { Box::from_raw(request) });
            return Err(std::io::Error::last_os_error().raw_os_error().unwrap_or(-1));
        }
        answer
            .recv_timeout(std::time::Duration::from_secs(2))
            .unwrap_or(Err(-1))
    }

    pub fn unregister(shortcut: Shortcut) {
        let Some(thread) = thread_id() else {
            return;
        };
        // SAFETY: a plain message with no payload.
        let posted = unsafe { PostThreadMessageW(thread, UNREGISTER, shortcut as usize + 1, 0) };
        if posted == 0 {
            log::debug!(
                "could not unregister a global shortcut: {}",
                std::io::Error::last_os_error()
            );
        }
    }
}

#[cfg(not(any(target_os = "macos", windows)))]
mod platform {
    use super::*;

    pub fn listen(_shortcut: Shortcut) -> Option<UnboundedReceiver<()>> {
        None
    }

    pub fn register(_shortcut: Shortcut, _code: u32, _modifiers: u32) -> Result<(), i32> {
        Err(-1)
    }

    pub fn unregister(_shortcut: Shortcut) {}
}

#[cfg(target_os = "macos")]
mod platform {
    use std::ffi::c_void;
    use std::sync::{
        Mutex, OnceLock,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    };

    use tokio::sync::mpsc::{UnboundedSender, unbounded_channel};

    use super::*;

    #[repr(C)]
    struct EventTypeSpec {
        class: u32,
        kind: u32,
    }

    #[repr(C)]
    #[derive(Default, Clone, Copy)]
    struct EventHotKeyId {
        signature: u32,
        id: u32,
    }

    type Handler = extern "C" fn(*mut c_void, *mut c_void, *mut c_void) -> i32;

    #[link(name = "Carbon", kind = "framework")]
    unsafe extern "C" {
        fn GetApplicationEventTarget() -> *mut c_void;
        fn InstallEventHandler(
            target: *mut c_void,
            handler: Handler,
            count: usize,
            types: *const EventTypeSpec,
            user_data: *mut c_void,
            out: *mut *mut c_void,
        ) -> i32;
        fn GetEventParameter(
            event: *mut c_void,
            name: u32,
            desired_type: u32,
            actual_type: *mut u32,
            size: usize,
            actual_size: *mut usize,
            out: *mut c_void,
        ) -> i32;
        fn RegisterEventHotKey(
            code: u32,
            modifiers: u32,
            id: EventHotKeyId,
            target: *mut c_void,
            options: u32,
            out: *mut *mut c_void,
        ) -> i32;
        fn UnregisterEventHotKey(hot_key: *mut c_void) -> i32;
    }

    const KEYBOARD: u32 = u32::from_be_bytes(*b"keyb");
    const PRESSED: u32 = 5;
    const DIRECT_OBJECT: u32 = u32::from_be_bytes(*b"----");
    const HOT_KEY_ID: u32 = u32::from_be_bytes(*b"hkid");
    const SIGNATURE: u32 = u32::from_be_bytes(*b"BnCd");
    const NOT_HANDLED: i32 = -9874;

    static INSTALLED: AtomicBool = AtomicBool::new(false);
    static HOT_KEYS: [AtomicUsize; SHORTCUT_COUNT] =
        [const { AtomicUsize::new(0) }; SHORTCUT_COUNT];

    fn presses() -> &'static Mutex<[Option<UnboundedSender<()>>; SHORTCUT_COUNT]> {
        static PRESSES: OnceLock<Mutex<[Option<UnboundedSender<()>>; SHORTCUT_COUNT]>> =
            OnceLock::new();
        PRESSES.get_or_init(|| Mutex::new(Default::default()))
    }

    extern "C" fn pressed(_next: *mut c_void, event: *mut c_void, _data: *mut c_void) -> i32 {
        let mut id = EventHotKeyId::default();
        // SAFETY: the event is valid in this callback; the parameter's
        // declared type and our C layout are EventHotKeyID.
        let status = unsafe {
            GetEventParameter(
                event,
                DIRECT_OBJECT,
                HOT_KEY_ID,
                std::ptr::null_mut(),
                std::mem::size_of::<EventHotKeyId>(),
                std::ptr::null_mut(),
                (&mut id as *mut EventHotKeyId).cast(),
            )
        };
        if status != 0 || id.signature != SIGNATURE {
            return NOT_HANDLED;
        }
        let Ok(slots) = presses().lock() else {
            return NOT_HANDLED;
        };
        let Some(Some(sender)) = id
            .id
            .checked_sub(1)
            .and_then(|index| slots.get(index as usize))
        else {
            return NOT_HANDLED;
        };
        if sender.send(()).is_err() {
            log::debug!("shortcut pressed after its consumer left");
        }
        0
    }

    /// Start listening on the main thread, before registering the key.
    pub fn listen(shortcut: Shortcut) -> Option<UnboundedReceiver<()>> {
        if !INSTALLED.load(Ordering::Acquire) {
            let spec = EventTypeSpec {
                class: KEYBOARD,
                kind: PRESSED,
            };
            let mut handler = std::ptr::null_mut();
            // SAFETY: this target lives as long as the application. Carbon
            // reads spec during installation and calls pressed on its thread.
            let status = unsafe {
                InstallEventHandler(
                    GetApplicationEventTarget(),
                    pressed,
                    1,
                    &spec,
                    std::ptr::null_mut(),
                    &mut handler,
                )
            };
            if status != 0 {
                log::warn!("could not install global shortcuts: OSStatus {status}");
                return None;
            }
            INSTALLED.store(true, Ordering::Release);
        }
        let mut slots = presses().lock().ok()?;
        let slot = &mut slots[shortcut as usize];
        if slot.as_ref().is_some_and(|sender| !sender.is_closed()) {
            return None;
        }
        let (tx, rx) = unbounded_channel();
        *slot = Some(tx);
        Some(rx)
    }

    pub fn register(shortcut: Shortcut, code: u32, modifiers: u32) -> Result<(), i32> {
        unregister(shortcut);
        let id = EventHotKeyId {
            signature: SIGNATURE,
            id: shortcut as u32 + 1,
        };
        let mut hot_key = std::ptr::null_mut();
        // SAFETY: Carbon writes its managed hot-key ref to this output ref.
        let status = unsafe {
            RegisterEventHotKey(
                code,
                modifiers,
                id,
                GetApplicationEventTarget(),
                0,
                &mut hot_key,
            )
        };
        if status != 0 || hot_key.is_null() {
            return Err(status);
        }
        HOT_KEYS[shortcut as usize].store(hot_key as usize, Ordering::Release);
        Ok(())
    }

    pub fn unregister(shortcut: Shortcut) {
        let hot_key = HOT_KEYS[shortcut as usize].swap(0, Ordering::AcqRel);
        if hot_key != 0 {
            // SAFETY: the ref register stored, unregistered once.
            let status = unsafe { UnregisterEventHotKey(hot_key as *mut c_void) };
            if status != 0 {
                log::warn!("could not unregister a global shortcut: OSStatus {status}");
            }
        }
    }
}
