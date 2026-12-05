use std::{
    collections::{HashMap, VecDeque},
    io,
    sync::{Arc, Mutex},
    time::Duration,
};

use anyhow::{bail, ensure, Context, Result};
use tokio::{
    io::AsyncReadExt,
    process::Child,
    sync::{watch, Mutex as AsyncMutex},
    time::{timeout, Instant},
};

use crate::{host::Herdr, pty::Pty};

const HIGH: usize = 256 * 1024;
const LOW: usize = 64 * 1024;
const REPLAY: usize = 128 * 1024;
const CHUNK: usize = 8 * 1024;
const PAUSE_MAX: Duration = Duration::from_secs(10);
const STALL: Duration = Duration::from_secs(2);
const IDLE: Duration = Duration::from_secs(30);
const READY_MAX: Duration = Duration::from_secs(6);

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum End {
    Normal,
    Takeover,
    Flow,
    Exited(Option<i32>),
    Busy,
    Error,
}

pub struct Chunk {
    pub offset: u64,
    pub bytes: Vec<u8>,
}

struct Client {
    base: u64,
    ack: u64,
    sent: u64,
    last_progress: Instant,
    blocking_since: Option<Instant>,
    end: watch::Sender<Option<End>>,
}

struct Output {
    tail: VecDeque<u8>,
    end_offset: u64,
    clients: std::collections::BTreeMap<u64, Client>,
    next_id: u64,
    writer: Option<u64>,
    ready: bool,
    paused: bool,
    last_empty: Instant,
    exit: Option<End>,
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
            last_empty: Instant::now(),
            exit: None,
            startup_suffix: Vec::new(),
        }
    }

    fn remove(&mut self, id: u64, reason: End) {
        if let Some(client) = self.clients.remove(&id) {
            client.end.send_replace(Some(reason));
        }
        if self.writer == Some(id) {
            self.writer = self.clients.keys().next().copied();
        }
        if self.clients.is_empty() {
            self.last_empty = Instant::now();
        }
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

    fn join(&mut self, takeover: bool) -> (u64, watch::Receiver<Option<End>>, Chunk) {
        if takeover {
            if let Some(writer) = self.writer {
                self.remove(writer, End::Takeover);
            }
        }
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
                base,
                ack: base,
                sent: start + to as u64,
                last_progress: Instant::now(),
                blocking_since: None,
                end,
            },
        );
        if self.writer.is_none() || takeover {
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
            const FRAME: &[u8] = b"\x1b[?2026h";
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
                self.remove(id, End::Flow);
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

pub struct Session {
    pty: Pty,
    pane: String,
    herdr: Herdr,
    out: Mutex<Output>,
    signal: watch::Sender<u64>,
    // Also tracks the attach CLI's raw Ctrl+B prefix between browser frames.
    serial_input: AsyncMutex<bool>,
}

impl Session {
    fn changed(&self) {
        self.signal
            .send_modify(|generation| *generation = generation.wrapping_add(1));
    }

    async fn run(self: Arc<Self>, mut child: Child, stop: watch::Receiver<bool>) {
        let mut stop = stop;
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
        let forced = loop {
            if *stop.borrow() {
                break Some(End::Normal);
            }
            let (budget, idle, ready) = {
                let mut out = self.out.lock().unwrap();
                let now = Instant::now();
                let count = out.clients.len();
                let budget = out.budget(now);
                let idle = out.clients.is_empty() && now.duration_since(out.last_empty) >= IDLE;
                if count != out.clients.len() {
                    self.changed();
                }
                (budget, idle, out.ready)
            };
            if idle {
                break Some(End::Normal);
            }
            if !ready && started.elapsed() >= READY_MAX {
                break Some(End::Error);
            }
            tokio::select! {
                _ = stop.changed() => {},
                _ = tick.tick() => {},
                _ = changed.changed() => {},
                result = self.pty.read(&mut bytes[..budget]), if budget > 0 => match result {
                    Ok(0) => break None,
                    Ok(count) => {
                        self.out.lock().unwrap().publish(&bytes[..count], Instant::now());
                        self.changed();
                    },
                    Err(_) => break Some(End::Error),
                },
            }
        };
        if forced.is_some() {
            let _ = child.start_kill();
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
        let mut out = self.out.lock().unwrap();
        let reason = forced.unwrap_or_else(|| {
            if diagnostic.contains("terminal attach taken over") {
                End::Takeover
            } else if !out.ready && diagnostic.contains("already") && diagnostic.contains("attach")
            {
                End::Busy
            } else if !out.ready {
                End::Error
            } else {
                End::Exited(code)
            }
        });
        out.exit = Some(reason);
        self.changed();
    }
}

pub struct Terminals {
    sessions: AsyncMutex<HashMap<String, Arc<Session>>>,
    stop: watch::Receiver<bool>,
}

impl Terminals {
    pub fn new(stop: watch::Receiver<bool>) -> Self {
        Self {
            sessions: AsyncMutex::new(HashMap::new()),
            stop,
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
        herdr: &Herdr,
        terminal: &str,
        cols: u16,
        rows: u16,
        takeover: bool,
    ) -> Result<Subscription> {
        ensure!(!*self.stop.borrow(), "gateway shutting down");
        let mut sessions = self.sessions.lock().await;
        ensure!(!*self.stop.borrow(), "gateway shutting down");
        sessions.retain(|_, session| session.out.lock().unwrap().exit.is_none());
        if let Some(session) = sessions.get(terminal) {
            let session = session.clone();
            drop(sessions);
            let _ordered = session.serial_input.lock().await;
            let mut out = session.out.lock().unwrap();
            ensure!(out.exit.is_none(), "attach ended; reconnect");
            ensure!(out.clients.len() < 16, "too many viewers");
            let (id, end, replay) = out.join(takeover);
            if out.writer == Some(id) {
                let _ = session.pty.resize(cols, rows);
            }
            session.changed();
            let updates = session.signal.subscribe();
            return Ok(Subscription {
                session: session.clone(),
                id,
                end,
                replay,
                writer_on_join: out.writer == Some(id),
                updates,
            });
        }
        ensure!(sessions.len() < 32, "too many attached panes");
        let pane = herdr
            .panes()
            .await?
            .into_iter()
            .find(|pane| pane.terminal_id == terminal)
            .context("unknown terminal")?;
        ensure!(!*self.stop.borrow(), "gateway shutting down");
        let (pty, child) = Pty::spawn(herdr, terminal, cols, rows, takeover)?;
        let (signal, updates) = watch::channel(0);
        let mut out = Output::new();
        let (id, end, replay) = out.join(false);
        let session = Arc::new(Session {
            pty,
            pane: pane.pane_id,
            herdr: herdr.clone(),
            out: Mutex::new(out),
            signal,
            serial_input: AsyncMutex::new(false),
        });
        sessions.insert(terminal.into(), session.clone());
        tokio::spawn(session.clone().run(child, self.stop.clone()));
        Ok(Subscription {
            session,
            id,
            end,
            replay,
            writer_on_join: true,
            updates,
        })
    }
}

pub enum Input {
    Raw(String),
    Keys(Vec<String>),
}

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
        (csi.starts_with('<') && csi.ends_with(['M', 'm'])) || plain_page_event(csi)
    })
}

// The raw prefix is mostly relevant to direct WebSocket clients: the browser
// normally sends physical Ctrl+B as a logical key. Keep attach's next raw
// event with the prefix instead of bypassing the CLI state machine.
fn attach_prefix(raw: &str, pending: bool) -> Option<bool> {
    match raw {
        "\x1b[98;5u" | "\x1b[98;5:1u" | "\x1b[27;5;98~" => Some(!pending),
        "\x1b[98;5:2u" | "\x1b[98;5:3u" => Some(pending),
        raw if raw.contains('\x02') => {
            let state = raw
                .bytes()
                .fold(pending, |prefix, byte| byte == 0x02 && !prefix);
            Some(state)
        }
        _ if pending => Some(false),
        _ => None,
    }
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
    pub fn ready(&self) -> bool {
        let out = self.session.out.lock().unwrap();
        out.ready && out.writer == Some(self.id) && out.exit.is_none()
    }

    pub fn stopped(&self) -> Option<End> {
        self.end.borrow().clone()
    }

    pub fn resize(&self, cols: u16, rows: u16) {
        let out = self.session.out.lock().unwrap();
        if out.writer == Some(self.id) && out.ready && out.exit.is_none() {
            let _ = self.session.pty.resize(cols, rows);
        }
    }

    pub fn next(&self) -> Result<Option<Chunk>, End> {
        if let Some(reason) = self.stopped() {
            return Err(reason);
        }
        let mut out = self.session.out.lock().unwrap();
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

    pub async fn input(&self, input: Input) -> Result<()> {
        let mut prefix = self.session.serial_input.lock().await;
        if !self.ready() {
            bail!("not the ready input owner");
        }
        let Session {
            herdr, pane, pty, ..
        } = &*self.session;
        timeout(Duration::from_secs(3), async {
            match input {
                Input::Raw(raw) if raw.is_empty() => {}
                Input::Raw(raw) => {
                    if let Some(body) = paste_body(&raw)? {
                        if *prefix {
                            // Forward the complete paste after the raw CLI prefix, just as
                            // attach would do without a separate socket input path.
                            pty.write(format!("{PASTE_BEGIN}{body}{PASTE_END}").as_bytes())
                                .await?;
                            *prefix = false;
                        } else {
                            herdr.reset_scroll(pane).await?;
                            herdr.text(pane, &body, true).await?;
                        }
                    } else if let Some(pending) = attach_prefix(&raw, *prefix) {
                        pty.write(raw.as_bytes()).await?;
                        *prefix = pending;
                    } else if attach_input(&raw) {
                        pty.write(raw.as_bytes()).await?;
                    } else {
                        // Unlike attach input, pane.send_text does not return the viewport
                        // to the bottom. Do it before writing so typing remains visible.
                        herdr.reset_scroll(pane).await?;
                        herdr.text(pane, &raw, false).await?;
                    }
                }
                Input::Keys(keys) => herdr.keys(pane, keys).await?,
            }
            Ok(())
        })
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "terminal input timed out"))?
    }
}

impl Drop for Subscription {
    fn drop(&mut self) {
        let mut out = self.session.out.lock().unwrap();
        out.remove(self.id, End::Normal);
        out.trim();
        self.session.changed();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_attach_semantics_keep_the_pty_input_path() {
        for input in [
            "\x1b[5~",
            "\x1b[6;1:2~",
            "\x1b[5;1:3~",
            "\x1b[<64;3;2M",
            "\x1b[M`#!",
        ] {
            assert!(attach_input(input), "{input:?}");
        }
        for input in [
            "\x1b[6;2~",
            "\x1b[5;3~",
            "\x1b[1;5H",
            "\x1bOF",
            "\x1b[I",
            "\x1b[13;2u",
            "한글🙂\x03",
        ] {
            assert!(!attach_input(input), "{input:?}");
        }
        assert_eq!(attach_prefix("\x02", false), Some(true));
        assert_eq!(attach_prefix("\x02\x02", false), Some(false));
        assert_eq!(attach_prefix("\x1b[98;5u", false), Some(true));
        assert_eq!(attach_prefix("\x1b[98;5:3u", true), Some(true));
        assert_eq!(attach_prefix("q", true), Some(false));
        assert_eq!(attach_prefix("q", false), None);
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
        let (first, _, _) = out.join(false);
        for i in 0..HIGH / CHUNK {
            assert_eq!(out.budget(now), CHUNK);
            out.publish(&vec![i as u8; CHUNK], now);
        }
        assert_eq!(out.budget(now), 0);
        assert!(!out.ack(first, HIGH as u64, now)); // never sent
        out.clients.get_mut(&first).unwrap().sent = HIGH as u64;
        let (second, _, replay) = out.join(false);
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
        let (id, _, replay) = out.join(false);
        assert_eq!(replay.bytes, vec![b'a'; REPLAY - 4]);
        assert_eq!(replay.offset, (REPLAY - 4) as u64);
        assert_eq!(out.clients[&id].base, 4);
        assert_eq!(out.clients[&id].sent, REPLAY as u64);
        assert!(!out.ack(id, replay.offset + 1, now));
        assert!(out.ack(id, replay.offset, now));
        out.publish(&"한".as_bytes()[2..], now);
        let (_, _, next_replay) = out.join(false);
        assert!(std::str::from_utf8(&next_replay.bytes)
            .unwrap()
            .ends_with('한'));
    }

    #[test]
    fn advancing_acks_do_not_extend_ten_second_pause() {
        let mut out = Output::new();
        let (slow, slow_end, _) = out.join(false);
        let (fast, fast_end, _) = out.join(false);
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
    fn stall_and_takeover_remove_only_the_affected_client() {
        let now = Instant::now();
        let mut out = Output::new();
        let (first, first_end, _) = out.join(false);
        let (second, second_end, _) = out.join(false);
        out.publish(&vec![0; HIGH], now);
        out.clients.get_mut(&second).unwrap().sent = HIGH as u64;
        out.ack(second, HIGH as u64, now);
        assert_eq!(out.budget(now + STALL - Duration::from_millis(1)), 0);
        assert_eq!(out.budget(now + STALL), CHUNK);
        assert_eq!(*first_end.borrow(), Some(End::Flow));
        assert_eq!(out.writer, Some(second));
        let (third, _, _) = out.join(true);
        assert_eq!(out.writer, Some(third));
        assert_eq!(*second_end.borrow(), Some(End::Takeover));
        assert!(!out.clients.contains_key(&first));
    }
}
