use super::{GatewayAccess, Shared};
use crate::graphics::{self, AssetCompression, Geometry};
use anyhow::{bail, Context, Result};
use axum::{
    extract::{
        ws::{CloseFrame, Message, WebSocket},
        State, WebSocketUpgrade,
    },
    http::StatusCode,
    response::{IntoResponse, Response},
};
use futures_util::{Sink, SinkExt, Stream, StreamExt};
use serde::Deserialize;
use serde_json::json;
use std::{collections::VecDeque, path::PathBuf, time::Duration};
use tokio::{
    io::{AsyncRead, AsyncWrite},
    sync::{watch, Mutex, Semaphore},
    time::{interval_at, timeout, timeout_at, Instant},
};

// Only one surface is active, even when an older socket is blocked on its peer.
#[derive(Default)]
pub(crate) struct GraphicsSlot {
    newest: watch::Sender<u64>,
    active: Mutex<Option<PreviousSurface>>,
}

impl GraphicsSlot {
    fn request(&self) -> (u64, watch::Receiver<u64>) {
        let mut lease = 0;
        let rx = self.newest.subscribe();
        self.newest.send_modify(|next| {
            *next += 1;
            lease = *next;
        });
        (lease, rx)
    }
}

#[derive(PartialEq, Eq)]
struct SurfaceTarget {
    host: String,
    terminal: String,
    pane: String,
    generation: Option<PathBuf>,
}

struct PreviousSurface {
    viewer: String,
    target: SurfaceTarget,
    baseline: Geometry,
    size: Geometry,
    browser: Geometry,
}

impl PreviousSurface {
    fn matches(&self, viewer: Option<&str>, target: &SurfaceTarget, layout: Geometry) -> bool {
        // The viewer ID is not enough: IDs can collide across herdr sessions.
        viewer == Some(self.viewer.as_str())
            && *target == self.target
            && (layout.grid() == self.baseline.grid() || layout.grid() == self.size.grid())
    }
}

struct Viewport {
    baseline: Geometry,
    size: Geometry,
    browser: Geometry,
    pane: Option<Geometry>,
    shrink: (bool, bool),
}

impl Viewport {
    fn observe(&mut self, grid: (u32, u32), pane: Geometry) {
        if grid == self.size.grid()
            && pane.cell_width == self.size.cell_width
            && pane.cell_height == self.size.cell_height
            && pane.cols > 0
            && pane.rows > 0
        {
            self.pane = Some(pane);
        }
    }

    fn request(&mut self, browser: Geometry) {
        self.shrink.0 = if browser.cols == self.browser.cols {
            self.shrink.0
        } else {
            browser.cols < self.browser.cols
        };
        self.shrink.1 = if browser.rows == self.browser.rows {
            self.shrink.1
        } else {
            browser.rows < self.browser.rows
        };
        self.browser = browser;
    }

    async fn apply(
        &mut self,
        writer: &mut (impl tokio::io::AsyncWrite + Unpin),
        previous: &mut Option<PreviousSurface>,
    ) -> Result<()> {
        if let Some(pane) = self.pane {
            let next = Geometry {
                cell_width: self.browser.cell_width,
                cell_height: self.browser.cell_height,
                ..self.size
            }
            .shrink(self.baseline, pane, self.browser, self.shrink)
            .fit(pane.cols, pane.rows, self.browser);
            self.shrink = (false, false);
            if next != self.size {
                timeout(IO_LIMIT, graphics::resize(writer, next)).await??;
                self.size = next;
                self.pane = None;
            }
            if let Some(previous) = previous {
                previous.size = self.size;
                previous.browser = self.browser;
            }
        }
        Ok(())
    }
}

pub(super) const WINDOW_CAPABILITY: &str = "graphics-window";
const WINDOW_PACKETS: usize = 4;
// The entire wire window fits in the existing maximum size of one packet.
const WINDOW_BYTES: usize = graphics::MAX_BROWSER_FRAME;

struct PacketWindow {
    limit: usize,
    pending: VecDeque<usize>,
    bytes: usize,
    deadline: Option<Instant>,
}

impl PacketWindow {
    fn new(enabled: bool) -> Self {
        Self {
            limit: if enabled { WINDOW_PACKETS } else { 1 },
            pending: VecDeque::new(),
            bytes: 0,
            deadline: None,
        }
    }

    fn fits(&self, bytes: usize) -> bool {
        self.pending.len() < self.limit && bytes <= WINDOW_BYTES - self.bytes
    }

    fn sent(&mut self, bytes: usize) {
        debug_assert!(self.fits(bytes));
        if self.pending.is_empty() {
            self.deadline = Some(Instant::now() + IO_LIMIT);
        }
        self.pending.push_back(bytes);
        self.bytes += bytes;
    }

    fn ack(&mut self) -> Result<()> {
        let bytes = self
            .pending
            .pop_front()
            .context("unexpected graphics ack")?;
        self.bytes -= bytes;
        // Each packet gets a full interval at the head of the FIFO: the
        // client cannot apply it while an earlier packet is still being applied.
        self.deadline = (!self.pending.is_empty()).then(|| Instant::now() + IO_LIMIT);
        Ok(())
    }

    fn deadline(&self) -> Option<Instant> {
        self.deadline
    }
}

const IO_LIMIT: Duration = Duration::from_secs(4);
const PING_INTERVAL: Duration = Duration::from_secs(10);
const PONG_TIMEOUT: Duration = Duration::from_secs(5);
const REPLACED: u16 = 4001;
// A replaced socket can leave a blocking encode in progress. Keep its permit
// until that work ends so repeated replacements cannot pile up blocking jobs.
static COMPRESSOR: Semaphore = Semaphore::const_new(1);

struct EncodedScene {
    grid: (u32, u32),
    pane: Geometry,
    packets: Vec<Vec<u8>>,
}

fn encode_scene(
    bytes: &[u8],
    pane: &str,
    previous: &mut Vec<u8>,
    compression: Option<AssetCompression>,
) -> Result<Option<EncodedScene>> {
    let Some(scene) = graphics::scene(bytes, pane)? else {
        return Ok(None);
    };
    Ok(Some(EncodedScene {
        grid: scene.grid,
        pane: scene.pane_geometry(),
        packets: scene.encode(previous, compression)?,
    }))
}

pub(super) async fn upgrade(
    State(app): State<Shared>,
    GatewayAccess { access, .. }: GatewayAccess,
    ws: WebSocketUpgrade,
) -> Response {
    let socket_lifetime = app.sockets.subscribe();
    if *app.stop.borrow() {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    }
    if let Err(err) = app.touch(&access) {
        return err.response();
    }
    ws.max_message_size(512)
        .max_frame_size(512)
        .max_write_buffer_size(graphics::MAX_BROWSER_FRAME + 64 * 1024)
        .on_upgrade(move |mut ws| async move {
            let _socket_lifetime = socket_lifetime;
            let mut stop = app.stop.subscribe();
            let ended = tokio::select! {
                biased;
                _ = stop.wait_for(|stopped| *stopped) => Err(super::End::GatewayStopping),
                failure = app.unauthorized(&access) => Err(super::authorization_end(failure)),
                result = run(&mut ws, &app, &access) => Ok(result),
            };
            let ended = match ended {
                Ok(result) => {
                    if result.is_err() {
                        if let Err(failure) = app.check_access(&access) {
                            super::close(&mut ws, super::authorization_end(failure)).await;
                            return;
                        }
                    }
                    result
                }
                Err(reason) => {
                    super::close(&mut ws, reason).await;
                    return;
                }
            };
            if ended.is_err() {
                let _ = timeout(
                    Duration::from_millis(250),
                    ws.send(Message::Text(
                        json!({"type":"graphics-unavailable"}).to_string().into(),
                    )),
                )
                .await;
            }
            let close = ended.ok().flatten().map(|code| CloseFrame {
                code,
                reason: "graphics replaced".into(),
            });
            let _ = timeout(Duration::from_millis(250), ws.send(Message::Close(close))).await;
        })
}

#[derive(Deserialize)]
#[serde(
    tag = "type",
    rename_all = "kebab-case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
enum Client {
    #[serde(rename = "graphics-attach")]
    Attach {
        host_id: Option<String>,
        terminal_id: String,
        viewer_id: Option<String>,
        geometry: Geometry,
        asset_compression: Option<AssetCompression>,
        #[serde(default)]
        packet_window: bool,
    },
    #[serde(rename = "graphics-resize")]
    Resize { geometry: Geometry },
    #[serde(rename = "graphics-ack")]
    Ack,
}

async fn run(
    ws: &mut WebSocket,
    app: &super::App,
    access: &crate::auth::Access,
) -> Result<Option<u16>> {
    let (host_id, terminal_id, viewer, browser, compression, window) =
        match timeout(IO_LIMIT, ws.recv()).await? {
            Some(Ok(Message::Text(text))) => match serde_json::from_str::<Client>(&text)? {
                Client::Attach {
                    host_id,
                    terminal_id,
                    viewer_id,
                    geometry,
                    asset_compression,
                    packet_window,
                } => (
                    host_id,
                    terminal_id,
                    viewer_id,
                    geometry.validate()?,
                    asset_compression,
                    packet_window,
                ),
                _ => bail!("expected graphics attach"),
            },
            _ => return Ok(None),
        };
    if terminal_id.is_empty() || terminal_id.len() > 128 {
        bail!("invalid graphics terminal");
    }
    let viewer = viewer
        .filter(|id| id.len() == 36 && id.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-'));
    // Older clients omitted the host and could only view local graphics.
    let host_id = host_id.unwrap_or_else(|| "local".to_owned());
    let herdr = if host_id == "local" {
        app.herdr.clone()
    } else {
        app.machines.route(&host_id)?
    };
    let socket = graphics::socket(&herdr)?;
    let pane = timeout(IO_LIMIT, herdr.pane_for_terminal(&terminal_id))
        .await??
        .context("missing pane")?;
    let remote = herdr.remote.as_deref();
    let target = SurfaceTarget {
        host: host_id,
        terminal: terminal_id,
        pane: pane.pane_id,
        generation: remote.map(|remote| remote.generation().to_owned()),
    };
    let retired = async {
        if let Some(remote) = remote {
            remote.closed().await;
        } else {
            std::future::pending::<()>().await;
        }
    };
    let (lease, mut latest) = app.graphics.request();
    let superseded = latest.wait_for(|newest| *newest != lease);
    tokio::select! {
        biased;
        _ = retired => Ok(None),
        _ = superseded => Ok(Some(REPLACED)),
        result = async {
            let mut slot = app.graphics.active.lock().await;
            serve(ws, &herdr, socket, target, (viewer, browser), (compression, window), &mut slot, || {
                app.touch(access).map_err(|err| anyhow::anyhow!("app authorization: {err:?}"))
            }).await
        } => result.map(|()| None),
    }
}

async fn serve(
    ws: &mut WebSocket,
    herdr: &crate::host::Herdr,
    socket: PathBuf,
    target: SurfaceTarget,
    (viewer, browser): (Option<String>, Geometry),
    (compression, window): (Option<AssetCompression>, bool),
    previous: &mut Option<PreviousSurface>,
    touch: impl Fn() -> Result<()>,
) -> Result<()> {
    let layout = timeout(IO_LIMIT, graphics::baseline(herdr, &target.pane, browser)).await??;
    let saved = previous
        .take()
        .filter(|saved| saved.matches(viewer.as_deref(), &target, layout));
    let (baseline, size, old_browser) = saved.map_or((layout, layout, browser), |saved| {
        (
            saved.baseline,
            Geometry {
                cell_width: browser.cell_width,
                cell_height: browser.cell_height,
                ..saved.size
            },
            saved.browser,
        )
    });
    let mut viewport = Viewport {
        baseline,
        size,
        browser: old_browser,
        pane: None,
        shrink: (false, false),
    };
    viewport.request(browser);
    let pane = target.pane.clone();
    *previous = viewer.map(|viewer| PreviousSurface {
        viewer,
        target,
        baseline,
        size,
        browser: old_browser,
    });
    let io = timeout(IO_LIMIT, graphics::connect(&socket, size))
        .await??
        .into_split();
    serve_packets(
        ws,
        io,
        (viewport, previous),
        &pane,
        (compression, window),
        touch,
    )
    .await
}

async fn serve_packets(
    ws: &mut (impl Stream<Item = Result<Message, axum::Error>>
              + Sink<Message, Error = axum::Error>
              + Unpin),
    (mut reader, mut writer): (impl AsyncRead + Unpin, impl AsyncWrite + Unpin),
    (mut viewport, previous): (Viewport, &mut Option<PreviousSurface>),
    pane: &str,
    (compression, window): (Option<AssetCompression>, bool),
    touch: impl Fn() -> Result<()>,
) -> Result<()> {
    let mut bytes = Vec::new();
    let mut last_packet = Vec::new();
    let mut heartbeat = interval_at(Instant::now() + PING_INTERVAL, PING_INTERVAL);
    let mut pong_deadline = None;
    let mut nonce = 0u8;
    let mut pending = PacketWindow::new(window);
    loop {
        // Never cancel a partial read just to service a WebSocket event or resize.
        {
            let frame = graphics::frame(&mut reader, &mut bytes);
            tokio::pin!(frame);
            loop {
                let deadline = pong_deadline;
                tokio::select! {
                    // A buffered ACK can arrive while the gateway is sending or encoding.
                    biased;
                    msg = ws.next() => {
                        let Some(msg) = msg.transpose()? else { return Ok(()); };
                        match msg {
                            Message::Text(text) => match serde_json::from_str::<Client>(&text)? {
                                Client::Resize { geometry } => {
                                    let geometry = geometry.validate()?;
                                    touch()?;
                                    viewport.request(geometry);
                                    viewport.apply(&mut writer, previous).await?;
                                }
                                Client::Ack if window => pending.ack()?,
                                _ => bail!("unexpected graphics message"),
                            },
                            Message::Ping(_) => {},
                            Message::Pong(value) if value.as_ref() == [nonce] => pong_deadline = None,
                            Message::Pong(_) => {},
                            Message::Close(_) => return Ok(()),
                            _ => bail!("unexpected graphics message"),
                        }
                    }
                    _ = wait_deadline(pending.deadline()) => bail!("graphics ack timed out"),
                    _ = wait_deadline(deadline) => bail!("graphics pong timed out"),
                    _ = heartbeat.tick() => {
                        if deadline.is_some_and(|deadline| Instant::now() >= deadline) {
                            bail!("graphics pong timed out");
                        }
                        nonce = nonce.wrapping_add(1);
                        timeout(IO_LIMIT, ws.send(Message::Ping(vec![nonce].into()))).await??;
                        pong_deadline = Some(Instant::now() + PONG_TIMEOUT);
                    }
                    result = &mut frame => { result?; break; }
                }
            }
        }
        let scene = if compression.is_some() {
            let permit = COMPRESSOR.acquire().await?;
            let pane = pane.to_owned();
            let (input, previous, encoded) = tokio::task::spawn_blocking(move || {
                let _permit = permit;
                let result = encode_scene(&bytes, &pane, &mut last_packet, compression);
                (bytes, last_packet, result)
            })
            .await?;
            bytes = input;
            last_packet = previous;
            encoded?
        } else {
            encode_scene(&bytes, pane, &mut last_packet, None)?
        };
        let Some(scene) = scene else {
            continue;
        };
        viewport.observe(scene.grid, scene.pane);
        let mut resize = None;
        for payload in scene.packets {
            let size = payload.len();
            if size > WINDOW_BYTES {
                bail!("graphics packet exceeds the wire limit");
            }
            // ACKs release credit only. Never discard or replace an encoded scene:
            // herdr may send a reference to an asset first delivered in that scene.
            while !pending.fits(size) {
                let deadline = pending.deadline().expect("full graphics window");
                let Some(next) = timeout_at(deadline, ack(ws, &mut pong_deadline, nonce)).await??
                else {
                    return Ok(());
                };
                pending.ack()?;
                resize = next.or(resize);
            }
            timeout(IO_LIMIT, ws.send(Message::Binary(payload.into()))).await??;
            pending.sent(size);
            if !window {
                // Legacy clients must see exactly one packet at a time. As before,
                // keep the scene together if a resize arrives between its chunks.
                let deadline = pending.deadline().expect("sent graphics packet");
                let Some(next) = timeout_at(deadline, ack(ws, &mut pong_deadline, nonce)).await??
                else {
                    return Ok(());
                };
                pending.ack()?;
                resize = next.or(resize);
            }
        }
        if let Some(geometry) = resize {
            touch()?;
            viewport.request(geometry);
        }
        viewport.apply(&mut writer, previous).await?;
    }
}

async fn wait_deadline(deadline: Option<Instant>) {
    match deadline {
        Some(deadline) => tokio::time::sleep_until(deadline).await,
        None => std::future::pending().await,
    }
}

async fn ack(
    ws: &mut (impl Stream<Item = Result<Message, axum::Error>> + Unpin),
    pong_deadline: &mut Option<Instant>,
    nonce: u8,
) -> Result<Option<Option<Geometry>>> {
    let mut next = None;
    loop {
        let msg = tokio::select! {
            _ = wait_deadline(*pong_deadline) => bail!("graphics pong timed out"),
            msg = ws.next() => msg.transpose()?,
        };
        match msg {
            Some(Message::Text(text)) => match serde_json::from_str::<Client>(&text)? {
                Client::Ack => return Ok(Some(next)),
                Client::Resize { geometry } => next = Some(geometry.validate()?),
                _ => bail!("expected graphics ack"),
            },
            Some(Message::Pong(value)) if value.as_ref() == [nonce] => *pong_deadline = None,
            Some(Message::Ping(_) | Message::Pong(_)) => {}
            None | Some(Message::Close(_)) => return Ok(None),
            _ => bail!("expected graphics ack"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures_util::FutureExt;
    use std::{
        future::Future,
        pin::Pin,
        task::{Context as TaskContext, Poll},
    };
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt, DuplexStream},
        sync::mpsc,
        task::JoinHandle,
        time::{advance, Sleep},
    };

    // Drive the production packet loop with framed herdr input and a socket whose
    // flush can be held independently of its incoming messages.
    struct TestSocket {
        incoming: mpsc::UnboundedReceiver<Message>,
        outgoing: mpsc::UnboundedSender<Message>,
        binary_index: usize,
        delays: &'static [(usize, Duration)],
        flush: Option<Pin<Box<Sleep>>>,
    }

    impl Stream for TestSocket {
        type Item = Result<Message, axum::Error>;

        fn poll_next(
            mut self: Pin<&mut Self>,
            cx: &mut TaskContext<'_>,
        ) -> Poll<Option<Self::Item>> {
            self.incoming.poll_recv(cx).map(|message| message.map(Ok))
        }
    }

    impl Sink<Message> for TestSocket {
        type Error = axum::Error;

        fn poll_ready(
            self: Pin<&mut Self>,
            _: &mut TaskContext<'_>,
        ) -> Poll<Result<(), Self::Error>> {
            Poll::Ready(Ok(()))
        }

        fn start_send(mut self: Pin<&mut Self>, message: Message) -> Result<(), Self::Error> {
            if matches!(&message, Message::Binary(_)) {
                self.binary_index += 1;
                if let Some(&(_, delay)) = self.delays.iter().find(|(n, _)| *n == self.binary_index)
                {
                    self.flush = Some(Box::pin(tokio::time::sleep(delay)));
                }
            }
            self.outgoing.send(message).expect("test socket peer");
            Ok(())
        }

        fn poll_flush(
            mut self: Pin<&mut Self>,
            cx: &mut TaskContext<'_>,
        ) -> Poll<Result<(), Self::Error>> {
            if let Some(flush) = &mut self.flush {
                std::task::ready!(flush.as_mut().poll(cx));
                self.flush = None;
            }
            Poll::Ready(Ok(()))
        }

        fn poll_close(
            self: Pin<&mut Self>,
            cx: &mut TaskContext<'_>,
        ) -> Poll<Result<(), Self::Error>> {
            self.poll_flush(cx)
        }
    }

    struct Peer {
        send: mpsc::UnboundedSender<Message>,
        recv: mpsc::UnboundedReceiver<Message>,
        surface: DuplexStream,
        task: JoinHandle<Result<()>>,
    }

    impl Peer {
        fn new(window: bool, delays: &'static [(usize, Duration)]) -> Self {
            let (send, incoming) = mpsc::unbounded_channel();
            let (outgoing, recv) = mpsc::unbounded_channel();
            let (surface, host) = tokio::io::duplex(4096);
            let geometry = Geometry {
                cols: 12,
                rows: 8,
                cell_width: 8,
                cell_height: 16,
            };
            let viewport = Viewport {
                baseline: geometry,
                size: geometry,
                browser: geometry,
                pane: None,
                shrink: (false, false),
            };
            let task = tokio::spawn(async move {
                let mut ws = TestSocket {
                    incoming,
                    outgoing,
                    binary_index: 0,
                    delays,
                    flush: None,
                };
                serve_packets(
                    &mut ws,
                    tokio::io::split(host),
                    (viewport, &mut None),
                    "a",
                    (None, window),
                    || Ok(()),
                )
                .await
            });
            Self {
                send,
                recv,
                surface,
                task,
            }
        }

        async fn scene(&mut self, first: u8, count: u8) {
            let mut frame = vec![13, 0, 1, 1, 0, 12, 8, 0, 0, 0]; // Empty grid, cursor and links.
            frame.extend_from_slice(&[
                1, 1, b'a', 1, 0, 0, 12, 8, 0, 0, 12, 8, 0, 0, 1, 0, 0, 0, 96, 128,
            ]);
            frame.extend_from_slice(&[0, 0, count]); // No splits or popup.
            for id in first..first + count {
                // 2048×2048 PNG metadata forces one asset per packet. The gateway
                // forwards PNG bytes unmodified, so no pixel payload is needed here.
                frame.extend_from_slice(&[0, 0, 1, b'a', id, 251, 0, 8, 251, 0, 8, 2, 1, 0, 1, id]);
            }
            frame.extend_from_slice(&[0, 0]); // No placements or retained images.
            self.surface.write_u32_le(frame.len() as u32).await.unwrap();
            self.surface.write_all(&frame).await.unwrap();
        }

        async fn packet(&mut self, id: u8) {
            let Some(Message::Binary(packet)) = self.recv.recv().await else {
                panic!("expected binary packet {id}")
            };
            let len = u32::from_le_bytes(packet[..4].try_into().unwrap()) as usize;
            let meta: serde_json::Value = serde_json::from_slice(&packet[4..4 + len]).unwrap();
            assert_eq!(meta["assets"][0]["id"], format!("{id}:2048:2048:2:1:0"));
        }

        fn ack(&self) {
            self.send
                .send(Message::Text(r#"{"type":"graphics-ack"}"#.into()))
                .unwrap();
        }

        async fn close(self) {
            self.send.send(Message::Close(None)).unwrap();
            self.task.await.unwrap().unwrap();
        }
    }

    #[tokio::test(start_paused = true)]
    async fn window_gives_each_slow_packet_a_full_deadline_at_the_head() {
        let mut peer = Peer::new(true, &[]);
        peer.scene(1, 4).await;
        for id in 1..=4 {
            peer.packet(id).await;
        }
        for _ in 1..=4 {
            advance(Duration::from_millis(2100)).await;
            peer.ack();
            tokio::task::yield_now().await;
        }
        peer.scene(5, 1).await;
        peer.packet(5).await;
        peer.ack();
        peer.close().await;
    }

    #[tokio::test(start_paused = true)]
    async fn missing_ack_times_out_in_both_modes() {
        for window in [false, true] {
            let mut peer = Peer::new(window, &[]);
            peer.scene(1, 2).await;
            peer.packet(1).await;
            if window {
                peer.packet(2).await;
            }
            advance(IO_LIMIT - Duration::from_millis(1)).await;
            assert!(!peer.task.is_finished());
            advance(Duration::from_millis(2)).await;
            let error = peer.task.await.unwrap().unwrap_err();
            if window {
                assert_eq!(error.to_string(), "graphics ack timed out");
            } else {
                assert!(error.is::<tokio::time::error::Elapsed>());
            }
        }
    }

    #[tokio::test(start_paused = true)]
    async fn sends_have_own_budget_and_buffered_acks_win_after_a_slow_flush() {
        const DELAYS: &[(usize, Duration)] =
            &[(2, Duration::from_secs(3)), (3, Duration::from_secs(3))];
        let mut peer = Peer::new(true, DELAYS);
        peer.scene(1, 3).await;
        peer.packet(1).await;
        peer.packet(2).await;
        peer.ack();
        advance(Duration::from_secs(3)).await;
        peer.packet(3).await;
        peer.ack();
        advance(Duration::from_secs(3)).await;
        peer.ack();
        peer.scene(4, 1).await;
        peer.packet(4).await;
        peer.ack();
        peer.close().await;
    }

    #[tokio::test(start_paused = true)]
    async fn resize_waits_until_the_blocked_scene_finishes_sending() {
        let mut peer = Peer::new(true, &[]);
        peer.scene(1, 1).await;
        peer.packet(1).await;
        peer.scene(2, 4).await;
        for id in 2..=4 {
            peer.packet(id).await;
        }
        for cols in [16, 18] {
            peer.send
                .send(Message::Text(
                    json!({"type":"graphics-resize", "geometry":{
                        "cols":cols, "rows":8, "cellWidth":8, "cellHeight":16
                    }})
                    .to_string()
                    .into(),
                ))
                .unwrap();
        }
        tokio::task::yield_now().await;
        assert!(peer.recv.try_recv().is_err());
        assert!(peer.surface.read_u32_le().now_or_never().is_none());
        peer.ack();
        peer.packet(5).await;
        let len = peer.surface.read_u32_le().await.unwrap();
        assert_eq!(len, 6);
        let mut resize = [0; 6];
        peer.surface.read_exact(&mut resize).await.unwrap();
        assert_eq!(resize, [12, 8, 16, 18, 8, 0]);
        peer.close().await;
    }

    #[tokio::test(start_paused = true)]
    async fn closing_a_full_window_allows_a_fresh_connection_without_stale_credit() {
        let mut old = Peer::new(true, &[]);
        old.scene(1, 1).await;
        old.packet(1).await;
        old.scene(2, 4).await;
        for id in 2..=4 {
            old.packet(id).await;
        }
        assert!(old.recv.try_recv().is_err());
        // Closing without ACK cancels the blocked fifth send, rather than waiting
        // for its credit timeout. The replacement starts with an empty window.
        let before_close = Instant::now();
        old.send.send(Message::Close(None)).unwrap();
        old.task.await.unwrap().unwrap();
        assert_eq!(Instant::now(), before_close);
        assert!(old.recv.try_recv().is_err());
        assert_eq!(
            old.surface.read_u8().await.unwrap_err().kind(),
            std::io::ErrorKind::UnexpectedEof
        );

        let mut replacement = Peer::new(true, &[]);
        replacement.scene(6, 1).await;
        replacement.packet(6).await;
        replacement.scene(7, 4).await;
        for id in 7..=9 {
            replacement.packet(id).await;
        }
        assert!(replacement.recv.try_recv().is_err());
        replacement.ack();
        replacement.packet(10).await;
        replacement.close().await;
    }

    #[tokio::test(start_paused = true)]
    async fn legacy_waits_between_chunks_and_both_modes_reject_a_stray_ack() {
        for window in [false, true] {
            let mut peer = Peer::new(window, &[]);
            peer.scene(1, 2).await;
            peer.packet(1).await;
            if !window {
                assert!(peer.recv.try_recv().is_err());
                peer.ack();
            }
            peer.packet(2).await;
            peer.ack();
            if window {
                peer.ack();
            }
            peer.ack();
            let error = peer.task.await.unwrap().unwrap_err();
            assert!(
                error.to_string().starts_with("unexpected graphics"),
                "{error}"
            );
        }
    }

    #[test]
    fn asset_compression_requires_an_explicit_zlib_attach_option() {
        let mut attach = json!({"type":"graphics-attach", "terminalId":"t", "geometry":{
            "cols":80, "rows":24, "cellWidth":10, "cellHeight":17
        }});
        assert!(matches!(
            serde_json::from_value(attach.clone()).unwrap(),
            Client::Attach {
                asset_compression: None,
                ..
            }
        ));
        attach["assetCompression"] = json!("zlib");
        assert!(matches!(
            serde_json::from_value(attach.clone()).unwrap(),
            Client::Attach {
                asset_compression: Some(AssetCompression::Zlib),
                ..
            }
        ));
        attach["assetCompression"] = json!("unknown");
        assert!(serde_json::from_value::<Client>(attach).is_err());
    }

    #[test]
    fn window_requires_opt_in_and_legacy_answers_one_at_a_time() {
        let mut attach = json!({"type":"graphics-attach", "terminalId":"t", "geometry":{
            "cols":80, "rows":24, "cellWidth":10, "cellHeight":17
        }});
        let client = |attach| match serde_json::from_value(attach).unwrap() {
            Client::Attach { packet_window, .. } => PacketWindow::new(packet_window),
            _ => panic!("expected attach"),
        };
        let mut legacy = client(attach.clone());
        assert!(legacy.ack().is_err());
        legacy.sent(1);
        assert!(!legacy.fits(1));
        legacy.ack().unwrap();
        assert!(legacy.fits(1));
        attach["packetWindow"] = json!(true);
        let mut window = client(attach);
        for _ in 0..WINDOW_PACKETS {
            assert!(window.fits(1));
            window.sent(1);
        }
        assert!(!window.fits(1));
        window.ack().unwrap();
        assert!(window.fits(1));
    }

    #[test]
    fn fifo_ack_returns_only_oldest_credit_and_new_socket_starts_empty() {
        let mut original = PacketWindow::new(true);
        original.sent(1);
        let deadline = original.deadline();
        original.sent(WINDOW_BYTES - 1);
        assert_eq!(original.deadline(), deadline);
        assert!(!original.fits(1));
        original.ack().unwrap();
        assert!(original.fits(1));
        assert!(!original.fits(2));
        original.ack().unwrap();
        assert!(original.fits(WINDOW_BYTES));
        assert_eq!(original.deadline(), None);
        original.sent(WINDOW_BYTES);
        let mut replacement = PacketWindow::new(true);
        assert!(replacement.ack().is_err());
        assert!(replacement.fits(WINDOW_BYTES));
        assert!(!original.fits(1));
    }

    #[tokio::test]
    async fn replacement_wakes_previous_lease_even_before_it_gets_the_slot() {
        let slot = GraphicsSlot::default();
        let guard = slot.active.lock().await;
        let (first, mut monitor) = slot.request();
        let (second, next) = slot.request();
        assert_ne!(first, second);
        assert_eq!(
            *monitor.wait_for(|current| *current != first).await.unwrap(),
            second
        );
        assert_eq!(*next.borrow(), second);
        assert!(slot.active.try_lock().is_err());
        drop(guard);
        assert!(slot.active.try_lock().is_ok());
    }

    #[test]
    fn retry_does_not_inherit_geometry_across_hosts_or_ssh_generations() {
        let layout = Geometry {
            cols: 80,
            rows: 24,
            cell_width: 9,
            cell_height: 16,
        };
        let target = |host: &str, terminal: &str, generation: Option<&str>| SurfaceTarget {
            host: host.into(),
            terminal: terminal.into(),
            pane: "w1:p1".into(),
            generation: generation.map(PathBuf::from),
        };
        let prior = PreviousSurface {
            viewer: "test-connection".into(),
            target: target("ssh:a", "term_1", Some("master-1")),
            baseline: layout,
            size: Geometry {
                cols: 160,
                ..layout
            },
            browser: layout,
        };
        let viewer = Some(prior.viewer.as_str());
        assert!(prior.matches(viewer, &prior.target, prior.size));
        assert!(!prior.matches(viewer, &target("local", "term_1", None), layout));
        assert!(!prior.matches(viewer, &target("ssh:b", "term_1", Some("master-1")), layout));
        assert!(!prior.matches(viewer, &target("ssh:a", "term_1", Some("master-2")), layout));
        assert!(!prior.matches(viewer, &target("ssh:a", "term_2", Some("master-1")), layout));
    }

    #[tokio::test]
    async fn absent_pong_deadline_does_not_fire() {
        assert!(timeout(Duration::from_millis(1), wait_deadline(None))
            .await
            .is_err());
        wait_deadline(Some(Instant::now())).await;
    }
}
