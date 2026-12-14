//! An agent turn on a machine (MonoCode `RemoteSession`'s commands, which
//! the host's engine runs). `spawn` gives the app what `harness::spawn`
//! does, a handle and the turn's events, so the transcript, approvals,
//! questions and follow-ups work as they do here. The host runs the CLI and
//! keeps the events; this end follows them over the machine's connection.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context as _, Result, bail};
use bencode_core::harness::handle::{RelayMsg, Steer};
use bencode_core::harness::{
    self, AgentEvent, Attachment, DoneStatus, EventRx, HarnessProcessHandle, SpawnRequest,
};
use bencode_core::remote::protocol::{B64, MAX_UPLOAD_BYTES, Request, SpawnWire};
use tokio::sync::{mpsc, oneshot, watch};

use super::Connection;
use super::connection::DEFAULT_TIMEOUT;

/// `RunSteer` waits on the host until the remote CLI confirms or rejects that
/// specific follow-up (or the turn ends / connection drops).
const STEER_TIMEOUT: Duration = Duration::from_secs(3600);
/// After `RunEnded` arrives, wait briefly for any in-flight `RunSteer` RPC
/// reply to reach this client before closing the event stream for `finish_run`.
const STEER_SETTLE_TIMEOUT: Duration = Duration::from_secs(3);

/// A turn started on a machine: the app keeps `machine` and `run` so it
/// can follow the turn again after a restart (`attach`).
pub struct RemoteTurn {
    pub handle: HarnessProcessHandle,
    pub events: EventRx,
    pub machine: String,
    pub run: String,
}

/// Starts `req` (its `cwd` a `remote://` path) on that machine. Returns at
/// once; the upload and the start happen on the harness runtime, and a
/// failure arrives as the turn's error.
pub fn spawn(req: &SpawnRequest) -> Result<RemoteTurn> {
    let route = super::route(&req.cwd)
        .context("not a folder on a machine")?
        .map_err(anyhow::Error::msg)?;
    if req
        .attachments
        .iter()
        .any(|file| file.mime_type == "inode/directory")
    {
        bail!("Folders cannot be attached in a project on a machine; attach the files instead.");
    }
    let run = super::askpass::random_hex(8).context("no random source")?;
    let (raw_tx, raw_rx) = mpsc::unbounded_channel();
    let (event_tx, events) = mpsc::unbounded_channel();
    let (in_flight_tx, in_flight_rx) = watch::channel(0usize);
    route.conn.follow(&run, raw_tx.clone());
    harness::runtime::runtime().spawn(forward_events(raw_rx, event_tx, in_flight_rx));
    let (relay_tx, relay_rx) = mpsc::unbounded_channel();
    let (cancel_tx, cancel_rx) = oneshot::channel();
    let handle = HarnessProcessHandle::relay(
        relay_tx,
        cancel_tx,
        harness::answers_permissions(req.harness),
        harness::can_steer(req.harness, req.compact),
    );
    let spawn = SpawnWire::new(req, route.host_path.clone(), Vec::new());
    let attachments = req.attachments.clone();
    harness::runtime::runtime().spawn(drive(
        route.conn.clone(),
        run.clone(),
        spawn,
        attachments,
        raw_tx,
        relay_rx,
        cancel_rx,
        in_flight_tx,
    ));
    Ok(RemoteTurn {
        handle,
        events,
        machine: route.machine,
        run,
    })
}

/// Follows a turn the app started before it last quit: its events from
/// the first, then the ones to come. The handle can still cancel it and
/// answer its prompts.
pub fn attach(machine: &str, run: &str, harness: harness::HarnessKind) -> Result<RemoteTurn> {
    let conn = super::connection(machine)
        .with_context(|| format!("BenCode is not connected to the machine {machine}"))?;
    let (raw_tx, raw_rx) = mpsc::unbounded_channel();
    let (event_tx, events) = mpsc::unbounded_channel();
    let (in_flight_tx, in_flight_rx) = watch::channel(0usize);
    conn.follow(run, raw_tx);
    harness::runtime::runtime().spawn(forward_events(raw_rx, event_tx, in_flight_rx));
    let (relay_tx, relay_rx) = mpsc::unbounded_channel();
    let (cancel_tx, cancel_rx) = oneshot::channel();
    let handle = HarnessProcessHandle::relay(
        relay_tx,
        cancel_tx,
        harness::answers_permissions(harness),
        harness::can_steer(harness, false),
    );
    let owned = run.to_string();
    harness::runtime::runtime().spawn(async move {
        let (attach_conn, attach_run) = (conn.clone(), owned.clone());
        let attached = tokio::task::spawn_blocking(move || attach_conn.attach(&attach_run)).await;
        if let Err(err) = attached {
            log::error!("remote: attaching a run panicked: {err}");
        }
        relay(conn, owned, relay_rx, cancel_rx, in_flight_tx).await;
    });
    Ok(RemoteTurn {
        handle,
        events,
        machine: machine.to_string(),
        run: run.to_string(),
    })
}

/// Forwards remote events to the app and, once `RunEnded` closes the raw
/// stream, waits briefly for any in-flight `RunSteer` RPC replies to settle so
/// `finish_run` sees the host's true confirmation before deciding recovery.
async fn forward_events(
    mut raw_rx: mpsc::UnboundedReceiver<AgentEvent>,
    event_tx: mpsc::UnboundedSender<AgentEvent>,
    mut in_flight_rx: watch::Receiver<usize>,
) {
    while let Some(event) = raw_rx.recv().await {
        if event_tx.send(event).is_err() {
            return;
        }
    }
    let _ = tokio::time::timeout(
        STEER_SETTLE_TIMEOUT,
        in_flight_rx.wait_for(|&count| count == 0),
    )
    .await;
}

struct InFlightGuard(watch::Sender<usize>);

impl InFlightGuard {
    fn enter(tx: &watch::Sender<usize>) -> Self {
        tx.send_modify(|n| *n += 1);
        Self(tx.clone())
    }
}

impl Drop for InFlightGuard {
    fn drop(&mut self) {
        self.0.send_modify(|n| *n = n.saturating_sub(1));
    }
}

#[allow(clippy::too_many_arguments)]
async fn drive(
    conn: Arc<Connection>,
    run: String,
    mut spawn: SpawnWire,
    attachments: Vec<Attachment>,
    event_tx: mpsc::UnboundedSender<AgentEvent>,
    relay_rx: mpsc::UnboundedReceiver<RelayMsg>,
    cancel_rx: oneshot::Receiver<()>,
    in_flight_tx: watch::Sender<usize>,
) {
    let start_conn = conn.clone();
    let start_run = run.clone();
    let started = tokio::task::spawn_blocking(move || -> Result<(), String> {
        spawn.attachments = upload_all(&start_conn, &attachments)?;
        start_conn.call::<()>(
            Request::RunStart {
                run: start_run,
                spawn: Box::new(spawn),
            },
            DEFAULT_TIMEOUT,
        )
    })
    .await
    .unwrap_or_else(|err| Err(format!("starting the turn panicked: {err}")));
    if let Err(err) = started {
        conn.unfollow(&run);
        let _ = event_tx.send(AgentEvent::Error(format!(
            "Could not start the turn on the machine: {err}"
        )));
        let _ = event_tx.send(AgentEvent::Done(DoneStatus::Failed));
        return;
    }
    // The follower holds the other sender; the stream ends with the run.
    drop(event_tx);
    relay(conn, run, relay_rx, cancel_rx, in_flight_tx).await;
}

/// Sends what the app asks of the turn to the host, until the handle is
/// gone or the turn is cancelled.
async fn relay(
    conn: Arc<Connection>,
    run: String,
    mut relay_rx: mpsc::UnboundedReceiver<RelayMsg>,
    mut cancel_rx: oneshot::Receiver<()>,
    in_flight_tx: watch::Sender<usize>,
) {
    let (steer_tx, steer_rx) = mpsc::unbounded_channel();
    harness::runtime::runtime().spawn(dispatch_steers(conn.clone(), run.clone(), steer_rx));
    loop {
        tokio::select! {
            msg = relay_rx.recv() => {
                let Some(msg) = msg else { return };
                match msg {
                    RelayMsg::Line(line) => {
                        let _ = send(&conn, Request::RunStdin { run: run.clone(), line }, DEFAULT_TIMEOUT).await;
                    }
                    RelayMsg::Permission(request, allow) => {
                        let _ = send(
                            &conn,
                            Request::RunPermission {
                                run: run.clone(),
                                request,
                                allow,
                            },
                            DEFAULT_TIMEOUT,
                        )
                        .await;
                    }
                    RelayMsg::Steer(steer) => {
                        // Queue onto the per-run ordered steer dispatcher so
                        // permissions/cancels never block, sends stay FIFO even
                        // with attachment uploads, and ACK waits run concurrently.
                        let guard = InFlightGuard::enter(&in_flight_tx);
                        let _ = steer_tx.send((steer, guard));
                    }
                }
            }
            cancelled = &mut cancel_rx => {
                if cancelled.is_ok() {
                    let _ = send(&conn, Request::RunCancel { run: run.clone() }, DEFAULT_TIMEOUT).await;
                }
                return;
            }
        }
    }
}

/// Uploads attachments and dispatches `RunSteer` frames in strict FIFO order for
/// one run, while waiting for each host-side CLI confirmation concurrently.
async fn dispatch_steers(
    conn: Arc<Connection>,
    run: String,
    steer_rx: mpsc::UnboundedReceiver<(Steer, InFlightGuard)>,
) {
    dispatch_steers_with(steer_rx, move |prompt, attachments| {
        let conn = conn.clone();
        let run = run.clone();
        async move {
            let sent = tokio::task::spawn_blocking(move || {
                let files = upload_all(&conn, &attachments)?;
                conn.start_call(Request::RunSteer {
                    run,
                    prompt,
                    attachments: files,
                })
            })
            .await
            .unwrap_or_else(|err| Err(format!("sending a follow-up panicked: {err}")));
            match sent {
                Ok(pending) => Some(async move {
                    let reply =
                        tokio::task::spawn_blocking(move || pending.wait(STEER_TIMEOUT)).await;
                    match reply {
                        Ok(Ok(value)) => value.as_bool().unwrap_or(true),
                        Ok(Err(err)) => {
                            log::warn!("remote: the machine did not confirm a follow-up: {err}");
                            false
                        }
                        Err(err) => {
                            log::error!("remote: waiting on a follow-up panicked: {err}");
                            false
                        }
                    }
                }),
                Err(err) => {
                    log::warn!("remote: could not send a follow-up to the machine: {err}");
                    None
                }
            }
        }
    })
    .await;
}

async fn dispatch_steers_with<F, DFut, WFut>(
    mut steer_rx: mpsc::UnboundedReceiver<(Steer, InFlightGuard)>,
    mut start: F,
) where
    F: FnMut(String, Vec<Attachment>) -> DFut,
    DFut: std::future::Future<Output = Option<WFut>>,
    WFut: std::future::Future<Output = bool> + Send + 'static,
{
    while let Some((steer, guard)) = steer_rx.recv().await {
        let ack = steer.ack;
        match start(steer.prompt, steer.attachments).await {
            Some(wait_ack) => {
                harness::runtime::runtime().spawn(async move {
                    let _guard = guard;
                    let accepted = wait_ack.await;
                    if let Some(ack) = ack {
                        let _ = ack.send(accepted);
                    }
                });
            }
            None => {
                if let Some(ack) = ack {
                    let _ = ack.send(false);
                }
                drop(guard);
            }
        }
    }
}

async fn send(conn: &Arc<Connection>, request: Request, timeout: Duration) -> bool {
    let conn = conn.clone();
    let sent = tokio::task::spawn_blocking(move || conn.call_value(request, timeout)).await;
    match sent {
        Ok(Ok(value)) => value.as_bool().unwrap_or(true),
        Ok(Err(err)) => {
            log::warn!("remote: the machine did not take a request for the turn: {err}");
            false
        }
        Err(err) => {
            log::error!("remote: a request for the turn panicked: {err}");
            false
        }
    }
}

/// Copies each file to the host; the turn reads them there.
fn upload_all(conn: &Arc<Connection>, files: &[Attachment]) -> Result<Vec<Attachment>, String> {
    files
        .iter()
        .map(|file| {
            let bytes = std::fs::read(Path::new(&file.path))
                .map_err(|err| format!("{}: {err}", file.name))?;
            if bytes.len() > MAX_UPLOAD_BYTES {
                return Err(format!("{} is larger than 20 MB", file.name));
            }
            let path: String = conn.call(
                Request::Upload {
                    name: file.name.clone(),
                    bytes: B64(bytes),
                },
                DEFAULT_TIMEOUT,
            )?;
            Ok(Attachment {
                path,
                ..file.clone()
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn forward_events_waits_for_in_flight_steers_before_closing_stream() {
        harness::runtime::runtime().block_on(async {
            let (raw_tx, raw_rx) = mpsc::unbounded_channel();
            let (event_tx, mut events) = mpsc::unbounded_channel();
            let (in_flight_tx, in_flight_rx) = watch::channel(0usize);

            let forwarder =
                harness::runtime::runtime().spawn(forward_events(raw_rx, event_tx, in_flight_rx));
            let guard = InFlightGuard::enter(&in_flight_tx);
            raw_tx
                .send(AgentEvent::Done(DoneStatus::Completed))
                .unwrap();
            // Simulate `RunEnded` closing `raw_rx` while `RunSteer` reply is still in flight.
            drop(raw_tx);

            assert_eq!(
                events.recv().await,
                Some(AgentEvent::Done(DoneStatus::Completed))
            );
            // Stream must still be open until the in-flight steer settles.
            tokio::time::sleep(Duration::from_millis(40)).await;
            assert!(
                matches!(events.try_recv(), Err(mpsc::error::TryRecvError::Empty)),
                "event stream closed before in-flight steer settled"
            );

            drop(guard);
            assert_eq!(events.recv().await, None);
            forwarder.await.unwrap();
        });
    }

    #[test]
    fn dispatch_steers_preserves_send_order_while_waiting_on_acks_concurrently() {
        harness::runtime::runtime().block_on(async {
            let (steer_tx, steer_rx) = mpsc::unbounded_channel();
            let (in_flight_tx, mut in_flight_rx) = watch::channel(0usize);
            let sent = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
            let (release_a_tx, release_a_rx) = oneshot::channel::<bool>();
            let release_a = Arc::new(std::sync::Mutex::new(Some(release_a_rx)));

            let sent_for_cb = sent.clone();
            let release_for_cb = release_a.clone();
            let dispatcher = harness::runtime::runtime().spawn(dispatch_steers_with(
                steer_rx,
                move |prompt, _| {
                    let sent = sent_for_cb.clone();
                    let release = release_for_cb.clone();
                    async move {
                        if prompt == "A" {
                            // Simulate a slow attachment upload for A.
                            tokio::time::sleep(Duration::from_millis(50)).await;
                        }
                        sent.lock().unwrap().push(prompt.clone());
                        let wait_rx = if prompt == "A" {
                            release.lock().unwrap().take()
                        } else {
                            None
                        };
                        Some(async move {
                            match wait_rx {
                                Some(rx) => rx.await.unwrap_or(false),
                                None => true,
                            }
                        })
                    }
                },
            ));

            let (ack_a_tx, ack_a_rx) = oneshot::channel();
            let (ack_b_tx, ack_b_rx) = oneshot::channel();
            steer_tx
                .send((
                    Steer {
                        prompt: "A".into(),
                        attachments: Vec::new(),
                        ack: Some(ack_a_tx),
                    },
                    InFlightGuard::enter(&in_flight_tx),
                ))
                .unwrap();
            steer_tx
                .send((
                    Steer {
                        prompt: "B".into(),
                        attachments: Vec::new(),
                        ack: Some(ack_b_tx),
                    },
                    InFlightGuard::enter(&in_flight_tx),
                ))
                .unwrap();
            drop(steer_tx);

            // B must resolve concurrently even while A's ACK is still held.
            assert_eq!(ack_b_rx.await, Ok(true));
            // Yet A must have been dispatched BEFORE B despite its slow upload.
            assert_eq!(
                *sent.lock().unwrap(),
                vec!["A".to_string(), "B".to_string()]
            );
            // The ACK wakes this task before the detached sender drops its
            // guard. Observe both transitions without relying on scheduling.
            async fn wait_for_count(rx: &mut watch::Receiver<usize>, count: usize) {
                tokio::time::timeout(Duration::from_secs(2), rx.wait_for(|&n| n == count))
                    .await
                    .expect("in-flight count did not settle")
                    .unwrap();
            }
            wait_for_count(&mut in_flight_rx, 1).await;

            release_a_tx.send(true).unwrap();
            assert_eq!(ack_a_rx.await, Ok(true));
            dispatcher.await.unwrap();
            wait_for_count(&mut in_flight_rx, 0).await;
        });
    }
}
