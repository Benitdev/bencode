use std::borrow::Cow;

use gpui::Keystroke;

use crate::theme::Platform;

/// One keystroke in gpui key syntax, `secondary` read for `platform`: Command on the Mac, Control elsewhere.
pub fn keystroke(source: &str, platform: Platform) -> Keystroke {
    Keystroke::parse_with_os(source, platform.os())
        .unwrap_or_else(|error| panic!("bad keystroke {source:?}: {error}"))
}

/// Caps for one keystroke, modifiers first, in platform order.
pub fn keystroke_labels(stroke: &Keystroke, platform: Platform) -> Vec<String> {
    let m = &stroke.modifiers;
    let mac = platform == Platform::Mac;
    let super_key = if platform == Platform::Windows {
        "Win"
    } else {
        "Super"
    };
    let order: [(bool, &str, &str); 5] = [
        (m.control, "⌃", "Ctrl"),
        (m.alt, "⌥", "Alt"),
        (m.shift, "⇧", "Shift"),
        (m.platform, "⌘", super_key),
        (m.function, "fn", "Fn"),
    ];
    let mut labels: Vec<String> = order
        .iter()
        .filter(|(held, _, _)| *held)
        .map(|(_, mac_label, label)| if mac { *mac_label } else { *label }.to_string())
        .collect();
    labels.push(key_label(&stroke.key, platform));
    labels
}

/// Cap text for a gpui key name.
pub fn key_label(key: &str, platform: Platform) -> String {
    let mac = platform == Platform::Mac;
    let named = match key {
        "enter" => Some(if mac { "↩" } else { "Enter" }),
        "escape" => Some(if mac { "⎋" } else { "Esc" }),
        "tab" => Some(if mac { "⇥" } else { "Tab" }),
        "backspace" => Some(if mac { "⌫" } else { "Backspace" }),
        "delete" => Some(if mac { "⌦" } else { "Del" }),
        "space" => Some("Space"),
        "up" => Some("↑"),
        "down" => Some("↓"),
        "left" => Some("←"),
        "right" => Some("→"),
        "home" => Some("Home"),
        "end" => Some("End"),
        "pageup" => Some("PgUp"),
        "pagedown" => Some("PgDn"),
        _ => None,
    };
    match named {
        Some(label) => label.to_string(),
        None => key.to_uppercase(),
    }
}

/// Text that names Mac shortcuts with their glyphs (`Split Down (⇧⌘D)`,
/// `⌘-click`, `⌘↩ to commit`), as this OS spells them: unchanged on the
/// Mac, `Ctrl+Shift+D`, `Ctrl-click` and `Ctrl+Enter to commit` elsewhere,
/// where Command's shortcuts are Control's (`secondary-` bindings).
pub fn platform_text(text: &str) -> Cow<'_, str> {
    if cfg!(target_os = "macos") {
        Cow::Borrowed(text)
    } else {
        spelled_text(text)
    }
}

/// [`platform_text`] for a shared string, kept as it is when unchanged.
pub fn platform_shared(text: impl Into<gpui::SharedString>) -> gpui::SharedString {
    let text = text.into();
    match platform_text(&text) {
        Cow::Borrowed(_) => text,
        Cow::Owned(spelled) => spelled.into(),
    }
}

const MODIFIERS: [(char, &str); 4] = [('⌃', "Ctrl"), ('⌥', "Alt"), ('⇧', "Shift"), ('⌘', "Ctrl")];

/// Key glyphs and the names other platforms use.
fn key_name(glyph: char) -> Option<&'static str> {
    Some(match glyph {
        '↩' => "Enter",
        '⎋' => "Esc",
        '⇥' => "Tab",
        '⌫' => "Backspace",
        '⌦' => "Del",
        '↑' => "Up",
        '↓' => "Down",
        '←' => "Left",
        '→' => "Right",
        _ => return None,
    })
}

/// [`platform_text`] off the Mac.
fn spelled_text(text: &str) -> Cow<'_, str> {
    let is_glyph = |c: char| MODIFIERS.iter().any(|(m, _)| *m == c) || key_name(c).is_some();
    if !text.chars().any(is_glyph) {
        return Cow::Borrowed(text);
    }
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len() + 8);
    let mut i = 0;
    while i < chars.len() {
        let start = i;
        while i < chars.len() && MODIFIERS.iter().any(|(m, _)| *m == chars[i]) {
            i += 1;
        }
        if i == start {
            match key_name(chars[i]) {
                Some(name) => out.push_str(name),
                None => out.push(chars[i]),
            }
            i += 1;
            continue;
        }
        // Held modifiers, in Windows' order, each once.
        let held = &chars[start..i];
        let names: Vec<&str> = ["Ctrl", "Alt", "Shift"]
            .into_iter()
            .filter(|name| {
                MODIFIERS
                    .iter()
                    .any(|(glyph, of)| of == name && held.contains(glyph))
            })
            .collect();
        out.push_str(&names.join("+"));
        let word =
            chars.get(i) == Some(&'-') && chars.get(i + 1).is_some_and(|c| c.is_alphabetic());
        match chars.get(i) {
            // `⌘-click`: a modifier word, not a chord.
            Some(' ') | None => {}
            Some(_) if word => {}
            // `⌘Shift+F`, `⇧Enter`, `⌘K`, `⌘↩`.
            Some(&next) => {
                out.push('+');
                match key_name(next) {
                    Some(name) => {
                        out.push_str(name);
                        i += 1;
                    }
                    None => {
                        out.push(next.to_ascii_uppercase());
                        i += 1;
                    }
                }
            }
        }
    }
    Cow::Owned(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mac_glyph_shortcuts_are_spelled_elsewhere() {
        let cases = [
            ("Split Down (⇧⌘D)", "Split Down (Ctrl+Shift+D)"),
            ("Move up ⌥⇧⌘↑", "Move up Ctrl+Alt+Shift+Up"),
            ("Message (⌘↩ to commit)", "Message (Ctrl+Enter to commit)"),
            ("⌘-click for Jira", "Ctrl-click for Jira"),
            ("⌘⇧R or ⇧-click", "Ctrl+Shift+R or Shift-click"),
            (
                "Search in files (⌘Shift+F)",
                "Search in files (Ctrl+Shift+F)",
            ),
            ("⇧Enter steps back", "Shift+Enter steps back"),
            ("Settings (⌘,)", "Settings (Ctrl+,)"),
            ("Press ⌘` to open one.", "Press Ctrl+` to open one."),
            ("⌃Tab works too.", "Ctrl+Tab works too."),
            (
                "You can also use ⌘=, ⌘- and ⌘0.",
                "You can also use Ctrl+=, Ctrl+- and Ctrl+0.",
            ),
            ("No shortcut here", "No shortcut here"),
        ];
        for (mac, spelled) in cases {
            assert_eq!(spelled_text(mac), spelled, "{mac}");
        }
    }

    fn parse(source: &'static str) -> Keystroke {
        Keystroke::parse(source).expect("valid keystroke")
    }

    #[test]
    fn mac_uses_symbols_in_apple_order() {
        let labels = keystroke_labels(&parse("cmd-shift-p"), Platform::Mac);
        assert_eq!(labels, ["⇧", "⌘", "P"]);
        let labels = keystroke_labels(&parse("ctrl-alt-enter"), Platform::Mac);
        assert_eq!(labels, ["⌃", "⌥", "↩"]);
    }

    #[test]
    fn other_platforms_spell_modifiers() {
        let labels = keystroke_labels(&parse("ctrl-shift-p"), Platform::Windows);
        assert_eq!(labels, ["Ctrl", "Shift", "P"]);
        let labels = keystroke_labels(&parse("cmd-escape"), Platform::Linux);
        assert_eq!(labels, ["Super", "Esc"]);
    }

    #[test]
    fn secondary_reads_for_the_platform() {
        let mac = keystroke_labels(&keystroke("secondary-s", Platform::Mac), Platform::Mac);
        assert_eq!(mac, ["⌘", "S"]);
        let windows = Platform::Windows;
        assert_eq!(
            keystroke_labels(&keystroke("secondary-s", windows), windows),
            ["Ctrl", "S"]
        );
    }

    #[test]
    fn keys_keep_their_names_or_upper_case() {
        assert_eq!(key_label("f12", Platform::Mac), "F12");
        assert_eq!(key_label("space", Platform::Windows), "Space");
        assert_eq!(key_label("left", Platform::Linux), "←");
    }
}
