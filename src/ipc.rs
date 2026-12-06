//! The app's local sockets (MCP bridge, app CLI, SSH askpass, terminal
//! host): Unix sockets everywhere. Windows 10 1803+ has them too (AF_UNIX),
//! reached through `uds_windows`, whose API is `std::os::unix::net`'s.

#[cfg(unix)]
pub use std::os::unix::net::{UnixListener, UnixStream};

#[cfg(windows)]
pub use uds_windows::{UnixListener, UnixStream};

/// Binds `path` and makes it owner-only (`0o600` on Unix; on Windows the
/// socket file inherits the private runtime folder's ACL).
pub fn bind_private(path: &std::path::Path) -> std::io::Result<UnixListener> {
    let listener = UnixListener::bind(path)?;
    if let Err(err) = bencode_core::platform::set_private_file(path) {
        log::warn!("cannot make {} private: {err}", path.display());
    }
    Ok(listener)
}
