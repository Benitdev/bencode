//! Copies a Codex thread's local rollout files between account profiles.

use std::fs::{self, File, OpenOptions};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use anyhow::{Context as _, Result, ensure};
use serde_json::json;

use crate::harness::accounts::AccountProfile;
use crate::harness::probe::AppServer;
use crate::harness::resolver::HarnessResolver;
use crate::harness::session_purge::rollouts;

const TIMEOUT: Duration = Duration::from_secs(15);

pub(crate) fn config_dir(profile: Option<&AccountProfile>) -> Option<PathBuf> {
    if let Some(profile) = profile {
        return Some(profile.dir.clone());
    }
    if let Some(dir) = std::env::var_os("CODEX_HOME").filter(|dir| !dir.is_empty()) {
        return Some(PathBuf::from(dir));
    }
    Some(PathBuf::from(std::env::var_os("HOME")?).join(".codex"))
}

/// Asks Codex which rollout is current, copies it and any older pages for
/// this thread, then checks that the destination app-server can resume it.
/// Blocking. Authentication and Codex's index are owned by each profile.
pub fn copy_session(
    cwd: &Path,
    from: Option<&AccountProfile>,
    to: Option<&AccountProfile>,
    id: &str,
) -> Result<()> {
    let source = config_dir(from).context("missing source Codex home")?;
    let target = config_dir(to).context("missing destination Codex home")?;
    let source = source.canonicalize().context("open source Codex home")?;
    if target.canonicalize().is_ok_and(|path| path == source) {
        return Ok(());
    }

    let program = HarnessResolver::resolve_codex().context("Codex is not installed")?;
    let head = {
        let mut server = AppServer::open(&program, cwd, TIMEOUT, from)?;
        let thread = server.call("thread/read", json!({ "threadId": id }))?;
        let path = thread
            .pointer("/thread/path")
            .and_then(serde_json::Value::as_str)
            .context("Codex did not expose the stored rollout path")?;
        PathBuf::from(path)
    };
    let expected = copy_rollouts(&source, &target, &head, id)?;

    let mut server = AppServer::open(&program, cwd, TIMEOUT, to)?;
    let thread = server.call(
        "thread/resume",
        json!({ "threadId": id, "cwd": cwd, "excludeTurns": true }),
    )?;
    let resumed = thread
        .pointer("/thread/path")
        .and_then(serde_json::Value::as_str)
        .context("Codex did not expose the resumed rollout path")?;
    // Codex can materialize a compressed rollout as a plain JSONL on resume.
    let resumed = existing_rollout(Path::new(resumed))?;
    let expected_dir = expected
        .parent()
        .context("missing rollout destination folder")?;
    ensure!(
        resumed.parent() == Some(expected_dir.canonicalize()?.as_path())
            && plain_name(&resumed)? == plain_name(&expected)?,
        "Codex resumed a different copy of the thread"
    );
    Ok(())
}

fn copy_rollouts(source: &Path, target: &Path, head: &Path, id: &str) -> Result<PathBuf> {
    let head = existing_rollout(head).context("open current Codex rollout")?;
    let relative = head
        .strip_prefix(source)
        .context("Codex rollout is outside the source home")?;
    ensure!(
        relative.starts_with("sessions") || relative.starts_with("archived_sessions"),
        "Codex rollout is outside local session storage"
    );
    let dated = relative.starts_with("sessions");
    let destination = if dated {
        target.join(relative)
    } else {
        let name = plain_name(&head)?;
        let date = name
            .strip_prefix("rollout-")
            .and_then(|name| name.get(..10))
            .filter(|date| {
                date.bytes()
                    .all(|byte| byte.is_ascii_digit() || byte == b'-')
            })
            .context("Codex archived rollout has no date")?;
        let mut destination = target.join("sessions");
        destination.extend(date.split('-'));
        destination.join(
            head.file_name()
                .context("missing Codex rollout file name")?,
        )
    };

    let mut pages = Vec::new();
    for root in ["sessions", "archived_sessions"] {
        rollouts(
            &source.join(root),
            &|name| is_thread_rollout(name, id),
            3,
            &mut pages,
        );
    }
    for page in pages {
        if plain_name(&page)? == plain_name(&head)?
            || (page.extension().is_some_and(|ext| ext == "zst")
                && page.with_extension("").is_file())
        {
            continue;
        }
        // Install older pages before the current rollout. A previous switch
        // may have copied a shorter version before Codex made the page immutable.
        let relative = page.strip_prefix(source)?;
        copy_rollout(&page, &target.join(relative))?;
    }
    copy_rollout(&head, &destination)?;
    Ok(destination)
}

fn plain_name(path: &Path) -> Result<&str> {
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .context("invalid Codex rollout file name")?;
    Ok(name.strip_suffix(".zst").unwrap_or(name))
}

/// Codex can report the logical .jsonl path for a compressed rollout.
fn existing_rollout(path: &Path) -> Result<PathBuf> {
    let name = plain_name(path)?;
    match path.with_file_name(name).canonicalize() {
        Err(err) if err.kind() == std::io::ErrorKind::NotFound && name.ends_with(".jsonl") => {
            Ok(path.with_file_name(format!("{name}.zst")).canonicalize()?)
        }
        result => Ok(result?),
    }
}

fn is_thread_rollout(name: &str, id: &str) -> bool {
    let name = name.strip_suffix(".zst").unwrap_or(name);
    let Some(stem) = name
        .get("rollout-0000-00-00T00-00-00-".len()..)
        .and_then(|name| name.strip_suffix(".jsonl"))
    else {
        return false;
    };
    stem.split('_').next() == Some(id)
}

fn copy_rollout(source: &Path, target: &Path) -> Result<()> {
    static NEXT_COPY: AtomicU64 = AtomicU64::new(0);
    let parent = target
        .parent()
        .context("missing rollout destination folder")?;
    fs::create_dir_all(parent)?;
    // Stage beside the destination and publish atomically, so app-server
    // cannot discover a partial copy even if it starts while we are copying.
    ensure!(
        source.symlink_metadata()?.is_file(),
        "Codex rollout is not a regular file"
    );
    let mut input = File::open(source)?;
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    let (temp, mut output) = loop {
        let sequence = NEXT_COPY.fetch_add(1, Ordering::Relaxed);
        let path = parent.join(format!(
            ".bencode-rollout-{}-{sequence}.partial",
            std::process::id()
        ));
        match options.open(&path) {
            Ok(file) => break (path, file),
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(err.into()),
        }
    };
    let copied = std::io::copy(&mut input, &mut output);
    drop(output);
    let result = copied.and_then(|_| fs::rename(&temp, target));
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result.with_context(|| format!("copy Codex rollout to {}", target.display()))?;
    if target.extension().is_some_and(|ext| ext == "zst") {
        // Codex prefers a plain sibling. Replace it only after publishing
        // the compressed file so the rollout remains available throughout.
        match fs::remove_file(target.with_extension("")) {
            Ok(()) => {}
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => return Err(err).context("replace older uncompressed Codex rollout"),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copies_only_the_selected_thread_and_refreshes_its_current_rollout() {
        let root =
            std::env::temp_dir().join(format!("bencode-codex-account-copy-{}", std::process::id()));
        let source = root.join("source");
        let target = root.join("target");
        let base = "sessions/2026/12/10/rollout-2026-12-10T00-00-00-thread-id.jsonl";
        let head = "sessions/2026/12/10/rollout-2026-12-10T00-00-01-thread-id_page-id.jsonl";
        let unrelated = "sessions/2026/12/10/rollout-2026-12-10T00-00-00-other-thread-id.jsonl";
        for (path, contents) in [
            (base, "older page"),
            (head, "current page"),
            (unrelated, "different thread"),
            ("auth.json", "credentials"),
        ] {
            let path = source.join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, contents).unwrap();
        }
        let source = source.canonicalize().unwrap();
        let current = source.join(head);
        assert_eq!(
            copy_rollouts(&source, &target, &current, "thread-id").unwrap(),
            target.join(head)
        );
        assert_eq!(fs::read_to_string(target.join(base)).unwrap(), "older page");
        assert_eq!(
            fs::read_to_string(target.join(head)).unwrap(),
            "current page"
        );
        assert!(!target.join(unrelated).exists());
        assert!(!target.join("auth.json").exists());

        fs::write(&current, "continued after another switch").unwrap();
        copy_rollouts(&source, &target, &current, "thread-id").unwrap();
        assert_eq!(
            fs::read_to_string(target.join(head)).unwrap(),
            "continued after another switch"
        );
        assert_eq!(
            fs::read_to_string(current).unwrap(),
            "continued after another switch"
        );

        let archive = "archived_sessions/rollout-2026-12-09T00-00-00-archive-id.jsonl";
        let compressed = source.join(format!("{archive}.zst"));
        fs::create_dir_all(compressed.parent().unwrap()).unwrap();
        fs::write(compressed, "compressed archive fixture").unwrap();
        let stale = target.join("sessions/2026/12/09/rollout-2026-12-09T00-00-00-archive-id.jsonl");
        fs::create_dir_all(stale.parent().unwrap()).unwrap();
        fs::write(&stale, "older uncompressed copy").unwrap();
        let copied = copy_rollouts(&source, &target, &source.join(archive), "archive-id").unwrap();
        assert_eq!(
            copied.strip_prefix(&target).unwrap(),
            Path::new("sessions/2026/12/09/rollout-2026-12-09T00-00-00-archive-id.jsonl.zst")
        );
        assert_eq!(
            fs::read_to_string(copied).unwrap(),
            "compressed archive fixture"
        );
        assert!(!stale.exists());
        fs::remove_dir_all(root).unwrap();
    }
}
