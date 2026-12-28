//! ScreenCaptureKit frames and their mapping to Quartz desktop points.
//! The framework is loaded on demand so launch and macOS 12–13 keep working.

#![allow(unexpected_cfgs)]

use std::sync::{OnceLock, mpsc};
use std::time::Duration;

use anyhow::{Context as _, Result, bail};
use base64::Engine as _;
use block::ConcreteBlock;
use core_foundation::base::{CFType, CFTypeRef, TCFType};
use core_foundation::dictionary::CFDictionary;
use core_foundation::number::CFNumber;
use core_foundation::string::{CFString, CFStringRef};
use core_graphics::display::CGDisplay;
use core_graphics::geometry::{CGPoint, CGRect, CGSize};
use core_graphics::sys::CGImageRef;
use core_graphics::window as quartz;
use objc::runtime::{Class, NO, Object, YES};
use objc::{class, msg_send, sel, sel_impl};
use serde::Deserialize;
use serde_json::json;

use super::Call;
use crate::mcp::bridge::ToolReply;

type Id = *mut Object;

/// Keep up to this many window screenshots clickable in one turn.
const MAX_WINDOW_FRAMES: usize = 8;
const JPEG_QUALITY: f64 = 0.78;

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum ImageFormat {
    #[default]
    Jpeg,
    Png,
}

impl ImageFormat {
    pub fn mime(self) -> &'static str {
        match self {
            Self::Jpeg => "image/jpeg",
            Self::Png => "image/png",
        }
    }
}

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGPreflightScreenCaptureAccess() -> bool;
    fn CGRequestScreenCaptureAccess() -> bool;
    fn CGImageRelease(image: CGImageRef);
    fn CGImageGetWidth(image: CGImageRef) -> usize;
    fn CGImageGetHeight(image: CGImageRef) -> usize;
    static CGRectNull: CGRect;
}

#[link(name = "ImageIO", kind = "framework")]
unsafe extern "C" {
    fn CGImageDestinationCreateWithData(
        data: Id,
        r#type: CFStringRef,
        count: usize,
        options: CFTypeRef,
    ) -> CFTypeRef;
    fn CGImageDestinationAddImage(idst: CFTypeRef, image: CGImageRef, properties: CFTypeRef);
    fn CGImageDestinationFinalize(idst: CFTypeRef) -> bool;
    static kCGImageDestinationLossyCompressionQuality: CFStringRef;
}

pub fn request_permission() {
    // SAFETY: prompts for the calling app's screen capture permission.
    unsafe { CGRequestScreenCaptureAccess() };
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FrameTarget {
    Display(u32),
    Window { id: u32, owner: i32 },
}

#[derive(Debug)]
pub struct Frame {
    pub id: u64,
    target: FrameTarget,
    /// Full display or window bounds when captured (for staleness checks).
    target_bounds: CGRect,
    /// Desktop point rectangle covered by this screenshot's pixels (equals
    /// `target_bounds` unless a `region` crop was requested).
    bounds: CGRect,
    width: usize,
    height: usize,
}

impl Frame {
    fn point(&self, x: f64, y: f64) -> Result<CGPoint> {
        let point = self.map_pixels(x, y)?;
        match self.target {
            FrameTarget::Display(id) => {
                let display = CGDisplay::new(id);
                if !display.is_active() || !same_bounds(display.bounds(), self.target_bounds) {
                    bail!(
                        "The screenshot is stale. Take a new screenshot of the intended display."
                    );
                }
            }
            FrameTarget::Window { id, owner } => {
                let window = super::windows::find(id).map_err(|_| {
                    anyhow::anyhow!("The window is no longer available. Take a new screenshot.")
                })?;
                if window.pid != owner
                    || !window.on_screen
                    || !super::windows::close_bounds(window.bounds, self.target_bounds)
                {
                    bail!(
                        "The window moved, resized, or is no longer on screen. Take a new screenshot."
                    );
                }
                super::windows::ensure_point_visible(id, point)?;
            }
        }
        Ok(point)
    }

    fn map_pixels(&self, x: f64, y: f64) -> Result<CGPoint> {
        if !(0.0..self.width as f64).contains(&x) || !(0.0..self.height as f64).contains(&y) {
            bail!("Coordinates fall outside the screenshot's pixel bounds.");
        }
        Ok(CGPoint::new(
            self.bounds.origin.x + x * self.bounds.size.width / self.width as f64,
            self.bounds.origin.y + y * self.bounds.size.height / self.height as f64,
        ))
    }
}

pub fn displays() -> Result<ToolReply> {
    let ids = CGDisplay::active_displays()
        .map_err(|code| anyhow::anyhow!("Could not list active displays (Quartz error {code})."))?;
    let displays: Vec<_> = ids
        .into_iter()
        .map(|id| {
            let display = CGDisplay::new(id);
            let bounds = display.bounds();
            json!({
                "displayId": id,
                "main": display.is_main(),
                "x": bounds.origin.x,
                "y": bounds.origin.y,
                "width": bounds.size.width,
                "height": bounds.size.height
            })
        })
        .collect();
    Ok(ToolReply::text(json!({ "displays": displays }).to_string()))
}

/// The filter describes a source, never the pixels of an earlier capture.
/// Resolution, crop, and encoding are always taken from the current request.
struct CachedFilter {
    source: Source,
    bounds: CGRect,
    filter: OwnedFilter,
}

#[derive(Clone, Copy)]
struct CaptureSettings {
    size: (usize, usize),
    /// The part to capture, in points from the top left corner of the display
    /// or window that the filter is for.
    source_rect: Option<CGRect>,
    format: ImageFormat,
}

const MAX_FILTERS: usize = 12;

/// Keep the most recent screenshot for each display and recent windows in the current turn.
#[derive(Default)]
pub struct Frames {
    owner: Option<u64>,
    next: u64,
    entries: Vec<Frame>,
    filters: Vec<CachedFilter>,
}

impl Frames {
    fn reset_if_new_turn(&mut self, turn: u64) {
        if self.owner != Some(turn) {
            self.entries.clear();
            self.filters.clear();
            self.owner = Some(turn);
        }
    }

    fn store(&mut self, turn: u64, frame: Frame) {
        self.reset_if_new_turn(turn);
        self.entries.retain(|old| {
            // Keep multiple cropped screenshots distinct; replace uncropped same-target frames.
            if old.target == frame.target && same_bounds(old.bounds, frame.bounds) {
                return false;
            }
            match old.target {
                FrameTarget::Display(id) => CGDisplay::new(id).is_active(),
                FrameTarget::Window { .. } => true,
            }
        });
        self.entries.push(frame);
        let window_count = self
            .entries
            .iter()
            .filter(|f| matches!(f.target, FrameTarget::Window { .. }))
            .count();
        if window_count > MAX_WINDOW_FRAMES {
            let mut drop_count = window_count - MAX_WINDOW_FRAMES;
            self.entries.retain(|f| {
                if drop_count > 0 && matches!(f.target, FrameTarget::Window { .. }) {
                    drop_count -= 1;
                    false
                } else {
                    true
                }
            });
        }
    }

    fn invalidate(&mut self, source: Source) {
        self.filters
            .retain(|cached| !source.same_target(cached.source));
    }

    fn cache_filter(&mut self, source: Source, bounds: CGRect, filter: OwnedFilter) {
        self.invalidate(source);
        if self.filters.len() == MAX_FILTERS {
            self.filters.remove(0);
        }
        self.filters.push(CachedFilter {
            source,
            bounds,
            filter,
        });
    }

    fn cached_filter(&self, source: Source, bounds: CGRect) -> Option<&OwnedFilter> {
        self.filters
            .iter()
            .find(|entry| entry.source == source && same_bounds(entry.bounds, bounds))
            .map(|entry| &entry.filter)
    }

    fn capture_pixels(
        &mut self,
        source: Source,
        bounds: CGRect,
        settings: CaptureSettings,
        max_size: u32,
        call: Call<'_>,
    ) -> Result<EncodedImage> {
        call.check()?;
        let Some(manager) = screenshot_manager() else {
            return legacy_capture(
                source,
                bounds,
                settings.source_rect,
                max_size,
                settings.format,
                call,
            );
        };
        let capture = |filter: &OwnedFilter| {
            capture_with_filter(
                manager,
                filter.raw(),
                settings,
                matches!(source, Source::Window { .. }),
                call,
            )
        };
        if let Some(filter) = self.cached_filter(source, bounds)
            && let Ok(image) = capture(filter)
        {
            return Ok(image);
        }
        // A stale or failed filter gets one fresh lookup within this call.
        self.invalidate(source);
        call.check()?;
        let filter = load_filter(source, call)?;
        let image = capture(&filter)?;
        self.cache_filter(source, bounds, filter);
        Ok(image)
    }

    pub(super) fn capture(
        &mut self,
        turn: u64,
        display: Option<u32>,
        region: Option<CGRect>,
        max_size: u32,
        format: ImageFormat,
        call: Call<'_>,
    ) -> Result<ToolReply> {
        self.reset_if_new_turn(turn);
        self.next += 1;
        let id = self.next;
        let (frame, reply) = self.capture_display(id, display, region, max_size, format, call)?;
        self.store(turn, frame);
        Ok(reply)
    }

    pub(super) fn capture_window(
        &mut self,
        turn: u64,
        id: u32,
        region: Option<CGRect>,
        max_size: u32,
        format: ImageFormat,
        call: Call<'_>,
    ) -> Result<ToolReply> {
        self.reset_if_new_turn(turn);
        self.next += 1;
        let (frame, reply) =
            self.capture_window_frame(self.next, id, region, max_size, format, call)?;
        if let Some(frame) = frame {
            self.store(turn, frame);
        }
        Ok(reply)
    }

    pub fn point(&self, turn: u64, id: u64, x: f64, y: f64) -> Result<CGPoint> {
        let frame = self.find(turn, id).context(
            "That screenshot is stale or belongs to a previous turn. Capture the intended display or window again.",
        )?;
        frame.point(x, y)
    }

    fn find(&self, turn: u64, id: u64) -> Option<&Frame> {
        (self.owner == Some(turn))
            .then(|| self.entries.iter().find(|frame| frame.id == id))
            .flatten()
    }

    fn capture_display(
        &mut self,
        id: u64,
        display: Option<u32>,
        region: Option<CGRect>,
        max_size: u32,
        format: ImageFormat,
        call: Call<'_>,
    ) -> Result<(Frame, ToolReply)> {
        check_permission()?;
        let display = display.map_or_else(CGDisplay::main, CGDisplay::new);
        if !display.is_active() {
            bail!(
                "Display {} is inactive. Call computer_displays to find an active display.",
                display.id
            );
        }
        let target_bounds = display.bounds();
        let (capture_bounds, source_rect) = resolve_region(target_bounds, region)?;
        let scale_x = display.pixels_wide() as f64 / target_bounds.size.width.max(1.0);
        let scale_y = display.pixels_high() as f64 / target_bounds.size.height.max(1.0);
        let size = output_size(
            (capture_bounds.size.width * scale_x).round() as usize,
            (capture_bounds.size.height * scale_y).round() as usize,
            max_size,
        );
        let source = Source::Display(display.id);
        let (bytes, width, height) = self.capture_pixels(
            source,
            target_bounds,
            CaptureSettings {
                size,
                source_rect,
                format,
            },
            max_size,
            call,
        )?;
        if !display.is_active() || !same_bounds(display.bounds(), target_bounds) {
            self.invalidate(source);
            bail!("The display changed during capture. Take another screenshot.");
        }
        let frame = Frame {
            id,
            target: FrameTarget::Display(display.id),
            target_bounds,
            bounds: capture_bounds,
            width,
            height,
        };
        let reply = ToolReply::image(
            json!({
                "screenshotId": id,
                "displayId": display.id,
                "width": width,
                "height": height
            })
            .to_string(),
            base64::engine::general_purpose::STANDARD.encode(bytes),
            format.mime(),
        );
        Ok((frame, reply))
    }

    fn capture_window_frame(
        &mut self,
        id: u64,
        window_id: u32,
        region: Option<CGRect>,
        max_size: u32,
        format: ImageFormat,
        call: Call<'_>,
    ) -> Result<(Option<Frame>, ToolReply)> {
        check_permission()?;
        let window = super::windows::find(window_id)?;
        let target_bounds = window.bounds;
        let (capture_bounds, mut source_rect) = resolve_region(target_bounds, region)?;
        // Only ScreenCaptureKit can cut a window out of its display.
        let display = (window.on_screen && screenshot_manager().is_some())
            .then(|| display_with(capture_bounds))
            .flatten();
        if let Some(display) = display {
            source_rect = Some(from_corner(capture_bounds, display.bounds()));
        }
        let source = Source::Window {
            id: window.id,
            owner: window.pid,
            on_screen: window.on_screen,
            display: display.map(|display| display.id),
        };
        // ScreenCaptureKit expects pixel dimensions; window metadata uses points.
        // Request up to 2× and cap the longest side like display capture.
        let size = output_size(
            (capture_bounds.size.width * 2.0).ceil() as usize,
            (capture_bounds.size.height * 2.0).ceil() as usize,
            max_size,
        );
        let (bytes, width, height) = self.capture_pixels(
            source,
            target_bounds,
            CaptureSettings {
                size,
                source_rect,
                format,
            },
            max_size,
            call,
        )?;
        let after = super::windows::find(window_id).ok();
        if after.as_ref().is_none_or(|w| {
            w.pid != window.pid
                || w.on_screen != window.on_screen
                || !same_bounds(w.bounds, target_bounds)
        }) {
            self.invalidate(source);
        }
        let clickable = after.is_some_and(|after| {
            after.pid == window.pid
                && after.on_screen
                && super::windows::close_bounds(after.bounds, target_bounds)
        });
        let (frame, meta) = if clickable {
            (
                Some(Frame {
                    id,
                    target: FrameTarget::Window {
                        id: window_id,
                        owner: window.pid,
                    },
                    target_bounds,
                    bounds: capture_bounds,
                    width,
                    height,
                }),
                json!({
                    "screenshotId": id,
                    "windowId": window_id,
                    "app": window.app,
                    "title": window.title,
                    "width": width,
                    "height": height
                }),
            )
        } else {
            (
                None,
                json!({
                    "windowId": window_id,
                    "app": window.app,
                    "title": window.title,
                    "width": width,
                    "height": height,
                    "note": "Window is not on screen or moved during capture; focus it before clicking."
                }),
            )
        };
        let reply = ToolReply::image(
            meta.to_string(),
            base64::engine::general_purpose::STANDARD.encode(bytes),
            format.mime(),
        );
        Ok((frame, reply))
    }
}

/// Intersects an optional desktop-point `region` with `target_bounds` and
/// returns `(desktop_capture_bounds, optional_local_source_rect)`.
fn resolve_region(
    target_bounds: CGRect,
    region: Option<CGRect>,
) -> Result<(CGRect, Option<CGRect>)> {
    let Some(region) = region else {
        return Ok((target_bounds, None));
    };
    let left = region.origin.x.max(target_bounds.origin.x);
    let top = region.origin.y.max(target_bounds.origin.y);
    let right = (region.origin.x + region.size.width)
        .min(target_bounds.origin.x + target_bounds.size.width);
    let bottom = (region.origin.y + region.size.height)
        .min(target_bounds.origin.y + target_bounds.size.height);
    if right - left < 1.0 || bottom - top < 1.0 {
        let CGRect { origin, size } = target_bounds;
        bail!(
            "Capture region does not overlap the target display or window. A region is in desktop points, and the target is at [{},{},{},{}].",
            origin.x,
            origin.y,
            size.width,
            size.height
        );
    }
    let desktop = CGRect::new(
        &CGPoint::new(left, top),
        &CGSize::new(right - left, bottom - top),
    );
    Ok((desktop, Some(from_corner(desktop, target_bounds))))
}

/// `area` counted from the top left corner of `outer`.
fn from_corner(area: CGRect, outer: CGRect) -> CGRect {
    CGRect::new(
        &CGPoint::new(
            area.origin.x - outer.origin.x,
            area.origin.y - outer.origin.y,
        ),
        &area.size,
    )
}

fn contains(outer: CGRect, area: CGRect) -> bool {
    let local = from_corner(area, outer);
    local.origin.x >= 0.0
        && local.origin.y >= 0.0
        && local.origin.x + area.size.width <= outer.size.width
        && local.origin.y + area.size.height <= outer.size.height
}

/// The display that shows all of `area`.
fn display_with(area: CGRect) -> Option<CGDisplay> {
    CGDisplay::active_displays()
        .ok()?
        .into_iter()
        .map(CGDisplay::new)
        .find(|display| contains(display.bounds(), area))
}

fn check_permission() -> Result<()> {
    // SAFETY: checks permission without prompting or reading any pixels.
    if !unsafe { CGPreflightScreenCaptureAccess() } {
        bail!(
            "Grant BenCode Screen Recording in macOS Privacy & Security. Use Settings → Integrations → Computer Use to request it, then retry."
        );
    }
    Ok(())
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Source {
    Display(u32),
    Window {
        id: u32,
        owner: i32,
        on_screen: bool,
        /// The display to cut the window out of, which keeps its sheets and
        /// popovers in place. Captured by itself, a window shrinks to fit in
        /// those that stick out, and macOS refuses to capture part of it.
        display: Option<u32>,
    },
}

impl Source {
    fn same_target(self, other: Self) -> bool {
        match (self, other) {
            (Self::Display(a), Self::Display(b))
            | (Self::Window { id: a, .. }, Self::Window { id: b, .. }) => a == b,
            _ => false,
        }
    }
}

fn same_bounds(a: CGRect, b: CGRect) -> bool {
    a.origin.x == b.origin.x
        && a.origin.y == b.origin.y
        && a.size.width == b.size.width
        && a.size.height == b.size.height
}

fn output_size(width: usize, height: usize, max: u32) -> (usize, usize) {
    let scale = (f64::from(max) / width.max(height).max(1) as f64).min(1.0);
    (
        (width as f64 * scale).round().max(1.0) as usize,
        (height as f64 * scale).round().max(1.0) as usize,
    )
}

fn screenshot_manager() -> Option<&'static Class> {
    static MANAGER: OnceLock<Option<&'static Class>> = OnceLock::new();
    *MANAGER.get_or_init(|| {
        // SAFETY: this path is an Apple system framework. Keep it loaded for
        // the process lifetime because ObjC classes refer to its code.
        unsafe {
            libc::dlopen(
                c"/System/Library/Frameworks/ScreenCaptureKit.framework/ScreenCaptureKit".as_ptr(),
                libc::RTLD_LAZY | libc::RTLD_LOCAL,
            );
        }
        Class::get("SCScreenshotManager")
    })
}

type EncodedImage = (Vec<u8>, usize, usize);

/// Captures using an already-built `SCContentFilter` without enumerating
/// shareable content.
fn capture_with_filter(
    manager: &'static Class,
    filter: Id,
    settings: CaptureSettings,
    single_window: bool,
    call: Call<'_>,
) -> Result<EncodedImage> {
    call.check()?;
    let CaptureSettings {
        size: (width, height),
        source_rect,
        format,
    } = settings;
    let (tx, rx) = mpsc::channel();
    let encode = ConcreteBlock::new(move |image: CGImageRef, error: Id| {
        let result = objc::rc::autoreleasepool(|| {
            if image.is_null() {
                Err(capture_error(error))
            } else {
                encode_image(image, format)
            }
        });
        let _ = tx.send(result);
    })
    .copy();
    unsafe {
        let config_class =
            Class::get("SCStreamConfiguration").context("Missing SCStreamConfiguration.")?;
        objc::rc::autoreleasepool(|| {
            let config: Id = msg_send![config_class, new];
            let _: () = msg_send![config, setWidth: width];
            let _: () = msg_send![config, setHeight: height];
            let _: () = msg_send![config, setShowsCursor: YES];
            // Otherwise the rest of the image stays blank when it is larger
            // than what it shows, and its pixels lead to the wrong place.
            let _: () = msg_send![config, setScalesToFit: YES];
            if single_window {
                let _: () = msg_send![config, setIgnoreShadowsSingleWindow: YES];
            }
            if let Some(rect) = source_rect {
                let _: () = msg_send![config, setSourceRect: rect];
            }
            let _: () = msg_send![
                manager,
                captureImageWithFilter:filter
                configuration:config
                completionHandler:&*encode
            ];
            let _: () = msg_send![config, release];
        });
    }
    receive_capture(rx, call, "capturing the desktop")
}

fn receive_capture<T>(rx: mpsc::Receiver<Result<T>>, call: Call<'_>, operation: &str) -> Result<T> {
    let wait = call.limited(Duration::from_secs(12));
    loop {
        wait.check().with_context(|| format!("While {operation}"))?;
        let remaining = wait
            .deadline
            .saturating_duration_since(std::time::Instant::now());
        match rx.recv_timeout(remaining.min(Duration::from_millis(50))) {
            Ok(result) => {
                wait.check()?;
                return result;
            }
            Err(mpsc::RecvTimeoutError::Timeout) => continue,
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                bail!("ScreenCaptureKit stopped while {operation}.")
            }
        }
    }
}

/// RAII owner for a retained `SCContentFilter` (`+1` from `alloc`/`init`).
/// Guarantees `release` runs on every path, including when a callback's `send`
/// succeeds after `recv_timeout` returned and `rx_filter` is subsequently dropped.
struct OwnedFilter(Id);

// SAFETY: `SCContentFilter` is an immutable Objective-C object transferred from
// ScreenCaptureKit's completion block to the capture worker thread.
unsafe impl Send for OwnedFilter {}

impl OwnedFilter {
    fn raw(&self) -> Id {
        self.0
    }
}

impl Drop for OwnedFilter {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: `self.0` holds an owned `+1` retain count from `alloc`/`init`.
            unsafe {
                let _: () = msg_send![self.0, release];
            }
        }
    }
}

fn load_filter(source: Source, call: Call<'_>) -> Result<OwnedFilter> {
    call.check()?;
    let (tx_filter, rx_filter) = mpsc::channel::<Result<OwnedFilter>>();
    unsafe {
        let content_class =
            Class::get("SCShareableContent").context("Missing SCShareableContent.")?;
        let filter_class = Class::get("SCContentFilter").context("Missing SCContentFilter.")?;
        let completion = ConcreteBlock::new(move |content: Id, error: Id| {
            objc::rc::autoreleasepool(|| {
                let build = || -> Result<OwnedFilter> {
                    if content.is_null() {
                        return Err(capture_error(error));
                    }
                    let find = |items: Id, is: &dyn Fn(Id) -> bool| -> Result<Id> {
                        let count: usize = msg_send![items, count];
                        (0..count)
                            .map(|index| -> Id { msg_send![items, objectAtIndex: index] })
                            .find(|item| is(*item))
                            .context("ScreenCaptureKit cannot capture this display or window.")
                    };
                    let find_display = |id: u32| {
                        find(msg_send![content, displays], &|display| {
                            let found: u32 = msg_send![display, displayID];
                            found == id
                        })
                    };
                    let find_window = |id: u32, owner: i32| {
                        find(msg_send![content, windows], &|window| {
                            let app: Id = msg_send![window, owningApplication];
                            let pid: i32 = msg_send![app, processID];
                            let found: u32 = msg_send![window, windowID];
                            pid == owner && found == id
                        })
                    };
                    let filter: Id = match source {
                        Source::Display(id) => {
                            let display = find_display(id)?;
                            let excluding: Id = msg_send![class!(NSArray), array];
                            let filter: Id = msg_send![filter_class, alloc];
                            msg_send![filter, initWithDisplay:display excludingWindows:excluding]
                        }
                        Source::Window {
                            id,
                            owner,
                            display: Some(display),
                            ..
                        } => {
                            let window = find_window(id, owner)?;
                            let display = find_display(display)?;
                            let including: Id = msg_send![class!(NSArray), arrayWithObject: window];
                            let filter: Id = msg_send![filter_class, alloc];
                            msg_send![filter, initWithDisplay:display includingWindows:including]
                        }
                        Source::Window { id, owner, .. } => {
                            let window = find_window(id, owner)?;
                            let filter: Id = msg_send![filter_class, alloc];
                            msg_send![filter, initWithDesktopIndependentWindow:window]
                        }
                    };
                    if filter.is_null() {
                        bail!("ScreenCaptureKit could not create a capture filter.");
                    }
                    Ok(OwnedFilter(filter))
                };
                let _ = tx_filter.send(build());
            });
        })
        .copy();
        // Avoid enumerating off-screen/other-Space windows whenever the target is on screen.
        let on_screen_only = match source {
            Source::Display(_) => YES,
            Source::Window { on_screen, .. } => {
                if on_screen {
                    YES
                } else {
                    NO
                }
            }
        };
        objc::rc::autoreleasepool(|| {
            let _: () = msg_send![content_class,
                getShareableContentExcludingDesktopWindows:NO
                onScreenWindowsOnly:on_screen_only
                completionHandler:&*completion];
        });
    }

    receive_capture(rx_filter, call, "querying ScreenCaptureKit content")
}

fn capture_error(error: Id) -> anyhow::Error {
    if error.is_null() {
        return anyhow::anyhow!("macOS returned no screenshot.");
    }
    // SAFETY: the NSError and its description stay alive in the callback.
    unsafe {
        let description: Id = msg_send![error, localizedDescription];
        let text: *const libc::c_char = msg_send![description, UTF8String];
        if text.is_null() {
            return anyhow::anyhow!("macOS returned no screenshot.");
        }
        let text = std::ffi::CStr::from_ptr(text).to_string_lossy();
        anyhow::anyhow!("Could not capture the desktop: {text}")
    }
}

/// Hardware-accelerated ImageIO encoding (faster and lower memory than
/// `NSBitmapImageRep` software encoding).
fn encode_image(image: CGImageRef, format: ImageFormat) -> Result<EncodedImage> {
    // SAFETY: `image` is a live CGImage; `NSMutableData` is toll-free bridged
    // to `CFMutableDataRef` and copied out before the autorelease pool drains.
    unsafe {
        let width = CGImageGetWidth(image);
        let height = CGImageGetHeight(image);
        if width == 0 || height == 0 {
            bail!("Could not read the captured desktop image.");
        }
        let data: Id = msg_send![class!(NSMutableData), data];
        if data.is_null() {
            bail!("Could not allocate output buffer for desktop image.");
        }
        let uti = CFString::new(match format {
            ImageFormat::Jpeg => "public.jpeg",
            ImageFormat::Png => "public.png",
        });
        let dest_raw =
            CGImageDestinationCreateWithData(data, uti.as_concrete_TypeRef(), 1, std::ptr::null());
        if dest_raw.is_null() {
            bail!("Could not create ImageIO destination.");
        }
        let dest = CFType::wrap_under_create_rule(dest_raw);
        match format {
            ImageFormat::Jpeg => {
                let key = CFString::wrap_under_get_rule(kCGImageDestinationLossyCompressionQuality);
                let val = CFNumber::from(JPEG_QUALITY);
                let props = CFDictionary::from_CFType_pairs(&[(key, val)]);
                CGImageDestinationAddImage(dest.as_CFTypeRef(), image, props.as_CFTypeRef());
            }
            ImageFormat::Png => {
                CGImageDestinationAddImage(dest.as_CFTypeRef(), image, std::ptr::null());
            }
        }
        if !CGImageDestinationFinalize(dest.as_CFTypeRef()) {
            bail!("Could not encode the desktop image.");
        }
        let length: usize = msg_send![data, length];
        let bytes: *const u8 = msg_send![data, bytes];
        if bytes.is_null() || length == 0 {
            bail!("Could not encode the desktop image.");
        }
        Ok((
            std::slice::from_raw_parts(bytes, length).to_vec(),
            width,
            height,
        ))
    }
}

fn legacy_capture(
    source: Source,
    target_bounds: CGRect,
    source_rect: Option<CGRect>,
    max_size: u32,
    format: ImageFormat,
    call: Call<'_>,
) -> Result<EncodedImage> {
    // SAFETY: Quartz's display capture is used only when SCScreenshotManager
    // isn't available. CGDisplayCreateImage transfers ownership of a non-null image.
    let (png, width, height) = objc::rc::autoreleasepool(|| unsafe {
        let image = match source {
            Source::Display(id) => core_graphics::display::CGDisplayCreateImage(id),
            Source::Window { id, .. } => core_graphics::display::CGWindowListCreateImage(
                CGRectNull,
                quartz::kCGWindowListOptionIncludingWindow,
                id,
                quartz::kCGWindowImageBoundsIgnoreFraming,
            ),
        };
        if image.is_null() {
            bail!("macOS returned no image for this capture target.");
        }
        let encoded = encode_image(image, ImageFormat::Png);
        CGImageRelease(image);
        encoded
    })?;
    call.check()?;
    if source_rect.is_none() {
        let (w, h) = output_size(width, height, max_size);
        if (w, h) == (width, height) && format == ImageFormat::Png {
            return Ok((png, width, height));
        }
    }
    let mut decoded = image::load_from_memory_with_format(&png, image::ImageFormat::Png)?;
    call.check()?;
    if let Some(local) = source_rect {
        let sx = width as f64 / target_bounds.size.width.max(1.0);
        let sy = height as f64 / target_bounds.size.height.max(1.0);
        let cx = (local.origin.x * sx).round().max(0.0) as u32;
        let cy = (local.origin.y * sy).round().max(0.0) as u32;
        let cw = (local.size.width * sx).round().max(1.0) as u32;
        let ch = (local.size.height * sy).round().max(1.0) as u32;
        let cw = cw.min(decoded.width().saturating_sub(cx)).max(1);
        let ch = ch.min(decoded.height().saturating_sub(cy)).max(1);
        decoded = decoded.crop_imm(cx, cy, cw, ch);
    }
    let (w, h) = output_size(
        decoded.width() as usize,
        decoded.height() as usize,
        max_size,
    );
    let resized = if (w, h) == (decoded.width() as usize, decoded.height() as usize) {
        decoded
    } else {
        decoded.resize_exact(w as u32, h as u32, image::imageops::FilterType::Triangle)
    };
    call.check()?;
    let mut out = std::io::Cursor::new(Vec::new());
    match format {
        ImageFormat::Png => resized.write_to(&mut out, image::ImageFormat::Png)?,
        ImageFormat::Jpeg => {
            let mut encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(
                &mut out,
                (JPEG_QUALITY * 100.0) as u8,
            );
            encoder.encode_image(&resized.to_rgb8())?;
        }
    }
    Ok((out.into_inner(), w, h))
}

#[cfg(test)]
mod tests {
    use super::*;
    use core_graphics::geometry::CGSize;

    #[test]
    fn window_filters_require_the_same_turn_pid_bounds_and_visibility() {
        let mut frames = Frames::default();
        frames.reset_if_new_turn(1);
        let bounds = CGRect::new(&CGPoint::new(20.0, 0.0), &CGSize::new(800.0, 600.0));
        let window = |id, owner, on_screen| Source::Window {
            id,
            owner,
            on_screen,
            display: None,
        };
        let source = window(15, 100, true);
        // Dummy owned handles exercise the cache without asking for screen access.
        let dummy = || OwnedFilter(std::ptr::null_mut());
        frames.cache_filter(source, bounds, dummy());
        assert!(frames.cached_filter(source, bounds).is_some());
        let mut moved = bounds;
        moved.origin.x += 1.0;
        assert!(frames.cached_filter(source, moved).is_none());
        for mismatch in [
            window(16, 100, true),
            window(15, 101, true),
            window(15, 100, false),
            Source::Window {
                id: 15,
                owner: 100,
                on_screen: true,
                display: Some(1),
            },
            Source::Display(15),
        ] {
            assert!(frames.cached_filter(mismatch, bounds).is_none());
        }
        frames.cache_filter(window(15, 101, true), moved, dummy());
        assert!(frames.cached_filter(source, bounds).is_none());
        assert_eq!(frames.filters.len(), 1);
        frames.cache_filter(Source::Display(15), bounds, dummy());
        frames.invalidate(source);
        assert!(frames.cached_filter(Source::Display(15), bounds).is_some());
        for id in 0..MAX_FILTERS {
            frames.cache_filter(window(id as u32, 100, true), bounds, dummy());
        }
        assert_eq!(frames.filters.len(), MAX_FILTERS);
        assert!(frames.cached_filter(Source::Display(15), bounds).is_none());
        frames.reset_if_new_turn(2);
        assert!(frames.filters.is_empty());
    }

    #[test]
    fn capture_waits_honor_call_deadlines_and_revocation_even_with_a_ready_result() {
        let grant = crate::computer_use::Grant::default();
        let (tx, rx) = mpsc::channel::<Result<()>>();
        let call = Call {
            grant: &grant,
            deadline: std::time::Instant::now() + Duration::from_millis(10),
        };
        let err = receive_capture(rx, call, "testing").unwrap_err();
        assert!(format!("{err:#}").contains("timed out"));
        assert!(tx.send(Ok(())).is_err());
        let (tx, rx) = mpsc::channel();
        tx.send(Ok(())).unwrap();
        grant.revoke();
        let call = Call {
            grant: &grant,
            deadline: std::time::Instant::now() + Duration::from_secs(5),
        };
        let err = receive_capture(rx, call, "testing").unwrap_err();
        assert!(format!("{err:#}").contains("access has ended"));
    }

    #[test]
    fn retina_thumbnail_coordinates_follow_display_origin_and_scale() {
        let bounds = CGRect::new(&CGPoint::new(-1440.0, -100.0), &CGSize::new(1440.0, 900.0));
        let frame = Frame {
            id: 2,
            target: FrameTarget::Display(3),
            target_bounds: bounds,
            bounds,
            width: 1600,
            height: 1000,
        };
        let point = frame.map_pixels(800.0, 500.0).unwrap();
        assert_eq!((point.x, point.y), (-720.0, 350.0));
        assert!(frame.map_pixels(1600.0, 0.0).is_err());
        assert!(frame.map_pixels(0.0, -1.0).is_err());
        assert_eq!(output_size(1800, 2880, 1600), (1000, 1600));
        assert_eq!(output_size(800, 600, 1600), (800, 600));
    }

    #[test]
    fn region_crop_translates_desktop_points_and_rejects_disjoint_regions() {
        let target = CGRect::new(&CGPoint::new(100.0, 50.0), &CGSize::new(800.0, 600.0));
        let (desktop, local) = resolve_region(
            target,
            Some(CGRect::new(
                &CGPoint::new(200.0, 150.0),
                &CGSize::new(400.0, 300.0),
            )),
        )
        .unwrap();
        let local = local.unwrap();
        assert_eq!((desktop.origin.x, desktop.origin.y), (200.0, 150.0));
        assert_eq!((local.origin.x, local.origin.y), (100.0, 100.0));
        assert_eq!((local.size.width, local.size.height), (400.0, 300.0));

        // Counted from the window's corner instead of the desktop's.
        let error = resolve_region(
            CGRect::new(&CGPoint::new(1920.0, 30.0), &CGSize::new(1920.0, 1050.0)),
            Some(CGRect::new(
                &CGPoint::new(720.0, 340.0),
                &CGSize::new(480.0, 190.0),
            )),
        )
        .unwrap_err();
        assert!(
            error.to_string().contains("[1920,30,1920,1050]"),
            "{error:#}"
        );
    }

    #[test]
    fn a_window_is_cut_out_of_a_display_only_if_that_shows_all_of_it() {
        let rect =
            |x, y, width, height| CGRect::new(&CGPoint::new(x, y), &CGSize::new(width, height));
        let second = rect(1920.0, -200.0, 1920.0, 1080.0);
        let window = rect(1920.0, -170.0, 1920.0, 1050.0);
        assert!(contains(second, window));
        let local = from_corner(window, second);
        assert_eq!((local.origin.x, local.origin.y), (0.0, 30.0));
        for outside in [
            rect(1919.0, 0.0, 100.0, 100.0),
            rect(2000.0, -201.0, 100.0, 100.0),
            rect(3800.0, 0.0, 100.0, 100.0),
            rect(2000.0, 800.0, 100.0, 100.0),
        ] {
            assert!(!contains(second, outside));
        }
    }

    #[test]
    fn source_and_destination_screenshots_share_a_turn() {
        let frame = |id, x| {
            let bounds = CGRect::new(&CGPoint::new(x, 0.0), &CGSize::new(1000.0, 700.0));
            Frame {
                id,
                target: FrameTarget::Display(id as u32),
                target_bounds: bounds,
                bounds,
                width: 2000,
                height: 1400,
            }
        };
        let frames = Frames {
            owner: Some(12),
            next: 9,
            entries: vec![frame(8, -1000.0), frame(9, 0.0)],
            filters: Vec::new(),
        };
        let source = frames
            .find(12, 8)
            .unwrap()
            .map_pixels(1000.0, 700.0)
            .unwrap();
        let destination = frames
            .find(12, 9)
            .unwrap()
            .map_pixels(1000.0, 700.0)
            .unwrap();
        assert_eq!((source.x, destination.x), (-500.0, 500.0));
        assert!(frames.find(11, 8).is_none());
    }

    #[test]
    fn window_screenshots_map_into_window_bounds_and_evict_oldest() {
        let mut frames = Frames::default();
        let bounds = CGRect::new(&CGPoint::new(100.0, 50.0), &CGSize::new(800.0, 600.0));
        for i in 1..=10u64 {
            frames.store(
                5,
                Frame {
                    id: i,
                    target: FrameTarget::Window {
                        id: i as u32,
                        owner: 111,
                    },
                    target_bounds: bounds,
                    bounds,
                    width: 1200,
                    height: 900,
                },
            );
        }
        assert!(frames.find(5, 1).is_none());
        assert!(frames.find(5, 2).is_none());
        let recent = frames.find(5, 10).unwrap();
        let center = recent.map_pixels(600.0, 450.0).unwrap();
        assert_eq!((center.x, center.y), (500.0, 350.0));
    }

    #[test]
    fn encodes_a_quartz_image_as_png_and_smaller_jpeg_without_recording_the_desktop() {
        let source = include_bytes!("../../packaging/macos/icon-1024.png");
        let (png, jpeg) = objc::rc::autoreleasepool(|| unsafe {
            let data: Id =
                msg_send![class!(NSData), dataWithBytes:source.as_ptr() length:source.len()];
            let bitmap: Id = msg_send![class!(NSBitmapImageRep), imageRepWithData:data];
            let image: CGImageRef = msg_send![bitmap, CGImage];
            assert!(!image.is_null());
            (
                encode_image(image, ImageFormat::Png).unwrap(),
                encode_image(image, ImageFormat::Jpeg).unwrap(),
            )
        });
        assert_eq!((png.1, png.2), (1024, 1024));
        assert_eq!((jpeg.1, jpeg.2), (1024, 1024));
        assert!(jpeg.0.len() < png.0.len());
        let decoded_png =
            image::load_from_memory_with_format(&png.0, image::ImageFormat::Png).unwrap();
        let decoded_jpeg =
            image::load_from_memory_with_format(&jpeg.0, image::ImageFormat::Jpeg).unwrap();
        assert_eq!((decoded_png.width(), decoded_png.height()), (1024, 1024));
        assert_eq!((decoded_jpeg.width(), decoded_jpeg.height()), (1024, 1024));
    }
}
