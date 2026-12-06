//! Where BenCode keeps its own data. The app's `storage.rs` builds on this;
//! the host keeps its data apart (`remote::host_dir`).

use std::ffi::OsString;
use std::path::PathBuf;

/// The user's home folder: `HOME` on Unix, `USERPROFILE` on Windows (which
/// sets no `HOME`); `None` when unset or empty.
pub fn home_os() -> Option<OsString> {
    #[cfg(unix)]
    let home = std::env::var_os("HOME");
    #[cfg(not(unix))]
    let home = std::env::var_os("USERPROFILE").or_else(|| std::env::home_dir().map(Into::into));
    home.filter(|home| !home.is_empty())
}

/// [`home_os`] as a path.
pub fn home() -> Option<PathBuf> {
    home_os().map(PathBuf::from)
}

/// [`home_os`] in `std::env::var`'s shape, for code that reads it as text.
pub fn home_var() -> Result<String, std::env::VarError> {
    home_os()
        .ok_or(std::env::VarError::NotPresent)?
        .into_string()
        .map_err(std::env::VarError::NotUnicode)
}

/// `~/Library/Application Support/BenCode` on macOS,
/// `%LOCALAPPDATA%\BenCode` on Windows (local, not roaming: the database
/// and checkpoints are this machine's), `~/.config/bencode` elsewhere;
/// `None` without a home directory.
pub fn data_dir() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        let local = std::env::var_os("LOCALAPPDATA")
            .filter(|dir| !dir.is_empty())
            .map(PathBuf::from)
            .or_else(|| home().map(|home| home.join(r"AppData\Local")))?;
        Some(local.join("BenCode"))
    }
    #[cfg(not(windows))]
    {
        let home = home()?;
        Some(if cfg!(target_os = "macos") {
            home.join("Library/Application Support/BenCode")
        } else {
            home.join(".config/bencode")
        })
    }
}

/// One config directory per provider account.
pub fn provider_accounts_dir() -> Option<PathBuf> {
    data_dir().map(|dir| dir.join("provider-accounts"))
}
