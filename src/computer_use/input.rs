//! Quartz mouse and keyboard input on the logged-in macOS desktop.

use std::time::Duration;

use anyhow::{Result, anyhow, bail};
use core_graphics::event::{
    CGEvent, CGEventFlags as Flags, CGEventType as EventType, CGMouseButton, EventField, KeyCode,
    ScrollEventUnit,
};
use core_graphics::event_source::{CGEventSource, CGEventSourceStateID};
use core_graphics::geometry::CGPoint;
use serde::Deserialize;
use serde_json::Value;
use unicode_segmentation::UnicodeSegmentation as _;

use super::{Call, screen::Frames, windows::KeyboardGuard};

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGPreflightPostEventAccess() -> bool;
    fn CGRequestPostEventAccess() -> bool;
}

/// Asks for event posting unless BenCode already may post.
pub fn request_permission() {
    // SAFETY: checks, then prompts for, the calling app's event posting.
    if !unsafe { CGPreflightPostEventAccess() } {
        unsafe { CGRequestPostEventAccess() };
    }
}

fn event_source() -> Result<CGEventSource> {
    // SAFETY: checks permission without posting an event.
    if !unsafe { CGPreflightPostEventAccess() } {
        bail!(
            "Grant BenCode Accessibility access in macOS Privacy & Security. Use Settings → Integrations → Computer Use to request it, then retry."
        );
    }
    CGEventSource::new(CGEventSourceStateID::HIDSystemState)
        .map_err(|()| anyhow!("Could not initialize macOS input."))
}

#[cfg(not(test))]
fn post(event: &CGEvent) {
    event.post(core_graphics::event::CGEventTapLocation::HID);
}

#[derive(Clone, Copy, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
enum MouseButton {
    #[default]
    Left,
    Right,
    Middle,
}

impl MouseButton {
    fn events(self) -> (CGMouseButton, EventType, EventType, EventType) {
        match self {
            Self::Left => (
                CGMouseButton::Left,
                EventType::LeftMouseDown,
                EventType::LeftMouseUp,
                EventType::LeftMouseDragged,
            ),
            Self::Right => (
                CGMouseButton::Right,
                EventType::RightMouseDown,
                EventType::RightMouseUp,
                EventType::RightMouseDragged,
            ),
            Self::Middle => (
                CGMouseButton::Center,
                EventType::OtherMouseDown,
                EventType::OtherMouseUp,
                EventType::OtherMouseDragged,
            ),
        }
    }
}

/// Synthetic state belongs to the desktop grant. Physical input the user
/// was already holding is never included in this list.
#[derive(Clone, Default)]
pub struct Held {
    keys: Vec<u16>,
    buttons: Vec<MouseButton>,
    last_pointer: Option<CGPoint>,
}

impl Held {
    fn flags(&self, except: Option<u16>) -> Flags {
        self.keys
            .iter()
            .copied()
            .filter(|code| Some(*code) != except)
            .filter_map(modifier_flag)
            .fold(Flags::empty(), |all, flag| all | flag)
    }

    pub fn release_all(&mut self) {
        self.release_since(&Self::default());
    }

    /// Lets go of what was pressed after `before`, and tells whether there
    /// was anything.
    pub fn release_since(&mut self, before: &Self) -> bool {
        let mut buttons = self.buttons.clone();
        buttons.retain(|button| !before.buttons.contains(button));
        let mut keys = self.keys.clone();
        keys.retain(|code| !before.keys.contains(code));
        if buttons.is_empty() && keys.is_empty() {
            return false;
        }
        let Ok(source) = CGEventSource::new(CGEventSourceStateID::HIDSystemState) else {
            log::error!("Could not release Computer Use input: Quartz event source unavailable");
            return false;
        };
        let position = pointer(&source).ok().or(self.last_pointer);
        let flags = self.flags(None);
        for button in buttons.into_iter().rev() {
            self.buttons.retain(|held| *held != button);
            let Some(position) = position else {
                continue;
            };
            let (_, _, up, _) = button.events();
            match mouse_event(&source, button, up, position, 1, flags) {
                Ok(event) => post(&event),
                Err(err) => log::error!("Could not release Computer Use mouse button: {err:#}"),
            }
        }
        for code in keys.into_iter().rev() {
            self.keys.retain(|held| *held != code);
            match keyboard_event(&source, code, false, self.flags(None), None) {
                Ok(event) => post(&event),
                Err(err) => log::error!("Could not release Computer Use key: {err:#}"),
            }
        }
        if self.buttons.is_empty() {
            self.last_pointer = None;
        }
        true
    }
}

fn mouse_event(
    source: &CGEventSource,
    button: MouseButton,
    event_type: EventType,
    position: CGPoint,
    count: i64,
    flags: Flags,
) -> Result<CGEvent> {
    let event = CGEvent::new_mouse_event(source.clone(), event_type, position, button.events().0)
        .map_err(|()| anyhow!("Could not create a macOS mouse event."))?;
    event.set_flags(flags);
    event.set_integer_value_field(EventField::MOUSE_EVENT_CLICK_STATE, count);
    Ok(event)
}

fn pointer(source: &CGEventSource) -> Result<CGPoint> {
    CGEvent::new(source.clone())
        .map(|event| event.location())
        .map_err(|()| anyhow!("Could not read the current pointer position."))
}

#[derive(Deserialize)]
#[serde(
    tag = "action",
    rename_all = "lowercase",
    rename_all_fields = "camelCase"
)]
enum MouseAction {
    Move,
    Click {
        #[serde(default)]
        button: MouseButton,
        count: Option<i64>,
    },
    Down {
        #[serde(default)]
        button: MouseButton,
    },
    Up {
        #[serde(default)]
        button: MouseButton,
    },
    Drag {
        #[serde(default)]
        button: MouseButton,
        to_screenshot_id: Option<u64>,
        to_x: f64,
        to_y: f64,
    },
    Scroll {
        #[serde(default)]
        delta_x: i32,
        #[serde(default)]
        delta_y: i32,
    },
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Mouse {
    screenshot_id: Option<u64>,
    x: Option<f64>,
    y: Option<f64>,
    #[serde(default)]
    modifiers: Vec<String>,
    #[serde(flatten)]
    action: MouseAction,
}

impl Mouse {
    pub fn uses_button(&self) -> bool {
        !matches!(self.action, MouseAction::Move | MouseAction::Scroll { .. })
    }

    pub fn parse(args: Value) -> Result<Self> {
        let mouse: Self = serde_json::from_value(args)?;
        match (mouse.screenshot_id, mouse.x, mouse.y) {
            (Some(_), Some(_), Some(_)) => {}
            (None, None, None) if matches!(mouse.action, MouseAction::Up { .. }) => {}
            _ => bail!("Supply screenshotId, x and y together. Only up can omit the position."),
        }
        match mouse.action {
            MouseAction::Click {
                count: Some(count), ..
            } if !(1..=3).contains(&count) => {
                bail!("Click count must be between 1 and 3.");
            }
            MouseAction::Scroll { delta_x, delta_y }
                if !(-2000..=2000).contains(&delta_x)
                    || !(-2000..=2000).contains(&delta_y)
                    || (delta_x == 0 && delta_y == 0) =>
            {
                bail!("Scroll needs a nonzero delta between -2000 and 2000.");
            }
            _ => {}
        }
        flags(mouse.modifiers.iter().map(String::as_str))?;
        Ok(mouse)
    }

    /// Returns what to tell the agent.
    pub(super) fn perform(
        self,
        turn: u64,
        frames: &Frames,
        held: &mut Held,
        call: Call<'_>,
    ) -> Result<&'static str> {
        const DONE: &str = "Mouse action completed.";
        if matches!(&self.action, MouseAction::Up { button } if !held.buttons.contains(button)) {
            return Ok("That mouse button was not held down, so nothing was released.");
        }
        let source = event_source()?;
        let position = match self.screenshot_id.zip(self.x.zip(self.y)) {
            Some((id, (x, y))) => frames.point(turn, id, x, y)?,
            None => pointer(&source)?,
        };
        let flags = flags(self.modifiers.iter().map(String::as_str))? | held.flags(None);
        let mouse =
            |button, kind, point, count| mouse_event(&source, button, kind, point, count, flags);
        let move_event = |where_to| match held.buttons.last().copied() {
            Some(button) => mouse(button, button.events().3, where_to, 1),
            None => mouse(MouseButton::Left, EventType::MouseMoved, where_to, 0),
        };

        let drag_target = match &self.action {
            MouseAction::Click { button, .. } => {
                check_button_free(&held.buttons, *button)?;
                None
            }
            MouseAction::Drag {
                button,
                to_screenshot_id,
                to_x,
                to_y,
            } => {
                check_button_free(&held.buttons, *button)?;
                let id = to_screenshot_id
                    .or(self.screenshot_id)
                    .expect("validated drag source");
                Some(frames.point(turn, id, *to_x, *to_y)?)
            }
            _ => None,
        };

        call.check()?;
        // Hover first when moving from elsewhere so tracking areas, menus and
        // web views register pointer entry; check the real system cursor so
        // physical mouse movement by the user never misdirects scrolls/clicks.
        let live_pointer = pointer(&source).ok();
        let already_there = live_pointer.is_some_and(|p| within_tolerance(p, position, 2.0));
        if held.buttons.is_empty()
            && !already_there
            && matches!(
                self.action,
                MouseAction::Click { .. } | MouseAction::Down { .. } | MouseAction::Drag { .. }
            )
        {
            post(&move_event(position)?);
            call.sleep(Duration::from_millis(15))?;
        }
        call.check()?;
        match self.action {
            MouseAction::Move => post(&move_event(position)?),
            MouseAction::Down { button } => {
                if !held.buttons.contains(&button) {
                    let event = mouse(button, button.events().1, position, 1)?;
                    call.check()?;
                    held.buttons.push(button);
                    post(&event);
                }
            }
            MouseAction::Up { button } => {
                post(&mouse(button, button.events().2, position, 1)?);
                held.buttons.retain(|held| *held != button);
            }
            MouseAction::Click { button, count } => {
                let (_, down, up, _) = button.events();
                let count = count.unwrap_or(1);
                for click in 1..=count {
                    call.check()?;
                    let press = mouse(button, down, position, click)?;
                    let release = mouse(button, up, position, click)?;
                    call.check()?;
                    post(&press);
                    post(&release);
                    if click < count {
                        call.sleep(Duration::from_millis(55))?;
                    }
                }
            }
            MouseAction::Drag { button, .. } => {
                let target = drag_target.expect("validated drag target");
                drag(position, target, button, mouse, call)?;
                held.last_pointer = Some(target);
                return Ok(DONE);
            }
            MouseAction::Scroll { delta_x, delta_y } => {
                // Quartz delivers scroll events at the exact current cursor, so
                // only skip moving when already on the exact requested point.
                let exact_there = live_pointer.is_some_and(|p| within_tolerance(p, position, 0.25));
                if !exact_there {
                    post(&move_event(position)?);
                    // Quartz puts the scroll event at the newly moved pointer.
                    call.sleep(Duration::from_millis(15))?;
                }
                let wheel = CGEvent::new_scroll_event(
                    source.clone(),
                    ScrollEventUnit::PIXEL,
                    2,
                    -delta_y,
                    -delta_x,
                    0,
                )
                .map_err(|()| anyhow!("Could not create a macOS scroll event."))?;
                wheel.set_flags(flags);
                call.check()?;
                post(&wheel);
            }
        }
        held.last_pointer = Some(position);
        Ok(DONE)
    }
}

pub fn click_point(position: CGPoint, count: i64, held: &mut Held, call: Call<'_>) -> Result<()> {
    if !(1..=3).contains(&count) {
        bail!("Click count must be between 1 and 3.");
    }
    check_button_free(&held.buttons, MouseButton::Left)?;
    let source = event_source()?;
    let flags = held.flags(None);
    call.check()?;
    let already_there = pointer(&source)
        .ok()
        .is_some_and(|p| within_tolerance(p, position, 2.0));
    if held.buttons.is_empty() && !already_there {
        post(&mouse_event(
            &source,
            MouseButton::Left,
            EventType::MouseMoved,
            position,
            0,
            flags,
        )?);
        call.sleep(Duration::from_millis(15))?;
    }
    let (_, down, up, _) = MouseButton::Left.events();
    for click in 1..=count {
        call.check()?;
        let press = mouse_event(&source, MouseButton::Left, down, position, click, flags)?;
        let release = mouse_event(&source, MouseButton::Left, up, position, click, flags)?;
        call.check()?;
        post(&press);
        post(&release);
        if click < count {
            call.sleep(Duration::from_millis(55))?;
        }
    }
    held.last_pointer = Some(position);
    Ok(())
}

fn within_tolerance(a: CGPoint, b: CGPoint, tol: f64) -> bool {
    (a.x - b.x).abs() <= tol && (a.y - b.y).abs() <= tol
}

fn check_button_free(buttons: &[MouseButton], button: MouseButton) -> Result<()> {
    if buttons.contains(&button) {
        bail!("That mouse button is already held. Use move and up to finish the gesture.");
    }
    Ok(())
}

fn drag(
    origin: CGPoint,
    target: CGPoint,
    button: MouseButton,
    mouse: impl Fn(MouseButton, EventType, CGPoint, i64) -> Result<CGEvent>,
    call: Call<'_>,
) -> Result<()> {
    let (_, down, up, dragged) = button.events();
    let press = mouse(button, down, origin, 1)?;
    let release = mouse(button, up, origin, 1)?;
    // Scale drag steps with distance (4–16 steps) so short drags finish quickly
    // while long drags stay smooth enough for drop targets to track.
    let distance = ((target.x - origin.x).powi(2) + (target.y - origin.y).powi(2)).sqrt();
    let step_count = (distance / 30.0).ceil().clamp(4.0, 16.0) as u32;
    let steps = (1..=step_count)
        .map(|step| {
            let progress = f64::from(step) / f64::from(step_count);
            let point = CGPoint::new(
                origin.x + (target.x - origin.x) * progress,
                origin.y + (target.y - origin.y) * progress,
            );
            Ok((
                mouse(button, dragged, point, 1)?,
                mouse(button, up, point, 1)?,
            ))
        })
        .collect::<Result<Vec<_>>>()?;
    call.check()?;
    post(&press);
    let mut last_release = &release;
    for (movement, release) in &steps {
        if call.check().is_err() {
            break;
        }
        post(movement);
        last_release = release;
        if call.sleep(Duration::from_millis(10)).is_err() {
            break;
        }
    }
    post(last_release);
    call.check()
}

#[derive(Clone, Copy, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum KeyAction {
    #[default]
    Press,
    Down,
    Up,
    Repeat,
}

pub struct Chord {
    code: u16,
    flags: Flags,
    action: KeyAction,
}

impl Chord {
    pub fn parse(key: &str, action: KeyAction) -> Result<Self> {
        if key.len() > 80 {
            bail!("A key combination must be at most 80 bytes.");
        }
        let (modifiers, key) = split_chord(key);
        let key = key.trim().to_ascii_lowercase();
        let code = key_code(&key)
            .ok_or_else(|| anyhow!("Unknown key {key:?}. Try Return, ArrowDown or Cmd+Space."))?;
        let flags = flags(
            modifiers
                .split('+')
                .map(str::trim)
                .filter(|_| !modifiers.is_empty()),
        )?;
        if action != KeyAction::Press && !flags.is_empty() {
            bail!("Hold, release and repeat take one key. Hold modifier keys separately.");
        }
        Ok(Self {
            code,
            flags,
            action,
        })
    }

    pub fn is_release(&self) -> bool {
        self.action == KeyAction::Up
    }

    /// A Command shortcut, or a modifier on its way to one. The app handles
    /// it in its menu, even without a window.
    fn is_shortcut(&self, flags: Flags) -> bool {
        flags.contains(Flags::CGEventFlagCommand) || modifier_flag(self.code).is_some()
    }

    /// Returns what to tell the agent.
    pub(super) fn perform(
        self,
        held: &mut Held,
        call: Call<'_>,
        mut guard: KeyboardGuard<'_>,
    ) -> Result<&'static str> {
        const DONE: &str = "Keyboard action completed.";
        let pressed = held.keys.contains(&self.code);
        if !pressed && self.action == KeyAction::Up {
            return Ok("That key was not held down, so nothing was released.");
        }
        if pressed && self.action == KeyAction::Down {
            return Ok(DONE);
        }
        if pressed && self.action == KeyAction::Press {
            bail!("This key is already held. Use repeat or release it before pressing it again.");
        }
        if self.action == KeyAction::Repeat && (!pressed || modifier_flag(self.code).is_some()) {
            bail!("Repeat needs a held non-modifier key.");
        }
        let source = event_source()?;
        let flags = held.flags(None) | self.flags;
        // Always permit releasing our own held keys after a focus change.
        if self.action != KeyAction::Up {
            guard.check(self.is_shortcut(flags))?;
        }
        call.check()?;
        match self.action {
            KeyAction::Press => key_press(&source, self.code, flags, None, call)?,
            KeyAction::Down => {
                let event = keyboard_event(&source, self.code, true, flags, None)?;
                call.check()?;
                held.keys.push(self.code);
                post(&event);
            }
            KeyAction::Up => {
                post(&keyboard_event(
                    &source,
                    self.code,
                    false,
                    held.flags(Some(self.code)),
                    None,
                )?);
                held.keys.retain(|code| *code != self.code);
            }
            KeyAction::Repeat => {
                let event = keyboard_event(&source, self.code, true, flags, None)?;
                event.set_integer_value_field(EventField::KEYBOARD_EVENT_AUTOREPEAT, 1);
                call.check()?;
                post(&event);
            }
        }
        Ok(DONE)
    }
}

/// The modifiers and the key of `Cmd+Shift+P`; the key may be `+`
/// itself (`+`, `Cmd++`).
fn split_chord(chord: &str) -> (&str, &str) {
    let chord = chord.trim();
    if chord == "+" {
        return ("", "+");
    }
    if let Some(modifiers) = chord.strip_suffix("++") {
        return (modifiers, "+");
    }
    chord.rsplit_once('+').unwrap_or(("", chord))
}

fn modifier_flag(code: u16) -> Option<Flags> {
    Some(match code {
        KeyCode::COMMAND | KeyCode::RIGHT_COMMAND => Flags::CGEventFlagCommand,
        KeyCode::SHIFT | KeyCode::RIGHT_SHIFT => Flags::CGEventFlagShift,
        KeyCode::OPTION | KeyCode::RIGHT_OPTION => Flags::CGEventFlagAlternate,
        KeyCode::CONTROL | KeyCode::RIGHT_CONTROL => Flags::CGEventFlagControl,
        KeyCode::FUNCTION => Flags::CGEventFlagSecondaryFn,
        _ => return None,
    })
}

fn flags<'a>(mut modifiers: impl Iterator<Item = &'a str>) -> Result<Flags> {
    modifiers.try_fold(Flags::empty(), |flags, modifier| {
        let flag = match modifier.to_ascii_lowercase().as_str() {
            "cmd" | "command" | "meta" => Flags::CGEventFlagCommand,
            "ctrl" | "control" => Flags::CGEventFlagControl,
            "opt" | "option" | "alt" => Flags::CGEventFlagAlternate,
            "shift" => Flags::CGEventFlagShift,
            "fn" => Flags::CGEventFlagSecondaryFn,
            _ => bail!("Unknown modifier {modifier:?}."),
        };
        if flags.contains(flag) {
            bail!("Duplicate modifier {modifier:?}.");
        }
        Ok(flags | flag)
    })
}

fn key_code(key: &str) -> Option<u16> {
    // ANSI virtual key codes (the physical keys, independent of input source).
    const ANSI: [&str; 52] = [
        "a", "s", "d", "f", "h", "g", "z", "x", "c", "v", "", "b", "q", "w", "e", "r", "y", "t",
        "1", "2", "3", "4", "6", "5", "=", "9", "7", "-", "8", "0", "]", "o", "u", "[", "i", "p",
        "", "l", "j", "'", "k", ";", "\\", ",", "/", "n", "m", ".", "", "", "`", "",
    ];
    const FUNCTION: [u16; 20] = [
        KeyCode::F1,
        KeyCode::F2,
        KeyCode::F3,
        KeyCode::F4,
        KeyCode::F5,
        KeyCode::F6,
        KeyCode::F7,
        KeyCode::F8,
        KeyCode::F9,
        KeyCode::F10,
        KeyCode::F11,
        KeyCode::F12,
        KeyCode::F13,
        KeyCode::F14,
        KeyCode::F15,
        KeyCode::F16,
        KeyCode::F17,
        KeyCode::F18,
        KeyCode::F19,
        KeyCode::F20,
    ];
    Some(match key {
        "cmd" | "command" | "meta" => KeyCode::COMMAND,
        "shift" => KeyCode::SHIFT,
        "alt" | "option" | "opt" => KeyCode::OPTION,
        "ctrl" | "control" => KeyCode::CONTROL,
        "fn" => KeyCode::FUNCTION,
        "rightcmd" | "rightcommand" => KeyCode::RIGHT_COMMAND,
        "rightshift" => KeyCode::RIGHT_SHIFT,
        "rightalt" | "rightoption" => KeyCode::RIGHT_OPTION,
        "rightctrl" | "rightcontrol" => KeyCode::RIGHT_CONTROL,
        "return" | "enter" => KeyCode::RETURN,
        "tab" => KeyCode::TAB,
        "space" => KeyCode::SPACE,
        "escape" | "esc" => KeyCode::ESCAPE,
        "delete" | "backspace" => KeyCode::DELETE,
        "forwarddelete" => KeyCode::FORWARD_DELETE,
        "home" => KeyCode::HOME,
        "end" => KeyCode::END,
        "pageup" => KeyCode::PAGE_UP,
        "pagedown" => KeyCode::PAGE_DOWN,
        "arrowleft" | "left" => KeyCode::LEFT_ARROW,
        "arrowright" | "right" => KeyCode::RIGHT_ARROW,
        "arrowup" | "up" => KeyCode::UP_ARROW,
        "arrowdown" | "down" => KeyCode::DOWN_ARROW,
        "equal" | "plus" | "+" => 0x18,
        "minus" => 0x1b,
        key if key.len() > 1 && key.starts_with('f') => {
            let n: usize = key[1..].parse().ok()?;
            *FUNCTION.get(n.checked_sub(1)?)?
        }
        key if key.len() == 1 => ANSI.iter().position(|candidate| *candidate == key)? as u16,
        _ => return None,
    })
}

fn keyboard_event(
    source: &CGEventSource,
    code: u16,
    down: bool,
    mut flags: Flags,
    text: Option<&str>,
) -> Result<CGEvent> {
    let event = CGEvent::new_keyboard_event(source.clone(), code, down)
        .map_err(|()| anyhow!("Could not create a macOS keyboard event."))?;
    if let Some(flag) = modifier_flag(code) {
        event.set_type(EventType::FlagsChanged);
        if down {
            flags |= flag;
        }
    }
    event.set_flags(flags);
    if let Some(text) = text {
        event.set_string(text);
    }
    Ok(event)
}

fn key_press(
    source: &CGEventSource,
    code: u16,
    flags: Flags,
    text: Option<&str>,
    call: Call<'_>,
) -> Result<()> {
    let down = keyboard_event(source, code, true, flags, text)?;
    // Unicode text lives only on key-down; attaching it to key-up is redundant.
    let up = keyboard_event(source, code, false, flags, None)?;
    call.check()?;
    post(&down);
    // Even cancellation during a shortcut must be followed by its key-up.
    let result = if text.is_none() || !flags.is_empty() {
        call.sleep(Duration::from_millis(8))
    } else {
        Ok(())
    };
    post(&up);
    result
}

pub fn type_text(
    text: &str,
    held: &Held,
    call: Call<'_>,
    mut guard: KeyboardGuard<'_>,
) -> Result<()> {
    if !held.keys.is_empty() {
        bail!("Release held keys before typing text. Use computer_key for modified keystrokes.");
    }
    let source = event_source()?;
    type_chunks(text, call, |code, text| {
        guard.check(false)?;
        key_press(&source, code, Flags::empty(), text, call)
    })
}

fn type_chunks(
    text: &str,
    call: Call<'_>,
    mut send: impl FnMut(u16, Option<&str>) -> Result<()>,
) -> Result<()> {
    let mut chunk = String::new();
    let mut units = 0;
    for grapheme in text.graphemes(true) {
        let special = match grapheme {
            "\r\n" | "\r" | "\n" => Some(KeyCode::RETURN),
            "\t" => Some(KeyCode::TAB),
            _ => None,
        };
        let size = grapheme.encode_utf16().count();
        if (special.is_some() || units + size > 20) && !chunk.is_empty() {
            call.check()?;
            send(0, Some(&chunk))?;
            chunk.clear();
            units = 0;
            call.sleep(Duration::from_millis(2))?;
        }
        if let Some(code) = special {
            call.check()?;
            send(code, None)?;
        } else if size > 20 {
            // A single extended grapheme may be longer than an event can carry.
            for ch in grapheme.chars() {
                call.check()?;
                send(0, Some(ch.encode_utf8(&mut [0; 4])))?;
            }
        } else {
            chunk.push_str(grapheme);
            units += size;
        }
    }
    if !chunk.is_empty() {
        call.check()?;
        send(0, Some(&chunk))?;
    }
    call.check()
}

/// No test may press a key or move the pointer of whoever runs it.
#[cfg(test)]
fn post(event: &CGEvent) {
    tests::POSTED.with_borrow_mut(|posted| posted.push(event.clone()));
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::sync::atomic::Ordering;
    use std::time::Instant;

    use super::*;
    use crate::computer_use::windows::KeyboardFocus;
    use crate::computer_use::{Action, BatchStep, Desktop, DesktopState, Grant, ax::UiCache};
    use serde_json::json;

    thread_local! {
        /// What this test would have sent to macOS.
        pub static POSTED: RefCell<Vec<CGEvent>> = const { RefCell::new(Vec::new()) };
    }

    /// The events since the last look, as type, key code and flags.
    fn posted() -> Vec<(u32, u16, Flags)> {
        POSTED
            .take()
            .iter()
            .map(|event| {
                let code = event.get_integer_value_field(EventField::KEYBOARD_EVENT_KEYCODE);
                (event.get_type() as u32, code as u16, event.get_flags())
            })
            .collect()
    }

    fn holding(keys: &[u16], buttons: &[MouseButton]) -> Held {
        Held {
            keys: keys.to_vec(),
            buttons: buttons.to_vec(),
            last_pointer: Some(CGPoint::new(10.0, 20.0)),
        }
    }

    #[test]
    fn releasing_leaves_down_what_was_held_before() {
        const F: u16 = 0x03;
        let before = holding(&[KeyCode::SHIFT], &[MouseButton::Left]);
        let mut held = holding(
            &[KeyCode::SHIFT, KeyCode::COMMAND, F],
            &[MouseButton::Left, MouseButton::Right],
        );
        assert!(held.release_since(&before));
        // The last thing pressed comes up first.
        let events = posted();
        let types = events.iter().map(|event| event.0).collect::<Vec<_>>();
        assert_eq!(
            types,
            [
                EventType::RightMouseUp as u32,
                EventType::KeyUp as u32,
                EventType::FlagsChanged as u32
            ]
        );
        assert_eq!((events[1].1, events[2].1), (F, KeyCode::COMMAND));
        assert!(events[1].2.contains(Flags::CGEventFlagCommand));
        assert!(!events[2].2.contains(Flags::CGEventFlagCommand));
        assert!(events[2].2.contains(Flags::CGEventFlagShift));
        assert!(held.keys == before.keys && held.buttons == before.buttons);
        assert!(!held.release_since(&before));
        assert!(posted().is_empty());

        // The end of the turn lets go of everything.
        held.release_all();
        assert_eq!(posted().len(), 2);
        assert!(held.keys.is_empty() && held.buttons.is_empty());
    }

    #[test]
    fn a_failed_call_lets_go_only_of_what_it_pressed() {
        let grant = Grant::default();
        let desktop = Desktop::default();
        let too_long = || Action::Wait(Duration::from_secs(5));
        let batch = || {
            vec![BatchStep {
                tool: "wait".into(),
                action: too_long(),
            }]
        };
        // An earlier call is in the middle of a drag.
        *grant.held() = holding(&[KeyCode::SHIFT], &[MouseButton::Left]);
        for action in [too_long(), Action::Batch(batch())] {
            let deadline = Instant::now() + Duration::from_millis(20);
            let reply = desktop.perform_before(1, &grant, action, deadline);
            assert!(!reply.ok);
            assert!(!reply.text.contains("released"), "{}", reply.text);
            assert!(posted().is_empty());
        }
        assert!(grant.held().keys == [KeyCode::SHIFT]);
        let error: Result<()> = grant.release_on_failure(|_| {
            grant.held().keys.push(KeyCode::COMMAND);
            bail!("timed out after pressing the key")
        });
        assert!(error.is_err());
        assert_eq!(posted().len(), 1);
        assert!(grant.held().keys == [KeyCode::SHIFT]);

        // Here an earlier step of the same batch pressed them.
        let call = Call {
            grant: &grant,
            deadline: Instant::now() + Duration::from_millis(20),
        };
        let reply = DesktopState::default()
            .execute_batch(
                1,
                call,
                batch(),
                &mut KeyboardFocus::default(),
                &Held::default(),
            )
            .unwrap();
        let summary: Value = serde_json::from_str(&reply.text).unwrap();
        assert!(summary["released"].is_string(), "{summary}");
        assert_eq!(posted().len(), 2);
        assert!(grant.held().keys.is_empty() && grant.held().buttons.is_empty());

        // Nothing stays down when the turn ends during a call.
        *grant.held() = holding(&[KeyCode::SHIFT], &[]);
        let ended = grant.release_on_failure(|_| {
            grant.revoked.store(true, Ordering::Release);
            grant.check()
        });
        assert!(ended.is_err());
        assert_eq!(posted().len(), 1);
        assert!(grant.held().keys.is_empty());
    }

    #[test]
    fn releasing_something_that_is_not_held_says_so() {
        let grant = Grant::default();
        let call = Call {
            grant: &grant,
            deadline: Instant::now() + Duration::from_secs(5),
        };
        let mut held = holding(&[KeyCode::COMMAND], &[MouseButton::Right]);
        let mouse_up = Mouse::parse(json!({"action": "up"})).unwrap();
        let reply = mouse_up.perform(1, &Frames::default(), &mut held, call);
        assert!(reply.unwrap().contains("was not held down"));
        let (cache, mut focus) = (UiCache::default(), KeyboardFocus::default());
        let mut key_up = |key| {
            let guard = KeyboardGuard::new(&mut focus, None, 1, &cache, call);
            let chord = Chord::parse(key, KeyAction::Up).unwrap();
            chord.perform(&mut held, call, guard)
        };
        assert!(key_up("Shift").unwrap().contains("was not held down"));
        assert!(posted().is_empty());
    }

    #[test]
    fn text_stops_mid_stream_at_deadline_or_revocation_without_posting_real_input() {
        for revoke in [false, true] {
            let grant = crate::computer_use::Grant::default();
            let call = Call {
                grant: &grant,
                deadline: std::time::Instant::now()
                    + Duration::from_millis(if revoke { 5000 } else { 40 }),
            };
            let mut chunks = 0;
            let error = type_chunks(&"a".repeat(2000), call, |_, chunk| {
                chunks += 1;
                assert_eq!(chunk.unwrap().len(), 20);
                if revoke {
                    grant.revoke();
                } else {
                    std::thread::sleep(
                        call.deadline
                            .saturating_duration_since(std::time::Instant::now()),
                    );
                }
                Ok(())
            })
            .unwrap_err();
            assert_eq!(chunks, 1);
            assert!(error.to_string().contains(if revoke {
                "access has ended"
            } else {
                "timed out"
            }));
        }
    }

    #[test]
    fn text_keeps_graphemes_and_handles_return_and_tab_in_order() {
        let grant = crate::computer_use::Grant::default();
        let call = Call {
            grant: &grant,
            deadline: std::time::Instant::now() + Duration::from_secs(3),
        };
        let mut chunks = Vec::new();
        let prefix = "a".repeat(19);
        type_chunks(
            &format!("{prefix}👩‍💻\r\n\tChào"),
            call,
            |key, text| {
                chunks.push((key, text.map(str::to_owned)));
                Ok(())
            },
        )
        .unwrap();
        assert_eq!(
            chunks,
            vec![
                (0, Some(prefix)),
                (0, Some("👩‍💻".into())),
                (KeyCode::RETURN, None),
                (KeyCode::TAB, None),
                (0, Some("Chào".into()))
            ]
        );
    }

    #[test]
    fn translates_key_chords_without_accepting_invalid_modifiers() {
        let chord = Chord::parse("Cmd+Shift+P", KeyAction::Press).unwrap();
        assert_eq!(chord.code, 0x23);
        assert_eq!(
            chord.flags,
            Flags::CGEventFlagCommand | Flags::CGEventFlagShift
        );
        assert_eq!(
            Chord::parse("F12", KeyAction::Press).unwrap().code,
            KeyCode::F12
        );
        assert!(Chord::parse("Cmd+Cmd+P", KeyAction::Press).is_err());
        let zoom = Chord::parse("Cmd++", KeyAction::Press).unwrap();
        assert_eq!((zoom.code, zoom.flags), (0x18, Flags::CGEventFlagCommand));
        let plus = Chord::parse("+", KeyAction::Press).unwrap();
        assert_eq!((plus.code, plus.flags), (0x18, Flags::empty()));
        assert!(Chord::parse("Fn+", KeyAction::Press).is_err());
    }

    #[test]
    fn only_command_combinations_and_modifiers_count_as_shortcuts() {
        let is_shortcut = |key, action, held| {
            let chord = Chord::parse(key, action).unwrap();
            chord.is_shortcut(chord.flags | held)
        };
        let command = Flags::CGEventFlagCommand;
        assert!(is_shortcut("Cmd+N", KeyAction::Press, Flags::empty()));
        assert!(is_shortcut("Cmd", KeyAction::Down, Flags::empty()));
        assert!(is_shortcut("n", KeyAction::Press, command));
        for key in ["Return", "Delete", "Shift+Tab", "n"] {
            assert!(!is_shortcut(key, KeyAction::Press, Flags::empty()));
        }
    }

    #[test]
    fn rejects_invalid_gestures_before_requesting_desktop_access() {
        assert!(
            Mouse::parse(json!({
                "action":"drag", "screenshotId":1, "x":4, "y":5, "toX":6, "toY":7
            }))
            .is_ok()
        );
        assert!(
            Mouse::parse(json!({
                "action":"click", "screenshotId":1, "x":4, "y":5, "count":4
            }))
            .is_err()
        );
        assert!(
            Mouse::parse(json!({
                "action":"scroll", "screenshotId":1, "x":4, "y":5
            }))
            .is_err()
        );
    }

    #[test]
    fn accepts_cross_display_drags_and_releasing_without_coordinates() {
        let drag = Mouse::parse(json!({
            "action": "drag", "screenshotId": 1, "x": 4, "y": 5,
            "toScreenshotId": 2, "toX": 40, "toY": 50
        }))
        .unwrap();
        assert!(matches!(
            drag.action,
            MouseAction::Drag {
                to_screenshot_id: Some(2),
                ..
            }
        ));
        assert!(Mouse::parse(json!({"action": "up", "button": "right"})).is_ok());
        assert!(Mouse::parse(json!({"action": "down", "button": "right"})).is_err());
    }

    #[test]
    fn held_modifiers_are_reflected_in_quartz_events_and_released_individually() {
        assert!(Chord::parse("Cmd+P", KeyAction::Down).is_err());
        assert_eq!(
            Chord::parse("Shift", KeyAction::Down).unwrap().code,
            KeyCode::SHIFT
        );
        let held = Held {
            keys: vec![KeyCode::SHIFT, KeyCode::RIGHT_SHIFT, KeyCode::COMMAND],
            ..Held::default()
        };
        let source = CGEventSource::new(CGEventSourceStateID::HIDSystemState).unwrap();
        let shift_up = keyboard_event(
            &source,
            KeyCode::SHIFT,
            false,
            held.flags(Some(KeyCode::SHIFT)),
            None,
        )
        .unwrap();
        assert!(matches!(shift_up.get_type(), EventType::FlagsChanged));
        assert!(shift_up.get_flags().contains(Flags::CGEventFlagShift));
        let command_up = keyboard_event(
            &source,
            KeyCode::COMMAND,
            false,
            held.flags(Some(KeyCode::COMMAND)),
            None,
        )
        .unwrap();
        assert!(!command_up.get_flags().contains(Flags::CGEventFlagCommand));

        // 1pt shift across a pane boundary fails scroll tolerance (0.25) even though
        // it sits within hover tolerance (2.0).
        let p = CGPoint::new(100.0, 200.0);
        let across_border = CGPoint::new(101.0, 200.0);
        assert!(within_tolerance(p, across_border, 2.0));
        assert!(!within_tolerance(p, across_border, 0.25));
        assert!(within_tolerance(p, p, 0.25));
    }
}
