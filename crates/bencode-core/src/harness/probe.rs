//! Short-lived CLI children for one-off questions (model catalogs, Codex
//! thread edits): stdout read line by line, every read bounded by one
//! overall deadline, the child killed on drop. Blocking; run these on a
//! background executor.

use std::io::{BufRead, BufReader, Read, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result, anyhow, bail};
use serde_json::{Value, json};

use crate::harness::accounts::AccountProfile;
use crate::harness::process::RETIRE_GRACE;

/// Runs a listing command in `cwd` to completion within `timeout`.
pub fn run_to_end(command: &mut Command, cwd: &Path, timeout: Duration) -> Result<String> {
    let mut probe = LineProbe::spawn(command, cwd, timeout)?;
    let mut out = String::new();
    while let Some(line) = probe.next_line()? {
        out.push_str(&line);
        out.push('\n');
    }
    Ok(out)
}

/// Runs `command` in `cwd` to completion within `timeout`, with no stdin:
/// its stdout and its stderr.
pub fn run_capturing(
    command: &mut Command,
    cwd: &Path,
    timeout: Duration,
) -> Result<(String, String)> {
    let mut child = command
        .current_dir(cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .context("could not start the CLI")?;
    let read = |pipe: Option<Box<dyn Read + Send>>| {
        std::thread::spawn(move || {
            let mut text = String::new();
            if let Some(mut pipe) = pipe
                && let Err(err) = pipe.read_to_string(&mut text)
            {
                log::debug!("probe read: {err}");
            }
            text
        })
    };
    let out = read(child.stdout.take().map(|p| Box::new(p) as _));
    let err = read(child.stderr.take().map(|p| Box::new(p) as _));
    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(20));
            }
            Ok(None) => {
                if let Err(err) = child.kill() {
                    log::debug!("probe kill: {err}");
                }
                // Reaped, so it leaves no zombie.
                if let Err(err) = child.wait() {
                    log::debug!("probe wait: {err}");
                }
                bail!("the CLI timed out");
            }
            Err(err) => return Err(err).context("could not wait for the CLI"),
        }
    }
    let out = out.join().unwrap_or_default();
    let err = err.join().unwrap_or_default();
    Ok((out, err))
}

/// A child whose stdout arrives line by line.
pub struct LineProbe {
    child: Child,
    stdin: Option<ChildStdin>,
    lines: mpsc::Receiver<String>,
    deadline: Instant,
}

impl LineProbe {
    pub fn spawn(command: &mut Command, cwd: &Path, timeout: Duration) -> Result<Self> {
        let mut child = command
            .current_dir(cwd)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .context("could not start the CLI")?;
        let stdout = child.stdout.take().context("no stdout")?;
        let (tx, lines) = mpsc::channel();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                let Ok(line) = line else { break };
                if tx.send(line).is_err() {
                    break;
                }
            }
        });
        Ok(Self {
            stdin: child.stdin.take(),
            child,
            lines,
            deadline: Instant::now() + timeout,
        })
    }

    pub fn send(&mut self, message: &Value) -> Result<()> {
        let stdin = self.stdin.as_mut().context("stdin closed")?;
        writeln!(stdin, "{message}")?;
        stdin.flush()?;
        Ok(())
    }

    /// The next line, or None once the CLI closes stdout.
    pub fn next_line(&mut self) -> Result<Option<String>> {
        let left = self.deadline.saturating_duration_since(Instant::now());
        match self.lines.recv_timeout(left) {
            Ok(line) => Ok(Some(line)),
            Err(mpsc::RecvTimeoutError::Disconnected) => Ok(None),
            Err(mpsc::RecvTimeoutError::Timeout) => Err(anyhow!("the CLI timed out")),
        }
    }

    /// The next JSON line, skipping anything else the CLI prints.
    pub fn next_json(&mut self) -> Result<Value> {
        loop {
            let line = self
                .next_line()?
                .context("the CLI exited before answering")?;
            let line = line.trim();
            if line.starts_with('{')
                && let Ok(value) = serde_json::from_str::<Value>(line)
            {
                return Ok(value);
            }
        }
    }

    /// Waits up to `grace` for the child to exit; whether it did.
    fn exited_within(&mut self, grace: Duration) -> bool {
        let until = Instant::now() + grace;
        loop {
            match self.child.try_wait() {
                Ok(Some(_)) => return true,
                Ok(None) if Instant::now() < until => std::thread::sleep(Duration::from_millis(20)),
                Ok(None) => return false,
                Err(err) => {
                    log::debug!("probe wait: {err}");
                    return false;
                }
            }
        }
    }
}

/// Stops the child as a turn's is (`process::retire`): stdin closes, then
/// SIGTERM, then SIGKILL, each after `RETIRE_GRACE`. A Claude probe is a
/// whole Claude Code, which may be saving a refreshed sign-in; a kill in
/// the middle of that signs the account out.
impl Drop for LineProbe {
    fn drop(&mut self) {
        drop(self.stdin.take());
        if self.exited_within(RETIRE_GRACE) {
            return;
        }
        #[cfg(unix)]
        if let Ok(pid) = libc::pid_t::try_from(self.child.id()) {
            // SAFETY: `kill` takes a pid and a signal; the pid is our
            // child's, not yet reaped (`try_wait` above), so it names no
            // other process.
            if unsafe { libc::kill(pid, libc::SIGTERM) } != 0 {
                log::debug!(
                    "SIGTERM to probe {pid}: {}",
                    std::io::Error::last_os_error()
                );
            }
            if self.exited_within(RETIRE_GRACE) {
                return;
            }
        }
        // Windows has no signal for one process; what the probe started dies
        // with it.
        #[cfg(windows)]
        if let Err(err) = crate::platform::kill_tree(self.child.id()) {
            log::debug!("killing probe {}: {err}", self.child.id());
        }
        if let Err(err) = self.child.kill() {
            log::debug!("probe already exited: {err}");
        }
        if let Err(err) = self.child.wait() {
            log::debug!("probe wait: {err}");
        }
    }
}

/// `codex app-server`, initialized as MonoCode's client, for a few calls.
pub struct AppServer {
    probe: LineProbe,
    next_id: u64,
}

impl AppServer {
    /// `account` signs the server in with that profile instead of the
    /// default one.
    pub fn open(
        program: &Path,
        cwd: &Path,
        timeout: Duration,
        account: Option<&AccountProfile>,
    ) -> Result<Self> {
        let mut command = crate::platform::program_command(program);
        command.arg("app-server");
        if let Some(account) = account {
            account.apply(&mut command);
        }
        let probe = LineProbe::spawn(&mut command, cwd, timeout)?;
        let mut server = Self { probe, next_id: 0 };
        server.call(
            "initialize",
            json!({
                "clientInfo": { "name": "bencode", "title": "BenCode", "version": "0.1.0" },
                "capabilities": { "experimentalApi": true },
            }),
        )?;
        server.probe.send(&json!({ "method": "initialized" }))?;
        Ok(server)
    }

    /// One request and its result; requests from the server meanwhile get
    /// an empty result (nothing is granted during a probe).
    pub fn call(&mut self, method: &str, params: Value) -> Result<Value> {
        self.next_id += 1;
        let id = self.next_id;
        self.probe
            .send(&json!({ "id": id, "method": method, "params": params }))?;
        loop {
            let rec = self.probe.next_json()?;
            if let Some(asked) = rec.get("method").and_then(Value::as_str) {
                if let Some(req) = rec.get("id") {
                    log::debug!("codex app-server: answering {asked} with an empty result");
                    self.probe.send(&json!({ "id": req, "result": {} }))?;
                }
                continue;
            }
            if rec.get("id").and_then(Value::as_u64) != Some(id) {
                continue;
            }
            if let Some(error) = rec.get("error") {
                let message = error
                    .get("message")
                    .and_then(Value::as_str)
                    .map_or_else(|| error.to_string(), str::to_string);
                bail!("codex {method}: {message}");
            }
            return Ok(rec.get("result").cloned().unwrap_or(Value::Null));
        }
    }
}
