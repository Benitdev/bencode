//! A session's pseudo-terminal and the shell on it, for the host: `openpty`
//! and a login shell on Unix, ConPTY (through `portable-pty`) and
//! PowerShell on Windows. Both give the host the same handful of calls.

use std::io::Read;

use anyhow::Result;

use super::protocol::AttachRequest;

#[cfg(unix)]
pub use unix::Pty;
#[cfg(windows)]
pub use windows::Pty;

/// What every backend offers the host.
pub trait Backend: Sized + Send + Sync {
    /// Opens a terminal of the request's size and starts the shell on it.
    fn spawn(request: &AttachRequest) -> Result<Self>;
    fn pid(&self) -> u32;
    /// The shell's output, read until it ends; taken once.
    fn reader(&self) -> Result<Box<dyn Read + Send>>;
    fn write(&self, bytes: &[u8]);
    fn resize(&self, cols: u16, rows: u16);
    /// Ends the shell and what it runs, as closing a terminal window does.
    fn hang_up(&self);
    /// Ends the shell and its process group at once, with no say in it (a
    /// duplicate no one will see).
    fn kill(&self);
    /// After the output ended: the shell's exit code (-1 when unknown).
    fn reap(&self) -> i32;
}

#[cfg(unix)]
mod unix {
    use std::fs::File;
    use std::io::{self, Read};
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
    use std::os::unix::process::CommandExt as _;
    use std::path::Path;
    use std::process::{Child, Command, Stdio};
    use std::sync::Mutex;

    use anyhow::{Context as _, Result};

    use super::super::host::lock;
    use super::super::protocol::AttachRequest;
    use super::Backend;

    pub struct Pty {
        pid: u32,
        master: OwnedFd,
        child: Mutex<Option<Child>>,
    }

    impl Backend for Pty {
        fn spawn(request: &AttachRequest) -> Result<Self> {
            let mut size = libc::winsize {
                ws_row: request.rows.max(1),
                ws_col: request.cols.max(1),
                ws_xpixel: 0,
                ws_ypixel: 0,
            };
            let (mut master, mut slave): (RawFd, RawFd) = (-1, -1);
            // SAFETY: `openpty` fills the two descriptors; no name buffer.
            let opened = unsafe {
                libc::openpty(
                    &mut master,
                    &mut slave,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    &mut size,
                )
            };
            if opened != 0 {
                return Err(io::Error::last_os_error()).context("openpty");
            }
            // SAFETY: both were just opened and are owned here.
            let (master, slave) =
                unsafe { (OwnedFd::from_raw_fd(master), OwnedFd::from_raw_fd(slave)) };
            // No other shell may inherit them: a session ends when its master
            // reads end of file, which another holder of the slave would stop.
            for fd in [&master, &slave] {
                // SAFETY: `fcntl` on descriptors owned here.
                unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_SETFD, libc::FD_CLOEXEC) };
            }
            set_utf8(&master);

            let user = ShellUser::from_env();
            let mut command = shell_command(&user);
            command
                .stdin(Stdio::from(slave.try_clone()?))
                .stdout(Stdio::from(slave.try_clone()?))
                .stderr(Stdio::from(slave))
                .env("USER", &user.name)
                .env("HOME", &user.home)
                .envs(request.env.iter().map(|(k, v)| (k.as_str(), v.as_str())));
            let cwd = Path::new(&request.cwd);
            command.current_dir(if cwd.is_dir() {
                cwd
            } else {
                Path::new(&user.home)
            });
            // SAFETY: only async-signal-safe calls between fork and exec.
            unsafe {
                command.pre_exec(|| {
                    if libc::setsid() == -1 {
                        return Err(io::Error::last_os_error());
                    }
                    if libc::ioctl(0, libc::TIOCSCTTY as _, 0) == -1 {
                        return Err(io::Error::last_os_error());
                    }
                    for signal in [
                        libc::SIGCHLD,
                        libc::SIGHUP,
                        libc::SIGINT,
                        libc::SIGQUIT,
                        libc::SIGTERM,
                        libc::SIGALRM,
                        libc::SIGPIPE,
                    ] {
                        libc::signal(signal, libc::SIG_DFL);
                    }
                    Ok(())
                });
            }
            let child = command.spawn().context("could not start the shell")?;
            Ok(Self {
                pid: child.id(),
                master,
                child: Mutex::new(Some(child)),
            })
        }

        fn pid(&self) -> u32 {
            self.pid
        }

        fn reader(&self) -> Result<Box<dyn Read + Send>> {
            Ok(Box::new(Master(File::from(self.master.try_clone()?))))
        }

        fn write(&self, mut bytes: &[u8]) {
            while !bytes.is_empty() {
                // SAFETY: writes from `bytes`, at most its length.
                let written = unsafe {
                    libc::write(self.master.as_raw_fd(), bytes.as_ptr().cast(), bytes.len())
                };
                if written < 0 {
                    let err = io::Error::last_os_error();
                    if err.kind() == io::ErrorKind::Interrupted {
                        continue;
                    }
                    log::debug!("pty host: input for {} lost: {err}", self.pid);
                    return;
                }
                bytes = &bytes[written as usize..];
            }
        }

        fn resize(&self, cols: u16, rows: u16) {
            let size = libc::winsize {
                ws_row: rows.max(1),
                ws_col: cols.max(1),
                ws_xpixel: 0,
                ws_ypixel: 0,
            };
            // SAFETY: `TIOCSWINSZ` reads the winsize given.
            if unsafe { libc::ioctl(self.master.as_raw_fd(), libc::TIOCSWINSZ, &size) } == -1 {
                log::debug!(
                    "pty host: resize of {}: {}",
                    self.pid,
                    io::Error::last_os_error()
                );
            }
        }

        /// `login` (or the shell) gets SIGHUP, and its session's jobs with it.
        fn hang_up(&self) {
            // A shell that has ended is reaped (`reap`), and its pid may be
            // another process's by now.
            let child = lock(&self.child);
            if child.is_none() {
                return;
            }
            // SAFETY: `spawn` calls `setsid()`, so `self.pid` leads its own
            // process group and has not yet been reaped while `self.child` is
            // `Some`. Signal `-pid` so foreground/background jobs get SIGHUP too.
            let pid = self.pid as libc::pid_t;
            if unsafe { libc::kill(-pid, libc::SIGHUP) } == -1 {
                let err = io::Error::last_os_error();
                if err.raw_os_error() == Some(libc::ESRCH) {
                    // Fallback if the process group is already gone.
                    let _ = unsafe { libc::kill(pid, libc::SIGHUP) };
                } else {
                    log::debug!("pty host: SIGHUP to group -{}: {err}", self.pid);
                }
            }
        }

        fn kill(&self) {
            let child = lock(&self.child);
            if child.is_none() {
                return;
            }
            // SAFETY: as in `hang_up`: a group the shell leads, not reaped.
            let pid = self.pid as libc::pid_t;
            if unsafe { libc::kill(-pid, libc::SIGKILL) } == -1 {
                // SAFETY: the shell itself, still not reaped.
                let _ = unsafe { libc::kill(pid, libc::SIGKILL) };
            }
        }

        fn reap(&self) -> i32 {
            // Taken before the wait, not held through it: from here on the
            // pid is not signalled (`hang_up`), as it is another process's
            // once the shell is reaped.
            let child = lock(&self.child).take();
            child
                .and_then(|mut child| child.wait().ok())
                .map_or(-1, |status| status.code().unwrap_or(-1))
        }
    }

    /// The master's reads, with EIO (every holder of the slave gone) as the
    /// end of the output.
    struct Master(File);

    impl Read for Master {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            loop {
                match self.0.read(buf) {
                    Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
                    Err(err) if err.raw_os_error() == Some(libc::EIO) => return Ok(0),
                    other => return other,
                }
            }
        }
    }

    fn set_utf8(master: &OwnedFd) {
        // SAFETY: `tcgetattr` fills the zeroed termios; `tcsetattr` reads it.
        unsafe {
            let mut termios: libc::termios = std::mem::zeroed();
            if libc::tcgetattr(master.as_raw_fd(), &mut termios) == 0 {
                termios.c_iflag |= libc::IUTF8;
                libc::tcsetattr(master.as_raw_fd(), libc::TCSANOW, &termios);
            }
        }
    }

    struct ShellUser {
        name: String,
        home: String,
        shell: String,
    }

    impl ShellUser {
        fn from_env() -> Self {
            let var = |key: &str| std::env::var(key).ok().filter(|v| !v.is_empty());
            Self {
                name: var("USER").unwrap_or_else(|| "root".into()),
                home: var("HOME").unwrap_or_else(|| "/".into()),
                shell: var("SHELL").unwrap_or_else(|| "/bin/zsh".into()),
            }
        }
    }

    /// Alacritty's `default_shell_command`, as bencode-ui's terminal ran it:
    /// on macOS `login`, so the shell is a login shell on its own tty session.
    #[cfg(target_os = "macos")]
    fn shell_command(user: &ShellUser) -> Command {
        let name = user.shell.rsplit('/').next().unwrap_or("zsh");
        let exec = format!("exec -a -{name} {}", user.shell);
        let hushed = Path::new(&user.home).join(".hushlogin").exists();
        let mut command = bencode_core::platform::command("/usr/bin/login");
        command.args([
            if hushed { "-qflp" } else { "-flp" },
            &user.name,
            "/bin/zsh",
            "-fc",
            &exec,
        ]);
        command
    }

    #[cfg(not(target_os = "macos"))]
    fn shell_command(user: &ShellUser) -> Command {
        bencode_core::platform::command(&user.shell)
    }
}

#[cfg(windows)]
mod windows {
    use std::io::{Read, Write};
    use std::path::{Path, PathBuf};
    use std::sync::{Arc, Condvar, Mutex};

    use anyhow::{Context as _, Result, anyhow};
    use portable_pty::{CommandBuilder, MasterPty, PtySize, native_pty_system};

    use super::super::host::lock;
    use super::super::protocol::AttachRequest;
    use super::Backend;

    /// Wraps the user's prompt (their profile's, oh-my-posh's…) so each
    /// prompt writes the shell's folder to `$env:BENCODE_CWD_DIR\cwd-<pid>`,
    /// where the dock reads it: PowerShell's `cd` does not move the
    /// process's own folder, so nothing else can tell.
    const CWD_HOOK: &str = concat!(
        "$global:__bencodePrompt = $function:prompt; ",
        "function global:prompt { ",
        "try { [IO.File]::WriteAllText((Join-Path $env:BENCODE_CWD_DIR ('cwd-' + $PID)), ",
        "$executionContext.SessionState.Path.CurrentFileSystemLocation.ProviderPath) } catch {}; ",
        "& $global:__bencodePrompt }"
    );

    /// The shell's exit code once it has ended, and a wake for `reap`.
    type Exit = Arc<(Mutex<Option<i32>>, Condvar)>;

    pub struct Pty {
        pid: u32,
        /// Dropped once the shell ends: closing the pseudo-console is what
        /// ends the output's pipe (ConPTY does not end it on its own).
        master: Arc<Mutex<Option<Box<dyn MasterPty + Send>>>>,
        reader: Mutex<Option<Box<dyn Read + Send>>>,
        writer: Mutex<Box<dyn Write + Send>>,
        exit: Exit,
    }

    impl Backend for Pty {
        fn spawn(request: &AttachRequest) -> Result<Self> {
            let pair = native_pty_system()
                .openpty(size(request.cols, request.rows))
                .map_err(|err| anyhow!("could not open a pseudo-console: {err}"))?;
            let (program, hooked) = shell();
            let mut command = CommandBuilder::new(&program);
            if hooked {
                command.args(["-NoLogo", "-NoExit", "-Command", CWD_HOOK]);
            }
            for (key, value) in &request.env {
                command.env(key, value);
            }
            command.env("BENCODE_CWD_DIR", crate::storage::runtime_dir());
            let cwd = Path::new(&request.cwd);
            let home = bencode_core::paths::home().unwrap_or_else(|| PathBuf::from("C:\\"));
            command.cwd(if cwd.is_dir() { cwd } else { home.as_path() });
            let mut child = pair
                .slave
                .spawn_command(command)
                .map_err(|err| anyhow!("could not start {}: {err}", program.display()))?;
            // Only the shell holds the console's input side now.
            drop(pair.slave);
            let pid = child.process_id().context("the shell has no process id")?;
            let reader = pair
                .master
                .try_clone_reader()
                .map_err(|err| anyhow!("pseudo-console output: {err}"))?;
            let writer = pair
                .master
                .take_writer()
                .map_err(|err| anyhow!("pseudo-console input: {err}"))?;
            let master = Arc::new(Mutex::new(Some(pair.master)));
            let exit: Exit = Arc::new((Mutex::new(None), Condvar::new()));
            {
                let (master, exit) = (master.clone(), exit.clone());
                std::thread::Builder::new()
                    .name(format!("pty-wait-{pid}"))
                    .spawn(move || {
                        let code = child.wait().map_or(-1, |status| status.exit_code() as i32);
                        *lock(&exit.0) = Some(code);
                        exit.1.notify_all();
                        lock(&master).take();
                    })
                    .context("could not watch the shell")?;
            }
            Ok(Self {
                pid,
                master,
                reader: Mutex::new(Some(reader)),
                writer: Mutex::new(writer),
                exit,
            })
        }

        fn pid(&self) -> u32 {
            self.pid
        }

        fn reader(&self) -> Result<Box<dyn Read + Send>> {
            lock(&self.reader)
                .take()
                .context("the session's output is already read")
        }

        fn write(&self, bytes: &[u8]) {
            let mut writer = lock(&self.writer);
            if let Err(err) = writer.write_all(bytes).and_then(|()| writer.flush()) {
                log::debug!("pty host: input for {} lost: {err}", self.pid);
            }
        }

        fn resize(&self, cols: u16, rows: u16) {
            if let Some(master) = lock(&self.master).as_ref()
                && let Err(err) = master.resize(size(cols, rows))
            {
                log::debug!("pty host: resize of {}: {err}", self.pid);
            }
        }

        /// The shell and everything it started.
        fn hang_up(&self) {
            if lock(&self.exit.0).is_some() {
                return;
            }
            if let Err(err) = bencode_core::platform::kill_tree(self.pid) {
                log::debug!("pty host: ending {}: {err}", self.pid);
            }
        }

        fn kill(&self) {
            // `hang_up` already ends the tree outright here.
            self.hang_up();
        }

        fn reap(&self) -> i32 {
            // What the prompt hook wrote for this shell.
            let cwd = crate::storage::runtime_dir().join(format!("cwd-{}", self.pid));
            if let Err(err) = std::fs::remove_file(&cwd)
                && err.kind() != std::io::ErrorKind::NotFound
            {
                log::debug!("pty host: could not remove {}: {err}", cwd.display());
            }
            let (code, ended) = &*self.exit;
            let code = lock(code);
            let (code, _) = ended
                .wait_timeout_while(code, std::time::Duration::from_secs(5), |code| {
                    code.is_none()
                })
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            code.unwrap_or(-1)
        }
    }

    fn size(cols: u16, rows: u16) -> PtySize {
        PtySize {
            rows: rows.max(1),
            cols: cols.max(1),
            pixel_width: 0,
            pixel_height: 0,
        }
    }

    /// PowerShell 7 when installed, else Windows PowerShell; both take the
    /// folder hook. `%ComSpec%` (cmd) only when neither is found.
    fn shell() -> (PathBuf, bool) {
        let path = std::env::var_os("PATH").unwrap_or_default();
        for name in ["pwsh.exe", "powershell.exe"] {
            if let Some(found) = std::env::split_paths(&path)
                .map(|dir| dir.join(name))
                .find(|candidate| candidate.is_file())
            {
                return (found, true);
            }
        }
        let system = std::env::var_os("SystemRoot")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("C:\\Windows"));
        let powershell = system.join(r"System32\WindowsPowerShell\v1.0\powershell.exe");
        if powershell.is_file() {
            return (powershell, true);
        }
        let cmd = std::env::var_os("ComSpec")
            .map(PathBuf::from)
            .unwrap_or_else(|| system.join(r"System32\cmd.exe"));
        (cmd, false)
    }

    #[cfg(test)]
    mod tests {
        #[test]
        fn the_hook_wraps_the_prompt_it_found() {
            let hook = super::CWD_HOOK;
            assert!(hook.starts_with("$global:__bencodePrompt = $function:prompt;"));
            assert!(hook.contains("BENCODE_CWD_DIR"));
            assert!(hook.ends_with("& $global:__bencodePrompt }"));
        }
    }
}
