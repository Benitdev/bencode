//! Reaching the host: connecting, and starting one when none runs. On
//! Windows a dock tab is itself the host's client (`open`): its terminal
//! takes the session's output and sends it keys and sizes over the socket,
//! with no `--pty-attach` process between (a GUI executable does not get
//! the console a pseudo-terminal would give it).

use std::io;
use std::process::Stdio;
use std::time::{Duration, Instant};

use anyhow::Result;

use super::protocol::{Frame, PROTOCOL_VERSION, read_frame};
use crate::ipc::UnixStream;

/// How long a host just started has to listen.
const HOST_START: Duration = Duration::from_secs(5);

/// The host's socket, after starting a host when none answers.
pub(super) fn connect_or_start() -> Result<UnixStream> {
    let hello = |mut stream: UnixStream| -> Result<UnixStream> {
        match read_frame(&mut stream)? {
            Some(Frame::Hello(PROTOCOL_VERSION)) => Ok(stream),
            Some(Frame::Error(message)) => anyhow::bail!(message),
            other => anyhow::bail!("unexpected greeting from the terminal host: {other:?}"),
        }
    };
    match super::connect() {
        Ok(stream) => return hello(stream),
        Err(err) if no_host(&err) => {}
        Err(err) => return Err(err.into()),
    }
    start_host()?;
    let started = Instant::now();
    loop {
        match super::connect() {
            Ok(stream) => return hello(stream),
            Err(err) if started.elapsed() >= HOST_START => {
                return Err(anyhow::anyhow!("the terminal host did not start: {err}"));
            }
            Err(_) => std::thread::sleep(Duration::from_millis(25)),
        }
    }
}

/// No host listens: no socket, or one a host left behind. Windows' AF_UNIX
/// reports a missing socket file with codes of its own.
pub(super) fn no_host(err: &io::Error) -> bool {
    matches!(
        err.kind(),
        io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
    ) || (cfg!(windows) && err.kind() != io::ErrorKind::PermissionDenied)
}

/// Starts `bencode --pty-host` on its own, away from this process, so
/// neither this process nor the app ending ends it.
fn start_host() -> Result<()> {
    let exe = std::env::current_exe()?;
    let mut command = bencode_core::platform::command(exe);
    command
        .arg(super::HOST_ARG)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    if let Some(dir) = crate::storage::data_dir() {
        command.current_dir(dir);
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt as _;
        // SAFETY: `setsid` is async-signal-safe.
        unsafe {
            command.pre_exec(|| {
                if libc::setsid() == -1 {
                    return Err(io::Error::last_os_error());
                }
                Ok(())
            });
        }
        // Not waited on: it outlives this process, and launchd reaps it.
        command.spawn()?;
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt as _;
        const DETACHED_PROCESS: u32 = 0x0000_0008;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        const CREATE_BREAKAWAY_FROM_JOB: u32 = 0x0100_0000;
        let detached = DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP;
        // Out of the app's job too, when it is in one that allows it (a
        // terminal's or an IDE's), so closing that does not end the shells.
        command.creation_flags(detached | CREATE_BREAKAWAY_FROM_JOB);
        if let Err(err) = command.spawn() {
            log::debug!("pty host: no breakaway from the job ({err}); started inside it");
            command.creation_flags(detached);
            command.spawn()?;
        }
    }
    Ok(())
}

#[cfg(windows)]
pub use remote::open;

#[cfg(windows)]
mod remote {
    use std::sync::{Arc, Mutex, MutexGuard, PoisonError, mpsc};

    use anyhow::{Context as _, Result, bail};
    use bencode_ui::terminal::{Remote, RemoteInput, RemoteOutput};

    use super::super::protocol::{AttachRequest, Attached, Frame, read_frame, write_frame};
    use crate::ipc::UnixStream;

    /// Variables a new session's shell gets, as a dock terminal sets them.
    const ENV: [(&str, &str); 2] = [("TERM", "xterm-256color"), ("COLORTERM", "truecolor")];

    /// Session `id` (started in `cwd` when new) as a terminal's remote end.
    /// Returns at once: reaching the host (starting one when none runs,
    /// which can take seconds) happens on the reader's thread, and what is
    /// typed meanwhile waits for it. The shell's pid comes from the host's
    /// session list, as for the Mac's attached tabs.
    pub fn open(id: &str, cwd: &str, cols: u16, rows: u16) -> Result<Remote> {
        let request = AttachRequest {
            id: id.to_string(),
            cwd: cwd.to_string(),
            env: ENV
                .iter()
                .map(|(key, value)| (key.to_string(), value.to_string()))
                .collect(),
            cols,
            rows,
        };
        let (sender, output) = mpsc::channel();
        let link = Arc::new(Mutex::new(Link::Connecting {
            pending: Vec::new(),
            size: None,
        }));
        let shared = link.clone();
        let session = id.to_string();
        std::thread::Builder::new()
            .name("pty-client".into())
            .spawn(move || {
                let send = |message| sender.send(message).is_ok();
                let mut reader = match attach(&request) {
                    Ok(stream) => stream,
                    Err(err) => {
                        log::error!("terminal {session}: {err:#}");
                        *lock(&shared) = Link::Closed;
                        let text = format!("\r\n[BenCode's terminal host: {err:#}]\r\n");
                        send(RemoteOutput::Bytes(text.into_bytes()));
                        send(RemoteOutput::Exited(1));
                        return;
                    }
                };
                if !hand_over(&shared, &reader) {
                    // The tab closed while it connected.
                    return;
                }
                loop {
                    let alive = match read_frame(&mut reader) {
                        Ok(Some(Frame::Output(bytes))) => send(RemoteOutput::Bytes(bytes)),
                        Ok(Some(Frame::Exited(code))) => {
                            send(RemoteOutput::Exited(code));
                            false
                        }
                        Ok(Some(Frame::Error(message))) => {
                            let text = format!("\r\n[BenCode's terminal host: {message}]\r\n");
                            send(RemoteOutput::Bytes(text.into_bytes()));
                            send(RemoteOutput::Exited(1));
                            false
                        }
                        Ok(Some(_)) => true,
                        Ok(None) | Err(_) => {
                            log::debug!("pty client {session}: the connection closed");
                            let text = b"\r\n[BenCode's terminal host stopped]\r\n".to_vec();
                            send(RemoteOutput::Bytes(text));
                            send(RemoteOutput::Exited(1));
                            false
                        }
                    };
                    if !alive {
                        break;
                    }
                }
            })
            .context("could not read the terminal session")?;
        Ok(Remote {
            pid: None,
            input: Box::new(Input(link)),
            output,
        })
    }

    /// The host's socket, attached to the session.
    fn attach(request: &AttachRequest) -> Result<UnixStream> {
        let mut stream = super::connect_or_start()?;
        write_frame(&mut stream, &Frame::Attach(serde_json::to_vec(request)?))?;
        match read_frame(&mut stream)? {
            Some(Frame::Attached(body)) => {
                let _: Attached = serde_json::from_slice(&body)?;
                Ok(stream)
            }
            Some(Frame::Error(message)) => bail!(message),
            other => bail!("unexpected answer from the terminal host: {other:?}"),
        }
    }

    /// Gives the tab its writing end, with what it typed while connecting;
    /// false when the tab has gone.
    fn hand_over(link: &Mutex<Link>, reader: &UnixStream) -> bool {
        let mut link = lock(link);
        let Link::Connecting { pending, size } = std::mem::replace(&mut *link, Link::Closed) else {
            close(reader);
            return false;
        };
        let mut writer = match reader.try_clone() {
            Ok(writer) => writer,
            Err(err) => {
                log::warn!("pty client: no writing end: {err}");
                close(reader);
                return false;
            }
        };
        if let Some((cols, rows)) = size {
            send_frame(&mut writer, &Frame::Resize(cols, rows));
        }
        if !pending.is_empty() {
            send_frame(&mut writer, &Frame::Input(pending));
        }
        *link = Link::Open(writer);
        true
    }

    /// The tab's way to the session.
    enum Link {
        /// Reaching the host: keys and the last size wait.
        Connecting {
            pending: Vec<u8>,
            size: Option<(u16, u16)>,
        },
        Open(UnixStream),
        /// The tab went, or the host could not be reached.
        Closed,
    }

    fn lock(link: &Mutex<Link>) -> MutexGuard<'_, Link> {
        link.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn send_frame(stream: &mut UnixStream, frame: &Frame) {
        if let Err(err) = write_frame(stream, frame) {
            log::debug!("pty client: lost a frame: {err}");
        }
    }

    fn close(stream: &UnixStream) {
        if let Err(err) = stream.shutdown(std::net::Shutdown::Both) {
            log::debug!("pty client: closing: {err}");
        }
    }

    /// Keys and sizes to the session. Dropped with the tab: the connection
    /// closes and the session runs on, for the next window to show.
    struct Input(Arc<Mutex<Link>>);

    impl RemoteInput for Input {
        fn write(&mut self, bytes: &[u8]) {
            match &mut *lock(&self.0) {
                Link::Connecting { pending, .. } => pending.extend_from_slice(bytes),
                Link::Open(stream) => send_frame(stream, &Frame::Input(bytes.to_vec())),
                Link::Closed => {}
            }
        }

        fn resize(&mut self, columns: u16, lines: u16) {
            match &mut *lock(&self.0) {
                Link::Connecting { size, .. } => *size = Some((columns, lines)),
                Link::Open(stream) => send_frame(stream, &Frame::Resize(columns, lines)),
                Link::Closed => {}
            }
        }
    }

    impl Drop for Input {
        fn drop(&mut self) {
            if let Link::Open(stream) = std::mem::replace(&mut *lock(&self.0), Link::Closed) {
                close(&stream);
            }
        }
    }
}
