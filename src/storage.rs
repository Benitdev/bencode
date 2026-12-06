//! Where BenCode keeps its own data: one folder, beside `settings.json`.
//! Nothing here is shared with MonoCode; what a MonoCode install held is
//! copied in once (`monocode_import`).

use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};

const DB_FILE: &str = "bencode.db";

/// `~/Library/Application Support/BenCode` on macOS, `~/.config/bencode`
/// elsewhere; `None` without a home directory.
pub fn data_dir() -> Option<PathBuf> {
    crate::settings::settings_dir()
}

/// Threads, notes, automations and reminders.
pub fn db_path() -> Option<PathBuf> {
    data_dir().map(|dir| dir.join(DB_FILE))
}

/// What each thread's agent changed, for the session review card.
pub fn checkpoints_dir() -> Option<PathBuf> {
    data_dir().map(|dir| dir.join("checkpoints"))
}

/// `~/Library/Logs/BenCode` on macOS, where Console looks; beside the data
/// elsewhere.
pub fn logs_dir() -> Option<PathBuf> {
    if cfg!(target_os = "macos") {
        let home = PathBuf::from(bencode_core::paths::home_os()?);
        Some(home.join("Library/Logs/BenCode"))
    } else {
        data_dir().map(|dir| dir.join("logs"))
    }
}

/// Private per-user directory (`0o700` on Unix) for local IPC sockets and
/// their token files: `bc-<uid>` in the temp folder, else (someone else
/// made that name first on a shared `/tmp`) a fresh private folder of this
/// process's own. Never the shared temp folder itself.
pub fn runtime_dir() -> PathBuf {
    static DIR: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    DIR.get_or_init(pick_runtime_dir).clone()
}

#[cfg(unix)]
fn pick_runtime_dir() -> PathBuf {
    use std::os::unix::fs::{DirBuilderExt as _, MetadataExt as _, PermissionsExt as _};
    // SAFETY: `geteuid` takes no pointers and cannot fail.
    let uid = unsafe { libc::geteuid() };
    // Keep the directory name short so Unix socket paths stay under SUN_LEN (104B on macOS).
    let dir = std::env::temp_dir().join(format!("bc-{uid}"));
    let created = std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&dir);
    if created.is_ok()
        && let Ok(meta) = std::fs::symlink_metadata(&dir)
        && meta.is_dir()
        && !meta.file_type().is_symlink()
        && meta.uid() == uid
    {
        let mode = meta.permissions().mode() & 0o777;
        if mode == 0o700
            || std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).is_ok()
        {
            return dir;
        }
    }
    // A name no one held: `create` (not recursive) fails on anything there.
    for _ in 0..8 {
        let fresh =
            std::env::temp_dir().join(format!("bc-{uid}-{}", crate::app_cli::random_hex(6)));
        if std::fs::DirBuilder::new()
            .mode(0o700)
            .create(&fresh)
            .is_ok()
        {
            log::warn!(
                "{} is not a private folder of this user; using {}",
                dir.display(),
                fresh.display()
            );
            return fresh;
        }
    }
    log::error!("no private folder for local sockets; using the temp folder");
    std::env::temp_dir()
}

/// `%TEMP%\bc`: the user's temp folder is already theirs alone (its ACL),
/// and a short name keeps AF_UNIX paths under their 108 bytes.
#[cfg(not(unix))]
fn pick_runtime_dir() -> PathBuf {
    let dir = std::env::temp_dir().join("bc");
    match std::fs::create_dir_all(&dir) {
        Ok(()) => dir,
        Err(err) => {
            log::error!(
                "cannot create {}: {err}; using the temp folder",
                dir.display()
            );
            std::env::temp_dir()
        }
    }
}

/// Writes `value` as JSON for the owner only (`0o600` on Unix), creating
/// parent folders if needed. Used for credential config files (Backlog, Jira).
pub fn write_private_json(path: &Path, value: &impl serde::Serialize) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|err| err.to_string())?;
    }
    let json = serde_json::to_string(value).map_err(|err| err.to_string())?;
    let mut options = std::fs::OpenOptions::new();
    options.create(true).write(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(path).map_err(|err| err.to_string())?;
    file.write_all(json.as_bytes())
        .map_err(|err| err.to_string())
}

/// Whether process `pid` runs; one of another user counts as running.
pub fn is_process_running(pid: u32) -> bool {
    bencode_core::platform::is_process_running(pid)
}

/// Removes sockets (and sidecars) left behind by crashed BenCode processes
/// whose pid is no longer running.
pub fn sweep_stale_sockets(parse_pid: impl Fn(&str) -> Option<u32>, remove: impl Fn(&Path)) {
    // Builds before 0.2.10 left theirs in the temp folder itself.
    let runtime = runtime_dir();
    let legacy = std::env::temp_dir();
    let dirs = if runtime == legacy {
        vec![runtime]
    } else {
        vec![runtime, legacy]
    };
    let entries = dirs
        .iter()
        .filter_map(|dir| std::fs::read_dir(dir).ok())
        .flatten();
    for entry in entries.flatten() {
        let stale = entry
            .file_name()
            .to_str()
            .and_then(&parse_pid)
            .is_some_and(|pid| pid != std::process::id() && !is_process_running(pid));
        if stale {
            remove(&entry.path());
        }
    }
}

/// Reads one newline-terminated UTF-8 line up to `max_bytes` bytes.
/// Reading raw bytes before UTF-8 decoding ensures an oversized request whose
/// byte cap splits a multi-byte UTF-8 character reports `Ok(None)` (too large)
/// instead of failing with an `InvalidData` UTF-8 error.
pub fn read_bounded_line(reader: impl Read, max_bytes: usize) -> std::io::Result<Option<String>> {
    let mut buf = Vec::new();
    BufReader::new(reader)
        .take(max_bytes as u64 + 1)
        .read_until(b'\n', &mut buf)?;
    if buf.len() > max_bytes {
        return Ok(None);
    }
    String::from_utf8(buf)
        .map(Some)
        .map_err(|err| std::io::Error::new(std::io::ErrorKind::InvalidData, err))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn read_bounded_line_reports_oversized_even_when_cap_splits_utf8() {
        // 4-byte emoji repeated so the cap cuts right through a multi-byte char.
        let payload = format!("{}\n", "🦀".repeat(10));
        assert_eq!(read_bounded_line(payload.as_bytes(), 10).unwrap(), None);
        assert_eq!(
            read_bounded_line(payload.as_bytes(), payload.len()).unwrap(),
            Some(payload)
        );
    }
}
