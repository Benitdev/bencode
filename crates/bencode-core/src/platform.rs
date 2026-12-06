//! The OS calls that differ between Unix and Windows, so the rest of the
//! workspace stays free of `cfg` for them: owner-only files, symlinks,
//! executables, and whether a process (or its tree) runs.
//!
//! On Windows a file under the user's profile (`%APPDATA%`, `%LOCALAPPDATA%`)
//! inherits an ACL only its owner, SYSTEM and administrators can read, which
//! is what `0o600` / `0o700` buy on Unix; the "private" helpers do nothing
//! more there.

use std::fs::OpenOptions;
use std::io;
use std::path::Path;

/// `OpenOptions` whose newly created file only its owner may read or
/// write (`0o600` on Unix).
pub fn private_options() -> OpenOptions {
    #[cfg_attr(not(unix), allow(unused_mut))]
    let mut options = OpenOptions::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    options
}

/// Makes an existing file owner-only (`0o600` on Unix).
#[cfg_attr(not(unix), allow(unused_variables))]
pub fn set_private_file(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
    }
    Ok(())
}

/// Makes an existing folder owner-only (`0o700` on Unix).
#[cfg_attr(not(unix), allow(unused_variables))]
pub fn set_private_dir(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

/// Whether only its owner may use `path` (always true on Windows, where
/// the profile's inherited ACL decides).
#[cfg_attr(not(unix), allow(unused_variables))]
pub fn is_owner_only(meta: &std::fs::Metadata) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        meta.permissions().mode() & 0o077 == 0
    }
    #[cfg(not(unix))]
    true
}

/// Marks `path` executable (`0o755` on Unix). Windows runs a file by its
/// extension, so there is nothing to do.
#[cfg_attr(not(unix), allow(unused_variables))]
pub fn set_executable(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755))?;
    }
    Ok(())
}

/// Creates `link` pointing at `target`. Windows tells file and folder links
/// apart; a target that does not exist (or cannot be read) gets a file link.
/// Creating one there needs Developer Mode or an elevated process.
pub fn symlink(target: &Path, link: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(target, link)
    }
    #[cfg(windows)]
    {
        let resolved = if target.is_absolute() {
            target.to_path_buf()
        } else {
            link.parent().unwrap_or(Path::new(".")).join(target)
        };
        if resolved.is_dir() {
            std::os::windows::fs::symlink_dir(target, link)
        } else {
            std::os::windows::fs::symlink_file(target, link)
        }
    }
}

/// Fills `buf` from the OS's random source (`getrandom`/`/dev/urandom`,
/// `ProcessPrng` on Windows).
pub fn random_bytes(buf: &mut [u8]) -> io::Result<()> {
    getrandom::fill(buf).map_err(|err| io::Error::other(err.to_string()))
}

/// Whether process `pid` still runs. A process of another user counts as
/// running (`EPERM` on Unix, `ERROR_ACCESS_DENIED` on Windows).
pub fn is_process_running(pid: u32) -> bool {
    #[cfg(unix)]
    {
        let Ok(pid) = libc::pid_t::try_from(pid) else {
            return true;
        };
        // SAFETY: signal 0 sends nothing; it only asks whether `pid` exists.
        let answered = unsafe { libc::kill(pid, 0) } == 0;
        answered || io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
    }
    #[cfg(windows)]
    {
        windows::is_process_running(pid)
    }
}

/// Asks process `pid` and everything it started to stop: `SIGTERM` to its
/// process group on Unix (the child must lead one), a console `Ctrl+Break`
/// to its process group on Windows (the child must have been started with
/// `CREATE_NEW_PROCESS_GROUP`, see [`new_process_group`]).
pub fn terminate_tree(pid: u32) -> io::Result<()> {
    #[cfg(unix)]
    {
        let pid = libc::pid_t::try_from(pid).map_err(io::Error::other)?;
        // SAFETY: a plain syscall on the caller's own un-reaped child group.
        if unsafe { libc::kill(-pid, libc::SIGTERM) } != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
    #[cfg(windows)]
    {
        windows::ctrl_break(pid)
    }
}

/// Kills process `pid` and everything it started, at once: `SIGKILL` to its
/// process group on Unix, `taskkill /T /F` on Windows (which walks the
/// parent links, so it needs no group).
pub fn kill_tree(pid: u32) -> io::Result<()> {
    #[cfg(unix)]
    {
        let pid = libc::pid_t::try_from(pid).map_err(io::Error::other)?;
        // SAFETY: a plain syscall on the caller's own un-reaped child group.
        if unsafe { libc::kill(-pid, libc::SIGKILL) } != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
    #[cfg(windows)]
    {
        let status = command("taskkill")
            .args(["/T", "/F", "/PID", &pid.to_string()])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()?;
        if status.success() {
            Ok(())
        } else {
            Err(io::Error::other(format!("taskkill exited with {status}")))
        }
    }
}

/// `std::process::Command::new(program)` that opens no console window on
/// Windows (a GUI app's console child otherwise gets one of its own).
pub fn command(program: impl AsRef<std::ffi::OsStr>) -> std::process::Command {
    #[allow(clippy::disallowed_methods)]
    let mut command = std::process::Command::new(program);
    command.no_window();
    command
}

/// [`command`] for Tokio.
pub fn async_command(program: impl AsRef<std::ffi::OsStr>) -> tokio::process::Command {
    #[allow(clippy::disallowed_methods)]
    let mut command = tokio::process::Command::new(program);
    command.no_window();
    command
}

/// `std::fs::canonicalize`, without the `\\\\?\\` prefix Windows puts on
/// every result (`\\\\?\\C:\\repo`), which other paths, git's output, the
/// user and most programs do not use. A path that needs the prefix (too long,
/// or a name Windows reserves) keeps it.
pub fn canonicalize(path: impl AsRef<Path>) -> io::Result<std::path::PathBuf> {
    let resolved = std::fs::canonicalize(path)?;
    #[cfg(windows)]
    {
        Ok(windows::strip_verbatim(resolved))
    }
    #[cfg(not(windows))]
    {
        Ok(resolved)
    }
}

/// A DWORD under `HKEY_CURRENT_USER\\<key>`; `None` when it is not set.
#[cfg(windows)]
pub fn user_registry_dword(key: &str, value: &str) -> Option<u32> {
    use windows_sys::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW};
    let wide = |text: &str| text.encode_utf16().chain([0]).collect::<Vec<u16>>();
    let (key, value) = (wide(key), wide(value));
    let mut data: u32 = 0;
    let mut size = std::mem::size_of::<u32>() as u32;
    // SAFETY: valid wide strings; `data` holds the DWORD `size` names.
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            key.as_ptr(),
            value.as_ptr(),
            RRF_RT_REG_DWORD,
            std::ptr::null_mut(),
            (&mut data as *mut u32).cast(),
            &mut size,
        )
    };
    (status == 0).then_some(data)
}

/// The file names a CLI called `name` may have in a folder: itself on Unix;
/// on Windows `name.exe`, then the `name.cmd` / `name.bat` shims npm and
/// other installers write (never the extension-less POSIX script npm writes
/// beside them).
pub fn executable_names(name: &str) -> Vec<String> {
    if cfg!(windows) && std::path::Path::new(name).extension().is_none() {
        ["exe", "cmd", "bat"]
            .iter()
            .map(|ext| format!("{name}.{ext}"))
            .collect()
    } else {
        vec![name.to_string()]
    }
}

/// What to run for the CLI at `program`, and the arguments that go before
/// the caller's. On Windows an npm `.cmd` shim becomes the Node script it
/// wraps: `cmd.exe` cannot be handed every argument (Rust refuses a prompt
/// with a newline for a batch file), Node can. Anything else runs as is.
pub fn launch_of(program: &Path) -> (std::path::PathBuf, Vec<std::ffi::OsString>) {
    #[cfg(windows)]
    if let Some(launch) = windows::node_shim(program) {
        return launch;
    }
    (program.to_path_buf(), Vec::new())
}

/// [`command`] for a CLI the resolver found, through [`launch_of`].
pub fn program_command(program: impl AsRef<Path>) -> std::process::Command {
    let (program, prefix) = launch_of(program.as_ref());
    let mut command = command(program);
    command.args(prefix);
    command
}

/// [`program_command`] for Tokio.
pub fn async_program_command(program: impl AsRef<Path>) -> tokio::process::Command {
    let (program, prefix) = launch_of(program.as_ref());
    let mut command = async_command(program);
    command.args(prefix);
    command
}

/// Spawn settings every background child needs on each OS.
pub trait CommandExt {
    /// Windows: no console window flashes up for a console program started
    /// from the GUI. Elsewhere nothing.
    fn no_window(&mut self) -> &mut Self;
    /// Starts the child as the leader of a process group of its own, so
    /// [`terminate_tree`] / [`kill_tree`] reach what it starts too.
    fn new_process_group(&mut self) -> &mut Self;
}

impl CommandExt for std::process::Command {
    fn no_window(&mut self) -> &mut Self {
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt as _;
            self.creation_flags(windows::CREATE_NO_WINDOW);
        }
        self
    }

    fn new_process_group(&mut self) -> &mut Self {
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt as _;
            self.process_group(0);
        }
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt as _;
            self.creation_flags(windows::CREATE_NO_WINDOW | windows::CREATE_NEW_PROCESS_GROUP);
        }
        self
    }
}

impl CommandExt for tokio::process::Command {
    fn no_window(&mut self) -> &mut Self {
        #[cfg(windows)]
        self.creation_flags(windows::CREATE_NO_WINDOW);
        self
    }

    fn new_process_group(&mut self) -> &mut Self {
        #[cfg(unix)]
        self.process_group(0);
        #[cfg(windows)]
        self.creation_flags(windows::CREATE_NO_WINDOW | windows::CREATE_NEW_PROCESS_GROUP);
        self
    }
}

/// The script a shim's last `"%dp0%\…"` (or `"%~dp0\…"`) names, when it is
/// JavaScript that exists.
#[cfg_attr(not(windows), allow(dead_code))]
fn shim_script(text: &str, dir: &Path) -> Option<std::path::PathBuf> {
    let mut found = None;
    for marker in ["\"%dp0%\\", "\"%~dp0\\"] {
        let mut rest = text;
        while let Some(at) = rest.find(marker) {
            let after = &rest[at + marker.len()..];
            let Some(end) = after.find('"') else { break };
            found = Some(after[..end].to_string());
            rest = &after[end..];
        }
    }
    let relative = found?;
    let lower = relative.to_ascii_lowercase();
    if ![".js", ".cjs", ".mjs"]
        .iter()
        .any(|ext| lower.ends_with(ext))
    {
        return None;
    }
    let script = dir.join(relative);
    script.is_file().then_some(script)
}

#[cfg(windows)]
mod windows {
    use std::ffi::OsString;
    use std::io;
    use std::path::{Path, PathBuf};

    use windows_sys::Win32::Foundation::{CloseHandle, ERROR_ACCESS_DENIED, STILL_ACTIVE};
    use windows_sys::Win32::System::Console::{CTRL_BREAK_EVENT, GenerateConsoleCtrlEvent};
    use windows_sys::Win32::System::Threading::{
        GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    };

    pub const CREATE_NO_WINDOW: u32 = windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;
    pub const CREATE_NEW_PROCESS_GROUP: u32 =
        windows_sys::Win32::System::Threading::CREATE_NEW_PROCESS_GROUP;

    pub fn is_process_running(pid: u32) -> bool {
        // SAFETY: OpenProcess takes plain values; a null handle is checked.
        let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
        if handle.is_null() {
            return io::Error::last_os_error().raw_os_error() == Some(ERROR_ACCESS_DENIED as i32);
        }
        let mut code = 0u32;
        // SAFETY: `handle` is a live process handle we own; `code` outlives the call.
        let ok = unsafe { GetExitCodeProcess(handle, &mut code) } != 0;
        // SAFETY: closes the handle opened above exactly once.
        unsafe { CloseHandle(handle) };
        !ok || code == STILL_ACTIVE as u32
    }

    /// `node <script>` for an npm `cmd-shim` (`"%_prog%" "%dp0%\…\cli.js" %*`):
    /// the shim folder's own `node.exe` when it has one, else the first on
    /// PATH. `None` for anything else.
    pub fn node_shim(program: &Path) -> Option<(PathBuf, Vec<OsString>)> {
        let ext = program.extension()?.to_str()?.to_ascii_lowercase();
        if ext != "cmd" && ext != "bat" {
            return None;
        }
        let meta = std::fs::metadata(program).ok()?;
        if meta.len() > 16 * 1024 {
            return None;
        }
        let text = std::fs::read_to_string(program).ok()?;
        let dir = program.parent()?;
        let script = super::shim_script(&text, dir)?;
        let node = Some(dir.join("node.exe"))
            .filter(|node| node.is_file())
            .or_else(node_on_path)?;
        Some((node, vec![script.into_os_string()]))
    }

    fn node_on_path() -> Option<PathBuf> {
        let path = std::env::var_os("PATH")?;
        std::env::split_paths(&path)
            .map(|dir| dir.join("node.exe"))
            .find(|node| node.is_file())
    }

    /// `\\\\?\\C:\\a` as `C:\\a` and `\\\\?\\UNC\\host\\share` as `\\\\host\\share`, when
    /// that names the same file (short enough, no reserved names).
    pub fn strip_verbatim(path: PathBuf) -> PathBuf {
        let Some(text) = path.to_str() else {
            return path;
        };
        let plain = if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
            format!(r"\\{rest}")
        } else if let Some(rest) = text.strip_prefix(r"\\?\") {
            let bytes = rest.as_bytes();
            if bytes.len() < 3 || !bytes[0].is_ascii_alphabetic() || &bytes[1..3] != b":\\" {
                return path;
            }
            rest.to_string()
        } else {
            return path;
        };
        const RESERVED: [&str; 22] = [
            "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7",
            "COM8", "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
        ];
        let reserved = plain.split('\\').any(|part| {
            let stem = part.split('.').next().unwrap_or(part).trim_end();
            part.ends_with(['.', ' ']) || RESERVED.iter().any(|r| r.eq_ignore_ascii_case(stem))
        });
        if plain.len() >= 260 || reserved {
            return path;
        }
        PathBuf::from(plain)
    }

    pub fn ctrl_break(pid: u32) -> io::Result<()> {
        // SAFETY: plain values; the group id is the child's pid, which leads
        // the group `CREATE_NEW_PROCESS_GROUP` made.
        if unsafe { GenerateConsoleCtrlEvent(CTRL_BREAK_EVENT, pid) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_npm_shim_names_its_node_script() {
        let dir = std::env::temp_dir().join(format!("bc-shim-{}", std::process::id()));
        let script = dir.join("node_modules/@anthropic-ai/claude-code/cli.js");
        std::fs::create_dir_all(script.parent().unwrap()).unwrap();
        std::fs::write(&script, "").unwrap();
        let shim = "@ECHO off\r\nGOTO start\r\n:start\r\nSETLOCAL\r\n\
            endLocal & goto #_undefined_# 2>NUL || title %COMSPEC% & \"%_prog%\"  \
            \"%dp0%\\node_modules/@anthropic-ai/claude-code/cli.js\" %*\r\n";
        assert_eq!(shim_script(shim, &dir), Some(script.clone()));
        // A shim for a native program (no script) is run as it is.
        assert_eq!(shim_script("\"%dp0%\\bin\\tool.exe\" %*", &dir), None);
        assert_eq!(shim_script("echo hi", &dir), None);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn this_process_runs() {
        assert!(is_process_running(std::process::id()));
    }

    #[test]
    fn private_files_are_owner_only() {
        let dir = std::env::temp_dir().join(format!("bc-platform-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("secret");
        let _ = std::fs::remove_file(&path);
        std::io::Write::write_all(
            &mut private_options()
                .write(true)
                .create_new(true)
                .open(&path)
                .unwrap(),
            b"x",
        )
        .unwrap();
        assert!(is_owner_only(&std::fs::metadata(&path).unwrap()));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
