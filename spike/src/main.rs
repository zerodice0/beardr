use anyhow::{Context, Result, bail, ensure};
use axum::{
    Router,
    extract::{
        State, WebSocketUpgrade,
        ws::{Message, WebSocket},
    },
    http::{HeaderMap, StatusCode, header},
    response::{Html, IntoResponse, Response},
    routing::get,
};
use russh::{
    Channel, ChannelMsg, client,
    keys::{HashAlg, PrivateKeyWithHashAlg, PublicKeyOrCertificate},
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    env,
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    net::TcpListener,
    sync::Mutex,
    time::timeout,
};

struct Pin(String);
impl client::Handler for Pin {
    type Error = anyhow::Error;

    async fn check_server_key(&mut self, key: &PublicKeyOrCertificate) -> Result<bool> {
        let actual = key.public_key().fingerprint(HashAlg::Sha256).to_string();
        ensure!(
            matches!(key, PublicKeyOrCertificate::PublicKey { .. }),
            "unexpected host certificate"
        );
        ensure!(
            actual == self.0,
            "host key pin mismatch: expected {}, received {actual}",
            self.0
        );
        Ok(true)
    }
}

type Ssh = client::Handle<Pin>;
type SessionChannel = Channel<client::Msg>;

async fn connect() -> Result<Ssh> {
    let port = env::var("SPIKE_SSH_PORT")?.parse::<u16>()?;
    let pin = Pin(env::var("SPIKE_HOST_PIN")?);
    let config = client::Config {
        nodelay: true,
        ..Default::default()
    };
    let mut ssh = timeout(
        Duration::from_secs(5),
        client::connect(Arc::new(config), (std::net::Ipv4Addr::LOCALHOST, port), pin),
    )
    .await??;
    // Load the client identity only after the server key is verified.
    let key = russh::keys::load_secret_key(env::var("SPIKE_CLIENT_KEY")?, None)?;
    let identity = PrivateKeyWithHashAlg::new(Arc::new(key), None);
    ensure!(
        timeout(
            Duration::from_secs(5),
            ssh.authenticate_publickey(env::var("SPIKE_USER")?, identity)
        )
        .await??
        .success(),
        "public-key authentication failed"
    );
    Ok(ssh)
}

async fn accepted(channel: &mut SessionChannel, request: &str) -> Result<()> {
    timeout(Duration::from_secs(5), async {
        loop {
            match channel.wait().await {
                Some(ChannelMsg::Success) => return Ok(()),
                Some(ChannelMsg::WindowAdjusted { .. }) => continue,
                other => bail!("SSH {request} not accepted: {other:?}"),
            }
        }
    })
    .await?
}

async fn exec(ssh: &Ssh, command: String) -> Result<Vec<u8>> {
    let mut channel = ssh.channel_open_session().await?;
    channel.exec(true, command).await?;
    accepted(&mut channel, "exec").await?;
    let mut out = Vec::new();
    let mut err = Vec::new();
    let mut status = None;
    while let Some(message) = channel.wait().await {
        match message {
            ChannelMsg::Data { data } => out.extend_from_slice(&data),
            ChannelMsg::ExtendedData { data, .. } => err.extend_from_slice(&data),
            ChannelMsg::ExitStatus { exit_status } => status = Some(exit_status),
            _ => {}
        }
    }
    ensure!(
        status == Some(0),
        "exec status {status:?}: {}",
        String::from_utf8_lossy(&err)
    );
    Ok(out)
}

async fn rpc(ssh: &Ssh, path: &str, method: &str, params: Value) -> Result<Value> {
    let operation = async {
        let channel = ssh
            .channel_open_direct_streamlocal(path)
            .await
            .context("direct-streamlocal@openssh.com")?;
        let mut stream = BufReader::new(channel.into_stream());
        let id = "beardr-spike";
        let mut message =
            serde_json::to_vec(&json!({"id": id, "method": method, "params": params}))?;
        message.push(b'\n');
        stream.write_all(&message).await?;
        stream.flush().await?;
        let mut response = String::new();
        ensure!(
            stream.read_line(&mut response).await? > 0,
            "empty NDJSON reply"
        );
        let response: Value = serde_json::from_str(&response)?;
        ensure!(
            response["id"] == id && response.get("result").is_some(),
            "{method} failed: {response}"
        );
        Ok(response)
    };
    timeout(Duration::from_secs(5), operation)
        .await
        .context("herdr RPC timeout")?
}

// The test runner supplies absolute paths in a private directory; these arguments
// are deliberately restricted to shell-neutral characters for the SSH exec string.
fn shell_arg(value: &str) -> Result<&str> {
    ensure!(
        !value.is_empty()
            && value
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"/._-:".contains(&b)),
        "unsafe exec argument: {value:?}"
    );
    Ok(value)
}

struct App {
    ssh: Ssh,
    socket: String,
    command: String,
    pane: String,
    origin: String,
    js: Vec<u8>,
    js_external: Vec<u8>,
    wasm: Vec<u8>,
    attach: Mutex<()>,
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
enum Control {
    Resize { cols: u32, rows: u32 },
    Logical { key: String },
}

async fn bridge(mut ws: WebSocket, app: &App) -> Result<()> {
    let Ok(_lease) = app.attach.try_lock() else {
        bail!("an attach is already running");
    };
    let (cols, rows) = match timeout(Duration::from_secs(5), ws.recv()).await? {
        Some(Ok(Message::Text(text))) => match serde_json::from_str(&text)? {
            Control::Resize { cols, rows } => dimensions(cols, rows)?,
            _ => bail!("send resize first"),
        },
        _ => bail!("expected initial resize"),
    };
    let mut channel = app.ssh.channel_open_session().await?;
    channel
        .request_pty(true, "xterm-256color", cols, rows, 0, 0, &[])
        .await?;
    accepted(&mut channel, "pty-req").await?;
    channel.exec(true, app.command.as_str()).await?;
    accepted(&mut channel, "PTY exec").await?;
    println!("PTY {cols}x{rows} exec {}", app.command);
    let result = stream(&mut ws, app, &mut channel).await;
    let _ = channel.close().await;
    if let Err(error) = &result {
        let _ = ws
            .send(Message::Text(
                json!({"type":"error", "message":error.to_string()})
                    .to_string()
                    .into(),
            ))
            .await;
    }
    result
}

fn dimensions(cols: u32, rows: u32) -> Result<(u32, u32)> {
    ensure!(
        (1..=500).contains(&cols) && (1..=500).contains(&rows),
        "invalid dimensions"
    );
    Ok((cols, rows))
}

async fn stream(ws: &mut WebSocket, app: &App, channel: &mut SessionChannel) -> Result<()> {
    loop {
        tokio::select! {
            data = channel.wait() => match data {
                Some(ChannelMsg::Data { data }) => ws.send(Message::Binary(data.into())).await?,
                Some(ChannelMsg::ExtendedData { data, .. }) => eprintln!("PTY stderr: {}", String::from_utf8_lossy(&data)),
                Some(ChannelMsg::ExitStatus { exit_status }) if exit_status != 0 => bail!("attach exit status {exit_status}"),
                None | Some(ChannelMsg::Close | ChannelMsg::Eof) => break,
                _ => {},
            },
            message = ws.recv() => match message.transpose()? {
                Some(Message::Binary(data)) => channel.data_bytes(data).await?,
                Some(Message::Text(text)) => match serde_json::from_str(&text)? {
                    Control::Resize { cols, rows } => {
                        let (cols, rows) = dimensions(cols, rows)?;
                        channel.window_change(cols, rows, 0, 0).await?;
                        println!("window-change {cols}x{rows}");
                    }
                    Control::Logical { key } => {
                        ensure!(["shift+enter", "alt+enter", "shift+tab", "ctrl+shift+up"].contains(&key.as_str()), "key not in spike controls");
                        let start = Instant::now();
                        let reply = rpc(&app.ssh, &app.socket, "pane.send_keys", json!({"pane_id":app.pane,"keys":[key]})).await?;
                        let elapsed_ms = start.elapsed().as_secs_f64() * 1000.0;
                        println!("pane.send_keys {key} {elapsed_ms:.2}ms {reply}");
                        ws.send(Message::Text(json!({"type":"logical", "key":key,"elapsed_ms":elapsed_ms}).to_string().into())).await?;
                    }
                },
                None | Some(Message::Close(_)) => break,
                _ => {},
            },
        }
    }
    Ok(())
}

async fn upgrade(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    ws: WebSocketUpgrade,
) -> Response {
    if headers
        .get(header::ORIGIN)
        .and_then(|value| value.to_str().ok())
        != Some(&app.origin)
    {
        return StatusCode::FORBIDDEN.into_response();
    }
    ws.max_message_size(64 * 1024)
        .on_upgrade(move |socket| async move {
            if let Err(error) = bridge(socket, &app).await {
                eprintln!("bridge: {error:#}");
            }
        })
}

#[tokio::main]
async fn main() -> Result<()> {
    let ssh = connect().await?;
    println!("SSH host pin and public-key authentication passed");
    if env::args().nth(1).as_deref() == Some("connect") {
        return Ok(());
    }
    let socket = env::var("SPIKE_HERDR_SOCKET")?;
    let herdr = env::var("SPIKE_HERDR_BIN")?;
    let command = format!(
        "env HERDR_SOCKET_PATH={} {}",
        shell_arg(&socket)?,
        shell_arg(&herdr)?
    );
    let output = timeout(
        Duration::from_secs(5),
        exec(&ssh, format!("{command} pane list")),
    )
    .await??;
    let list: Value = serde_json::from_slice(&output)?;
    println!("EXEC pane list {list}");
    let via_forward = rpc(&ssh, &socket, "pane.list", json!({})).await?;
    println!("STREAMLOCAL pane.list {via_forward}");
    let pane = env::var("SPIKE_PANE")?;
    let locate = |reply: &Value| {
        reply["result"]["panes"]
            .as_array()?
            .iter()
            .find(|entry| entry["pane_id"] == pane)?["terminal_id"]
            .as_str()
            .map(str::to_owned)
    };
    let terminal = locate(&list).context("test pane missing from exec pane list")?;
    ensure!(
        locate(&via_forward).as_deref() == Some(&terminal),
        "forwarded pane and exec pane do not match"
    );
    let assets = std::path::PathBuf::from(env::var_os("SPIKE_ASSETS").context("SPIKE_ASSETS")?);
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let origin = format!("http://{}", listener.local_addr()?);
    let app = Arc::new(App {
        ssh,
        socket,
        command: format!("exec {command} terminal attach {}", shell_arg(&terminal)?),
        pane,
        js: std::fs::read(assets.join("ghostty-web.js"))?,
        js_external: std::fs::read(assets.join("__vite-browser-external-2447137e.js"))?,
        wasm: std::fs::read(assets.join("ghostty-vt.wasm"))?,
        origin: origin.clone(),
        attach: Mutex::new(()),
    });
    let router = Router::new()
        .route(
            "/",
            get(|| async { Html(include_str!("../web/index.html")) }),
        )
        .route(
            "/ghostty-web.js",
            get(|State(app): State<Arc<App>>| async move {
                ([(header::CONTENT_TYPE, "text/javascript")], app.js.clone())
            }),
        )
        .route(
            "/__vite-browser-external-2447137e.js",
            get(|State(app): State<Arc<App>>| async move {
                (
                    [(header::CONTENT_TYPE, "text/javascript")],
                    app.js_external.clone(),
                )
            }),
        )
        .route(
            "/ghostty-vt.wasm",
            get(|State(app): State<Arc<App>>| async move {
                (
                    [(header::CONTENT_TYPE, "application/wasm")],
                    app.wasm.clone(),
                )
            }),
        )
        .route("/ws", get(upgrade))
        .with_state(app);
    println!("READY {origin}");
    axum::serve(listener, router).await?;
    Ok(())
}
