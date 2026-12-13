use std::{
    collections::{HashMap, VecDeque},
    future::{pending, Future},
    io,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};

use anyhow::{bail, ensure, Context, Result};
use serde_json::json;
use subtle::ConstantTimeEq;
use tokio::{
    io::AsyncReadExt,
    process::{Child, Command},
    sync::{watch, Mutex as AsyncMutex, OwnedSemaphorePermit, Semaphore},
    time::{sleep, sleep_until, timeout, timeout_at, Instant},
};

use crate::{
    auth::Access,
    host::{pane_not_found, Herdr},
    image::{self, ImageError, StoredImage, Upload, UploadPermit},
    machines::MachineError,
    pty::Pty,
};

const HIGH: usize = 256 * 1024;
const LOW: usize = 64 * 1024;
const REPLAY: usize = 128 * 1024;
const CHUNK: usize = 8 * 1024;
const PAUSE_MAX: Duration = Duration::from_secs(10);
const STALL: Duration = Duration::from_secs(2);
const IDLE: Duration = Duration::from_secs(30);
const READY_MAX: Duration = Duration::from_secs(6);
const SESSION_LIMIT: usize = 32;
const REATTACH_WINDOW: Duration = Duration::from_millis(1200);
const REATTACH_DELAY: Duration = Duration::from_millis(80);
const REATTACH_ATTEMPTS: usize = 4;
const SCROLL_TTL: Duration = Duration::from_secs(1);
const FRAME: &[u8] = b"\x1b[?2026h";
// herdr 0.9.5's direct-attach client queries our PTY before it asks the server to attach.
const HOST_PROBES: [&[u8]; 2] = [b"\x1b[?1016$p\x1b[c", b"\x1b[?1016$p\x1b[?u\x1b[c"];
// Stop before herdr's 250 ms timeout so a late DA1 cannot become terminal input.
const HOST_PROBE_WINDOW: Duration = Duration::from_millis(200);
// herdr accepts a connected `terminal attach` client only when its event loop next
// wakes, which is every 250 ms when nothing else happens. One cheap read-only API
// request wakes it right after the probe reply. A request can itself wait up to
// 100 ms for herdr's first read of the connection, so a couple of spaced follow-ups
// run, but only while the first frame has still not arrived.
const WAKE_METHOD: &str = "workspace.list";
const WAKE_ATTEMPTS: u8 = 3;
const WAKE_SPACING: Duration = Duration::from_millis(20);
// DA1 ends either query. With no separate 1016 or keyboard flags reports,
// herdr leaves pixel mouse and escape disambiguation disabled.
const HOST_PROBE_REPLY: &[u8] = b"\x1b[?1;2c";

#[derive(Default)]
struct LocalStartupProbe {
    suffix: Vec<u8>,
    done: bool,
}

impl LocalStartupProbe {
    // None means the caller can publish the original chunk directly. While matching,
    // retain only a possible split probe/frame marker, not the startup output itself.
    fn filter(&mut self, data: &[u8], in_window: bool) -> Option<(Vec<u8>, bool)> {
        if self.done {
            return None;
        }
        let mut bytes = std::mem::take(&mut self.suffix);
        bytes.extend_from_slice(data);
        if !in_window {
            self.done = true;
            return Some((bytes, false));
        }
        let frame = bytes.windows(FRAME.len()).position(|part| part == FRAME);
        let probe = HOST_PROBES
            .iter()
            .filter_map(|probe| {
                bytes
                    .windows(probe.len())
                    .position(|part| part == *probe)
                    .map(|start| (start, probe.len()))
            })
            .min();
        if let Some((start, len)) =
            probe.filter(|(start, _)| frame.is_none_or(|frame| *start < frame))
        {
            bytes.drain(start..start + len);
            self.done = true;
            return Some((bytes, true));
        }
        if frame.is_some() {
            self.done = true;
        } else {
            let markers = [HOST_PROBES[0], HOST_PROBES[1], FRAME];
            let longest = markers.iter().map(|marker| marker.len()).max().unwrap_or(0);
            let keep = (1..longest)
                .rev()
                .find(|&len| {
                    len <= bytes.len()
                        && markers
                            .iter()
                            .any(|marker| marker.starts_with(&bytes[bytes.len() - len..]))
                })
                .unwrap_or(0);
            self.suffix = bytes.split_off(bytes.len() - keep);
        }
        Some((bytes, false))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum End {
    Normal,
    GatewayStopping,
    HeartbeatTimeout,
    Unauthenticated,
    AppAuthUnavailable,
    Takeover,
    Flow,
    Exited(Option<i32>),
    Busy,
    PaneNotFound,
    Machine(MachineError),
    Error,
}

pub struct Chunk {
    pub offset: u64,
    pub bytes: Vec<u8>,
}

#[derive(Clone, Copy, PartialEq)]
pub enum AttachMode {
    Normal,
    TakeOver,
    Observe,
}

struct Client {
    observer_only: bool,
    base: u64,
    ack: u64,
    sent: u64,
    last_progress: Instant,
    blocking_since: Option<Instant>,
    end: watch::Sender<Option<End>>,
    image_token: Option<(String, Access)>,
    /// The authenticated client behind this attach, once the caller has bound it.
    principal: Option<Access>,
}

struct Output {
    tail: VecDeque<u8>,
    end_offset: u64,
    clients: std::collections::BTreeMap<u64, Client>,
    next_id: u64,
    writer: Option<u64>,
    ready: bool,
    paused: bool,
    pane_missing: bool,
    detached: bool,
    idle_since: Option<Instant>,
    exit: Option<End>,
    finished_at: Option<Instant>,
    startup_suffix: Vec<u8>,
}

impl Output {
    fn new() -> Self {
        Self {
            tail: VecDeque::new(),
            end_offset: 0,
            clients: Default::default(),
            next_id: 0,
            writer: None,
            ready: false,
            paused: false,
            pane_missing: false,
            detached: false,
            idle_since: None,
            exit: None,
            finished_at: None,
            startup_suffix: Vec::new(),
        }
    }

    fn remove(&mut self, id: u64, reason: End, now: Instant) -> bool {
        let Some(client) = self.clients.remove(&id) else {
            return false;
        };
        if self.clients.is_empty() {
            self.idle_since = Some(now);
        }
        client.end.send_replace(Some(reason));
        if self.writer == Some(id) {
            self.writer = self
                .clients
                .iter()
                .find_map(|(&id, client)| (!client.observer_only).then_some(id));
        }
        true
    }

    fn detach(&mut self, id: u64) {
        if self.remove(id, End::Normal, Instant::now()) && self.clients.is_empty() {
            self.detached = true;
        }
    }

    fn detach_expired(&mut self, now: Instant) -> bool {
        // Keep the PTY and replay tail available after an unexpected disconnect.
        self.detached |= self
            .idle_since
            .is_some_and(|since| now.duration_since(since) >= IDLE);
        self.detached
    }

    fn ready_for(&self, id: u64) -> bool {
        self.ready
            && self.writer == Some(id)
            && !self.pane_missing
            && !self.detached
            && self.exit.is_none()
    }

    fn reattach_until(&self) -> Option<Instant> {
        self.finished_at
            .filter(|_| self.detached && self.exit == Some(End::Normal))
            .map(|finished| finished + REATTACH_WINDOW)
    }

    fn trim(&mut self) {
        // Keep the reconnect tail and all bytes any healthy client has not yet sent.
        let base = self.end_offset.saturating_sub(REPLAY as u64);
        let base = self
            .clients
            .values()
            .fold(base, |min, client| min.min(client.sent));
        let start = self.end_offset - self.tail.len() as u64;
        self.tail.drain(..(base - start) as usize);
    }

    fn join(&mut self, mode: AttachMode) -> (u64, watch::Receiver<Option<End>>, Chunk) {
        let takeover = mode == AttachMode::TakeOver;
        if takeover {
            if let Some(writer) = self.writer {
                self.remove(writer, End::Takeover, Instant::now());
            }
        }
        self.idle_since = None;
        self.next_id += 1;
        let id = self.next_id;
        let start = self.end_offset - self.tail.len() as u64;
        let from = self.end_offset.saturating_sub(REPLAY as u64) - start;
        let (from, to) = self.replay_bounds(from as usize);
        let base = start + from as u64;
        let snapshot = Chunk {
            offset: (to - from) as u64,
            bytes: self.tail.range(from..to).copied().collect(),
        };
        let (end, receiver) = watch::channel(None);
        self.clients.insert(
            id,
            Client {
                observer_only: mode == AttachMode::Observe,
                base,
                ack: base,
                sent: start + to as u64,
                last_progress: Instant::now(),
                blocking_since: None,
                end,
                image_token: None,
                principal: None,
            },
        );
        if (self.writer.is_none() && mode != AttachMode::Observe) || takeover {
            self.writer = Some(id);
        }
        self.trim();
        (id, receiver, snapshot)
    }

    fn replay_bounds(&self, from: usize) -> (usize, usize) {
        let mut to = self.tail.len();
        if let Some((trailing, lead)) = self
            .tail
            .iter()
            .rev()
            .take(4)
            .enumerate()
            .find(|(_, byte)| !continuation(**byte))
        {
            let width = match lead {
                0xc2..=0xdf => 2,
                0xe0..=0xef => 3,
                0xf0..=0xf4 => 4,
                _ => 1,
            };
            if width > trailing + 1 {
                // Leave the incomplete code point unsent; normal output reads it next.
                to -= trailing + 1;
            }
        }
        let mut from = from.min(to);
        // A UTF-8 continuation can occupy at most three bytes at the replay boundary.
        for _ in 0..3 {
            if from >= to || !continuation(self.tail[from]) {
                break;
            }
            from += 1;
        }
        (from, to)
    }

    fn publish(&mut self, data: &[u8], now: Instant) {
        for client in self.clients.values_mut() {
            if client.ack == self.end_offset {
                client.last_progress = now;
            }
        }
        if !self.ready {
            // v0.9.5 emits synchronized output only when it renders the first direct-attach frame.
            self.startup_suffix.extend_from_slice(data);
            self.ready = self
                .startup_suffix
                .windows(FRAME.len())
                .any(|bytes| bytes == FRAME);
            let keep = if self.ready { 0 } else { FRAME.len() - 1 };
            let drop = self.startup_suffix.len().saturating_sub(keep);
            self.startup_suffix.drain(..drop);
        }
        self.end_offset += data.len() as u64;
        self.tail.extend(data);
        self.trim();
    }

    fn ack(&mut self, id: u64, offset: u64, now: Instant) -> bool {
        let Some(client) = self.clients.get_mut(&id) else {
            return true;
        };
        let Some(absolute) = client
            .base
            .checked_add(offset)
            .filter(|&offset| offset <= client.sent)
        else {
            return false;
        };
        if absolute > client.ack {
            client.ack = absolute;
            client.last_progress = now;
        }
        true
    }

    fn budget(&mut self, now: Instant) -> usize {
        let max = |out: &Self| {
            out.clients
                .values()
                .map(|client| (out.end_offset - client.ack) as usize)
                .max()
                .unwrap_or(0)
        };
        let outstanding = max(self);
        if outstanding >= HIGH {
            self.paused = true;
        }
        if self.paused {
            let stalled: Vec<_> = self
                .clients
                .iter_mut()
                .filter_map(|(&id, client)| {
                    if self.end_offset - client.ack <= LOW as u64 {
                        client.blocking_since = None;
                        return None;
                    }
                    let since = *client.blocking_since.get_or_insert(now);
                    (now.duration_since(client.last_progress) >= STALL
                        || now.duration_since(since) >= PAUSE_MAX)
                        .then_some(id)
                })
                .collect();
            for id in stalled {
                self.remove(id, End::Flow, now);
            }
            if max(self) <= LOW {
                self.paused = false;
            }
        }
        if self.paused {
            0
        } else {
            CHUNK.min(HIGH - max(self))
        }
    }
}

fn continuation(byte: u8) -> bool {
    byte & 0xc0 == 0x80
}

struct InputState {
    pane: String,
    last_writer: Option<u64>,
    bottom_checked: Option<Instant>,
    // Mirrors the attach CLI's raw Ctrl+B prefix between browser frames.
    prefix: bool,
}

struct TerminalPty {
    pty: Arc<Pty>,
    cols: u16,
    rows: u16,
}

pub struct Session {
    pty: Mutex<TerminalPty>,
    terminal: String,
    herdr: Herdr,
    out: Mutex<Output>,
    signal: watch::Sender<u64>,
    serial_input: AsyncMutex<InputState>,
}

impl Session {
    fn remote_error(&self) -> Option<MachineError> {
        self.herdr.remote.as_ref().and_then(|remote| remote.error())
    }

    async fn remote_closed(&self) -> MachineError {
        match &self.herdr.remote {
            Some(remote) => remote.closed().await,
            None => pending().await,
        }
    }

    fn changed(&self) {
        self.signal
            .send_modify(|generation| *generation = generation.wrapping_add(1));
    }

    fn resize(&self, cols: u16, rows: u16) {
        let mut pty = self.pty.lock().unwrap();
        pty.cols = cols;
        pty.rows = rows;
        let _ = pty.pty.resize(cols, rows);
    }

    async fn run(
        self: Arc<Self>,
        mut child: Child,
        mut spawned: Instant,
        mut stop: watch::Receiver<bool>,
        slot: OwnedSemaphorePermit,
        retry_until: Option<Instant>,
    ) {
        let mut pty = self.pty.lock().unwrap().pty.clone();
        let mut retries = 0;
        let reason = loop {
            let reason = self.run_attempt(&pty, child, spawned, &mut stop).await;
            let can_retry = || {
                retry_until.is_some_and(|until| Instant::now() < until)
                    && !*stop.borrow()
                    && !self.out.lock().unwrap().detached
                    && self.remote_error().is_none()
            };
            if reason != End::Busy || retries >= REATTACH_ATTEMPTS || !can_retry() {
                break reason;
            }
            retries += 1;
            sleep(REATTACH_DELAY).await;
            if !can_retry() {
                break reason;
            }
            let command = attach_command(&self.herdr, &self.terminal, false);
            let mut current = self.pty.lock().unwrap();
            spawned = Instant::now();
            let Ok((next, next_child)) =
                command.and_then(|cmd| Ok(Pty::spawn(cmd, current.cols, current.rows)?))
            else {
                break End::Error;
            };
            pty = Arc::new(next);
            current.pty = pty.clone();
            child = next_child;
        };
        let mut out = self.out.lock().unwrap();
        drop(slot);
        out.exit = Some(reason);
        out.finished_at = Some(Instant::now());
        self.changed();
    }

    async fn run_attempt(
        &self,
        pty: &Pty,
        mut child: Child,
        spawned: Instant,
        stop: &mut watch::Receiver<bool>,
    ) -> End {
        let diagnostic = child.stderr.take().map(|pipe| {
            tokio::spawn(async move {
                let mut buf = Vec::new();
                let _ = pipe.take(64 * 1024).read_to_end(&mut buf).await;
                buf
            })
        });
        let mut changed = self.signal.subscribe();
        let started = Instant::now();
        let mut tick = tokio::time::interval(Duration::from_millis(50));
        let mut bytes = [0; CHUNK];
        let mut remote_startup = Vec::new();
        let remote_attach = self.herdr.remote.is_some();
        let mut local_probe = LocalStartupProbe::default();
        let probe_deadline = spawned + HOST_PROBE_WINDOW;
        let mut wake: Option<(Instant, u8)> = None;
        // Dropping the set at the end of the attempt aborts requests still in flight.
        let mut wake_requests = tokio::task::JoinSet::new();
        let forced = loop {
            if *stop.borrow() {
                break Some(End::Normal);
            }
            let (budget, ready) = {
                let mut out = self.out.lock().unwrap();
                if out.pane_missing {
                    break Some(End::PaneNotFound);
                }
                let count = out.clients.len();
                let now = Instant::now();
                let budget = out.budget(now);
                if count != out.clients.len() {
                    self.changed();
                }
                if out.detach_expired(now) {
                    break Some(End::Normal);
                }
                (budget, out.ready)
            };
            if !ready && started.elapsed() >= READY_MAX {
                break Some(End::Error);
            }
            tokio::select! {
                biased;
                error = self.remote_closed() => break Some(End::Machine(error)),
                _ = stop.changed() => {},
                _ = tick.tick() => {},
                _ = changed.changed() => {},
                _ = async { sleep_until(wake.map_or_else(Instant::now, |(at, _)| at)).await }, if wake.is_some() && !ready => {
                    let (_, left) = wake.take().unwrap();
                    let herdr = self.herdr.clone();
                    wake_requests.spawn(async move {
                        let _ = herdr.rpc(WAKE_METHOD, json!({})).await;
                    });
                    if left > 1 {
                        wake = Some((Instant::now() + WAKE_SPACING, left - 1));
                    }
                },
                result = pty.read(&mut bytes[..budget]), if budget > 0 => match result {
                    Ok(0) => break None,
                    Ok(count) => {
                        let mut data = &bytes[..count];
                        // Only a locally spawned client owns this PTY before its first frame.
                        // A remote login banner can contain arbitrary bytes, so never reply there.
                        let filtered = if remote_attach { None } else { local_probe.filter(data, Instant::now() < probe_deadline) };
                        if let Some((filtered, reply)) = &filtered {
                            data = filtered;
                            let now = Instant::now();
                            if *reply && now < probe_deadline {
                                let deadline = probe_deadline.min(now + Duration::from_millis(50));
                                let _ = timeout_at(deadline, pty.write(HOST_PROBE_REPLY)).await;
                                wake = Some((Instant::now(), WAKE_ATTEMPTS));
                            }
                        }
                        if data.is_empty() {
                            continue;
                        }
                        let mut out = self.out.lock().unwrap();
                        if remote_attach && !ready {
                            // A remote PTY merges command diagnostics with output. Do not send
                            // login banners or failed startup diagnostics to browsers.
                            remote_startup.extend_from_slice(data);
                            if let Some(start) = remote_startup.windows(FRAME.len()).position(|bytes| bytes == FRAME) {
                                out.publish(&remote_startup[start..], Instant::now());
                                remote_startup.clear();
                            } else {
                                let drop = remote_startup.len().saturating_sub(CHUNK);
                                remote_startup.drain(..drop);
                            }
                        } else {
                            out.publish(data, Instant::now());
                        }
                        self.changed();
                    },
                    Err(_) => break Some(End::Error),
                },
            }
        };
        if !local_probe.suffix.is_empty() {
            self.out
                .lock()
                .unwrap()
                .publish(&local_probe.suffix, Instant::now());
        }
        if forced.is_some() {
            if remote_attach && forced == Some(End::Normal) {
                if let Some(pid) = child.id() {
                    // Let the SSH client unwind its multiplexed session.
                    unsafe { nix::libc::kill(pid as i32, nix::libc::SIGTERM) };
                }
            } else {
                let _ = child.start_kill();
            }
        }
        let code = match timeout(Duration::from_secs(2), child.wait()).await {
            Ok(Ok(status)) => status.code(),
            _ => {
                let _ = child.kill().await;
                None
            }
        };
        let diagnostic = if let Some(mut task) = diagnostic {
            match timeout(Duration::from_millis(250), &mut task).await {
                Ok(Ok(bytes)) => bytes,
                _ => {
                    task.abort();
                    Vec::new()
                }
            }
        } else {
            Vec::new()
        };
        let diagnostic = String::from_utf8_lossy(&diagnostic);
        let out = self.out.lock().unwrap();
        forced.unwrap_or_else(|| {
            if let Some(error) = self.remote_error() {
                End::Machine(error)
            } else if remote_attach && code == Some(127) {
                End::Machine(MachineError::HerdrMissing)
            } else if remote_attach && code == Some(255) {
                let reason = if diagnostic.contains("Session open refused by peer")
                    || diagnostic.contains("administratively prohibited")
                    || diagnostic.contains("session request failed")
                {
                    MachineError::SessionRefused
                } else {
                    MachineError::Unavailable
                };
                End::Machine(reason)
            } else if diagnostic.contains("terminal attach taken over")
                || (remote_attach
                    && code == Some(1)
                    && String::from_utf8_lossy(
                        &out.tail
                            .range(out.tail.len().saturating_sub(256)..)
                            .copied()
                            .collect::<Vec<_>>(),
                    )
                    .contains("terminal attach taken over"))
            {
                End::Takeover
            } else if !out.ready
                && ((!remote_attach
                    && diagnostic.contains("already")
                    && diagnostic.contains("attach"))
                    || String::from_utf8_lossy(&remote_startup)
                        .contains("already has an attached client"))
            {
                End::Busy
            } else if !out.ready {
                End::Error
            } else {
                End::Exited(code)
            }
        })
    }
}

fn attach_command(herdr: &Herdr, terminal: &str, takeover: bool) -> Result<Command> {
    if let Some(remote) = &herdr.remote {
        if let Some(error) = remote.error() {
            return Err(error.into());
        }
        return remote.attach(terminal, takeover);
    }
    let mut command = Command::new(&herdr.binary);
    command
        .args(["terminal", "attach", terminal])
        .env("HERDR_SOCKET_PATH", &herdr.socket)
        .env_remove("HERDR_SESSION");
    if takeover {
        command.arg("--takeover");
    }
    Ok(command)
}

type SessionKey = (String, String, Option<PathBuf>);

fn session_key(host: &str, terminal: &str, herdr: &Herdr) -> SessionKey {
    (
        host.into(),
        terminal.into(),
        herdr.remote.as_ref().map(|r| r.generation().into()),
    )
}

/// Who holds the input lease of one terminal, for decisions that must not override it.
#[derive(Debug, PartialEq, Eq)]
pub enum InputHolder {
    /// No attached client currently holds input.
    Free,
    /// An attached client bound to this principal holds input.
    By(Access),
    /// A client holds input but was never bound to a principal.
    Unknown,
}

pub struct Terminals {
    sessions: AsyncMutex<HashMap<SessionKey, Arc<Session>>>,
    slots: Arc<Semaphore>,
    stop: watch::Receiver<bool>,
}

impl Terminals {
    pub fn new(stop: watch::Receiver<bool>) -> Self {
        Self {
            sessions: AsyncMutex::new(HashMap::new()),
            slots: Arc::new(Semaphore::new(SESSION_LIMIT)),
            stop,
        }
    }

    pub async fn image_target(
        &self,
        (host, herdr): (&str, &Herdr),
        terminal: &str,
        token: &str,
        access: &Access,
    ) -> Option<ImageTarget> {
        let key = session_key(host, terminal, herdr);
        let session = self.sessions.lock().await.get(&key)?.clone();
        let (writer, end) = {
            let out = session.out.lock().unwrap();
            let writer = out.writer?;
            let client = out.clients.get(&writer)?;
            let (expected, principal) = client.image_token.as_ref()?;
            if !out.ready_for(writer)
                || principal != access
                || !bool::from(expected.as_bytes().ct_eq(token.as_bytes()))
            {
                return None;
            }
            (writer, client.end.subscribe())
        };
        Some(ImageTarget {
            session,
            writer,
            end,
        })
    }

    /// Reports the current input holder without attaching or taking input.
    pub async fn input_holder(&self, (host, herdr): (&str, &Herdr), terminal: &str) -> InputHolder {
        let key = session_key(host, terminal, herdr);
        let Some(session) = self.sessions.lock().await.get(&key).cloned() else {
            return InputHolder::Free;
        };
        let out = session.out.lock().unwrap();
        if out.exit.is_some() || out.detached {
            return InputHolder::Free;
        }
        match out.writer.and_then(|id| out.clients.get(&id)) {
            None => InputHolder::Free,
            Some(client) => client
                .principal
                .clone()
                .map_or(InputHolder::Unknown, InputHolder::By),
        }
    }

    pub async fn wait_for_exit(&self) {
        let _ = timeout(crate::TERMINAL_SHUTDOWN, async {
            let sessions = self.sessions.lock().await;
            for session in sessions.values() {
                let mut updates = session.signal.subscribe();
                while session.out.lock().unwrap().exit.is_none() {
                    if updates.changed().await.is_err() {
                        break;
                    }
                }
            }
        })
        .await;
    }

    pub async fn attach(
        &self,
        (host_id, herdr): (&str, &Herdr),
        terminal: &str,
        cols: u16,
        rows: u16,
        mode: AttachMode,
    ) -> Result<Subscription> {
        let takeover = mode == AttachMode::TakeOver;
        ensure!(!*self.stop.borrow(), "gateway shutting down");
        let key = session_key(host_id, terminal, herdr);
        loop {
            ensure!(!*self.stop.borrow(), "gateway shutting down");
            let mut sessions = self.sessions.lock().await;
            sessions.retain(|_, session| {
                let out = session.out.lock().unwrap();
                out.exit.is_none()
                    || out
                        .reattach_until()
                        .is_some_and(|until| Instant::now() < until)
            });
            let previous = sessions.get(&key).cloned();
            if let Some(session) = &previous {
                let (running, detached) = {
                    let out = session.out.lock().unwrap();
                    (out.exit.is_none(), out.detached)
                };
                if running {
                    drop(sessions);
                    if detached {
                        let mut updates = session.signal.subscribe();
                        timeout(crate::TERMINAL_SHUTDOWN, async {
                            while session.out.lock().unwrap().exit.is_none() {
                                if updates.changed().await.is_err() {
                                    break;
                                }
                            }
                        })
                        .await
                        .context("previous attach did not exit")?;
                    } else if let Some(joined) =
                        Self::join(session.clone(), cols, rows, mode).await?
                    {
                        return Ok(joined);
                    }
                    continue;
                }
            }
            // Reserve capacity before a pane.list RPC. An abandoned request drops
            // its permit, and existing sessions can be joined even at capacity.
            let slot = self
                .slots
                .clone()
                .try_acquire_owned()
                .context("too many attached panes")?;
            drop(sessions);
            let pane = herdr
                .pane_for_terminal(terminal)
                .await?
                .ok_or(PaneNotFound)?;
            let mut sessions = self.sessions.lock().await;
            ensure!(!*self.stop.borrow(), "gateway shutting down");
            if sessions.get(&key).is_some_and(|current| {
                previous
                    .as_ref()
                    .is_none_or(|previous| !Arc::ptr_eq(previous, current))
            }) {
                continue;
            }
            let retry_until = if takeover {
                None
            } else {
                previous
                    .as_ref()
                    .and_then(|session| session.out.lock().unwrap().reattach_until())
            };
            let command = attach_command(herdr, &pane.terminal_id, takeover)?;
            let spawned = Instant::now();
            let (pty, child) = Pty::spawn(command, cols, rows)?;
            let (signal, updates) = watch::channel(0);
            let mut out = Output::new();
            let (id, end, replay) = out.join(mode);
            let session = Arc::new(Session {
                pty: Mutex::new(TerminalPty {
                    pty: Arc::new(pty),
                    cols,
                    rows,
                }),
                terminal: terminal.into(),
                herdr: herdr.clone(),
                out: Mutex::new(out),
                signal,
                serial_input: AsyncMutex::new(InputState {
                    pane: pane.pane_id,
                    last_writer: None,
                    bottom_checked: None,
                    prefix: false,
                }),
            });
            sessions.insert(key, session.clone());
            tokio::spawn(
                session
                    .clone()
                    .run(child, spawned, self.stop.clone(), slot, retry_until),
            );
            return Ok(Subscription {
                session,
                id,
                end,
                replay,
                writer_on_join: mode != AttachMode::Observe,
                updates,
            });
        }
    }

    async fn join(
        session: Arc<Session>,
        cols: u16,
        rows: u16,
        mode: AttachMode,
    ) -> Result<Option<Subscription>> {
        let mut state = session.serial_input.lock().await;
        let mut out = session.out.lock().unwrap();
        if let Some(error) = session.remote_error() {
            return Err(error.into());
        }
        if out.detached || out.exit.is_some() {
            return Ok(None);
        }
        ensure!(!out.pane_missing, "attach ended; reconnect");
        ensure!(out.clients.len() < 16, "too many viewers");
        let (id, end, replay) = out.join(mode);
        if out.writer == Some(id) {
            state.bottom_checked = None;
            session.resize(cols, rows);
        }
        session.changed();
        let updates = session.signal.subscribe();
        Ok(Some(Subscription {
            session: session.clone(),
            id,
            end,
            replay,
            writer_on_join: out.writer == Some(id),
            updates,
        }))
    }
}

pub struct ImageTarget {
    session: Arc<Session>,
    writer: u64,
    pub end: watch::Receiver<Option<End>>,
}

impl ImageTarget {
    pub fn ended(end: Option<&End>) -> ImageError {
        match end {
            Some(End::Machine(error)) => ImageError::Machine(*error),
            _ => ImageError::NotReady,
        }
    }

    fn check_ready(&self, authorized: &impl Fn() -> bool) -> Result<(), ImageError> {
        if let Some(error) = self.session.remote_error() {
            return Err(ImageError::Machine(error));
        }
        if !authorized() || !self.session.out.lock().unwrap().ready_for(self.writer) {
            return Err(ImageError::NotReady);
        }
        Ok(())
    }

    pub async fn paste(
        mut self,
        state_dir: &Path,
        upload: Upload,
        permit: UploadPermit,
        authorized: impl Fn() -> bool,
        use_device: impl FnOnce() -> Result<(), crate::app_auth::Failure>,
    ) -> Result<StoredImage, ImageError> {
        // Use the same serial lock as WebSocket text and key input, including
        // across a takeover. Never retry a send whose outcome is unknown.
        let serial = self.session.serial_input.lock().await;
        self.check_ready(&authorized)?;
        if serial.prefix {
            // Do not bypass the attach CLI's pending prefix or feed it an image reference.
            return Err(ImageError::PrefixPending);
        }
        let Session {
            herdr, terminal, ..
        } = &*self.session;
        let input_error = |error: anyhow::Error| {
            if let Some(error) = error
                .downcast_ref::<MachineError>()
                .copied()
                .or_else(|| self.session.remote_error())
            {
                ImageError::Machine(error)
            } else if pane_not_found(&error) {
                ImageError::PaneGone
            } else {
                ImageError::Input
            }
        };
        let pane = herdr
            .pane_for_terminal(terminal)
            .await
            .map_err(input_error)?
            .ok_or(ImageError::PaneGone)?
            .pane_id;
        let info = herdr
            .input_pane(&pane, terminal)
            .await
            .map_err(input_error)?
            .ok_or(ImageError::PaneGone)?;
        // In herdr, `cwd` can be set by terminal output (OSC 7);
        // `foreground_cwd` is taken from the actual PTY process group.
        let cwd = info["foreground_cwd"].as_str().map(Path::new);
        self.check_ready(&authorized)?;
        use_device().map_err(ImageError::AppAuth)?;
        let (stored, _permit) = if let Some(remote) = &herdr.remote {
            let stored = tokio::select! {
                biased;
                end = self.end.wait_for(Option::is_some) => return Err(Self::ended(end.ok().as_deref().and_then(Option::as_ref))),
                result = image::store_remote(remote, cwd, upload) => result?,
            };
            (stored, permit)
        } else {
            let cwd = cwd.map(Path::to_owned);
            let state_dir = state_dir.to_owned();
            let (stored, permit) = tokio::task::spawn_blocking(move || {
                (image::store(cwd, &state_dir, upload), permit)
            })
            .await
            .map_err(|_| ImageError::Storage)?;
            (stored.map_err(|_| ImageError::Storage)?, permit)
        };
        if !herdr
            .prepare_input(&pane, terminal)
            .await
            .map_err(input_error)?
        {
            return Err(ImageError::PaneGone);
        }
        self.check_ready(&authorized)?;
        herdr
            .text(&pane, &stored.reference(), false)
            .await
            .map_err(input_error)?;
        Ok(stored)
    }
}

pub enum Input {
    Raw(String),
    Keys(Vec<String>),
    Scroll(Scroll),
}

#[derive(serde::Deserialize)]
#[serde(tag = "action", rename_all = "kebab-case", deny_unknown_fields)]
pub enum Scroll {
    Wheel {
        steps: i8,
        column: u16,
        row: u16,
        modifiers: u8,
    },
    Bottom,
    Position,
    /// Moves the shared viewport to an absolute offset from the bottom (search results).
    To {
        #[serde(rename = "offsetFromBottom")]
        offset_from_bottom: u64,
    },
    PiReply,
}

/// Farthest offset a client may ask for; herdr clamps to the real scrollback anyway.
const MAX_SCROLL_TARGET: u64 = 10_000_000;

impl Scroll {
    pub fn valid(&self) -> bool {
        match self {
            Self::Wheel {
                steps, modifiers, ..
            } => *steps != 0 && steps.unsigned_abs() <= 32 && modifiers & !28 == 0,
            Self::To { offset_from_bottom } => *offset_from_bottom <= MAX_SCROLL_TARGET,
            _ => true,
        }
    }
}

enum PaneInput<'a> {
    Text(&'a str, bool),
    Keys(&'a [String]),
    /// Reads the scroll position; with a target, first moves the viewport there.
    ScrollPosition {
        target: Option<u64>,
    },
    PiReply,
}

impl PaneInput<'_> {
    // Outer None denotes a stale pane ID; the inner value is a scroll position
    // only for requests that read or set it through the herdr API.
    async fn submit(
        &self,
        herdr: &Herdr,
        state: &mut InputState,
        terminal: &str,
    ) -> Result<Option<Option<u64>>> {
        if let Self::PiReply = self {
            state.bottom_checked = None;
            return crate::pi_reply::jump(herdr, &state.pane, terminal)
                .await
                .map(|result| result.map(Some));
        }
        if let Self::ScrollPosition { target } = self {
            let Some(info) = herdr.input_pane(&state.pane, terminal).await? else {
                return Ok(None);
            };
            let mut offset = Herdr::scroll_offset(&info)?;
            if let Some(target) = target.filter(|target| *target != offset) {
                offset = herdr.scroll_to(&state.pane, target).await?;
                state.bottom_checked = None;
            }
            return Ok(Some(Some(offset)));
        }
        let checked = Instant::now();
        let remote = herdr.remote.is_some();
        if !remote
            || !state
                .bottom_checked
                .is_some_and(|since| checked.duration_since(since) < SCROLL_TTL)
        {
            state.bottom_checked = None;
            if !herdr.prepare_input(&state.pane, terminal).await? {
                return Ok(None);
            }
            if remote {
                state.bottom_checked = Some(checked);
            }
        }
        match self {
            Self::Text(text, paste) => herdr.text(&state.pane, text, *paste).await?,
            Self::Keys(keys) => herdr.keys(&state.pane, keys).await?,
            Self::ScrollPosition { .. } | Self::PiReply => unreachable!(),
        }
        Ok(Some(None))
    }
}

#[derive(Debug)]
pub struct PaneNotFound;

impl std::fmt::Display for PaneNotFound {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("attached terminal's pane no longer exists")
    }
}

impl std::error::Error for PaneNotFound {}

const PASTE_BEGIN: &str = "\x1b[200~";
const PASTE_END: &str = "\x1b[201~";

fn paste_body(raw: &str) -> Result<Option<String>> {
    let Some(body) = raw.strip_prefix(PASTE_BEGIN) else {
        return Ok(None);
    };
    let body = body
        .strip_suffix(PASTE_END)
        .context("incomplete bracketed paste")?;
    let filtered: String = body
        .chars()
        .filter(|c| !c.is_control() || matches!(c, '\n' | '\r' | '\t'))
        .collect();
    ensure!(filtered.len() <= 32 * 1024, "paste exceeds 32 KiB");
    Ok(Some(filtered))
}

fn plain_page_event(csi: &str) -> bool {
    // Plain PgUp/PgDn may scroll herdr's viewport instead of writing pane bytes.
    // Attach also consumes an unmodified Kitty release for these two keys.
    let Some((_, params)) = csi.split_at_checked(1) else {
        return false;
    };
    matches!(csi.as_bytes()[0], b'5' | b'6')
        && matches!(params, "~" | ";1~" | ";1:1~" | ";1:2~" | ";1:3~")
}

fn attach_input(raw: &str) -> bool {
    raw.split("\x1b[").skip(1).any(|tail| {
        // Leave mouse reports to attach: it converts their coordinates/encoding,
        // and may turn the wheel into host scrollback or application arrows.
        if tail.starts_with('M') && tail.len() >= 4 {
            return true; // X10
        }
        let Some(end) = tail.bytes().position(|b| (0x40..=0x7e).contains(&b)) else {
            return false;
        };
        let csi = &tail[..=end];
        matches!(csi, "I" | "O")
            || (csi.starts_with('<') && csi.ends_with(['M', 'm']))
            || plain_page_event(csi)
    })
}

// Decode the subset of Kitty CSI-u and xterm modifyOtherKeys that herdr
// recognizes as Ctrl+B. The upper two Kitty modifier bits are lock state.
fn prefix_press(csi: &str) -> Option<bool> {
    let (key, modifiers, press) = if let Some(body) = csi.strip_suffix('u') {
        let mut fields = body.split(';');
        let mut key = fields.next()?.split(':');
        let code = key.next()?.parse::<u32>().ok().and_then(char::from_u32)?;
        let shifted = key
            .next()
            .and_then(|s| s.parse::<u32>().ok())
            .and_then(char::from_u32);
        if shifted.is_some_and(|shifted| shifted != code) {
            return None;
        }
        let base = key.next().and_then(|s| s.parse::<u32>().ok());
        let modifier = fields.next()?;
        let (modifiers, kind) = modifier.split_once(':').unwrap_or((modifier, "1"));
        let text = fields.next();
        if fields.next().is_some()
            || text.is_some_and(|text| {
                !text.split(':').all(|s| {
                    s.parse()
                        .ok()
                        .and_then(char::from_u32)
                        .is_some_and(|c| !c.is_control())
                })
            })
        {
            return None;
        }
        let press = match kind {
            "1" => true,
            "2" | "3" => false,
            _ => return None,
        };
        // herdr maps Ctrl on non-Latin layouts to the declared physical key
        // when no shifted alternate or associated text changes the meaning.
        let code = if text.is_none() && base == Some(u32::from('b')) && non_latin_layout(code) {
            'b'
        } else {
            code
        };
        (u32::from(code), modifiers, press)
    } else {
        let (modifiers, key) = csi
            .strip_prefix("27;")?
            .strip_suffix('~')?
            .split_once(';')?;
        (key.parse().ok()?, modifiers, true)
    };
    (key == u32::from('b') && modifiers.parse::<u8>().ok()?.checked_sub(1)? & 0x3f == 4)
        .then_some(press)
}

fn non_latin_layout(ch: char) -> bool {
    // Match herdr's script ranges for physical-key Ctrl mapping.
    matches!(u32::from(ch),
        0x0370..=0x03ff | 0x0400..=0x052f | 0x0530..=0x058f | 0x0590..=0x05ff
        | 0x0600..=0x06ff | 0x0700..=0x07ff | 0x08a0..=0x08ff | 0x0900..=0x0dff
        | 0x0e00..=0x0eff | 0x0f00..=0x0fff | 0x1000..=0x10ff | 0x1100..=0x11ff
        | 0x1200..=0x18ff | 0x1c80..=0x1c8f | 0x1c90..=0x1cbf | 0x1f00..=0x1fff
        | 0x2de0..=0x2dff | 0x3040..=0x30ff | 0x3100..=0x318f | 0x3400..=0x4dbf
        | 0x4e00..=0x9fff | 0xa640..=0xa69f | 0xab70..=0xabbf | 0xac00..=0xd7af)
}

// Direct clients can batch events. Track their order just as the attach CLI
// reads them; a pending prefix belongs to the next raw event, not a socket RPC.
fn attach_prefix(mut raw: &str, mut pending: bool) -> Option<bool> {
    let mut route = pending;
    while let Some(ch) = raw.chars().next() {
        raw = &raw[ch.len_utf8()..];
        let press = match ch {
            '\x02' => Some(true),
            '\x1b' => {
                if let Some(csi) = raw.strip_prefix('[') {
                    let len = csi
                        .bytes()
                        .take_while(|b| (0x20..=0x3f).contains(b))
                        .count();
                    if let Some(final_byte) = csi
                        .as_bytes()
                        .get(len)
                        .filter(|b| (0x40..=0x7e).contains(*b))
                    {
                        let (event, rest) = csi.split_at(len + 1);
                        raw = rest;
                        if *final_byte == b'M' && len == 0 {
                            // X10 has three bytes after the CSI final.
                            for _ in 0..3 {
                                if let Some(ch) = raw.chars().next() {
                                    raw = &raw[ch.len_utf8()..];
                                }
                            }
                        }
                        prefix_press(event)
                    } else {
                        None
                    }
                } else if let Some(tail) = raw
                    .strip_prefix(']')
                    .or_else(|| raw.strip_prefix(['P', '_', '^']))
                {
                    // Do not interpret escape bytes inside terminal reply payloads.
                    let terminator = [
                        tail.find('\x07').map(|i| i + 1),
                        tail.find("\x1b\\").map(|i| i + 2),
                    ];
                    raw = terminator
                        .into_iter()
                        .flatten()
                        .min()
                        .map_or("", |i| &tail[i..]);
                    None
                } else {
                    // ESC + Ctrl+B is Alt+Ctrl+B, not attach's prefix.
                    if let Some(tail) = raw.strip_prefix('\x02') {
                        raw = tail;
                    }
                    None
                }
            }
            _ => None,
        };
        if let Some(press) = press {
            route = true;
            pending ^= press;
        } else {
            pending = false;
        }
    }
    route.then_some(pending)
}

pub struct Subscription {
    session: Arc<Session>,
    id: u64,
    end: watch::Receiver<Option<End>>,
    pub replay: Chunk,
    pub writer_on_join: bool,
    pub updates: watch::Receiver<u64>,
}

impl Subscription {
    pub fn detach(&self) {
        let mut out = self.session.out.lock().unwrap();
        out.detach(self.id);
        out.trim();
        self.session.changed();
    }

    pub fn ready(&self) -> bool {
        self.session.out.lock().unwrap().ready_for(self.id) && self.session.remote_error().is_none()
    }

    pub fn focus_viewed_tab(
        &self,
        watch_promotion: bool,
        authorized: impl Fn() -> bool + Send + Sync + 'static,
    ) -> impl Future<Output = ()> + Send + 'static {
        let session = self.session.clone();
        let id = self.id;
        let mut updates = self.updates.clone();
        let mut end = self.end.clone();
        async move {
            let role = || {
                let out = session.out.lock().unwrap();
                (out.ready
                    && !out.pane_missing
                    && !out.detached
                    && out.exit.is_none()
                    && out.clients.contains_key(&id)
                    && session.remote_error().is_none())
                .then_some(out.writer == Some(id))
            };
            let view = async {
                let mut focus_initial_view = true;
                loop {
                    if let Some(writer) = role().filter(|writer| focus_initial_view || *writer) {
                        // Wait for a real attach frame. A viewer who gains input
                        // gets a second focus attempt.
                        let result = session
                            .herdr
                            .focus_viewed_tab(&session.terminal, || {
                                authorized() && role().is_some()
                            })
                            .await;
                        if let Err(err) = result {
                            eprintln!("Could not focus the viewed herdr tab: {err}");
                        }
                        if writer || !watch_promotion {
                            return;
                        }
                        focus_initial_view = false;
                    } else if updates.changed().await.is_err() {
                        return;
                    }
                }
            };
            tokio::select! {
                biased;
                _ = end.wait_for(Option::is_some) => {},
                _ = session.remote_closed() => {},
                _ = view => {},
            }
        }
    }

    /// Records which authenticated client owns this attach.
    pub fn bind_principal(&self, access: &Access) {
        let mut out = self.session.out.lock().unwrap();
        if let Some(client) = out.clients.get_mut(&self.id) {
            client.principal = Some(access.clone());
        }
    }

    pub fn image_token(&self, access: &Access) -> Option<String> {
        if self.session.remote_error().is_some() {
            return None;
        }
        let mut out = self.session.out.lock().unwrap();
        if !out.ready_for(self.id) {
            return None;
        }
        let client = out.clients.get_mut(&self.id)?;
        let (token, _) = client
            .image_token
            .get_or_insert_with(|| (image::random_hex::<16>(), access.clone()));
        Some(token.clone())
    }

    pub fn stopped(&self) -> Option<End> {
        self.session
            .remote_error()
            .map(End::Machine)
            .or_else(|| self.end.borrow().clone())
    }

    pub fn resize(&self, cols: u16, rows: u16) {
        let out = self.session.out.lock().unwrap();
        if out.writer == Some(self.id)
            && out.ready
            && !out.pane_missing
            && !out.detached
            && out.exit.is_none()
            && self.session.remote_error().is_none()
        {
            self.session.resize(cols, rows);
        }
    }

    pub fn next(&self) -> Result<Option<Chunk>, End> {
        if let Some(reason) = self.stopped() {
            return Err(reason);
        }
        let mut out = self.session.out.lock().unwrap();
        if out.pane_missing {
            return Err(End::PaneNotFound);
        }
        let head = out.end_offset;
        let tail = head - out.tail.len() as u64;
        let Some(client) = out.clients.get_mut(&self.id) else {
            return Err(self.end.borrow().clone().unwrap_or(End::Normal));
        };
        if let Some(count) = (head - client.sent)
            .checked_sub(1)
            .map(|count| (count + 1).min(CHUNK as u64))
        {
            let start = (client.sent - tail) as usize;
            client.sent += count;
            let offset = client.sent - client.base;
            let bytes = out
                .tail
                .range(start..start + count as usize)
                .copied()
                .collect();
            out.trim();
            return Ok(Some(Chunk { offset, bytes }));
        }
        match &out.exit {
            Some(reason) => Err(reason.clone()),
            None => Ok(None),
        }
    }

    pub fn ack(&self, offset: u64) -> bool {
        let ok = self
            .session
            .out
            .lock()
            .unwrap()
            .ack(self.id, offset, Instant::now());
        self.session.changed();
        ok
    }

    async fn pane_input(
        &self,
        state: &mut InputState,
        input: PaneInput<'_>,
    ) -> Result<Option<u64>> {
        let Session {
            herdr, terminal, ..
        } = &*self.session;
        match input.submit(herdr, state, terminal).await {
            Ok(Some(offset)) => return Ok(offset),
            Ok(None) => {} // The old ID now refers to a different terminal.
            Err(error) if pane_not_found(&error) => {}
            Err(error) => return Err(error),
        }
        // An explicit rejection means this input did not enter the herdr queue.
        // Never retry timeouts, disconnections, or other ambiguous failures.
        if let Some(pane) = herdr.pane_for_terminal(terminal).await? {
            state.pane = pane.pane_id;
            state.bottom_checked = None;
            match input.submit(herdr, state, terminal).await {
                Ok(Some(offset)) => return Ok(offset),
                Ok(None) => {}
                Err(error) if pane_not_found(&error) => {}
                Err(error) => return Err(error),
            }
        }
        self.session.out.lock().unwrap().pane_missing = true;
        self.session.changed();
        Err(PaneNotFound.into())
    }

    pub async fn input(
        &self,
        input: Input,
        admit: impl FnOnce() -> Result<()>,
    ) -> Result<Option<u64>> {
        let mut state = self.session.serial_input.lock().await;
        if !self.ready() {
            bail!("not the ready input owner");
        }
        match &input {
            Input::Raw(raw) if raw.is_empty() => return Ok(None),
            Input::Raw(raw) => {
                paste_body(raw)?;
            }
            _ => {}
        }
        admit()?;
        if state.last_writer != Some(self.id) {
            state.last_writer = Some(self.id);
            state.bottom_checked = None;
        }
        let (pty, cols, rows) = {
            let pty = self.session.pty.lock().unwrap();
            (pty.pty.clone(), pty.cols, pty.rows)
        };
        let send = timeout(Duration::from_secs(3), async {
            match input {
                Input::Raw(raw) => {
                    if let Some(body) = paste_body(&raw)? {
                        if state.prefix {
                            // Keep the complete paste with the raw CLI prefix.
                            state.bottom_checked = None;
                            pty.write(format!("{PASTE_BEGIN}{body}{PASTE_END}").as_bytes())
                                .await?;
                            state.prefix = false;
                            Ok(None)
                        } else {
                            self.pane_input(&mut state, PaneInput::Text(&body, true))
                                .await
                        }
                    } else if let Some(pending) = attach_prefix(&raw, state.prefix) {
                        state.bottom_checked = None;
                        pty.write(raw.as_bytes()).await?;
                        state.prefix = pending;
                        Ok(None)
                    } else if attach_input(&raw) {
                        state.bottom_checked = None;
                        pty.write(raw.as_bytes()).await?;
                        Ok(None)
                    } else {
                        self.pane_input(&mut state, PaneInput::Text(&raw, false))
                            .await
                    }
                }
                Input::Keys(keys) => self.pane_input(&mut state, PaneInput::Keys(&keys)).await,
                Input::Scroll(Scroll::Wheel {
                    steps,
                    column,
                    row,
                    modifiers,
                }) => {
                    state.bottom_checked = None;
                    // The outer terminal's DEC mouse modes do not tell us the pane app's modes.
                    // Herdr attach routes each wheel report to scrollback, app mouse or app arrows.
                    let button = (if steps > 0 { 64 } else { 65 }) | modifiers;
                    let column = column.min(cols.saturating_sub(1)) + 1;
                    let row = row.min(rows.saturating_sub(1)) + 1;
                    let report = format!("\x1b[<{button};{column};{row}M");
                    pty.write(report.repeat(usize::from(steps.unsigned_abs())).as_bytes())
                        .await?;
                    state.prefix = false;
                    Ok(None)
                }
                Input::Scroll(Scroll::PiReply) => {
                    self.pane_input(&mut state, PaneInput::PiReply).await
                }
                Input::Scroll(scroll) => {
                    self.pane_input(
                        &mut state,
                        PaneInput::ScrollPosition {
                            target: match scroll {
                                Scroll::Bottom => Some(0),
                                Scroll::To { offset_from_bottom } => Some(offset_from_bottom),
                                _ => None,
                            },
                        },
                    )
                    .await
                }
            }
        });
        let result = tokio::select! {
            biased;
            error = self.session.remote_closed() => Err(error.into()),
            reply = send => reply.unwrap_or_else(|_| Err(io::Error::new(io::ErrorKind::TimedOut, "terminal input timed out").into())),
        };
        if result.is_err() {
            state.bottom_checked = None;
        }
        result
    }
}

impl Drop for Subscription {
    fn drop(&mut self) {
        let mut out = self.session.out.lock().unwrap();
        out.remove(self.id, End::Normal, Instant::now());
        out.trim();
        self.session.changed();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_startup_probe_replies_once_and_keeps_other_output() {
        fn check(input: &[u8], expected: &[u8], expected_replies: usize) {
            for split in 0..=input.len() {
                let mut probe = LocalStartupProbe::default();
                let mut output = Vec::new();
                let mut replies = 0;
                for chunk in [&input[..split], &input[split..]] {
                    if let Some((filtered, reply)) = probe.filter(chunk, true) {
                        output.extend(filtered);
                        replies += usize::from(reply);
                    } else {
                        output.extend(chunk);
                    }
                }
                output.extend(probe.suffix);
                assert_eq!(output, expected, "split {split}");
                assert_eq!(replies, expected_replies, "split {split}");
            }
        }
        let prefix: &[u8] = b"\x1b[?2031l";
        let near_match: &[u8] = b"\x1b[?1016$p\x1b[0c";
        let content: &[u8] = b"ready\x1b[?";
        for marker in HOST_PROBES {
            check(
                &[prefix, marker, FRAME, content, marker].concat(),
                &[prefix, FRAME, content, marker].concat(),
                1,
            );
            let after_frame = &[prefix, FRAME, marker].concat();
            check(after_frame, after_frame, 0);
            for split in 0..marker.len() {
                let mut probe = LocalStartupProbe::default();
                assert_eq!(probe.filter(&marker[..split], true), Some((vec![], false)));
                assert_eq!(
                    probe.filter(&marker[split..], false),
                    Some((marker.to_vec(), false))
                );
                assert_eq!(probe.filter(marker, true), None);
            }
        }
        let no_probe = &[near_match, prefix, content].concat();
        check(no_probe, no_probe, 0);
    }

    #[tokio::test]
    async fn startup_probe_uses_local_pty_only_and_preserves_output_at_exit() {
        use std::os::unix::fs::PermissionsExt;

        async fn run(script: &str, past_deadline: bool, remote: bool) -> (End, Vec<u8>) {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("herdr-test");
            std::fs::write(&path, script).unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
            let (remote, _retire) = if remote {
                let (remote, retire) = crate::machines::Remote::test_attach(path.clone().into());
                (Some(remote), Some(retire))
            } else {
                (None, None)
            };
            let herdr = Herdr {
                binary: path.into_os_string(),
                socket: dir.path().join("herdr.sock"),
                label: "Test".into(),
                remote,
                tab_focus: Default::default(),
            };
            let cmd = attach_command(&herdr, "term_abc", false).unwrap();
            let spawned = Instant::now()
                - if past_deadline {
                    HOST_PROBE_WINDOW
                } else {
                    Duration::ZERO
                };
            let (pty, child) = Pty::spawn(cmd, 80, 24).unwrap();
            let pty = Arc::new(pty);
            let (signal, _) = watch::channel(0);
            let session = Session {
                pty: Mutex::new(TerminalPty {
                    pty: pty.clone(),
                    cols: 80,
                    rows: 24,
                }),
                terminal: "term_abc".into(),
                herdr,
                out: Mutex::new(Output::new()),
                signal,
                serial_input: AsyncMutex::new(InputState {
                    pane: "pane_test".into(),
                    last_writer: None,
                    bottom_checked: None,
                    prefix: false,
                }),
            };
            let (_stop, mut stop) = watch::channel(false);
            let result = timeout(
                Duration::from_secs(2),
                session.run_attempt(&pty, child, spawned, &mut stop),
            )
            .await
            .unwrap();
            let bytes = session.out.into_inner().unwrap().tail.into();
            (result, bytes)
        }

        let script = r#"#!/bin/sh
set -eu
stty raw -echo min 0 time 3
printf '\033[?1016$p\033[?u\033[c'
reply=$(dd bs=1 count=7 2>/dev/null)
printf '\033[?2026h[%s]' "$reply"
"#;
        let echoed = [FRAME, b"[", HOST_PROBE_REPLY, b"]"].concat();
        assert_eq!(
            run(script, false, false).await,
            (End::Exited(Some(0)), echoed)
        );
        let unanswered = [HOST_PROBES[1], FRAME, b"[]"].concat();
        assert_eq!(
            run(script, true, false).await,
            (End::Exited(Some(0)), unanswered)
        );
        // The same shell emulates the SSH attach process. Its startup query is not
        // answered and, like the rest of the pre-frame banner, is not published.
        assert_eq!(
            run(script, false, true).await,
            (End::Exited(Some(0)), [FRAME, b"[]"].concat())
        );
        let partial = r#"#!/bin/sh
set -eu
stty raw -echo
printf 'truncated\033[?1016$p\033[?u\033['
"#;
        assert_eq!(
            run(partial, false, false).await,
            (End::Error, b"truncated\x1b[?1016$p\x1b[?u\x1b[".to_vec())
        );
    }

    #[test]
    fn only_attach_semantics_keep_the_pty_input_path() {
        for input in [
            "\x1b[5~",
            "\x1b[6;1:2~",
            "\x1b[5;1:3~",
            "\x1b[<64;3;2M",
            "\x1b[M`#!",
            "\x1b[I",
            "\x1b[O",
        ] {
            assert!(attach_input(input), "{input:?}");
        }
        for input in [
            "\x1b[6;2~",
            "\x1b[5;3~",
            "\x1b[1;5H",
            "\x1bOF",
            "\x1b[13;2u",
            "한글🙂\x03",
        ] {
            assert!(!attach_input(input), "{input:?}");
        }
    }

    #[test]
    fn ctrl_b_prefix_tracks_parsed_press_repeat_and_release() {
        for press in [
            "\x02",
            "\x1b[98;5u",
            "\x1b[98;69u",
            "\x1b[98::98;133:1u",
            "\x1b[1080::98;197:1u",
            "\x1b[27;69;98~",
        ] {
            assert_eq!(attach_prefix(press, false), Some(true), "{press:?}");
            assert_eq!(attach_prefix(press, true), Some(false), "{press:?}");
        }
        for event in ["\x1b[98;69:2u", "\x1b[98;133:3u"] {
            assert_eq!(attach_prefix(event, true), Some(true));
            assert_eq!(attach_prefix(event, false), Some(false));
        }
        for non_prefix in [
            "q",
            "\x1b\x02",
            "\x1b[98;71u",
            "\x1b[98:66;69u",
            "\x1b[98;69:4u",
            "\x1b[1080::98;69;1040u",
            "\x1b]10;\x1b[98;69u\x07",
        ] {
            assert_eq!(
                attach_prefix(non_prefix, true),
                Some(false),
                "{non_prefix:?}"
            );
            assert_eq!(attach_prefix(non_prefix, false), None, "{non_prefix:?}");
        }
        assert_eq!(attach_prefix("\x02\x02", false), Some(false));
        assert_eq!(
            attach_prefix("한\x1b[98;69u\x1b[98;69:3u", false),
            Some(true)
        );
        assert_eq!(attach_prefix("\x1b[98;69u한", false), Some(false));
    }

    #[test]
    fn paste_removes_wrappers_and_disallows_control_characters() {
        let raw = format!("{PASTE_BEGIN}한\x1b[201~\x03글\r\n\t🙂{PASTE_END}");
        assert_eq!(
            paste_body(&raw).unwrap().as_deref(),
            Some("한[201~글\r\n\t🙂")
        );
        assert!(paste_body(PASTE_BEGIN).is_err());
        assert!(paste_body(&format!("{PASTE_BEGIN}{}{PASTE_END}", "🙂".repeat(8193))).is_err());
        assert_eq!(paste_body("\x03").unwrap(), None);
    }

    #[test]
    fn credit_pause_resume_and_replay() {
        let now = Instant::now();
        let mut out = Output::new();
        let (first, _, _) = out.join(AttachMode::Normal);
        for i in 0..HIGH / CHUNK {
            assert_eq!(out.budget(now), CHUNK);
            out.publish(&vec![i as u8; CHUNK], now);
        }
        assert_eq!(out.budget(now), 0);
        assert!(!out.ack(first, HIGH as u64, now)); // never sent
        out.clients.get_mut(&first).unwrap().sent = HIGH as u64;
        let (second, _, replay) = out.join(AttachMode::Normal);
        assert_eq!(out.writer, Some(first));
        assert_eq!(replay.bytes.len(), REPLAY);
        assert_eq!(replay.bytes[0], ((HIGH - REPLAY) / CHUNK) as u8);
        assert!(out.ack(second, REPLAY as u64, now));
        assert!(out.ack(first, (HIGH - LOW - 1) as u64, now));
        assert_eq!(out.budget(now), 0);
        assert!(out.ack(first, (HIGH - LOW) as u64, now));
        assert_eq!(out.budget(now), CHUNK);
    }

    #[test]
    fn replay_preserves_utf8_edges_and_defers_incomplete_tail() {
        let now = Instant::now();
        let mut out = Output::new();
        let mut data = "🙂".as_bytes().to_vec();
        data.resize(REPLAY, b'a');
        data.extend_from_slice(&"한".as_bytes()[..2]);
        out.publish(&data, now);
        let (id, _, replay) = out.join(AttachMode::Normal);
        assert_eq!(replay.bytes, vec![b'a'; REPLAY - 4]);
        assert_eq!(replay.offset, (REPLAY - 4) as u64);
        assert_eq!(out.clients[&id].base, 4);
        assert_eq!(out.clients[&id].sent, REPLAY as u64);
        assert!(!out.ack(id, replay.offset + 1, now));
        assert!(out.ack(id, replay.offset, now));
        out.publish(&"한".as_bytes()[2..], now);
        let (_, _, next_replay) = out.join(AttachMode::Normal);
        assert!(std::str::from_utf8(&next_replay.bytes)
            .unwrap()
            .ends_with('한'));
    }

    #[test]
    fn advancing_acks_do_not_extend_ten_second_pause() {
        let mut out = Output::new();
        let (slow, slow_end, _) = out.join(AttachMode::Normal);
        let (fast, fast_end, _) = out.join(AttachMode::Normal);
        let now = Instant::now();
        out.publish(&vec![0; HIGH], now);
        for client in out.clients.values_mut() {
            client.sent = HIGH as u64;
        }
        assert!(out.ack(fast, HIGH as u64, now));
        assert_eq!(out.budget(now), 0);
        for seconds in 1..10 {
            let t = now + Duration::from_secs(seconds);
            assert!(out.ack(slow, seconds, t));
            assert_eq!(out.budget(t), 0);
        }
        assert_eq!(out.budget(now + PAUSE_MAX - Duration::from_millis(1)), 0);
        assert_eq!(out.budget(now + PAUSE_MAX), CHUNK);
        assert_eq!(*slow_end.borrow(), Some(End::Flow));
        assert_eq!(*fast_end.borrow(), None);
        assert_eq!(out.writer, Some(fast));
    }

    #[test]
    fn route_observer_never_writes_even_after_writer_detaches() {
        let mut out = Output::new();
        let (observer, _, _) = out.join(AttachMode::Observe);
        assert_eq!(out.writer, None);
        let (writer, _, _) = out.join(AttachMode::Normal);
        let (next, _, _) = out.join(AttachMode::Normal);
        out.detach(writer);
        assert_eq!(out.writer, Some(next));
        out.detach(next);
        assert_eq!(out.writer, None);
        assert!(out.clients.contains_key(&observer));
        let (explicit, _, _) = out.join(AttachMode::TakeOver);
        assert_eq!(out.writer, Some(explicit));
    }

    #[test]
    fn only_the_last_subscriber_detaches_the_session() {
        let mut out = Output::new();
        let (writer, writer_end, _) = out.join(AttachMode::Normal);
        let (replacement, _, _) = out.join(AttachMode::TakeOver);
        assert_eq!(*writer_end.borrow(), Some(End::Takeover));
        assert!(!out.detached);
        let (observer, _, _) = out.join(AttachMode::Normal);
        out.detach(writer);
        out.detach(replacement);
        assert!(!out.detached);
        assert_eq!(out.writer, Some(observer));
        out.detach(observer);
        assert!(out.detached);
    }

    #[test]
    fn unexpected_drop_and_flow_preserve_attach_until_the_idle_deadline() {
        let mut out = Output::new();
        let (writer, _, _) = out.join(AttachMode::Normal);
        let now = Instant::now();
        out.remove(writer, End::Normal, now);
        assert!(!out.detach_expired(now + IDLE - Duration::from_millis(1)));
        let (_, end, _) = out.join(AttachMode::Normal);
        assert!(!out.detach_expired(now + IDLE));
        out.publish(&vec![0; HIGH], now);
        let stalled = now + STALL;
        out.budget(stalled);
        assert_eq!(*end.borrow(), Some(End::Flow));
        assert!(!out.detach_expired(stalled + IDLE - Duration::from_millis(1)));
        assert!(out.detach_expired(stalled + IDLE));
    }

    #[test]
    fn stall_and_takeover_remove_only_the_affected_client() {
        let now = Instant::now();
        let mut out = Output::new();
        let (first, first_end, _) = out.join(AttachMode::Normal);
        let (second, second_end, _) = out.join(AttachMode::Normal);
        out.publish(&vec![0; HIGH], now);
        out.clients.get_mut(&second).unwrap().sent = HIGH as u64;
        out.ack(second, HIGH as u64, now);
        assert_eq!(out.budget(now + STALL - Duration::from_millis(1)), 0);
        assert_eq!(out.budget(now + STALL), CHUNK);
        assert_eq!(*first_end.borrow(), Some(End::Flow));
        assert_eq!(out.writer, Some(second));
        let (third, _, _) = out.join(AttachMode::TakeOver);
        assert_eq!(out.writer, Some(third));
        assert_eq!(*second_end.borrow(), Some(End::Takeover));
        assert!(!out.clients.contains_key(&first));
    }

    #[tokio::test]
    async fn local_probe_reply_wakes_herdr_with_bounded_read_only_requests() {
        use std::os::unix::fs::PermissionsExt;
        use tokio::{io::AsyncBufReadExt, net::UnixListener};

        // Returns the API methods requested while an attach whose fake client
        // answers the probe and then prints its first frame after `frame_delay`.
        async fn run(
            frame_delay: &str,
            remote: bool,
            past_deadline: bool,
            reply_to_requests: bool,
        ) -> Vec<String> {
            let script = format!(
                "#!/bin/sh\nset -eu\nstty raw -echo min 0 time 3\n\
                 printf '\\033[?1016$p\\033[?u\\033[c'\n\
                 dd bs=1 count=7 >/dev/null 2>&1\n\
                 sleep {frame_delay}\nprintf '\\033[?2026h'\n"
            );
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("herdr-test");
            std::fs::write(&path, script).unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
            let (remote, _retire) = if remote {
                let (remote, retire) = crate::machines::Remote::test_attach(path.clone().into());
                (Some(remote), Some(retire))
            } else {
                (None, None)
            };
            let socket = dir.path().join("herdr.sock");
            let listener = UnixListener::bind(&socket).unwrap();
            let methods = Arc::new(Mutex::new(Vec::new()));
            let seen = methods.clone();
            let server = tokio::spawn(async move {
                loop {
                    let (stream, _) = listener.accept().await.unwrap();
                    let seen = seen.clone();
                    tokio::spawn(async move {
                        let mut stream = tokio::io::BufReader::new(stream);
                        let mut line = String::new();
                        if stream.read_line(&mut line).await.unwrap_or(0) == 0 {
                            return;
                        }
                        let request: serde_json::Value = serde_json::from_str(&line).unwrap();
                        seen.lock()
                            .unwrap()
                            .push(request["method"].as_str().unwrap().into());
                        if reply_to_requests {
                            use tokio::io::AsyncWriteExt;
                            let _ = stream
                                .get_mut()
                                .write_all(b"{\"id\":\"beardr\",\"result\":{}}\n")
                                .await;
                        }
                    });
                }
            });
            let herdr = Herdr {
                binary: path.into_os_string(),
                socket,
                label: "Test".into(),
                remote,
                tab_focus: Default::default(),
            };
            let cmd = attach_command(&herdr, "term_abc", false).unwrap();
            let spawned = Instant::now()
                - if past_deadline {
                    HOST_PROBE_WINDOW
                } else {
                    Duration::ZERO
                };
            let (pty, child) = Pty::spawn(cmd, 80, 24).unwrap();
            let pty = Arc::new(pty);
            let (signal, _) = watch::channel(0);
            let session = Session {
                pty: Mutex::new(TerminalPty {
                    pty: pty.clone(),
                    cols: 80,
                    rows: 24,
                }),
                terminal: "term_abc".into(),
                herdr,
                out: Mutex::new(Output::new()),
                signal,
                serial_input: AsyncMutex::new(InputState {
                    pane: "pane_test".into(),
                    last_writer: None,
                    bottom_checked: None,
                    prefix: false,
                }),
            };
            let (_stop, mut stop) = watch::channel(false);
            timeout(
                Duration::from_secs(3),
                session.run_attempt(&pty, child, spawned, &mut stop),
            )
            .await
            .unwrap();
            sleep(Duration::from_millis(100)).await;
            server.abort();
            let methods = methods.lock().unwrap().clone();
            methods
        }

        // The fake client answers the probe at once and prints its frame 10 ms later:
        // a prompt first frame needs one request at most, and only read-only ones.
        let quick = run("0.01", false, false, true).await;
        assert!(
            !quick.is_empty() && quick.len() <= WAKE_ATTEMPTS as usize,
            "{quick:?}"
        );
        assert!(
            quick.iter().all(|method| method == WAKE_METHOD),
            "{quick:?}"
        );
        // A slow first frame gets the spaced follow-ups, never more than the bound,
        // even when herdr never answers any of them.
        let slow = run("0.3", false, false, false).await;
        assert_eq!(slow.len(), WAKE_ATTEMPTS as usize, "{slow:?}");
        assert!(slow.iter().all(|method| method == WAKE_METHOD), "{slow:?}");
        // A probe past its window is not answered, so nothing is woken; SSH never is.
        assert!(run("0.3", false, true, true).await.is_empty());
        assert!(run("0.3", true, false, true).await.is_empty());
    }
}
