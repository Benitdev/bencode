//! Window Server metadata and the matching native Accessibility windows.

use std::time::{Duration, Instant};

use anyhow::{Context as _, Result, bail};
use core_foundation::ConcreteCFType;
use core_foundation::base::{CFType, TCFType};
use core_foundation::boolean::CFBoolean;
use core_foundation::dictionary::CFDictionary;
use core_foundation::number::CFNumber;
use core_foundation::string::CFString;
use core_graphics::geometry::{CGPoint, CGRect};
use core_graphics::window as quartz;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::mcp::bridge::ToolReply;

use super::{Call, ax};

pub struct Window {
    pub id: u32,
    pub pid: i32,
    pub bounds: CGRect,
    pub app: String,
    pub title: String,
    pub on_screen: bool,
    pub alpha: f64,
    /// A dialog that blocks its whole app, such as an alert.
    pub modal: bool,
}

/// kCGModalPanelWindowLevel
const MODAL_LAYER: i32 = 8;

pub fn list(include_hidden: bool, pid: Option<i32>) -> Result<ToolReply> {
    let windows: Vec<_> = read(include_hidden)?
        .into_iter()
        .filter(|window| pid.is_none_or(|pid| window.pid == pid))
        .take(200)
        .map(|window| {
            json!({
                "windowId": window.id,
                "pid": window.pid,
                "app": window.app,
                "title": window.title,
                "onScreen": window.on_screen,
                "x": window.bounds.origin.x,
                "y": window.bounds.origin.y,
                "width": window.bounds.size.width,
                "height": window.bounds.size.height,
            })
        })
        .collect();
    Ok(ToolReply::text(json!({ "windows": windows }).to_string()))
}

pub fn find(id: u32) -> Result<Window> {
    // Quartz can query just one id, including a window that has been minimized.
    let windows = quartz::copy_window_info(quartz::kCGWindowListOptionIncludingWindow, id)
        .context("Could not query the macOS Window Server.")?;
    windows
        .iter()
        .filter_map(|value| decode_window(*value))
        .find(|window| window.id == id)
        .context("The window is unavailable. Call computer_windows for current window IDs.")
}

/// Whether `pid` seems to own a normal window (on-screen or minimized). macOS
/// also lists windows that an app has closed but not yet let go of.
pub fn has_any_window(pid: i32) -> bool {
    read(true).is_ok_and(|windows| front_of(windows, pid).is_some())
}

/// Frontmost on-screen window owned by `pid`, if any.
pub fn frontmost_for_pid(pid: i32) -> Option<Window> {
    front_of(read(false).ok()?, pid)
}

/// The first of `pid`'s windows, not counting helpers nobody can see.
fn front_of(windows: Vec<Window>, pid: i32) -> Option<Window> {
    windows
        .into_iter()
        .find(|window| window.pid == pid && window.alpha > 0.0)
}

const FOCUS_CHANGED: &str = "Keyboard focus changed or the target window is not active. Check what was entered, focus the intended window and retry only the remaining input.";
const OWN_WINDOW: &str = "BenCode is currently in front. Focus the target window with computer_window (action='focus') first, or pass its windowId for non-pointer Accessibility actions.";
const OWN_KEYBOARD: &str = "BenCode has the keyboard, for example in its floating chat. Click the control you want to type into, then retry.";

/// How long the keys of a step wait for their target to come forward.
const FORWARD_TIME: Duration = Duration::from_secs(1);

/// Keys would not reach their target as things stand. Right after a step that
/// brought it forward, that can change within moments.
#[derive(Debug)]
struct NotInFront(&'static str);

impl std::fmt::Display for NotInFront {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.0)
    }
}

impl std::error::Error for NotInFront {}

/// Track a keyboard destination for this call only. A batch may change
/// targets explicitly, but a change in system focus never retargets typing.
#[derive(Default, Clone, Copy, Debug, PartialEq)]
pub(super) struct KeyboardFocus {
    target: Target,
    /// The call has pressed a key since it named the target. That can open
    /// Spotlight or another launcher on purpose.
    pressed_key: bool,
}

#[derive(Default, Clone, Copy, Debug, PartialEq)]
enum Target {
    #[default]
    Unbound,
    /// An app that shows no window: it is still opening, or its last window
    /// closed. `None` if macOS has not reported its process yet.
    App(Option<i32>),
    Window {
        id: u32,
        pid: i32,
    },
}

impl From<&Window> for Target {
    fn from(window: &Window) -> Self {
        Self::Window {
            id: window.id,
            pid: window.pid,
        }
    }
}

impl From<Target> for KeyboardFocus {
    fn from(target: Target) -> Self {
        Self {
            target,
            pressed_key: false,
        }
    }
}

impl KeyboardFocus {
    pub(super) fn set_target(&mut self, window: &Window) {
        *self = Target::from(window).into();
    }

    pub(super) fn set_app(&mut self, pid: Option<i32>) {
        *self = Target::App(pid).into();
    }

    pub(super) fn note_key(&mut self) {
        self.pressed_key = true;
    }

    fn is_bound(&self) -> bool {
        self.target != Target::Unbound
    }

    fn window_id(&self) -> Option<u32> {
        match self.target {
            Target::Window { id, .. } => Some(id),
            Target::Unbound | Target::App(_) => None,
        }
    }

    fn pid(&self) -> Option<i32> {
        match self.target {
            Target::Unbound => None,
            Target::App(pid) => pid,
            Target::Window { pid, .. } => Some(pid),
        }
    }

    /// A new explicit window ID can select another destination. A reused
    /// ID owned by a different app must never silently carry the old grant.
    fn accepts(&self, window: &Window, requested: Option<u32>) -> bool {
        if requested.is_some_and(|id| id != window.id) {
            return false;
        }
        match self.target {
            Target::Unbound => true,
            Target::Window { id, pid } if id == window.id => pid == window.pid,
            Target::App(Some(pid)) if pid == window.pid => true,
            Target::Window { .. } | Target::App(_) => requested.is_some(),
        }
    }

    /// Finds the window a step acts on and the one that has the keyboard.
    /// They differ while a sheet, popover or list of suggestions is open,
    /// since each of those is a window of its own in front of the target.
    fn resolve(
        &self,
        windows: &[Window],
        requested: Option<u32>,
        keyboard: impl FnOnce() -> Result<Option<Keyboard>>,
    ) -> Result<Option<(usize, Option<u32>)>> {
        let Some(front) = windows.first() else {
            return Ok(None);
        };
        if self.accepts(front, requested) {
            return Ok(Some((0, Some(front.id))));
        }
        let Some(index) = windows
            .iter()
            .position(|window| window.pid == front.pid && self.accepts(window, requested))
        else {
            return Ok(None);
        };
        let target = Some(windows[index].id);
        match keyboard()? {
            // Suggestions leave the keyboard in the window behind them.
            Some(keyboard) if keyboard.surface == target => Ok(Some((index, target))),
            // A sheet can also be one nobody asked for, such as a question
            // about unsaved changes. Never answer it with keys meant for
            // the window below.
            Some(keyboard) if keyboard.window == target => {
                if !keyboard.shown {
                    bail!(
                        "A sheet or popover (windowId {}) of the target window has the keyboard. Look at it with computer_ui, then retry.",
                        keyboard.surface.unwrap_or(front.id)
                    );
                }
                Ok(Some((index, keyboard.surface)))
            }
            _ => Ok(None),
        }
    }

    /// Decides whether the first keys of a step may go out. A `shortcut` is
    /// for the app itself, so it needs no window.
    fn verify(
        &mut self,
        windows: &[Window],
        active: ActiveApp,
        requested: Option<u32>,
        shortcut: bool,
        keyboard: impl FnOnce() -> Result<Option<Keyboard>>,
    ) -> Result<Landing> {
        let own = std::process::id() as i32;
        if active.pid == own {
            bail!(NotInFront(OWN_WINDOW));
        }
        if let Some(other) = active.keyboard_elsewhere() {
            if other == own {
                bail!(NotInFront(OWN_KEYBOARD));
            }
            // The call may have opened a launcher itself, to type into it.
            if requested.is_some() || (self.is_bound() && !self.pressed_key) {
                bail!(NotInFront(FOCUS_CHANGED));
            }
        }
        if windows.iter().all(|window| window.pid != active.pid) {
            // Cmd+W on the last window leaves the app active, and only its
            // process is left to compare.
            let intended = match self.target {
                Target::Unbound => active.regular,
                Target::App(_) | Target::Window { .. } => self.pid() == Some(active.pid),
            };
            if requested.is_some() || !shortcut || !intended {
                bail!(NotInFront(FOCUS_CHANGED));
            }
            self.target = Target::App(Some(active.pid));
            return Ok(Landing {
                pid: active.pid,
                keyboard: active.keyboard,
                front: None,
                surface: None,
            });
        }
        let front = &windows[0];
        if front.pid == own {
            bail!(NotInFront(OWN_WINDOW));
        }
        if front.pid != active.pid {
            bail!(NotInFront(FOCUS_CHANGED));
        }
        let Some((index, surface)) = self.resolve(windows, requested, keyboard)? else {
            bail!(NotInFront(FOCUS_CHANGED));
        };
        self.target = Target::from(&windows[index]);
        Ok(Landing {
            pid: active.pid,
            keyboard: active.keyboard,
            front: Some(front.id),
            surface,
        })
    }

    /// The window that a control without a `windowId` belongs to.
    fn control_target(&self, turn: u64, cache: &ax::UiCache, call: Call<'_>) -> Result<Window> {
        let front = frontmost(false)?;
        if self.accepts(&front, None) {
            return Ok(front);
        }
        let mut windows = in_front()?;
        let found = self.resolve(&windows, None, || {
            keyboard(front.pid, &windows, turn, cache, call)
        })?;
        match found {
            Some((index, _)) => Ok(windows.swap_remove(index)),
            None => bail!("The active window changed. Check the target and pass a windowId."),
        }
    }
}

/// Where the first keys of a step went.
#[derive(Debug)]
struct Landing {
    pid: i32,
    /// The process that had the keyboard.
    keyboard: Option<i32>,
    front: Option<u32>,
    /// The window, sheet or popover that had the keyboard.
    surface: Option<u32>,
}

impl Landing {
    /// Between two pieces of text the keyboard has to stay where it was. A
    /// list of suggestions may come and go in front of it.
    fn check(
        &mut self,
        windows: &[Window],
        active: ActiveApp,
        keyboard: impl FnOnce() -> Result<Option<Keyboard>>,
    ) -> Result<()> {
        // Spotlight and BenCode's floating chat take the keyboard without
        // becoming active, and give it back when they close.
        let moved = self
            .keyboard
            .zip(active.keyboard)
            .is_some_and(|(before, now)| before != now);
        let front = windows
            .first()
            .filter(|window| window.pid == self.pid && active.pid == self.pid)
            .map(|window| window.id);
        let stayed = !moved
            && front.is_some()
            && (front == self.front
                || (self.surface.is_some()
                    && keyboard()?.is_some_and(|keyboard| keyboard.surface == self.surface)));
        if !stayed {
            bail!(FOCUS_CHANGED);
        }
        self.front = front;
        Ok(())
    }
}

/// Checks where the keys of one step go, before each press or piece of text.
pub(super) struct KeyboardGuard<'a> {
    focus: &'a mut KeyboardFocus,
    window_id: Option<u32>,
    turn: u64,
    cache: &'a ax::UiCache,
    call: Call<'a>,
    landing: Option<Landing>,
}

impl<'a> KeyboardGuard<'a> {
    pub(super) fn new(
        focus: &'a mut KeyboardFocus,
        window_id: Option<u32>,
        turn: u64,
        cache: &'a ax::UiCache,
        call: Call<'a>,
    ) -> Self {
        Self {
            focus,
            window_id,
            turn,
            cache,
            call,
            landing: None,
        }
    }

    pub(super) fn check(&mut self, shortcut: bool) -> Result<()> {
        // Without a target, whatever is in front counts, and once keys went
        // out the keyboard has to stay where it was.
        let patience = match self.landing {
            None if self.window_id.is_some() || self.focus.is_bound() => FORWARD_TIME,
            _ => Duration::ZERO,
        };
        until_in_front(self.call, patience, || self.check_now(shortcut))
    }

    fn check_now(&mut self, shortcut: bool) -> Result<()> {
        let windows = in_front()?;
        let active = active_app()?;
        let ask = || keyboard(active.pid, &windows, self.turn, self.cache, self.call);
        match &mut self.landing {
            Some(landing) => landing.check(&windows, active, ask),
            None => {
                let landing = self
                    .focus
                    .verify(&windows, active, self.window_id, shortcut, ask)?;
                self.landing = Some(landing);
                Ok(())
            }
        }
    }
}

/// macOS brings windows forward in its own time, so the step after the one
/// that asked for it can be too early.
fn until_in_front(
    call: Call<'_>,
    patience: Duration,
    mut check: impl FnMut() -> Result<()>,
) -> Result<()> {
    let deadline = Instant::now() + patience;
    loop {
        match check() {
            Err(err) if err.is::<NotInFront>() && Instant::now() < deadline => {
                call.sleep(Duration::from_millis(20))?;
            }
            result => return result,
        }
    }
}

/// Where Accessibility says the keyboard is.
struct Keyboard {
    /// The window, sheet or popover with the focused control.
    surface: Option<u32>,
    /// The window that a sheet or popover belongs to.
    window: Option<u32>,
    /// Whether the agent has been shown a control in that sheet or popover.
    shown: bool,
}

fn keyboard(
    pid: i32,
    windows: &[Window],
    turn: u64,
    cache: &ax::UiCache,
    call: Call<'_>,
) -> Result<Option<Keyboard>> {
    let app = ax::Element::application(pid)?;
    let Some(surface) = app.keyboard_surface(call)? else {
        return Ok(None);
    };
    let id = |element: &ax::Element| window_of(element, pid, windows).map(|window| window.id);
    let surface_id = id(&surface);
    Ok(Some(Keyboard {
        surface: surface_id,
        window: match surface.child("AXWindow") {
            Some(window) => id(&window),
            None => surface_id,
        },
        shown: cache.was_shown(turn, &surface),
    }))
}

/// The window that an Accessibility window, sheet or popover of `pid` is on
/// screen. Accessibility does not tell window IDs, so the frame has to match.
/// The title only settles which of several windows with that frame it is.
fn window_of<'a>(element: &ax::Element, pid: i32, windows: &'a [Window]) -> Option<&'a Window> {
    let (bounds, title) = element.window_geometry_and_title();
    let own: Vec<_> = windows.iter().filter(|window| window.pid == pid).collect();
    let index = match_window(own.iter().map(|window| {
        let (same_frame, same_title) = window.matches_frame(bounds, title.as_deref());
        (same_frame, same_frame && same_title)
    }))?;
    Some(own[index])
}

/// The window that shows a control of `target`, and its frame. For a control
/// in a sheet or popover that is not the target but a window in front of it.
pub(super) fn showing(
    control: &ax::Element,
    target: ax::WindowTarget,
    call: Call<'_>,
) -> Result<(u32, CGRect)> {
    if let Some(overlay) = control.overlay(call)?
        && let Some(window) = window_of(&overlay, target.pid, &visible()?)
    {
        return Ok((window.id, window.bounds));
    }
    Ok((target.id, target.bounds))
}

#[derive(Clone, Copy)]
struct ActiveApp {
    pid: i32,
    /// Has a Dock icon and menus, unlike the lock screen.
    regular: bool,
    bundled: bool,
    /// The process that gets the keys, if macOS says so.
    keyboard: Option<i32>,
}

impl ActiveApp {
    /// The process that has the keyboard instead of the active app.
    fn keyboard_elsewhere(&self) -> Option<i32> {
        // For an active app without a bundle, such as a `cargo run` build,
        // macOS can go on naming the app before it.
        self.keyboard.filter(|pid| self.bundled && *pid != self.pid)
    }
}

/// Whether keys go to `pid`.
pub(super) fn has_keyboard(pid: i32) -> bool {
    active_app().is_ok_and(|app| app.pid == pid && app.keyboard_elsewhere().is_none())
}

// A floating panel or a change of Space can leave a different app's
// normal window first in Quartz's list. Cross-check the active process.
fn active_app() -> Result<ActiveApp> {
    use objc::{class, msg_send, runtime::Object, sel, sel_impl};
    objc::rc::autoreleasepool(|| unsafe {
        let workspace: *mut Object = msg_send![class!(NSWorkspace), sharedWorkspace];
        let app: *mut Object = msg_send![workspace, frontmostApplication];
        if app.is_null() {
            bail!("Could not determine which app has keyboard focus.");
        }
        // NSApplicationActivationPolicyRegular = 0
        let policy: isize = msg_send![app, activationPolicy];
        let bundle: *mut Object = msg_send![app, bundleIdentifier];
        Ok(ActiveApp {
            pid: msg_send![app, processIdentifier],
            regular: policy == 0,
            bundled: !bundle.is_null(),
            keyboard: keyboard_process(),
        })
    })
}

/// The process that gets the keys. Spotlight, other launchers and BenCode's
/// floating chat take the keyboard without becoming the active app.
///
/// `AXFocusedApplication`, the public way to ask, calls this same function and
/// then messages the app it names. If that is BenCode, AppKit would answer
/// right here, off the main thread.
fn keyboard_process() -> Option<i32> {
    /// `ProcessSerialNumber`
    type Process = [u32; 2];
    type KeyFocusProcess = unsafe extern "C" fn(*mut Process, *mut u8) -> i32;
    type ProcessId = unsafe extern "C" fn(*const Process, *mut i32) -> i32;
    // The first is not documented and the second is deprecated. Linking to
    // them would keep BenCode from starting on a macOS without them.
    let find = |name: &std::ffi::CStr| {
        // SAFETY: only searches the libraries that are already loaded.
        let found = unsafe { libc::dlsym(libc::RTLD_DEFAULT, name.as_ptr()) };
        (!found.is_null()).then_some(found)
    };
    let key_focus_process = find(c"CPSGetKeyFocusProcess")?;
    let process_id = find(c"GetProcessPID")?;
    let (mut process, mut flag, mut pid) = ([0; 2], 0, 0);
    // SAFETY: AppKit calls them with these arguments, and they only write to
    // the values they are given.
    let answered = unsafe {
        let key_focus_process: KeyFocusProcess = std::mem::transmute(key_focus_process);
        let process_id: ProcessId = std::mem::transmute(process_id);
        key_focus_process(&mut process, &mut flag) == 0 && process_id(&process, &mut pid) == 0
    };
    (answered && pid > 0).then_some(pid)
}

/// Frontmost on-screen window. When `skip_self` is true, skips BenCode's own
/// windows so read-only inspection reaches the active target app right away.
pub fn frontmost(skip_self: bool) -> Result<Window> {
    let self_pid = std::process::id() as i32;
    let mut windows = in_front()?.into_iter();
    if skip_self {
        windows.find(|w| w.pid != self_pid).context(
            "No external on-screen window was found. Open an app or call computer_windows.",
        )
    } else {
        let front = windows
            .next()
            .context("No on-screen window was found. Open an app or call computer_windows.")?;
        if front.pid == self_pid {
            bail!(OWN_WINDOW);
        }
        Ok(front)
    }
}

/// Ensures `point` is not covered by another visible normal window in front of `target_id`.
pub(super) fn ensure_point_visible(target_id: u32, point: CGPoint) -> Result<()> {
    let windows = read(false)?;
    check_point_unoccluded(&windows, target_id, point)
}

fn check_point_unoccluded(windows: &[Window], target_id: u32, point: CGPoint) -> Result<()> {
    for window in windows {
        if window.id == target_id {
            return Ok(());
        }
        if window.alpha <= 0.0 {
            continue;
        }
        if rect_contains(window.bounds, point) {
            let owner = if window.app.is_empty() {
                "another window"
            } else {
                window.app.as_str()
            };
            bail!(
                "That point is covered by {owner}. Focus the target window with computer_window (action='focus') first."
            );
        }
    }
    bail!(
        "The target window is not visible on the current Space. Focus it with computer_window (action='focus') first."
    )
}

fn rect_contains(rect: CGRect, point: CGPoint) -> bool {
    point.x >= rect.origin.x
        && point.y >= rect.origin.y
        && point.x < rect.origin.x + rect.size.width
        && point.y < rect.origin.y + rect.size.height
}

fn window_info(include_hidden: bool) -> Result<core_foundation::array::CFArray> {
    let visibility = if include_hidden {
        quartz::kCGWindowListOptionAll
    } else {
        quartz::kCGWindowListOptionOnScreenOnly
    };
    quartz::copy_window_info(
        visibility | quartz::kCGWindowListExcludeDesktopElements,
        quartz::kCGNullWindowID,
    )
    .context("Could not query the macOS Window Server.")
}

fn read(include_hidden: bool) -> Result<Vec<Window>> {
    Ok(window_info(include_hidden)?
        .iter()
        .filter_map(|value| decode_window(*value))
        .collect())
}

/// Windows that can be seen on this Space, front to back.
fn visible() -> Result<Vec<Window>> {
    let mut windows = read(false)?;
    windows.retain(|window| window.alpha > 0.0);
    Ok(windows)
}

/// The windows that can be seen, as far as they say which one is in front.
fn in_front() -> Result<Vec<Window>> {
    let mut windows = visible()?;
    if windows.iter().any(|window| window.modal) {
        let active = active_app()?.pid;
        windows.retain(|window| counts_as_in_front(window, active));
    }
    Ok(windows)
}

/// A dialog that blocks its app is above every other app's windows, even
/// after switching to one of those.
fn counts_as_in_front(window: &Window, active_pid: i32) -> bool {
    !window.modal || window.pid == active_pid
}

/// What a later `newWindow` wait has to look past.
pub(super) fn visible_ids() -> Result<Vec<u32>> {
    Ok(visible()?.iter().map(|window| window.id).collect())
}

fn decode_window(value: *const std::ffi::c_void) -> Option<Window> {
    // SAFETY: the caller keeps the Window Server's CFArray alive.
    let row = unsafe { CFType::wrap_under_get_rule(value) }.downcast_into::<CFDictionary>()?;
    let get = |name: &str| {
        let key = CFString::new(name);
        let value = *row.find(key.as_CFTypeRef())?;
        Some(unsafe { CFType::wrap_under_get_rule(value) })
    };
    fn downcast<T: ConcreteCFType>(value: Option<CFType>) -> Option<T> {
        value?.downcast_into::<T>()
    }
    let integer = |name| downcast::<CFNumber>(get(name))?.to_i32();
    let text = |name| {
        downcast::<CFString>(get(name))
            .map(|value| value.to_string().chars().take(250).collect())
            .unwrap_or_default()
    };
    // Exclude the Dock, wallpaper and other system surfaces from selection.
    let layer = integer("kCGWindowLayer")?;
    if layer != 0 && layer != MODAL_LAYER {
        return None;
    }
    let bounds =
        CGRect::from_dict_representation(&downcast::<CFDictionary>(get("kCGWindowBounds"))?)?;
    if bounds.size.width <= 0.0 || bounds.size.height <= 0.0 {
        return None;
    }
    Some(Window {
        id: integer("kCGWindowNumber")? as u32,
        pid: integer("kCGWindowOwnerPID")?,
        bounds,
        app: text("kCGWindowOwnerName"),
        title: text("kCGWindowName"),
        on_screen: downcast::<CFBoolean>(get("kCGWindowIsOnscreen")).is_some_and(bool::from),
        alpha: downcast::<CFNumber>(get("kCGWindowAlpha"))
            .and_then(|value| value.to_f64())
            .unwrap_or(1.0),
        modal: layer == MODAL_LAYER,
    })
}

impl Window {
    pub(super) fn rounded_bounds(&self) -> [i64; 4] {
        [
            self.bounds.origin.x.round() as i64,
            self.bounds.origin.y.round() as i64,
            self.bounds.size.width.round() as i64,
            self.bounds.size.height.round() as i64,
        ]
    }

    pub(super) fn summary_json(&self) -> Value {
        json!({
            "windowId": self.id,
            "pid": self.pid,
            "app": self.app,
            "title": self.title,
            "bounds": self.rounded_bounds(),
        })
    }

    fn matches_ax_window(&self, window: &ax::Element) -> (bool, bool) {
        let (bounds, title) = window.window_geometry_and_title();
        self.matches_frame(bounds, title.as_deref())
    }

    fn matches_frame(&self, bounds: Option<CGRect>, title: Option<&str>) -> (bool, bool) {
        let position_match = bounds.is_some_and(|b| close_bounds(self.bounds, b));
        let title_match = !self.title.is_empty()
            && title.is_some_and(|t| t.chars().take(250).eq(self.title.chars()));
        (position_match, title_match)
    }

    fn uniquely_identifiable_in_app(&self) -> bool {
        read(true).is_ok_and(|windows| self.is_uniquely_identifiable(&windows))
    }

    /// True when Window Server shows this window with no same-app sibling
    /// sharing its bounds or title, so focused/cached fast paths cannot
    /// silently act on another window of the same application.
    fn is_uniquely_identifiable(&self, windows: &[Window]) -> bool {
        let mut saw_self = false;
        for other in windows {
            if other.pid != self.pid {
                continue;
            }
            if other.id == self.id {
                if !close_bounds(self.bounds, other.bounds) {
                    return false;
                }
                saw_self = true;
                continue;
            }
            let same_bounds = close_bounds(self.bounds, other.bounds);
            let same_title = !self.title.is_empty() && other.title == self.title;
            if same_bounds || same_title {
                return false;
            }
        }
        saw_self
    }

    pub(super) fn accessibility(
        &self,
        turn: u64,
        cache: &mut ax::UiCache,
        call: Call<'_>,
    ) -> Result<(ax::Element, ax::Element)> {
        call.check()?;
        let app = ax::Element::application(self.pid)?;

        // Only short-circuit via cache or AXFocusedWindow/AXMainWindow when
        // Window Server confirms no sibling window of the same app can collide
        // on bounds or title; otherwise fall through to full unique matching.
        let unique = self.uniquely_identifiable_in_app();
        if unique {
            // Fast path 1: reuse the cached AX window for this turn if it still matches.
            if let Some(cached) = cache.cached_window(turn, self.id) {
                let (pos_ok, title_ok) = self.matches_ax_window(&cached);
                if pos_ok && (self.title.is_empty() || title_ok) {
                    return Ok((app, cached));
                }
            }

            // Fast path 2: check AXFocusedWindow / AXMainWindow before enumerating all AXWindows.
            for attr in ["AXFocusedWindow", "AXMainWindow"] {
                call.check()?;
                if let Some(win) = app.child(attr) {
                    let (pos_ok, title_ok) = self.matches_ax_window(&win);
                    if pos_ok && (self.title.is_empty() || title_ok) {
                        cache.store_window(turn, self.id, win.clone());
                        return Ok((app, win));
                    }
                }
            }
        }

        let mut candidates = Vec::new();
        call.check()?;
        let deadline = call.limited(Duration::from_secs(3)).deadline;
        for window in app.windows().into_iter().take(100) {
            call.check()?;
            if Instant::now() >= deadline {
                bail!("Timed out matching the native window.");
            }
            let (position_match, title_match) = self.matches_ax_window(&window);
            candidates.push((position_match, title_match, window));
        }
        let matches: Vec<(bool, bool)> = candidates
            .iter()
            .map(|(bounds, title, _)| (*bounds, *title))
            .collect();
        // Only take a lone Accessibility window without a match when Window
        // Server confirms the app owns no other normal window (e.g. on another
        // Space or already closed), otherwise we could act on the wrong one.
        let resolved = match resolve_window(&matches, || sole_window_for_pid(self.pid, self.id)) {
            Some(index) => Some(candidates.swap_remove(index).2),
            // A popover is not among the app's Accessibility windows, but its
            // focused control leads to it.
            None if unique => app
                .keyboard_surface(call)?
                .filter(|surface| self.matches_ax_window(surface).0),
            None => None,
        }
        .context("Could not uniquely match this window to an Accessibility window. Refresh computer_windows or use display coordinates.")?;
        cache.store_window(turn, self.id, resolved.clone());
        Ok((app, resolved))
    }
}

fn sole_window_for_pid(pid: i32, id: u32) -> bool {
    read(true).is_ok_and(|windows| {
        let mut owned = windows.into_iter().filter(|window| window.pid == pid);
        owned.next().is_some_and(|window| window.id == id) && owned.next().is_none()
    })
}

fn resolve_window(
    matches: &[(bool, bool)],
    sole_app_window: impl FnOnce() -> bool,
) -> Option<usize> {
    match_window(matches.iter().copied())
        .or_else(|| (matches.len() == 1 && sole_app_window()).then_some(0))
}

pub(super) fn close_bounds(a: CGRect, b: CGRect) -> bool {
    // The visible Window Server frame may be rounded to integral points.
    [
        a.origin.x - b.origin.x,
        a.origin.y - b.origin.y,
        a.size.width - b.size.width,
        a.size.height - b.size.height,
    ]
    .iter()
    .all(|delta| delta.abs() <= 2.0)
}

fn match_window(matches: impl Iterator<Item = (bool, bool)>) -> Option<usize> {
    let mut best = None;
    let mut score = 0;
    for (index, (bounds, title)) in matches.enumerate() {
        let rank = u8::from(bounds) * 2 + u8::from(title);
        if rank > score {
            best = Some(index);
            score = rank;
        } else if rank == score {
            best = None;
        }
    }
    best
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WindowList {
    #[serde(default)]
    pub include_hidden: bool,
    pub pid: Option<i32>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WindowAction {
    window_id: u32,
    #[serde(flatten)]
    action: WindowCommand,
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "camelCase")]
enum WindowCommand {
    Focus,
    Minimize,
    Restore,
    Move { x: f64, y: f64 },
    Resize { width: f64, height: f64 },
    Fullscreen { enabled: bool },
    Close,
}

impl WindowAction {
    pub fn parse(args: Value) -> Result<Self> {
        let action: Self = serde_json::from_value(args)?;
        if let WindowCommand::Resize { width, height } = action.action
            && (!(1.0..=32768.0).contains(&width) || !(1.0..=32768.0).contains(&height))
        {
            bail!("Window width and height must be between 1 and 32768 points.");
        }
        Ok(action)
    }

    pub(super) fn perform(
        self,
        turn: u64,
        cache: &mut ax::UiCache,
        call: Call<'_>,
        focus: &mut KeyboardFocus,
    ) -> Result<ToolReply> {
        let target = find(self.window_id)?;
        let (app, window) = target.accessibility(turn, cache, call)?;
        call.check()?;
        match self.action {
            WindowCommand::Focus => {
                focus.set_target(&target);
                if window.boolean("AXMinimized") == Some(true) {
                    call.check()?;
                    window.set_bool("AXMinimized", false)?;
                }
                call.check()?;
                if app.boolean("AXHidden") == Some(true) {
                    call.check()?;
                    app.set_bool("AXHidden", false)?;
                }
                call.check()?;
                app.set_bool("AXFrontmost", true)?;
                call.check()?;
                window.action("AXRaise")?;
                call.check()?;
                // Some apps need AXMain as well, and other apps manage it themselves.
                if let Err(err) = window.set_bool("AXMain", true) {
                    log::debug!("Could not explicitly make the raised window main: {err:#}");
                }
                if let Err(err) = KeyboardGuard::new(focus, None, turn, cache, call).check(false) {
                    call.check()?;
                    return Ok(ToolReply::text(format!(
                        "Window action completed, but keys do not reach the window yet. {err:#}"
                    )));
                }
            }
            WindowCommand::Minimize => window.set_bool("AXMinimized", true)?,
            WindowCommand::Restore => window.set_bool("AXMinimized", false)?,
            WindowCommand::Move { x, y } => window.set_position(x, y)?,
            WindowCommand::Resize { width, height } => window.set_size(width, height)?,
            WindowCommand::Fullscreen { enabled } => window.set_bool("AXFullScreen", enabled)?,
            WindowCommand::Close => {
                let close = window
                    .child("AXCloseButton")
                    .context("The window has no accessible close button.")?;
                call.check()?;
                close.action("AXPress")?;
            }
        }
        Ok(ToolReply::text("Window action completed."))
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UiAction {
    window_id: Option<u32>,
    #[serde(flatten)]
    action: UiCommand,
}

#[derive(Deserialize)]
#[serde(
    tag = "action",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
enum UiCommand {
    Outline {
        query: Option<String>,
        #[serde(default)]
        interactive_only: bool,
        limit: Option<usize>,
        since: Option<u64>,
    },
    Control {
        element: Option<String>,
        query: Option<String>,
        verb: ax::Control,
        text: Option<String>,
    },
}

impl UiAction {
    pub fn is_outline(&self) -> bool {
        matches!(self.action, UiCommand::Outline { .. })
    }

    pub fn follows_focus(&self) -> bool {
        match self.action {
            UiCommand::Outline { .. } => false,
            UiCommand::Control { verb, .. } => {
                self.window_id.is_none()
                    || matches!(verb, ax::Control::Click | ax::Control::DoubleClick)
            }
        }
    }

    pub fn parse(args: Value) -> Result<Self> {
        let action: Self = serde_json::from_value(args)?;
        if let UiCommand::Control {
            ref element,
            ref query,
            ref text,
            ..
        } = action.action
        {
            let has_el = element.as_ref().is_some_and(|e| !e.trim().is_empty());
            let has_q = query.as_ref().is_some_and(|q| !q.trim().is_empty());
            if !has_el && !has_q {
                bail!("Control requires element ref or query.");
            }
            if element.as_ref().is_some_and(|e| e.len() > 150)
                || query.as_ref().is_some_and(|q| q.chars().count() > 200)
                || text
                    .as_ref()
                    .is_some_and(|text| text.chars().count() > 4000)
            {
                bail!("Use a current element ref/query and at most 4000 text characters.");
            }
        }
        if let UiCommand::Outline {
            ref query, limit, ..
        } = action.action
        {
            if query.as_ref().is_some_and(|q| q.chars().count() > 200) {
                bail!("Query must be at most 200 characters.");
            }
            if let Some(limit) = limit
                && !(1..=250).contains(&limit)
            {
                bail!("Limit must be between 1 and 250.");
            }
        }
        Ok(action)
    }

    pub(super) fn perform(
        self,
        turn: u64,
        cache: &mut ax::UiCache,
        call: Call<'_>,
        focus: &mut KeyboardFocus,
    ) -> Result<ToolReply> {
        let target = match self.window_id {
            Some(id) => find(id)?,
            None if self.is_outline() => frontmost(true)?,
            None => focus.control_target(turn, cache, call)?,
        };
        if !self.is_outline() && !focus.accepts(&target, Some(target.id)) {
            bail!("The active window changed. Check the target and pass a windowId.");
        }
        let (app, window) = target.accessibility(turn, cache, call)?;
        let win_target = ax::WindowTarget {
            turn,
            id: target.id,
            pid: target.pid,
            bounds: target.bounds,
        };
        match self.action {
            UiCommand::Outline {
                query,
                interactive_only,
                limit,
                since,
            } => {
                let options = ax::OutlineOptions {
                    query,
                    interactive_only,
                    limit,
                    ..Default::default()
                };
                let result = window.outline(&app, win_target, &options, cache, call)?;
                Ok(ToolReply::text(
                    cache.snapshot(&target, options, since, result),
                ))
            }
            UiCommand::Control {
                element,
                query,
                verb,
                text,
            } => {
                if matches!(verb, ax::Control::Click | ax::Control::DoubleClick)
                    && !target.on_screen
                {
                    bail!(
                        "The window is not on screen. Focus it with computer_window before clicking."
                    );
                }
                focus.set_target(&target);
                let op = ax::ControlOp {
                    verb,
                    text: text.as_deref(),
                };
                if let Some(el) = element.as_deref().map(str::trim).filter(|e| !e.is_empty()) {
                    window.control(el, op, win_target, cache, call)?;
                    Ok(ToolReply::text("Accessibility action completed."))
                } else {
                    let q = query.as_deref().unwrap_or_default().trim();
                    let matched = window.control_by_query(&app, q, op, win_target, cache, call)?;
                    Ok(ToolReply::text(format!(
                        "Accessibility action completed on {matched}."
                    )))
                }
            }
        }
    }
}

/// Whether `wanted`, in lowercase, names this app: "chrome" is Google Chrome,
/// but "code" is not Xcode.
fn names_app(wanted: &str, app: &str) -> bool {
    let app = app.to_lowercase();
    app.match_indices(wanted).any(|(at, _)| {
        // Only ASCII is told apart: names in Japanese have no spaces.
        !app[..at].ends_with(|before: char| before.is_ascii_alphanumeric())
    })
}

/// Whether a window is gone, and not just hidden, minimized or on another
/// Space.
fn has_closed(id: u32, turn: u64, cache: &ax::UiCache) -> bool {
    // The Window Server may keep a closed window until its app lets go of it,
    // but Accessibility does not.
    if cache
        .cached_window(turn, id)
        .is_some_and(|window| window.is_removed())
    {
        return true;
    }
    quartz::create_window_list(quartz::kCGWindowListOptionAll, quartz::kCGNullWindowID)
        .is_some_and(|known| known.iter().all(|other| *other != id))
}

/// Batch-only wait. Poll for the first ready match instead of enumerating
/// all potential matches. A control by name still checks for uniqueness.
pub struct WaitUi {
    window_id: Option<u32>,
    app: Option<String>,
    /// Look only at windows that an earlier step of the batch opened.
    pub new_window: bool,
    options: ax::OutlineOptions,
    timeout: Duration,
}

impl WaitUi {
    pub fn parse(args: Value) -> Result<Self> {
        // A misspelt condition would end the wait too early if it were
        // ignored. serde cannot refuse unknown names next to `flatten`.
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase", deny_unknown_fields)]
        struct Raw {
            window_id: Option<u32>,
            app: Option<String>,
            query: Option<String>,
            #[serde(default)]
            interactive_only: bool,
            #[serde(default)]
            new_window: bool,
            timeout_ms: Option<u64>,
            enabled: Option<bool>,
            focused: Option<bool>,
            visible: Option<bool>,
            value_equals: Option<Value>,
            #[serde(default)]
            disappeared: bool,
        }
        let raw: Raw = serde_json::from_value(args)?;
        let conditions = ax::WaitConditions {
            enabled: raw.enabled,
            focused: raw.focused,
            visible: raw.visible,
            value_equals: raw.value_equals,
            disappeared: raw.disappeared,
        };
        let clean =
            |value: Option<String>| value.map(|s| s.trim().to_owned()).filter(|s| !s.is_empty());
        let app = clean(raw.app);
        let query = clean(raw.query);
        if app.is_none() && query.is_none() && raw.window_id.is_none() && !raw.new_window {
            bail!("wait_ui requires query, app, windowId or newWindow.");
        }
        if raw.new_window && (raw.window_id.is_some() || conditions.disappeared) {
            bail!("newWindow cannot be combined with windowId or disappeared.");
        }
        if query.iter().chain(&app).any(|s| s.chars().count() > 200) {
            bail!("wait_ui query and app must be at most 200 characters.");
        }
        conditions.validate(query.is_some())?;
        Ok(Self {
            window_id: raw.window_id,
            app: app.map(|name| name.to_lowercase()),
            new_window: raw.new_window,
            options: ax::OutlineOptions {
                query,
                interactive_only: raw.interactive_only,
                limit: Some(1),
                wait: Some(conditions),
            },
            timeout: Duration::from_millis(raw.timeout_ms.unwrap_or(5_000).clamp(100, 15_000)),
        })
    }

    pub fn timeout_ms(&self) -> u64 {
        self.timeout.as_millis() as u64
    }

    fn matches_window(&self, window: &Window) -> bool {
        window.pid != std::process::id() as i32
            && window.on_screen
            && window.alpha > 0.0
            && self.window_id.is_none_or(|id| window.id == id)
            && self
                .app
                .as_ref()
                .is_none_or(|name| names_app(name, &window.app))
    }

    /// The window to look in: the first from the front, but one of the app
    /// with exactly the given name before one that only contains it.
    fn pick(&self, windows: Vec<Window>, focus: &KeyboardFocus, known: &[u32]) -> Option<Window> {
        windows
            .into_iter()
            .filter(|window| self.looks_in(window, focus, known))
            .min_by_key(|window| {
                self.app
                    .as_ref()
                    .is_some_and(|name| window.app.to_lowercase() != *name)
            })
    }

    fn is_named(&self) -> bool {
        self.window_id.is_some() || self.app.is_some()
    }

    /// Without a named app/window, stay with what this call acts on. `known`
    /// are the windows that were there before the step that opens a new one.
    fn looks_in(&self, window: &Window, focus: &KeyboardFocus, known: &[u32]) -> bool {
        let expected = if self.new_window {
            !known.contains(&window.id)
                && (self.is_named() || focus.pid().is_none_or(|pid| pid == window.pid))
        } else {
            self.is_named() || focus.accepts(window, None)
        };
        expected && self.matches_window(window)
    }

    /// The answer when there is no window to look in, if that settles it.
    /// `seen` is the window this wait was looking in until now.
    fn without_window(
        &self,
        seen: Option<u32>,
        has_closed: impl FnOnce(u32) -> bool,
    ) -> Option<&'static str> {
        if !self.options.wait.as_ref()?.disappeared {
            return None;
        }
        match (&self.options.query, seen) {
            (None, Some(_)) => Some("Window disappeared."),
            // Its name may just be wrong.
            (None, None) => Some("No such window is on screen."),
            // A failed lookup must not count as a successful negative AX
            // query, but a window that closed took its controls with it.
            (Some(_), Some(id)) if has_closed(id) => {
                Some("Control disappeared: its window closed.")
            }
            (Some(_), _) => None,
        }
    }

    fn poll(
        &self,
        turn: u64,
        cache: &mut ax::UiCache,
        call: Call<'_>,
        focus: &mut KeyboardFocus,
        known: &[u32],
        seen: &mut Option<u32>,
    ) -> Result<Option<ToolReply>> {
        call.check()?;
        let conditions = self.options.wait.as_ref().expect("wait_ui conditions");
        let windows = if self.is_named() {
            visible()?
        } else {
            in_front()?
        };
        let Some(target) = self.pick(windows, focus, known) else {
            return Ok(self
                .without_window(*seen, |id| has_closed(id, turn, cache))
                .map(ToolReply::text));
        };
        *seen = Some(target.id);
        // A query without a named app/window stays on its original window
        // throughout polling, even if the user switches away in the meantime.
        // An app that is still opening may show a splash window first, so it
        // is followed as a whole until something matches.
        if !self.is_named() && !focus.is_bound() {
            focus.set_target(&target);
        }
        if conditions.focused == Some(true) {
            // A focused control can be in a sheet or popover in front of its
            // window. Only a wait for the window itself compares windows.
            let in_front = self.options.query.is_some() || frontmost(false)?.id == target.id;
            if !in_front || !has_keyboard(target.pid) {
                return Ok(None);
            }
        }
        if self.options.query.is_none() {
            if conditions.disappeared {
                return Ok(None);
            }
            focus.set_target(&target);
            return Ok(Some(ToolReply::text(target.summary_json().to_string())));
        }
        let (app, window) = target.accessibility(turn, cache, call)?;
        let win_target = ax::WindowTarget {
            turn,
            id: target.id,
            pid: target.pid,
            bounds: target.bounds,
        };
        let result = window.outline(&app, win_target, &self.options, cache, call)?;
        if conditions.disappeared {
            if result.truncated || !result.entries.is_empty() {
                return Ok(None);
            }
            focus.set_target(&target);
            return Ok(Some(ToolReply::text("Control disappeared.")));
        }
        if result.entries.is_empty() {
            return Ok(None);
        }
        focus.set_target(&target);
        Ok(Some(ToolReply::text(result.format(
            target.id,
            &target.app,
            &target.title,
            target.rounded_bounds(),
        ))))
    }

    pub(super) fn perform(
        self,
        turn: u64,
        cache: &mut ax::UiCache,
        call: Call<'_>,
        focus: &mut KeyboardFocus,
        known: &[u32],
    ) -> Result<ToolReply> {
        let wait = call.limited(self.timeout);
        let timeout_err = || {
            anyhow::anyhow!(
                "Timed out waiting for UI ({}).",
                self.options
                    .query
                    .as_deref()
                    .or(self.app.as_deref())
                    .unwrap_or(if self.new_window {
                        "new window"
                    } else {
                        "window"
                    })
            )
        };
        // The window this wait is about, as far as the call knows already.
        let mut seen = match self.app {
            Some(_) => self.window_id,
            None => self.window_id.or(focus.window_id()),
        };
        loop {
            call.check()?;
            // Window and AX lookup can fail transiently while an app launches.
            if Instant::now() >= wait.deadline {
                return Err(timeout_err());
            }
            let result = self.poll(turn, cache, wait, focus, known, &mut seen);
            call.check()?;
            if Instant::now() < wait.deadline
                && let Ok(Some(reply)) = result
            {
                return Ok(reply);
            }
            call.sleep(
                wait.deadline
                    .saturating_duration_since(Instant::now())
                    .min(Duration::from_millis(75)),
            )?;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fake_window(id: u32, pid: i32) -> Window {
        Window {
            id,
            pid,
            bounds: CGRect::default(),
            app: "Notes".into(),
            title: "Calculator instructions".into(),
            on_screen: true,
            alpha: 1.0,
            modal: false,
        }
    }

    /// Another app's process, never BenCode's own.
    fn other_pid() -> i32 {
        std::process::id() as i32 + 1
    }

    fn app(pid: i32) -> ActiveApp {
        ActiveApp {
            pid,
            regular: true,
            bundled: true,
            keyboard: Some(pid),
        }
    }

    fn bound(id: u32, pid: i32) -> KeyboardFocus {
        Target::Window { id, pid }.into()
    }

    fn keyboard_in(
        surface: u32,
        window: u32,
        shown: bool,
    ) -> impl FnOnce() -> Result<Option<Keyboard>> {
        move || {
            Ok(Some(Keyboard {
                surface: Some(surface),
                window: Some(window),
                shown,
            }))
        }
    }

    fn not_asked() -> Result<Option<Keyboard>> {
        panic!("Accessibility is only needed when another window is in front");
    }

    #[test]
    fn keyboard_focus_requires_the_expected_app_and_the_same_window() {
        let mut focus = KeyboardFocus::default();
        let pid = other_pid();
        let verify = |focus: &mut KeyboardFocus, front: Window, active, requested| {
            focus
                .verify(&[front], app(active), requested, false, not_asked)
                .map(|_| ())
        };
        let target = || fake_window(7, pid);
        let sibling = || fake_window(8, pid);
        assert!(verify(&mut focus, target(), pid, Some(8)).is_err());
        verify(&mut focus, target(), pid, None).unwrap();
        assert!(!focus.accepts(&sibling(), None));
        assert!(focus.accepts(&sibling(), Some(8)));
        assert!(verify(&mut focus, sibling(), pid, None).is_err());
        assert!(verify(&mut focus, target(), pid + 1, Some(7)).is_err());
        assert!(verify(&mut focus, fake_window(7, pid + 1), pid + 1, Some(7)).is_err());
        verify(&mut focus, target(), pid, None).unwrap();
        focus.set_app(None);
        assert!(verify(&mut focus, target(), pid, None).is_err());
        verify(&mut focus, sibling(), pid, Some(8)).unwrap();
        let own = std::process::id() as i32;
        assert!(verify(&mut focus, fake_window(10, own), own, Some(10)).is_err());
    }

    #[test]
    fn keys_reach_a_sheet_or_popover_of_the_target_once_the_agent_saw_it() {
        let pid = other_pid();
        let (window, sheet, sibling) = (7, 8, 9);
        let windows = [sheet, window, sibling].map(|id| fake_window(id, pid));
        for requested in [None, Some(window)] {
            let mut focus = bound(window, pid);
            // It may be a question about unsaved changes that nobody expects.
            let error = focus
                .verify(
                    &windows,
                    app(pid),
                    requested,
                    false,
                    keyboard_in(sheet, window, false),
                )
                .unwrap_err();
            assert!(error.to_string().contains("(windowId 8)"), "{error:#}");
            let landing = focus
                .verify(
                    &windows,
                    app(pid),
                    requested,
                    false,
                    keyboard_in(sheet, window, true),
                )
                .unwrap();
            assert_eq!(landing.surface, Some(sheet));
            // The target stays the same, so keys go on when the sheet closes.
            assert_eq!(focus, bound(window, pid));
            for elsewhere in [Some(sibling), None] {
                let keyboard = || {
                    Ok(elsewhere.map(|id| Keyboard {
                        surface: Some(id),
                        window: Some(id),
                        shown: true,
                    }))
                };
                assert!(
                    focus
                        .verify(&windows, app(pid), requested, false, keyboard)
                        .is_err()
                );
            }
        }
    }

    #[test]
    fn typing_goes_on_behind_suggestions_but_stops_when_the_keyboard_moves() {
        let pid = other_pid();
        let alone = [fake_window(7, pid)];
        let covered = [fake_window(8, pid), fake_window(7, pid)];
        let mut focus = KeyboardFocus::default();
        let mut landing = focus
            .verify(&alone, app(pid), None, false, not_asked)
            .unwrap();
        landing.check(&alone, app(pid), not_asked).unwrap();
        // Suggestions open, stay open and close again.
        landing
            .check(&covered, app(pid), keyboard_in(7, 7, false))
            .unwrap();
        landing.check(&covered, app(pid), not_asked).unwrap();
        landing
            .check(&alone, app(pid), keyboard_in(7, 7, false))
            .unwrap();
        // They do not hold up the next step either.
        focus
            .verify(&covered, app(pid), None, false, keyboard_in(7, 7, false))
            .unwrap();
        // A sheet or popover, a new window, or no answer from the app.
        assert!(
            landing
                .check(&covered, app(pid), keyboard_in(8, 7, true))
                .is_err()
        );
        assert!(
            landing
                .check(&covered, app(pid), keyboard_in(8, 8, false))
                .is_err()
        );
        assert!(landing.check(&covered, app(pid), || Ok(None)).is_err());
        // Another app became active, with or without a window in front.
        assert!(landing.check(&alone, app(pid + 1), not_asked).is_err());
        let other = [fake_window(9, pid + 1)];
        assert!(landing.check(&other, app(pid + 1), not_asked).is_err());

        // When a sheet closes halfway, the rest is not for its window.
        let mut landing = focus
            .verify(&covered, app(pid), None, false, keyboard_in(8, 7, true))
            .unwrap();
        landing.check(&covered, app(pid), not_asked).unwrap();
        assert!(
            landing
                .check(&alone, app(pid), keyboard_in(7, 7, false))
                .is_err()
        );
    }

    #[test]
    fn keys_go_to_a_launcher_only_if_the_call_may_have_opened_it() {
        let pid = other_pid();
        let windows = [fake_window(7, pid)];
        let launcher = ActiveApp {
            keyboard: Some(pid + 5),
            ..app(pid)
        };
        let verify = |mut focus: KeyboardFocus, active, requested| {
            focus.verify(&windows, active, requested, false, not_asked)
        };
        let unbound = KeyboardFocus::default();
        let mut pressed = bound(7, pid);
        pressed.note_key();
        assert!(verify(bound(7, pid), launcher, None).is_err());
        assert!(verify(unbound, launcher, Some(7)).is_err());
        assert!(verify(pressed, launcher, Some(7)).is_err());
        // Cmd+Space, for example, and then what to look for.
        verify(pressed, launcher, None).unwrap();
        verify(unbound, launcher, None).unwrap();
        pressed.set_target(&windows[0]);
        assert!(verify(pressed, launcher, None).is_err());

        // The user is writing in BenCode's own floating chat.
        pressed.note_key();
        let floating_chat = ActiveApp {
            keyboard: Some(std::process::id() as i32),
            ..app(pid)
        };
        for focus in [unbound, bound(7, pid), pressed] {
            let error = verify(focus, floating_chat, None).unwrap_err();
            assert!(error.to_string().contains("floating chat"), "{error:#}");
        }

        // Nobody knows, or macOS still names the app before this one.
        for active in [
            ActiveApp {
                keyboard: None,
                ..launcher
            },
            ActiveApp {
                bundled: false,
                ..launcher
            },
        ] {
            verify(bound(7, pid), active, Some(7)).unwrap();
        }
    }

    #[test]
    fn typing_stops_when_a_launcher_opens_or_closes_halfway() {
        let pid = other_pid();
        let windows = [fake_window(7, pid)];
        let launcher = ActiveApp {
            keyboard: Some(pid + 5),
            ..app(pid)
        };
        for (first, later) in [(app(pid), launcher), (launcher, app(pid))] {
            let mut landing = KeyboardFocus::default()
                .verify(&windows, first, None, false, not_asked)
                .unwrap();
            landing.check(&windows, first, not_asked).unwrap();
            assert!(landing.check(&windows, later, not_asked).is_err());
        }
    }

    #[test]
    fn a_step_gives_its_window_a_moment_to_come_forward() {
        let grant = crate::computer_use::Grant::default();
        let call = Call {
            grant: &grant,
            deadline: Instant::now() + Duration::from_secs(5),
        };
        let run = |patience, outcomes: [fn() -> Result<()>; 3]| {
            let mut tries = 0;
            let result = until_in_front(call, patience, || {
                tries += 1;
                outcomes[(tries - 1).min(2)]()
            });
            (result.is_ok(), tries)
        };
        let early: fn() -> Result<()> = || bail!(NotInFront(FOCUS_CHANGED));
        let other: fn() -> Result<()> = || bail!("The app does not answer.");
        let patience = Duration::from_secs(2);
        assert_eq!(run(patience, [early, early, || Ok(())]), (true, 3));
        assert_eq!(run(Duration::ZERO, [early, early, || Ok(())]), (false, 1));
        assert_eq!(run(patience, [early, other, || Ok(())]), (false, 2));
        let start = Instant::now();
        assert!(!run(Duration::from_millis(60), [early, early, early]).0);
        assert!(start.elapsed() >= Duration::from_millis(60));

        // What is worth waiting for: another window, app or keyboard in front.
        let pid = other_pid();
        let own = std::process::id() as i32;
        let verify = |windows: &[Window], active| {
            bound(7, pid)
                .verify(windows, active, None, false, keyboard_in(8, 7, false))
                .unwrap_err()
                .is::<NotInFront>()
        };
        let (target, sheet) = (|| fake_window(7, pid), || fake_window(8, pid));
        let floating_chat = ActiveApp {
            keyboard: Some(own),
            ..app(pid)
        };
        assert!(verify(&[fake_window(9, own), target()], app(own)));
        assert!(verify(&[fake_window(9, own), target()], app(pid)));
        assert!(verify(&[fake_window(9, pid + 1), target()], app(pid)));
        assert!(verify(&[fake_window(9, pid + 1)], app(pid)));
        assert!(verify(&[target()], floating_chat));
        // A sheet that nobody has looked at does not go away by waiting.
        assert!(!verify(&[sheet(), target()], app(pid)));
    }

    #[test]
    fn the_front_window_of_an_app_is_one_that_can_be_seen() {
        let pid = other_pid();
        let helper = || Window {
            alpha: 0.0,
            ..fake_window(1, pid)
        };
        let windows = vec![helper(), fake_window(2, pid + 1), fake_window(3, pid)];
        assert_eq!(front_of(windows, pid).map(|window| window.id), Some(3));
        assert!(front_of(vec![helper()], pid).is_none());

        // An alert stays on top of all apps, but only its own app waits for it.
        let alert = Window {
            modal: true,
            ..fake_window(4, pid)
        };
        assert!(counts_as_in_front(&alert, pid));
        assert!(!counts_as_in_front(&alert, pid + 1));
        assert!(counts_as_in_front(&fake_window(5, pid), pid + 1));
    }

    #[test]
    fn an_active_app_without_windows_takes_shortcuts_only() {
        let pid = other_pid();
        let other_app = [fake_window(9, pid + 1)];
        let bencode = [fake_window(9, std::process::id() as i32)];
        for windows in [&other_app[..], &bencode[..], &[]] {
            for start in [
                bound(7, pid),
                Target::App(Some(pid)).into(),
                Target::Unbound.into(),
            ] {
                let verify = |requested, shortcut| {
                    let mut focus = start;
                    focus
                        .verify(windows, app(pid), requested, shortcut, not_asked)
                        .map(|_| focus)
                };
                assert_eq!(
                    verify(None, true).unwrap(),
                    Target::App(Some(pid)).into(),
                    "{start:?}"
                );
                assert!(verify(None, false).is_err());
                assert!(verify(Some(7), true).is_err());
            }
        }
        let shortcut = |mut focus: KeyboardFocus, windows: &[Window], active| {
            focus.verify(windows, active, None, true, not_asked)
        };
        // Not the app this call acts on, or one it cannot tell yet.
        assert!(shortcut(bound(7, pid + 2), &other_app, app(pid)).is_err());
        assert!(shortcut(Target::App(None).into(), &other_app, app(pid)).is_err());
        // The lock screen is active without a normal window as well.
        let lock_screen = ActiveApp {
            regular: false,
            ..app(pid)
        };
        assert!(shortcut(Target::Unbound.into(), &other_app, lock_screen).is_err());
        // A window that is merely covered still has to be focused first.
        let covered = [fake_window(9, pid + 1), fake_window(7, pid)];
        assert!(shortcut(bound(7, pid), &covered, app(pid)).is_err());
    }

    #[test]
    fn a_wait_by_query_follows_an_app_that_is_still_opening() {
        let pid = other_pid();
        let wait = WaitUi::parse(json!({"query":"Search"})).unwrap();
        let mut focus = KeyboardFocus::default();
        focus.set_app(Some(pid));
        // Whichever window comes first may be a splash screen.
        for id in [7, 8] {
            assert!(wait.looks_in(&fake_window(id, pid), &focus, &[]));
        }
        assert!(!wait.looks_in(&fake_window(7, pid + 1), &focus, &[]));
        focus
            .verify(&[fake_window(8, pid)], app(pid), None, false, not_asked)
            .unwrap();
        assert_eq!(focus, bound(8, pid));
        assert!(!wait.looks_in(&fake_window(7, pid), &focus, &[]));
        focus.set_app(None);
        assert!(!wait.looks_in(&fake_window(7, pid), &focus, &[]));
    }

    #[test]
    fn a_wait_for_a_new_window_looks_past_those_already_open() {
        let pid = other_pid();
        let (focus, known) = (bound(7, pid), [7, 8]);
        let wait = WaitUi::parse(json!({"newWindow":true})).unwrap();
        for open in known {
            assert!(!wait.looks_in(&fake_window(open, pid), &focus, &known));
        }
        assert!(wait.looks_in(&fake_window(9, pid), &focus, &known));
        // Another app's window counts only when that app is named.
        assert!(!wait.looks_in(&fake_window(9, pid + 1), &focus, &known));
        let named = WaitUi::parse(json!({"app":"Notes","newWindow":true})).unwrap();
        assert!(named.looks_in(&fake_window(9, pid + 1), &focus, &known));
        assert!(!named.looks_in(&fake_window(8, pid), &focus, &known));
        assert!(WaitUi::parse(json!({"newWindow":true,"focused":true})).is_ok());
        for invalid in [
            json!({"newWindow":true,"windowId":7}),
            json!({"newWindow":true,"disappeared":true}),
            json!({"newWindow":"yes"}),
            json!({"newWindow":false}),
        ] {
            assert!(WaitUi::parse(invalid).is_err());
        }
    }

    #[test]
    fn wait_ui_combines_window_and_app_constraints_and_validates_conditions() {
        let target = fake_window(31, std::process::id() as i32 + 1);
        let wait = WaitUi::parse(json!({"windowId":31, "app":"noTES", "focused":true})).unwrap();
        assert!(wait.matches_window(&target));
        for bad_target in [
            json!({"windowId":31, "app":"Calculator"}),
            json!({"windowId":9, "app":"Notes"}),
        ] {
            assert!(!WaitUi::parse(bad_target).unwrap().matches_window(&target));
        }
        let wait = WaitUi::parse(json!({"query":"Find","visible":true, "enabled":true, "focused":true, "valueEquals":"Chào"})).unwrap();
        assert_eq!(wait.options.limit, Some(1));
        assert!(WaitUi::parse(json!({"windowId":31,"disappeared":true})).is_ok());
        for invalid in [
            json!({"app":"Notes", "enabled":true}),
            json!({"query":"Save","disappeared":true, "enabled":false}),
            json!({"query":"Save","valueEquals":["a"]}),
            json!({"query":"Save","valueEquals":"a".repeat(250)}),
            json!({"query":"Save","focused":"yes"}),
            // Ignoring a misspelt condition would end the wait at once.
            json!({"query":"Save","disappears":true}),
            json!({"query":"Save","isEnabled":true}),
        ] {
            assert!(WaitUi::parse(invalid).is_err());
        }
    }

    #[test]
    fn a_wait_goes_by_the_name_of_an_app_and_never_by_a_window_title() {
        let window = |id, app: &str, title: &str| Window {
            app: app.into(),
            title: title.into(),
            ..fake_window(id, other_pid())
        };
        let picked = |app: &str, windows: Vec<Window>| {
            WaitUi::parse(json!({ "app": app }))
                .unwrap()
                .pick(windows, &KeyboardFocus::default(), &[])
                .map(|window| window.id)
        };
        let browser = || window(1, "Google Chrome", "Release Notes");
        let notes = || window(2, "Notes", "Shopping");
        assert_eq!(picked("notes", vec![browser(), notes()]), Some(2));
        assert_eq!(picked("Notes", vec![browser()]), None);
        assert_eq!(picked("chrome", vec![notes(), browser()]), Some(1));
        // The name can start at any word, but not inside one.
        assert_eq!(picked("Code", vec![window(3, "Xcode", "")]), None);
        assert_eq!(picked("設定", vec![window(4, "システム設定", "")]), Some(4));
        // An app with exactly this name comes before those that contain it.
        let similar = || window(5, "Code Helper", "");
        assert_eq!(
            picked("code", vec![similar(), window(6, "Code", "")]),
            Some(6)
        );
        assert_eq!(
            picked("code", vec![similar(), window(7, "VS Code", "")]),
            Some(5)
        );
    }

    #[test]
    fn a_window_that_closed_takes_its_controls_with_it() {
        let answer = |args: Value, seen, closed| {
            let wait = WaitUi::parse(args).unwrap();
            wait.without_window(seen, |id| {
                assert_eq!(id, 7);
                closed
            })
        };
        let control = || json!({"query":"Save","disappeared":true});
        assert!(
            answer(control(), Some(7), true)
                .unwrap()
                .contains("its window closed")
        );
        // It may be hidden, or this wait never found the right window.
        assert_eq!(answer(control(), Some(7), false), None);
        assert_eq!(answer(control(), None, true), None);
        let window = || json!({"app":"Notes","disappeared":true});
        assert_eq!(
            answer(window(), Some(7), false),
            Some("Window disappeared.")
        );
        assert_eq!(
            answer(window(), None, false),
            Some("No such window is on screen.")
        );
        assert_eq!(answer(json!({"query":"Save"}), Some(7), true), None);
    }

    #[test]
    fn window_matching_requires_a_unique_best_match() {
        assert_eq!(
            match_window([(true, false), (true, true), (false, true)].into_iter()),
            Some(1)
        );
        assert_eq!(match_window([(true, true), (true, true)].into_iter()), None);
        assert_eq!(match_window([(false, false)].into_iter()), None);
        assert_eq!(match_window([(false, true)].into_iter()), Some(0));
        // A lone AX window falls back only when the app has no other window.
        assert_eq!(resolve_window(&[(false, false)], || true), Some(0));
        assert_eq!(resolve_window(&[(false, false)], || false), None);
        assert_eq!(resolve_window(&[(false, true)], || false), Some(0));
    }

    #[test]
    fn decodes_window_server_metadata_without_reading_real_windows() {
        let dictionary = |values: Vec<(&str, CFType)>| {
            let pairs: Vec<_> = values
                .into_iter()
                .map(|(name, value)| (CFString::new(name), value))
                .collect();
            CFDictionary::from_CFType_pairs(&pairs)
        };
        let bounds = dictionary(vec![
            ("X", CFNumber::from(-50).as_CFType()),
            ("Y", CFNumber::from(23).as_CFType()),
            ("Width", CFNumber::from(640).as_CFType()),
            ("Height", CFNumber::from(480).as_CFType()),
        ]);
        let decode = |layer: i32| {
            let row = dictionary(vec![
                ("kCGWindowNumber", CFNumber::from(37).as_CFType()),
                ("kCGWindowOwnerPID", CFNumber::from(111).as_CFType()),
                ("kCGWindowLayer", CFNumber::from(layer).as_CFType()),
                ("kCGWindowOwnerName", CFString::new("Preview").as_CFType()),
                ("kCGWindowName", CFString::new("Bản xem thử").as_CFType()),
                ("kCGWindowIsOnscreen", CFBoolean::true_value().as_CFType()),
                ("kCGWindowBounds", bounds.as_CFType()),
            ]);
            decode_window(row.as_CFTypeRef())
        };
        let decoded = decode(0).unwrap();
        assert_eq!((decoded.id, decoded.pid), (37, 111));
        assert!(decoded.on_screen && !decoded.modal);
        assert_eq!(decoded.title, "Bản xem thử");
        assert_eq!(decoded.bounds.origin.x, -50.0);
        assert!(decode(MODAL_LAYER).unwrap().modal);
        // The desktop, a floating palette, the Dock and the menu bar.
        for layer in [-2147483623, 3, 20, 24] {
            assert!(decode(layer).is_none(), "{layer}");
        }
    }

    #[test]
    fn parses_window_and_accessibility_requests() {
        for action in ["focus", "restore", "close"] {
            WindowAction::parse(json!({"windowId": 1, "action": action})).unwrap();
        }
        assert!(
            WindowAction::parse(
                json!({"windowId": 1, "action": "resize", "width": -1, "height": 45})
            )
            .is_err()
        );
        assert!(
            UiAction::parse(json!({
                "windowId": 2, "action": "control", "element": "3:deadbeef",
                "verb": "setText", "text": "Tiếng Việt"
            }))
            .is_ok()
        );
        assert!(
            UiAction::parse(json!({
                "action": "outline", "query": "Save", "interactiveOnly": true, "limit": 50
            }))
            .is_ok()
        );
        assert!(
            UiAction::parse(json!({
                "windowId": 2, "action": "control", "element": "3:deadbeef",
                "verb": "doubleClick"
            }))
            .is_ok()
        );
        assert!(
            UiAction::parse(json!({
                "action": "outline", "limit": 300
            }))
            .is_err()
        );
        // 150 Vietnamese accented characters (> 200 UTF-8 bytes) must be accepted; 201 rejected.
        let viet = "ệ".repeat(150);
        assert!(viet.len() > 200);
        assert!(UiAction::parse(json!({"action": "outline", "query": viet})).is_ok());
        assert!(UiAction::parse(json!({"action": "outline", "query": "ệ".repeat(201)})).is_err());
    }

    #[test]
    fn point_occlusion_blocks_covered_points_and_ignores_transparent_helpers() {
        use core_graphics::geometry::CGSize;
        let win = |id, app: &str, x, y, w, h, alpha| Window {
            id,
            pid: id as i32,
            bounds: CGRect::new(&CGPoint::new(x, y), &CGSize::new(w, h)),
            app: app.into(),
            title: String::new(),
            on_screen: true,
            alpha,
            modal: false,
        };
        let stack = vec![
            win(1, "Helper", 0.0, 0.0, 1440.0, 900.0, 0.0),
            win(2, "BenCode", 0.0, 0.0, 700.0, 800.0, 1.0),
            win(3, "Notes", 200.0, 100.0, 800.0, 600.0, 1.0),
        ];
        // Point inside Notes but covered by BenCode must be rejected.
        let err = check_point_unoccluded(&stack, 3, CGPoint::new(500.0, 300.0)).unwrap_err();
        assert!(err.to_string().contains("BenCode"), "{err:#}");
        // Exposed part of Notes (to the right of BenCode) is clickable even with transparent Helper above.
        assert!(check_point_unoccluded(&stack, 3, CGPoint::new(850.0, 300.0)).is_ok());
        // Window absent from current Space's on-screen list must be rejected.
        assert!(check_point_unoccluded(&stack, 99, CGPoint::new(850.0, 300.0)).is_err());
    }

    #[test]
    fn fast_path_window_identification_rejects_same_app_bounds_or_title_collisions() {
        use core_graphics::geometry::CGSize;
        let win = |id, pid, title: &str, x, y| Window {
            id,
            pid,
            bounds: CGRect::new(&CGPoint::new(x, y), &CGSize::new(800.0, 600.0)),
            app: "Notes".into(),
            title: title.into(),
            on_screen: true,
            alpha: 1.0,
            modal: false,
        };
        let front = || win(10, 500, "Untitled", 100.0, 100.0);
        let stacked = || win(11, 500, "Untitled", 100.0, 100.0);
        let moved_same_title = win(12, 500, "Untitled", 300.0, 200.0);
        let distinct = win(13, 500, "Settings", 300.0, 200.0);
        let other_app = win(14, 600, "Untitled", 100.0, 100.0);

        // Two stacked windows of the same app must NOT use the focused/cached fast path.
        assert!(!stacked().is_uniquely_identifiable(&[front(), stacked()]));
        // Same title in the same app must also fall back to full AX matching.
        assert!(!front().is_uniquely_identifiable(&[front(), moved_same_title]));
        // Distinct bounds & title in the same app, or collisions in a different PID, are safe.
        assert!(front().is_uniquely_identifiable(&[front(), distinct, other_app]));
    }
}
