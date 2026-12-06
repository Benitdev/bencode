//! The PATH the user's own terminal has. An app started from Finder, and a
//! daemon SSH starts, inherit a bare one (`/usr/bin:/bin:…`), so a git hook
//! that runs `php`, `node` or `npx` from Homebrew or an installer's folder
//! fails there though it works in the terminal.
//!
//! Windows keeps PATH in the registry rather than in shell rc files; a GUI
//! app inherits Explorer's copy, which misses what an installer added after
//! Explorer started. There the registry's current value is read instead.

use std::ffi::OsString;
#[cfg(unix)]
use std::io::Read;
use std::path::PathBuf;
#[cfg(unix)]
use std::process::{Child, Stdio};
use std::sync::OnceLock;
#[cfg(unix)]
use std::sync::mpsc;
#[cfg(unix)]
use std::time::{Duration, Instant};

static LOGIN: OnceLock<OsString> = OnceLock::new();

#[cfg(unix)]
/// Set while the shell runs, so a slow `.zshrc` can skip what a PATH does
/// not need (`[[ -n $BENCODE_RESOLVING_ENVIRONMENT ]] && return`).
const RESOLVING: &str = "BENCODE_RESOLVING_ENVIRONMENT";
#[cfg(unix)]
/// Around the PATH in the shell's output: an rc file may print its own.
const MARK: &str = "__BENCODE_PATH__";
#[cfg(unix)]
/// Longer than any rc file the user would wait for in a terminal.
const TIMEOUT: Duration = Duration::from_secs(5);

/// The login shell's PATH, then this process's folders it lacks. `None`
/// when the shell cannot say. Runs the shell: never on the UI thread.
#[cfg(unix)]
pub fn read() -> Option<OsString> {
    let shell = std::env::var("SHELL").unwrap_or_else(|_| "/bin/sh".into());
    // Interactive as well: nvm, pyenv and conda add their folders in
    // `.zshrc`, which a login shell alone does not read.
    let login = shell_path(&shell, "-ilc").or_else(|| shell_path(&shell, "-lc"))?;
    let current = std::env::var_os("PATH").unwrap_or_default();
    join(std::env::split_paths(&login).chain(std::env::split_paths(&current)))
}

/// The registry's PATH (the machine's, then the user's, as Windows builds
/// a new session's), then this process's folders it lacks.
#[cfg(windows)]
pub fn read() -> Option<OsString> {
    let machine = registry::path_value(registry::Scope::Machine);
    let user = registry::path_value(registry::Scope::User);
    if machine.is_none() && user.is_none() {
        return None;
    }
    let current = std::env::var_os("PATH").unwrap_or_default();
    let registry = [machine, user].into_iter().flatten();
    join(
        registry
            .flat_map(|value| std::env::split_paths(&value).collect::<Vec<_>>())
            .chain(std::env::split_paths(&current)),
    )
}

#[cfg(windows)]
mod registry {
    use std::ffi::OsString;
    use std::os::windows::ffi::{OsStrExt as _, OsStringExt as _};

    use windows_sys::Win32::System::Registry::{
        HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, RRF_RT_REG_EXPAND_SZ, RRF_RT_REG_SZ,
        RegGetValueW,
    };

    pub enum Scope {
        Machine,
        User,
    }

    fn wide(text: &str) -> Vec<u16> {
        std::ffi::OsStr::new(text)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect()
    }

    /// `Path` under the scope's environment key, its `%VARS%` expanded.
    pub fn path_value(scope: Scope) -> Option<OsString> {
        let (root, key): (HKEY, &str) = match scope {
            Scope::Machine => (
                HKEY_LOCAL_MACHINE,
                r"SYSTEM\CurrentControlSet\Control\Session Manager\Environment",
            ),
            Scope::User => (HKEY_CURRENT_USER, "Environment"),
        };
        let (key, value) = (wide(key), wide("Path"));
        let flags = RRF_RT_REG_SZ | RRF_RT_REG_EXPAND_SZ;
        let mut bytes = 0u32;
        // SAFETY: null data asks only for the size, written to `bytes`.
        let status = unsafe {
            RegGetValueW(
                root,
                key.as_ptr(),
                value.as_ptr(),
                flags,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                &mut bytes,
            )
        };
        if status != 0 || bytes == 0 {
            return None;
        }
        let mut buf = vec![0u16; (bytes as usize).div_ceil(2)];
        let mut bytes = (buf.len() * 2) as u32;
        // SAFETY: `buf` holds `bytes` bytes; the call writes at most that.
        let status = unsafe {
            RegGetValueW(
                root,
                key.as_ptr(),
                value.as_ptr(),
                flags,
                std::ptr::null_mut(),
                buf.as_mut_ptr().cast(),
                &mut bytes,
            )
        };
        if status != 0 {
            return None;
        }
        let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        Some(OsString::from_wide(&buf[..len]))
    }
}

#[cfg(unix)]
/// The PATH `shell flags` prints, or `None` when it fails, prints none or
/// outlasts `TIMEOUT`.
fn shell_path(shell: &str, flags: &str) -> Option<String> {
    let mut command = crate::platform::command(shell);
    command
        .args([flags, &format!("printf '{MARK}%s{MARK}' \"$PATH\"")])
        .env(RESOLVING, "1")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    // A session of its own: an interactive shell would otherwise take the
    // terminal BenCode was started from, and the timeout ends all it started.
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        // SAFETY: `setsid` is async-signal-safe.
        unsafe {
            command.pre_exec(|| {
                if libc::setsid() == -1 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
    }
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(err) => {
            log::warn!("cannot run {shell}: {err}; keeping PATH");
            return None;
        }
    };
    let mut stdout = child.stdout.take()?;
    // Read apart from the wait: a chatty rc file could fill the pipe.
    let (sent, output) = mpsc::channel();
    std::thread::spawn(move || {
        let mut out = Vec::new();
        let _ = sent.send(stdout.read_to_end(&mut out).map(|_| out));
    });
    let deadline = Instant::now() + TIMEOUT;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(10)),
            Ok(None) => {
                log::warn!("{shell} {flags} took over {TIMEOUT:?}; stopped it");
                stop(&mut child);
                return None;
            }
            Err(err) => {
                log::warn!("cannot wait for {shell} {flags}: {err}");
                stop(&mut child);
                return None;
            }
        }
    };
    if !status.success() {
        log::warn!("{shell} {flags} exited with {status}");
        return None;
    }
    // Something the rc file left running may hold the pipe open.
    let wait = deadline.saturating_duration_since(Instant::now());
    let out = match output.recv_timeout(wait) {
        Ok(Ok(out)) => out,
        Ok(Err(err)) => {
            log::warn!("cannot read {shell} {flags}: {err}");
            return None;
        }
        Err(_) => {
            log::warn!("{shell} {flags} left its output open");
            return None;
        }
    };
    let path = between_marks(&String::from_utf8_lossy(&out));
    if path.is_none() {
        log::warn!("{shell} {flags} printed no PATH");
    }
    path
}

#[cfg(unix)]
/// The text between the first two `MARK`s, when it is one non-empty line.
fn between_marks(output: &str) -> Option<String> {
    let (_, rest) = output.split_once(MARK)?;
    let (path, _) = rest.split_once(MARK)?;
    (!path.is_empty() && !path.contains('\n')).then(|| path.to_string())
}

/// Kills the shell and everything in its session, and reaps it.
#[cfg(unix)]
fn stop(child: &mut Child) {
    if let Ok(group) = i32::try_from(child.id()) {
        // SAFETY: a plain syscall; the group is the session `setsid` made.
        unsafe { libc::kill(-group, libc::SIGKILL) };
    }
    if let Err(err) = child.kill() {
        log::debug!("shell already gone: {err}");
    }
    if let Err(err) = child.wait() {
        log::warn!("cannot reap the shell: {err}");
    }
}

/// Reads the login shell's PATH on a thread of its own, so the launches
/// after it (`path`) get it without waiting for the shell.
pub fn resolve_in_background() {
    let spawned = std::thread::Builder::new()
        .name("login-path".into())
        .spawn(|| {
            LOGIN.get_or_init(|| read().unwrap_or_else(fallback));
        });
    if let Err(err) = spawned {
        log::warn!("cannot read the login shell's PATH: {err}");
    }
}

/// The PATH for a child that may run the user's tools (git's hooks): the
/// login shell's once read, until then this process's with the usual
/// install folders added. Never waits.
pub fn path() -> OsString {
    LOGIN.get().cloned().unwrap_or_else(fallback)
}

/// This process's PATH, then `~/.local/bin`, Homebrew's and the system's.
#[cfg(unix)]
fn fallback() -> OsString {
    let current = std::env::var_os("PATH").unwrap_or_default();
    let local = crate::paths::home_os().map(|home| PathBuf::from(home).join(".local/bin"));
    let usual = ["/opt/homebrew/bin", "/usr/local/bin", "/usr/bin", "/bin"].map(PathBuf::from);
    let dirs = std::env::split_paths(&current).chain(local).chain(usual);
    join(dirs).unwrap_or(current)
}

/// This process's PATH, then where the agent CLIs' installers put them:
/// `%USERPROFILE%\.local\bin` (Claude Code's native installer) and
/// `%APPDATA%\npm` (`npm install -g`).
#[cfg(windows)]
fn fallback() -> OsString {
    let current = std::env::var_os("PATH").unwrap_or_default();
    let local = std::env::var_os("USERPROFILE").map(|home| PathBuf::from(home).join(r".local\bin"));
    let npm = std::env::var_os("APPDATA").map(|dir| PathBuf::from(dir).join("npm"));
    let dirs = std::env::split_paths(&current).chain(local).chain(npm);
    join(dirs).unwrap_or(current)
}

/// The folders in order, each once.
fn join(dirs: impl Iterator<Item = PathBuf>) -> Option<OsString> {
    let mut unique: Vec<PathBuf> = Vec::new();
    for dir in dirs {
        if !dir.as_os_str().is_empty() && !unique.contains(&dir) {
            unique.push(dir);
        }
    }
    std::env::join_paths(unique).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn join_keeps_the_first_of_each_folder() {
        let dirs = ["/a", "/b", "/a", "", "/c", "/b"].map(PathBuf::from);
        let expected = std::env::join_paths(["/a", "/b", "/c"]).unwrap();
        assert_eq!(join(dirs.into_iter()), Some(expected));
    }

    #[cfg(unix)]
    #[test]
    fn between_marks_skips_what_the_rc_file_prints() {
        let out = format!("Welcome!\n{MARK}/a:/b{MARK}\nbye");
        assert_eq!(between_marks(&out), Some("/a:/b".into()));
        assert_eq!(between_marks(&format!("{MARK}{MARK}")), None);
        assert_eq!(between_marks(&format!("{MARK}/a\n/b{MARK}")), None);
        assert_eq!(between_marks("/a:/b"), None);
    }

    #[cfg(unix)]
    #[test]
    fn fallback_adds_homebrew_after_the_process_path() {
        let path = fallback();
        let dirs: Vec<PathBuf> = std::env::split_paths(&path).collect();
        assert!(dirs.contains(&PathBuf::from("/opt/homebrew/bin")));
        let current = std::env::var_os("PATH").unwrap_or_default();
        if let Some(first) = std::env::split_paths(&current).find(|d| !d.as_os_str().is_empty()) {
            assert_eq!(dirs.first(), Some(&first));
        }
    }
}
