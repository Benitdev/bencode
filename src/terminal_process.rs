//! What runs in a dock terminal, read from the kernel: the shell bencode-ui
//! started, the job in its foreground and the folder the shell is in.
//! MonoCode owns its PTY and asks it (`src-tauri/src/pty.rs`
//! `foreground_label`), and takes the folder from OSC 7; BenCode reads the
//! process the terminal host (`pty_host`) started for a tab instead.

/// The job in a terminal's foreground: its process group and the name
/// MonoCode shows for it (`vite`, `npm`, `cargo`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Foreground {
    pub pgid: u32,
    pub process: String,
}

/// One reading of a terminal's processes.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Probe {
    pub shell: Option<u32>,
    pub foreground: Option<Foreground>,
    pub cwd: Option<String>,
}

/// Reads the terminal whose process is `root`. `shell` is the shell found
/// by an earlier reading; `last` the foreground it saw, whose name is kept
/// while the same job runs so `ps` runs once per job.
pub fn probe(root: u32, shell: Option<u32>, last: Option<&Foreground>) -> Probe {
    let Some(shell) = shell.or_else(|| sys::shell(root)) else {
        return Probe::default();
    };
    let foreground = sys::foreground(shell).and_then(|pgid| match last {
        Some(last) if last.pgid == pgid => Some(last.clone()),
        _ => sys::args(pgid)
            .and_then(|args| command_label(&args))
            .filter(|name| !is_shell_name(name))
            .map(|process| Foreground { pgid, process }),
    });
    Probe {
        shell: Some(shell),
        foreground,
        cwd: sys::cwd(shell),
    }
}

/// The job in the foreground of `shell`'s terminal now, without running
/// anything: `last`'s name while it is the same job, else the process name.
pub fn foreground_now(shell: u32, last: Option<&Foreground>) -> Option<Foreground> {
    let pgid = sys::foreground(shell)?;
    if let Some(last) = last.filter(|last| last.pgid == pgid) {
        return Some(last.clone());
    }
    let process = sys::name(pgid).filter(|name| !is_shell_name(name))?;
    Some(Foreground { pgid, process })
}

/// MonoCode `command_label`: a command's name, or the script an
/// interpreter runs (`node /usr/local/bin/npm run build` is `npm`).
pub fn command_label(args: &str) -> Option<String> {
    let mut parts = args.split_whitespace();
    let base = file_name(parts.next()?)?;
    if is_interpreter(base) {
        for part in parts.filter(|part| !part.starts_with('-')) {
            let name = file_name(part)?;
            if !name.starts_with('-') {
                return Some(name.to_string());
            }
        }
    }
    Some(base.to_string())
}

fn file_name(path: &str) -> Option<&str> {
    std::path::Path::new(path)
        .file_name()
        .and_then(|name| name.to_str())
}

fn is_interpreter(name: &str) -> bool {
    matches!(
        name,
        "node" | "nodejs" | "python" | "python3" | "ruby" | "deno" | "bun"
    )
}

/// MonoCode `is_shell_name`, plus `login` (the process macOS runs the shell
/// under), a login shell's leading `-`, and Windows' shells.
fn is_shell_name(name: &str) -> bool {
    matches!(
        name.trim_start_matches('-'),
        "zsh"
            | "bash"
            | "sh"
            | "fish"
            | "nu"
            | "dash"
            | "ksh"
            | "tcsh"
            | "zsh5"
            | "login"
            | "cmd"
            | "powershell"
            | "pwsh"
    )
}

#[cfg(target_os = "macos")]
mod sys {
    use std::ffi::CStr;
    use std::mem::{size_of, zeroed};

    fn bsd_info(pid: u32) -> Option<libc::proc_bsdinfo> {
        // SAFETY: `proc_pidinfo` fills at most `size` bytes of the zeroed
        // struct, the layout its flavor names.
        let mut info: libc::proc_bsdinfo = unsafe { zeroed() };
        let size = size_of::<libc::proc_bsdinfo>() as libc::c_int;
        let read = unsafe {
            libc::proc_pidinfo(
                pid as libc::c_int,
                libc::PROC_PIDTBSDINFO,
                0,
                (&mut info as *mut libc::proc_bsdinfo).cast(),
                size,
            )
        };
        (read == size).then_some(info)
    }

    pub fn children(pid: u32) -> Vec<u32> {
        let mut pids = vec![0 as libc::pid_t; 256];
        // SAFETY: the buffer holds `pids.len()` pids and its size is in bytes.
        let count = unsafe {
            libc::proc_listchildpids(
                pid as libc::pid_t,
                pids.as_mut_ptr().cast(),
                (pids.len() * size_of::<libc::pid_t>()) as libc::c_int,
            )
        };
        if count < 0 {
            log::debug!("proc_listchildpids: {}", std::io::Error::last_os_error());
            return Vec::new();
        }
        pids.truncate(count as usize);
        pids.into_iter()
            .filter(|&pid| pid > 0)
            .map(|pid| pid as u32)
            .collect()
    }

    pub fn name(pid: u32) -> Option<String> {
        let mut buf = [0u8; 2 * libc::MAXCOMLEN + 1];
        // SAFETY: `proc_name` writes at most `buf.len()` bytes.
        let len = unsafe {
            libc::proc_name(
                pid as libc::c_int,
                buf.as_mut_ptr().cast(),
                buf.len() as u32,
            )
        };
        (len > 0).then(|| String::from_utf8_lossy(&buf[..len as usize]).into_owned())
    }

    /// The shell under `root`: macOS starts it through `login`, which
    /// waits on it as its one child.
    pub fn shell(root: u32) -> Option<u32> {
        if name(root)? == "login" {
            children(root).first().copied()
        } else {
            Some(root)
        }
    }

    /// The process group in the foreground of `shell`'s terminal, unless it
    /// is the shell's own.
    pub fn foreground(shell: u32) -> Option<u32> {
        let tpgid = bsd_info(shell)?.e_tpgid;
        (tpgid != 0 && tpgid != shell).then_some(tpgid)
    }

    pub fn cwd(pid: u32) -> Option<String> {
        // SAFETY: as in `bsd_info`, for the vnode path flavor.
        let mut info: libc::proc_vnodepathinfo = unsafe { zeroed() };
        let size = size_of::<libc::proc_vnodepathinfo>() as libc::c_int;
        let read = unsafe {
            libc::proc_pidinfo(
                pid as libc::c_int,
                libc::PROC_PIDVNODEPATHINFO,
                0,
                (&mut info as *mut libc::proc_vnodepathinfo).cast(),
                size,
            )
        };
        if read != size {
            return None;
        }
        // `vip_path` is one `MAXPATHLEN` C string, split in rows for libc.
        let path = info.pvi_cdir.vip_path.as_flattened();
        // SAFETY: `c_char` and `u8` have the same size and alignment.
        let bytes: &[u8] = unsafe { std::slice::from_raw_parts(path.as_ptr().cast(), path.len()) };
        let path = CStr::from_bytes_until_nul(bytes).ok()?.to_str().ok()?;
        (!path.is_empty()).then(|| path.to_string())
    }

    /// The command line of `pid`, as MonoCode reads it (`ps -o args=`).
    pub fn args(pid: u32) -> Option<String> {
        let output = bencode_core::platform::command("ps")
            .args(["-p", &pid.to_string(), "-o", "args="])
            .output()
            .inspect_err(|err| log::debug!("ps for terminal job {pid}: {err}"))
            .ok()?;
        let args = String::from_utf8_lossy(&output.stdout).trim().to_string();
        (output.status.success() && !args.is_empty()).then_some(args)
    }
}

/// Windows has no process groups or foreground job: a tab's job is the
/// newest program its shell started, named by its executable (the snapshot
/// holds no command lines). The shell's folder is what its prompt last
/// wrote (the host's PowerShell hook, `pty_host/pty.rs`).
#[cfg(windows)]
mod sys {
    use std::mem::{size_of, zeroed};

    use windows_sys::Win32::Foundation::{CloseHandle, FILETIME, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
        TH32CS_SNAPPROCESS,
    };
    use windows_sys::Win32::System::Threading::{
        GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    };

    /// What the console host runs beside every shell; never a job.
    const CONSOLE_HOSTS: [&str; 2] = ["conhost", "OpenConsole"];

    struct Process {
        pid: u32,
        parent: u32,
        name: String,
    }

    fn processes() -> Vec<Process> {
        // SAFETY: a snapshot of all processes; closed below.
        let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
        if snapshot == INVALID_HANDLE_VALUE {
            log::debug!("process snapshot: {}", std::io::Error::last_os_error());
            return Vec::new();
        }
        // SAFETY: plain data; `dwSize` set as the API asks.
        let mut entry: PROCESSENTRY32W = unsafe { zeroed() };
        entry.dwSize = size_of::<PROCESSENTRY32W>() as u32;
        let mut list = Vec::new();
        // SAFETY: `entry` is a valid, sized PROCESSENTRY32W for each call.
        let mut more = unsafe { Process32FirstW(snapshot, &mut entry) } != 0;
        while more {
            let file = &entry.szExeFile;
            let len = file.iter().position(|&c| c == 0).unwrap_or(file.len());
            let name = String::from_utf16_lossy(&file[..len]);
            let name = match name.rsplit_once('.') {
                Some((stem, ext)) if ext.eq_ignore_ascii_case("exe") => stem.to_string(),
                _ => name,
            };
            list.push(Process {
                pid: entry.th32ProcessID,
                parent: entry.th32ParentProcessID,
                name,
            });
            // SAFETY: as above.
            more = unsafe { Process32NextW(snapshot, &mut entry) } != 0;
        }
        // SAFETY: the snapshot handle opened above.
        unsafe { CloseHandle(snapshot) };
        list
    }

    /// When `pid` started, in 100 ns ticks; `None` once it is gone.
    fn started(pid: u32) -> Option<u64> {
        // SAFETY: query-only access; the handle is closed below.
        let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
        if handle.is_null() {
            return None;
        }
        // SAFETY: plain data the call fills.
        let mut times: [FILETIME; 4] = unsafe { zeroed() };
        let [created, exited, kernel, user] = &mut times;
        // SAFETY: four valid FILETIME out-pointers and a live handle.
        let ok = unsafe { GetProcessTimes(handle, created, exited, kernel, user) } != 0;
        // SAFETY: the handle opened above.
        unsafe { CloseHandle(handle) };
        ok.then(|| (u64::from(times[0].dwHighDateTime) << 32) | u64::from(times[0].dwLowDateTime))
    }

    /// `pid`'s children, oldest first. Windows keeps an exited parent's id
    /// in its children and reuses ids, so a child counts only when it
    /// started after `pid` did.
    pub fn children(pid: u32) -> Vec<u32> {
        let Some(parent_start) = started(pid) else {
            return Vec::new();
        };
        let mut kids: Vec<(u64, u32)> = processes()
            .into_iter()
            .filter(|p| p.parent == pid && p.pid != pid)
            .filter(|p| {
                !CONSOLE_HOSTS
                    .iter()
                    .any(|host| host.eq_ignore_ascii_case(&p.name))
            })
            .filter_map(|p| Some((started(p.pid)?, p.pid)))
            .filter(|(start, _)| *start >= parent_start)
            .collect();
        kids.sort_unstable();
        kids.into_iter().map(|(_, pid)| pid).collect()
    }

    pub fn name(pid: u32) -> Option<String> {
        processes()
            .into_iter()
            .find(|p| p.pid == pid)
            .map(|p| p.name)
    }

    /// The tab's process is the shell itself.
    pub fn shell(root: u32) -> Option<u32> {
        bencode_core::platform::is_process_running(root).then_some(root)
    }

    pub fn foreground(shell: u32) -> Option<u32> {
        children(shell).pop()
    }

    pub fn cwd(shell: u32) -> Option<String> {
        let path = crate::storage::runtime_dir().join(format!("cwd-{shell}"));
        let dir = std::fs::read_to_string(path).ok()?;
        let dir = dir.trim();
        (!dir.is_empty()).then(|| dir.to_string())
    }

    /// The executable's name: the snapshot has no command line.
    pub fn args(pid: u32) -> Option<String> {
        name(pid)
    }
}

/// Elsewhere the dock's terminals report no processes.
#[cfg(not(any(target_os = "macos", windows)))]
mod sys {
    pub fn children(_: u32) -> Vec<u32> {
        Vec::new()
    }
    pub fn name(_: u32) -> Option<String> {
        None
    }
    pub fn shell(_: u32) -> Option<u32> {
        None
    }
    pub fn foreground(_: u32) -> Option<u32> {
        None
    }
    pub fn cwd(_: u32) -> Option<String> {
        None
    }
    pub fn args(_: u32) -> Option<String> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn command_label_prefers_the_script_over_its_interpreter() {
        assert_eq!(
            command_label("node /usr/local/bin/npm run build"),
            Some("npm".into())
        );
        assert_eq!(
            command_label("python3 -u manage.py runserver"),
            Some("manage.py".into())
        );
        assert_eq!(command_label("/usr/bin/cargo build"), Some("cargo".into()));
        assert_eq!(command_label("node"), Some("node".into()));
        assert_eq!(command_label(""), None);
    }

    #[test]
    fn shells_and_login_are_not_jobs() {
        assert!(is_shell_name("zsh"));
        assert!(is_shell_name("-zsh"));
        assert!(is_shell_name("login"));
        assert!(!is_shell_name("npm"));
    }

    #[cfg(windows)]
    #[test]
    fn reads_this_process_on_windows() {
        let me = std::process::id();
        assert!(sys::name(me).is_some_and(|name| !name.is_empty()));
        assert_eq!(sys::shell(me), Some(me));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn reads_this_process() {
        let me = std::process::id();
        assert!(sys::name(me).is_some_and(|name| !name.is_empty()));
        let cwd = std::env::current_dir().unwrap();
        assert_eq!(sys::cwd(me).as_deref(), cwd.to_str());
    }
}
