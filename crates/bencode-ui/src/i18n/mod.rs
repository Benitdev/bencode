use gpui::{App, SharedString};

/// Built-in English copy for the keys bencode-ui components render.
pub fn text(_cx: &App, key: &str, args: &[(&str, &str)]) -> SharedString {
    let message = match key {
        "palette.search.placeholder" => "Search everything",
        "palette.search.idle" => "Type to search",
        "palette.search.empty" => "Nothing found for “{query}”",
        "dialog.cancel" => "Cancel",
        "dialog.close" => "Close",
        "state.unavailable" => "Unavailable",
        "theme.light" => "Light",
        "theme.dark" => "Dark",
        "theme.system" => "System",
        "select.placeholder" => "Choose…",
        "select.filter" => "Type to filter",
        "select.no_matches" => "No matches",
        "input.clear" => "Clear",
        "input.show_password" => "Show password",
        "input.hide_password" => "Hide password",
        "tabs.unpin" => "Unpin",
        _ => panic!("unknown i18n key {key:?}"),
    };
    if args.is_empty() {
        return message.into();
    }
    let mut out = String::with_capacity(message.len());
    let mut rest = message;
    while let Some(open) = rest.find('{') {
        out.push_str(&rest[..open]);
        let after = &rest[open + 1..];
        let close = after.find('}').expect("a { without }");
        let name = &after[..close];
        let (_, value) = args
            .iter()
            .find(|(arg, _)| *arg == name)
            .unwrap_or_else(|| panic!("{key:?}: no argument {name:?}"));
        out.push_str(value);
        rest = &after[close + 1..];
    }
    out.push_str(rest);
    out.into()
}
