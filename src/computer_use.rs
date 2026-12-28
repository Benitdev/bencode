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
use std::time::{Duration, Instant};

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
         1. Prefer computer_ui Accessibility and keyboard shortcuts. action='outline' returns lines like `e3* Button \"Save\" [x,y,w,h]` (* focused). Filter with query/interactiveOnly. Pass since=last snapshotId with the same windowId and filters for changed rows and removed refs. Without a since marker the result replaces the previous outline.\n\
         2. Use action='control' with element='e3' or unique query='Save' and verb='press'/'setText'/'focus'/'click'/'doubleClick'.\n\
         3. computer_batch runs {tool,args} steps like open_app -> wait_ui -> ui -> type -> key -> wait_ui. wait_ui takes app (its name, not a window title), windowId or query, and timeoutMs. After a step that opens a window, add newWindow=true or it may match the old one. It skips disabled controls by default. Optional query conditions are enabled, focused, visible (in window bounds), valueEquals, or disappeared. On failure check completed results and the failed step before retrying. Partial input may have landed.\n\
         4. computer_open_app opens/focuses by bundle ID. Pass windowId to key/type to require that foreground window. Input stops if focus changes during typing. After a window change, wait_ui with app, windowId or newWindow before more keys. Keys for a window also reach its open sheet or popover once an outline or wait_ui has listed a control in it.\n\
         5. For visual inspection use computer_screenshot with windowId and optional region=[x,y,w,h] in desktop points, like the bounds from computer_windows. Mouse coordinates use screenshot pixels from the top left."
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
                "description": "Press/hold/release/repeat. windowId guards focus.",
                "inputSchema": {
                    "type": "object", "required": ["key"],
                    "properties": {
                        "windowId": { "type": "integer" },
                        "key": { "type": "string" },
                        "action": { "type": "string", "enum": ["press", "down", "up", "repeat"] }
                    }
                }
            },
            {
                "name": "computer_type",
                "description": "Type into focused control. windowId guards focus.",
                "inputSchema": {
                    "type": "object", "required": ["text"],
                    "properties": { "text": { "type": "string" }, "windowId": { "type": "integer" } }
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
                "description": "Accessibility outline (since=snapshotId for changes) or control.",
                "inputSchema": {
                    "type": "object", "required": ["action"],
                    "properties": {
                        "windowId": { "type": "integer" },
                        "action": { "type": "string", "enum": ["outline", "control"] },
                        "query": { "type": "string" },
                        "interactiveOnly": { "type": "boolean" },
                        "limit": { "type": "integer" },
                        "since": { "type": "integer" },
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
                "description": "Run 1-20 steps, including wait_ui. Stops on first error.",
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
            // A failed batch can still include the last successful screenshot.
            Ok(reply) => Reply {
                ok: reply.ok,
                text: reply.text,
                image: reply.image,
                image_mime: reply.image_mime,
            },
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
#[serde(rename_all = "camelCase")]
struct Key {
    window_id: Option<u32>,
    key: String,
    #[serde(default)]
    action: input::KeyAction,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Text {
    window_id: Option<u32>,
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
    Key(input::Chord, Option<u32>),
    Type(String, Option<u32>),
    OpenApp(String),
    Wait(std::time::Duration),
    Batch(Vec<BatchStep>),
}

impl Action {
    /// Whether the action goes to whatever is in front (or under the
    /// pointer) rather than to a display, window or element it names.
    pub fn follows_focus(&self) -> bool {
        match self {
            Self::Mouse(_) | Self::Key(..) | Self::Type(..) => true,
            Self::Ui(ui) => ui.follows_focus(),
            Self::Batch(steps) => steps.iter().any(|step| step.action.follows_focus()),
            _ => false,
        }
    }

    /// Whether this step can open a window that a later `newWindow` wait is
    /// for. Letting go of a key or moving the pointer only ends an earlier
    /// step, whose window may be on screen by then.
    fn may_open_window(&self) -> bool {
        match self {
            Self::OpenApp(_) | Self::Window(_) | Self::Type(..) => true,
            Self::Key(chord, _) => !chord.is_release(),
            Self::Mouse(mouse) => mouse.uses_button(),
            Self::Ui(ui) => !ui.is_outline(),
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
                let Key {
                    key,
                    action,
                    window_id,
                } = serde_json::from_value(args)?;
                Self::Key(input::Chord::parse(&key, action)?, window_id)
            }
            "computer_type" => {
                let Text { text, window_id } = serde_json::from_value::<Text>(args)?;
                if text.chars().count() > 4000
                    || text
                        .chars()
                        .any(|c| c.is_control() && !matches!(c, '\r' | '\n' | '\t'))
                {
                    bail!(
                        "Enter up to 4000 characters of text. Only tab and newline control characters are supported."
                    );
                }
                Self::Type(text, window_id)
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
        let mut steps: Vec<BatchStep> = Vec::with_capacity(raw_steps.len());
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
                    if wait_ui.new_window && !steps.iter().any(|step| step.action.may_open_window())
                    {
                        bail!(
                            "Step {} (wait_ui): newWindow needs an earlier step in this batch that opens the window.",
                            idx + 1
                        );
                    }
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
    /// On screen before the last batch step that could open a window.
    known_windows: Vec<u32>,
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

    /// The keys and mouse buttons held down by now.
    fn held(&self) -> std::sync::MutexGuard<'_, input::Held> {
        self.held
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Runs a call with what earlier calls hold down. Nobody would let go of
    /// what a failed call pressed, but what was down before stays down: an
    /// unexpected release of the mouse button drops whatever is being dragged.
    fn release_on_failure<T>(&self, call: impl FnOnce(&input::Held) -> Result<T>) -> Result<T> {
        let before = self.held().clone();
        let result = call(&before);
        if result.is_err() {
            self.held().release_since(&before);
        }
        // A concurrent revoke may have found the lock taken.
        if self.revoked.load(Ordering::Acquire) {
            self.release_input();
        }
        result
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

/// A macOS function that is deprecated or not documented. Linking to it would
/// keep BenCode from starting on a macOS without it.
fn system_function(name: &std::ffi::CStr) -> Option<*mut std::ffi::c_void> {
    // SAFETY: only searches the libraries that are already loaded.
    let found = unsafe { libc::dlsym(libc::RTLD_DEFAULT, name.as_ptr()) };
    (!found.is_null()).then_some(found)
}

/// A deadline belongs to one call, never to the entire desktop grant.
/// All steps and the loops within a step share this cancellation check.
#[derive(Clone, Copy)]
struct Call<'a> {
    grant: &'a Grant,
    deadline: Instant,
}

impl Call<'_> {
    fn limited(self, max: Duration) -> Self {
        Self {
            deadline: self.deadline.min(Instant::now() + max),
            ..self
        }
    }

    fn check(self) -> Result<()> {
        self.grant.check()?;
        if Instant::now() >= self.deadline {
            bail!("Computer Use call timed out.");
        }
        Ok(())
    }

    fn sleep(self, duration: Duration) -> Result<()> {
        let until = self.deadline.min(Instant::now() + duration);
        loop {
            self.check()?;
            let remaining = until.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return self.check();
            }
            std::thread::sleep(remaining.min(Duration::from_millis(50)));
        }
    }

    fn input<T>(self, action: impl FnOnce(&mut input::Held) -> Result<T>) -> Result<T> {
        let mut held = self
            .grant
            .held
            .lock()
            .map_err(|_| anyhow::anyhow!("Computer Use input worker failed."))?;
        let result = self.check().and_then(|()| action(&mut held));
        drop(held);
        // A concurrent revoke may have missed the lock just before drop.
        if self.grant.revoked.load(Ordering::Acquire) {
            self.grant.release_input();
        }
        result
    }
}

impl Desktop {
    #[cfg(test)]
    fn perform(&self, turn: u64, grant: &Grant, action: Action) -> ToolReply {
        self.perform_before(turn, grant, action, Instant::now() + MAX_BATCH_DURATION)
    }

    pub fn perform_before(
        &self,
        turn: u64,
        grant: &Grant,
        action: Action,
        deadline: Instant,
    ) -> ToolReply {
        let mut call = Call { grant, deadline };
        if matches!(action, Action::Batch(_)) {
            call = call.limited(MAX_BATCH_DURATION);
        }
        let result = self.execute(turn, call, action);
        // Never forward partial results or images after access was revoked.
        match grant.check().and(result) {
            Ok(reply) => reply,
            Err(err) => ToolReply::error(format!("{err:#}")),
        }
    }

    fn execute(&self, turn: u64, call: Call<'_>, action: Action) -> Result<ToolReply> {
        // A focus change or held key from a second call must not land between
        // the steps of a batch. Cancellation stays independent of this lock.
        let mut state = loop {
            call.check()?;
            match self.state.try_lock() {
                Ok(state) => break state,
                Err(std::sync::TryLockError::Poisoned(_)) => bail!("Computer Use worker failed."),
                Err(std::sync::TryLockError::WouldBlock) => {
                    call.sleep(Duration::from_millis(10))?
                }
            }
        };
        let mut focus = windows::KeyboardFocus::default();
        call.grant.release_on_failure(|held| match action {
            Action::Batch(steps) => state.execute_batch(turn, call, steps, &mut focus, held),
            other => state.execute_step(turn, call, other, &mut focus),
        })
    }
}

impl DesktopState {
    fn execute_step(
        &mut self,
        turn: u64,
        call: Call<'_>,
        action: Action,
        focus: &mut windows::KeyboardFocus,
    ) -> Result<ToolReply> {
        call.check()?;
        let reply = match action {
            Action::OpenApp(bundle_id) => {
                let opened = open_app(&bundle_id, call)?;
                match &opened.window {
                    Some(window) => focus.set_target(window),
                    None => focus.set_app(opened.pid),
                }
                ToolReply::text(opened.describe(&bundle_id).to_string())
            }
            Action::Wait(duration) => {
                call.sleep(duration)?;
                ToolReply::text(format!("Waited {}ms.", duration.as_millis()))
            }
            Action::Displays => screen::displays()?,
            Action::Screenshot {
                window: Some(window),
                region,
                max_size,
                format,
                ..
            } => self
                .frames
                .capture_window(turn, window, region, max_size, format, call)?,
            Action::Screenshot {
                display,
                region,
                max_size,
                format,
                ..
            } => self
                .frames
                .capture(turn, display, region, max_size, format, call)?,
            Action::Windows(request) => windows::list(request.include_hidden, request.pid)?,
            Action::Window(request) => request.perform(turn, &mut self.ui, call, focus)?,
            Action::Ui(request) => request.perform(turn, &mut self.ui, call, focus)?,
            Action::WaitUi(request) => {
                request.perform(turn, &mut self.ui, call, focus, &self.known_windows)?
            }
            Action::Mouse(mouse) => {
                ToolReply::text(call.input(|held| mouse.perform(turn, &self.frames, held, call))?)
            }
            Action::Key(chord, window_id) => {
                let guard = windows::KeyboardGuard::new(focus, window_id, turn, &self.ui, call);
                let done = call.input(|held| chord.perform(held, call, guard))?;
                focus.note_key();
                ToolReply::text(done)
            }
            Action::Type(text, window_id) => {
                let guard = windows::KeyboardGuard::new(focus, window_id, turn, &self.ui, call);
                call.input(|held| input::type_text(&text, held, call, guard))?;
                ToolReply::text("Text typed.")
            }
            Action::Batch(_) => unreachable!("nested batches rejected when parsing"),
        };
        call.check()?;
        Ok(reply)
    }

    fn note_windows_before(&mut self, action: &Action) -> Result<()> {
        if action.may_open_window() {
            self.known_windows = windows::visible_ids()?;
        }
        Ok(())
    }

    fn execute_batch(
        &mut self,
        turn: u64,
        call: Call<'_>,
        steps: Vec<BatchStep>,
        focus: &mut windows::KeyboardFocus,
        held: &input::Held,
    ) -> Result<ToolReply> {
        let mut results = Vec::with_capacity(steps.len());
        let mut reply = ToolReply::text("");
        let mut failed = None;
        for (idx, step) in steps.into_iter().enumerate() {
            let step_reply = match self
                .note_windows_before(&step.action)
                .and_then(|()| self.execute_step(turn, call, step.action, focus))
            {
                Ok(reply) => reply,
                Err(err) => {
                    call.grant.check()?;
                    reply.ok = false;
                    failed = Some(json!({
                        "step": idx + 1,
                        "tool": step.tool,
                        "error": format!("{err:#}"),
                    }));
                    break;
                }
            };
            if step_reply.image.is_some() {
                reply.image = step_reply.image;
                reply.image_mime = step_reply.image_mime;
            }
            let value = serde_json::from_str::<Value>(&step_reply.text)
                .unwrap_or_else(|_| Value::String(step_reply.text));
            results.push(json!({
                "step": idx + 1,
                "tool": step.tool,
                "result": value,
            }));
        }
        let mut summary = json!({ "completed": results.len(), "results": results });
        if let Some(failed) = failed {
            summary["failed"] = failed;
            // The steps that would have let go of them no longer run.
            if call.grant.held().release_since(held) {
                summary["released"] =
                    json!("The keys and mouse buttons this batch was holding down.");
            }
        }
        reply.text = summary.to_string();
        Ok(reply)
    }
}

const MAX_BATCH_DURATION: Duration = Duration::from_secs(60);

/// How long `open -b` may take before the call gives up on it.
const OPEN_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(15);
/// How long an app may take to show a window, and then to become active.
const APP_SETTLE: Duration = Duration::from_millis(400);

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
fn try_activate_running(bundle_id: &str, call: Call<'_>) -> Option<i32> {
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
        call.check().ok()?;
        let _: BOOL = msg_send![app, unhide];
        call.check().ok()?;
        // NSApplicationActivateIgnoringOtherApps = 1 << 1
        let ok: BOOL = msg_send![app, activateWithOptions: 2usize];
        (ok != NO).then_some(pid)
    })
}

/// An app that was asked to open, as far as macOS has reported it by now.
struct OpenedApp {
    pid: Option<i32>,
    window: Option<windows::Window>,
    /// Keys go to this app.
    active: bool,
}

impl OpenedApp {
    fn look(pid: Option<i32>) -> Self {
        Self {
            pid,
            window: pid.and_then(windows::frontmost_for_pid),
            active: pid.is_some_and(windows::has_keyboard),
        }
    }

    fn is_ready(&self) -> bool {
        self.window.is_some() && self.active
    }

    fn describe(&self, bundle_id: &str) -> Value {
        let mut meta = match &self.window {
            Some(window) => window.summary_json(),
            None => json!({
                "note": "Opened app. No on-screen window yet. Wait for its window before typing."
            }),
        };
        meta["bundleId"] = json!(bundle_id);
        if self.window.is_some() && !self.active {
            meta["note"] = json!(
                "Keys do not reach this app yet. Focus the window with computer_window before typing."
            );
        }
        meta
    }
}

/// Opens an app and waits a moment, so that the caller gets its windowId
/// without an extra computer_windows turn and can type right away.
fn open_app(bundle_id: &str, call: Call<'_>) -> Result<OpenedApp> {
    if let Some(pid) = try_activate_running(bundle_id, call) {
        let opened = until_ready(call, || OpenedApp::look(Some(pid)))?;
        if opened.is_ready() {
            return Ok(opened);
        }
        // Since macOS 14 an app in the background may ask in vain, and an app
        // whose windows are all closed looks as if it still had one. Opening
        // it as the Finder does helps with both.
    }
    call.check()?;
    run_open(bundle_id, call)?;
    until_ready(call, || OpenedApp::look(running_app_pid(bundle_id)))
}

fn until_ready(call: Call<'_>, mut look: impl FnMut() -> OpenedApp) -> Result<OpenedApp> {
    let mut deadline = Instant::now() + APP_SETTLE;
    let mut shown = false;
    loop {
        call.check()?;
        let opened = look();
        if opened.window.is_some() && !shown {
            shown = true;
            deadline = Instant::now() + APP_SETTLE;
        }
        if opened.is_ready() || Instant::now() >= deadline {
            return Ok(opened);
        }
        call.sleep(Duration::from_millis(25))?;
    }
}

fn run_open(bundle_id: &str, call: Call<'_>) -> Result<()> {
    let mut child = std::process::Command::new("/usr/bin/open")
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
        if let Err(err) = call.check() {
            stop_child(&mut child);
            return Err(err);
        }
        if std::time::Instant::now() >= deadline {
            stop_child(&mut child);
            bail!(
                "macOS did not open {bundle_id} in time. Take a screenshot: it may be asking for confirmation."
            );
        }
        std::thread::sleep(
            call.deadline
                .saturating_duration_since(Instant::now())
                .min(Duration::from_millis(20)),
        );
    };
    if !status.success() {
        bail!(
            "Could not open {bundle_id}. Check the bundle ID and whether the application is installed."
        );
    }
    Ok(())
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

    /// Without them nothing fails outright. Windows that share a frame just
    /// cannot be told apart again, and keys may go to a launcher.
    #[test]
    fn macos_still_has_the_functions_it_does_not_document() {
        for name in [
            c"_AXUIElementGetWindow",
            c"CPSGetKeyFocusProcess",
            c"GetProcessPID",
        ] {
            assert!(system_function(name).is_some(), "{name:?} is gone");
        }
        assert!(system_function(c"NoSuchFunction").is_none());
    }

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
    fn new_window_waits_need_an_earlier_step_that_can_open_one() {
        let parses =
            |steps: Value| Action::parse("computer_batch", json!({ "steps": steps })).is_ok();
        let wait = json!({"tool": "wait_ui", "args": {"newWindow": true}});
        for opens in [
            json!({"tool": "key", "args": {"key": "Cmd+N"}}),
            json!({"tool": "open_app", "args": {"bundleId": "com.apple.TextEdit"}}),
            json!({"tool": "mouse", "args": {"action": "click", "screenshotId": 1, "x": 4, "y": 5}}),
            json!({"tool": "ui", "args": {"action": "control", "query": "New", "verb": "press"}}),
        ] {
            assert!(parses(json!([opens, wait])), "{opens}");
        }
        for opens_nothing in [
            json!({"tool": "key", "args": {"key": "Cmd", "action": "up"}}),
            json!({"tool": "mouse", "args": {"action": "move", "screenshotId": 1, "x": 4, "y": 5}}),
            json!({"tool": "ui", "args": {"action": "outline"}}),
            json!({"tool": "wait", "args": {"ms": 100}}),
        ] {
            assert!(!parses(json!([opens_nothing, wait])), "{opens_nothing}");
        }
        assert!(!parses(json!([wait])));
    }

    #[test]
    fn opening_an_app_waits_until_keys_reach_its_window() {
        let grant = Grant::default();
        let call = Call {
            grant: &grant,
            deadline: Instant::now() + Duration::from_secs(10),
        };
        let look = |shown: bool, active| OpenedApp {
            pid: Some(9),
            window: shown.then(|| windows::Window {
                id: 7,
                pid: 9,
                bounds: CGRect::default(),
                app: "Notes".into(),
                title: String::new(),
                on_screen: true,
                alpha: 1.0,
                modal: false,
            }),
            active,
        };
        // Its window takes a while, and then the app itself as well.
        let start = Instant::now();
        let opened = until_ready(call, || {
            let elapsed = start.elapsed();
            look(elapsed > APP_SETTLE / 2, elapsed > APP_SETTLE * 5 / 4)
        })
        .unwrap();
        assert!(opened.is_ready());
        assert!(opened.describe("com.apple.Notes").get("note").is_none());

        let note = |opened: OpenedApp| {
            let reply = opened.describe("com.apple.Notes");
            assert_eq!(reply["bundleId"], "com.apple.Notes");
            (
                reply["windowId"].as_u64(),
                reply["note"].as_str().unwrap().to_owned(),
            )
        };
        let (window, text) = note(until_ready(call, || look(true, false)).unwrap());
        assert_eq!(window, Some(7));
        assert!(text.contains("do not reach"), "{text}");
        let (window, text) = note(until_ready(call, || look(false, true)).unwrap());
        assert_eq!(window, None);
        assert!(text.contains("No on-screen window"), "{text}");
    }

    #[test]
    fn failed_batch_keeps_completed_steps_and_stops_before_later_steps() {
        let grant = Grant::default();
        let desktop = Desktop::default();
        // Use a wait that cannot finish within the remaining budget.
        let action = Action::Batch(vec![
            BatchStep {
                tool: "wait".into(),
                action: Action::Wait(Duration::ZERO),
            },
            BatchStep {
                tool: "wait".into(),
                action: Action::Wait(Duration::from_secs(5)),
            },
            BatchStep {
                tool: "wait".into(),
                action: Action::Wait(Duration::ZERO),
            },
        ]);
        let reply = desktop.perform_before(
            1,
            &grant,
            action,
            Instant::now() + Duration::from_millis(50),
        );
        assert!(!reply.ok);
        let result: Value = serde_json::from_str(&reply.text).unwrap();
        assert_eq!(result["completed"], 1);
        assert_eq!(
            result["results"],
            json!([{"step":1,"tool":"wait","result":"Waited 0ms."}])
        );
        assert_eq!(result["failed"]["step"], 2);
        assert_eq!(result["failed"]["tool"], "wait");
        assert!(
            result["failed"]["error"]
                .as_str()
                .unwrap()
                .contains("timed out")
        );
        assert!(desktop.perform(1, &grant, Action::Wait(Duration::ZERO)).ok);
    }

    #[test]
    fn action_waiting_for_the_desktop_respects_its_own_deadline() {
        let grant = Grant::default();
        let desktop = Desktop::default();
        let _guard = desktop.state.lock().unwrap();
        let reply = desktop.perform_before(
            1,
            &grant,
            Action::Wait(Duration::ZERO),
            Instant::now() + Duration::from_millis(10),
        );
        assert!(!reply.ok);
        assert!(reply.text.contains("timed out"));
    }

    #[test]
    fn desktop_tools_accept_focus_and_snapshot_guards() {
        assert!(matches!(
            Action::parse("computer_key", json!({"key":"Return","windowId":41})),
            Ok(Action::Key(_, Some(41)))
        ));
        assert!(matches!(
            Action::parse("computer_type", json!({"text":"hello","windowId":41})),
            Ok(Action::Type(_, Some(41)))
        ));
        assert!(Action::parse("computer_ui", json!({"action":"outline","since":4})).is_ok());
        assert!(Action::parse("computer_ui", json!({"action":"outline","since":-1})).is_err());
        let server = DesktopServer {
            socket: Path::new("/unused.sock"),
            turn: "",
        };
        let tools = server.tools();
        assert_eq!(tools.as_array().unwrap().len(), 10);
        for (name, field) in [
            ("computer_ui", "since"),
            ("computer_key", "windowId"),
            ("computer_type", "windowId"),
        ] {
            let tool = tools
                .as_array()
                .unwrap()
                .iter()
                .find(|t| t["name"] == name)
                .unwrap();
            assert_eq!(tool["inputSchema"]["properties"][field]["type"], "integer");
        }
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
