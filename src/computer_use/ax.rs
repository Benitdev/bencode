//! Apple's Accessibility API for window management and native controls.

use std::collections::{HashMap, VecDeque};
use std::ffi::c_void;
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

use super::{Grant, input};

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
/// Keep at most this many cached short refs per turn.
const MAX_CACHED_REFS: usize = 600;

#[derive(Clone, Debug, Default)]
pub struct OutlineOptions {
    pub query: Option<String>,
    pub interactive_only: bool,
    pub limit: Option<usize>,
}

/// Identifies the target window and turn for an Accessibility outline or control.
#[derive(Clone, Copy, Debug)]
pub struct WindowTarget {
    pub turn: u64,
    pub id: u32,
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
            self.next_ref = 0;
            self.owner = Some(turn);
        }
    }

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

    pub fn drop_window(&mut self, window_id: u32) {
        self.windows.remove(&window_id);
    }

    fn alloc_ref(
        &mut self,
        turn: u64,
        window_id: u32,
        element: Element,
        path: &[PathStep],
        fingerprint: String,
    ) -> String {
        self.reset_if_new_turn(turn);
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
    pub fn enable_enhanced_accessibility(&self) {
        let _ = self.set_bool("AXEnhancedUserInterface", true);
        let _ = self.set_bool("AXManualAccessibility", true);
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
        (error == 0 && !value.is_null()).then(|| unsafe { CFType::wrap_under_create_rule(value) })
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

    /// Reads `AXRole` + children (`AXVisibleChildren` preferred for scrollable
    /// lists/tables, falling back to `AXChildren`) in a single IPC call.
    /// Returns `(role, Some((children, came_from_visible_children)))`.
    fn role_and_children(&self) -> (String, Option<(CFArray, bool)>) {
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
            return (role, children);
        }
        let role = self.text("AXRole").unwrap_or_default();
        let children = if prefers_visible_children(&role) {
            self.array("AXVisibleChildren")
                .filter(|c| !c.is_empty())
                .map(|c| (c, true))
                .or_else(|| self.array("AXChildren").map(|c| (c, false)))
        } else {
            self.array("AXChildren").map(|c| (c, false))
        };
        (role, children)
    }

    /// Reads all display/matching metadata for a candidate leaf node in one IPC.
    fn node_attrs(&self, role: &str) -> NodeAttrs {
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
            return NodeAttrs {
                title,
                description,
                identifier,
                value,
                enabled,
                bounds,
            };
        }

        // Fallback if the target app rejects multi-attribute queries.
        let title = self.text("AXTitle").unwrap_or_default();
        let description = if title.is_empty() {
            self.text("AXDescription").unwrap_or_default()
        } else {
            String::new()
        };
        let identifier = self.text("AXIdentifier").unwrap_or_default();
        let subrole = self.text("AXSubrole");
        let is_secure = matches!(role, "AXTextField" | "AXTextArea")
            && subrole.as_deref() == Some("AXSecureTextField");
        let value = if want_value && !is_secure {
            self.attribute("AXValue")
                .as_ref()
                .and_then(decode_ax_attr_value)
        } else {
            None
        };
        NodeAttrs {
            title,
            description,
            identifier,
            value,
            enabled: self.boolean("AXEnabled"),
            bounds: self.bounds(),
        }
    }

    pub fn outline(
        &self,
        app: &Element,
        target: WindowTarget,
        options: &OutlineOptions,
        cache: &mut UiCache,
        grant: &Grant,
    ) -> Result<OutlineResult> {
        self.outline_with_deadline(app, target, options, None, cache, grant)
    }

    pub fn outline_with_deadline(
        &self,
        app: &Element,
        target: WindowTarget,
        options: &OutlineOptions,
        deadline_cap: Option<Instant>,
        cache: &mut UiCache,
        grant: &Grant,
    ) -> Result<OutlineResult> {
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
        let capped_deadline = || {
            let default_deadline = Instant::now() + MAX_WALK;
            deadline_cap.map_or(default_deadline, |cap| default_deadline.min(cap))
        };

        let mut outline = Outline {
            grant,
            cache,
            turn: target.turn,
            window_id: target.id,
            focused,
            deadline: capped_deadline(),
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
        if outline.entries.is_empty()
            && outline.visited <= 3
            && deadline_cap.is_none_or(|cap| Instant::now() < cap)
        {
            app.enable_enhanced_accessibility();
            outline.visited = 0;
            outline.truncated = false;
            outline.deadline = capped_deadline();
            outline.walk(self)?;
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
        grant: &Grant,
    ) -> Result<()> {
        let current = self.resolve_ref(reference, target.turn, target.id, cache, grant)?;
        perform_control(&current, op.verb, op.text, target.id, target.bounds, grant)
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
        grant: &Grant,
    ) -> Result<String> {
        let opts = OutlineOptions {
            query: Some(query.to_string()),
            interactive_only: true,
            limit: Some(12),
        };
        let result = self.outline(app, target, &opts, cache, grant)?;
        let chosen = select_query_match(query, target.id, &result)?;
        let resolved = self.resolve_ref(&chosen.ref_id, target.turn, target.id, cache, grant)?;
        perform_control(&resolved, op.verb, op.text, target.id, target.bounds, grant)?;
        Ok(chosen.format_line())
    }

    fn resolve_ref(
        &self,
        reference: &str,
        turn: u64,
        window_id: u32,
        cache: &UiCache,
        grant: &Grant,
    ) -> Result<Element> {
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
            if let Ok(resolved) = self.walk_path(&cached.path, grant)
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
        let current = self.walk_path(&steps, grant)?;
        if fingerprint != current.description().fingerprint() {
            bail!("The element changed. Request a fresh outline.");
        }
        Ok(current)
    }

    fn walk_path(&self, path: &[PathStep], grant: &Grant) -> Result<Element> {
        if path.len() > MAX_DEPTH {
            bail!("Invalid element reference. Request a fresh outline.");
        }
        let mut current = Self(self.0.clone());
        for &step in path {
            grant.check()?;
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
    verb: Control,
    text: Option<&str>,
    window_id: u32,
    window_bounds: CGRect,
    grant: &Grant,
) -> Result<()> {
    grant.check()?;
    match verb {
        Control::Press => current.action("AXPress"),
        Control::Focus => current.set_bool("AXFocused", true),
        Control::Increment => current.action("AXIncrement"),
        Control::Decrement => current.action("AXDecrement"),
        Control::SetText => {
            if current.text("AXSubrole").as_deref() == Some("AXSecureTextField") {
                bail!("This is a secure text field. Use normal keyboard input.");
            }
            current.set(
                "AXValue",
                &CFString::new(text.context("setText requires text.")?),
            )
        }
        Control::Click | Control::DoubleClick => {
            let bounds = current
                .bounds()
                .context("This element has no on-screen bounds to click.")?;
            let center = element_center(bounds, window_bounds)?;
            super::windows::ensure_point_visible(window_id, center)?;
            let count = if matches!(verb, Control::DoubleClick) {
                2
            } else {
                1
            };
            grant.input(|held| input::click_point(center, count, held, grant))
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
        return (!text.is_empty()).then(|| Value::String(text));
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

fn prefers_visible_children(role: &str) -> bool {
    matches!(role, "AXTable" | "AXOutline" | "AXList" | "AXScrollArea")
}

fn is_ignored_subtree(role: &str) -> bool {
    matches!(role, "AXScrollBar" | "AXValueIndicator" | "AXSplitter")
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
        use std::hash::{DefaultHasher, Hash, Hasher};
        let mut hash = DefaultHasher::new();
        (&self.role, &self.label, &self.identifier).hash(&mut hash);
        format!("{:016x}", hash.finish())
    }
}

struct Outline<'a> {
    grant: &'a Grant,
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

impl Outline<'_> {
    fn spent(&mut self) -> bool {
        let spent = self.entries.len() >= self.limit
            || self.visited >= MAX_VISITED
            || Instant::now() >= self.deadline;
        self.truncated |= spent;
        spent
    }

    /// Breadth-first walk that skips layout containers when they have children,
    /// so toolbars, sidebars and main content are all reached within budget.
    fn walk(&mut self, root: &Element) -> Result<()> {
        let mut queue = VecDeque::new();
        queue.push_back((Element(root.0.clone()), Vec::<PathStep>::new(), false));

        while let Some((element, path, in_list_item)) = queue.pop_front() {
            self.grant.check()?;
            if self.spent() {
                break;
            }
            self.visited += 1;

            let (role, children) = element.role_and_children();
            if is_ignored_subtree(&role) {
                continue;
            }

            let has_children = children.as_ref().is_some_and(|(c, _)| !c.is_empty());
            let child_in_list_item = in_list_item || is_list_item_role(&role);

            // Enqueue children before deciding whether to emit this node so
            // skipping a container never hides its descendants.
            if let Some((children, visible_children)) = children {
                if path.len() >= MAX_DEPTH {
                    self.truncated |= !children.is_empty();
                } else {
                    for (index, value) in children.iter().enumerate() {
                        if let Some(child) = element_ref(*value) {
                            let mut child_path = Vec::with_capacity(path.len() + 1);
                            child_path.extend_from_slice(&path);
                            child_path.push(PathStep {
                                index: index as isize,
                                visible_children,
                            });
                            queue.push_back((child, child_path, child_in_list_item));
                        }
                    }
                }
            }

            // Pure layout wrappers with children consume neither IPC nor node budget.
            if is_pure_chrome_container(&role) || (is_container_role(&role) && has_children) {
                continue;
            }

            let interactive = is_interactive_role(&role);
            if self.interactive_only && !keep_in_interactive_only(&role, in_list_item) {
                continue;
            }

            let attrs = element.node_attrs(&role);
            let label_full = if !attrs.title.is_empty() {
                attrs.title
            } else {
                attrs.description
            };
            let desc = Description {
                role,
                label: label_full,
                identifier: attrs.identifier,
            };

            // Drop unlabeled, valueless non-interactive leaves (spacers, decorative images).
            if !interactive && desc.label.is_empty() && attrs.value.is_none() {
                continue;
            }
            // Drop unlabeled structural rows/cells unless they hold a value.
            if is_list_item_role(&desc.role) && desc.label.is_empty() && attrs.value.is_none() {
                continue;
            }

            if let Some(query) = self.query.as_deref()
                && !matches_query(query, &desc, attrs.value.as_ref())
            {
                continue;
            }

            let focused = self
                .focused
                .as_ref()
                .is_some_and(|f| f.same_element(&element));
            let fingerprint = desc.fingerprint();
            let ref_id =
                self.cache
                    .alloc_ref(self.turn, self.window_id, element, &path, fingerprint);
            let label: String = desc.label.chars().take(200).collect();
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
                label,
                value: attrs.value,
                bounds,
                disabled: attrs.enabled == Some(false),
                focused,
            });
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
