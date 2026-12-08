//! Shared child-process plumbing for every harness: spawn, stdin writer,
//! stdout line pump, stderr capture, cancellation and exit reporting.
//! Harness modules only describe the command line and parse stdout lines.

use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::{Arc, Mutex};

use anyhow::{Context, Result};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, Command};
use tokio::sync::{mpsc, oneshot};

use crate::harness::accounts::AccountProfile;
use crate::harness::attachments::Attachment;
use crate::harness::events::{AgentEvent, DoneStatus};
use crate::harness::handle::{
    Ended, FlushReport, HarnessProcessHandle, PermissionResponder, StdinMsg, Steer,
};
use crate::harness::runtime::runtime;

const STDERR_TAIL_LINES: usize = 20;
/// How long a child may keep running once its turn is `Done` and its stdin
/// closed; an agent server that ignores EOF is killed after this.
const EXIT_GRACE: std::time::Duration = std::time::Duration::from_secs(5);
/// How long a child asked to stop (SIGTERM) has before it is killed.
pub const RETIRE_GRACE: std::time::Duration = std::time::Duration::from_secs(2);
/// How long to wait for `stderr` to flush after the child has exited; a
/// detached grandchild inheriting `stderr` must not hold the turn open forever.
const STDERR_DRAIN_GRACE: std::time::Duration = std::time::Duration::from_millis(500);

/// Turns one stdout line into zero or more events. Implementations are pure
/// state machines so they can be unit-tested with recorded transcripts.
pub trait LineParser: Send + 'static {
    fn parse_line(&mut self, line: &str) -> Vec<AgentEvent>;

    /// Lines the protocol must answer with after the last `parse_line`
    /// (a JSON-RPC handshake step, an automatic approval). Written to stdin
    /// before that line's events go out; each gets a trailing newline.
    fn take_replies(&mut self) -> Vec<String> {
        Vec::new()
    }

    /// A follow-up the user sent into the running turn (MonoCode
    /// `steerTurn`), tagged with `id` so the parser can confirm or reject each
    /// follow-up individually via [`take_steer_outcomes`](Self::take_steer_outcomes).
    /// Only called for a `ProcessSpec` with `can_steer`; what it must write
    /// comes back from `take_replies`.
    fn steer(&mut self, _id: u64, _prompt: &str, _attachments: &[Attachment]) {}

    /// Whether this parser confirms each follow-up individually via
    /// [`take_steer_outcomes`](Self::take_steer_outcomes). Parsers returning
    /// `false` confirm delivery as soon as the steer's stdin lines flush.
    fn tracks_steer_outcomes(&self) -> bool {
        false
    }

    /// Delivery outcomes `(steer_id, accepted)` decided since the last call.
    fn take_steer_outcomes(&mut self) -> Vec<(u64, bool)> {
        Vec::new()
    }

    /// Called when writing steer `id` to the child's stdin pipe failed (e.g.
    /// EPIPE because the child closed stdin). May emit events if the turn was
    /// only held open for this steer.
    fn on_steer_write_failed(&mut self, _id: u64) -> Vec<AgentEvent> {
        Vec::new()
    }

    /// If the child exited with status 0 without emitting `Done`, return a
    /// message when the protocol knows the turn never finished.
    fn incomplete_eof_error(&self) -> Option<String> {
        None
    }

    /// How long the parser waits for its next line before `on_quiet`
    /// gets a say; `None` waits for good. Asked after every line.
    fn quiet_limit(&self) -> Option<std::time::Duration> {
        None
    }

    /// No line came within `quiet_limit` (a turn that waited on the
    /// agent waking up, say).
    fn on_quiet(&mut self) -> Vec<AgentEvent> {
        Vec::new()
    }
}

pub enum StdinMode {
    /// The prompt travels on argv; the child gets no stdin.
    Null,
    /// Write `initial` then keep stdin open for protocol replies until the
    /// parser reports `Done`.
    Protocol { initial: String },
}

pub struct ProcessSpec {
    pub program: PathBuf,
    pub args: Vec<String>,
    pub cwd: String,
    pub stdin: StdinMode,
    /// The account profile the child signs in with, if not the default.
    pub account: Option<AccountProfile>,
    /// More environment for the child (OpenCode's inline config).
    pub env: Vec<(String, String)>,
}

type EventRx = mpsc::UnboundedReceiver<AgentEvent>;
type StderrTail = Arc<Mutex<VecDeque<String>>>;

/// The worker's half of a local run. Its handle is live while the worker
/// is still finding the CLI and preparing the command.
pub(super) struct Launch {
    pub(super) event_tx: mpsc::UnboundedSender<AgentEvent>,
    stdin_tx: mpsc::UnboundedSender<StdinMsg>,
    stdin_rx: mpsc::UnboundedReceiver<StdinMsg>,
    cancel_rx: oneshot::Receiver<()>,
    steer_rx: Option<mpsc::UnboundedReceiver<Steer>>,
    ended: EndOnDrop,
}

impl Launch {
    pub(super) fn new(
        responder: Option<PermissionResponder>,
        can_steer: bool,
    ) -> (Self, HarnessProcessHandle, EventRx) {
        let (event_tx, events) = mpsc::unbounded_channel();
        let (stdin_tx, stdin_rx) = mpsc::unbounded_channel();
        let (cancel_tx, cancel_rx) = oneshot::channel();
        let (steer_tx, steer_rx) = can_steer.then(mpsc::unbounded_channel).unzip();
        let ended = Arc::new(Ended::default());
        let handle = HarnessProcessHandle::new(
            stdin_tx.clone(),
            cancel_tx,
            responder,
            steer_tx,
            ended.clone(),
        );
        (
            Self {
                event_tx,
                stdin_tx,
                stdin_rx,
                cancel_rx,
                steer_rx,
                ended: EndOnDrop(ended),
            },
            handle,
            events,
        )
    }

    pub(super) fn spawn(self, spec: ProcessSpec, parser: impl LineParser) -> Result<()> {
        let _guard = runtime().enter();

        let mut cmd = Command::new(&spec.program);
        cmd.current_dir(&spec.cwd)
            .args(&spec.args)
            .env("PATH", child_path(&spec.program))
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        // Isolate the harness in its own process group so `retire()` signals
        // descendants (dev servers, subshells) too rather than stranding them.
        #[cfg(unix)]
        cmd.process_group(0);
        if let Some(account) = &spec.account {
            account.apply_async(&mut cmd);
        }
        cmd.envs(spec.env.iter().map(|(key, value)| (key, value)));
        cmd.stdin(match spec.stdin {
            StdinMode::Null => Stdio::null(),
            StdinMode::Protocol { .. } => Stdio::piped(),
        });

        // Stopped while the CLI was looked up: it is never started.
        if !self.cancel_rx.is_empty() {
            let _ = self.event_tx.send(AgentEvent::Done(DoneStatus::Cancelled));
            return Ok(());
        }
        let mut child = cmd
            .spawn()
            .with_context(|| format!("failed to start {}", spec.program.display()))?;

        let stdout = child.stdout.take().context("child stdout unavailable")?;
        let stderr = child.stderr.take().context("child stderr unavailable")?;

        if let StdinMode::Protocol { initial } = spec.stdin {
            let stdin = child.stdin.take().context("child stdin unavailable")?;
            tokio::spawn(write_stdin(stdin, initial, self.stdin_rx));
        }

        let stderr_tail: StderrTail = Arc::default();
        let stderr_task = tokio::spawn(capture_stderr(stderr, stderr_tail.clone()));

        tokio::spawn(pump(PumpCtx {
            child,
            stdout,
            parser,
            event_tx: self.event_tx,
            stdin_tx: self.stdin_tx,
            cancel_rx: self.cancel_rx,
            steer_rx: self.steer_rx,
            stderr_task,
            stderr_tail,
            _ended: self.ended,
        }));

        Ok(())
    }
}

/// Writes `initial` (the protocol's opening) first: a line the handle
/// queued while the CLI was being found goes after it.
async fn write_stdin(
    mut stdin: ChildStdin,
    initial: String,
    mut rx: mpsc::UnboundedReceiver<StdinMsg>,
) {
    let mut next: Option<(String, Option<FlushReport>)> = Some((initial, None));
    while let Some((text, report)) = next {
        let ok = stdin.write_all(text.as_bytes()).await.is_ok() && stdin.flush().await.is_ok();
        if let Some(report) = report {
            report.report(ok);
        }
        if !ok {
            break;
        }
        next = match rx.recv().await {
            Some(StdinMsg::Line(line)) => Some((line, None)),
            Some(StdinMsg::TrackedLine { line, report }) => Some((line, Some(report))),
            Some(StdinMsg::Close) | None => None,
        };
    }
    // Dropping `rx` drops any queued `FlushReport`s, reporting `false` to `pump`.
    // Dropping `stdin` sends EOF so protocol-mode children exit after the turn.
}

async fn capture_stderr(stderr: tokio::process::ChildStderr, tail: StderrTail) {
    let mut lines = BufReader::new(stderr).lines();
    while let Ok(Some(line)) = lines.next_line().await {
        if line.trim().is_empty() {
            continue;
        }
        log::debug!("harness stderr: {line}");
        let mut tail = tail.lock().unwrap_or_else(|p| p.into_inner());
        if tail.len() == STDERR_TAIL_LINES {
            tail.pop_front();
        }
        tail.push_back(line);
    }
}

struct PumpCtx<P> {
    child: Child,
    stdout: tokio::process::ChildStdout,
    parser: P,
    event_tx: mpsc::UnboundedSender<AgentEvent>,
    stdin_tx: mpsc::UnboundedSender<StdinMsg>,
    cancel_rx: oneshot::Receiver<()>,
    steer_rx: Option<mpsc::UnboundedReceiver<Steer>>,
    stderr_task: tokio::task::JoinHandle<()>,
    stderr_tail: StderrTail,
    /// Marks the child gone however the pump returns.
    _ended: EndOnDrop,
}

/// Per-steer delivery state tracked inside `pump`.
struct PendingPumpSteer {
    ack: Option<oneshot::Sender<bool>>,
    /// Remaining stdin lines for this steer awaiting flush confirmation.
    pending_flushes: usize,
    /// Whether the parser has confirmed the CLI took this follow-up.
    parser_accepted: bool,
}

struct SteerTracker {
    next_id: u64,
    pending: HashMap<u64, PendingPumpSteer>,
    flush_tx: mpsc::UnboundedSender<(u64, bool)>,
}

impl SteerTracker {
    fn new() -> (Self, mpsc::UnboundedReceiver<(u64, bool)>) {
        let (flush_tx, flush_rx) = mpsc::unbounded_channel();
        (
            Self {
                next_id: 0,
                pending: HashMap::new(),
                flush_tx,
            },
            flush_rx,
        )
    }

    fn apply<P: LineParser>(
        &mut self,
        parser: &mut P,
        stdin_tx: &mpsc::UnboundedSender<StdinMsg>,
        steer: Steer,
        quiet_armed: &mut bool,
        quiet_deadline: std::pin::Pin<&mut tokio::time::Sleep>,
    ) {
        self.next_id += 1;
        let id = self.next_id;
        parser.steer(id, &steer.prompt, &steer.attachments);
        let replies = parser.take_replies();
        let mut flushed_ok = !stdin_tx.is_closed();
        let mut pending_flushes = 0usize;
        if flushed_ok {
            for reply in replies {
                let msg = StdinMsg::TrackedLine {
                    line: format!("{reply}\n"),
                    report: FlushReport::new(id, self.flush_tx.clone()),
                };
                if stdin_tx.send(msg).is_ok() {
                    pending_flushes += 1;
                } else {
                    flushed_ok = false;
                    break;
                }
            }
        }
        if !flushed_ok {
            let _ = parser.on_steer_write_failed(id);
            *quiet_armed = rearm_quiet(parser, quiet_deadline);
            if let Some(ack) = steer.ack {
                let _ = ack.send(false);
            }
            return;
        }
        *quiet_armed = rearm_quiet(parser, quiet_deadline);
        let parser_accepted = !parser.tracks_steer_outcomes();
        if pending_flushes == 0 && parser_accepted {
            if let Some(ack) = steer.ack {
                let _ = ack.send(true);
            }
            return;
        }
        self.pending.insert(
            id,
            PendingPumpSteer {
                ack: steer.ack,
                pending_flushes,
                parser_accepted,
            },
        );
        self.settle_outcomes(parser);
    }

    /// Records a stdin flush result; returns `false` if the write failed so the
    /// caller notifies `parser.on_steer_write_failed(id)`.
    fn on_flush(&mut self, id: u64, ok: bool) -> bool {
        if !ok {
            if let Some(entry) = self.pending.remove(&id)
                && let Some(ack) = entry.ack
            {
                let _ = ack.send(false);
            }
            return false;
        }
        let ready = if let Some(entry) = self.pending.get_mut(&id) {
            entry.pending_flushes = entry.pending_flushes.saturating_sub(1);
            entry.pending_flushes == 0 && entry.parser_accepted
        } else {
            false
        };
        if ready
            && let Some(entry) = self.pending.remove(&id)
            && let Some(ack) = entry.ack
        {
            let _ = ack.send(true);
        }
        true
    }

    fn settle_outcomes<P: LineParser>(&mut self, parser: &mut P) {
        for (id, accepted) in parser.take_steer_outcomes() {
            if !accepted {
                if let Some(entry) = self.pending.remove(&id)
                    && let Some(ack) = entry.ack
                {
                    let _ = ack.send(false);
                }
                continue;
            }
            let ready = if let Some(entry) = self.pending.get_mut(&id) {
                entry.parser_accepted = true;
                entry.pending_flushes == 0
            } else {
                false
            };
            if ready
                && let Some(entry) = self.pending.remove(&id)
                && let Some(ack) = entry.ack
            {
                let _ = ack.send(true);
            }
        }
    }
}

struct EndOnDrop(Arc<Ended>);

impl Drop for EndOnDrop {
    fn drop(&mut self) {
        self.0.finish();
    }
}

/// The next follow-up; never resolves for a harness that takes none.
async fn next_steer(rx: &mut Option<mpsc::UnboundedReceiver<Steer>>) -> Option<Steer> {
    match rx {
        Some(rx) => rx.recv().await,
        None => std::future::pending().await,
    }
}

/// Sends a parse's events on; the first `Done` closes the turn: stdin
/// closes, steer reception stops immediately, and the child has `EXIT_GRACE`
/// to exit.
fn forward(
    stdin_tx: &mpsc::UnboundedSender<StdinMsg>,
    event_tx: &mpsc::UnboundedSender<AgentEvent>,
    steer_rx: &mut Option<mpsc::UnboundedReceiver<Steer>>,
    events: Vec<AgentEvent>,
    done: &mut bool,
    mut exit_deadline: std::pin::Pin<&mut tokio::time::Sleep>,
) {
    for event in events {
        // The turn is closed once Done is seen; later output is noise.
        if *done {
            break;
        }
        if matches!(event, AgentEvent::Done(_)) {
            *done = true;
            // Reject future steers immediately and drop any unread ones so
            // their ack receivers resolve as undelivered.
            *steer_rx = None;
            let _ = stdin_tx.send(StdinMsg::Close);
            exit_deadline
                .as_mut()
                .reset(tokio::time::Instant::now() + EXIT_GRACE);
        }
        let _ = event_tx.send(event);
    }
}

/// Drains follow-ups already queued in `steer_rx` before firing `on_quiet`,
/// so a steer arriving right as the quiet timer expires isn't beaten by the
/// timer. Returns whether any follow-up was applied.
fn drain_steers<P: LineParser>(
    parser: &mut P,
    stdin_tx: &mpsc::UnboundedSender<StdinMsg>,
    steer_rx: &mut Option<mpsc::UnboundedReceiver<Steer>>,
    steers: &mut SteerTracker,
    quiet_armed: &mut bool,
    mut quiet_deadline: std::pin::Pin<&mut tokio::time::Sleep>,
) -> bool {
    let mut any = false;
    while let Some(rx) = steer_rx.as_mut() {
        match rx.try_recv() {
            Ok(steer) => {
                any = true;
                steers.apply(
                    parser,
                    stdin_tx,
                    steer,
                    quiet_armed,
                    quiet_deadline.as_mut(),
                );
            }
            Err(mpsc::error::TryRecvError::Empty) => break,
            Err(mpsc::error::TryRecvError::Disconnected) => {
                *steer_rx = None;
                break;
            }
        }
    }
    any
}

/// Drains already-completed stdin flush reports before settling parser outcomes
/// so a line whose flush already succeeded confirms immediately.
fn drain_flushes<P: LineParser>(
    flush_rx: &mut mpsc::UnboundedReceiver<(u64, bool)>,
    steers: &mut SteerTracker,
    parser: &mut P,
    events_out: &mut Vec<AgentEvent>,
) {
    while let Ok((id, ok)) = flush_rx.try_recv() {
        if !steers.on_flush(id, ok) {
            events_out.extend(parser.on_steer_write_failed(id));
        }
    }
}

/// Stops a child gently (MonoCode `retire_child`): stdin closes, the child
/// gets SIGTERM and `RETIRE_GRACE` to exit, then SIGKILL. Claude Code
/// saves a refreshed sign-in through a `security` child of its own; a kill
/// in the middle of that left the Keychain holding a spent token, and the
/// account signed out.
async fn retire(child: &mut Child, stdin_tx: &mpsc::UnboundedSender<StdinMsg>) {
    let _ = stdin_tx.send(StdinMsg::Close);
    if let Ok(Some(_)) = child.try_wait() {
        return;
    }
    #[cfg(unix)]
    if let Some(pid) = child.id().and_then(|pid| libc::pid_t::try_from(pid).ok()) {
        // SAFETY: `kill(-pid, ...)` targets our child's own process group
        // (`process_group(0)` in `spawn`); the child is not yet reaped
        // (`try_wait` above), so the pgid cannot belong to another process.
        if unsafe { libc::kill(-pid, libc::SIGTERM) } != 0 {
            log::debug!(
                "SIGTERM to harness group -{pid}: {}",
                std::io::Error::last_os_error()
            );
        }
        if let Ok(exit) = tokio::time::timeout(RETIRE_GRACE, child.wait()).await {
            log::debug!("harness {pid} stopped: {exit:?}");
            return;
        }
        log::debug!("harness {pid} ignored SIGTERM for {RETIRE_GRACE:?}; killing its group");
        // SAFETY: same un-reaped process group.
        if unsafe { libc::kill(-pid, libc::SIGKILL) } != 0 {
            log::debug!(
                "SIGKILL to harness group -{pid}: {}",
                std::io::Error::last_os_error()
            );
        }
    }
    if let Err(err) = child.kill().await {
        log::debug!("killing harness: {err}");
    }
}

/// Restarts the parser's quiet timer; whether one is running.
fn rearm_quiet<P: LineParser>(
    parser: &P,
    deadline: std::pin::Pin<&mut tokio::time::Sleep>,
) -> bool {
    let Some(limit) = parser.quiet_limit() else {
        return false;
    };
    deadline.reset(tokio::time::Instant::now() + limit);
    true
}

async fn pump<P: LineParser>(mut ctx: PumpCtx<P>) {
    let mut reader = BufReader::new(ctx.stdout);
    let mut raw_line = Vec::new();
    let mut done = false;
    let exit_deadline = tokio::time::sleep(std::time::Duration::MAX);
    tokio::pin!(exit_deadline);
    let quiet_deadline = tokio::time::sleep(std::time::Duration::MAX);
    tokio::pin!(quiet_deadline);
    let mut quiet_armed = false;
    let mut cancel_open = true;
    let (mut steers, mut flush_rx) = SteerTracker::new();

    loop {
        tokio::select! {
            () = &mut exit_deadline, if done => {
                log::debug!("harness still running {EXIT_GRACE:?} after its turn; stopping it");
                retire(&mut ctx.child, &ctx.stdin_tx).await;
                break;
            }
            res = &mut ctx.cancel_rx, if cancel_open => match res {
                Ok(()) => {
                    ctx.steer_rx = None;
                    steers.pending.clear();
                    if !done {
                        let _ = ctx.event_tx.send(AgentEvent::Done(DoneStatus::Cancelled));
                    }
                    retire(&mut ctx.child, &ctx.stdin_tx).await;
                    ctx.stderr_task.abort();
                    return;
                }
                // Every handle was dropped without cancelling; never poll the
                // completed oneshot again.
                Err(_) => cancel_open = false,
            },
            Some((id, ok)) = flush_rx.recv(), if !done => {
                if !steers.on_flush(id, ok) {
                    let events = ctx.parser.on_steer_write_failed(id);
                    forward(
                        &ctx.stdin_tx,
                        &ctx.event_tx,
                        &mut ctx.steer_rx,
                        events,
                        &mut done,
                        exit_deadline.as_mut(),
                    );
                    if done {
                        steers.pending.clear();
                    }
                    quiet_armed = rearm_quiet(&ctx.parser, quiet_deadline.as_mut());
                }
            }
            steer = next_steer(&mut ctx.steer_rx), if !done => match steer {
                Some(steer) => {
                    steers.apply(
                        &mut ctx.parser,
                        &ctx.stdin_tx,
                        steer,
                        &mut quiet_armed,
                        quiet_deadline.as_mut(),
                    );
                }
                // Every handle is gone; nothing more can be sent.
                None => ctx.steer_rx = None,
            },
            () = &mut quiet_deadline, if quiet_armed && !done => {
                if drain_steers(
                    &mut ctx.parser,
                    &ctx.stdin_tx,
                    &mut ctx.steer_rx,
                    &mut steers,
                    &mut quiet_armed,
                    quiet_deadline.as_mut(),
                ) {
                    continue;
                }
                let mut events = ctx.parser.on_quiet();
                drain_flushes(&mut flush_rx, &mut steers, &mut ctx.parser, &mut events);
                steers.settle_outcomes(&mut ctx.parser);
                forward(
                    &ctx.stdin_tx,
                    &ctx.event_tx,
                    &mut ctx.steer_rx,
                    events,
                    &mut done,
                    exit_deadline.as_mut(),
                );
                if done {
                    steers.pending.clear();
                }
                quiet_armed = rearm_quiet(&ctx.parser, quiet_deadline.as_mut());
            }
            read = reader.read_until(b'\n', &mut raw_line) => match read {
                Ok(0) => {
                    ctx.steer_rx = None;
                    // If an earlier cancelled `read_until` buffered an unterminated
                    // final line before EOF, parse it before closing stdin.
                    if !raw_line.is_empty() {
                        if raw_line.last() == Some(&b'\r') {
                            raw_line.pop();
                        }
                        let line = String::from_utf8_lossy(&raw_line);
                        let mut events = ctx.parser.parse_line(&line);
                        drain_flushes(&mut flush_rx, &mut steers, &mut ctx.parser, &mut events);
                        steers.settle_outcomes(&mut ctx.parser);
                        for reply in ctx.parser.take_replies() {
                            if !done {
                                let _ = ctx.stdin_tx.send(StdinMsg::Line(format!("{reply}\n")));
                            }
                        }
                        forward(
                            &ctx.stdin_tx,
                            &ctx.event_tx,
                            &mut ctx.steer_rx,
                            events,
                            &mut done,
                            exit_deadline.as_mut(),
                        );
                        raw_line.clear();
                    }
                    // Close stdin so protocol children waiting on EOF do not hang.
                    let _ = ctx.stdin_tx.send(StdinMsg::Close);
                    break;
                }
                Ok(_) => {
                    if raw_line.last() == Some(&b'\n') {
                        raw_line.pop();
                        if raw_line.last() == Some(&b'\r') {
                            raw_line.pop();
                        }
                    }
                    let line = String::from_utf8_lossy(&raw_line);
                    let mut events = ctx.parser.parse_line(&line);
                    drain_flushes(&mut flush_rx, &mut steers, &mut ctx.parser, &mut events);
                    steers.settle_outcomes(&mut ctx.parser);
                    for reply in ctx.parser.take_replies() {
                        if !done {
                            let _ = ctx.stdin_tx.send(StdinMsg::Line(format!("{reply}\n")));
                        }
                    }
                    forward(
                        &ctx.stdin_tx,
                        &ctx.event_tx,
                        &mut ctx.steer_rx,
                        events,
                        &mut done,
                        exit_deadline.as_mut(),
                    );
                    if done {
                        steers.pending.clear();
                    }
                    quiet_armed = rearm_quiet(&ctx.parser, quiet_deadline.as_mut());
                    raw_line.clear();
                }
                Err(err) => {
                    ctx.steer_rx = None;
                    steers.pending.clear();
                    raw_line.clear();
                    let _ = ctx.event_tx.send(AgentEvent::Error(format!("reading harness output: {err}")));
                    let _ = ctx.stdin_tx.send(StdinMsg::Close);
                    break;
                }
            }
        }
    }
    steers.pending.clear();

    // Keep honoring user cancellation and EXIT_GRACE while waiting for exit so
    // a protocol child that closed stdout without exiting cannot wedge the turn.
    let exit = tokio::select! {
        status = ctx.child.wait() => status,
        res = &mut ctx.cancel_rx, if cancel_open => {
            if res.is_ok() {
                if !done {
                    let _ = ctx.event_tx.send(AgentEvent::Done(DoneStatus::Cancelled));
                }
                retire(&mut ctx.child, &ctx.stdin_tx).await;
                ctx.stderr_task.abort();
                return;
            }
            match tokio::time::timeout(EXIT_GRACE, ctx.child.wait()).await {
                Ok(status) => status,
                Err(_) => {
                    retire(&mut ctx.child, &ctx.stdin_tx).await;
                    ctx.child.wait().await
                }
            }
        }
        () = tokio::time::sleep(EXIT_GRACE) => {
            log::debug!("harness still running {EXIT_GRACE:?} after closing stdout; stopping it");
            retire(&mut ctx.child, &ctx.stdin_tx).await;
            ctx.child.wait().await
        }
    };
    if done {
        ctx.stderr_task.abort();
        return;
    }
    if tokio::time::timeout(STDERR_DRAIN_GRACE, &mut ctx.stderr_task)
        .await
        .is_err()
    {
        ctx.stderr_task.abort();
    }

    let succeeded = exit.as_ref().is_ok_and(|status| status.success());
    let incomplete = succeeded
        .then(|| ctx.parser.incomplete_eof_error())
        .flatten();
    if succeeded && incomplete.is_none() {
        let _ = ctx.event_tx.send(AgentEvent::Done(DoneStatus::Completed));
        return;
    }

    let tail = ctx.stderr_tail.lock().unwrap_or_else(|p| p.into_inner());
    let reason = match (incomplete, &exit) {
        (Some(msg), _) => msg,
        (None, Ok(status)) => format!("harness exited with {status}"),
        (None, Err(err)) => format!("waiting for harness: {err}"),
    };
    let message = if tail.is_empty() {
        reason
    } else {
        format!(
            "{reason}\n{}",
            tail.iter().cloned().collect::<Vec<_>>().join("\n")
        )
    };
    let _ = ctx.event_tx.send(AgentEvent::Error(message));
    let _ = ctx.event_tx.send(AgentEvent::Done(DoneStatus::Failed));
}

/// GUI apps launched from Finder inherit a minimal PATH. Make sure the
/// harness can find its own siblings (node, git, rg, …).
pub fn child_path(program: &std::path::Path) -> std::ffi::OsString {
    let mut dirs: Vec<PathBuf> = Vec::new();
    if let Some(parent) = program.parent().filter(|p| !p.as_os_str().is_empty()) {
        dirs.push(parent.to_path_buf());
    }
    if let Some(existing) = std::env::var_os("PATH") {
        dirs.extend(std::env::split_paths(&existing));
    }
    if let Some(home) = std::env::var_os("HOME").map(PathBuf::from) {
        dirs.push(home.join(".local/bin"));
    }
    dirs.extend(["/opt/homebrew/bin", "/usr/local/bin", "/usr/bin", "/bin"].map(PathBuf::from));
    dirs.dedup();
    std::env::join_paths(dirs).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    struct EchoParser;

    impl LineParser for EchoParser {
        fn parse_line(&mut self, line: &str) -> Vec<AgentEvent> {
            vec![AgentEvent::TextDelta(line.to_string())]
        }
    }

    fn spawn(
        spec: ProcessSpec,
        parser: impl LineParser,
    ) -> Result<(HarnessProcessHandle, EventRx)> {
        let (launch, handle, events) = Launch::new(None, false);
        launch.spawn(spec, parser)?;
        Ok((handle, events))
    }

    fn sh(script: &str) -> ProcessSpec {
        ProcessSpec {
            program: PathBuf::from("/bin/sh"),
            args: vec!["-c".into(), script.into()],
            cwd: std::env::temp_dir().to_string_lossy().into_owned(),
            stdin: StdinMode::Null,
            account: None,
            env: Vec::new(),
        }
    }

    fn collect(mut rx: EventRx) -> Vec<AgentEvent> {
        runtime().block_on(async move {
            let mut out = Vec::new();
            while let Some(event) = rx.recv().await {
                out.push(event);
            }
            out
        })
    }

    #[test]
    fn successful_exit_emits_lines_then_completed() {
        let (_handle, rx) = spawn(sh("echo one; echo two"), EchoParser).unwrap();
        assert_eq!(
            collect(rx),
            vec![
                AgentEvent::TextDelta("one".into()),
                AgentEvent::TextDelta("two".into()),
                AgentEvent::Done(DoneStatus::Completed),
            ]
        );
    }

    #[test]
    fn failing_exit_reports_stderr_tail() {
        let (_handle, rx) = spawn(sh("echo boom >&2; exit 3"), EchoParser).unwrap();
        let events = collect(rx);
        let AgentEvent::Error(message) = &events[0] else {
            panic!("expected error, got {events:?}");
        };
        assert!(message.contains("boom"), "{message}");
        assert_eq!(events.last(), Some(&AgentEvent::Done(DoneStatus::Failed)));
    }

    #[test]
    fn cancel_kills_child_and_reports_cancelled() {
        let (handle, rx) = spawn(sh("sleep 30"), EchoParser).unwrap();
        handle.cancel();
        assert_eq!(collect(rx), vec![AgentEvent::Done(DoneStatus::Cancelled)]);
    }

    #[test]
    fn stopping_during_setup_skips_the_child() {
        let (launch, handle, events) = Launch::new(None, false);
        handle.cancel();
        let mut spec = sh("");
        spec.program = "/missing/bencode-test-cli".into();
        launch.spawn(spec, EchoParser).unwrap();
        assert_eq!(
            collect(events),
            vec![AgentEvent::Done(DoneStatus::Cancelled)]
        );
        assert!(handle.wait_ended(std::time::Duration::ZERO));
    }

    #[test]
    fn a_quit_can_wait_for_a_cancelled_child() {
        let (handle, rx) = spawn(sh("sleep 30"), EchoParser).unwrap();
        assert!(!handle.wait_ended(std::time::Duration::from_millis(50)));
        handle.cancel();
        assert!(handle.wait_ended(RETIRE_GRACE * 2));
        drop(rx);
    }

    #[test]
    fn a_cancelled_child_may_finish_saving_before_it_goes() {
        let saved = std::env::temp_dir().join(format!("bencode-retire-{}", std::process::id()));
        let _ = std::fs::remove_file(&saved);
        let script = format!(
            "trap 'sleep 0.2; echo ok > {}; exit 0' TERM; while :; do sleep 0.05; done",
            saved.display()
        );
        let (handle, rx) = spawn(sh(&script), EchoParser).unwrap();
        // Let the shell set its trap first.
        std::thread::sleep(std::time::Duration::from_millis(300));
        handle.cancel();
        assert_eq!(collect(rx), vec![AgentEvent::Done(DoneStatus::Cancelled)]);
        assert_eq!(std::fs::read_to_string(&saved).unwrap().trim(), "ok");
        std::fs::remove_file(&saved).unwrap();
    }

    #[test]
    fn protocol_stdin_is_delivered_and_closed_after_done() {
        struct DoneOnLine;
        impl LineParser for DoneOnLine {
            fn parse_line(&mut self, line: &str) -> Vec<AgentEvent> {
                vec![
                    AgentEvent::TextDelta(line.into()),
                    AgentEvent::Done(DoneStatus::Completed),
                ]
            }
        }
        let mut spec = sh("read first; echo \"got:$first\"; cat");
        spec.stdin = StdinMode::Protocol {
            initial: "hello\n".into(),
        };
        let (_handle, rx) = spawn(spec, DoneOnLine).unwrap();
        // `cat` only exits because stdin is closed once Done is seen.
        assert_eq!(
            collect(rx),
            vec![
                AgentEvent::TextDelta("got:hello".into()),
                AgentEvent::Done(DoneStatus::Completed)
            ]
        );
    }

    #[test]
    fn the_opening_goes_before_a_line_queued_during_setup() {
        let (launch, handle, rx) = Launch::new(None, false);
        assert!(handle.send_line("queued"));
        let mut spec = sh("read a; read b; echo \"$a,$b\"");
        spec.stdin = StdinMode::Protocol {
            initial: "opening\n".into(),
        };
        launch.spawn(spec, EchoParser).unwrap();
        assert_eq!(
            collect(rx),
            vec![
                AgentEvent::TextDelta("opening,queued".into()),
                AgentEvent::Done(DoneStatus::Completed)
            ]
        );
    }

    #[test]
    fn parser_replies_reach_stdin() {
        /// Answers the first line, finishes on the second.
        #[derive(Default)]
        struct Handshake {
            replies: Vec<String>,
        }
        impl LineParser for Handshake {
            fn parse_line(&mut self, line: &str) -> Vec<AgentEvent> {
                if line == "ready" {
                    self.replies.push("go".into());
                    return Vec::new();
                }
                vec![
                    AgentEvent::TextDelta(line.into()),
                    AgentEvent::Done(DoneStatus::Completed),
                ]
            }
            fn take_replies(&mut self) -> Vec<String> {
                std::mem::take(&mut self.replies)
            }
        }
        let mut spec = sh("read first; echo ready; read second; echo \"$first $second\"; cat");
        spec.stdin = StdinMode::Protocol {
            initial: "hello\n".into(),
        };
        let (_handle, rx) = spawn(spec, Handshake::default()).unwrap();
        assert_eq!(
            collect(rx),
            vec![
                AgentEvent::TextDelta("hello go".into()),
                AgentEvent::Done(DoneStatus::Completed)
            ]
        );
    }

    #[test]
    fn a_follow_up_reaches_the_parser_and_its_line_the_child() {
        /// Writes each follow-up to the child; finishes on its echo.
        #[derive(Default)]
        struct Steered {
            replies: Vec<String>,
        }
        impl LineParser for Steered {
            fn parse_line(&mut self, line: &str) -> Vec<AgentEvent> {
                vec![
                    AgentEvent::TextDelta(line.into()),
                    AgentEvent::Done(DoneStatus::Completed),
                ]
            }
            fn take_replies(&mut self) -> Vec<String> {
                std::mem::take(&mut self.replies)
            }
            fn steer(&mut self, _id: u64, prompt: &str, _: &[Attachment]) {
                self.replies.push(format!("steered:{prompt}"));
            }
        }
        let mut spec = sh("read first; read second; echo \"$second\"");
        spec.stdin = StdinMode::Protocol {
            initial: "hello\n".into(),
        };
        let (launch, handle, rx) = Launch::new(None, true);
        assert!(handle.can_steer());
        assert!(handle.steer("also this", &[]));
        launch.spawn(spec, Steered::default()).unwrap();
        assert_eq!(
            collect(rx),
            vec![
                AgentEvent::TextDelta("steered:also this".into()),
                AgentEvent::Done(DoneStatus::Completed)
            ]
        );

        let (handle, _rx) = spawn(sh("sleep 30"), EchoParser).unwrap();
        assert!(!handle.can_steer());
        assert!(!handle.steer("no", &[]));
    }

    #[test]
    fn a_child_that_outlives_its_turn_is_killed() {
        struct DoneAtOnce;
        impl LineParser for DoneAtOnce {
            fn parse_line(&mut self, _: &str) -> Vec<AgentEvent> {
                vec![AgentEvent::Done(DoneStatus::Completed)]
            }
        }
        // Ignores the closed stdin and keeps stdout open.
        let started = std::time::Instant::now();
        let (_handle, rx) = spawn(sh("echo done; exec sleep 30"), DoneAtOnce).unwrap();
        assert_eq!(collect(rx), vec![AgentEvent::Done(DoneStatus::Completed)]);
        assert!(started.elapsed() < std::time::Duration::from_secs(20));
    }

    #[test]
    fn events_after_done_are_dropped() {
        struct DoneThenNoise;
        impl LineParser for DoneThenNoise {
            fn parse_line(&mut self, line: &str) -> Vec<AgentEvent> {
                vec![
                    AgentEvent::Done(DoneStatus::Completed),
                    AgentEvent::TextDelta(line.into()),
                ]
            }
        }
        let (_handle, rx) = spawn(sh("echo a; echo b"), DoneThenNoise).unwrap();
        assert_eq!(collect(rx), vec![AgentEvent::Done(DoneStatus::Completed)]);
    }

    #[test]
    fn dropping_handle_does_not_panic_pump() {
        let (launch, handle, rx) = Launch::new(None, true);
        drop(handle);
        launch
            .spawn(sh("sleep 0.05; echo one; echo two"), EchoParser)
            .unwrap();
        assert_eq!(
            collect(rx),
            vec![
                AgentEvent::TextDelta("one".into()),
                AgentEvent::TextDelta("two".into()),
                AgentEvent::Done(DoneStatus::Completed),
            ]
        );
    }

    #[test]
    fn grandchild_holding_stderr_does_not_hang_turn() {
        let started = std::time::Instant::now();
        // Background grandchild inherits stderr (closed stdout so the parent's
        // stdout hits EOF as soon as the shell exits).
        let (_handle, rx) = spawn(
            sh("echo ok; (sleep 30 >/dev/null) >/dev/null &"),
            EchoParser,
        )
        .unwrap();
        assert_eq!(
            collect(rx),
            vec![
                AgentEvent::TextDelta("ok".into()),
                AgentEvent::Done(DoneStatus::Completed),
            ]
        );
        assert!(
            started.elapsed() < std::time::Duration::from_secs(5),
            "turn hung waiting on grandchild stderr: {:?}",
            started.elapsed()
        );
    }

    #[test]
    fn non_utf8_stdout_is_lossy_not_fatal() {
        let (_handle, rx) = spawn(sh("printf 'hi\\377there\\n'"), EchoParser).unwrap();
        assert_eq!(
            collect(rx),
            vec![
                AgentEvent::TextDelta("hi\u{FFFD}there".into()),
                AgentEvent::Done(DoneStatus::Completed),
            ]
        );
    }

    #[test]
    fn stdout_eof_honors_cancel_while_child_waits() {
        let started = std::time::Instant::now();
        let (handle, mut rx) = spawn(sh("echo start; exec 1>&-; sleep 30"), EchoParser).unwrap();
        assert_eq!(
            rx.blocking_recv().unwrap(),
            AgentEvent::TextDelta("start".into())
        );
        handle.cancel();
        let rest = collect(rx);
        assert_eq!(rest, vec![AgentEvent::Done(DoneStatus::Cancelled)]);
        assert!(
            started.elapsed() < std::time::Duration::from_secs(5),
            "cancel hung after stdout EOF: {:?}",
            started.elapsed()
        );
    }

    #[test]
    fn steer_mid_stdout_line_preserves_buffered_prefix() {
        #[derive(Default)]
        struct SteerEcho {
            replies: Vec<String>,
        }
        impl LineParser for SteerEcho {
            fn parse_line(&mut self, line: &str) -> Vec<AgentEvent> {
                vec![AgentEvent::TextDelta(line.into())]
            }
            fn steer(
                &mut self,
                _id: u64,
                prompt: &str,
                _attachments: &[crate::harness::Attachment],
            ) {
                self.replies.push(prompt.to_string());
            }
            fn take_replies(&mut self) -> Vec<String> {
                std::mem::take(&mut self.replies)
            }
        }
        // Emit the first half of a line without '\n', wait until steer arrives on
        // stdin (forcing `tokio::select!` to cancel `read_until` mid-line), then
        // emit the second half + '\n'.
        let mut spec = sh("printf 'prefix-'; read ack; printf 'suffix-%s\\n' \"$ack\"");
        spec.stdin = StdinMode::Protocol {
            initial: String::new(),
        };
        let (launch, handle, rx) = Launch::new(None, true);
        launch.spawn(spec, SteerEcho::default()).unwrap();
        // Give the child a moment to write 'prefix-' and block on `read`.
        std::thread::sleep(std::time::Duration::from_millis(120));
        assert!(handle.steer("ok", &[]));
        assert_eq!(
            collect(rx),
            vec![
                AgentEvent::TextDelta("prefix-suffix-ok".into()),
                AgentEvent::Done(DoneStatus::Completed),
            ]
        );
    }

    #[test]
    fn steer_is_rejected_immediately_after_done_while_child_still_exits() {
        struct DoneOnFirstLine;
        impl LineParser for DoneOnFirstLine {
            fn parse_line(&mut self, line: &str) -> Vec<AgentEvent> {
                vec![
                    AgentEvent::TextDelta(line.into()),
                    AgentEvent::Done(DoneStatus::Completed),
                ]
            }
        }
        // Emits one line (triggering Done), then stays alive briefly before exiting.
        let mut spec = sh("echo finished; sleep 0.3");
        spec.stdin = StdinMode::Protocol {
            initial: "hi\n".into(),
        };
        let (launch, handle, mut rx) = Launch::new(None, true);
        launch.spawn(spec, DoneOnFirstLine).unwrap();
        assert_eq!(
            rx.blocking_recv(),
            Some(AgentEvent::TextDelta("finished".into()))
        );
        assert_eq!(
            rx.blocking_recv(),
            Some(AgentEvent::Done(DoneStatus::Completed))
        );
        // Child is still sleeping during exit, but Done already closed steer_rx.
        assert!(!handle.steer("commit push", &[]));
        assert!(handle.steer_with_ack("commit push", &[]).is_none());
        assert!(collect(rx).is_empty());
    }

    #[test]
    fn steer_ack_stays_unconfirmed_if_child_exits_without_answering() {
        #[derive(Default)]
        struct PendingSteerParser {
            replies: Vec<String>,
            pending: Vec<u64>,
            outcomes: Vec<(u64, bool)>,
        }
        impl LineParser for PendingSteerParser {
            fn parse_line(&mut self, line: &str) -> Vec<AgentEvent> {
                if line == "answered" {
                    for id in self.pending.drain(..) {
                        self.outcomes.push((id, true));
                    }
                }
                vec![AgentEvent::TextDelta(line.into())]
            }
            fn steer(&mut self, id: u64, prompt: &str, _: &[crate::harness::Attachment]) {
                self.replies.push(prompt.to_string());
                self.pending.push(id);
            }
            fn take_replies(&mut self) -> Vec<String> {
                std::mem::take(&mut self.replies)
            }
            fn tracks_steer_outcomes(&self) -> bool {
                true
            }
            fn take_steer_outcomes(&mut self) -> Vec<(u64, bool)> {
                std::mem::take(&mut self.outcomes)
            }
        }

        // Case 1: child exits without ever picking up the steer -> ack dropped (Err).
        let mut spec = sh("read first; echo ready; sleep 0.15");
        spec.stdin = StdinMode::Protocol {
            initial: "hi\n".into(),
        };
        let (launch, handle, mut rx) = Launch::new(None, true);
        launch.spawn(spec, PendingSteerParser::default()).unwrap();
        assert_eq!(
            rx.blocking_recv(),
            Some(AgentEvent::TextDelta("ready".into()))
        );
        let mut ack = handle.steer_with_ack("commit push", &[]).unwrap();
        let _ = collect(rx);
        assert!(!matches!(ack.try_recv(), Ok(true)));

        // Case 2: child answers the steer -> ack resolves to Ok(true).
        let mut spec = sh("read first; echo ready; read second; echo answered");
        spec.stdin = StdinMode::Protocol {
            initial: "hi\n".into(),
        };
        let (launch, handle, mut rx) = Launch::new(None, true);
        launch.spawn(spec, PendingSteerParser::default()).unwrap();
        assert_eq!(
            rx.blocking_recv(),
            Some(AgentEvent::TextDelta("ready".into()))
        );
        let mut ack = handle.steer_with_ack("commit push", &[]).unwrap();
        let _ = collect(rx);
        assert_eq!(ack.try_recv(), Ok(true));
    }

    #[test]
    fn clean_exit_before_protocol_completion_reports_error_instead_of_silent_done() {
        struct IncompleteParser;
        impl LineParser for IncompleteParser {
            fn parse_line(&mut self, _line: &str) -> Vec<AgentEvent> {
                Vec::new()
            }
            fn incomplete_eof_error(&self) -> Option<String> {
                Some("agent exited before finishing the turn.".into())
            }
        }
        let (_handle, rx) = spawn(sh("exit 0"), IncompleteParser).unwrap();
        let events = collect(rx);
        assert_eq!(
            events,
            vec![
                AgentEvent::Error("agent exited before finishing the turn.".into()),
                AgentEvent::Done(DoneStatus::Failed),
            ]
        );
    }

    #[test]
    fn steer_fails_ack_when_child_closed_stdin_even_if_old_prompt_emits_message_start() {
        // Exact regression for P1 finding 1: child closes stdin before steer,
        // then emits a new `message_start` + `result` for the old prompt.
        // Marker files keep that order on a slow machine, where sleeps did
        // not: the shell marks stdin closed, then holds the old prompt's
        // output until the steer's write has failed.
        fn wait_until(what: &str, mut ready: impl FnMut() -> bool) {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
            while !ready() {
                assert!(
                    std::time::Instant::now() < deadline,
                    "timed out waiting for {what}"
                );
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
        }
        let dir = std::env::temp_dir().join(format!("bencode-steer-closed-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let (closed, go) = (dir.join("closed"), dir.join("go"));
        let mut spec = sh(concat!(
            r#"read first; exec 0<&-; : > "$CLOSED"; "#,
            // Bounded, so a failed run leaves no shell behind.
            r#"i=0; while [ ! -e "$GO" ] && [ $i -lt 1000 ]; do sleep 0.01; i=$((i + 1)); done; "#,
            r#"printf '{"type":"stream_event","event":{"type":"message_start","message":{"id":"m1"}}}\n'; "#,
            r#"printf '{"type":"assistant","message":{"id":"m1","content":[{"type":"text","text":"old reply"}]}}\n'; "#,
            r#"printf '{"type":"result","subtype":"success","is_error":false}\n'"#,
        ));
        spec.env = vec![
            ("CLOSED".into(), closed.to_string_lossy().into_owned()),
            ("GO".into(), go.to_string_lossy().into_owned()),
        ];
        spec.stdin = StdinMode::Protocol {
            initial: "hi\n".into(),
        };
        let (launch, handle, rx) = Launch::new(None, true);
        launch
            .spawn(spec, crate::harness::claude::ClaudeParser::default())
            .unwrap();
        wait_until("the shell to close stdin", || closed.exists());
        let mut ack = handle.steer_with_ack("commit push", &[]).unwrap();
        let mut delivered = None;
        wait_until("the steer's write to fail", || match ack.try_recv() {
            Err(oneshot::error::TryRecvError::Empty) => false,
            result => {
                delivered = Some(result);
                true
            }
        });
        assert_eq!(delivered, Some(Ok(false)));
        std::fs::write(&go, "").unwrap();
        let events = collect(rx);
        let _ = std::fs::remove_dir_all(&dir);
        assert!(events.contains(&AgentEvent::TextDelta("old reply".into())));
        assert_eq!(
            events.last(),
            Some(&AgentEvent::Done(DoneStatus::Completed))
        );
    }
}
