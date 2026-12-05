use super::{same_origin, Access, Shared};
use crate::graphics::{self, Geometry};
use anyhow::{bail, Context, Result};
use axum::{
    extract::{
        ws::{CloseFrame, Message, WebSocket},
        State, WebSocketUpgrade,
    },
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
};
use serde::Deserialize;
use serde_json::json;
use std::time::Duration;
use tokio::{
    sync::{watch, Mutex},
    time::{interval, interval_at, timeout, Instant},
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

struct PreviousSurface {
    viewer: String,
    pane: String,
    baseline: Geometry,
    size: Geometry,
    browser: Geometry,
}

struct Viewport {
    baseline: Geometry,
    size: Geometry,
    browser: Geometry,
    pane: Option<Geometry>,
    shrink: (bool, bool),
}

impl Viewport {
    fn observe(&mut self, scene: &graphics::Scene<'_>) {
        let pane = scene.pane_geometry();
        if scene.grid == self.size.grid()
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

const IO_LIMIT: Duration = Duration::from_secs(4);
const PING_INTERVAL: Duration = Duration::from_secs(10);
const PONG_TIMEOUT: Duration = Duration::from_secs(5);
const REPLACED: u16 = 4001;

pub(super) async fn upgrade(
    State(app): State<Shared>,
    headers: HeaderMap,
    ws: WebSocketUpgrade,
) -> Response {
    if !same_origin(&headers) {
        return super::forbidden();
    }
    let access = match app.access(&headers).await {
        Ok(access) => access,
        Err(err) => return err.response(),
    };
    let socket_lifetime = app.sockets.subscribe();
    if *app.stop.borrow() {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    }
    ws.max_message_size(512)
        .max_frame_size(512)
        .max_write_buffer_size(graphics::MAX_BROWSER_FRAME + 64 * 1024)
        .on_upgrade(move |mut ws| async move {
            let _socket_lifetime = socket_lifetime;
            let mut stop = app.stop.subscribe();
            let ended = tokio::select! {
                biased;
                _ = stop.wait_for(|stopped| *stopped) => None,
                _ = unauthorized(&app, &access) => Some(Ok(None)),
                result = run(&mut ws, &app) => Some(result),
            };
            let Some(ended) = ended else {
                super::close(&mut ws, super::End::GatewayStopping).await;
                return;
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

async fn unauthorized(app: &super::App, access: &Access) {
    let mut revoke = app.revocations.subscribe();
    let mut expiry = interval(Duration::from_secs(1));
    while app.active(access) {
        tokio::select! {
            _ = revoke.changed() => {},
            _ = expiry.tick() => {},
        }
    }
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
        terminal_id: String,
        viewer_id: Option<String>,
        geometry: Geometry,
    },
    #[serde(rename = "graphics-resize")]
    Resize { geometry: Geometry },
    #[serde(rename = "graphics-ack")]
    Ack,
}

async fn run(ws: &mut WebSocket, app: &super::App) -> Result<Option<u16>> {
    let (terminal_id, viewer, browser) = match timeout(IO_LIMIT, ws.recv()).await? {
        Some(Ok(Message::Text(text))) => match serde_json::from_str::<Client>(&text)? {
            Client::Attach {
                terminal_id,
                viewer_id,
                geometry,
            } => (terminal_id, viewer_id, geometry.validate()?),
            _ => bail!("expected graphics attach"),
        },
        _ => return Ok(None),
    };
    if terminal_id.is_empty() || terminal_id.len() > 128 {
        bail!("invalid graphics terminal");
    }
    let viewer = viewer
        .filter(|id| id.len() == 36 && id.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-'));
    let pane = timeout(IO_LIMIT, app.herdr.pane_for_terminal(&terminal_id))
        .await??
        .context("missing pane")?;
    let (lease, mut latest) = app.graphics.request();
    let superseded = latest.wait_for(|newest| *newest != lease);
    tokio::select! {
        biased;
        _ = superseded => Ok(Some(REPLACED)),
        result = async {
            let mut slot = app.graphics.active.lock().await;
            serve(ws, &app.herdr, &pane.pane_id, viewer, browser, &mut slot).await
        } => result.map(|()| None),
    }
}

async fn serve(
    ws: &mut WebSocket,
    herdr: &crate::host::Herdr,
    pane: &str,
    viewer: Option<String>,
    browser: Geometry,
    previous: &mut Option<PreviousSurface>,
) -> Result<()> {
    let layout = timeout(IO_LIMIT, graphics::baseline(herdr, pane, browser)).await??;
    // The client keeps its viewer ID only across automatic retries. Reuse a
    // surface only for the same pane, and not over a changed native layout.
    let saved = previous.take().filter(|saved| {
        viewer.as_ref() == Some(&saved.viewer)
            && pane == saved.pane
            && (layout.grid() == saved.baseline.grid() || layout.grid() == saved.size.grid())
    });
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
    *previous = viewer.map(|viewer| PreviousSurface {
        viewer,
        pane: pane.to_owned(),
        baseline,
        size,
        browser: old_browser,
    });
    let (mut reader, mut writer) = timeout(IO_LIMIT, graphics::connect(herdr, size))
        .await??
        .into_split();
    let mut bytes = Vec::new();
    let mut last_packet = Vec::new();
    let mut heartbeat = interval_at(Instant::now() + PING_INTERVAL, PING_INTERVAL);
    let mut pong_deadline = None;
    let mut nonce = 0u8;
    loop {
        // Never cancel a partial read just to service a WebSocket event or resize.
        {
            let frame = graphics::frame(&mut reader, &mut bytes);
            tokio::pin!(frame);
            loop {
                let deadline = pong_deadline;
                tokio::select! {
                    _ = heartbeat.tick() => {
                        if deadline.is_some_and(|deadline| Instant::now() >= deadline) {
                            bail!("graphics pong timed out");
                        }
                        nonce = nonce.wrapping_add(1);
                        timeout(IO_LIMIT, ws.send(Message::Ping(vec![nonce].into()))).await??;
                        pong_deadline = Some(Instant::now() + PONG_TIMEOUT);
                    }
                    _ = wait_deadline(deadline) => bail!("graphics pong timed out"),
                    msg = ws.recv() => {
                        let Some(msg) = msg.transpose()? else { return Ok(()); };
                        match msg {
                            Message::Text(text) => match serde_json::from_str::<Client>(&text)? {
                                Client::Resize { geometry } => {
                                    viewport.request(geometry.validate()?);
                                    viewport.apply(&mut writer, previous).await?;
                                }
                                _ => bail!("unexpected graphics message"),
                            },
                            Message::Ping(_) => {},
                            Message::Pong(value) if value.as_ref() == [nonce] => pong_deadline = None,
                            Message::Pong(_) => {},
                            Message::Close(_) => return Ok(()),
                            _ => bail!("unexpected graphics message"),
                        }
                    }
                    result = &mut frame => { result?; break; }
                }
            }
        }
        let Some(scene) = graphics::scene(&bytes, pane)? else {
            continue;
        };
        viewport.observe(&scene);
        let mut resize = None;
        for payload in scene.encode(&mut last_packet)? {
            timeout(IO_LIMIT, ws.send(Message::Binary(payload.into()))).await??;
            // Keep the scene together even if a resize arrives between chunks.
            let Some(next) = timeout(IO_LIMIT, ack(ws, &mut pong_deadline, nonce)).await?? else {
                return Ok(());
            };
            resize = next.or(resize);
        }
        if let Some(geometry) = resize {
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
    ws: &mut WebSocket,
    pong_deadline: &mut Option<Instant>,
    nonce: u8,
) -> Result<Option<Option<Geometry>>> {
    let mut next = None;
    loop {
        let msg = tokio::select! {
            _ = wait_deadline(*pong_deadline) => bail!("graphics pong timed out"),
            msg = ws.recv() => msg.transpose()?,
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

    #[tokio::test]
    async fn absent_pong_deadline_does_not_fire() {
        assert!(timeout(Duration::from_millis(1), wait_deadline(None))
            .await
            .is_err());
        wait_deadline(Some(Instant::now())).await;
    }
}
