//! Where BenCode keeps its own data: one folder, beside `settings.json`.
//! Nothing here is shared with MonoCode; what a MonoCode install held is
//! copied in once (`monocode_import`).

use std::path::PathBuf;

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
        let home = PathBuf::from(std::env::var_os("HOME")?);
        Some(home.join("Library/Logs/BenCode"))
    } else {
        data_dir().map(|dir| dir.join("logs"))
    }
}

/// Private per-user directory (`0o700` on Unix) for local IPC sockets.
/// Falls back to `std::env::temp_dir()` if creation or ownership checks fail.
pub fn runtime_dir() -> PathBuf {
    #[cfg(unix)]
    {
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
    }
    std::env::temp_dir()
}
