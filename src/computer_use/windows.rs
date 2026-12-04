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

use super::{Grant, ax};

pub struct Window {
    pub id: u32,
    pub pid: i32,
    pub bounds: CGRect,
    pub app: String,
    pub title: String,
    pub on_screen: bool,
    pub alpha: f64,
}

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

/// Whether `pid` currently owns at least one normal window (on-screen or minimized).
pub fn has_any_window(pid: i32) -> bool {
    read(true)
        .ok()
        .is_some_and(|list| list.into_iter().any(|w| w.pid == pid))
}

/// Frontmost on-screen window owned by `pid`, if any.
pub fn frontmost_for_pid(pid: i32) -> Option<Window> {
    read(false).ok()?.into_iter().find(|w| w.pid == pid)
}

/// First on-screen window whose app name or title contains `needle` (case-insensitive).
pub fn find_matching_app(needle: &str) -> Option<Window> {
    let needle = needle.trim().to_lowercase();
    if needle.is_empty() {
        return None;
    }
    let self_pid = std::process::id() as i32;
    read(false).ok()?.into_iter().find(|w| {
        w.pid != self_pid
            && (w.app.to_lowercase().contains(&needle) || w.title.to_lowercase().contains(&needle))
    })
}

/// Frontmost on-screen window. When `skip_self` is true, skips BenCode's own
/// windows so read-only inspection reaches the active target app right away.
pub fn frontmost(skip_self: bool) -> Result<Window> {
    let self_pid = std::process::id() as i32;
    let windows = read(false)?;
    if skip_self {
        windows.into_iter().find(|w| w.pid != self_pid).context(
            "No external on-screen window was found. Open an app or call computer_windows.",
        )
    } else {
        let front = windows
            .into_iter()
            .next()
            .context("No on-screen window was found. Open an app or call computer_windows.")?;
        if front.pid == self_pid {
            bail!(
                "BenCode is currently in front. Focus the target window with computer_window (action='focus') first, or pass its windowId for non-pointer Accessibility actions."
            );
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

fn read(include_hidden: bool) -> Result<Vec<Window>> {
    let visibility = if include_hidden {
        quartz::kCGWindowListOptionAll
    } else {
        quartz::kCGWindowListOptionOnScreenOnly
    };
    let windows = quartz::copy_window_info(
        visibility | quartz::kCGWindowListExcludeDesktopElements,
        quartz::kCGNullWindowID,
    )
    .context("Could not query the macOS Window Server.")?;
    Ok(windows
        .iter()
        .filter_map(|value| decode_window(*value))
        .collect())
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
    if integer("kCGWindowLayer")? != 0 {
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
    })
}

impl Window {
    pub(super) fn summary_json(&self) -> Value {
        json!({
            "windowId": self.id,
            "pid": self.pid,
            "app": self.app,
            "title": self.title,
            "bounds": [
                self.bounds.origin.x.round() as i64,
                self.bounds.origin.y.round() as i64,
                self.bounds.size.width.round() as i64,
                self.bounds.size.height.round() as i64,
            ],
        })
    }

    fn matches_ax_window(&self, window: &ax::Element) -> (bool, bool) {
        let (bounds, title) = window.window_geometry_and_title();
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
        grant: &Grant,
    ) -> Result<(ax::Element, ax::Element)> {
        self.accessibility_with_deadline(turn, cache, grant, None)
    }

    pub(super) fn accessibility_with_deadline(
        &self,
        turn: u64,
        cache: &mut ax::UiCache,
        grant: &Grant,
        deadline_cap: Option<Instant>,
    ) -> Result<(ax::Element, ax::Element)> {
        if deadline_cap.is_some_and(|cap| Instant::now() >= cap) {
            bail!("Timed out matching the native window.");
        }
        let app = ax::Element::application(self.pid)?;

        // Only short-circuit via cache or AXFocusedWindow/AXMainWindow when
        // Window Server confirms no sibling window of the same app can collide
        // on bounds or title; otherwise fall through to full unique matching.
        if self.uniquely_identifiable_in_app() {
            // Fast path 1: reuse the cached AX window for this turn if it still matches.
            if let Some(cached) = cache.cached_window(turn, self.id) {
                let (pos_ok, title_ok) = self.matches_ax_window(&cached);
                if pos_ok && (self.title.is_empty() || title_ok) {
                    return Ok((app, cached));
                }
                cache.drop_window(self.id);
            }

            // Fast path 2: check AXFocusedWindow / AXMainWindow before enumerating all AXWindows.
            for attr in ["AXFocusedWindow", "AXMainWindow"] {
                if deadline_cap.is_some_and(|cap| Instant::now() >= cap) {
                    bail!("Timed out matching the native window.");
                }
                if let Some(win) = app.child(attr) {
                    let (pos_ok, title_ok) = self.matches_ax_window(&win);
                    if pos_ok && (self.title.is_empty() || title_ok) {
                        cache.store_window(turn, self.id, win.clone());
                        return Ok((app, win));
                    }
                }
            }
        } else {
            cache.drop_window(self.id);
        }

        let mut candidates = Vec::new();
        let default_deadline = Instant::now() + Duration::from_secs(3);
        let deadline = deadline_cap.map_or(default_deadline, |cap| default_deadline.min(cap));
        for window in app.windows().into_iter().take(100) {
            grant.check()?;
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
        let index = resolve_window(&matches, || sole_window_for_pid(self.pid, self.id))
            .context("Could not uniquely match this window to an Accessibility window. Refresh computer_windows or use display coordinates.")?;
        let resolved = candidates.swap_remove(index).2;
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

    pub fn perform(self, turn: u64, cache: &mut ax::UiCache, grant: &Grant) -> Result<ToolReply> {
        let target = find(self.window_id)?;
        let (app, window) = target.accessibility(turn, cache, grant)?;
        grant.check()?;
        match self.action {
            WindowCommand::Focus => {
                if window.boolean("AXMinimized") == Some(true) {
                    window.set_bool("AXMinimized", false)?;
                }
                grant.check()?;
                if app.boolean("AXHidden") == Some(true) {
                    app.set_bool("AXHidden", false)?;
                }
                grant.check()?;
                app.set_bool("AXFrontmost", true)?;
                grant.check()?;
                window.action("AXRaise")?;
                grant.check()?;
                // Some apps need AXMain as well, and other apps manage it themselves.
                if let Err(err) = window.set_bool("AXMain", true) {
                    log::debug!("Could not explicitly make the raised window main: {err:#}");
                }
            }
            WindowCommand::Minimize => window.set_bool("AXMinimized", true)?,
            WindowCommand::Restore => window.set_bool("AXMinimized", false)?,
            WindowCommand::Move { x, y } => window.set_position(x, y)?,
            WindowCommand::Resize { width, height } => window.set_size(width, height)?,
            WindowCommand::Fullscreen { enabled } => window.set_bool("AXFullScreen", enabled)?,
            WindowCommand::Close => {
                window
                    .child("AXCloseButton")
                    .context("The window has no accessible close button.")?
                    .action("AXPress")?;
                cache.drop_window(self.window_id);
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
    },
    Control {
        element: Option<String>,
        query: Option<String>,
        verb: ax::Control,
        text: Option<String>,
    },
}

impl UiAction {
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

    pub fn perform(self, turn: u64, cache: &mut ax::UiCache, grant: &Grant) -> Result<ToolReply> {
        let is_outline = matches!(self.action, UiCommand::Outline { .. });
        let target = match self.window_id {
            Some(id) => find(id)?,
            None => frontmost(is_outline)?,
        };
        let (app, window) = target.accessibility(turn, cache, grant)?;
        match self.action {
            UiCommand::Outline {
                query,
                interactive_only,
                limit,
            } => {
                let options = ax::OutlineOptions {
                    query,
                    interactive_only,
                    limit,
                };
                let result = window.outline(&app, turn, target.id, &options, cache, grant)?;
                let bounds = [
                    target.bounds.origin.x.round() as i64,
                    target.bounds.origin.y.round() as i64,
                    target.bounds.size.width.round() as i64,
                    target.bounds.size.height.round() as i64,
                ];
                Ok(ToolReply::text(result.format(
                    target.id,
                    &target.app,
                    &target.title,
                    bounds,
                )))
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
                if let Some(el) = element.as_deref().map(str::trim).filter(|e| !e.is_empty()) {
                    window.control(
                        el,
                        verb,
                        text.as_deref(),
                        turn,
                        target.id,
                        target.bounds,
                        cache,
                        grant,
                    )?;
                    Ok(ToolReply::text("Accessibility action completed."))
                } else {
                    let q = query.as_deref().unwrap_or_default().trim();
                    let matched = window.control_by_query(
                        &app,
                        q,
                        verb,
                        text.as_deref(),
                        turn,
                        target.id,
                        target.bounds,
                        cache,
                        grant,
                    )?;
                    Ok(ToolReply::text(format!(
                        "Accessibility action completed on {matched}."
                    )))
                }
            }
        }
    }
}

/// Polls until a UI element (`query`) or matching app/window appears (used by
/// `computer_batch` `wait_ui` to avoid blind fixed sleeps).
pub struct WaitUi {
    pub window_id: Option<u32>,
    pub app: Option<String>,
    pub query: Option<String>,
    pub interactive_only: bool,
    pub timeout: Duration,
}

impl WaitUi {
    pub fn parse(args: Value) -> Result<Self> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Raw {
            window_id: Option<u32>,
            app: Option<String>,
            query: Option<String>,
            #[serde(default)]
            interactive_only: bool,
            timeout_ms: Option<u64>,
        }
        let raw: Raw = serde_json::from_value(args)?;
        let app = raw
            .app
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        let query = raw
            .query
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        if app.is_none() && query.is_none() {
            bail!("wait_ui requires query or app.");
        }
        if query.as_ref().is_some_and(|q| q.chars().count() > 200) {
            bail!("wait_ui query must be at most 200 characters.");
        }
        let timeout_ms = raw.timeout_ms.unwrap_or(5_000).clamp(100, 15_000);
        Ok(Self {
            window_id: raw.window_id,
            app,
            query,
            interactive_only: raw.interactive_only,
            timeout: Duration::from_millis(timeout_ms),
        })
    }

    pub fn timeout_ms(&self) -> u64 {
        self.timeout.as_millis() as u64
    }

    pub fn perform(
        self,
        turn: u64,
        cache: &mut ax::UiCache,
        grant: &Grant,
        batch_deadline: Option<Instant>,
    ) -> Result<ToolReply> {
        let own_deadline = Instant::now() + self.timeout;
        let deadline = batch_deadline.map_or(own_deadline, |cap| own_deadline.min(cap));
        let timeout_err = || {
            anyhow::anyhow!(
                "Timed out after {}ms waiting for UI ({}).",
                self.timeout.as_millis(),
                self.query
                    .as_deref()
                    .or(self.app.as_deref())
                    .unwrap_or("window")
            )
        };
        loop {
            grant.check()?;
            if Instant::now() >= deadline {
                return Err(timeout_err());
            }
            let target = if let Some(id) = self.window_id {
                find(id).ok()
            } else if let Some(app_name) = self.app.as_deref() {
                find_matching_app(app_name)
            } else {
                frontmost(true).ok()
            };
            if let Some(target) = target {
                if let Some(query) = self.query.as_deref() {
                    if let Ok((app, window)) =
                        target.accessibility_with_deadline(turn, cache, grant, Some(deadline))
                    {
                        let opts = ax::OutlineOptions {
                            query: Some(query.to_string()),
                            interactive_only: self.interactive_only,
                            limit: Some(10),
                        };
                        if let Ok(result) = window.outline_with_deadline(
                            &app,
                            turn,
                            target.id,
                            &opts,
                            Some(deadline),
                            cache,
                            grant,
                        ) && !result.entries.is_empty()
                        {
                            if Instant::now() >= deadline {
                                return Err(timeout_err());
                            }
                            let bounds = [
                                target.bounds.origin.x.round() as i64,
                                target.bounds.origin.y.round() as i64,
                                target.bounds.size.width.round() as i64,
                                target.bounds.size.height.round() as i64,
                            ];
                            return Ok(ToolReply::text(result.format(
                                target.id,
                                &target.app,
                                &target.title,
                                bounds,
                            )));
                        }
                    }
                } else {
                    return Ok(ToolReply::text(target.summary_json().to_string()));
                }
            }
            let now = Instant::now();
            if now >= deadline {
                return Err(timeout_err());
            }
            std::thread::sleep((deadline - now).min(Duration::from_millis(75)));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
        let row = dictionary(vec![
            ("kCGWindowNumber", CFNumber::from(37).as_CFType()),
            ("kCGWindowOwnerPID", CFNumber::from(111).as_CFType()),
            ("kCGWindowLayer", CFNumber::from(0).as_CFType()),
            ("kCGWindowOwnerName", CFString::new("Preview").as_CFType()),
            ("kCGWindowName", CFString::new("Bản xem thử").as_CFType()),
            ("kCGWindowIsOnscreen", CFBoolean::true_value().as_CFType()),
            ("kCGWindowBounds", bounds.as_CFType()),
        ]);
        let decoded = decode_window(row.as_CFTypeRef()).unwrap();
        assert_eq!((decoded.id, decoded.pid), (37, 111));
        assert!(decoded.on_screen);
        assert_eq!(decoded.title, "Bản xem thử");
        assert_eq!(decoded.bounds.origin.x, -50.0);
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
