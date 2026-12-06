#![allow(unexpected_cfgs)]

//! Local macOS Computer Use. The MCP child relays the authenticated call
//! to the app, which owns the desktop grant and macOS permissions.

mod ax;
mod input;
mod screen;
mod windows;

use std::path::Path;
use std::sync::{
    Mutex,
    atomic::{AtomicBool, Ordering},
};

use anyhow::{Context as _, Result, bail};
use bencode_core::mcp::{COMPUTER_SERVER, COMPUTER_TURN_ENV, McpLaunch};
use core_graphics::geometry::{CGPoint, CGRect, CGSize};
use objc::runtime::{BOOL, Class, NO, Object};
use objc::{class, msg_send, sel, sel_impl};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::mcp::bridge::{self, ToolReply, ToolRequest};
use crate::mcp::server::{self, Reply, Server};

const ARG: &str = "--computer-use-mcp";

pub fn launch(socket: &Path) -> Result<McpLaunch> {
    let exe = std::env::current_exe().context("cannot find BenCode's executable")?;
    Ok(McpLaunch {
        name: COMPUTER_SERVER.into(),
        command: exe.to_string_lossy().into_owned(),
        args: vec![ARG.into(), socket.to_string_lossy().into_owned()],
    })
}

pub fn run_from_args() -> Option<i32> {
    let mut args = std::env::args_os().skip(1);
    if args.next().as_deref() != Some(ARG.as_ref()) {
        return None;
    }
    let Some(socket) = args.next() else {
        eprintln!("{ARG} requires the BenCode tool socket");
        return Some(2);
    };
    let turn = std::env::var(COMPUTER_TURN_ENV).unwrap_or_default();
    Some(server::run(&DesktopServer {
        socket: Path::new(&socket),
        turn: &turn,
    }))
}

struct DesktopServer<'a> {
    socket: &'a Path,
    turn: &'a str,
}

impl Server for DesktopServer<'_> {
    fn name(&self) -> &'static str {
        COMPUTER_SERVER
    }

    fn instructions(&self) -> &'static str {
        "Use these tools for native macOS apps (use the in-app browser tools for web pages). \
         The user approves desktop access for this turn.\n\
         Work fast and accurately:\n\
         1. Prefer computer_ui (Accessibility outline + control) and keyboard shortcuts over pixel clicking. \
            Call computer_ui with action='outline' (optionally query/interactiveOnly; windowId defaults to the frontmost external window) for compact lines like `e3* Button \"Save\" [x,y,w,h]` (`*` marks the focused control), then control via element='e3' (or directly via query='Save' when unique) and verb='press'/'setText'/'focus'/'click'/'doubleClick'.\n\
         2. Batch predictable steps with computer_batch (e.g. open_app -> wait_ui -> ui -> type -> key Return -> wait_ui -> outline/screenshot). Prefer `wait_ui` ({query/app, timeoutMs}) over blind fixed `wait` delays.\n\
         3. When you need visual inspection or pixel clicking, prefer computer_screenshot with windowId (and optional region=[x,y,w,h] in desktop points for sharp zoomed-in crops). Mouse coordinates are pixels in the referenced screenshot (origin top-left).\n\
         4. computer_open_app opens/focuses by bundle ID and returns its windowId and bounds when available. Key presses and text go to the foreground window."
    }

    fn tools(&self) -> Value {
        // Keep schemas concise: Antigravity (`agy acp`) packs eager MCP tools
        // smallest-first into a ~20 KB total budget and drops the largest ones.
        json!([
            {
                "name": "computer_displays",
                "description": "List displays & bounds.",
                "inputSchema": { "type": "object", "properties": {} }
            },
            {
                "name": "computer_screenshot",
                "description": "Capture display/windowId (optional region [x,y,w,h]); returns screenshotId.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "displayId": { "type": "integer" },
                        "windowId": { "type": "integer" },
                        "region": { "type": "array", "items": { "type": "number" } },
                        "maxSize": { "type": "integer" },
                        "format": { "type": "string", "enum": ["jpeg", "png"] }
                    }
                }
            },
            {
                "name": "computer_mouse",
                "description": "Mouse action at screenshotId pixel x,y.",
                "inputSchema": {
                    "type": "object",
                    "required": ["action"],
                    "properties": {
                        "action": { "type": "string", "enum": ["move", "click", "down", "up", "drag", "scroll"] },
                        "screenshotId": { "type": "integer" },
                        "x": { "type": "number" },
                        "y": { "type": "number" },
                        "button": { "type": "string", "enum": ["left", "right", "middle"] },
                        "count": { "type": "integer" },
                        "toScreenshotId": { "type": "integer" },
                        "toX": { "type": "number" },
                        "toY": { "type": "number" },
                        "deltaX": { "type": "integer" },
                        "deltaY": { "type": "integer" },
                        "modifiers": { "type": "array", "items": { "type": "string" } }
                    }
                }
            },
            {
                "name": "computer_key",
                "description": "Key press/hold/release/repeat.",
                "inputSchema": {
                    "type": "object", "required": ["key"],
                    "properties": {
                        "key": { "type": "string" },
                        "action": { "type": "string", "enum": ["press", "down", "up", "repeat"] }
                    }
                }
            },
            {
                "name": "computer_type",
                "description": "Type text into focused control.",
                "inputSchema": {
                    "type": "object", "required": ["text"],
                    "properties": { "text": { "type": "string" } }
                }
            },
            {
                "name": "computer_windows",
                "description": "List windows & bounds.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "includeHidden": { "type": "boolean" },
                        "pid": { "type": "integer" }
                    }
                }
            },
            {
                "name": "computer_window",
                "description": "Manage window (focus/move/resize/etc).",
                "inputSchema": {
                    "type": "object", "required": ["windowId", "action"],
                    "properties": {
                        "windowId": { "type": "integer" },
                        "action": { "type": "string", "enum": ["focus", "minimize", "restore", "move", "resize", "fullscreen", "close"] },
                        "x": { "type": "number" }, "y": { "type": "number" },
                        "width": { "type": "number" }, "height": { "type": "number" },
                        "enabled": { "type": "boolean" }
                    }
                }
            },
            {
                "name": "computer_ui",
                "description": "Accessibility outline or control element ref.",
                "inputSchema": {
                    "type": "object", "required": ["action"],
                    "properties": {
                        "windowId": { "type": "integer" },
                        "action": { "type": "string", "enum": ["outline", "control"] },
                        "query": { "type": "string" },
                        "interactiveOnly": { "type": "boolean" },
                        "limit": { "type": "integer" },
                        "element": { "type": "string" },
                        "verb": { "type": "string", "enum": ["press", "focus", "increment", "decrement", "setText", "click", "doubleClick"] },
                        "text": { "type": "string" }
                    }
                }
            },
            {
                "name": "computer_open_app",
                "description": "Open/focus app by bundleId.",
                "inputSchema": {
                    "type": "object", "required": ["bundleId"],
                    "properties": { "bundleId": { "type": "string" } }
                }
            },
            {
                "name": "computer_batch",
                "description": "Run 1-20 desktop steps.",
                "inputSchema": {
                    "type": "object",
                    "required": ["steps"],
                    "properties": {
                        "steps": {
                            "type": "array",
                            "items": {
                                "type": "object",
                                "required": ["tool"],
                                "properties": {
                                    "tool": { "type": "string" },
                                    "args": { "type": "object" }
                                }
                            }
                        }
                    }
                }
            }
        ])
    }

    fn call(&self, tool: &str, args: &Value) -> Reply {
        if self.turn.is_empty() {
            return Reply::error(
                "Computer Use is available only in the BenCode turn that launched it.",
            );
        }
        let request = ToolRequest {
            token: String::new(),
            computer_turn: Some(self.turn.into()),
            browser_turn: None,
            tool: tool.into(),
            args: args.clone(),
        };
        match bridge::call(self.socket, &request) {
            Ok(ToolReply {
                ok: true,
                text,
                image: Some(image),
                image_mime,
            }) => Reply::text_with_image(
                text,
                image,
                image_mime.unwrap_or_else(|| "image/png".into()),
            ),
            Ok(ToolReply { ok: true, text, .. }) => Reply::text(text),
            Ok(ToolReply {
                ok: false, text, ..
            }) => Reply::error(text),
            Err(err) => Reply::error(format!("Could not reach BenCode for Computer Use: {err:#}")),
        }
    }
}

const DEFAULT_SCREENSHOT_MAX_SIZE: u32 = 1280;
const MAX_BATCH_STEPS: usize = 20;
const MIN_WAIT_MS: u64 = 50;
const MAX_WAIT_MS: u64 = 5_000;
const MAX_BATCH_WAIT_MS: u64 = 15_000;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Screenshot {
    display_id: Option<u32>,
    window_id: Option<u32>,
    region: Option<[f64; 4]>,
    max_size: Option<u32>,
    #[serde(default)]
    format: screen::ImageFormat,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct OpenApp {
    bundle_id: String,
}

#[derive(Deserialize)]
struct Key {
    key: String,
    #[serde(default)]
    action: input::KeyAction,
}

#[derive(Deserialize)]
struct Text {
    text: String,
}

#[derive(Deserialize)]
struct Wait {
    ms: u64,
}

#[derive(Deserialize)]
struct BatchArgs {
    steps: Vec<RawBatchStep>,
}

#[derive(Deserialize)]
struct RawBatchStep {
    tool: String,
    #[serde(default)]
    args: Value,
}

pub struct BatchStep {
    tool: String,
    action: Action,
}

pub enum Action {
    Displays,
    Screenshot {
        display: Option<u32>,
        window: Option<u32>,
        region: Option<CGRect>,
        max_size: u32,
        format: screen::ImageFormat,
    },
    Windows(windows::WindowList),
    Window(windows::WindowAction),
    Ui(windows::UiAction),
    WaitUi(windows::WaitUi),
    Mouse(input::Mouse),
    Key(input::Chord),
    Type(String),
    OpenApp(String),
    Wait(std::time::Duration),
    Batch(Vec<BatchStep>),
}

impl Action {
    /// Whether the action goes to whatever is in front (or under the
    /// pointer) rather than to a display, window or element it names.
    pub fn follows_focus(&self) -> bool {
        match self {
            Self::Mouse(_) | Self::Key(_) | Self::Type(_) => true,
            Self::Ui(ui) => ui.follows_focus(),
            Self::Batch(steps) => steps.iter().any(|step| step.action.follows_focus()),
            _ => false,
        }
    }

    /// Whether executing this action captures the screen (needs a brief settle
    /// after closing the approval dialog so the dialog isn't in the frame).
    pub fn captures_screen(&self) -> bool {
        match self {
            Self::Screenshot { .. } => true,
            Self::Batch(steps) => steps.iter().any(|step| step.action.captures_screen()),
            _ => false,
        }
    }

    pub fn parse(tool: &str, args: Value) -> Result<Self> {
        Ok(match tool {
            "computer_displays" => Self::Displays,
            "computer_screenshot" => {
                let Screenshot {
                    display_id,
                    window_id,
                    region,
                    max_size,
                    format,
                } = serde_json::from_value(args)?;
                let max_size = max_size.unwrap_or(DEFAULT_SCREENSHOT_MAX_SIZE);
                if !(640..=2560).contains(&max_size) {
                    bail!("maxSize must be between 640 and 2560.");
                }
                if display_id.is_some() && window_id.is_some() {
                    bail!("Choose a displayId or windowId.");
                }
                let region = match region {
                    Some([x, y, w, h])
                        if x.is_finite() && y.is_finite() && w >= 1.0 && h >= 1.0 =>
                    {
                        Some(CGRect::new(&CGPoint::new(x, y), &CGSize::new(w, h)))
                    }
                    Some(_) => bail!("region must be [x, y, width, height] with positive size."),
                    None => None,
                };
                Self::Screenshot {
                    display: display_id,
                    window: window_id,
                    region,
                    max_size,
                    format,
                }
            }
            "computer_windows" => Self::Windows(serde_json::from_value(args)?),
            "computer_window" => Self::Window(windows::WindowAction::parse(args)?),
            "computer_ui" => Self::Ui(windows::UiAction::parse(args)?),
            "computer_mouse" => Self::Mouse(input::Mouse::parse(args)?),
            "computer_key" => {
                let Key { key, action } = serde_json::from_value(args)?;
                Self::Key(input::Chord::parse(&key, action)?)
            }
            "computer_type" => {
                let Text { text } = serde_json::from_value::<Text>(args)?;
                if text.chars().count() > 4000
                    || text
                        .chars()
                        .any(|c| c.is_control() && !matches!(c, '\r' | '\n' | '\t'))
                {
                    bail!(
                        "Enter up to 4000 characters of text. Only tab and newline control characters are supported."
                    );
                }
                Self::Type(text)
            }
            "computer_open_app" => {
                let OpenApp { bundle_id } = serde_json::from_value::<OpenApp>(args)?;
                if bundle_id.len() > 255
                    || !bundle_id.contains('.')
                    || !bundle_id.split('.').all(|part| {
                        part.starts_with(|c: char| c.is_ascii_alphanumeric())
                            && part
                                .bytes()
                                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
                    })
                {
                    bail!("Provide a macOS bundle identifier, for example com.apple.calculator.");
                }
                Self::OpenApp(bundle_id)
            }
            "computer_batch" => Self::parse_batch(args)?,
            _ => bail!("Unknown Computer Use tool {tool}."),
        })
    }

    fn parse_batch(args: Value) -> Result<Self> {
        let BatchArgs { steps: raw_steps } = serde_json::from_value(args)?;
        if raw_steps.is_empty() || raw_steps.len() > MAX_BATCH_STEPS {
            bail!("computer_batch requires between 1 and {MAX_BATCH_STEPS} steps.");
        }
        let mut steps = Vec::with_capacity(raw_steps.len());
        let mut total_wait_ms: u64 = 0;
        for (idx, raw) in raw_steps.into_iter().enumerate() {
            let step_args = if raw.args.is_null() {
                json!({})
            } else {
                raw.args
            };
            let normalized = raw.tool.strip_prefix("computer_").unwrap_or(&raw.tool);
            let action = match normalized {
                "wait" => {
                    let Wait { ms } = serde_json::from_value(step_args)
                        .with_context(|| format!("Step {} (wait) requires ms.", idx + 1))?;
                    if !(MIN_WAIT_MS..=MAX_WAIT_MS).contains(&ms) {
                        bail!(
                            "Step {} (wait): ms must be between {MIN_WAIT_MS} and {MAX_WAIT_MS}.",
                            idx + 1
                        );
                    }
                    total_wait_ms = total_wait_ms.saturating_add(ms);
                    if total_wait_ms > MAX_BATCH_WAIT_MS {
                        bail!(
                            "Total wait time in computer_batch cannot exceed {MAX_BATCH_WAIT_MS}ms."
                        );
                    }
                    Self::Wait(std::time::Duration::from_millis(ms))
                }
                "wait_ui" | "waitUi" => {
                    let wait_ui = windows::WaitUi::parse(step_args)
                        .with_context(|| format!("Step {} (wait_ui): invalid args", idx + 1))?;
                    total_wait_ms = total_wait_ms.saturating_add(wait_ui.timeout_ms());
                    if total_wait_ms > MAX_BATCH_WAIT_MS {
                        bail!(
                            "Total wait time in computer_batch cannot exceed {MAX_BATCH_WAIT_MS}ms."
                        );
                    }
                    Self::WaitUi(wait_ui)
                }
                "batch" => bail!("Step {}: nested computer_batch is not allowed.", idx + 1),
                other => {
                    let canonical = match other {
                        "openApp" | "open_app" => "computer_open_app",
                        "mouse" => "computer_mouse",
                        "key" => "computer_key",
                        "type" => "computer_type",
                        "ui" => "computer_ui",
                        "window" => "computer_window",
                        "windows" => "computer_windows",
                        "screenshot" => "computer_screenshot",
                        "displays" => "computer_displays",
                        _ => bail!("Step {}: unknown batch step tool {:?}.", idx + 1, raw.tool),
                    };
                    Self::parse(canonical, step_args)
                        .with_context(|| format!("Step {} ({}): invalid args", idx + 1, raw.tool))?
                }
            };
            steps.push(BatchStep {
                tool: normalized.to_string(),
                action,
            });
        }
        Ok(Self::Batch(steps))
    }
}

#[derive(Default)]
struct DesktopState {
    frames: screen::Frames,
    ui: ax::UiCache,
}

#[derive(Default)]
pub struct Desktop {
    // Serializes system-level input and caches across desktop grants.
    state: Mutex<DesktopState>,
}

#[derive(Default)]
pub struct Grant {
    revoked: AtomicBool,
    held: Mutex<input::Held>,
}

impl Grant {
    pub fn revoke(&self) {
        self.revoked.store(true, Ordering::Release);
        self.release_input();
    }

    fn release_input(&self) {
        // If an input call owns the lock, it releases after dropping its guard.
        let mut held = match self.held.try_lock() {
            Ok(held) => held,
            Err(std::sync::TryLockError::Poisoned(err)) => err.into_inner(),
            Err(std::sync::TryLockError::WouldBlock) => return,
        };
        held.release_all();
    }

    fn input<T>(&self, action: impl FnOnce(&mut input::Held) -> Result<T>) -> Result<T> {
        let mut held = self
            .held
            .lock()
            .map_err(|_| anyhow::anyhow!("Computer Use input worker failed."))?;
        let result = self.check().and_then(|()| action(&mut held));
        drop(held);
        if self.revoked.load(Ordering::Acquire) {
            self.release_input();
        }
        result
    }

    fn check(&self) -> Result<()> {
        if self.revoked.load(Ordering::Acquire) {
            bail!("This turn's desktop access has ended.");
        }
        Ok(())
    }
}

impl Drop for Grant {
    fn drop(&mut self) {
        self.revoke();
    }
}

impl Desktop {
    #[cfg(test)]
    pub fn perform(&self, turn: u64, grant: &Grant, action: Action) -> ToolReply {
        match self.execute_with_deadline(turn, grant, action, None) {
            Ok(reply) => reply,
            Err(err) => ToolReply::error(format!("{err:#}")),
        }
    }

    pub fn perform_before(
        &self,
        turn: u64,
        grant: &Grant,
        action: Action,
        deadline: std::time::Instant,
    ) -> ToolReply {
        match self.execute_with_deadline(turn, grant, action, Some(deadline)) {
            Ok(reply) => reply,
            Err(err) => ToolReply::error(format!("{err:#}")),
        }
    }

    fn execute_with_deadline(
        &self,
        turn: u64,
        grant: &Grant,
        action: Action,
        deadline: Option<std::time::Instant>,
    ) -> Result<ToolReply> {
        if deadline.is_some_and(|cap| std::time::Instant::now() >= cap) {
            bail!("Tool call timed out before completing all steps.");
        }
        match action {
            // Opening an app and waiting touch no frame and send no input: run outside the lock.
            Action::OpenApp(bundle_id) => {
                grant.check()?;
                let window = open_app(&bundle_id, grant)?;
                grant.check()?;
                Ok(ToolReply::text(match window {
                    Some(win) => {
                        let mut meta = win.summary_json();
                        if let Some(obj) = meta.as_object_mut() {
                            obj.insert("bundleId".into(), json!(bundle_id));
                        }
                        meta.to_string()
                    }
                    None => json!({
                        "bundleId": bundle_id,
                        "note": "Opened app; no on-screen window yet. Use computer_ui (outline) or computer_windows."
                    })
                    .to_string(),
                }))
            }
            Action::Wait(duration) => {
                sleep_checked(duration, deadline, grant)?;
                Ok(ToolReply::text(format!(
                    "Waited {}ms.",
                    duration.as_millis()
                )))
            }
            Action::Batch(steps) => self.execute_batch(turn, grant, steps, deadline),
            other => {
                let mut state = self
                    .state
                    .lock()
                    .map_err(|_| anyhow::anyhow!("Computer Use worker failed."))?;
                grant.check()?;
                if deadline.is_some_and(|cap| std::time::Instant::now() >= cap) {
                    bail!("Tool call timed out before completing all steps.");
                }
                let reply = match other {
                    Action::Displays => screen::displays()?,
                    Action::Screenshot {
                        window: Some(window),
                        region,
                        max_size,
                        format,
                        ..
                    } => state
                        .frames
                        .capture_window(turn, window, region, max_size, format)?,
                    Action::Screenshot {
                        display,
                        region,
                        max_size,
                        format,
                        ..
                    } => state
                        .frames
                        .capture(turn, display, region, max_size, format)?,
                    Action::Windows(request) => windows::list(request.include_hidden, request.pid)?,
                    Action::Window(request) => request.perform(turn, &mut state.ui, grant)?,
                    Action::Ui(request) => request.perform(turn, &mut state.ui, grant)?,
                    Action::WaitUi(request) => {
                        request.perform(turn, &mut state.ui, grant, deadline)?
                    }
                    Action::Mouse(mouse) => {
                        grant.input(|held| mouse.perform(turn, &state.frames, held, grant))?;
                        ToolReply::text("Mouse action completed.")
                    }
                    Action::Key(chord) => {
                        grant.input(|held| chord.perform(held, grant))?;
                        ToolReply::text("Keyboard action completed.")
                    }
                    Action::Type(text) => {
                        grant.input(|held| input::type_text(&text, held, grant))?;
                        ToolReply::text("Text typed.")
                    }
                    Action::OpenApp(_) | Action::Wait(_) | Action::Batch(_) => {
                        unreachable!("handled before locking state")
                    }
                };
                grant.check()?;
                Ok(reply)
            }
        }
    }

    fn execute_batch(
        &self,
        turn: u64,
        grant: &Grant,
        steps: Vec<BatchStep>,
        call_deadline: Option<std::time::Instant>,
    ) -> Result<ToolReply> {
        let total = steps.len();
        let mut results = Vec::with_capacity(total);
        let mut last_image: Option<(String, Option<String>)> = None;
        // Stop before both MAX_BATCH_DURATION and the MCP bridge's CALL_TIMEOUT
        // (even after a long approval wait) so a timed-out batch never keeps acting.
        let own_deadline = std::time::Instant::now() + MAX_BATCH_DURATION;
        let batch_deadline = call_deadline.map_or(own_deadline, |cap| own_deadline.min(cap));
        for (idx, step) in steps.into_iter().enumerate() {
            let reply =
                match self.execute_with_deadline(turn, grant, step.action, Some(batch_deadline)) {
                    Ok(reply) => reply,
                    Err(err) => {
                        // Never leave a modifier or mouse button stuck down when a batch aborts mid-sequence.
                        grant.release_input();
                        return Err(err).with_context(|| {
                            format!("Step {}/{total} ({}) failed", idx + 1, step.tool)
                        });
                    }
                };
            if let Some(image) = reply.image {
                last_image = Some((image, reply.image_mime));
            }
            let value = serde_json::from_str::<Value>(&reply.text)
                .unwrap_or_else(|_| Value::String(reply.text));
            results.push(json!({
                "step": idx + 1,
                "tool": step.tool,
                "result": value,
            }));
        }
        let summary = json!({
            "completed": total,
            "results": results,
        })
        .to_string();
        Ok(match last_image {
            Some((image, mime)) => {
                ToolReply::image(summary, image, mime.unwrap_or_else(|| "image/jpeg".into()))
            }
            None => ToolReply::text(summary),
        })
    }
}

/// Hard wall-clock cap for a single `computer_batch` call (safely below
/// `mcp::bridge::CALL_TIMEOUT` of 90s).
const MAX_BATCH_DURATION: std::time::Duration = std::time::Duration::from_secs(60);

fn sleep_checked(
    duration: std::time::Duration,
    batch_deadline: Option<std::time::Instant>,
    grant: &Grant,
) -> Result<()> {
    let target = std::time::Instant::now() + duration;
    let deadline = batch_deadline.map_or(target, |cap| target.min(cap));
    loop {
        grant.check()?;
        let now = std::time::Instant::now();
        if now >= deadline {
            if batch_deadline.is_some_and(|cap| now >= cap && cap < target) {
                bail!("Batch timed out during wait.");
            }
            return Ok(());
        }
        std::thread::sleep((deadline - now).min(std::time::Duration::from_millis(50)));
    }
}

/// How long `open -b` may take before the call gives up on it.
const OPEN_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(15);

fn running_app_pid(bundle_id: &str) -> Option<i32> {
    objc::rc::autoreleasepool(|| unsafe {
        let cls = Class::get("NSRunningApplication")?;
        let c_bid = std::ffi::CString::new(bundle_id).ok()?;
        let bid: *mut Object = msg_send![class!(NSString), stringWithUTF8String: c_bid.as_ptr()];
        let apps: *mut Object = msg_send![cls, runningApplicationsWithBundleIdentifier: bid];
        let count: usize = msg_send![apps, count];
        if count == 0 {
            return None;
        }
        let app: *mut Object = msg_send![apps, objectAtIndex: 0usize];
        let pid: i32 = msg_send![app, processIdentifier];
        (pid > 0).then_some(pid)
    })
}

/// Fast path: activate an already-running app that has a window via AppKit
/// (~2–5 ms) instead of spawning `/usr/bin/open -b`.
fn try_activate_running(bundle_id: &str) -> Option<i32> {
    objc::rc::autoreleasepool(|| unsafe {
        let cls = Class::get("NSRunningApplication")?;
        let c_bid = std::ffi::CString::new(bundle_id).ok()?;
        let bid: *mut Object = msg_send![class!(NSString), stringWithUTF8String: c_bid.as_ptr()];
        let apps: *mut Object = msg_send![cls, runningApplicationsWithBundleIdentifier: bid];
        let count: usize = msg_send![apps, count];
        if count == 0 {
            return None;
        }
        let app: *mut Object = msg_send![apps, objectAtIndex: 0usize];
        let pid: i32 = msg_send![app, processIdentifier];
        if pid <= 0 || !windows::has_any_window(pid) {
            return None;
        }
        let _: BOOL = msg_send![app, unhide];
        // NSApplicationActivateIgnoringOtherApps = 1 << 1
        let ok: BOOL = msg_send![app, activateWithOptions: 2usize];
        (ok != NO).then_some(pid)
    })
}

fn open_app(bundle_id: &str, grant: &Grant) -> Result<Option<windows::Window>> {
    let pid = if let Some(pid) = try_activate_running(bundle_id) {
        Some(pid)
    } else {
        let mut child = bencode_core::platform::command("/usr/bin/open")
            .args(["-b", bundle_id])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .context("Could not open the app.")?;
        let deadline = std::time::Instant::now() + OPEN_TIMEOUT;
        let stop_child = |child: &mut std::process::Child| {
            if let Err(err) = child.kill() {
                log::warn!("Computer Use: could not stop a stuck open: {err}");
            }
            if let Err(err) = child.wait() {
                log::warn!("Computer Use: could not reap a stuck open: {err}");
            }
        };
        let status = loop {
            if let Some(status) = child.try_wait().context("Could not open the app.")? {
                break status;
            }
            if let Err(err) = grant.check() {
                stop_child(&mut child);
                return Err(err);
            }
            if std::time::Instant::now() >= deadline {
                stop_child(&mut child);
                bail!(
                    "macOS did not open {bundle_id} in time. Take a screenshot: it may be asking for confirmation."
                );
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        };
        if !status.success() {
            bail!(
                "Could not open {bundle_id}. Check the bundle ID and whether the application is installed."
            );
        }
        running_app_pid(bundle_id)
    };

    // Poll briefly for the app's frontmost window so the caller gets windowId
    // directly without an extra computer_windows turn.
    let window_deadline = std::time::Instant::now() + std::time::Duration::from_millis(400);
    loop {
        grant.check()?;
        let pid = pid.or_else(|| running_app_pid(bundle_id));
        if let Some(pid) = pid
            && let Some(win) = windows::frontmost_for_pid(pid)
        {
            return Ok(Some(win));
        }
        if std::time::Instant::now() >= window_deadline {
            return Ok(None);
        }
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
}

pub fn request_screen_permission() {
    screen::request_permission();
}

/// The Accessibility grant covers both the Accessibility API (windows and
/// controls) and posting input; macOS tracks them as separate services, so
/// ask for each, one prompt at a time: event posting once the API is trusted.
pub fn request_input_permission() {
    if ax::request_permission() {
        input::request_permission();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mcp_requires_a_turn_credential_and_revocation_stops_queued_actions() {
        let server = DesktopServer {
            socket: Path::new("/unused.sock"),
            turn: "",
        };
        assert!(
            server
                .tools()
                .as_array()
                .unwrap()
                .iter()
                .any(|tool| { tool["name"] == "computer_screenshot" })
        );
        assert!(!server.call("computer_displays", &json!({})).ok);

        // What waits on the approval is replayed only if focus cannot misdirect it.
        let parse = |tool, args| Action::parse(tool, args).unwrap();
        assert!(!parse("computer_displays", json!({})).follows_focus());
        assert!(!parse("computer_displays", json!({})).captures_screen());
        assert!(!parse("computer_screenshot", json!({})).follows_focus());
        assert!(parse("computer_screenshot", json!({})).captures_screen());
        assert!(
            Action::parse("computer_screenshot", json!({"region": [10, 20, 300, 200]})).is_ok()
        );
        assert!(Action::parse("computer_screenshot", json!({"region": [10, 20, 0, 200]})).is_err());
        assert!(
            Action::parse(
                "computer_ui",
                json!({"action": "control", "query": "Save", "verb": "press"})
            )
            .is_ok()
        );
        assert!(
            Action::parse("computer_ui", json!({"action": "control", "verb": "press"})).is_err()
        );
        assert!(
            Action::parse(
                "computer_batch",
                json!({"steps": [{"tool": "wait_ui", "args": {"query": "Save", "timeoutMs": 1500}}]})
            )
            .is_ok()
        );
        assert!(
            Action::parse(
                "computer_batch",
                json!({"steps": [{"tool": "wait_ui", "args": {}}]})
            )
            .is_err()
        );
        assert!(
            !parse(
                "computer_open_app",
                json!({"bundleId": "com.apple.calculator"})
            )
            .follows_focus()
        );
        // Apple's own Image Capture uses an underscore in its bundle ID.
        assert!(
            Action::parse(
                "computer_open_app",
                json!({"bundleId": "com.apple.Image_Capture"})
            )
            .is_ok()
        );
        assert!(parse("computer_type", json!({"text": "hi"})).follows_focus());
        assert!(parse("computer_key", json!({"key": "Return"})).follows_focus());
        // Read-only outline skips BenCode itself, so it is safe to replay right after approval.
        assert!(!parse("computer_ui", json!({"action": "outline"})).follows_focus());
        assert!(!parse("computer_ui", json!({"windowId": 5, "action": "outline"})).follows_focus());
        assert!(
            parse(
                "computer_ui",
                json!({"action": "control", "element": "0:abc", "verb": "press"})
            )
            .follows_focus()
        );
        assert!(
            parse(
                "computer_ui",
                json!({"windowId": 5, "action": "control", "element": "0:abc", "verb": "click"})
            )
            .follows_focus()
        );
        assert!(
            !parse(
                "computer_ui",
                json!({"windowId": 5, "action": "control", "element": "0:abc", "verb": "press"})
            )
            .follows_focus()
        );

        let grant = Grant::default();
        grant.revoke();
        let reply = Desktop::default().perform(1, &grant, Action::Displays);
        assert!(!reply.ok);
        assert!(reply.text.contains("access has ended"));

        let srv = DesktopServer {
            socket: Path::new("/nonexistent"),
            turn: "",
        };
        let bytes = server::schema_bytes(&srv.tools());
        assert!(
            bytes <= 3_200,
            "Computer Use MCP schemas grew to {bytes} bytes (budget: 3200)"
        );
    }

    #[test]
    fn batch_validates_steps_wait_limits_and_focus_tracking() {
        let ok = Action::parse(
            "computer_batch",
            json!({
                "steps": [
                    {"tool": "open_app", "args": {"bundleId": "com.apple.calculator"}},
                    {"tool": "wait", "args": {"ms": 200}},
                    {"tool": "ui", "args": {"action": "outline"}},
                    {"tool": "displays"},
                    {"tool": "computer_screenshot", "args": {"format": "png", "maxSize": 1000}}
                ]
            }),
        )
        .unwrap();
        assert!(!ok.follows_focus());

        let focused = Action::parse(
            "computer_batch",
            json!({
                "steps": [
                    {"tool": "wait", "args": {"ms": 100}},
                    {"tool": "type", "args": {"text": "hello"}},
                    {"tool": "key", "args": {"key": "Return"}}
                ]
            }),
        )
        .unwrap();
        assert!(focused.follows_focus());

        // Reject empty, nested, invalid wait, and excessive total wait.
        assert!(Action::parse("computer_batch", json!({"steps": []})).is_err());
        assert!(
            Action::parse(
                "computer_batch",
                json!({"steps": [{"tool": "batch", "args": {"steps": []}}]})
            )
            .is_err()
        );
        assert!(
            Action::parse(
                "computer_batch",
                json!({"steps": [{"tool": "wait", "args": {"ms": 10}}]})
            )
            .is_err()
        );
        assert!(
            Action::parse(
                "computer_batch",
                json!({
                    "steps": [
                        {"tool": "wait", "args": {"ms": 5000}},
                        {"tool": "wait", "args": {"ms": 5000}},
                        {"tool": "wait", "args": {"ms": 5000}},
                        {"tool": "wait", "args": {"ms": 1000}}
                    ]
                })
            )
            .is_err()
        );
        // wait_ui timeouts count toward the same 15s total batch wait budget.
        assert!(
            Action::parse(
                "computer_batch",
                json!({
                    "steps": [
                        {"tool": "wait_ui", "args": {"query": "Save", "timeoutMs": 10000}},
                        {"tool": "wait_ui", "args": {"query": "Done", "timeoutMs": 6000}}
                    ]
                })
            )
            .is_err()
        );
        assert!(
            Action::parse(
                "computer_batch",
                json!({
                    "steps": [
                        {"tool": "wait", "args": {"ms": 5000}},
                        {"tool": "wait_ui", "args": {"query": "Save", "timeoutMs": 10000}}
                    ]
                })
            )
            .is_ok()
        );
    }

    #[test]
    fn batch_runs_waits_and_stops_immediately_when_revoked() {
        let grant = Grant::default();
        let action = Action::parse(
            "computer_batch",
            json!({"steps": [{"tool": "wait", "args": {"ms": 60}}]}),
        )
        .unwrap();
        let reply = Desktop::default().perform(1, &grant, action);
        assert!(reply.ok, "{}", reply.text);
        let parsed: Value = serde_json::from_str(&reply.text).unwrap();
        assert_eq!(parsed["completed"], 1);

        grant.revoke();
        let action = Action::parse(
            "computer_batch",
            json!({"steps": [{"tool": "wait", "args": {"ms": 5000}}]}),
        )
        .unwrap();
        let start = std::time::Instant::now();
        let reply = Desktop::default().perform(1, &grant, action);
        assert!(!reply.ok);
        assert!(start.elapsed() < std::time::Duration::from_millis(200));

        // An expired call deadline (e.g. after a long approval wait) aborts immediately.
        let fresh_grant = Grant::default();
        let action = Action::parse(
            "computer_batch",
            json!({"steps": [{"tool": "wait", "args": {"ms": 5000}}]}),
        )
        .unwrap();
        let expired = std::time::Instant::now() - std::time::Duration::from_millis(1);
        let start = std::time::Instant::now();
        let reply = Desktop::default().perform_before(1, &fresh_grant, action, expired);
        assert!(!reply.ok);
        assert!(reply.text.contains("timed out"), "{}", reply.text);
        assert!(start.elapsed() < std::time::Duration::from_millis(200));
    }
}
