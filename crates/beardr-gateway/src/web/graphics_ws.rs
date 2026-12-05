use super::{same_origin, Access, Shared};
use crate::graphics;
use anyhow::{bail, Result};
use axum::{
    extract::{
        ws::{Message, WebSocket},
        State, WebSocketUpgrade,
    },
    http::HeaderMap,
    response::Response,
};
use serde::Deserialize;
use serde_json::json;
use std::time::Duration;
use tokio::{
    sync::Semaphore,
    time::{interval, timeout},
};

// Parallel active gen-1 clients can overwrite one another's shared layout claim.
static ACTIVE: Semaphore = Semaphore::const_new(1);
const IO_LIMIT: Duration = Duration::from_secs(4);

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
        .max_write_buffer_size(20 * 1024 * 1024)
        .on_upgrade(move |mut ws| async move {
            let ended = tokio::select! {
                biased;
                _ = unauthorized(&app, &access) => Ok(()),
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
            let _ = timeout(Duration::from_millis(250), ws.send(Message::Close(None))).await;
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
enum Initial {
    GraphicsAttach { terminal_id: String },
}

async fn run(ws: &mut WebSocket, app: &super::App) -> Result<()> {
    let Initial::GraphicsAttach { terminal_id } = match timeout(IO_LIMIT, ws.recv()).await? {
        Some(Ok(Message::Text(text))) => serde_json::from_str(&text)?,
        _ => return Ok(()),
    };
    if terminal_id.is_empty() || terminal_id.len() > 128 {
        bail!("invalid graphics terminal");
    }
    let _claim = timeout(Duration::from_millis(500), ACTIVE.acquire()).await??;
    let (mut gen1, pane) = timeout(IO_LIMIT, graphics::connect(&app.herdr, &terminal_id)).await??;
    let mut bytes = Vec::new();
    let mut previous = Vec::new();
    // Keep the read future alive if a ping arrives partway through a frame.
    loop {
        {
            let frame = graphics::frame(&mut gen1, &mut bytes);
            tokio::pin!(frame);
            loop {
                tokio::select! {
                    msg = ws.recv() => match msg {
                        Some(Ok(Message::Ping(_) | Message::Pong(_))) => {},
                        _ => return Ok(()),
                    },
                    result = &mut frame => { result?; break; },
                }
            }
        }
        if let Some(payload) = graphics::scene(&bytes, &pane)?
            .map(|scene| scene.encode(&mut previous))
            .transpose()?
            .flatten()
        {
            timeout(IO_LIMIT, ws.send(Message::Binary(payload.into()))).await??;
            // One unacknowledged scene at a time: hidden or stalled clients cannot queue images indefinitely.
            let ack = async {
                loop {
                    match ws.recv().await {
                        Some(Ok(Message::Text(text))) if text == r#"{"type":"graphics-ack"}"# => {
                            return Ok(true)
                        }
                        Some(Ok(Message::Ping(_) | Message::Pong(_))) => {}
                        None | Some(Ok(Message::Close(_))) => return Ok(false),
                        _ => bail!("invalid graphics ack"),
                    }
                }
            };
            if !timeout(IO_LIMIT, ack).await?? {
                return Ok(());
            }
        }
    }
}
