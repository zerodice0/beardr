use super::{same_origin, Access, Shared};
use crate::graphics::{self, Geometry};
use anyhow::{bail, Context, Result};
use axum::{
    extract::{
        ws::{CloseFrame, Message, WebSocket},
        State, WebSocketUpgrade,
    },
    http::HeaderMap,
    response::Response,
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
    active: Mutex<()>,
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
    ws.max_message_size(512)
        .max_frame_size(512)
        .max_write_buffer_size(graphics::MAX_BROWSER_FRAME + 64 * 1024)
        .on_upgrade(move |mut ws| async move {
            let ended = tokio::select! {
                biased;
                _ = unauthorized(&app, &access) => Ok(None),
                result = run(&mut ws, &app) => result,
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
    let mut stop = app.stop.subscribe();
    let mut revoke = app.revocations.subscribe();
    let mut expiry = interval(Duration::from_secs(1));
    while !*stop.borrow() && app.active(access) {
        tokio::select! {
            _ = stop.changed() => {},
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
        geometry: Geometry,
    },
    #[serde(rename = "graphics-resize")]
    Resize { geometry: Geometry },
    #[serde(rename = "graphics-ack")]
    Ack,
}

async fn run(ws: &mut WebSocket, app: &super::App) -> Result<Option<u16>> {
    let (terminal_id, browser) = match timeout(IO_LIMIT, ws.recv()).await? {
        Some(Ok(Message::Text(text))) => match serde_json::from_str::<Client>(&text)? {
            Client::Attach {
                terminal_id,
                geometry,
            } => (terminal_id, geometry.validate()?),
            _ => bail!("expected graphics attach"),
        },
        _ => return Ok(None),
    };
    if terminal_id.is_empty() || terminal_id.len() > 128 {
        bail!("invalid graphics terminal");
    }
    let pane = timeout(IO_LIMIT, app.herdr.pane_for_terminal(&terminal_id))
        .await??
        .context("missing pane")?;
    let (lease, mut latest) = app.graphics.request();
    let superseded = latest.wait_for(|newest| *newest != lease);
    tokio::select! {
        biased;
        _ = superseded => Ok(Some(REPLACED)),
        result = async {
            let _slot = app.graphics.active.lock().await;
            serve(ws, &app.herdr, &pane.pane_id, browser).await
        } => result.map(|()| None),
    }
}

async fn serve(
    ws: &mut WebSocket,
    herdr: &crate::host::Herdr,
    pane: &str,
    mut browser: Geometry,
) -> Result<()> {
    let baseline = timeout(IO_LIMIT, graphics::baseline(herdr, pane, browser)).await??;
    let mut size = baseline;
    let (mut reader, mut writer) = timeout(IO_LIMIT, graphics::connect(herdr, size))
        .await??
        .into_split();
    let mut bytes = Vec::new();
    let mut previous = Vec::new();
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
                                    let next = geometry.validate()?;
                                    if next != browser {
                                        // Start from the original shared area so a smaller browser
                                        // can give the extra rows/cols back.
                                        let reset = Geometry { cols: baseline.cols, rows: baseline.rows, ..next };
                                        if size != reset {
                                            timeout(IO_LIMIT, graphics::resize(&mut writer, reset)).await??;
                                            size = reset;
                                        }
                                        browser = next;
                                    }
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
        let observed = scene.pane_geometry();
        if scene.grid == (size.cols, size.rows)
            && (observed.cell_width, observed.cell_height) == (size.cell_width, size.cell_height)
        {
            let next = size.fit(observed.cols, observed.rows, browser);
            if next != size {
                timeout(IO_LIMIT, graphics::resize(&mut writer, next)).await??;
                size = next;
            }
        }
        for payload in scene.encode(&mut previous)? {
            timeout(IO_LIMIT, ws.send(Message::Binary(payload.into()))).await??;
            // One outstanding frame bounds WebSocket buffering. A resize arriving
            // before the ACK is applied afterward, never between parts of a frame.
            let Some(next) = timeout(IO_LIMIT, ack(ws, &mut pong_deadline, nonce)).await?? else {
                return Ok(());
            };
            if let Some(geometry) = next.filter(|next| *next != browser) {
                browser = geometry;
                let reset = Geometry {
                    cols: baseline.cols,
                    rows: baseline.rows,
                    ..browser
                };
                if reset != size {
                    timeout(IO_LIMIT, graphics::resize(&mut writer, reset)).await??;
                    size = reset;
                }
            }
        }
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
