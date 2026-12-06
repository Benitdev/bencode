//! Executable repository invariants converted from unstructured prose in
//! `AGENTS.md` and `docs/`. Every check here runs on `cargo test` and CI so
//! violations fail mechanically instead of relying on prose reminders.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn walk_rs(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(cur) = stack.pop() {
        let Ok(entries) = fs::read_dir(&cur) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else if path.extension().and_then(|e| e.to_str()) == Some("rs") {
                out.push(path);
            }
        }
    }
    out.sort();
    out
}

fn rel(path: &Path) -> String {
    path.strip_prefix(repo_root())
        .unwrap_or(path)
        .to_string_lossy()
        .replace('\\', "/")
}

/// Strips `//` line comments and everything from `#[cfg(test)]` to EOF when
/// `prod_only` is true. Preserves 1-based line numbers for diagnostics.
fn scan_lines(src: &str, prod_only: bool) -> Vec<(usize, String)> {
    let mut out = Vec::new();
    let mut in_block_comment = false;
    for (idx, raw) in src.lines().enumerate() {
        let trimmed = raw.trim();
        if prod_only && trimmed.starts_with("#[cfg(test)]") {
            break;
        }
        let mut clean = String::with_capacity(raw.len());
        let bytes = raw.as_bytes();
        let mut i = 0;
        let mut in_str = false;
        while i < bytes.len() {
            if in_block_comment {
                if i + 1 < bytes.len() && bytes[i] == b'*' && bytes[i + 1] == b'/' {
                    in_block_comment = false;
                    i += 2;
                } else {
                    i += 1;
                }
                continue;
            }
            if !in_str && i + 1 < bytes.len() && bytes[i] == b'/' && bytes[i + 1] == b'/' {
                break;
            }
            if !in_str && i + 1 < bytes.len() && bytes[i] == b'/' && bytes[i + 1] == b'*' {
                in_block_comment = true;
                i += 2;
                continue;
            }
            if bytes[i] == b'"' && (i == 0 || bytes[i - 1] != b'\\') {
                in_str = !in_str;
            }
            clean.push(bytes[i] as char);
            i += 1;
        }
        out.push((idx + 1, clean));
    }
    out
}

fn dependencies_section(toml: &str) -> String {
    let mut out = String::new();
    let mut in_deps = false;
    for line in toml.lines() {
        let t = line.trim();
        if t.starts_with('[') {
            in_deps = t.contains("dependencies]");
            continue;
        }
        if in_deps && !t.starts_with('#') {
            out.push_str(t);
            out.push('\n');
        }
    }
    out
}

#[test]
fn crate_dependency_boundaries() {
    let root = repo_root();

    let core_toml = fs::read_to_string(root.join("crates/bencode-core/Cargo.toml")).unwrap();
    let core_deps = dependencies_section(&core_toml);
    for forbidden in ["gpui", "bencode-ui"] {
        assert!(
            !core_deps.contains(forbidden),
            "crates/bencode-core must never depend on `{forbidden}` (shared with headless bencode-host)"
        );
    }

    let ui_toml = fs::read_to_string(root.join("crates/bencode-ui/Cargo.toml")).unwrap();
    let ui_deps = dependencies_section(&ui_toml);
    for forbidden in ["bencode-core", "bencode-host"] {
        assert!(
            !ui_deps.contains(forbidden),
            "crates/bencode-ui must remain app-agnostic (found `{forbidden}`)"
        );
    }

    for manifest in [
        "Cargo.toml",
        "crates/bencode-core/Cargo.toml",
        "crates/bencode-host/Cargo.toml",
        "crates/bencode-ui/Cargo.toml",
    ] {
        let text = fs::read_to_string(root.join(manifest)).unwrap();
        let deps = dependencies_section(&text);
        assert!(
            !deps.contains("git2"),
            "{manifest} must not depend on libgit2 (`git2`); BenCode uses the git CLI via src/git/"
        );
    }
}

#[test]
fn region_caching_confined_to_region_module() {
    let mut violations = Vec::new();
    for path in walk_rs(&repo_root().join("src")) {
        let rel_path = rel(&path);
        if rel_path == "src/ui/region.rs" {
            continue;
        }
        let src = fs::read_to_string(&path).unwrap();
        let lines = scan_lines(&src, true);
        for (i, (line_no, line)) in lines.iter().enumerate() {
            if !line.contains(".cached(") {
                continue;
            }
            // Allow `UsageSnapshots::cached(provider, account_id)` lookups.
            let window: String = lines[i.saturating_sub(2)..(i + 2).min(lines.len())]
                .iter()
                .map(|(_, l)| l.as_str())
                .collect::<Vec<_>>()
                .join(" ");
            let is_usage_lookup = window.contains("usage_data")
                || window.contains("RateLimitProvider")
                || rel_path == "src/app/usage.rs";
            if !is_usage_lookup {
                violations.push(format!("{rel_path}:{line_no}: {}", line.trim()));
            }
        }
    }
    assert!(
        violations.is_empty(),
        "GPUI element `.cached(...)` is only allowed in src/ui/region.rs (regions must be flat siblings under the uncached shell; never nest regions or cache BenCodeApp):\n{}",
        violations.join("\n")
    );
}

#[test]
fn no_display_toggle_on_interactive_state() {
    let triggers = [".hover(", ".group_hover(", ".active(", ".focus("];
    let display_calls = [".hidden()", ".block()", ".flex()", ".display("];
    let mut violations = Vec::new();

    for path in walk_rs(&repo_root().join("src/ui")) {
        let rel_path = rel(&path);
        let src = fs::read_to_string(&path).unwrap();
        let lines = scan_lines(&src, true);
        for (idx, (line_no, line)) in lines.iter().enumerate() {
            if !triggers.iter().any(|t| line.contains(t)) {
                continue;
            }
            // Inspect up to 5 lines covering a typical style closure.
            let mut depth = 0i32;
            let mut snippet = String::new();
            let mut started = false;
            for (_, l) in lines.iter().skip(idx).take(6) {
                for ch in l.chars() {
                    if ch == '(' {
                        depth += 1;
                        started = true;
                    } else if ch == ')' {
                        depth -= 1;
                    }
                    snippet.push(ch);
                    if started && depth == 0 {
                        break;
                    }
                }
                snippet.push(' ');
                if started && depth <= 0 {
                    break;
                }
            }
            if display_calls.iter().any(|d| snippet.contains(d)) {
                violations.push(format!("{rel_path}:{line_no}: {}", line.trim()));
            }
        }
    }
    assert!(
        violations.is_empty(),
        "Never toggle `display` (.hidden/.block/.flex/.display) inside hover/active/focus styles (GPUI aborts with `must call prepaint before paint`). Use `.invisible().group_hover(.., |s| s.visible())` or tracked hover state:\n{}",
        violations.join("\n")
    );
}

#[test]
fn no_theme_colors_clone_in_src() {
    let mut violations = Vec::new();
    for path in walk_rs(&repo_root().join("src")) {
        let rel_path = rel(&path);
        let src = fs::read_to_string(&path).unwrap();
        for (line_no, line) in scan_lines(&src, true) {
            if line.contains("theme().colors.clone()") {
                violations.push(format!("{rel_path}:{line_no}: {}", line.trim()));
            }
        }
    }
    assert!(
        violations.is_empty(),
        "Borrow `cx.theme().colors` instead of cloning it per frame:\n{}",
        violations.join("\n")
    );
}

#[test]
fn no_tokio_spawn_or_looping_animation_or_raw_on_key_down_in_src() {
    let mut violations = Vec::new();
    for path in walk_rs(&repo_root().join("src")) {
        let rel_path = rel(&path);
        let src = fs::read_to_string(&path).unwrap();
        for (line_no, line) in scan_lines(&src, true) {
            if line.contains("tokio::spawn") {
                violations.push(format!(
                    "{rel_path}:{line_no}: tokio::spawn is forbidden in src/ (GPUI has no Tokio reactor)"
                ));
            }
            if line.contains(".on_key_down(") {
                violations.push(format!(
                    "{rel_path}:{line_no}: raw .on_key_down() is forbidden (bind shortcuts in src/app/commands.rs)"
                ));
            }
            if line.contains("with_animation") && line.contains(".repeat(") {
                violations.push(format!(
                    "{rel_path}:{line_no}: looping with_animation.repeat() is forbidden (use crate::ui::marks::mark)"
                ));
            }
        }
    }
    assert!(
        violations.is_empty(),
        "App runtime/UI invariant violations:\n{}",
        violations.join("\n")
    );
}

#[test]
fn no_raw_gpui_px_outside_scale_module() {
    let mut violations = Vec::new();
    for path in walk_rs(&repo_root().join("src")) {
        let rel_path = rel(&path);
        if rel_path == "src/ui/scale.rs" {
            continue;
        }
        let src = fs::read_to_string(&path).unwrap();
        for (line_no, line) in scan_lines(&src, true) {
            if line.contains("gpui::px(") {
                violations.push(format!("{rel_path}:{line_no}: {}", line.trim()));
            }
        }
    }
    assert!(
        violations.is_empty(),
        "Use `crate::ui::scale::px` (scaled) or `crate::ui::scale::real_px` (unscaled) instead of `gpui::px`:\n{}",
        violations.join("\n")
    );
}

#[test]
fn git_gh_and_harness_commands_routed_through_owners() {
    let harness_bins = ["claude", "codex", "agy", "grok", "opencode"];
    let mut violations = Vec::new();

    for path in walk_rs(&repo_root().join("src")) {
        let rel_path = rel(&path);
        let src = fs::read_to_string(&path).unwrap();
        for (line_no, line) in scan_lines(&src, true) {
            if line.contains("Command::new(\"git\")")
                && !rel_path.starts_with("src/git/")
                && rel_path != "src/remote/exec.rs"
            {
                violations.push(format!(
                    "{rel_path}:{line_no}: direct Command::new(\"git\") — route through git::git_command / run_git"
                ));
            }
            if line.contains("Command::new(\"gh\")")
                && rel_path != "src/github.rs"
                && rel_path != "src/remote/exec.rs"
            {
                violations.push(format!(
                    "{rel_path}:{line_no}: direct Command::new(\"gh\") — route through github::gh"
                ));
            }
            for bin in harness_bins {
                let needle = format!("Command::new(\"{bin}\")");
                if line.contains(&needle) {
                    violations.push(format!(
                        "{rel_path}:{line_no}: direct {needle} — start agents through harness::spawn / spawn_in_background"
                    ));
                }
            }
        }
    }
    assert!(
        violations.is_empty(),
        "Subprocess routing violations:\n{}",
        violations.join("\n")
    );
}

#[test]
fn no_discarded_db_or_git_results() {
    let patterns = [
        "let _ = self.db.",
        "let _ = db.",
        "let _ = crate::git::",
        "let _ = git::",
        "let _ = run_git(",
        "let _ = run_git_string(",
    ];
    let mut violations = Vec::new();

    for path in walk_rs(&repo_root().join("src")) {
        let rel_path = rel(&path);
        let src = fs::read_to_string(&path).unwrap();
        for (line_no, line) in scan_lines(&src, true) {
            if patterns.iter().any(|p| line.contains(p)) {
                violations.push(format!("{rel_path}:{line_no}: {}", line.trim()));
            }
        }
    }
    assert!(
        violations.is_empty(),
        "Never `let _ =` a DB or git Result; log it with `log::` or surface it to the user:\n{}",
        violations.join("\n")
    );
}

#[test]
fn monocode_paths_confined_to_import_module() {
    let forbidden_literals = [
        "\"Application Support/MonoCode\"",
        "\"com.monocode.desktop\"",
        "\"MonoCode\"",
        "\"monocode.db\"",
        "\".monocode\"",
    ];
    let mut violations = Vec::new();

    for path in walk_rs(&repo_root().join("src")) {
        let rel_path = rel(&path);
        if rel_path.starts_with("src/monocode_import/") {
            continue;
        }
        let src = fs::read_to_string(&path).unwrap();
        for (line_no, line) in scan_lines(&src, true) {
            if forbidden_literals.iter().any(|lit| line.contains(lit)) {
                violations.push(format!("{rel_path}:{line_no}: {}", line.trim()));
            }
        }
    }
    assert!(
        violations.is_empty(),
        "Nothing outside src/monocode_import/ may name a MonoCode data path:\n{}",
        violations.join("\n")
    );
}

#[test]
fn ui_images_use_thumbnail_helper() {
    let allowed = [
        "src/ui/thumbnail.rs",
        "src/ui/chat_background.rs",
        "src/ui/file_tree/icons.rs",
        "src/ui/provider_icon.rs",
        "src/ui/rail/update.rs",
        "src/ui/bot_float/mod.rs",
    ];
    let mut violations = Vec::new();

    for path in walk_rs(&repo_root().join("src/ui")) {
        let rel_path = rel(&path);
        if allowed.contains(&rel_path.as_str()) {
            continue;
        }
        let src = fs::read_to_string(&path).unwrap();
        for (line_no, line) in scan_lines(&src, true) {
            let bytes = line.as_bytes();
            let mut pos = 0;
            while let Some(idx) = line[pos..].find("img(") {
                let abs = pos + idx;
                let prev = abs.checked_sub(1).map(|p| bytes[p] as char);
                let is_ident_boundary = prev
                    .map(|c| !c.is_ascii_alphanumeric() && c != '_' && c != '.')
                    .unwrap_or(true);
                if is_ident_boundary {
                    violations.push(format!("{rel_path}:{line_no}: {}", line.trim()));
                    break;
                }
                pos = abs + 4;
            }
        }
    }
    assert!(
        violations.is_empty(),
        "Images drawn smaller than their file must go through `crate::ui::thumbnail`, not `img(path)`:\n{}",
        violations.join("\n")
    );
}

#[test]
fn secrets_never_passed_on_argv() {
    let mut violations = Vec::new();
    for dir in [repo_root().join("src"), repo_root().join("crates")] {
        for path in walk_rs(&dir) {
            let rel_path = rel(&path);
            let src = fs::read_to_string(&path).unwrap();
            for (line_no, line) in scan_lines(&src, true) {
                if line.contains("add-generic-password") && line.contains("\"-w\"") {
                    violations.push(format!(
                        "{rel_path}:{line_no}: pass Keychain secrets via `security -i` stdin, never `-w` on argv"
                    ));
                }
                if line.contains("\"--with-token\"")
                    && line.contains(".arg(")
                    && !line.contains("stdin")
                {
                    violations.push(format!(
                        "{rel_path}:{line_no}: never pass GitHub tokens on argv; use GH_TOKEN env var"
                    ));
                }
            }
        }
    }
    assert!(
        violations.is_empty(),
        "Secret-on-argv violations:\n{}",
        violations.join("\n")
    );
}

#[test]
fn bencode_ui_has_no_unreachable_files() {
    let ui_dir = repo_root().join("crates/bencode-ui");
    let script = repo_root().join("scripts/ui-closure.py");
    // A test runs no GUI: a console window is no concern here. Windows
    // names the interpreter `python`.
    #[allow(clippy::disallowed_methods)]
    let output = Command::new(if cfg!(windows) { "python" } else { "python3" })
        .arg(&script)
        .arg("--check")
        .current_dir(&ui_dir)
        .output()
        .expect("python3 must run scripts/ui-closure.py --check");
    assert!(
        output.status.success(),
        "crates/bencode-ui has files unreachable from src/ (run `cd crates/bencode-ui && python3 ../../scripts/ui-closure.py --apply`):\n{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn every_declared_command_is_handled() {
    let root = repo_root();
    let commands_rs = fs::read_to_string(root.join("src/app/commands.rs")).unwrap();
    let start = commands_rs
        .find("actions!(")
        .expect("actions!( macro missing in src/app/commands.rs");
    let after_open = &commands_rs[start..];
    let bracket_start = after_open.find('[').unwrap() + 1;
    let bracket_end = after_open[bracket_start..].find(']').unwrap();
    let block = &after_open[bracket_start..bracket_start + bracket_end];

    let declared: Vec<String> = block
        .lines()
        .map(|l| {
            l.split("//")
                .next()
                .unwrap_or("")
                .trim()
                .trim_end_matches(',')
        })
        .filter(|s| !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '_'))
        .map(str::to_string)
        .collect();
    assert!(
        !declared.is_empty(),
        "expected declared actions in commands.rs"
    );

    let mut all_src = String::new();
    for path in walk_rs(&root.join("src")) {
        let src = fs::read_to_string(&path).unwrap();
        for (_, line) in scan_lines(&src, true) {
            all_src.push_str(&line);
            all_src.push('\n');
        }
    }

    let mut unhandled = Vec::new();
    for name in declared {
        // Every declared action must be bound by an `.on_action` handler somewhere in `src/`.
        let handled = all_src.contains(&format!("_action: &{name}"))
            || all_src.contains(&format!(": &{name}"))
            || all_src.contains(&format!(": &crate::app::commands::{name}"))
            || all_src.contains(&format!(": &commands::{name}"))
            || all_src.contains(&format!(": &cmd::{name}"))
            || all_src.contains(&format!("on_action::<{name}>"))
            || all_src.contains(&format!("on_action::<commands::{name}>"))
            || all_src.contains(&format!("on_action::<crate::app::commands::{name}>"));
        if !handled {
            unhandled.push(name);
        }
    }
    assert!(
        unhandled.is_empty(),
        "Actions declared in src/app/commands.rs with no handler in src/:\n{}",
        unhandled.join("\n")
    );
}

#[test]
fn markdown_doc_links_resolve() {
    let root = repo_root();
    let docs = [
        "AGENTS.md",
        "README.md",
        "docs/readme/README.vi.md",
        "docs/releasing.md",
    ];
    let mut broken = Vec::new();
    for rel_doc in docs {
        let doc_path = root.join(rel_doc);
        let text = fs::read_to_string(&doc_path).unwrap();
        let base_dir = doc_path.parent().unwrap();
        for (idx, line) in text.lines().enumerate() {
            let mut rest = line;
            while let Some(open) = rest.find("](") {
                let after = &rest[open + 2..];
                let Some(close) = after.find(')') else {
                    break;
                };
                let target = after[..close].split('#').next().unwrap_or("").trim();
                rest = &after[close + 1..];
                if target.is_empty()
                    || target.starts_with("http://")
                    || target.starts_with("https://")
                    || target.starts_with("mailto:")
                {
                    continue;
                }
                let resolved = base_dir.join(target);
                if !resolved.exists() {
                    broken.push(format!("{rel_doc}:{}: broken link `{target}`", idx + 1));
                }
            }
        }
    }
    assert!(
        broken.is_empty(),
        "Broken relative links in documentation:\n{}",
        broken.join("\n")
    );
}
