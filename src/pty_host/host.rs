//! `bencode --pty-host`: holds the dock's shells. Each session is a PTY,
//! the shell on it (started as Alacritty starts it, which is what bencode-ui's
//! terminal did before), its screen for showing it again (`screen.rs`),
//! and the one client showing it now. The host leaves once nothing has
//! run and nobody has been attached for a while.

use std::collections::HashMap;
use std::collections::hash_map::Entry;
use std::fs::File;
use std::io::{self, Read as _};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result, bail};

use super::protocol::{
    AttachRequest, Attached, ControlReply, ControlRequest, Frame, PROTOCOL_VERSION, SessionInfo,
    read_frame, write_frame,
};
use super::pty::{Backend as _, Pty};
use super::screen::Screen;
use crate::ipc::{UnixListener, UnixStream};

/// How long the host stays with nothing running and nobody attached.
const IDLE_EXIT: Duration = Duration::from_secs(60);
/// A client that stops reading for this long is let go, not waited on.
const CLIENT_WRITE_TIMEOUT: Duration = Duration::from_secs(5);
/// Tighter timeout during the initial attach hand-over while `session.state`
/// is held, so a slow client cannot stall `pump()` or `resize()` for seconds.
const HANDOVER_WRITE_TIMEOUT: Duration = Duration::from_millis(500);

pub fn run() -> i32 {
    crate::logging::init_file("pty-host.log");
    let (Some(socket), Some(lock)) = (super::socket_path(), super::lock_path()) else {
        log::error!("pty host: no data folder");
        return 1;
    };
    // Another host serves this folder; the client that started this one
    // reaches that one instead.
    let Some(_lock) = claim(&lock) else {
        return 0;
    };
    match serve(&socket, IDLE_EXIT) {
        Ok(()) => 0,
        Err(err) => {
            log::error!("pty host: {err:#}");
            1
        }
    }
}

/// Locks `path`; `None` while another process holds it.
fn claim(path: &Path) -> Option<File> {
    let file = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(path)
        .inspect_err(|err| log::error!("pty host: cannot open {}: {err}", path.display()))
        .ok()?;
    file.try_lock().is_ok().then_some(file)
}

/// Serves `socket` until the host has been idle for `idle`. The caller
/// holds the lock, so the name is this host's to replace and remove.
pub(super) fn serve(socket: &Path, idle: Duration) -> Result<()> {
    match std::fs::remove_file(socket) {
        Ok(()) => {}
        Err(err) if err.kind() == io::ErrorKind::NotFound => {}
        Err(err) => {
            return Err(err).with_context(|| format!("cannot replace {}", socket.display()));
        }
    }
    let listener =
        bind(socket).with_context(|| format!("cannot listen on {}", socket.display()))?;
    listener.set_nonblocking(true)?;
    let host = Arc::new(Host::default());
    let mut busy_at = Instant::now();
    loop {
        match listener.accept() {
            Ok((stream, _)) => {
                busy_at = Instant::now();
                let host = host.clone();
                std::thread::spawn(move || {
                    if let Err(err) = host.serve_connection(stream) {
                        log::warn!("pty host: a connection failed: {err:#}");
                    }
                });
            }
            Err(err) if err.kind() == io::ErrorKind::WouldBlock => {
                if host.busy() {
                    busy_at = Instant::now();
                } else if busy_at.elapsed() >= idle {
                    if let Err(err) = std::fs::remove_file(socket) {
                        log::warn!("pty host: could not remove {}: {err}", socket.display());
                    }
                    return Ok(());
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            Err(err) => return Err(err).context("accept"),
        }
    }
}

/// Only this user may reach the shells: the socket is created owner-only
/// (`umask`, so there is no moment it is not).
#[cfg(unix)]
fn bind(socket: &Path) -> io::Result<UnixListener> {
    // SAFETY: `umask` only swaps the process's file mode mask.
    let mask = unsafe { libc::umask(0o077) };
    let listener = UnixListener::bind(socket);
    unsafe { libc::umask(mask) };
    listener
}

/// In the user's own runtime folder, and the socket file made owner-only.
#[cfg(not(unix))]
fn bind(socket: &Path) -> io::Result<UnixListener> {
    crate::ipc::bind_private(socket)
}

#[derive(Default)]
struct Host {
    sessions: Mutex<HashMap<String, Arc<Session>>>,
    next_client: AtomicU64,
}

struct Session {
    id: String,
    pid: u32,
    pty: Pty,
    state: Mutex<SessionState>,
}

struct SessionState {
    screen: Screen,
    /// The client showing the session, by its number.
    client: Option<(u64, UnixStream)>,
    exited: Option<i32>,
}

pub(super) fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

impl Host {
    /// A session still runs, or a client is attached to one.
    fn busy(&self) -> bool {
        lock(&self.sessions).values().any(|session| {
            let state = lock(&session.state);
            state.exited.is_none() || state.client.is_some()
        })
    }

    fn serve_connection(self: &Arc<Self>, mut stream: UnixStream) -> Result<()> {
        stream.set_nonblocking(false)?;
        match read_frame(&mut stream)? {
            Some(Frame::Hello(PROTOCOL_VERSION)) => {
                write_frame(&mut stream, &Frame::Hello(PROTOCOL_VERSION))?
            }
            Some(Frame::Hello(version)) => {
                let message =
                    format!("this terminal host speaks version {PROTOCOL_VERSION}, not {version}");
                write_frame(&mut stream, &Frame::Error(message))?;
                return Ok(());
            }
            _ => bail!("a connection that did not say hello"),
        }
        match read_frame(&mut stream)? {
            Some(Frame::Attach(body)) => self.attach(stream, serde_json::from_slice(&body)?),
            Some(Frame::Control(body)) => {
                let reply = self.control(serde_json::from_slice(&body)?);
                write_frame(
                    &mut stream,
                    &Frame::ControlReply(serde_json::to_vec(&reply)?),
                )?;
                Ok(())
            }
            None => Ok(()),
            Some(other) => bail!("unexpected {other:?}"),
        }
    }

    fn control(&self, request: ControlRequest) -> ControlReply {
        match request {
            ControlRequest::List => {
                let sessions = lock(&self.sessions);
                let mut list: Vec<SessionInfo> = sessions
                    .values()
                    .map(|s| SessionInfo {
                        id: s.id.clone(),
                        pid: s.pid,
                        alive: lock(&s.state).exited.is_none(),
                    })
                    .collect();
                list.sort_by(|a, b| a.id.cmp(&b.id));
                ControlReply::Sessions(list)
            }
            ControlRequest::Kill { ids } => {
                let mut sessions = lock(&self.sessions);
                for id in ids {
                    if let Some(session) = sessions.remove(&id) {
                        session.hang_up();
                    }
                }
                ControlReply::Done
            }
        }
    }

    fn attach(self: &Arc<Self>, mut stream: UnixStream, request: AttachRequest) -> Result<()> {
        let existing = lock(&self.sessions).get(&request.id).cloned();
        let (session, created) = match existing {
            Some(session) => (session, false),
            None => match Session::spawn(&request) {
                Ok(session) => {
                    let session = Arc::new(session);
                    let mut sessions = lock(&self.sessions);
                    match sessions.entry(request.id.clone()) {
                        Entry::Vacant(slot) => {
                            slot.insert(session.clone());
                            drop(sessions);
                            let reader = session.clone();
                            std::thread::spawn(move || reader.pump());
                            (session, true)
                        }
                        Entry::Occupied(slot) => {
                            let winner = slot.get().clone();
                            drop(sessions);
                            // Another attach raced and created this id first;
                            // kill and reap the duplicate shell (SIGHUP
                            // alone can be trapped, leaving it unlisted).
                            session.pty.kill();
                            let reaped = session.clone();
                            std::thread::spawn(move || reaped.pump());
                            (winner, false)
                        }
                    }
                }
                Err(err) => {
                    write_frame(&mut stream, &Frame::Error(format!("{err:#}")))?;
                    return Ok(());
                }
            },
        };
        let client = self.next_client.fetch_add(1, Ordering::Relaxed);
        stream.set_write_timeout(Some(CLIENT_WRITE_TIMEOUT))?;
        let mut writer = stream.try_clone()?;
        if !created {
            // At the client's size before its screen is drawn for it. A
            // full-screen program draws itself again on a size change; a
            // shell is left alone, or a prompt is drawn twice.
            if lock(&session.state).screen.alt_screen() {
                session.nudge(request.cols, request.rows);
            } else {
                session.resize(request.cols, request.rows);
            }
        }
        let attached = Attached {
            pid: session.pid,
            created,
        };
        write_frame(
            &mut writer,
            &Frame::Attached(serde_json::to_vec(&attached)?),
        )?;
        let previous = {
            // The screen and the hand-over in one lock: output the shell
            // writes meanwhile goes after it, once. Use a tight timeout while
            // holding the lock so a stalled client cannot block `pump()`.
            writer.set_write_timeout(Some(HANDOVER_WRITE_TIMEOUT))?;
            let mut state = lock(&session.state);
            if !created {
                let screen = state.screen.redraw();
                write_frame(&mut writer, &Frame::Output(screen))?;
            }
            if let Some(code) = state.exited {
                write_frame(&mut writer, &Frame::Exited(code))?;
            }
            writer.set_write_timeout(Some(CLIENT_WRITE_TIMEOUT))?;
            state.client.replace((client, writer))
        };
        if let Some((_, previous)) = previous {
            // One client at a time: a window shown again takes it over.
            if let Err(err) = previous.shutdown(std::net::Shutdown::Both) {
                log::debug!("pty host: previous client of {}: {err}", session.id);
            }
        }
        loop {
            match read_frame(&mut stream) {
                Ok(Some(Frame::Input(bytes))) => session.write(&bytes),
                Ok(Some(Frame::Resize(cols, rows))) => session.resize(cols, rows),
                Ok(Some(other)) => log::debug!("pty host: ignored {other:?}"),
                Ok(None) => break,
                Err(err) => {
                    log::debug!("pty host: client of {} left: {err}", session.id);
                    break;
                }
            }
        }
        let mut state = lock(&session.state);
        if state.client.as_ref().is_some_and(|(id, _)| *id == client) {
            state.client = None;
        }
        Ok(())
    }
}

impl Session {
    fn spawn(request: &AttachRequest) -> Result<Self> {
        let pty = Pty::spawn(request)?;
        log::info!(
            "pty host: session {} started (pid {})",
            request.id,
            pty.pid()
        );
        Ok(Self {
            id: request.id.clone(),
            pid: pty.pid(),
            pty,
            state: Mutex::new(SessionState {
                screen: Screen::new(request.cols, request.rows),
                client: None,
                exited: None,
            }),
        })
    }

    /// Reads the shell's output until it ends, keeping it and passing it on.
    fn pump(self: Arc<Self>) {
        match self.pty.reader() {
            Ok(mut reader) => {
                let mut buf = vec![0u8; 64 * 1024];
                loop {
                    let read = match reader.read(&mut buf) {
                        Ok(0) => break,
                        Ok(read) => read,
                        Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
                        Err(err) => {
                            log::debug!("pty host: output of {}: {err}", self.id);
                            break;
                        }
                    };
                    let bytes = &buf[..read];
                    let mut state = lock(&self.state);
                    state.screen.feed(bytes);
                    send_to_client(&mut state, &Frame::Output(bytes.to_vec()));
                }
            }
            Err(err) => log::warn!("pty host: no output for {}: {err:#}", self.id),
        }
        let code = self.pty.reap();
        log::info!("pty host: session {} ended ({code})", self.id);
        let mut state = lock(&self.state);
        state.exited = Some(code);
        send_to_client(&mut state, &Frame::Exited(code));
    }

    fn write(&self, bytes: &[u8]) {
        self.pty.write(bytes);
    }

    fn resize(&self, cols: u16, rows: u16) {
        lock(&self.state).screen.resize(cols, rows);
        self.pty.resize(cols, rows);
    }

    /// Two size changes, so the shell's program redraws even when the size
    /// it ends on is the one it had.
    fn nudge(&self, cols: u16, rows: u16) {
        if rows > 1 {
            self.resize(cols, rows - 1);
        }
        self.resize(cols, rows);
    }

    /// Ends the shell as closing a terminal window does.
    fn hang_up(&self) {
        self.pty.hang_up();
    }
}

/// A client that cannot take the frame is let go: its connection is closed
/// both ways, so it sees the end rather than staying on a silent tab.
fn send_to_client(state: &mut SessionState, frame: &Frame) {
    if let Some((_, stream)) = state.client.as_mut()
        && write_frame(stream, frame).is_err()
        && let Some((_, stream)) = state.client.take()
        && let Err(err) = stream.shutdown(std::net::Shutdown::Both)
    {
        log::debug!("pty host: letting a client go: {err}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A host on a temporary socket: a session runs, is shown again with
    /// its output, and ends on Kill.
    #[test]
    fn a_session_outlives_its_client_and_ends_on_kill() {
        let dir = std::env::temp_dir().join(format!("bc-pty-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let socket = dir.join("s.sock");
        let served = socket.clone();
        std::thread::spawn(move || serve(&served, Duration::from_secs(30)));
        let connect = || {
            for _ in 0..100 {
                if let Ok(mut stream) = UnixStream::connect(&socket) {
                    write_frame(&mut stream, &Frame::Hello(PROTOCOL_VERSION)).unwrap();
                    assert_eq!(
                        read_frame(&mut stream).unwrap(),
                        Some(Frame::Hello(PROTOCOL_VERSION))
                    );
                    stream
                        .set_read_timeout(Some(Duration::from_secs(10)))
                        .unwrap();
                    return stream;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            panic!("the host did not start");
        };
        let attach = |stream: &mut UnixStream| {
            let request = AttachRequest {
                id: "one".into(),
                cwd: dir.to_string_lossy().into_owned(),
                env: vec![("PS1".into(), "$ ".into())],
                cols: 80,
                rows: 24,
            };
            write_frame(
                stream,
                &Frame::Attach(serde_json::to_vec(&request).unwrap()),
            )
            .unwrap();
            match read_frame(stream).unwrap() {
                Some(Frame::Attached(body)) => serde_json::from_slice::<Attached>(&body).unwrap(),
                other => panic!("expected Attached, got {other:?}"),
            }
        };
        let read_until = |stream: &mut UnixStream, needle: &str| {
            let mut seen = Vec::new();
            while !String::from_utf8_lossy(&seen).contains(needle) {
                match read_frame(stream).unwrap() {
                    Some(Frame::Output(bytes)) => seen.extend(bytes),
                    Some(Frame::Exited(_)) | None => break,
                    Some(_) => {}
                }
            }
            String::from_utf8_lossy(&seen).into_owned()
        };

        let mut first = connect();
        let attached = attach(&mut first);
        assert!(attached.created);
        // The typed line must not hold the text looked for (the tty echoes
        // it), and must mean the same in zsh, bash and fish (PowerShell on
        // Windows).
        let line: &[u8] = if cfg!(windows) {
            b"Write-Output ('bencode-' + 42)\r"
        } else {
            b"printf 'bencode-%d\\n' 42\r"
        };
        write_frame(&mut first, &Frame::Input(line.to_vec())).unwrap();
        assert!(read_until(&mut first, "bencode-42").contains("bencode-42"));
        drop(first);

        // Shown again: the same shell, its screen drawn again.
        let mut second = connect();
        let again = attach(&mut second);
        assert!(!again.created);
        assert_eq!(again.pid, attached.pid);
        assert!(read_until(&mut second, "bencode-42").contains("bencode-42"));

        let mut control = connect();
        write_frame(
            &mut control,
            &Frame::Control(
                serde_json::to_vec(&ControlRequest::Kill {
                    ids: vec!["one".into()],
                })
                .unwrap(),
            ),
        )
        .unwrap();
        assert!(matches!(
            read_frame(&mut control).unwrap(),
            Some(Frame::ControlReply(_))
        ));
        let mut ended = false;
        for _ in 0..1000 {
            match read_frame(&mut second) {
                Ok(Some(Frame::Exited(_))) => {
                    ended = true;
                    break;
                }
                Ok(Some(_)) => {}
                _ => break,
            }
        }
        assert!(ended, "the shell did not end on Kill");
        std::fs::remove_dir_all(&dir).ok();
    }
}
