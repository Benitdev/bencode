//! Apple's Accessibility API for window management and native controls.

use std::collections::{HashMap, VecDeque};
use std::ffi::c_void;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result, bail};
use core_foundation::array::{CFArray, CFArrayRef};
use core_foundation::base::{CFType, CFTypeRef, TCFType};
use core_foundation::boolean::CFBoolean;
use core_foundation::dictionary::CFDictionary;
use core_foundation::number::CFNumber;
use core_foundation::string::{CFString, CFStringRef};
use core_graphics::geometry::{CGPoint, CGRect, CGSize};
use serde_json::{Value, json};

use super::{Call, input, windows::Window};

#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    fn AXIsProcessTrusted() -> u8;
    fn AXIsProcessTrustedWithOptions(options: CFTypeRef) -> u8;
    static kAXTrustedCheckOptionPrompt: CFStringRef;
    fn AXUIElementCreateApplication(pid: i32) -> CFTypeRef;
    fn AXUIElementGetTypeID() -> usize;
    fn AXUIElementSetMessagingTimeout(element: CFTypeRef, seconds: f32) -> i32;
    fn AXUIElementCopyAttributeValue(
        element: CFTypeRef,
        name: CFStringRef,
        out: *mut CFTypeRef,
    ) -> i32;
    fn AXUIElementCopyMultipleAttributeValues(
        element: CFTypeRef,
        attributes: CFArrayRef,
        options: u32,
        values: *mut CFArrayRef,
    ) -> i32;
    fn AXUIElementSetAttributeValue(element: CFTypeRef, name: CFStringRef, value: CFTypeRef)
    -> i32;
    fn AXUIElementPerformAction(element: CFTypeRef, action: CFStringRef) -> i32;
    fn AXValueGetTypeID() -> usize;
    fn AXValueCreate(kind: u32, value: *const c_void) -> CFTypeRef;
    fn AXValueGetValue(value: CFTypeRef, kind: u32, out: *mut c_void) -> u8;
}

const POINT: u32 = 1; // kAXValueTypeCGPoint
const SIZE: u32 = 2; // kAXValueTypeCGSize
const ELEMENT_TIMEOUT: f32 = 0.4;
const MAX_DEPTH: usize = 18;
const DEFAULT_MAX_NODES: usize = 150;
const MAX_NODES_CAP: usize = 250;
const MAX_VISITED: usize = 1200;
const MAX_WALK: Duration = Duration::from_secs(4);
/// How far up to look for the window around a focused control.
const MAX_PARENTS: usize = 64;
/// kAXErrorInvalidUIElement: the app has already removed the element.
const INVALID_ELEMENT: i32 = -25202;
/// kAXErrorCannotComplete: the app did not answer in time.
const CANNOT_COMPLETE: i32 = -25204;
/// Keep at most this many cached short refs per turn.
const MAX_CACHED_REFS: usize = 600;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct OutlineOptions {
    pub query: Option<String>,
    pub interactive_only: bool,
    pub limit: Option<usize>,
    pub wait: Option<WaitConditions>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct WaitConditions {
    pub enabled: Option<bool>,
    pub focused: Option<bool>,
    pub visible: Option<bool>,
    pub value_equals: Option<Value>,
    pub disappeared: bool,
}

impl WaitConditions {
    pub fn validate(&self, query: bool) -> Result<()> {
        let element_condition =
            self.enabled.is_some() || self.visible.is_some() || self.value_equals.is_some();
        if !query && (element_condition || self.focused == Some(false)) {
            bail!("Element conditions require a query.");
        }
        if self.disappeared && (element_condition || self.focused.is_some()) {
            bail!("disappeared cannot be combined with other wait conditions.");
        }
        // AX value strings are clipped at 250 characters. Never match a
        // clipped prefix as if it were the entire value.
        if let Some(value) = &self.value_equals
            && !matches!(value, Value::Bool(_) | Value::Number(_))
            && !value.as_str().is_some_and(|s| s.chars().count() < 250)
        {
            bail!("valueEquals requires a boolean, number or string under 250 characters.");
        }
        Ok(())
    }

    fn matches(&self, attrs: &NodeAttrs, focused: Option<bool>, window: CGRect) -> bool {
        if self.disappeared {
            // Disabled controls still exist.
            return true;
        }
        let enabled = match self.enabled {
            Some(expected) => attrs.enabled == Some(expected),
            None => attrs.enabled != Some(false),
        };
        enabled
            && self
                .focused
                .is_none_or(|expected| focused == Some(expected))
            && self.value_equals.as_ref().is_none_or(|expected| {
                attrs
                    .value
                    .as_ref()
                    .is_some_and(|value| same_value(expected, value))
            })
            && self.visible.is_none_or(|expected| {
                attrs.bounds.is_some_and(|b| {
                    let intersects = b.size.width > 0.0
                        && b.size.height > 0.0
                        && b.origin.x < window.origin.x + window.size.width
                        && b.origin.y < window.origin.y + window.size.height
                        && b.origin.x + b.size.width > window.origin.x
                        && b.origin.y + b.size.height > window.origin.y;
                    intersects == expected
                })
            })
    }
}

/// Native controls report on and off as 1 and 0, and some keep a value like
/// 0.3 with less precision than JSON does.
fn same_value(expected: &Value, actual: &Value) -> bool {
    let number = |value: &Value| match value {
        Value::Bool(on) => Some(f64::from(u8::from(*on))),
        other => other.as_f64(),
    };
    match number(expected).zip(number(actual)) {
        Some((expected, actual)) => (expected - actual).abs() < 1e-6,
        None => expected == actual,
    }
}

/// Identifies the target window and turn for an Accessibility outline or control.
#[derive(Clone, Copy, Debug)]
pub struct WindowTarget {
    pub turn: u64,
    pub id: u32,
    pub pid: i32,
    pub bounds: CGRect,
}

/// Action to execute on a resolved Accessibility element.
#[derive(Clone, Copy)]
pub struct ControlOp<'a> {
    pub verb: Control,
    pub text: Option<&'a str>,
}

/// Asks for the Accessibility grant the window and control tools need
/// (`AXIsProcessTrusted`); true when BenCode already has it.
pub fn request_permission() -> bool {
    // SAFETY: Apple's constant key, borrowed for the dictionary's life.
    let key = unsafe { CFString::wrap_under_get_rule(kAXTrustedCheckOptionPrompt) };
    let options = CFDictionary::from_CFType_pairs(&[(key, CFBoolean::true_value())]);
    // SAFETY: the options dictionary lives through the call; macOS shows
    // its prompt asynchronously.
    unsafe { AXIsProcessTrustedWithOptions(options.as_CFTypeRef()) != 0 }
}

pub struct Element(CFType);

// SAFETY: `AXUIElementRef` is an immutable Mach-port-backed CFType safe to
// transfer across threads; BenCode serializes desktop actions under a Mutex.
unsafe impl Send for Element {}

impl Clone for Element {
    fn clone(&self) -> Self {
        Self(self.0.clone())
    }
}

/// One hop along an AX child path, remembering whether the index came from
/// `AXVisibleChildren` or `AXChildren` so stale-handle fallback walks the
/// exact same child list that `outline` indexed into.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct PathStep {
    index: isize,
    visible_children: bool,
}

/// Per-turn short ref (`e1`, `e2`, …) and AX window cache so `control` avoids
/// re-scanning `AXWindows` and re-walking `AXChildren` paths on every action.
#[derive(Default)]
pub struct UiCache {
    owner: Option<u64>,
    next_ref: u64,
    refs: HashMap<String, CachedRef>,
    ref_order: VecDeque<String>,
    windows: HashMap<u32, Element>,
    next_snapshot: u64,
    last: Option<Snapshot>,
    /// Sheets and popovers whose controls the agent has been shown.
    shown: Vec<Element>,
}

// Keep only the last complete public outline. Row hashes avoid retaining
// accessibility values and labels after an outline is sent.
struct Snapshot {
    window_id: u32,
    pid: i32,
    options: OutlineOptions,
    rows: Vec<(String, u64)>,
}

struct CachedRef {
    window_id: u32,
    element: Element,
    path: Vec<PathStep>,
    fingerprint: String,
}

impl UiCache {
    fn reset_if_new_turn(&mut self, turn: u64) {
        if self.owner != Some(turn) {
            self.refs.clear();
            self.ref_order.clear();
            self.windows.clear();
            self.last = None;
            self.shown.clear();
            self.next_ref = 0;
            self.owner = Some(turn);
        }
    }

    /// The Accessibility window of `window_id`, last seen in this turn. It may
    /// have closed since, and then it is what tells so.
    pub fn cached_window(&self, turn: u64, window_id: u32) -> Option<Element> {
        (self.owner == Some(turn))
            .then(|| self.windows.get(&window_id).cloned())
            .flatten()
    }

    pub fn store_window(&mut self, turn: u64, window_id: u32, element: Element) {
        self.reset_if_new_turn(turn);
        if self.windows.len() >= 16 {
            self.windows.clear();
        }
        self.windows.insert(window_id, element);
    }

    fn note_shown(&mut self, turn: u64, overlay: &Element) {
        self.reset_if_new_turn(turn);
        if !self.was_shown(turn, overlay) {
            if self.shown.len() >= 16 {
                self.shown.remove(0);
            }
            self.shown.push(overlay.clone());
        }
    }

    /// Whether an outline, wait or control of this turn listed a control in
    /// this sheet or popover, so the agent knows it is open.
    pub fn was_shown(&self, turn: u64, overlay: &Element) -> bool {
        self.owner == Some(turn) && self.shown.iter().any(|seen| seen.same_element(overlay))
    }

    pub fn snapshot(
        &mut self,
        window: &Window,
        options: OutlineOptions,
        since: Option<u64>,
        mut result: OutlineResult,
    ) -> String {
        let previous = self.last.take().filter(|prev| {
            since == Some(self.next_snapshot)
                && prev.window_id == window.id
                && prev.pid == window.pid
                && prev.options == options
                && !result.truncated
        });
        self.next_snapshot += 1;
        let mut header = format!("snapshotId={}", self.next_snapshot);
        if !result.truncated {
            let rows: Vec<_> = result
                .entries
                .iter()
                .map(|entry| {
                    let mut hasher = DefaultHasher::new();
                    entry.hash(&mut hasher);
                    (entry.ref_id.clone(), hasher.finish())
                })
                .collect();
            if let Some(previous) = previous {
                // Reused refs remain at the same index. A reordered element
                // gets a fresh ref, so the client also retires its old one.
                let removed = previous
                    .rows
                    .iter()
                    .enumerate()
                    .filter_map(|(index, (id, _))| {
                        rows.get(index)
                            .is_none_or(|row| row.0 != *id)
                            .then_some(id.as_str())
                    })
                    .collect::<Vec<_>>();
                header.push_str(&format!(
                    " since={} removed=[{}]",
                    self.next_snapshot - 1,
                    removed.join(",")
                ));
                result.entries = result
                    .entries
                    .into_iter()
                    .enumerate()
                    .filter(|(index, _)| previous.rows.get(*index) != rows.get(*index))
                    .map(|(_, entry)| entry)
                    .collect();
            }
            self.last = Some(Snapshot {
                window_id: window.id,
                pid: window.pid,
                options,
                rows,
            });
        }
        format!(
            "{header} {}",
            result.format(
                window.id,
                &window.app,
                &window.title,
                window.rounded_bounds()
            )
        )
    }

    fn alloc_ref(
        &mut self,
        turn: u64,
        window_id: u32,
        element: Element,
        path: &[PathStep],
        fingerprint: String,
        index: usize,
    ) -> String {
        self.reset_if_new_turn(turn);
        // A stable short ref must still name the very same native control.
        // Refresh its position so it cannot be evicted within this outline.
        if let Some((id, _)) = self.last.as_ref().and_then(|s| s.rows.get(index))
            && let Some(old) = self.refs.get(id)
            && old.window_id == window_id
            && old.path == path
            && old.fingerprint == fingerprint
            && old.element.same_element(&element)
        {
            self.ref_order.retain(|item| item != id);
            self.ref_order.push_back(id.clone());
            return id.clone();
        }
        // Evict only the oldest refs (FIFO) so refs allocated earlier in the
        // same outline (<= MAX_NODES_CAP = 250 < MAX_CACHED_REFS = 600) are
        // never invalidated mid-outline.
        while self.refs.len() >= MAX_CACHED_REFS {
            if let Some(oldest) = self.ref_order.pop_front() {
                self.refs.remove(&oldest);
            } else {
                self.refs.clear();
                break;
            }
        }
        self.next_ref += 1;
        let id = format!("e{}", self.next_ref);
        self.ref_order.push_back(id.clone());
        self.refs.insert(
            id.clone(),
            CachedRef {
                window_id,
                element,
                path: path.to_vec(),
                fingerprint,
            },
        );
        id
    }

    fn get_ref(&self, turn: u64, reference: &str) -> Option<&CachedRef> {
        (self.owner == Some(turn))
            .then(|| self.refs.get(reference))
            .flatten()
    }
}

/// What `outline` needs to know before reading an element's details.
struct Node {
    role: String,
    /// The children, and whether they came from `AXVisibleChildren`.
    children: Option<(CFArray, bool)>,
    /// The app did not answer in time, so there may be more here.
    incomplete: bool,
}

/// Attributes fetched in one Mach IPC per candidate node during `outline`.
struct NodeAttrs {
    title: String,
    description: String,
    identifier: String,
    value: Option<Value>,
    enabled: Option<bool>,
    bounds: Option<CGRect>,
}

impl Element {
    pub fn application(pid: i32) -> Result<Self> {
        // macOS answers Accessibility calls on our own process in-process,
        // on the calling thread: from the background executor that runs
        // AppKit off the main thread and aborts the app.
        if u32::try_from(pid).is_ok_and(|pid| pid == std::process::id()) {
            bail!(
                "BenCode cannot control its own windows through Accessibility. \
                 Act on another app's window, or use display coordinates."
            );
        }
        // SAFETY: queries the calling process and returns an owned AX object.
        if unsafe { AXIsProcessTrusted() } == 0 {
            bail!("Grant BenCode Accessibility access in macOS Privacy & Security, then retry.");
        }
        let value = unsafe { AXUIElementCreateApplication(pid) };
        if value.is_null() {
            bail!("macOS did not return an Accessibility object for process {pid}.");
        }
        Self::from_cf(unsafe { CFType::wrap_under_create_rule(value) })
            .context("macOS did not return an Accessibility application.")
    }

    /// Asks Chromium/Electron apps to expose their full Accessibility tree.
    /// Harmless no-op on native AppKit/SwiftUI apps that ignore these flags.
    fn enable_enhanced_accessibility(&self, call: Call<'_>) -> Result<()> {
        call.check()?;
        let _ = self.set_bool("AXEnhancedUserInterface", true);
        call.check()?;
        let _ = self.set_bool("AXManualAccessibility", true);
        call.check()
    }

    fn from_cf(value: CFType) -> Option<Self> {
        // SAFETY: only AX objects are passed to the messaging APIs.
        if value.type_of() != unsafe { AXUIElementGetTypeID() } {
            return None;
        }
        unsafe { AXUIElementSetMessagingTimeout(value.as_CFTypeRef(), ELEMENT_TIMEOUT) };
        Some(Self(value))
    }

    fn attribute(&self, name: &str) -> Option<CFType> {
        self.copy_attribute(name).ok()
    }

    /// One attribute, or the `AXError` that says why it could not be read.
    fn copy_attribute(&self, name: &str) -> Result<CFType, i32> {
        let name = CFString::new(name);
        let mut value = std::ptr::null();
        // SAFETY: `out` receives an owned CF object if the call succeeds.
        let error = unsafe {
            AXUIElementCopyAttributeValue(
                self.0.as_CFTypeRef(),
                name.as_concrete_TypeRef(),
                &mut value,
            )
        };
        if error != 0 || value.is_null() {
            return Err(error);
        }
        Ok(unsafe { CFType::wrap_under_create_rule(value) })
    }

    /// Reads multiple attributes in a single Mach IPC round-trip. Missing or
    /// unsupported attributes come back as `None`.
    fn attributes(&self, names: &[&str]) -> Option<Vec<Option<CFType>>> {
        let cf_names: Vec<CFString> = names.iter().map(|n| CFString::new(n)).collect();
        let attr_array = CFArray::from_CFTypes(&cf_names);
        let mut raw_values: CFArrayRef = std::ptr::null();
        // SAFETY: `attr_array` is a valid CFArray<CFString>; on success `raw_values`
        // is an owned CFArray with one entry per requested attribute.
        let error = unsafe {
            AXUIElementCopyMultipleAttributeValues(
                self.0.as_CFTypeRef(),
                attr_array.as_concrete_TypeRef(),
                0,
                &mut raw_values,
            )
        };
        if error != 0 || raw_values.is_null() {
            return None;
        }
        let values: CFArray<CFType> = unsafe { CFArray::wrap_under_create_rule(raw_values) };
        if values.len() as usize != names.len() {
            return None;
        }
        Some(
            (0..values.len())
                .map(|idx| values.get(idx).map(|item| item.clone()))
                .collect(),
        )
    }

    pub fn text(&self, name: &str) -> Option<String> {
        self.attribute(name)?
            .downcast_into::<CFString>()
            .map(|text| text.to_string())
    }

    pub fn boolean(&self, name: &str) -> Option<bool> {
        self.attribute(name)?
            .downcast_into::<CFBoolean>()
            .map(bool::from)
    }

    pub fn child(&self, name: &str) -> Option<Self> {
        Self::from_cf(self.attribute(name)?)
    }

    fn array(&self, name: &str) -> Option<CFArray> {
        self.attribute(name)?.downcast_into::<CFArray>()
    }

    pub fn windows(&self) -> Vec<Self> {
        self.array("AXWindows").map_or_else(Vec::new, |array| {
            array
                .iter()
                .filter_map(|value| element_ref(*value))
                .collect()
        })
    }

    /// Reads window bounds and title in one IPC call for fast window matching.
    pub fn window_geometry_and_title(&self) -> (Option<CGRect>, Option<String>) {
        if let Some(vals) = self.attributes(&["AXPosition", "AXSize", "AXTitle"]) {
            let pos = vals[0]
                .as_ref()
                .and_then(|v| decode_ax_value::<CGPoint>(v, POINT));
            let size = vals[1]
                .as_ref()
                .and_then(|v| decode_ax_value::<CGSize>(v, SIZE));
            let bounds = pos.zip(size).map(|(p, s)| CGRect::new(&p, &s));
            let title = vals[2]
                .as_ref()
                .and_then(|v| v.downcast::<CFString>())
                .map(|s| s.to_string());
            return (bounds, title);
        }
        (self.bounds(), self.text("AXTitle"))
    }

    pub fn bounds(&self) -> Option<CGRect> {
        if let Some(vals) = self.attributes(&["AXPosition", "AXSize"]) {
            let pos = vals[0]
                .as_ref()
                .and_then(|v| decode_ax_value::<CGPoint>(v, POINT))?;
            let size = vals[1]
                .as_ref()
                .and_then(|v| decode_ax_value::<CGSize>(v, SIZE))?;
            return Some(CGRect::new(&pos, &size));
        }
        let position = self.geometry("AXPosition", POINT)?;
        let size = self.geometry("AXSize", SIZE)?;
        Some(CGRect::new(&position, &size))
    }

    fn geometry<T: Default>(&self, name: &str, kind: u32) -> Option<T> {
        let value = self.attribute(name)?;
        decode_ax_value(&value, kind)
    }

    fn set(&self, name: &str, value: &impl TCFType) -> Result<()> {
        let attr = CFString::new(name);
        // SAFETY: both typed CF objects live through the call.
        let error = unsafe {
            AXUIElementSetAttributeValue(
                self.0.as_CFTypeRef(),
                attr.as_concrete_TypeRef(),
                value.as_CFTypeRef(),
            )
        };
        ax_result(error, name)
    }

    pub fn set_bool(&self, name: &str, enabled: bool) -> Result<()> {
        self.set(name, &CFBoolean::from(enabled))
    }

    pub fn set_position(&self, x: f64, y: f64) -> Result<()> {
        self.set_geometry("AXPosition", POINT, &CGPoint::new(x, y))
    }

    pub fn set_size(&self, width: f64, height: f64) -> Result<()> {
        self.set_geometry("AXSize", SIZE, &CGSize::new(width, height))
    }

    fn set_geometry<T>(&self, name: &str, kind: u32, geometry: &T) -> Result<()> {
        // SAFETY: the caller pairs the native struct with its AX kind.
        let value = unsafe { AXValueCreate(kind, (geometry as *const T).cast()) };
        if value.is_null() {
            bail!("Could not create a macOS window geometry value.");
        }
        self.set(name, &unsafe { CFType::wrap_under_create_rule(value) })
    }

    pub fn action(&self, action: &str) -> Result<()> {
        let attr = CFString::new(action);
        // SAFETY: the AX object and action live through this call.
        let error =
            unsafe { AXUIElementPerformAction(self.0.as_CFTypeRef(), attr.as_concrete_TypeRef()) };
        ax_result(error, action)
    }

    fn same_element(&self, other: &Self) -> bool {
        self.0 == other.0
    }

    /// The Window Server's ID of the window that shows this element. A sheet
    /// or popover is a window of its own. `None` if macOS does not say.
    pub fn window_id(&self) -> Option<u32> {
        type GetWindow = unsafe extern "C" fn(CFTypeRef, *mut u32) -> i32;
        let get_window = super::system_function(c"_AXUIElementGetWindow")?;
        let mut id = 0;
        // SAFETY: window managers have always called it with these arguments,
        // and it only writes the ID.
        let error = unsafe {
            let get_window: GetWindow = std::mem::transmute(get_window);
            get_window(self.0.as_CFTypeRef(), &mut id)
        };
        (error == 0 && id != 0).then_some(id)
    }

    /// Whether the app took this element away, as it does with a window that
    /// closes. Hidden and minimized windows still answer.
    pub fn is_removed(&self) -> bool {
        matches!(self.copy_attribute("AXRole"), Err(INVALID_ELEMENT))
    }

    /// Reads `AXRole` + children (`AXVisibleChildren` preferred for scrollable
    /// lists/tables, falling back to `AXChildren`) in a single IPC call.
    /// Returns `None` for an element that no longer exists.
    fn role_and_children(&self, call: Call<'_>) -> Result<Option<Node>> {
        if let Some(vals) = self.attributes(&["AXRole", "AXVisibleChildren", "AXChildren"]) {
            let role = vals[0]
                .as_ref()
                .and_then(|v| v.downcast::<CFString>())
                .map(|s| s.to_string())
                .unwrap_or_default();
            let visible = vals[1].as_ref().and_then(|v| v.downcast::<CFArray>());
            let all = vals[2].as_ref().and_then(|v| v.downcast::<CFArray>());
            let children = if prefers_visible_children(&role) {
                visible
                    .filter(|c| !c.is_empty())
                    .map(|c| (c, true))
                    .or_else(|| all.map(|c| (c, false)))
            } else {
                all.map(|c| (c, false))
            };
            return Ok(Some(Node {
                role,
                children,
                incomplete: false,
            }));
        }
        let node = read_node(|name| {
            // Each attribute may itself block waiting on the app.
            call.check().map_err(|_| CANNOT_COMPLETE)?;
            self.copy_attribute(name)
        });
        call.check()?;
        Ok(node)
    }

    /// Reads all display/matching metadata for a candidate leaf node in one IPC.
    fn node_attrs(&self, role: &str, call: Call<'_>) -> Result<NodeAttrs> {
        let want_value = !matches!(
            role,
            "AXWindow" | "AXScrollArea" | "AXSplitGroup" | "AXToolbar"
        );
        if let Some(vals) = self.attributes(&[
            "AXTitle",
            "AXDescription",
            "AXIdentifier",
            "AXSubrole",
            "AXValue",
            "AXEnabled",
            "AXPosition",
            "AXSize",
        ]) {
            let title = vals[0]
                .as_ref()
                .and_then(|v| v.downcast::<CFString>())
                .map(|s| s.to_string())
                .unwrap_or_default();
            let description = vals[1]
                .as_ref()
                .and_then(|v| v.downcast::<CFString>())
                .map(|s| s.to_string())
                .unwrap_or_default();
            let identifier = vals[2]
                .as_ref()
                .and_then(|v| v.downcast::<CFString>())
                .map(|s| s.to_string())
                .unwrap_or_default();
            let subrole = vals[3]
                .as_ref()
                .and_then(|v| v.downcast::<CFString>())
                .map(|s| s.to_string());
            let is_secure = matches!(role, "AXTextField" | "AXTextArea")
                && subrole.as_deref() == Some("AXSecureTextField");
            let value = if want_value && !is_secure {
                vals[4].as_ref().and_then(decode_ax_attr_value)
            } else {
                None
            };
            let enabled = vals[5]
                .as_ref()
                .and_then(|v| v.downcast::<CFBoolean>())
                .map(bool::from);
            let pos = vals[6]
                .as_ref()
                .and_then(|v| decode_ax_value::<CGPoint>(v, POINT));
            let size = vals[7]
                .as_ref()
                .and_then(|v| decode_ax_value::<CGSize>(v, SIZE));
            let bounds = pos.zip(size).map(|(p, s)| CGRect::new(&p, &s));
            return Ok(NodeAttrs {
                title,
                description,
                identifier,
                value,
                enabled,
                bounds,
            });
        }

        // Fallback if the target app rejects multi-attribute queries.
        // Each individual attribute may itself block waiting on the app.
        call.check()?;
        let title = self.text("AXTitle").unwrap_or_default();
        call.check()?;
        let description = if title.is_empty() {
            self.text("AXDescription").unwrap_or_default()
        } else {
            String::new()
        };
        call.check()?;
        let identifier = self.text("AXIdentifier").unwrap_or_default();
        call.check()?;
        let subrole = self.text("AXSubrole");
        call.check()?;
        let is_secure = matches!(role, "AXTextField" | "AXTextArea")
            && subrole.as_deref() == Some("AXSecureTextField");
        let value = if want_value && !is_secure {
            self.attribute("AXValue")
                .as_ref()
                .and_then(decode_ax_attr_value)
        } else {
            None
        };
        call.check()?;
        let enabled = self.boolean("AXEnabled");
        call.check()?;
        Ok(NodeAttrs {
            title,
            description,
            identifier,
            value,
            enabled,
            bounds: self.bounds(),
        })
    }

    /// What is around the control or window that `focused` names, such as
    /// `AXFocusedUIElement`: see `surfaces`.
    pub fn surfaces_around(&self, focused: &str, call: Call<'_>) -> Result<Vec<Self>> {
        self.child(focused)
            .map_or_else(|| Ok(Vec::new()), |element| element.surfaces(call))
    }

    /// The sheet or popover that shows this control, if it is in one.
    pub fn overlay(&self, call: Call<'_>) -> Result<Option<Self>> {
        Ok(self.surfaces(call)?.into_iter().next().filter(|surface| {
            surface
                .text("AXRole")
                .is_some_and(|role| is_overlay_role(&role))
        }))
    }

    /// The sheets and popovers around this element, from the inside out, and
    /// then the window they belong to. Each is a window of its own on screen,
    /// but Accessibility lists them only as part of that window.
    fn surfaces(&self, call: Call<'_>) -> Result<Vec<Self>> {
        let deadline = call.limited(Duration::from_secs(1)).deadline;
        let mut surfaces = Vec::new();
        let mut next = Some(self.clone());
        for _ in 0..MAX_PARENTS {
            call.check()?;
            let Some(element) = next.filter(|_| Instant::now() < deadline) else {
                break;
            };
            let role = element.text("AXRole").unwrap_or_default();
            if role == "AXWindow" {
                surfaces.push(element);
                break;
            }
            next = element.child("AXParent");
            if is_overlay_role(&role) {
                surfaces.push(element);
            }
        }
        Ok(surfaces)
    }

    pub fn outline(
        &self,
        app: &Element,
        target: WindowTarget,
        options: &OutlineOptions,
        cache: &mut UiCache,
        call: Call<'_>,
    ) -> Result<OutlineResult> {
        call.check()?;
        let limit = options
            .limit
            .unwrap_or(DEFAULT_MAX_NODES)
            .clamp(1, MAX_NODES_CAP);
        let query = options
            .query
            .as_deref()
            .map(str::trim)
            .filter(|q| !q.is_empty())
            .map(str::to_lowercase);
        let focused = app.child("AXFocusedUIElement");
        let mut outline = Outline {
            call,
            wait: options.wait.as_ref(),
            bounds: target.bounds,
            cache,
            turn: target.turn,
            window_id: target.id,
            focused,
            deadline: call.limited(MAX_WALK).deadline,
            limit,
            query,
            interactive_only: options.interactive_only,
            visited: 0,
            entries: Vec::new(),
            truncated: false,
        };
        outline.walk(self)?;

        // Electron/Chromium apps often return an empty AX tree until enhanced
        // accessibility is enabled on the application; retry once if empty.
        if outline.entries.is_empty() && outline.visited <= 3 && Instant::now() < outline.deadline {
            app.enable_enhanced_accessibility(call)?;
            outline.visited = 0;
            outline.truncated = false;
            outline.walk(self)?;
        }

        call.check()?;
        // A missing AX tree is not evidence that a control disappeared.
        if outline.visited <= 1 && outline.entries.is_empty() {
            outline.truncated = true;
        }
        Ok(OutlineResult {
            entries: outline.entries,
            truncated: outline.truncated,
        })
    }

    pub fn control(
        &self,
        reference: &str,
        op: ControlOp<'_>,
        target: WindowTarget,
        cache: &UiCache,
        call: Call<'_>,
    ) -> Result<()> {
        let current = self.resolve_ref(reference, target.turn, target.id, cache, call)?;
        perform_control(&current, op, target, call)
    }

    /// Finds interactive controls matching `query` in this window and runs
    /// `op` immediately if there is a unique match; otherwise returns an
    /// error listing candidate refs so the agent can pick without a blind retry.
    pub fn control_by_query(
        &self,
        app: &Element,
        query: &str,
        op: ControlOp<'_>,
        target: WindowTarget,
        cache: &mut UiCache,
        call: Call<'_>,
    ) -> Result<String> {
        let opts = OutlineOptions {
            query: Some(query.to_string()),
            interactive_only: true,
            limit: Some(12),
            wait: None,
        };
        let result = self.outline(app, target, &opts, cache, call)?;
        let chosen = select_query_match(query, target.id, &result)?;
        let resolved = self.resolve_ref(&chosen.ref_id, target.turn, target.id, cache, call)?;
        perform_control(&resolved, op, target, call)?;
        Ok(chosen.format_line())
    }

    fn resolve_ref(
        &self,
        reference: &str,
        turn: u64,
        window_id: u32,
        cache: &UiCache,
        call: Call<'_>,
    ) -> Result<Element> {
        call.check()?;
        // Fast path: short ref (`e12`) cached from a recent outline in this turn.
        if let Some(cached) = cache.get_ref(turn, reference) {
            if cached.window_id != window_id {
                bail!(
                    "Element {reference} belongs to window {}, not window {window_id}.",
                    cached.window_id
                );
            }
            if cached.element.description().fingerprint() == cached.fingerprint {
                return Ok(cached.element.clone());
            }
            // Element handle went stale; fall back to its recorded child path.
            if let Ok(resolved) = self.walk_path(&cached.path, call)
                && resolved.description().fingerprint() == cached.fingerprint
            {
                return Ok(resolved);
            }
            bail!("The element changed. Request a fresh outline.");
        }

        // Legacy path ref (`0.2.1:<16-hex-fingerprint>`).
        let (path, fingerprint) = reference
            .split_once(':')
            .context("Use an element ref from computer_ui outline (e.g. e1).")?;
        let steps: Vec<PathStep> = if path.is_empty() {
            Vec::new()
        } else {
            path.split('.')
                .map(|part| {
                    part.parse::<isize>().map(|index| PathStep {
                        index,
                        visible_children: false,
                    })
                })
                .collect::<std::result::Result<_, _>>()?
        };
        let current = self.walk_path(&steps, call)?;
        if fingerprint != current.description().fingerprint() {
            bail!("The element changed. Request a fresh outline.");
        }
        Ok(current)
    }

    fn walk_path(&self, path: &[PathStep], call: Call<'_>) -> Result<Element> {
        if path.len() > MAX_DEPTH {
            bail!("Invalid element reference. Request a fresh outline.");
        }
        let mut current = Self(self.0.clone());
        for &step in path {
            call.check()?;
            if step.index < 0 {
                bail!("Invalid element reference.");
            }
            let attr = if step.visible_children {
                "AXVisibleChildren"
            } else {
                "AXChildren"
            };
            current = current
                .array(attr)
                .and_then(|children| {
                    children
                        .get(step.index)
                        .and_then(|value| element_ref(*value))
                })
                .context("The element changed. Request a fresh outline.")?;
        }
        Ok(current)
    }

    fn description(&self) -> Description {
        if let Some(vals) = self.attributes(&["AXRole", "AXTitle", "AXDescription", "AXIdentifier"])
        {
            let role = vals[0]
                .as_ref()
                .and_then(|v| v.downcast::<CFString>())
                .map(|s| s.to_string())
                .unwrap_or_default();
            let title = vals[1]
                .as_ref()
                .and_then(|v| v.downcast::<CFString>())
                .map(|s| s.to_string())
                .filter(|t| !t.is_empty());
            let label = title
                .or_else(|| {
                    vals[2]
                        .as_ref()
                        .and_then(|v| v.downcast::<CFString>())
                        .map(|s| s.to_string())
                })
                .unwrap_or_default();
            let identifier = vals[3]
                .as_ref()
                .and_then(|v| v.downcast::<CFString>())
                .map(|s| s.to_string())
                .unwrap_or_default();
            return Description {
                role,
                label,
                identifier,
            };
        }
        let role = self.text("AXRole").unwrap_or_default();
        let label = self
            .text("AXTitle")
            .filter(|text| !text.is_empty())
            .or_else(|| self.text("AXDescription"))
            .unwrap_or_default();
        let identifier = self.text("AXIdentifier").unwrap_or_default();
        Description {
            role,
            label,
            identifier,
        }
    }
}

fn select_query_match<'a>(
    query: &str,
    window_id: u32,
    result: &'a OutlineResult,
) -> Result<&'a OutlineEntry> {
    if result.entries.is_empty() {
        bail!("No interactive control matching {query:?} found in window {window_id}.");
    }
    if result.truncated {
        let preview: Vec<String> = result
            .entries
            .iter()
            .take(8)
            .map(OutlineEntry::format_line)
            .collect();
        bail!(
            "Outline for {query:?} was truncated before checking the whole window; \
             pass an element ref explicitly:\n{}",
            preview.join("\n")
        );
    }
    // Prefer an exact case-insensitive label match if one exists uniquely.
    let lower = query.trim().to_lowercase();
    let exact: Vec<&OutlineEntry> = result
        .entries
        .iter()
        .filter(|e| e.label.trim().to_lowercase() == lower)
        .collect();
    if exact.len() == 1 {
        return Ok(exact[0]);
    }
    if result.entries.len() == 1 {
        return Ok(&result.entries[0]);
    }
    let preview: Vec<String> = result
        .entries
        .iter()
        .take(8)
        .map(OutlineEntry::format_line)
        .collect();
    bail!(
        "Multiple controls match {query:?}; pass element ref explicitly:\n{}",
        preview.join("\n")
    );
}

fn perform_control(
    current: &Element,
    ControlOp { verb, text }: ControlOp<'_>,
    target: WindowTarget,
    call: Call<'_>,
) -> Result<()> {
    call.check()?;
    if current.boolean("AXEnabled") == Some(false) {
        bail!("The control is disabled. Wait for it to become enabled before retrying.");
    }
    call.check()?;
    match verb {
        Control::Press => current.action("AXPress"),
        Control::Focus => current.set_bool("AXFocused", true),
        Control::Increment => current.action("AXIncrement"),
        Control::Decrement => current.action("AXDecrement"),
        Control::SetText => {
            if current.text("AXSubrole").as_deref() == Some("AXSecureTextField") {
                bail!("This is a secure text field. Use normal keyboard input.");
            }
            call.check()?;
            current.set(
                "AXValue",
                &CFString::new(text.context("setText requires text.")?),
            )
        }
        Control::Click | Control::DoubleClick => {
            let bounds = current
                .bounds()
                .context("This element has no on-screen bounds to click.")?;
            let (window_id, window_bounds) = super::windows::showing(current, target, call)?;
            let center = element_center(bounds, window_bounds)?;
            super::windows::ensure_point_visible(window_id, center)?;
            let count = if matches!(verb, Control::DoubleClick) {
                2
            } else {
                1
            };
            call.input(|held| input::click_point(center, count, held, call))
        }
    }
}

fn decode_ax_value<T: Default>(value: &CFType, kind: u32) -> Option<T> {
    let mut result = T::default();
    // SAFETY: the caller pairs CGPoint/CGSize with its AX kind; AXError
    // sentinel AXValues have a different kind so AXValueGetValue returns 0.
    (value.type_of() == unsafe { AXValueGetTypeID() }
        && unsafe { AXValueGetValue(value.as_CFTypeRef(), kind, (&mut result as *mut T).cast()) }
            != 0)
        .then_some(result)
}

fn decode_ax_attr_value(value: &CFType) -> Option<Value> {
    if let Some(text) = value.downcast::<CFString>() {
        let text: String = text.to_string().chars().take(250).collect();
        return Some(Value::String(text));
    }
    if let Some(flag) = value.downcast::<CFBoolean>() {
        return Some(Value::Bool(flag.into()));
    }
    let number = value.downcast::<CFNumber>()?;
    if let Some(int) = number.to_i64() {
        return Some(json!(int));
    }
    number.to_f64().map(|float| json!(float))
}

#[derive(Clone, Copy, serde::Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum Control {
    Press,
    Focus,
    Increment,
    Decrement,
    SetText,
    Click,
    DoubleClick,
}

#[derive(Hash)]
pub struct OutlineEntry {
    pub ref_id: String,
    pub role: String,
    pub label: String,
    pub value: Option<Value>,
    pub bounds: Option<[i64; 4]>,
    pub disabled: bool,
    pub focused: bool,
}

impl OutlineEntry {
    /// Compact one-line summary (~65-75% fewer tokens than full JSON objects):
    /// `e12* Button "Save" = "ok" [100,200,80,30] (disabled)`
    pub fn format_line(&self) -> String {
        let short_role = self.role.strip_prefix("AX").unwrap_or(&self.role);
        let star = if self.focused { "*" } else { "" };
        let mut line = format!("{}{star} {short_role}", self.ref_id);
        if !self.label.is_empty() {
            let escaped = self.label.replace('\n', " ");
            line.push_str(&format!(" \"{escaped}\""));
        }
        if let Some(value) = &self.value {
            match value {
                Value::String(s) => {
                    let clean = s.replace('\n', " ");
                    line.push_str(&format!(" = \"{clean}\""));
                }
                other => line.push_str(&format!(" = {other}")),
            }
        }
        if let Some([x, y, w, h]) = self.bounds {
            line.push_str(&format!(" [{x},{y},{w},{h}]"));
        }
        if self.disabled {
            line.push_str(" (disabled)");
        }
        line
    }
}

pub struct OutlineResult {
    pub entries: Vec<OutlineEntry>,
    pub truncated: bool,
}

impl OutlineResult {
    pub fn format(&self, window_id: u32, app: &str, title: &str, bounds: [i64; 4]) -> String {
        let mut out = format!(
            "windowId={window_id} app={app:?} title={title:?} bounds={bounds:?} count={}{}\n",
            self.entries.len(),
            if self.truncated { " (truncated)" } else { "" },
        );
        for entry in &self.entries {
            out.push_str(&entry.format_line());
            out.push('\n');
        }
        out
    }
}

fn element_center(bounds: CGRect, window_bounds: CGRect) -> Result<CGPoint> {
    if bounds.size.width <= 0.0 || bounds.size.height <= 0.0 {
        bail!("This element is hidden or has zero size.");
    }
    let center = CGPoint::new(
        bounds.origin.x + bounds.size.width / 2.0,
        bounds.origin.y + bounds.size.height / 2.0,
    );
    let outside = center.x < window_bounds.origin.x - 2.0
        || center.y < window_bounds.origin.y - 2.0
        || center.x > window_bounds.origin.x + window_bounds.size.width + 2.0
        || center.y > window_bounds.origin.y + window_bounds.size.height + 2.0;
    if outside {
        bail!("This element is scrolled outside the visible window.");
    }
    Ok(center)
}

/// Reads a node one attribute at a time, for when the combined query fails.
/// `None` is an element that its app still lists but has already removed, as
/// System Settings does.
fn read_node(mut read: impl FnMut(&str) -> Result<CFType, i32>) -> Option<Node> {
    let role = read("AXRole");
    if matches!(role, Err(INVALID_ELEMENT)) {
        return None;
    }
    let mut incomplete = matches!(role, Err(CANNOT_COMPLETE));
    let role = role
        .ok()
        .and_then(|value| value.downcast_into::<CFString>())
        .map(|role| role.to_string())
        .unwrap_or_default();
    let mut array = |name| {
        let value = read(name);
        incomplete |= matches!(value, Err(CANNOT_COMPLETE));
        value.ok()?.downcast_into::<CFArray>()
    };
    let visible = prefers_visible_children(&role)
        .then(|| array("AXVisibleChildren"))
        .flatten()
        .filter(|children| !children.is_empty());
    let children = match visible {
        Some(children) => Some((children, true)),
        None => array("AXChildren").map(|children| (children, false)),
    };
    Some(Node {
        role,
        children,
        incomplete,
    })
}

fn prefers_visible_children(role: &str) -> bool {
    matches!(role, "AXTable" | "AXOutline" | "AXList" | "AXScrollArea")
}

fn is_ignored_subtree(role: &str) -> bool {
    matches!(role, "AXScrollBar" | "AXValueIndicator" | "AXSplitter")
}

/// Part of its window's tree, but a window of its own on screen.
fn is_overlay_role(role: &str) -> bool {
    matches!(role, "AXSheet" | "AXPopover")
}

fn is_pure_chrome_container(role: &str) -> bool {
    matches!(
        role,
        "AXWindow" | "AXSplitGroup" | "AXScrollArea" | "AXLayoutArea" | "AXToolbar"
    )
}

fn is_container_role(role: &str) -> bool {
    is_pure_chrome_container(role)
        || matches!(
            role,
            "AXGroup"
                | "AXSection"
                | "AXTabGroup"
                | "AXList"
                | "AXOutline"
                | "AXTable"
                | "AXColumn"
                | "AXBrowser"
                | "AXSheet"
                | "AXDrawer"
                | "AXPopover"
                | "AXWebArea"
                | "AXGenericElement"
                | "AXPane"
                | "AXBox"
        )
}

fn is_interactive_role(role: &str) -> bool {
    matches!(
        role,
        "AXButton"
            | "AXTextField"
            | "AXTextArea"
            | "AXSearchField"
            | "AXCheckBox"
            | "AXRadioButton"
            | "AXPopUpButton"
            | "AXComboBox"
            | "AXSlider"
            | "AXMenuButton"
            | "AXMenuItem"
            | "AXMenuBarItem"
            | "AXTab"
            | "AXLink"
            | "AXDisclosureTriangle"
            | "AXIncrementor"
            | "AXColorWell"
            | "AXDateField"
            | "AXSwitch"
            | "AXSegmentedControl"
            | "AXRow"
            | "AXOutlineRow"
            | "AXCell"
    )
}

fn is_list_item_role(role: &str) -> bool {
    matches!(role, "AXRow" | "AXOutlineRow" | "AXCell")
}

/// When `interactiveOnly` is set, keep actionable controls plus static text
/// labels inside list/outline rows (macOS view-based tables and SwiftUI Lists
/// leave `AXRow`/`AXCell` unlabeled and store row text in child `AXStaticText`).
fn keep_in_interactive_only(role: &str, in_list_item: bool) -> bool {
    is_interactive_role(role) || (in_list_item && role == "AXStaticText")
}

fn matches_query(query: &str, desc: &Description, value: Option<&Value>) -> bool {
    let contains = |haystack: &str| haystack.to_lowercase().contains(query);
    contains(&desc.label)
        || contains(&desc.role)
        || contains(&desc.identifier)
        || value.is_some_and(|v| match v {
            Value::String(s) => contains(s),
            other => contains(&other.to_string()),
        })
}

fn element_ref(value: CFTypeRef) -> Option<Element> {
    if value.is_null() {
        return None;
    }
    // SAFETY: the caller borrowed this value from a live CFArray.
    Element::from_cf(unsafe { CFType::wrap_under_get_rule(value) })
}

fn ax_result(error: i32, operation: &str) -> Result<()> {
    if error != 0 {
        bail!("The target app could not perform {operation} (macOS Accessibility error {error}).");
    }
    Ok(())
}

struct Description {
    role: String,
    label: String,
    identifier: String,
}

impl Description {
    fn fingerprint(&self) -> String {
        let mut hash = DefaultHasher::new();
        (&self.role, &self.label, &self.identifier).hash(&mut hash);
        format!("{:016x}", hash.finish())
    }
}

struct Outline<'a> {
    call: Call<'a>,
    wait: Option<&'a WaitConditions>,
    bounds: CGRect,
    cache: &'a mut UiCache,
    turn: u64,
    window_id: u32,
    focused: Option<Element>,
    deadline: Instant,
    limit: usize,
    query: Option<String>,
    interactive_only: bool,
    visited: usize,
    entries: Vec<OutlineEntry>,
    truncated: bool,
}

/// Keep sibling lists in breadth-first order. Wrapping every child as an
/// AX element up front would also allocate paths for siblings we never visit.
struct Children {
    values: CFArray,
    path: Vec<PathStep>,
    visible: bool,
    inside: Inside,
}

/// What encloses an element.
#[derive(Clone, Default)]
struct Inside {
    list_item: bool,
    overlay: Option<Element>,
}

impl Outline<'_> {
    fn spent(&mut self) -> bool {
        let spent = self.entries.len() >= self.limit
            || self.visited >= MAX_VISITED
            || Instant::now() >= self.deadline;
        self.truncated |= spent;
        spent
    }

    fn walk(&mut self, root: &Element) -> Result<()> {
        let mut queue = VecDeque::new();
        self.visit(root.clone(), &[], &Inside::default(), &mut queue)?;
        while let Some(mut children) = queue.pop_front() {
            for (index, value) in children.values.iter().enumerate() {
                self.call.check()?;
                if self.spent() {
                    return Ok(());
                }
                let Some(child) = element_ref(*value) else {
                    self.truncated = true;
                    continue;
                };
                children.path.push(PathStep {
                    index: index as isize,
                    visible_children: children.visible,
                });
                self.visit(child, &children.path, &children.inside, &mut queue)?;
                children.path.pop();
                if self.wait.is_some() && !self.entries.is_empty() {
                    // Only waits can stop on the first match. Control by
                    // query must still establish uniqueness.
                    return Ok(());
                }
            }
        }
        Ok(())
    }

    fn visit(
        &mut self,
        element: Element,
        path: &[PathStep],
        inside: &Inside,
        queue: &mut VecDeque<Children>,
    ) -> Result<()> {
        self.call.check()?;
        self.visited += 1;
        let Some(node) = element.role_and_children(self.call)? else {
            // Already removed, so the outline misses nothing without it.
            return Ok(());
        };
        self.truncated |= node.incomplete;
        let Node { role, children, .. } = node;
        if is_ignored_subtree(&role) {
            return Ok(());
        }

        let mut has_children = false;
        if let Some((values, visible)) = children
            && !values.is_empty()
        {
            has_children = true;
            if path.len() >= MAX_DEPTH || self.visited + queue.len() >= MAX_VISITED {
                self.truncated = true;
            } else {
                queue.push_back(Children {
                    values,
                    path: path.to_vec(),
                    visible,
                    inside: Inside {
                        list_item: inside.list_item || is_list_item_role(&role),
                        overlay: if is_overlay_role(&role) {
                            Some(element.clone())
                        } else {
                            inside.overlay.clone()
                        },
                    },
                });
            }
        }

        if is_pure_chrome_container(&role)
            || (is_container_role(&role) && has_children)
            || (self.interactive_only && !keep_in_interactive_only(&role, inside.list_item))
        {
            return Ok(());
        }

        self.call.check()?;
        let attrs = element.node_attrs(&role, self.call)?;
        self.record(element, path, role, attrs, inside.overlay.as_ref());
        Ok(())
    }

    fn record(
        &mut self,
        element: Element,
        path: &[PathStep],
        role: String,
        mut attrs: NodeAttrs,
        overlay: Option<&Element>,
    ) {
        let label = if attrs.title.is_empty() {
            std::mem::take(&mut attrs.description)
        } else {
            std::mem::take(&mut attrs.title)
        };
        let desc = Description {
            role,
            label,
            identifier: std::mem::take(&mut attrs.identifier),
        };

        // Drop valueless spacers and unlabeled structural rows/cells.
        if (!is_interactive_role(&desc.role) || is_list_item_role(&desc.role))
            && desc.label.is_empty()
            && attrs.value.as_ref().is_none_or(|v| v.as_str() == Some(""))
        {
            return;
        }
        if self
            .query
            .as_deref()
            .is_some_and(|query| !matches_query(query, &desc, attrs.value.as_ref()))
        {
            return;
        }

        let focused = self.focused.as_ref().map(|f| f.same_element(&element));
        if let Some(wait) = self.wait {
            // A popover can reach outside of its window.
            let shown_in = overlay
                .filter(|_| wait.visible.is_some())
                .and_then(Element::bounds)
                .unwrap_or(self.bounds);
            if !wait.matches(&attrs, focused, shown_in) {
                return;
            }
        }
        // A wait for something to go away does not report what it finds.
        if let Some(overlay) = overlay
            && self.wait.is_none_or(|wait| !wait.disappeared)
        {
            self.cache.note_shown(self.turn, overlay);
        }
        let ref_id = self.cache.alloc_ref(
            self.turn,
            self.window_id,
            element,
            path,
            desc.fingerprint(),
            self.entries.len(),
        );
        let bounds = attrs.bounds.and_then(|b| {
            (b.size.width > 0.0 && b.size.height > 0.0).then_some([
                b.origin.x.round() as i64,
                b.origin.y.round() as i64,
                b.size.width.round() as i64,
                b.size.height.round() as i64,
            ])
        });
        self.entries.push(OutlineEntry {
            ref_id,
            role: desc.role,
            label: desc.label.chars().take(200).collect(),
            value: attrs.value,
            bounds,
            disabled: attrs.enabled == Some(false),
            focused: focused == Some(true),
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn waiting_checks_each_matching_controls_state_before_stopping() {
        let bounds = CGRect::new(&CGPoint::new(0.0, 0.0), &CGSize::new(500.0, 400.0));
        let mut button = NodeAttrs {
            title: "Save".into(),
            description: String::new(),
            identifier: String::new(),
            value: Some(json!("draft")),
            enabled: Some(false),
            bounds: Some(bounds),
        };
        let ready = WaitConditions::default();
        assert!(!ready.matches(&button, None, bounds));
        let disabled = WaitConditions {
            enabled: Some(false),
            ..Default::default()
        };
        assert!(disabled.matches(&button, None, bounds));
        let gone = WaitConditions {
            disappeared: true,
            ..Default::default()
        };
        assert!(gone.matches(&button, None, bounds));
        button.enabled = Some(true);
        assert!(ready.matches(&button, None, bounds));
        let filter = WaitConditions {
            enabled: Some(true),
            focused: Some(true),
            visible: Some(true),
            value_equals: Some(json!("draft")),
            disappeared: false,
        };
        assert!(filter.matches(&button, Some(true), bounds));
        assert!(!filter.matches(&button, None, bounds));
        assert!(!filter.matches(&button, Some(false), bounds));
        button.value = Some(json!("draft 2"));
        assert!(!filter.matches(&button, Some(true), bounds));
        button.value = Some(json!("draft"));
        button.bounds.as_mut().unwrap().origin.y = 400.0;
        assert!(!filter.matches(&button, Some(true), bounds));
        button.bounds = None;
        assert!(!filter.matches(&button, Some(true), bounds));
    }

    #[test]
    fn expected_values_match_the_way_native_controls_report_them() {
        for (expected, actual) in [
            (json!(true), json!(1)),
            (json!(false), json!(0)),
            (json!(1), json!(true)),
            (json!(1.0), json!(1)),
            (json!(0.3), json!(0.30000001192092896)),
            (json!("on"), json!("on")),
        ] {
            assert!(same_value(&expected, &actual), "{expected} {actual}");
        }
        for (expected, actual) in [
            (json!(true), json!(0)),
            // A checkbox that is only partly on.
            (json!(true), json!(2)),
            (json!(0.3), json!(0.31)),
            (json!("1"), json!(1)),
            (json!(1), json!("1")),
            (json!("On"), json!("on")),
        ] {
            assert!(!same_value(&expected, &actual), "{expected} {actual}");
        }
    }

    fn test_outline(cache: &mut UiCache, labels: &[&str]) -> OutlineResult {
        let entries = labels
            .iter()
            .enumerate()
            .map(|(i, label)| {
                let element = Element(CFNumber::from(i as i32).as_CFType());
                let path = [PathStep {
                    index: i as isize,
                    visible_children: false,
                }];
                let ref_id = cache.alloc_ref(1, 10, element, &path, label.to_string(), i);
                OutlineEntry {
                    ref_id,
                    role: "AXButton".into(),
                    label: label.to_string(),
                    value: None,
                    bounds: None,
                    focused: false,
                    disabled: false,
                }
            })
            .collect();
        OutlineResult {
            entries,
            truncated: false,
        }
    }

    #[test]
    fn incremental_outlines_keep_refs_and_report_updates_and_removals() {
        let window = Window {
            id: 10,
            pid: 42,
            app: "Notes".into(),
            title: "Draft".into(),
            bounds: CGRect::default(),
            on_screen: true,
            alpha: 1.0,
            modal: false,
        };
        let mut cache = UiCache::default();
        let opts = OutlineOptions::default();
        let original = test_outline(&mut cache, &["Save", "Cancel", "Undo"]);
        let full = cache.snapshot(&window, opts.clone(), None, original);
        assert!(
            full.contains("snapshotId=1")
                && full.contains("e1 Button")
                && full.contains("e3 Button")
        );
        let mut modified = test_outline(&mut cache, &["Save", "Cancel"]);
        modified.entries[1].focused = true;
        let delta = cache.snapshot(&window, opts.clone(), Some(1), modified);
        assert!(delta.contains("since=1 removed=[e3]") && delta.contains("e2* Button"));
        assert!(!delta.contains("Save"));
        assert!(cache.get_ref(1, "e1").is_some());
        let replaced = test_outline(&mut cache, &["Save", "Delete"]);
        let delta = cache.snapshot(&window, opts.clone(), Some(2), replaced);
        assert!(delta.contains("removed=[e2]") && delta.contains("e4 Button"));
        let same = test_outline(&mut cache, &["Save", "Delete"]);
        let delta = cache.snapshot(&window, opts.clone(), Some(3), same);
        assert!(delta.contains("count=0") && !delta.contains("Button"));
        assert_eq!(cache.ref_order.len(), cache.refs.len());
        let same = test_outline(&mut cache, &["Save", "Delete"]);
        let stale = cache.snapshot(&window, opts.clone(), Some(1), same);
        assert!(!stale.contains("since=") && stale.contains("Save"));
        let mut partial = test_outline(&mut cache, &["Save"]);
        partial.truncated = true;
        let full = cache.snapshot(&window, opts.clone(), Some(5), partial);
        assert!(full.contains("truncated") && !full.contains("since="));
        let same = test_outline(&mut cache, &["Save"]);
        let full = cache.snapshot(&window, opts, Some(6), same);
        assert!(!full.contains("since=") && full.contains("Save"));
        cache.reset_if_new_turn(2);
        assert!(cache.last.is_none());
    }

    #[test]
    fn a_removed_element_leaves_the_outline_complete_but_a_missing_answer_does_not() {
        const NO_VALUE: i32 = -25212;
        let role = |name: &str| Ok(CFString::new(name).as_CFType());
        assert!(read_node(|_| Err(INVALID_ELEMENT)).is_none());
        assert!(read_node(|_| Err(CANNOT_COMPLETE)).unwrap().incomplete);
        let button = read_node(|name| match name {
            "AXRole" => role("AXButton"),
            _ => Err(NO_VALUE),
        })
        .unwrap();
        assert_eq!(button.role, "AXButton");
        assert!(button.children.is_none() && !button.incomplete);
        // The role came through, but nobody knows what the list holds.
        let list = read_node(|name| match name {
            "AXRole" => role("AXList"),
            "AXVisibleChildren" => Err(NO_VALUE),
            _ => Err(CANNOT_COMPLETE),
        })
        .unwrap();
        assert!(list.incomplete);
    }

    #[test]
    fn outlines_remember_the_sheets_and_popovers_they_listed_a_control_of() {
        let grant = crate::computer_use::Grant::default();
        let call = Call {
            grant: &grant,
            deadline: Instant::now() + Duration::from_secs(5),
        };
        let element = |id: i32| Element(CFNumber::from(id).as_CFType());
        let button = |title: &str| NodeAttrs {
            title: title.into(),
            description: String::new(),
            identifier: String::new(),
            value: None,
            enabled: Some(true),
            bounds: None,
        };
        let gone = WaitConditions {
            disappeared: true,
            ..Default::default()
        };
        let mut cache = UiCache::default();
        let (sheet, popover, closing) = (element(1), element(2), element(3));
        for (title, overlay, wait) in [
            ("Save", &sheet, None),
            // The query leaves this one out, so the agent never hears of it.
            ("Cancel", &popover, None),
            // Nor of what is still there while waiting for it to go away.
            ("Save", &closing, Some(&gone)),
        ] {
            let mut outline = Outline {
                call,
                wait,
                bounds: CGRect::default(),
                cache: &mut cache,
                turn: 1,
                window_id: 10,
                focused: None,
                deadline: call.deadline,
                limit: 10,
                query: Some("save".into()),
                interactive_only: false,
                visited: 0,
                entries: Vec::new(),
                truncated: false,
            };
            outline.record(
                element(4),
                &[],
                "AXButton".into(),
                button(title),
                Some(overlay),
            );
            assert_eq!(outline.entries.len(), usize::from(title == "Save"));
        }
        assert!(cache.was_shown(1, &sheet));
        assert!(!cache.was_shown(1, &popover));
        assert!(!cache.was_shown(1, &closing));
        assert!(!cache.was_shown(2, &sheet));
        cache.reset_if_new_turn(2);
        assert!(cache.shown.is_empty());
    }

    #[test]
    fn element_center_rejects_hidden_or_offscreen_controls() {
        let win = CGRect::new(&CGPoint::new(100.0, 50.0), &CGSize::new(800.0, 600.0));
        let inside = CGRect::new(&CGPoint::new(200.0, 150.0), &CGSize::new(100.0, 40.0));
        let center = element_center(inside, win).unwrap();
        assert_eq!((center.x, center.y), (250.0, 170.0));

        let zero = CGRect::new(&CGPoint::new(200.0, 150.0), &CGSize::new(0.0, 40.0));
        assert!(element_center(zero, win).is_err());

        let scrolled_out = CGRect::new(&CGPoint::new(200.0, 800.0), &CGSize::new(100.0, 40.0));
        assert!(element_center(scrolled_out, win).is_err());
    }

    #[test]
    fn query_matching_checks_label_role_identifier_and_value_case_insensitively() {
        let desc = Description {
            role: "AXButton".into(),
            label: "Save Changes".into(),
            identifier: "btn-save".into(),
        };
        assert!(matches_query("save", &desc, None));
        assert!(matches_query("btn-save", &desc, None));
        assert!(matches_query("axbutton", &desc, None));
        assert!(matches_query("42", &desc, Some(&json!(42))));
        assert!(!matches_query("cancel", &desc, Some(&json!("ok"))));
        assert!(is_interactive_role("AXButton"));
        assert!(is_container_role("AXScrollArea"));
        assert!(is_ignored_subtree("AXScrollBar"));
        assert!(keep_in_interactive_only("AXStaticText", true));
        assert!(!keep_in_interactive_only("AXStaticText", false));
        assert!(keep_in_interactive_only("AXButton", false));
        assert!(prefers_visible_children("AXTable"));
        assert!(!prefers_visible_children("AXGroup"));
    }

    #[test]
    fn compact_outline_formats_refs_focus_values_and_disabled() {
        let entry = OutlineEntry {
            ref_id: "e7".into(),
            role: "AXTextField".into(),
            label: "Search".into(),
            value: Some(json!("hello")),
            bounds: Some([10, 20, 200, 30]),
            disabled: true,
            focused: true,
        };
        assert_eq!(
            entry.format_line(),
            "e7* TextField \"Search\" = \"hello\" [10,20,200,30] (disabled)"
        );
    }

    #[test]
    fn select_query_match_refuses_truncated_outlines_even_with_single_exact_match() {
        let save = OutlineEntry {
            ref_id: "e1".into(),
            role: "AXButton".into(),
            label: "Save".into(),
            value: None,
            bounds: None,
            disabled: false,
            focused: false,
        };
        let truncated = OutlineResult {
            entries: vec![save],
            truncated: true,
        };
        let err = select_query_match("Save", 42, &truncated)
            .err()
            .expect("truncated outline must not auto-execute");
        assert!(err.to_string().contains("truncated"));
        assert!(err.to_string().contains("e1 Button \"Save\""));

        let complete = OutlineResult {
            entries: vec![
                OutlineEntry {
                    ref_id: "e1".into(),
                    role: "AXButton".into(),
                    label: "Save".into(),
                    value: None,
                    bounds: None,
                    disabled: false,
                    focused: false,
                },
                OutlineEntry {
                    ref_id: "e2".into(),
                    role: "AXButton".into(),
                    label: "Save As".into(),
                    value: None,
                    bounds: None,
                    disabled: false,
                    focused: false,
                },
            ],
            truncated: false,
        };
        assert_eq!(
            select_query_match("save", 42, &complete).unwrap().ref_id,
            "e1"
        );
        assert!(select_query_match("sav", 42, &complete).is_err());
    }

    #[test]
    fn ui_cache_evicts_oldest_refs_fifo_without_dropping_current_outline() {
        let mut cache = UiCache::default();
        let dummy = || Element(CFBoolean::true_value().as_CFType());
        // Simulate 3 full outlines of 250 items each in the same turn (750 refs > 600 cap).
        for idx in 0..750 {
            let ref_id = cache.alloc_ref(
                1,
                10,
                dummy(),
                &[PathStep {
                    index: idx,
                    visible_children: true,
                }],
                format!("fp-{idx}"),
                idx as usize,
            );
            assert_eq!(ref_id, format!("e{}", idx + 1));
        }
        assert_eq!(cache.refs.len(), MAX_CACHED_REFS);
        // Oldest 150 refs evicted; every ref from the 3rd outline (e501..=e750) remains live.
        assert!(cache.get_ref(1, "e1").is_none());
        assert!(cache.get_ref(1, "e150").is_none());
        assert!(cache.get_ref(1, "e151").is_some());
        for idx in 501..=750 {
            let cached = cache
                .get_ref(1, &format!("e{idx}"))
                .unwrap_or_else(|| panic!("ref e{idx} from latest outline must stay cached"));
            assert!(cached.path[0].visible_children);
        }
    }
}
